//! What each indexing task last did, kept in the database so it survives restarts.
//!
//! Tasks run in a fixed order. A finished task is "outdated" when an earlier one has finished
//! since it did: its input changed. Nothing here touches files.
use rusqlite::{params, Connection};
use serde_json::{json, Value};

use crate::{db, Result};

/// (id, phase) in run order.
pub const ORDER: [(&str, &str); 10] = [
    ("scan", "folders"),
    ("ends", "duplicates"),
    ("samples", "duplicates"),
    ("media", "media"),
    ("projects", "suggestions"),
    ("candidates", "suggestions"),
    ("slim", "suggestions"),
    ("folders", "suggestions"),
    ("moves", "suggestions"),
    ("build", "view"),
];

fn prepare(con: &Connection) -> Result<()> {
    for (id, _) in ORDER {
        con.execute("INSERT OR IGNORE INTO tasks(id) VALUES (?1)", [id])?;
    }
    Ok(())
}

/// An index made before tasks were recorded: work out what it had finished, so Resume carries on
/// from there and does not read the folders again. Only acts on an index no task has touched.
/// Reading folders is done if a scan finished. Comparing is "stopped part way" unless the
/// suggestions were already made (they come after it, so it had finished); stopping part way is
/// safe, since a later run only reads the files not yet compared. Nothing here reads files.
pub fn adopt(con: &Connection) -> Result<()> {
    prepare(con)?;
    let touched: bool = con.query_row("SELECT EXISTS(SELECT 1 FROM tasks WHERE status<>'never')", [], |r| r.get(0))?;
    let scan: Option<f64> = con.query_row("SELECT MAX(finished) FROM scans", [], |r| r.get(0))?;
    let Some(scan) = scan.filter(|_| !touched) else { return Ok(()) };
    let has = |table: &str| -> Result<bool> { Ok(con.query_row(&format!("SELECT EXISTS(SELECT 1 FROM {table})"), [], |r| r.get(0))?) };
    let (projects, candidates, moves) = (has("projects")?, has("candidates")?, has("proposals")?);
    let compared = projects || candidates || moves;
    let files: i64 = con.query_row("SELECT COUNT(*) FROM nodes WHERE kind='file' AND present=1", [], |r| r.get(0))?;
    let mut ran = 0;
    for (id, done, count) in [("scan", true, files), ("ends", compared, 0), ("samples", compared, 0), ("projects", projects, 0),
        ("candidates", candidates, 0), ("moves", moves, 0)] {
        let status = if done { "done" } else if id == "ends" || id == "samples" { "partial" } else { "never" };
        if done {
            ran += 1;
        }
        con.execute(
            "UPDATE tasks SET status=?2, finished=?3, count=?4, ran=?5, detail='' WHERE id=?1",
            params![id, status, if status == "never" { None } else { Some(scan) }, count, if done { ran } else { 0 }],
        )?;
    }
    Ok(())
}

/// Raise this, and list below what improved, when an update changes how a task works. Tasks that
/// had finished then show "Outdated" on first start, so you can re-run just those.
pub const LOGIC_VERSION: u32 = 1;
/// (version, the tasks whose results that version can improve)
const CHANGES: &[(u32, &[&str])] = &[(1, &[])];

/// Mark finished tasks outdated when an update changed how they work. Run once at start.
pub fn mark_changed(con: &Connection) -> Result<()> {
    mark_changed_with(con, CHANGES, LOGIC_VERSION)
}

pub fn mark_changed_with(con: &Connection, changes: &[(u32, &[&str])], current: u32) -> Result<()> {
    prepare(con)?;
    let seen: u32 = con
        .query_row("SELECT CAST(value AS TEXT) FROM meta WHERE key='logic_version'", [], |r| r.get::<_, String>(0))
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if seen >= current {
        return Ok(());
    }
    for (version, tasks) in changes.iter().filter(|(v, _)| *v > seen && *v <= current) {
        let _ = version;
        for id in *tasks {
            let done: bool = con.query_row("SELECT status='done' FROM tasks WHERE id=?1", [id], |r| r.get(0))?;
            if done {
                stale(con, id)?;
            }
        }
    }
    con.execute("INSERT OR REPLACE INTO meta VALUES ('logic_version', ?1)", [current.to_string()])?;
    Ok(())
}

/// A rule changed: this task and what is built from it need to run again.
pub fn stale(con: &Connection, id: &str) -> Result<()> {
    prepare(con)?;
    // project types feed the candidates and the suggested moves; everything feeds the view
    let also = if id == "projects" { ["candidates", "moves"] } else { [id, id] };
    con.execute("UPDATE tasks SET stale=1 WHERE id IN (?1,?2,?3,'build')", params![id, also[0], also[1]])?;
    Ok(())
}

