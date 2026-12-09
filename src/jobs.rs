//! Indexing run from the interface, in a background thread. Source files are only read.
use std::collections::{BTreeMap, HashSet};
use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

use crate::browse::name;
use crate::load::{self, Governor, Machine};
use crate::plan::{dec, enc, Model};
use crate::{analyze, db, projects, scan, Result};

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
    let mut out = json!({ "root": "", "hash": true, "skip": [], "autopause": true });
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
        "hash": a["hash"].as_bool().unwrap_or(false), "autopause": a["autopause"].as_bool().unwrap_or(true) });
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
fn save_folders(con: &Connection, sorted: &str, deleted: &str) -> Result<()> {
    let old = db::folders(con)?;
    let root = settings(con)?["root"].as_str().unwrap_or("").to_string();
    let (sorted, deleted) = (relative(&root, sorted, "sorted")?, relative(&root, deleted, "delete")?);
    let (a, b) = (format!("{}/", sorted.to_lowercase()), format!("{}/", deleted.to_lowercase()));
    if a.starts_with(&b) || b.starts_with(&a) {
        return Err("The two folders must be separate".into());
    }
    let new = (sorted.into_bytes(), deleted.into_bytes());
    if new == old {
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
    for (key, value) in [("sorted", &new.0), ("deleted", &new.1)] {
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
    Ok(json!({ "projects": found, "files": files, "size": size, "finished": last.map(|l| l.1),
        "unfinished": open.is_some(), "issue_count": issue_count, "issues": issues }))
}

/// Copy the database, keeping the last five copies.
pub fn backup(path: &Path) -> Result<()> {
    let con = db::connect(path)?;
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
}

impl Job {
    pub fn new(db_path: &Path) -> Self {
        Job { db_path: db_path.to_path_buf(), shared: Arc::default(), thread: None }
    }

    pub fn running(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }

    /// mode: "run" reads every file again, "update" only what changed, "verify" the sets given.
    pub fn start(&mut self, mode: &str, sets: Vec<String>) -> Result<()> {
        if self.running() {
            return Err("Already running".into());
        }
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
        *self.shared.state() = json!({ "stage": 0, "label": "Starting", "done": 0, "total": 0, "files": 0,
            "path": "", "started": db::now(), "since": db::now(), "expected": before });
        let (shared, db_path, mode) = (self.shared.clone(), self.db_path.clone(), mode.to_string());
        self.thread = Some(std::thread::spawn(move || {
            load::background();
            let outcome = work(&shared, &db_path, &root, &mode, &chosen, &sets);
            let mut s = shared.state();
            s["load"] = Value::Null;
            match outcome {
                Ok(label) => {
                    s["stage"] = 5.into();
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

    /// The Index and Setup requests.
    pub fn request(&mut self, con: &Connection, route: &str, a: &Value) -> Result<Value> {
        let text = |k: &str, other: &'static str| a[k].as_str().unwrap_or(other).to_string();
        match route {
            "index" => {}
            "index_start" => self.start(&text("mode", ""), Vec::new())?,
            "index_stop" => self.stop(),
            "index_settings" => {
                if self.running() {
                    return Err("Stop indexing first".into());
                }
                save_folders(con, &text("sorted", "sorted"), &text("deleted", "_deleted"))?;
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
            out["settings"] = chosen;
            out["stats"] = stats(con)?;
        }
        Ok(out)
    }
}

fn work(shared: &Shared, db_path: &Path, root: &Path, mode: &str, chosen: &Value, sets: &[String]) -> Result<String> {
    shared.set(0, "Backing up the database", 0, 0, b"")?;
    backup(db_path)?;
    let (con, root) = scan::open(root, db_path)?;
    let open: bool = con.prepare("SELECT 1 FROM scans WHERE finished IS NULL")?.exists([])?;
    if mode == "run" && !open {
        // read every file again
        con.execute("UPDATE nodes SET partial_hash=NULL, sample_hash=NULL, full_hash=NULL", [])?;
    }
    let mut governor = Governor::new(chosen["autopause"].as_bool().unwrap_or(true), Machine::default());
    // eases off or waits while the server is busy; nothing is left uncommitted when this is called
    let mut breathe = || {
        governor.step(&|| shared.check(), &|level, why| {
            shared.state()["load"] = json!({ "level": level, "why": why });
        })
    };
    let mut found = 0;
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
                shared.state()["files"] = found.into();
                shared.set(1, "Reading folders", done, 0, path)?;
            }
            scan::Progress::Hash { sampling, done, total, path } => {
                let label = if sampling { "Sampling likely duplicates" } else { "Comparing files" };
                shared.set(2, label, done, total, path)?;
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
        }
        let mut label = format!("{proven} duplicate set{} proven identical", if proven == 1 { "" } else { "s" });
        if !differ.is_empty() {
            label += &format!("; {} files differ and are no longer marked to delete", differ.len());
        }
        return Ok(label);
    }
    shared.found_before(&con)?;
    scan::scan(&con, &root, &skip, &mut reading)?;
    if chosen["hash"].as_bool().unwrap_or(true) {
        scan::hash_candidates(&con, &root, &mut reading)?;
    }
    projects::read(&con, &root, &mut |done, total, path| {
        shared.set(3, "Reading projects", done as u64, total as u64, path)
    })?;
    shared.set(3, "Finding candidates", 0, 0, b"")?;
    analyze::find_candidates(&con)?;
    shared.set(3, "Suggesting folders", 0, 0, b"")?;
    analyze::propose(&con)?;
    shared.set(4, "Building the view", 0, 0, b"")?;
    Model::new(&con)?.seed()?;
    Ok("Finished".into())
}
