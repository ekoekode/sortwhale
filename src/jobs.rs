//! Indexing run from the interface, in a background thread. Source files are only read.
use std::collections::{BTreeMap, HashSet};
use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

use crate::browse::name;
use crate::load::{self, Governor, Machine};
use crate::plan::{dec, enc, Model};
use crate::rules::Rules;
use crate::{analyze, db, folders, probe, projects, scan, slim, tasks, Result};

#[derive(Debug)]
struct Stopped;

impl fmt::Display for Stopped {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("stopped")
    }
}

impl std::error::Error for Stopped {}

fn meta(con: &Connection, key: &str) -> Result<Option<Vec<u8>>> {
    Ok(con
        .query_row("SELECT CAST(value AS BLOB) FROM meta WHERE key=?1", [key], |r| r.get(0))
        .optional()?)
}

fn saved(con: &Connection, key: &str) -> Result<Option<Value>> {
    Ok(meta(con, key)?.and_then(|v| serde_json::from_slice(&v).ok()))
}

pub fn settings(con: &Connection) -> Result<Value> {
    let mut out = json!({ "root": "", "hash": true, "skip": [], "autopause": true, "fullspeed": false });
    if let Some(Value::Object(kept)) = saved(con, "settings")? {
        for (k, v) in kept {
            out[k] = v;
        }
    }
    if let Some(root) = meta(con, "root")? {
        // a database belongs to the folder it was first built from
        out["root"] = name(&root).into();
        out["fixed"] = true.into();
    }
    Ok(out)
}

/// A web link that opens a folder in your file manager: `{path}` is replaced by the folder
/// (URL-encoded), `{path2}` by the same encoded twice, as some file managers need.
fn link(con: &Connection) -> Result<Value> {
    Ok(saved(con, "link")?.unwrap_or_else(|| json!({ "template": "", "base": "" })))
}

fn save_link(con: &Connection, template: &str, base: &str) -> Result<()> {
    let template = template.trim();
    let mut base = base.trim().trim_end_matches('/').to_string();
    if !template.is_empty() {
        let web = template.starts_with("https://") || template.starts_with("http://");
        if !web || template.len() > 500 || !(template.contains("{path}") || template.contains("{path2}")) {
            return Err("The link starts with https:// and contains {path}".into());
        }
    }
    if !base.is_empty() && !base.starts_with('/') {
        base = format!("/{base}");
    }
    let value = json!({ "template": template, "base": base });
    con.execute("INSERT OR REPLACE INTO meta VALUES ('link',?1)", [value.to_string()])?;
    Ok(())
}

fn save(con: &Connection, db_path: &Path, a: &Value) -> Result<()> {
    let current = settings(con)?;
    let mut root = a["root"].as_str().unwrap_or("").trim().to_string();
    if current["fixed"] == true {
        root = current["root"].as_str().unwrap_or("").to_string();
    } else if !root.is_empty() {
        let wrong = "Enter the full path of a folder that exists";
        let full = Some(Path::new(&root)).filter(|p| p.is_absolute()).and_then(|p| fs::canonicalize(p).ok());
        let full = full.filter(|p| p.is_dir()).ok_or(wrong)?;
        if fs::canonicalize(db_path)?.starts_with(&full) {
            return Err("The database must be outside that folder".into());
        }
        root = full.to_str().ok_or(wrong)?.to_string();
    }
    let skip: Vec<&str> = a["skip"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.contains('/'))
        .collect();
    let value = json!({ "root": root, "skip": skip,
        "hash": a["hash"].as_bool().unwrap_or(false), "autopause": a["autopause"].as_bool().unwrap_or(true),
        "fullspeed": a["fullspeed"].as_bool().unwrap_or(false) });
    con.execute("INSERT OR REPLACE INTO meta VALUES ('settings',?1)", [value.to_string()])?;
    Ok(())
}

/// A folder inside the scanned one, given as a name or a full path.
fn relative(root: &str, value: &str, what: &str) -> Result<String> {
    let mut value = value.trim();
    if !root.is_empty() {
        value = value.strip_prefix(root).and_then(|v| v.strip_prefix('/')).unwrap_or(value);
    }
    let value = value.trim_end_matches('/');
    let bad = |p: &str| p.is_empty() || p == "." || p == ".." || p.starts_with(['@', '#']);
    if value.contains('\0') || value.split('/').any(bad) {
        return Err(format!("Not a usable {what} folder name").into());
    }
    Ok(value.to_string())
}

