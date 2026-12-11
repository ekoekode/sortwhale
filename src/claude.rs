//! What an agent may do: read the whole index (names, sizes, hashes, plans, duplicates, projects,
//! suggestions, branches) with SQL and the app's own read requests, and queue changes to any plan
//! on a branch of its own for you to merge. It never reads or downloads file contents, and
//! never moves, renames or deletes real files. Your own decisions stay locked.
use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::limits::Limit;
use rusqlite::types::ValueRef;
use rusqlite::{params, Connection, OpenFlags};
use serde_json::{json, Value};

use crate::browse::{name, raw};
use crate::plan::{edit, Edit, Model, CLAUDE};
use crate::Result;

/// The app's own read requests an agent may make (never previews or file contents).
pub const READ: [&str; 30] = ["project_dates", "keeper_rules", "rules_preview", "only_here", "leftovers", "protected", "spare", "folder_sets", "years", "media_summary", "recode_list", "list", "search", "info", "tags", "moves", "projects", "folders", "deletions",
    "duplicates", "diff", "tiers", "pile", "conflicts", "history", "changes", "branches", "branch_changes", "compare", "index"];

const MOST_ROWS: usize = 200;
const MOST_BYTES: usize = 2_000_000; // in one reply: the server has little memory
const MOST_MATCHES: usize = 200_000;
const PATIENCE: Duration = Duration::from_secs(30);

pub fn copy_path(database: &Path) -> PathBuf {
    let mut p = database.as_os_str().to_owned();
    p.push(".claude");
    PathBuf::from(p)
}

/// Count every change to decisions, so the copy is rebuilt only when something moved on.
pub fn prepare(con: &Connection) -> Result<()> {
    crate::probe::prepare(con)?; // the copy reads media details even before any are read
    for event in ["INSERT", "UPDATE", "DELETE"] {
        con.execute_batch(&format!(
            "CREATE TRIGGER IF NOT EXISTS edits_{event} AFTER {event} ON decisions BEGIN
               INSERT OR REPLACE INTO meta VALUES ('edits',
                 COALESCE((SELECT value FROM meta WHERE key='edits'),0)+1);
             END;"
        ))?;
    }
    Ok(())
}

/// Bring the read-only copy up to date. It is built beside the old one and swapped in.
pub fn refresh(model: &Model, database: &Path) -> Result<()> {
    model.refresh()?;
    let stamp = format!("v3 {:?} {} {:?}", model.meta("generation")?, model.open_line()?, model.meta("edits")?);
    let target = copy_path(database);
    if target.exists() && model.meta("copied")?.as_deref() == Some(&stamp) {
        return Ok(());
    }
    let mut new = target.clone().into_os_string();
    new.push(".new");
    let new = PathBuf::from(new);
    let _ = fs::remove_file(&new);
    OpenOptions::new().write(true).create_new(true).mode(0o600).open(&new)?;
    let con = model.con;
    con.execute("ATTACH DATABASE ?1 AS red", [new.to_str().ok_or("Database path")?])?;
    let built = fill(model);
    con.execute_batch("DETACH DATABASE red")?;
    built?;
    fs::rename(&new, &target)?;
    model.set_meta("copied", &stamp)
}