/// The next number in the order tasks finish.
fn next(con: &Connection) -> Result<i64> {
    let n: i64 = con.query_row("SELECT COALESCE(MAX(ran),0)+1 FROM tasks", [], |r| r.get(0))?;
    Ok(n)
}

pub fn begin(con: &Connection, id: &str) -> Result<()> {
    prepare(con)?;
    con.execute(
        "UPDATE tasks SET status='running', started=?2, finished=NULL, detail='' WHERE id=?1",
        params![id, db::now()],
    )?;
    Ok(())
}

pub fn finish(con: &Connection, id: &str, count: i64) -> Result<()> {
    let ran = next(con)?;
    con.execute(
        "UPDATE tasks SET status='done', finished=?2, seconds=?2-started, count=?3, ran=?4, stale=0 WHERE id=?1",
        params![id, db::now(), count, ran],
    )?;
    Ok(())
}

/// "partial" after a stop (it carries on from where it was), "failed" after an error.
pub fn stop(con: &Connection, id: &str, status: &str, detail: &str) -> Result<()> {
    con.execute(
        "UPDATE tasks SET status=?2, finished=?3, seconds=?3-started, detail=?4 WHERE id=?1",
        params![id, status, db::now(), detail],
    )?;
    Ok(())
}

/// A task left "running" belonged to a process that is gone: killed, restarted or crashed.
pub fn interrupted(con: &Connection) -> Result<()> {
    con.execute("UPDATE tasks SET status='interrupted' WHERE status='running'", [])?;
    Ok(())
}

/// Every task with its state, in run order. Never touches the files.
pub fn list(con: &Connection) -> Result<Vec<Value>> {
    prepare(con)?;
    let mut out = Vec::new();
    let mut latest = 0; // the latest finish among earlier tasks
    for (id, phase) in ORDER {
        let (enabled, status, finished, seconds, count, detail, ran, stale): (bool, String, Option<f64>, Option<f64>, i64, String, i64, bool) =
            con.query_row(
                "SELECT enabled,status,finished,seconds,count,detail,ran,stale FROM tasks WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)),
            )?;
        let outdated = status == "done" && (stale || latest > ran);
        // media details feed nothing after them, so running them makes nothing outdated
        if status == "done" && id != "media" {
            latest = latest.max(ran);
        }
        out.push(json!({ "id": id, "phase": phase, "enabled": enabled,
            "status": if outdated { "outdated" } else { &status }, "finished": finished,
            "seconds": seconds, "count": count, "detail": detail }));
    }
    Ok(out)
}

/// Which tasks a request runs, in run order. Named tasks run whether or not they are switched
/// on; a phase or "everything" runs only what is on.
pub fn choose(con: &Connection, a: &Value) -> Result<Vec<String>> {
    prepare(con)?;
    if let Some(named) = a["tasks"].as_array() {
        let ids: Vec<&str> = named.iter().filter_map(Value::as_str).collect();
        if ids.iter().any(|id| !ORDER.iter().any(|(known, _)| known == id)) || ids.is_empty() {
            return Err("Unknown task".into());
        }
        return Ok(ORDER.iter().filter(|(id, _)| ids.contains(id)).map(|(id, _)| id.to_string()).collect());
    }
    let phase = a["phase"].as_str();
    if phase.is_some_and(|p| !ORDER.iter().any(|(_, known)| *known == p)) {
        return Err("Unknown phase".into());
    }
    let mut out = Vec::new();
    for (id, of) in ORDER {
        let on: bool = con.query_row("SELECT enabled FROM tasks WHERE id=?1", [id], |r| r.get(0))?;
        if on && phase.is_none_or(|p| p == of) {
            out.push(id.to_string());
        }
    }
    if out.is_empty() {
        return Err("Everything here is switched off".into());
    }
    Ok(out)
}

/// Switch one task, or every task of a phase, on or off.
pub fn enable(con: &Connection, id: Option<&str>, phase: Option<&str>, on: bool) -> Result<()> {
    prepare(con)?;
    let hit: Vec<&str> =
        ORDER.iter().filter(|(i, p)| Some(*i) == id || Some(*p) == phase).map(|(i, _)| *i).collect();
    if hit.is_empty() {
        return Err("Unknown task or phase".into());
    }
    for i in hit {
        con.execute("UPDATE tasks SET enabled=?2 WHERE id=?1", params![i, on])?;
    }
    Ok(())
}