/// Change where things go. Moves already planned follow the new sorted folder.
fn save_folders(con: &Connection, sorted: &str, deleted: &str, recode: &str) -> Result<()> {
    let old = db::folders(con)?;
    let old_recode = db::recode_folder(con)?;
    let root = settings(con)?["root"].as_str().unwrap_or("").to_string();
    let (sorted, deleted) = (relative(&root, sorted, "sorted")?, relative(&root, deleted, "delete")?);
    let recode = relative(&root, recode, "re-encode")?;
    let named = [format!("{}/", sorted.to_lowercase()), format!("{}/", deleted.to_lowercase()), format!("{}/", recode.to_lowercase())];
    for (i, x) in named.iter().enumerate() {
        for y in &named[i + 1..] {
            if x.starts_with(y) || y.starts_with(x) {
                return Err("The three folders must be separate".into());
            }
        }
    }
    let new = (sorted.into_bytes(), deleted.into_bytes());
    let recode = recode.into_bytes();
    if new == old && recode == old_recode {
        return Ok(());
    }
    Model::new(con)?; // so the plan's tables exist
    let inside = [&old.0[..], b"/"].concat();
    let t = con.unchecked_transaction()?;
    for (table, column) in [("decisions", "value"), ("decisions", "base"), ("changes", "old"), ("changes", "new")] {
        // decisions has no rowid: change every row holding a value that moves
        let values: Vec<String> = t
            .prepare(&format!("SELECT DISTINCT {column} FROM {table} WHERE field='dest' AND {column} IS NOT NULL"))?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for value in values {
            let path = dec(&value);
            if path == old.0 || path.starts_with(&inside) {
                let moved = enc(&[&new.0[..], &path[old.0.len()..]].concat());
                t.execute(
                    &format!("UPDATE {table} SET {column}=?1 WHERE field='dest' AND {column}=?2"),
                    [moved, value],
                )?;
            }
        }
    }
    for (key, value) in [("sorted", &new.0), ("deleted", &new.1), ("recode", &recode)] {
        t.execute("INSERT OR REPLACE INTO meta VALUES (?1,?2)", params![key, value])?;
    }
    db::touch(&t)?;
    t.commit()?;
    let scanned: bool = con.prepare("SELECT 1 FROM scans WHERE finished IS NOT NULL")?.exists([])?;
    if scanned {
        analyze::propose(con)?;
    }
    Ok(())
}

/// What each step found, for the cards on the Index page.
fn totals(con: &Connection) -> Result<Value> {
    let one = |sql: &str| -> Result<(i64, i64)> { Ok(con.query_row(sql, [], |r| Ok((r.get(0)?, r.get(1)?)))?) };
    let (folders, _) = one("SELECT COUNT(*), 0 FROM nodes WHERE kind='dir' AND present=1 AND path<>CAST('' AS BLOB)")?;
    // each set keeps one copy; hard links share their space, so they are one copy
    let (sets, extra, freed): (i64, i64, i64) = con.query_row(
        "SELECT COUNT(*), COALESCE(SUM(c-1),0), COALESCE(SUM((c-1)*size),0) FROM
           (SELECT size, COUNT(DISTINCT dev||':'||inode) c FROM nodes NOT INDEXED
            WHERE present=1 AND sample_hash IS NOT NULL GROUP BY sample_hash HAVING c>1)",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let (review, review_bytes) = one(
        "SELECT COUNT(*), COALESCE(SUM(size),0) FROM nodes WHERE kind='file' AND present=1
         AND id IN (SELECT node_id FROM candidates)",
    )?;
    let (folder_sets, _) = one("SELECT COUNT(*), 0 FROM folder_sets WHERE kind<>'media'")?;
    let read: bool = con.prepare("SELECT 1 FROM sqlite_master WHERE type='table' AND name='media'")?.exists([])?;
    let seconds: f64 = if read {
        con.query_row(
            "SELECT COALESCE(SUM(m.duration),0.0) FROM media m JOIN nodes n ON n.id=m.node_id AND n.present=1",
            [],
            |r| r.get(0),
        )?
    } else {
        0.0
    };
    let (files, bytes) = one("SELECT COUNT(*), COALESCE(SUM(size),0) FROM nodes WHERE kind='file' AND present=1")?;
    let (projects, _) = one("SELECT COUNT(*), 0 FROM projects")?;
    let (skipped, _) = one("SELECT COUNT(*), 0 FROM issues WHERE scan_id=(SELECT MAX(id) FROM scans)")?;
    Ok(json!({ "files": files, "size": bytes, "projects": projects, "skipped": skipped, "folders": folders, "sets": sets, "extra": extra, "freed": freed, "review": review,
        "review_bytes": review_bytes, "folder_sets": folder_sets, "seconds": seconds }))
}