fn fill(model: &Model) -> Result<()> {
    let con = model.con;
    let said = model.rows(model.open_line()?)?;
    let yours: HashSet<i64> = said.iter().filter(|(_, v)| v.1 == "user").map(|(k, _)| k.0).collect();
    let t = con.unchecked_transaction()?;
    t.execute_batch(
        "CREATE TABLE red.files (id INTEGER PRIMARY KEY, path TEXT, planned TEXT, kind TEXT,
         size INTEGER, modified TEXT, categories TEXT, delete_marked INTEGER, score INTEGER,
         reason TEXT, note TEXT, verified INTEGER, locked INTEGER, hash TEXT,
         private INTEGER, partial_hash TEXT, full_hash TEXT, duplicate INTEGER, modified_ns INTEGER,
         container TEXT, duration REAL, v_codec TEXT, width INTEGER, height INTEGER, fps REAL, bit_rate INTEGER,
         bit_depth INTEGER, a_codec TEXT, a_bit_rate INTEGER, channels INTEGER, sample_rate INTEGER)",
    )?;
    {
        let mut q = t.prepare(
            "SELECT n.id,n.path,e.vpath,e.isdir,e.size,
             strftime('%Y-%m-%d',e.mtime,'unixepoch','localtime'),e.cats,e.dele,e.score,e.ver,n.sample_hash,e.priv,n.partial_hash,n.full_hash,n.mtime_ns,
             m.container,m.duration,m.v_codec,m.width,m.height,m.fps,m.bit_rate,m.bit_depth,m.a_codec,m.a_bit_rate,m.channels,m.sample_rate
             FROM eff e JOIN nodes n ON n.id=e.id LEFT JOIN media m ON m.node_id=n.id WHERE n.parent_id IS NOT NULL",
        )?;
        let mut put = t.prepare("INSERT INTO red.files VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26,?27,?28,?29,?30,?31)")?;
        let mut rows = q.query([])?;
        while let Some(r) = rows.next()? {
            let id: i64 = r.get(0)?;
            let text = |field: &str| said.get(&(id, field.to_string())).map(|s| s.0.clone());
            put.execute(params![
                id,
                name(&r.get::<_, Vec<u8>>(1)?),
                name(&r.get::<_, Vec<u8>>(2)?),
                if r.get::<_, bool>(3)? { "dir" } else { "file" },
                r.get::<_, i64>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, bool>(7)?,
                r.get::<_, Option<i64>>(8)?,
                text("reason"),
                text("note"),
                r.get::<_, bool>(9)?,
                yours.contains(&id),
                r.get::<_, Option<String>>(10)?,
                r.get::<_, bool>(11)?,
                r.get::<_, Option<String>>(12)?,
                r.get::<_, Option<String>>(13)?,
                r.get::<_, String>(6)?.split(',').any(|c| c == "duplicate"),
                r.get::<_, Option<i64>>(14)?,
                r.get::<_, Option<String>>(15)?,
                r.get::<_, Option<f64>>(16)?,
                r.get::<_, Option<String>>(17)?,
                r.get::<_, Option<i64>>(18)?,
                r.get::<_, Option<i64>>(19)?,
                r.get::<_, Option<f64>>(20)?,
                r.get::<_, Option<i64>>(21)?,
                r.get::<_, Option<i64>>(22)?,
                r.get::<_, Option<String>>(23)?,
                r.get::<_, Option<i64>>(24)?,
                r.get::<_, Option<i64>>(25)?,
                r.get::<_, Option<i64>>(26)?,
            ])?;
        }
    }
    t.commit()?;
    Ok(())
}

/// A connection that can only read the read-only copy.
fn reader(database: &Path) -> Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let con = Connection::open_with_flags(copy_path(database), flags)?;
    con.set_limit(Limit::SQLITE_LIMIT_LENGTH, 1_000_000)?;
    con.set_limit(Limit::SQLITE_LIMIT_ATTACHED, 0)?;
    con.authorizer(Some(|c: AuthContext| match c.action {
        AuthAction::Select | AuthAction::Read { .. } | AuthAction::Function { .. } | AuthAction::Recursive => {
            Authorization::Allow
        }
        _ => Authorization::Deny,
    }));
    let started = Instant::now();
    con.progress_handler(10_000, Some(move || started.elapsed() > PATIENCE));
    Ok(con)
}

pub fn query(database: &Path, sql: &str) -> Result<Value> {
    let con = reader(database)?;
    let mut q = con.prepare(sql)?;
    let columns: Vec<String> = q.column_names().into_iter().map(String::from).collect();
    let mut rows = q.query([])?;
    let (mut out, mut bytes, mut truncated) = (Vec::new(), 0, false);
    while let Some(r) = rows.next()? {
        if out.len() == MOST_ROWS || bytes > MOST_BYTES {
            truncated = true;
            break;
        }
        let mut row = Vec::new();
        for i in 0..columns.len() {
            row.push(match r.get_ref(i)? {
                ValueRef::Null => Value::Null,
                ValueRef::Integer(n) => n.into(),
                ValueRef::Real(n) => n.into(),
                ValueRef::Text(t) | ValueRef::Blob(t) => {
                    bytes += t.len();
                    String::from_utf8_lossy(t).into_owned().into()
                }
            });
        }
        out.push(Value::Array(row));
    }
    Ok(json!({ "columns": columns, "rows": out, "truncated": truncated }))
}

