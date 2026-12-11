//! Do the plan's renames, with pause, resume, undo and verify.
//!
//! Off unless the server was started with moves allowed. It only renames: nothing is deleted
//! or overwritten, nothing leaves the volume, and a file that changed since indexing stops the
//! run. The list of moves is frozen in the database when a run starts and each one is ticked
//! off as it happens, so an interrupted run carries on (or backs out) from where it really is.
use std::collections::HashMap;
use std::ffi::CString;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

use crate::browse::name;
use crate::executor::{self, join, link_above, stamp, Move};
use crate::load::{self, Governor, Machine};
use crate::plan::{below, Model};
use crate::{db, jobs, Result};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS runs (id INTEGER PRIMARY KEY, plan TEXT, state TEXT, mode TEXT,
  message TEXT, started REAL, finished REAL, seconds REAL NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS steps (run INTEGER, seq INTEGER, src BLOB, dst BLOB, isdir INTEGER,
  files INTEGER, bytes INTEGER, trash INTEGER, done INTEGER NOT NULL DEFAULT 0,
  mtime INTEGER,                      -- of a file, as indexed when the run began
  PRIMARY KEY (run, seq));
-- what a run left where it was, and why
CREATE TABLE IF NOT EXISTS skips (run INTEGER, src BLOB, dst BLOB, reason TEXT);
";

const GO: u8 = 0;
const PAUSE: u8 = 1;
const STOP: u8 = 2;

#[derive(Default)]
struct Shared {
    want: AtomicU8,
    problems: Mutex<Vec<String>>,
    checked: Mutex<Option<(usize, usize)>>,
    load: Mutex<Value>,
}

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

struct Run {
    id: i64,
    plan: String,
    state: String,
    mode: String,
    message: String,
    started: f64,
    finished: Option<f64>,
    seconds: f64,
}

impl Run {
    fn unfinished(&self) -> bool {
        ["paused", "stopped", "failed"].contains(&self.state.as_str())
    }

    fn json(&self) -> Value {
        json!({ "id": self.id, "plan": self.plan, "state": self.state, "mode": self.mode,
            "message": self.message, "started": self.started, "finished": self.finished,
            "seconds": self.seconds })
    }
}

/// The latest run, and whether the folder has been indexed again since it began. If it has,
/// a finished run is history; an unfinished one can still be undone, or left for a new run.
fn current(con: &Connection) -> Result<Option<(Run, bool)>> {
    let run = con
        .query_row(
            "SELECT id,plan,state,mode,message,started,finished,seconds FROM runs ORDER BY id DESC LIMIT 1",
            [],
            |r| {
                Ok(Run {
                    id: r.get(0)?,
                    plan: r.get(1)?,
                    state: r.get(2)?,
                    mode: r.get(3)?,
                    message: r.get(4)?,
                    started: r.get(5)?,
                    finished: r.get(6)?,
                    seconds: r.get(7)?,
                })
            },
        )
        .optional()?;
    let Some(run) = run else { return Ok(None) };
    let newer = con
        .prepare("SELECT 1 FROM scans WHERE COALESCE(finished,started)>?1")?
        .exists([run.started])?;
    Ok(Some((run, newer)).filter(|(r, newer)| !(*newer && r.state == "done")))
}

fn set(con: &Connection, run: i64, state: &str, message: &str) -> Result<()> {
    con.execute("UPDATE runs SET state=?1, message=?2 WHERE id=?3", params![state, message, run])?;
    Ok(())
}

pub struct Runner {
    db: PathBuf,
    allowed: bool,
    /// seconds to wait between moves, for rehearsing on sample data
    pace: f64,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Runner {
    pub fn new(db_path: &Path, allowed: bool, pace: f64) -> Result<Self> {
        let con = db::connect(db_path)?;
        con.execute_batch(SCHEMA)?;
        // the app stopped in the middle of a run
        con.execute(
            "UPDATE runs SET state='paused', message='Interrupted. Resume or undo.'
             WHERE state IN ('running','verifying')",
            [],
        )?;
        let runner =
            Runner { db: db_path.to_path_buf(), allowed, pace, shared: Arc::default(), thread: None };
        Ok(runner)
    }

    pub fn busy(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }

    /// Wait for the current work to end (used by tests).
    pub fn wait(&mut self) {
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }

    fn may_move(&self) -> Result<()> {
        if !self.allowed {
            return Err("Moving is switched off. Start the app with --allow-moves.".into());
        }
        if self.busy() {
            return Err("Already running".into());
        }
        Ok(())
    }

    /// `links_ok` is the number of broken project links you accepted; `snapshot` that you
    /// have just taken a snapshot or backup.
    pub fn start(&mut self, model: &Model, links_ok: usize, snapshot: bool) -> Result<()> {
        self.may_move()?;
        let con = model.con;
        if current(con)?.is_some_and(|(r, newer)| r.unfinished() && !newer) {
            return Err("Resume or undo the unfinished run first".into());
        }
        if current(con)?.is_some_and(|(r, _)| r.state == "done" && r.mode == "apply") {
            return Err("Update the index before running again".into());
        }
        if !snapshot {
            return Err("Take a snapshot or backup first".into());
        }
        let (moves, mut problems, skipped) = executor::planned(model)?;
        let broken = model.broken()?.len();
        if broken > 0 && links_ok != broken {
            return Err(format!("Confirm the {broken} project links this plan would break").into());
        }
        if problems.is_empty() {
            problems = executor::check(con, &moves)?;
        }
        if let Some(first) = problems.into_iter().next() {
            return Err(first.into());
        }
        if moves.is_empty() {
            return Err(match skipped.len() {
                0 => "Nothing to move".into(),
                n => format!("Nothing to move: all {n} would be left out. See the skipped list.").into(),
            });
        }
        if !writable(&executor::root(con)?) {
            return Err("The folder is mounted read-only".into());
        }
        jobs::backup(&self.db)?;
        let plan = model.current()?;
        let t = con.unchecked_transaction()?;
        t.execute(
            "INSERT INTO runs(plan,state,mode,message,started) VALUES (?1,'paused','apply','',?2)",
            params![plan, db::now()],
        )?;
        let number = t.last_insert_rowid();
        {
            let mut add = t.prepare("INSERT INTO steps VALUES (?1,?2,?3,?4,?5,?6,?7,?8,0,
                 (SELECT mtime_ns FROM nodes WHERE path=?3 AND present=1 AND kind='file'))")?;
            for (i, m) in moves.iter().enumerate() {
                add.execute(params![number, i as i64, m.src, m.dst, m.dir, m.files, m.bytes, m.trash])?;
            }
            for s in &skipped {
                t.execute("INSERT INTO skips VALUES (?1,?2,?3,?4)", params![number, s.item.src, s.item.dst, s.reason])?;
            }
            // files sent to be re-encoded wait in a queue of their own, with the profile chosen now
            crate::reencode::prepare(&t)?;
            let waiting = db::recode_folder(&t)?;
            for m in moves.iter().filter(|m| m.recode) {
                t.execute(
                    "INSERT OR REPLACE INTO reencodes(dst,src,profile,status,place) VALUES (?1,?2,?3,'waiting',?4)",
                    params![m.dst, m.src, m.profile, crate::reencode::sorted_place(&waiting, &m.dst)],
                )?;
            }
        }
        t.commit()?;
        self.go(con, number, "running")
    }

    pub fn resume(&mut self, con: &Connection) -> Result<()> {
        self.may_move()?;
        let (run, newer) = current(con)?.filter(|(r, _)| r.state != "done").ok_or("Nothing to resume")?;
        if newer {
            return Err("The folder was indexed again since this run began. Undo it, or start a new one.".into());
        }
        self.go(con, run.id, "running")
    }

    /// Put back everything the last run moved.
    pub fn undo(&mut self, con: &Connection) -> Result<()> {
        self.may_move()?;
        let (run, _) = current(con)?.ok_or("Nothing to undo")?;
        if !con.prepare("SELECT 1 FROM steps WHERE run=?1 AND done=1")?.exists([run.id])? {
            return Err("Nothing to undo".into());
        }
        con.execute("UPDATE runs SET mode='undo', seconds=0 WHERE id=?1", [run.id])?;
        self.go(con, run.id, "running")
    }

    pub fn pause(&self) {
        if self.busy() {
            self.shared.want.store(PAUSE, Ordering::SeqCst);
        }
    }

    pub fn stop(&self, con: &Connection) -> Result<()> {
        if self.busy() {
            self.shared.want.store(STOP, Ordering::SeqCst);
        } else {
            con.execute(
                "UPDATE runs SET state='stopped', message='Stopped. Resume or undo.' WHERE state='paused'",
                [],
            )?;
        }
        Ok(())
    }

    pub fn verify(&mut self, con: &Connection) -> Result<()> {
        if self.busy() {
            return Err("Wait for the run to pause".into());
        }
        let (run, _) = current(con)?.filter(|c| !c.1).ok_or("Nothing to verify")?;
        self.go(con, run.id, "verifying")
    }

    fn go(&mut self, con: &Connection, run: i64, doing: &'static str) -> Result<()> {
        let before: (String, String) = con.query_row(
            "SELECT state,message FROM runs WHERE id=?1",
            [run],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if doing == "verifying" {
            set(con, run, doing, "")?;
        } else {
            con.execute("UPDATE runs SET state=?1, message='', finished=NULL WHERE id=?2", params![doing, run])?;
        }
        self.shared = Arc::default();
        let (shared, db_path, pace) = (self.shared.clone(), self.db.clone(), self.pace);
        let full = jobs::settings(con)?["fullspeed"] == true;
        self.thread = Some(std::thread::spawn(move || {
            if !full {
                load::background();
            }
            // whatever happens here, the run must not stay "running" with nothing working on it
            let attempt = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<()> {
                let con = db::connect(&db_path)?;
                let outcome = executor::root(&con).and_then(|root| {
                    if doing == "verifying" {
                        check(&con, &root, run, &shared, &before)
                    } else {
                        work(&con, &root, run, &shared, pace)
                    }
                });
                if let Err(e) = outcome {
                    let message: String = e.to_string().chars().take(300).collect();
                    let _ = set(&con, run, "failed", &message);
                }
                Ok(())
            }));
            let why = match attempt {
                Ok(Ok(())) => return,
                Ok(Err(e)) => e.to_string(),
                Err(_) => "The run stopped unexpectedly".to_string(),
            };
            if let Ok(con) = db::connect(&db_path) {
                let still: Option<String> = con.query_row("SELECT state FROM runs WHERE id=?1", [run], |r| r.get(0)).ok();
                if matches!(still.as_deref(), Some("running") | Some("verifying")) {
                    let _ = set(&con, run, "failed", &why.chars().take(300).collect::<String>());
                }
            }
        }));
        Ok(())
    }

    /// What the Apply screen shows. `depth` is how many folder levels to draw.
    pub fn status(&self, model: &Model, depth: usize) -> Result<Value> {
        let con = model.con;
        let busy = self.busy();
        let (run, reindexed) = match current(con)? {
            Some((run, newer)) => (Some(run), newer),
            None => (None, false),
        };
        let rows: Vec<(Move, bool)> = match &run {
            Some(run) => con
                .prepare("SELECT src,dst,isdir,files,bytes,trash,done FROM steps WHERE run=?1 ORDER BY seq")?
                .query_map([run.id], |r| {
                    let m = Move {
                        src: r.get(0)?,
                        dst: r.get(1)?,
                        dir: r.get(2)?,
                        files: r.get(3)?,
                        bytes: r.get(4)?,
                        trash: r.get(5)?,
                        recode: false,
                        profile: None,
                    };
                    Ok((m, r.get(6)?))
                })?
                .collect::<rusqlite::Result<_>>()?,
            None => executor::operations(model)?.0.into_iter().map(|m| (m, false)).collect(),
        };
        let back = run.as_ref().is_some_and(|r| r.mode == "undo");
        let done = rows.iter().filter(|r| r.1 != back).count();
        // after a finished apply the index describes where things used to be
        let stale = run.as_ref().is_some_and(|r| r.state == "done" && r.mode == "apply");
        let eta = run
            .as_ref()
            .filter(|r| r.state == "running" && done > 0 && r.seconds > 0.0)
            .map(|r| r.seconds / done as f64 * (rows.len() - done) as f64);
        let (tree, flows) = picture(&rows, depth);
        let load = Some(locked(&self.shared.load).clone()).filter(|_| busy);
        Ok(json!({ "allowed": self.allowed, "busy": busy, "run": run.map(|r| r.json()),
            "problems": *locked(&self.shared.problems), "load": load, "stale": stale,
            "reindexed": reindexed,
            "total": rows.len(), "done": done,
            "files": rows.iter().map(|r| r.0.files).sum::<i64>(),
            "files_done": rows.iter().filter(|r| r.1).map(|r| r.0.files).sum::<i64>(),
            "eta": eta, "checked": locked(&self.shared.checked).map(|c| json!([c.0, c.1])),
            "tree": tree, "flows": flows }))
    }
}

fn writable(folder: &Path) -> bool {
    let Ok(path) = CString::new(folder.as_os_str().as_bytes()) else { return false };
    // SAFETY: a NUL-terminated path that outlives the call.
    unsafe { libc::access(path.as_ptr(), libc::W_OK) == 0 }
}

fn work(con: &Connection, root: &Path, run: i64, shared: &Shared, pace: f64) -> Result<()> {
    let (mode, mut spent): (String, f64) =
        con.query_row("SELECT mode,seconds FROM runs WHERE id=?1", [run], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let back = mode == "undo";
    if back {
        restore_retired(con, root, run)?;
    }
    let order = if back { "DESC" } else { "ASC" };
    // One step at a time from the database, so a long list is not held in memory.
    let mut next = con.prepare(&format!(
        "SELECT seq,src,dst,isdir,bytes,mtime FROM steps WHERE run=?1 AND done=?2 ORDER BY seq {order} LIMIT 1"
    ))?;
    let chosen = jobs::settings(con)?;
    let mut governor = Governor::new(chosen["autopause"].as_bool().unwrap_or(true), Machine::default()).full_speed(chosen["fullspeed"] == true);
    let wanted = || shared.want.load(Ordering::SeqCst);
    let mut mark = Instant::now();
    loop {
        type Step = (i64, Vec<u8>, Vec<u8>, bool, i64, Option<i64>);
        let step: Option<Step> = next
            .query_row(params![run, back], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))
            })
            .optional()?;
        let Some((seq, src, dst, isdir, bytes, mtime)) = step else { break };
        let waited = Instant::now();
        // fails only when a pause or stop is asked for while it waits, which is looked at next
        let _ = governor.step(
            &|| if wanted() == GO { Ok(()) } else { Err("asked to wait".into()) },
            &|level, why| *locked(&shared.load) = json!({ "level": level, "why": why }),
        );
        mark += waited.elapsed(); // resting does not count as time spent moving
        match wanted() {
            PAUSE => return set(con, run, "paused", "Paused"),
            STOP => return set(con, run, "stopped", "Stopped. Resume or undo."),
            _ => {}
        }
        if pace > 0.0 {
            std::thread::sleep(Duration::from_secs_f64(pace));
        }
        if isdir && !back && fs::symlink_metadata(join(root, &src)).is_ok() {
            // anything new inside since the run began would travel unnoticed
            let m = Move { src: src.clone(), dst: dst.clone(), dir: true, files: 0, bytes: 0, trash: false, recode: false, profile: None };
            if let Some(problem) = executor::check(con, &[m])?.into_iter().next() {
                return Err(problem.into());
            }
        }
        let known = mtime.filter(|_| !isdir).map(|t| (bytes, t));
        let (from, to) = if back { (&dst, &src) } else { (&src, &dst) };
        rename(root, from, to, known)?;
        spent += mark.elapsed().as_secs_f64();
        mark = Instant::now();
        let t = con.unchecked_transaction()?;
        t.execute("UPDATE steps SET done=?1 WHERE run=?2 AND seq=?3", params![!back, run, seq])?;
        t.execute("UPDATE runs SET seconds=?1 WHERE id=?2", params![spent, run])?;
        t.commit()?;
    }
    let left: i64 = con.query_row("SELECT COUNT(*) FROM skips WHERE run=?1", [run], |r| r.get(0))?;
    let message = match (back, left) {
        (true, _) => "Everything is back where it was".to_string(),
        (false, 0) => "All moves made".to_string(),
        (false, n) => format!("All moves made. {n} skipped: see the list below."),
    };
    con.execute(
        "UPDATE runs SET state='done', finished=?1, message=?2 WHERE id=?3",
        params![db::now(), message, run],
    )?;
    Ok(())
}