fn stats(con: &Connection) -> Result<Value> {
    let (files, size): (i64, i64) = con.query_row(
        "SELECT COUNT(*),COALESCE(SUM(size),0) FROM nodes WHERE kind='file' AND present=1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let last: Option<(i64, f64)> = con
        .query_row(
            "SELECT id,finished FROM scans WHERE finished IS NOT NULL ORDER BY id DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let open: Option<i64> =
        con.query_row("SELECT id FROM scans WHERE finished IS NULL", [], |r| r.get(0)).optional()?;
    let scan = open.or(last.map(|l| l.0));
    let issues: Vec<Value> = con
        .prepare("SELECT type,path,detail FROM issues WHERE scan_id=?1 LIMIT 50")?
        .query_map([scan], |r| {
            Ok(json!({ "type": r.get::<_, String>(0)?, "path": name(&r.get::<_, Vec<u8>>(1)?),
                "detail": r.get::<_, String>(2)? }))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let issue_count: i64 = con.query_row("SELECT COUNT(*) FROM issues WHERE scan_id=?1", [scan], |r| r.get(0))?;
    let mut found = serde_json::Map::new();
    let mut q = con.prepare("SELECT status,COUNT(*) FROM projects GROUP BY status")?;
    let mut rows = q.query([])?;
    while let Some(r) = rows.next()? {
        found.insert(r.get(0)?, r.get::<_, i64>(1)?.into());
    }
    Ok(json!({ "projects": found, "totals": totals(con)?, "files": files, "size": size, "finished": last.map(|l| l.1),
        "unfinished": open.is_some(), "issue_count": issue_count, "issues": issues }))
}

/// Copy the database, keeping the last five copies.
pub fn backup(path: &Path) -> Result<()> {
    // opened as it is, without the new version's changes to the tables, so the copy is exactly
    // what the last version left
    let con = Connection::open(path)?;
    con.busy_timeout(std::time::Duration::from_secs(30))?;
    let stamp: String = con.query_row("SELECT strftime('%Y%m%d-%H%M%S','now','localtime')", [], |r| r.get(0))?;
    let prefix = format!("{}.", path.file_name().and_then(OsStr::to_str).ok_or("Database name")?);
    let target = path.with_file_name(format!("{prefix}{stamp}.bak"));
    // owner-only before anything is written into it; VACUUM INTO accepts an empty file
    fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&target)?;
    con.execute("VACUUM INTO ?1", [target.to_str().ok_or("Database path")?])?;
    let folder = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let mut old: Vec<PathBuf> = fs::read_dir(folder)?
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| {
            p.file_name().and_then(OsStr::to_str).is_some_and(|n| n.starts_with(&prefix) && n.ends_with(".bak"))
        })
        .collect();
    old.sort();
    for extra in old.iter().rev().skip(5) {
        fs::remove_file(extra)?;
    }
    Ok(())
}

#[derive(Default)]
struct Shared {
    state: Mutex<Value>,
    /// bytes and files found so far under the top two folder levels, for the live map
    map: Mutex<BTreeMap<Vec<u8>, (u64, u64)>>,
    halt: AtomicBool,
    /// bytes found so far by the folder scan, counted once per folder read
    bytes: AtomicU64,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, Value> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Count what was found in `folder` towards it and the folder above, two levels deep.
    fn found(&self, folder: &[u8], bytes: u64, files: u64) {
        if files == 0 {
            return;
        }
        self.bytes.fetch_add(bytes, Ordering::Relaxed);
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        let mut end = 0;
        for part in folder.split(|&c| c == b'/').take(2) {
            end += part.len() + usize::from(end > 0);
            let total = map.entry(folder[..end].to_vec()).or_default();
            total.0 += bytes;
            total.1 += files;
        }
        if folder.is_empty() {
            let total = map.entry(Vec::new()).or_default();
            total.0 += bytes;
            total.1 += files;
        }
    }

    /// A resumed scan starts the map from what was already read.
    fn found_before(&self, con: &Connection) -> Result<()> {
        let mut read = con.prepare(
            "SELECT path,size FROM nodes WHERE kind='file' AND seen_scan=(SELECT id FROM scans WHERE finished IS NULL)",
        )?;
        let mut rows = read.query([])?;
        while let Some(row) = rows.next()? {
            let path: Vec<u8> = row.get(0)?;
            let folder = path.iter().rposition(|&c| c == b'/').map_or(&path[..0], |at| &path[..at]);
            self.found(folder, row.get::<_, i64>(1)? as u64, 1);
        }
        Ok(())
    }

    /// The largest folders so far, as [path, bytes, files]: enough to draw, however big the archive.
    fn largest(&self) -> Value {
        let map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        for (deep, most) in [(false, 80), (true, 300)] {
            let mut level: Vec<_> = map.iter().filter(|(path, _)| path.contains(&b'/') == deep).collect();
            level.sort_by_key(|(_, total)| std::cmp::Reverse(total.0));
            out.extend(level.into_iter().take(most).map(|(path, total)| json!([name(path), total.0, total.1])));
        }
        out.into()
    }

    fn check(&self) -> Result<()> {
        if self.halt.load(Ordering::SeqCst) {
            return Err(Box::new(Stopped));
        }
        Ok(())
    }

    /// Show where the job is, and stop here if asked to.
    fn set(&self, stage: u8, label: &str, done: u64, total: u64, path: &[u8]) -> Result<()> {
        {
            let mut s = self.state();
            if s["label"] != label {
                s["since"] = db::now().into(); // each step is timed on its own
            }
            for (k, v) in [("stage", json!(stage)), ("label", json!(label)), ("done", json!(done)),
                           ("total", json!(total)), ("path", json!(name(path)))] {
                s[k] = v;
            }
        }
        self.check()
    }
}

pub struct Job {
    db_path: PathBuf,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    /// totals for the Index page: counting every file is slow on a large index, so they are kept
    /// until the data changes (a new generation) or another job starts
    totals: Option<(String, Value)>,
    started: u64,
}

impl Job {
    pub fn new(db_path: &Path) -> Self {
        // a task still "running" belonged to a process that is gone
        if let Ok(con) = db::connect(db_path) {
            let _ = tasks::interrupted(&con);
            let _ = tasks::adopt(&con); // an index made before tasks were recorded
            let _ = tasks::mark_changed(&con); // what an update improved shows as outdated
        }
        Job { db_path: db_path.to_path_buf(), shared: Arc::default(), thread: None, totals: None, started: 0 }
    }

    pub fn running(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }

    /// mode: "run" reads every file again, "update" only what changed, "verify" the sets given.
    pub fn start(&mut self, mode: &str, sets: Vec<String>) -> Result<()> {
        let all = tasks::ORDER.iter().map(|(id, _)| id.to_string()).collect();
        self.begin(mode, sets, all, false)
    }

    /// Run these tasks, in their fixed order. `force` reads again what a task would otherwise keep.
    pub fn begin(&mut self, mode: &str, sets: Vec<String>, run: Vec<String>, force: bool) -> Result<()> {
        if self.running() {
            return Err("Already running".into());
        }
        self.started += 1;
        if !["run", "update", "verify"].contains(&mode) {
            return Err("Unknown mode".into());
        }
        let con = db::connect(&self.db_path)?;
        let chosen = settings(&con)?;
        let before: i64 = con.query_row("SELECT COUNT(*) FROM nodes WHERE present=1", [], |r| r.get(0))?;
        let root = match meta(&con, "root")? {
            Some(saved) => PathBuf::from(OsStr::from_bytes(&saved)),
            None => PathBuf::from(chosen["root"].as_str().unwrap_or("")),
        };
        if root.as_os_str().is_empty() || !root.is_dir() {
            return Err("Choose a folder in Settings first (is the drive mounted?)".into());
        }
        self.shared = Arc::default();
        // time already spent on an interrupted run counts, so the clock carries on from there
        let spent: f64 = con
            .query_row("SELECT COALESCE(SUM(seconds),0) FROM tasks WHERE status='partial'", [], |r| r.get(0))
            .unwrap_or(0.0);
        *self.shared.state() = json!({ "stage": 0, "label": "Starting", "done": 0, "total": 0, "files": 0,
            "folders": 0, "path": "", "started": db::now() - spent, "since": db::now(), "expected": before,
            "plan": run, "tasks": tasks::list(&con)?, "totals": totals(&con)? });
        let (shared, db_path, mode) = (self.shared.clone(), self.db_path.clone(), mode.to_string());
        self.thread = Some(std::thread::spawn(move || {
            if chosen["fullspeed"] != true {
                load::background();
            }
            let outcome = work(&shared, &db_path, &root, &mode, &chosen, &sets, &run, force);
            let mut s = shared.state();
            s["load"] = Value::Null;
            match outcome {
                Ok(label) => {
                    s["stage"] = 6.into();
                    s["label"] = label.into();
                }
                Err(e) if e.is::<Stopped>() => s["label"] = "Stopped. Update picks up where it left off.".into(),
                Err(e) => {
                    s["label"] = "Failed".into();
                    s["error"] = e.to_string().into();
                }
            }
        }));
        Ok(())
    }

    pub fn stop(&self) {
        self.shared.halt.store(true, Ordering::SeqCst);
    }

    /// Work out the totals the Index page shows now, so the first request does not wait for them.
    pub fn warm(&mut self, con: &Connection) -> Result<()> {
        let key = format!("{:?} {}", meta(con, "generation")?, self.started);
        self.totals = Some((key, stats(con)?));
        Ok(())
    }

    /// The Index and Setup requests.
    pub fn request(&mut self, con: &Connection, route: &str, a: &Value) -> Result<Value> {
        let text = |k: &str, other: &'static str| a[k].as_str().unwrap_or(other).to_string();
        match route {
            "index" => {}
            "index_start" => {
                let mode = text("mode", "");
                // the legacy buttons run every task that is switched on
                let mut run = tasks::choose(con, &json!({}))?;
                if settings(con)?["hash"] == false {
                    run.retain(|id| id != "ends" && id != "samples");
                }
                if mode == "verify" {
                    run.clear();
                }
                self.begin(&mode, Vec::new(), run, false)?
            }
            "index_stop" => self.stop(),
            "index_rules" => {}
            "index_enable" => {
                if self.running() {
                    return Err("Stop indexing first".into());
                }
                let on = a["enabled"].as_bool().ok_or("On or off?")?;
                tasks::enable(con, a["id"].as_str(), a["phase"].as_str(), on)?;
            }
            "index_run" => {
                let run = tasks::choose(con, a)?;
                self.begin("update", Vec::new(), run, a["force"] == true)?;
            }
            "index_rule" => {
                if self.running() {
                    return Err("Stop indexing first".into());
                }
                let id = a["id"].as_str().ok_or("Which rule?")?;
                let task = Rules::set(con, id, a)?;
                tasks::stale(con, task)?;
            }
            "index_settings" => {
                if self.running() {
                    return Err("Stop indexing first".into());
                }
                save_link(con, &text("link", ""), &text("base", ""))?;
                save_folders(con, &text("sorted", "sorted"), &text("deleted", "_deleted"), &text("recode", "re-encode"))?;
                save(con, &self.db_path, a)?;
            }
            _ => return Err("Unknown request".into()),
        }
        let running = self.running();
        let mut job = self.shared.state().clone();
        if job.is_null() {
            job = json!({});
        }
        let load = job.as_object_mut().and_then(|j| j.remove("load")).filter(|_| running);
        if running {
            job["elapsed"] = (db::now() - job["started"].as_f64().unwrap_or(0.0)).into();
            job["step"] = (db::now() - job["since"].as_f64().unwrap_or(0.0)).into();
        }
        job["bytes"] = self.shared.bytes.load(Ordering::Relaxed).into();
        let mut out = json!({ "running": running, "job": job, "load": load });
        if running && a["map"] != false {
            out["map"] = self.shared.largest();
        }
        if !running {
            // the database is busy while indexing
            let mut chosen = settings(con)?;
            let (sorted, deleted) = db::folders(con)?;
            chosen["sorted"] = name(&sorted).into();
            chosen["deleted"] = name(&deleted).into();
            chosen["recode"] = name(&db::recode_folder(con)?).into();
            chosen["link"] = link(con)?;
            out["settings"] = chosen;
            let key = format!("{:?} {}", meta(con, "generation")?, self.started);
            match &self.totals {
                Some((k, v)) if *k == key => out["stats"] = v.clone(),
                _ => {
                    let fresh = stats(con)?;
                    self.totals = Some((key, fresh.clone()));
                    out["stats"] = fresh;
                }
            }
            out["tasks"] = tasks::list(con)?.into();
            if route.starts_with("index_rule") {
                let rules = Rules::load(con)?;
                out["rules"] = rules.json();
                // the counts walk every file: the server makes them on its own connection, off the shared lock
            }
        }
        Ok(out)
    }
}

/// Run one task and record how it went: done with a count, partial after a stop, or failed.
fn step<T>(shared: &Shared, con: &Connection, id: &str, count: impl FnOnce(&Connection) -> Result<i64>, run: impl FnOnce() -> Result<T>) -> Result<T> {
    // the page shows every task while the job runs, so keep its copy current
    let show = || {
        if let Ok(list) = tasks::list(con) {
            shared.state()["tasks"] = list.into();
        }
    };
    tasks::begin(con, id)?;
    show();
    let out = match run() {
        Ok(out) => {
            tasks::finish(con, id, count(con)?)?;
            // the cards of finished steps can be opened while the rest runs
            let found = totals(con)?;
            shared.state()["totals"] = found;
            Ok(out)
        }
        Err(e) => {
            let (status, detail) = if e.is::<Stopped>() { ("partial", String::new()) } else { ("failed", e.to_string()) };
            tasks::stop(con, id, status, &detail)?;
            Err(e)
        }
    };
    show();
    out
}

#[allow(clippy::too_many_arguments)]
fn work(shared: &Shared, db_path: &Path, root: &Path, mode: &str, chosen: &Value, sets: &[String], run: &[String], force: bool) -> Result<String> {
    let wants = |id: &str| run.iter().any(|r| r == id);
    // what suggestions and the view are made from is rebuilt, never lost: a backup is for the rest
    if mode == "verify" || ["scan", "ends", "samples", "projects"].iter().any(|id| wants(id)) {
        if !crate::server::backup_is_current(db_path) {
            shared.set(0, "Backing up the database", 0, 0, b"")?;
            backup(db_path)?;
        }
    }
    let (con, root) = scan::open(root, db_path)?;
    let open: bool = con.prepare("SELECT 1 FROM scans WHERE finished IS NULL")?.exists([])?;
    if mode == "run" && !open {
        // read every file again
        con.execute("UPDATE nodes SET partial_hash=NULL, sample_hash=NULL, full_hash=NULL", [])?;
    }
    let mut governor = Governor::new(chosen["autopause"].as_bool().unwrap_or(true), Machine::default()).full_speed(chosen["fullspeed"] == true);
    // eases off or waits while the server is busy; nothing is left uncommitted when this is called
    let mut breathe = || {
        governor.step(&|| shared.check(), &|level, why| {
            shared.state()["load"] = json!({ "level": level, "why": why });
        })
    };
    // a resumed scan carries on counting from what it already read
    let mut found: u64 = con
        .query_row("SELECT COUNT(*) FROM nodes WHERE seen_scan=(SELECT id FROM scans WHERE finished IS NULL) AND path<>X''", [], |r| r.get::<_, i64>(0))
        .unwrap_or(0) as u64;
    let skip: HashSet<Vec<u8>> = chosen["skip"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(|s| s.as_bytes().to_vec()))
        .collect();
    let mut reading = |p: scan::Progress| -> Result<()> {
        match p {
            scan::Progress::Folder { done, entries, files, bytes, path } => {
                shared.found(path, bytes, files);
                found += entries;
                {
                    let mut s = shared.state();
                    s["files"] = found.into();
                    s["folders"] = done.into();
                }
                shared.set(1, "Reading folders", done, 0, path)?;
            }
            scan::Progress::Hash { sampling, done, total, found, path } => {
                shared.state()["found"] = found.into();
                let label = if sampling { "Sampling likely duplicates" } else { "Comparing files" };
                shared.set(2, label, done, total, path)?;
            }
            scan::Progress::Media { done, total, path } => {
                shared.set(3, "Reading media details", done, total, path)?;
            }
            scan::Progress::Verify { done, total, path } => {
                shared.set(2, "Verifying duplicates", done, total, path)?;
            }
            scan::Progress::Chunk => shared.check()?,
        }
        breathe()
    };
    if mode == "verify" {
        let (proven, differ) = scan::verify(&con, &root, sets, &mut reading)?;
        if !differ.is_empty() {
            analyze::find_candidates(&con)?;
            folders::find(&con, &root)?;
        }
        let mut label = format!("{proven} duplicate set{} proven identical", if proven == 1 { "" } else { "s" });
        if !differ.is_empty() {
            label += &format!("; {} files differ and are no longer marked to delete", differ.len());
        }
        return Ok(label);
    }
    if !wants("scan") && !con.prepare("SELECT 1 FROM scans WHERE finished IS NOT NULL")?.exists([])? {
        return Err("Read the folders first".into());
    }
    let count = |sql: &'static str| move |con: &Connection| -> Result<i64> { Ok(con.query_row(sql, [], |r| r.get(0))?) };
    for (id, _) in tasks::ORDER {
        if !wants(id) {
            continue;
        }
        match id {
            "scan" => {
                shared.found_before(&con)?;
                step(shared, &con, id, count("SELECT COUNT(*) FROM nodes WHERE kind='file' AND present=1"), || {
                    scan::scan(&con, &root, &skip, &mut reading)
                })?;
            }
            "ends" => {
                if force {
                    // the ends decide which files are sampled, so everything built on them goes too
                    con.execute("UPDATE nodes SET partial_hash=NULL, sample_hash=NULL, full_hash=NULL", [])?;
                }
                step(shared, &con, id, count("SELECT COUNT(*) FROM nodes WHERE partial_hash IS NOT NULL AND present=1"), || {
                    scan::hash_ends(&con, &root, &mut reading)
                })?;
            }
            "samples" => {
                if force {
                    con.execute("UPDATE nodes SET sample_hash=NULL", [])?;
                }
                step(shared, &con, id, count("SELECT COUNT(*) FROM nodes WHERE sample_hash IS NOT NULL AND present=1"), || {
                    scan::hash_samples(&con, &root, &mut reading)
                })?;
            }
            "media" => {
                // part of a bigger run, it waits quietly until ffprobe is there; asked for alone, it says so
                if run.len() > 1 && probe::find("ffprobe").is_none() {
                    continue;
                }
                shared.set(3, "Reading media details", 0, 0, b"")?;
                step(shared, &con, id, count("SELECT COUNT(*) FROM media WHERE error IS NULL"), || {
                    probe::read(&con, &root, force, &mut reading)
                })?;
            }
            "projects" => {
                shared.set(4, "Reading projects", 0, 0, b"")?;
                if force {
                    con.execute("DELETE FROM project_cache", [])?;
                }
                step(shared, &con, id, count("SELECT COUNT(*) FROM projects"), || {
                    projects::read(&con, &root, &mut |done, total, path| {
                        shared.set(4, "Reading projects", done as u64, total as u64, path)
                    })
                })?;
            }
            "candidates" => {
                shared.set(4, "Finding candidates", 0, 0, b"")?;
                step(shared, &con, id, count("SELECT COUNT(*) FROM candidates"), || analyze::find_candidates(&con))?;
            }
            "slim" => {
                shared.set(4, "Finding files projects can make again", 0, 0, b"")?;
                step(shared, &con, id, count("SELECT COUNT(*) FROM candidates WHERE category='regen'"), || {
                    slim::find(&con, &root)?;
                    Ok(())
                })?;
            }
            "folders" => {
                shared.set(4, "Comparing whole folders and projects", 0, 0, b"")?;
                step(shared, &con, id, count("SELECT COUNT(*) FROM folder_sets"), || folders::find(&con, &root))?;
            }
            "moves" => {
                shared.set(4, "Suggesting folders", 0, 0, b"")?;
                step(shared, &con, id, count("SELECT COUNT(*) FROM proposals"), || analyze::propose(&con))?;
            }
            "build" => {
                shared.set(5, "Building the view", 0, 0, b"")?;
                step(shared, &con, id, |_: &Connection| Ok(1), || Model::new(&con).map(|_| ()))?;
            }
            _ => {}
        }
    }
    Ok("Finished".into())
}