/// (id, path) of the rows a WHERE clause picks.
pub fn matching(database: &Path, clause: &str) -> Result<Vec<(i64, String)>> {
    let con = reader(database)?;
    let mut q = con.prepare(&format!("SELECT id,path FROM files WHERE {clause}"))?;
    let mut rows = q.query([])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        if out.len() == MOST_MATCHES {
            return Err("More than 200,000 matches; narrow the filter".into());
        }
        out.push((r.get(0)?, r.get(1)?));
    }
    Ok(out)
}

/// Edit the plan for the matched rows; previews unless `apply`.
pub fn change(model: &Model, rows: &[(i64, String)], a: &Value) -> Result<Value> {
    model.refresh()?;
    let action = a["action"].as_str().unwrap_or("");
    let label: String = a["label"].as_str().unwrap_or("Claude").chars().take(200).collect();
    let value = a["value"].as_str().map(String::from).or_else(|| a["value"].as_i64().map(|n| n.to_string()));
    let apply = a["apply"] == true;
    let paths: HashSet<&str> = rows.iter().map(|r| r.1.as_str()).collect();
    // a selected folder already carries its contents when it moves
    let covered = |mut path: &str| {
        while let Some((above, _)) = path.rsplit_once('/') {
            if paths.contains(above) {
                return true;
            }
            path = above;
        }
        false
    };
    let all: Vec<i64> = rows.iter().map(|r| r.0).collect();
    let outermost: Vec<i64> = rows.iter().filter(|r| !covered(&r.1)).map(|r| r.0).collect();
    let mut matched = all.len();
    let edits: Vec<Edit> = match action {
        "accept_move" | "reject_move" => {
            let own: HashSet<i64> = model.id_list("SELECT node_id FROM proposals", &[])?.into_iter().collect();
            let ids: Vec<i64> =
                rows.iter().filter(|r| own.contains(&r.0) || !covered(&r.1)).map(|r| r.0).collect();
            matched = ids.len();
            if action == "accept_move" { model.accept_edits(&ids)? } else { model.reject_edits(&ids)? }
        }
        "move" | "rename" => {
            let value = value.ok_or("move and rename need a value")?;
            matched = outermost.len();
            let (into, rename) = if action == "move" { (value.as_str(), None) } else { ("", Some(raw(&value))) };
            model.move_edits(&outermost, &[], &raw(into), rename.as_deref())?
        }
        "mark_delete" | "keep" => {
            let mark = if action == "keep" { "0" } else { "1" };
            all.iter().map(|&i| edit(i, "delete", Some(mark))).collect()
        }
        "score" => {
            let reason = a["reason"].as_str().filter(|r| !r.is_empty());
            let score = value.filter(|v| v.parse::<u8>().is_ok_and(|n| (1..=10).contains(&n)));
            let (Some(score), Some(reason)) = (score, reason) else {
                return Err("score needs a value from 1 to 10 and a reason".into());
            };
            all.iter()
                .flat_map(|&i| [edit(i, "score", Some(&score)), edit(i, "reason", Some(reason))])
                .collect()
        }
        "note" => all.iter().map(|&i| edit(i, "note", value.as_deref())).collect(),
        _ => return Err("Unknown action".into()),
    };
    let done = model.apply_as(CLAUDE, &label, &edits, &HashMap::new(), !apply)?;
    let mut out = json!({ "changes": done.changes, "locked": done.locked, "matched": matched, "applied": apply });
    if let Some(branch) = done.branch {
        out["branch"] = branch.into();
    }
    Ok(out)
}