/// Rename without replacing anything, in one indivisible step where the system offers it.
pub fn no_replace(from: &Path, to: &Path) -> io::Result<()> {
    let a = CString::new(from.as_os_str().as_bytes())?;
    let b = CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: both are NUL-terminated paths that outlive the call.
    #[cfg(target_os = "macos")]
    let result = unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_EXCL) };
    #[cfg(target_os = "linux")]
    let result = unsafe {
        const NOREPLACE: libc::c_uint = 1;
        libc::syscall(libc::SYS_renameat2, libc::AT_FDCWD, a.as_ptr(), libc::AT_FDCWD, b.as_ptr(), NOREPLACE)
    };
    if result == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    match error.raw_os_error() {
        // Older kernels (common on NAS boxes) and some file systems cannot promise
        // this. The caller has just seen that nothing is there.
        Some(libc::ENOSYS | libc::EINVAL | libc::ENOTSUP) => fs::rename(from, to),
        _ => Err(error),
    }
}

/// Make the folders a file is moving into, with the same permissions as the folder they are
/// made in (this program otherwise creates owner-only files).
pub(crate) fn make_folders(folder: &Path) -> Result<()> {
    if fs::symlink_metadata(folder).is_ok() {
        return Ok(());
    }
    let parent = folder.parent().ok_or("Unsafe path")?;
    make_folders(parent)?;
    // no setuid, setgid or sticky bits, and always writable by us so we can fill it
    let mode = (fs::metadata(parent)?.mode() & 0o777) | 0o700;
    fs::DirBuilder::new().mode(mode).create(folder)?;
    fs::set_permissions(folder, std::os::unix::fs::PermissionsExt::from_mode(mode))?;
    Ok(())
}