/// Suggested moves and editing projects.
pub fn suggestions(model: &Model, project: &str) -> Result<Value> {
    model.refresh()?;
    let con = model.con;
    let mut visible = con.prepare("SELECT n.path FROM eff e JOIN nodes n ON n.id=e.id WHERE e.id=?1")?;
    let mut path_of = |id: i64| -> Result<Option<String>> {
        let mut rows = visible.query([id])?;
        Ok(match rows.next()? {
            Some(r) => Some(name(&r.get::<_, Vec<u8>>(0)?)),
            None => None,
        })
    };
    let split: HashSet<i64> = model.broken()?.iter().filter_map(|b| b["clip_id"].as_i64()).collect();
    let groups: Vec<(i64, String, String)> = con
        .prepare("SELECT id,name,status FROM groups")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let wanted = project.to_lowercase();
    let mut found = Vec::new();
    let mut members = con.prepare("SELECT node_id,role FROM members WHERE group_id=?1")?;
    for (id, title, status) in groups {
        if found.len() == if project.is_empty() { MOST_ROWS } else { 5 } {
            break;
        }
        let all: Vec<(i64, String)> =
            members.query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        let (mut files, mut projects, mut parted, mut hidden) = (Vec::new(), String::new(), 0, false);
        for (node, role) in all {
            match path_of(node)? {
                None => hidden |= false,
                Some(path) => {
                    if role == "project" {
                        projects += &path.to_lowercase();
                        projects.push(' ');
                    }
                    parted += usize::from(split.contains(&node));
                    files.push(json!({ "id": node, "path": path, "role": role, "split": split.contains(&node) }));
                }
            }
        }
        if hidden || files.is_empty() || !projects.contains(&wanted) {
            continue;
        }
        let listed = if project.is_empty() {
            json!(files.len())
        } else {
            json!(files.into_iter().take(2000).collect::<Vec<_>>())
        };
        found.push(json!({ "name": title, "status": status, "files": listed, "split": parted }));
    }
    if !project.is_empty() {
        return Ok(json!({ "projects": found }));
    }
    let moves = model.moves("", "", "", "size", b"", true)?;
    let rows: Vec<Value> = moves["rows"]
        .as_array()
        .into_iter()
        .flatten()
        .take(MOST_ROWS)
        .map(|r| {
            json!({ "id": r["id"], "path": r["path"], "dest": r["dest"], "reason": r["reason"],
                "state": r["state"], "size": r["size"] })
        })
        .collect();
    let mut queued = Vec::new();
    if let Ok(branch) = model.claude_branch().and_then(|b| model.branch_changes(&b, usize::MAX)) {
        for c in branch {
            if queued.len() < MOST_ROWS && path_of(c.node)?.is_some() {
                queued.push(json!({ "id": c.node, "field": c.field, "value": c.value }));
            }
        }
    }
    Ok(json!({ "queued_for_review": queued, "moves": rows, "total_moves": moves["total"], "projects": found }))
}

/// Everything a request needs from the database before the shared lock can be let go.
pub fn answer(database: &Path, model: &Model, route: &str, a: &Value) -> Result<Value> {
    match route {
        "suggestions" => suggestions(model, a["project"].as_str().unwrap_or("")),
        "change" => {
            // any plan or branch: its edits wait on a branch of that plan, and your open plan is put back
            let before = model.open_line()?;
            if let Some(name) = a["plan"].as_str().filter(|n| !n.is_empty()) {
                model.open_id(model.id_of(name)?)?;
            }
            let out = (|| {
                refresh(model, database)?;
                let rows = matching(database, a["where"].as_str().ok_or("change needs a where clause")?)?;
                change(model, &rows, a)
            })();
            model.open_id(before)?;
            out
        }
        _ if READ.contains(&route) => Err("Handled by the server".into()),
        _ => Err("Unknown request".into()),
    }
}

/// What goes into the copy an agent may keep, besides `files`. Named one by one: settings, keys
/// and anything added later stay on the server unless listed here.
const SHARED: [&str; 22] = ["candidates", "proposals", "projects", "refs", "groups", "members", "folder_sets", "folder_members",
    "covered", "protected", "regen", "issues", "scans", "tasks", "lines", "decisions", "change_sets", "changes", "reencodes",
    "runs", "steps", "skips"];

/// One SQLite database of the whole index, gzipped, for an agent to query on its own computer.
/// Names, marks and history only; no file contents.
pub fn export(model: &Model, database: &Path) -> Result<(fs::File, u64)> {
    refresh(model, database)?;
    let beside = |end: &str| {
        let mut p = database.as_os_str().to_owned();
        p.push(end);
        PathBuf::from(p)
    };
    let (plain, packed) = (beside(".export"), beside(".export.gz"));
    let made = (|| -> Result<(fs::File, u64)> {
        let _ = fs::remove_file(&plain);
        let _ = fs::remove_file(&packed);
        OpenOptions::new().write(true).create_new(true).mode(0o600).open(&plain)?;
        fs::copy(copy_path(database), &plain)?;
        let con = model.con;
        con.execute("ATTACH DATABASE ?1 AS out", [plain.to_str().ok_or("Database path")?])?;
        let added = share(model);
        con.execute_batch("DETACH DATABASE out")?;
        added?;
        let out = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&packed)?;
        let mut gz = flate2::write::GzEncoder::new(out, flate2::Compression::fast());
        std::io::copy(&mut fs::File::open(&plain)?, &mut gz)?;
        gz.finish()?;
        let file = fs::File::open(&packed)?;
        let length = file.metadata()?.len();
        Ok((file, length))
    })();
    let _ = fs::remove_file(&plain);
    let _ = fs::remove_file(&packed); // an open file stays readable until it is sent
    made
}

fn share(model: &Model) -> Result<()> {
    let con = model.con;
    let t = con.unchecked_transaction()?;
    for table in SHARED {
        let columns: Vec<String> = t
            .prepare("SELECT name FROM pragma_table_info(?1)")?
            .query_map([table], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        if columns.is_empty() {
            continue; // made the first time it is needed
        }
        let select: Vec<String> = columns
            .iter()
            .map(|c| match (table, c.as_str()) {
                // planned places are kept as hex; give them as paths
                ("decisions", "value" | "base") | ("changes", "old" | "new") => format!(
                    "CASE WHEN field='dest' AND \"{c}\" IS NOT NULL THEN CAST(unhex(\"{c}\") AS TEXT) ELSE \"{c}\" END AS \"{c}\""
                ),
                _ => format!("CASE typeof(\"{c}\") WHEN 'blob' THEN CAST(\"{c}\" AS TEXT) ELSE \"{c}\" END AS \"{c}\""),
            })
            .collect();
        t.execute_batch(&format!("CREATE TABLE out.\"{table}\" AS SELECT {} FROM main.\"{table}\"", select.join(",")))?;
    }
    t.execute_batch(
        "CREATE INDEX out.files_path ON files(path); CREATE INDEX out.files_hash ON files(hash);
         CREATE TABLE out.about (key TEXT PRIMARY KEY, value TEXT)",
    )?;
    for (key, value) in [("open_plan", model.name_of(model.open_line()?)?), ("made", crate::db::now().to_string())] {
        t.execute("INSERT INTO out.about VALUES (?1,?2)", params![key, value])?;
    }
    t.commit()?;
    Ok(())
}

/// So a stale copy from before never outlives turning Claude's access off.
pub fn remove(database: &Path) {
    let _ = fs::remove_file(copy_path(database));
    let _ = fs::remove_file(beside(database, ".index-export"));
    let _ = fs::remove_file(beside(database, ".index-export.gz"));
    let mut state = index_export();
    if state.of.as_deref() == Some(database) {
        *state = IDLE;
    }
}

fn beside(database: &Path, end: &str) -> PathBuf {
    let mut p = database.as_os_str().to_owned();
    p.push(end);
    PathBuf::from(p)
}

/// A copy of the index itself, as the program reads it (so `serve` opens it on a Mac), built in the
/// background with progress. Settings and the file manager link are left out; so are the agent key
/// and password, which never live in the database.
struct IndexExport {
    of: Option<PathBuf>, // the index it is a copy of
    running: bool,
    started: f64,
    step: String,
    done: u64,
    total: u64,
    ready: Option<(PathBuf, u64)>,
    link: Option<(String, f64)>, // the one-time download address: its secret part, and when it stops working
    error: Option<String>,
}

const IDLE: IndexExport = IndexExport { of: None, running: false, started: 0.0, step: String::new(), done: 0, total: 0, ready: None, link: None, error: None };
static INDEX_EXPORT: std::sync::Mutex<IndexExport> = std::sync::Mutex::new(IDLE);

fn index_export() -> std::sync::MutexGuard<'static, IndexExport> {
    INDEX_EXPORT.lock().unwrap_or_else(|e| e.into_inner())
}

fn say_step(step: &str) {
    index_export().step = step.to_string();
}