/// Move one item without ever replacing anything. Safe to repeat. `known` is the indexed size
/// and time of a file; a folder has none.
pub fn rename(root: &Path, a: &[u8], b: &[u8], known: Option<(i64, i64)>) -> Result<()> {
    for path in [a, b] {
        if path.split(|&c| c == b'/').any(|p| p.is_empty() || p == b"." || p == b"..") {
            return Err("Unsafe path".into());
        }
        if let Some(folder) = link_above(root, path) {
            return Err(format!("A link is in the way: {}", name(folder)).into());
        }
    }
    let (source, target) = (join(root, a), join(root, b));
    let there = fs::symlink_metadata(&target).ok();
    let meta = match fs::symlink_metadata(&source) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let Some(there) = there else { return Err(format!("Missing: {}", name(a)).into()) };
            if known.is_some_and(|k| !there.is_file() || k != stamp(&there)) {
                return Err(format!("Target differs from index: {}", name(b)).into());
            }
            return Ok(()); // done before an interruption
        }
        Err(e) => return Err(e.into()),
    };
    if known.is_some_and(|k| !meta.is_file() || k != stamp(&meta)) {
        return Err(format!("Changed since indexing: {}", name(a)).into());
    }
    let taken = || format!("Something is already there: {}", name(b));
    if there.is_some() {
        return Err(taken().into());
    }
    let parent = target.parent().ok_or("Unsafe path")?;
    make_folders(parent)?;
    if fs::symlink_metadata(parent)?.dev() != meta.dev() {
        return Err(format!("On another volume: {}", name(b)).into());
    }
    // a rename fails rather than copying across volumes
    no_replace(&source, &target).map_err(|e| match e.kind() {
        io::ErrorKind::AlreadyExists => taken().into(),
        _ => format!("Could not move {}: {e}", name(a)).into(),
    })
}

/// Where a re-encoded original is now, if it has left the re-encode folder for the deleted folder.
fn retired(con: &Connection, root: &Path, dst: &[u8]) -> Result<Option<Vec<u8>>> {
    if !con.prepare("SELECT 1 FROM sqlite_master WHERE name='reencodes'")?.exists([])? || fs::symlink_metadata(join(root, dst)).is_ok() {
        return Ok(None);
    }
    crate::reencode::prepare(con)?;
    let found: Option<(Vec<u8>, Option<Vec<u8>>)> = con
        .query_row("SELECT src,retired FROM reencodes WHERE dst=?1 AND status='done'", [dst], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let bin = db::folders(con)?.1;
    Ok(found.map(|(src, went)| went.unwrap_or_else(|| [&bin[..], b"/", &src].concat())).filter(|p| fs::symlink_metadata(join(root, p)).is_ok()))
}

/// Encoded originals have moved on to the deleted folder: bring them back before undoing the
/// moves. Safe to run again after a stop or a failure.
fn restore_retired(con: &Connection, root: &Path, run: i64) -> Result<()> {
    let mut q = con.prepare("SELECT dst FROM steps WHERE run=?1 AND done=1")?;
    let moved: Vec<Vec<u8>> = q.query_map([run], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    for dst in moved {
        if let Some(now) = retired(con, root, &dst)? {
            if let Some(folder) = executor::link_above(root, &now).or_else(|| executor::link_above(root, &dst)) {
                return Err(format!("A link is in the way: {}", name(folder)).into());
            }
            make_folders(join(root, &dst).parent().ok_or("Unsafe path")?)?;
            no_replace(&join(root, &now), &join(root, &dst))?;
            con.execute("UPDATE reencodes SET status='undone' WHERE dst=?1", [&dst])?;
        }
    }
    Ok(())
}

/// Every move is where the list says it is, and files are the size and age indexed.
fn check(con: &Connection, root: &Path, run: i64, shared: &Shared, before: &(String, String)) -> Result<()> {
    let total: usize =
        con.query_row("SELECT COUNT(*) FROM steps WHERE run=?1", [run], |r| r.get::<_, i64>(0))? as usize;
    // what was thrown out first is no longer inside a folder that moved afterwards
    let thrown: std::collections::HashSet<Vec<u8>> = con
        .prepare("SELECT src FROM steps WHERE run=?1 AND trash=1 AND done=1")?
        .query_map([run], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut q = con.prepare("SELECT src,dst,isdir,done,trash FROM steps WHERE run=?1 ORDER BY seq")?;
    let mut rows = q.query([run])?;
    let mut inside = con.prepare(
        "SELECT path,size,mtime_ns FROM nodes WHERE present=1 AND kind='file' AND path>=?1 AND path<?2",
    )?;
    let mut single = con.prepare(
        "SELECT path,size,mtime_ns FROM nodes WHERE present=1 AND kind='file' AND path=?1",
    )?;
    let mut problems: Vec<String> = Vec::new();
    let (mut files, mut number) = (0, 0);
    while let Some(r) = rows.next()? {
        *locked(&shared.checked) = Some((number, total));
        number += 1;
        let (src, dst): (Vec<u8>, Vec<u8>) = (r.get(0)?, r.get(1)?);
        let (isdir, done, trash): (bool, bool, bool) = (r.get(2)?, r.get(3)?, r.get(4)?);
        let now = if done { retired(con, root, &dst)? } else { None };
        let (here, gone) = if done { (now.as_ref().unwrap_or(&dst), &src) } else { (&src, &dst) };
        if fs::symlink_metadata(join(root, gone)).is_ok() {
            problems.push(format!("Should not exist: {}", name(gone)));
        }
        if fs::symlink_metadata(join(root, here)).is_err() {
            problems.push(format!("Missing: {}", name(here)));
            continue;
        }
        let mut held = if isdir {
            let (low, high) = below(&src);
            inside.query(params![low, high])?
        } else {
            single.query([&src])?
        };
        while let Some(f) = held.next()? {
            let old: Vec<u8> = f.get(0)?;
            let left = !trash && (thrown.contains(&old)
                || old.iter().enumerate().any(|(i, &c)| c == b'/' && i > src.len() && thrown.contains(&old[..i])));
            if left {
                continue;
            }
            files += 1;
            let now = [&here[..], &old[src.len()..]].concat();
            match fs::symlink_metadata(join(root, &now)) {
                Err(_) => problems.push(format!("Missing: {}", name(&now))),
                Ok(m) if stamp(&m) != (f.get(1)?, f.get(2)?) => {
                    problems.push(format!("Differs from the index: {}", name(&now)))
                }
                Ok(_) => {}
            }
        }
        if problems.len() >= 100 {
            break;
        }
    }
    problems.truncate(100);
    let message = if problems.is_empty() {
        format!("Verified: {files} files where they should be")
    } else {
        format!("Verify found {} problems", problems.len())
    };
    *locked(&shared.problems) = problems;
    *locked(&shared.checked) = Some((total, total));
    set(con, run, &before.0, &message)
}

struct Folder {
    name: String,
    path: String,
    size: i64,
    total: i64,
    done: i64,
    children: Vec<usize>,
}

/// Destination folders with how much of each has arrived, and where it comes from.
fn picture(rows: &[(Move, bool)], depth: usize) -> (Value, Vec<Value>) {
    let new = |name: &str, path: String| Folder {
        name: name.into(),
        path,
        size: 0,
        total: 0,
        done: 0,
        children: Vec::new(),
    };
    let mut folders = vec![new("", String::new())];
    let mut index: HashMap<(usize, String), usize> = HashMap::new();
    // (size, files, files done, goes to the delete pile), kept in the order first seen
    let mut flows: Vec<((String, String), [i64; 3], bool)> = Vec::new();
    let mut seen: HashMap<(String, String), usize> = HashMap::new();
    for (m, done) in rows {
        let (weight, count) = (m.bytes.max(1), m.files.max(1));
        let arrived = if *done { count } else { 0 };
        let parts: Vec<String> = m.dst.split(|&c| c == b'/').take(depth).map(name).collect();
        let mut at = 0;
        for i in 0..=parts.len() {
            folders[at].size += weight;
            folders[at].total += count;
            folders[at].done += arrived;
            if let Some(part) = parts.get(i) {
                let next = folders.len();
                let child = *index.entry((at, part.clone())).or_insert(next);
                if child == next {
                    folders.push(new(part, parts[..=i].join("/")));
                    folders[at].children.push(child);
                }
                at = child;
            }
        }
        // from the top folder it is in, to the first two levels of where it goes
        let from = name(m.src.split(|&c| c == b'/').next().unwrap_or_default());
        let to = m.dst.split(|&c| c == b'/').take(2).map(name).collect::<Vec<_>>().join("/");
        let next = flows.len();
        let flow = *seen.entry((from.clone(), to.clone())).or_insert(next);
        if flow == next {
            flows.push(((from, to), [0; 3], false));
        }
        flows[flow].1[0] += weight;
        flows[flow].1[1] += count;
        flows[flow].1[2] += arrived;
        flows[flow].2 |= m.trash;
    }
    fn listed(folders: &[Folder], at: usize) -> Value {
        let f = &folders[at];
        let mut kids = f.children.clone();
        kids.sort_by_key(|&c| -folders[c].size);
        let children: Vec<Value> = kids.into_iter().take(80).map(|c| listed(folders, c)).collect();
        json!({ "name": f.name, "path": f.path, "size": f.size, "total": f.total, "done": f.done,
            "children": children })
    }
    flows.sort_by_key(|f| -f.1[0]);
    let flows = flows
        .iter()
        .take(60)
        .map(|((src, dst), v, trash)| json!({ "src": src, "dst": dst, "size": v[0], "total": v[1], "done": v[2], "trash": trash }))
        .collect();
    (listed(&folders, 0), flows)
}