fn build_index_copy(database: &Path) -> Result<(PathBuf, u64)> {
    let (plain, packed) = (beside(database, ".index-export"), beside(database, ".index-export.gz"));
    let _ = fs::remove_file(&plain);
    let _ = fs::remove_file(&packed);
    say_step("Copying the index");
    // owner-only before anything is written into it; VACUUM INTO accepts an empty file
    OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&plain)?;
    {
        let con = crate::db::connect(database)?;
        con.execute("VACUUM INTO ?1", [plain.to_str().ok_or("Database path")?])?;
    }
    say_step("Leaving out settings");
    Connection::open(&plain)?.execute("DELETE FROM meta WHERE key IN ('settings','link')", [])?;
    let total = fs::metadata(&plain)?.len();
    {
        let mut state = index_export();
        state.step = "Compressing".into();
        state.total = total;
        state.done = 0;
    }
    let out = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&packed)?;
    let mut gz = flate2::write::GzEncoder::new(out, flate2::Compression::fast());
    let mut input = fs::File::open(&plain)?;
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let n = std::io::Read::read(&mut input, &mut buffer)?;
        if n == 0 {
            break;
        }
        std::io::Write::write_all(&mut gz, &buffer[..n])?;
        index_export().done += n as u64;
    }
    gz.finish()?;
    let _ = fs::remove_file(&plain);
    let length = fs::metadata(&packed)?.len();
    Ok((packed, length))
}

/// Start building the copy of the index; if one is already being built, say so and wait for it.
pub fn start_index_export(database: &Path) -> Value {
    {
        let mut state = index_export();
        if state.running && state.of.as_deref() == Some(database) {
            drop(state);
            return index_export_status(database);
        }
        if let Some((old, _)) = state.ready.take() {
            let _ = fs::remove_file(old); // an earlier copy nobody fetched
        }
        *state = IndexExport { of: Some(database.to_path_buf()), running: true, started: crate::db::now(), step: "Starting".into(), ..IDLE };
    }
    let key = database.to_path_buf();
    let database = key.clone();
    std::thread::spawn(move || {
        let outcome = std::panic::catch_unwind(|| build_index_copy(&database)).unwrap_or_else(|_| Err("The export stopped unexpectedly".into()));
        let mut state = index_export();
        if state.of.as_deref() != Some(database.as_path()) {
            let _ = fs::remove_file(beside(&database, ".index-export"));
            let _ = fs::remove_file(beside(&database, ".index-export.gz"));
            return; // switched off or replaced while it was being made
        }
        state.running = false;
        match outcome {
            Ok(ready) => state.ready = Some(ready),
            Err(e) => {
                state.error = Some(e.to_string());
                let _ = fs::remove_file(beside(&database, ".index-export"));
                let _ = fs::remove_file(beside(&database, ".index-export.gz"));
            }
        }
    });
    index_export_status(&key)
}

pub fn index_export_status(database: &Path) -> Value {
    let state = index_export();
    let state = if state.of.as_deref() == Some(database) { state } else { return json!({ "state": "idle" }) };
    let word = if state.running { "building" } else if state.error.is_some() { "failed" } else if state.ready.is_some() { "ready" } else { "idle" };
    json!({ "state": word, "step": state.step, "seconds": (crate::db::now() - state.started).max(0.0).round(),
        "done": state.done, "total": state.total, "size": state.ready.as_ref().map(|r| r.1), "error": state.error })
}

/// A one-time address for the finished copy, so an agent can fetch it without the program. The secret
/// part is good for fifteen minutes and one download; it is not the agent key.
pub fn index_export_link(database: &Path, token: String) -> Option<String> {
    let mut state = index_export();
    if state.of.as_deref() != Some(database) || state.ready.is_none() {
        return None;
    }
    let now = crate::db::now();
    match &state.link {
        Some((t, until)) if *until > now => Some(t.clone()),
        _ => {
            state.link = Some((token.clone(), now + 900.0));
            Some(token)
        }
    }
}

/// The copy for that address, once; the address stops working.
pub fn take_index_by_link(database: &Path, token: &str) -> Result<(fs::File, u64)> {
    {
        let mut state = index_export();
        let good = state.of.as_deref() == Some(database)
            && state.link.as_ref().is_some_and(|(t, until)| *until > crate::db::now() && t == token);
        if !good {
            return Err("This address has expired or was already used".into());
        }
        state.link = None;
    }
    take_index_export(database)
}

/// The finished copy, once. The file is removed as it is handed over, so it does not stay on the server.
pub fn take_index_export(database: &Path) -> Result<(fs::File, u64)> {
    let mut state = index_export();
    let (path, length) = Some(&mut *state).filter(|s| s.of.as_deref() == Some(database)).and_then(|s| s.ready.take()).ok_or("No copy is ready: start the export, then wait until it says ready")?;
    let file = fs::File::open(&path);
    let _ = fs::remove_file(&path); // an open file stays readable until it is sent
    Ok((file?, length))
}

