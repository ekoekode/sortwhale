//! Walk a tree and record it, then hash likely duplicates. Source files are only read.
//!
//! Work is committed as it goes, so a stopped or killed scan carries on where it was.
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::{self, Metadata, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};

use crate::{db, Result};

const CHUNK: u64 = 1 << 20;
const EDGE: u64 = 1 << 16; // first pass: this much of each end
const SAMPLE: usize = 1 << 17; // second pass: pieces of this size ...
const POINTS: [u64; 5] = [10, 25, 50, 75, 90]; // ... at these percentages of the file

/// What the caller hears about progress. Returning an error stops the work cleanly.
pub enum Progress<'a> {
    Folder { done: u64, entries: u64, files: u64, bytes: u64, path: &'a [u8] },
    /// `found` counts files whose size and pieces match another file's, so far.
    Hash { sampling: bool, done: u64, total: u64, found: u64, path: &'a [u8] },
    Verify { done: u64, total: u64, path: &'a [u8] },
    Media { done: u64, total: u64, path: &'a [u8] },
    /// A piece of a large file was read: a chance to rest or stop.
    Chunk,
}
pub type Tick<'a> = dyn FnMut(Progress) -> Result<()> + 'a;

fn full_path(root: &Path, rel: &[u8]) -> PathBuf {
    if rel.is_empty() { root.to_path_buf() } else { root.join(OsStr::from_bytes(rel)) }
}

fn skip_reason(name: &[u8]) -> Option<&'static str> {
    if name.starts_with(b"@") {
        Some("system folder")
    } else if name == b"#recycle" || name == b"#snapshot" {
        Some("recycle or snapshot folder")
    } else {
        None
    }
}

/// Open the database that belongs to this folder. Returns it with the resolved folder.
pub fn open(root: &Path, db_path: &Path) -> Result<(Connection, PathBuf)> {
    let root = fs::canonicalize(root).map_err(|_| "Scan root is not a folder")?;
    if !root.is_dir() {
        return Err("Scan root is not a folder".into());
    }
    let target = match fs::canonicalize(db_path) {
        Ok(p) => p,
        Err(_) => {
            let parent = db_path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
            fs::canonicalize(parent)?.join(db_path.file_name().ok_or("No database name")?)
        }
    };
    if target.starts_with(&root) {
        return Err("The database must be stored outside the scanned folder".into());
    }
    let con = db::connect(&target)?;
    let bytes = root.as_os_str().as_bytes();
    let saved: Option<Vec<u8>> =
        con.query_row("SELECT value FROM meta WHERE key='root'", [], |r| r.get(0)).optional()?;
    if saved.is_some_and(|s| s != bytes) {
        return Err("This database belongs to a different scan root".into());
    }
    con.execute("INSERT OR IGNORE INTO meta VALUES ('root', ?1)", [bytes])?;
    Ok((con, root))
}

fn upsert(con: &Connection, scan: i64, parent: Option<i64>, path: &[u8], name: &[u8], st: &Metadata) -> Result<i64> {
    let t = st.file_type();
    let kind = if t.is_dir() { "dir" } else if t.is_file() { "file" } else if t.is_symlink() { "link" } else { "other" };
    let size = if kind == "file" { st.len() as i64 } else { 0 };
    let mtime = st.mtime().saturating_mul(1_000_000_000).saturating_add(st.mtime_nsec());
    let (dev, ino) = (st.dev() as i64, st.ino() as i64);
    let born = st.created().ok().and_then(|c| c.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs_f64());
    let old: Option<(i64, bool)> = con
        .prepare_cached(
            "SELECT id, kind=?2 AND size=?3 AND mtime_ns=?4 AND dev=?5 AND inode=?6 FROM nodes WHERE path=?1",
        )?
        .query_row(params![path, kind, size, mtime, dev, ino], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let Some((id, same)) = old else {
        con.prepare_cached(
            "INSERT INTO nodes(parent_id,path,name,kind,size,mtime_ns,dev,inode,seen_scan,born,first_scan)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,
               CASE WHEN EXISTS(SELECT 1 FROM scans WHERE finished IS NOT NULL) THEN ?9 END)",
        )?
        .execute(params![parent, path, name, kind, size, mtime, dev, ino, scan, born])?;
        return Ok(con.last_insert_rowid());
    };
    if !same {
        // changed: old hashes no longer apply
        con.execute("UPDATE nodes SET partial_hash=NULL, sample_hash=NULL, full_hash=NULL WHERE id=?1", [id])?;
    }
    con.prepare_cached(
        "UPDATE nodes SET kind=?1,size=?2,mtime_ns=?3,dev=?4,inode=?5,seen_scan=?6,present=1,
         born=COALESCE(?7,born) WHERE id=?8",
    )?
    .execute(params![kind, size, mtime, dev, ino, scan, born, id])?;
    Ok(id)
}

/// A folder that cannot be listed must not make its contents look deleted.
fn keep_subtree(con: &Connection, scan: i64, path: &[u8]) -> Result<()> {
    if path.is_empty() {
        con.execute("UPDATE nodes SET seen_scan=?1", [scan])?;
    } else {
        let (low, high) = ([path, b"/"].concat(), [path, b"0"].concat());
        con.execute("UPDATE nodes SET seen_scan=?1 WHERE path>=?2 AND path<?3", params![scan, low, high])?;
    }
    Ok(())
}

fn issue(con: &Connection, scan: i64, path: &[u8], kind: &str, detail: &str) -> Result<()> {
    con.execute("INSERT INTO issues VALUES (?1,?2,?3,?4)", params![scan, path, kind, detail])?;
    Ok(())
}

/// Index the folder. An interrupted scan resumes where it stopped.
pub fn scan(con: &Connection, root: &Path, skip: &HashSet<Vec<u8>>, tick: &mut Tick) -> Result<()> {
    let open_scan: Option<i64> =
        con.query_row("SELECT id FROM scans WHERE finished IS NULL", [], |r| r.get(0)).optional()?;
    let scan_id = match open_scan {
        Some(id) => id,
        None => {
            let t = con.unchecked_transaction()?;
            t.execute("INSERT INTO scans(started) VALUES (?1)", [db::now()])?;
            let id = t.last_insert_rowid();
            let top = upsert(&t, id, None, b"", b"", &fs::symlink_metadata(root)?)?;
            t.execute("INSERT OR IGNORE INTO queue VALUES (?1)", [top])?;
            t.commit()?;
            id
        }
    };
    let root_dev = fs::symlink_metadata(root)?.dev();
    // folders already read by an earlier, interrupted part of this scan
    let mut done: u64 = con
        .query_row(
            "SELECT COUNT(*) FROM nodes WHERE kind='dir' AND seen_scan=?1 AND id NOT IN (SELECT node_id FROM queue)",
            [scan_id],
            |r| r.get::<_, i64>(0),
        )
        .unwrap_or(0) as u64;
    // Folders are committed in groups, 50 or two seconds, not one sync each. A folder left
    // half done by a stop stays in the queue and is simply read again, so nothing is lost.
    con.execute_batch("BEGIN")?;
    let (mut pending, mut since) = (0, Instant::now());
    let outcome: Result<()> = (|| {
    loop {
        let item: Option<(i64, Vec<u8>)> = con
            .prepare_cached("SELECT n.id,n.path FROM queue q JOIN nodes n ON n.id=q.node_id LIMIT 1")?
            .query_row([], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        let Some((dir_id, rel)) = item else { break };
        let t = con;
        let mut entries = 0;
        let (mut files, mut bytes) = (0, 0); // directly in this folder
        let listing = fs::read_dir(full_path(root, &rel)).and_then(|d| d.collect::<std::io::Result<Vec<_>>>());
        let list = match listing {
            Ok(list) => list,
            Err(e) => {
                issue(&t, scan_id, &rel, "error", &e.to_string())?;
                keep_subtree(&t, scan_id, &rel)?;
                Vec::new()
            }
        };
        for entry in list {
            entries += 1;
            let name = entry.file_name();
            let name = name.as_bytes();
            let path = if rel.is_empty() { name.to_vec() } else { [&rel[..], b"/", name].concat() };
            let st = match entry.metadata() {
                // does not follow links
                Ok(st) => st,
                Err(e) => {
                    issue(&t, scan_id, &path, "error", &e.to_string())?;
                    t.execute("UPDATE nodes SET seen_scan=?1 WHERE path=?2", params![scan_id, path])?;
                    keep_subtree(&t, scan_id, &path)?;
                    continue;
                }
            };
            let is_dir = st.is_dir();
            if st.is_file() {
                files += 1;
                bytes += st.len();
            }
            if is_dir {
                let reason = skip_reason(name).or_else(|| skip.contains(name).then_some("skipped in settings"));
                if let Some(reason) = reason {
                    issue(&t, scan_id, &path, "skipped", reason)?;
                    continue;
                }
            }
            let node = upsert(&t, scan_id, Some(dir_id), &path, name, &st)?;
            if is_dir && st.dev() != root_dev {
                issue(&t, scan_id, &path, "skipped", "separate filesystem or subvolume")?;
                keep_subtree(&t, scan_id, &path)?;
            } else if is_dir {
                t.execute("INSERT OR IGNORE INTO queue VALUES (?1)", [node])?;
            }
        }
        t.execute("DELETE FROM queue WHERE node_id=?1", [dir_id])?;
        pending += 1;
        if pending >= 50 || since.elapsed() >= Duration::from_secs(2) {
            con.execute_batch("COMMIT; BEGIN")?;
            (pending, since) = (0, Instant::now());
        }
        done += 1;
        tick(Progress::Folder { done, entries, files, bytes, path: &rel })?;
    }
    Ok(())
    })();
    con.execute_batch("COMMIT")?;
    outcome?;
    let t = con.unchecked_transaction()?;
    t.execute("UPDATE nodes SET present=0 WHERE seen_scan<>?1", [scan_id])?;
    t.execute("UPDATE scans SET finished=?1 WHERE id=?2", params![db::now(), scan_id])?;
    db::touch(&t)?;
    t.commit()?;
    Ok(())
}

#[derive(Clone, Copy, PartialEq)]
enum Read_ {
    Ends,
    Samples,
    Full,
}

/// Hash part or all of a file; None if it changed since it was indexed.
fn digest(path: &Path, size: i64, mtime_ns: i64, how: Read_, tick: &mut Tick) -> Result<Option<String>> {
    let mut f = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)?;
    let unchanged = |f: &fs::File| -> std::io::Result<bool> {
        let st = f.metadata()?;
        let mtime = st.mtime().saturating_mul(1_000_000_000).saturating_add(st.mtime_nsec());
        Ok(st.is_file() && st.len() as i64 == size && mtime == mtime_ns)
    };
    if !unchanged(&f)? {
        return Ok(None);
    }
    let mut hash = blake3::Hasher::new();
    let length = size as u64;
    match how {
        Read_::Ends => {
            let mut buffer = vec![0u8; EDGE as usize];
            let n = fill(&mut f, &mut buffer)?;
            hash.update(&buffer[..n]);
            if length > EDGE {
                f.seek(SeekFrom::Start(EDGE.max(length.saturating_sub(EDGE))))?;
                let n = fill(&mut f, &mut buffer)?;
                hash.update(&buffer[..n]);
            }
        }
        Read_::Samples => {
            let mut buffer = vec![0u8; SAMPLE];
            for point in POINTS {
                f.seek(SeekFrom::Start(length / 100 * point + length % 100 * point / 100))?;
                let n = fill(&mut f, &mut buffer)?;
                hash.update(&buffer[..n]);
            }
        }
        Read_::Full => {
            let mut buffer = vec![0u8; CHUNK as usize];
            loop {
                let n = fill(&mut f, &mut buffer)?;
                if n == 0 {
                    break;
                }
                hash.update(&buffer[..n]);
                tick(Progress::Chunk)?;
            }
        }
    }
    Ok(unchanged(&f)?.then(|| hash.finalize().to_hex().to_string()))
}

fn fill(f: &mut fs::File, buffer: &mut [u8]) -> std::io::Result<usize> {
    let mut have = 0;
    while have < buffer.len() {
        match f.read(&mut buffer[have..]) {
            Ok(0) => break,
            Ok(n) => have += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(have)
}

struct Todo {
    row: i64,
    node: i64,
    path: Vec<u8>,
    size: i64,
    mtime: i64,
    dev: i64,
    inode: i64,
}

const ITEM: &str = "n.id,n.path,n.size,n.mtime_ns,n.dev,n.inode";

fn todo(r: &rusqlite::Row) -> rusqlite::Result<Todo> {
    Ok(Todo { row: r.get(0)?, node: r.get(1)?, path: r.get(2)?, size: r.get(3)?, mtime: r.get(4)?,
              dev: r.get(5)?, inode: r.get(6)? })
}

/// The value already worked out for another name of this very file.
fn same(con: &Connection, column: &str, item: &Todo) -> Result<Option<String>> {
    Ok(con
        .prepare_cached(&format!(
            "SELECT {column} FROM nodes WHERE dev=?1 AND inode=?2 AND size=?3 AND mtime_ns=?4
             AND {column} IS NOT NULL"
        ))?
        .query_row(params![item.dev, item.inode, item.size, item.mtime], |r| r.get(0))
        .optional()?)
}

/// Store a result. An unreadable or changed file is noted; a stop is passed on.
fn record(con: &Connection, scan_id: i64, column: &str, item: &Todo, value: Result<Option<String>>) -> Result<Option<String>> {
    match value {
        Ok(Some(v)) => {
            con.prepare_cached(&format!("UPDATE nodes SET {column}=?1 WHERE id=?2"))?
                .execute(params![v, item.node])?;
            return Ok(Some(v));
        }
        Ok(None) => issue(con, scan_id, &item.path, "error", "changed since indexing")?,
        Err(e) if e.is::<std::io::Error>() => issue(con, scan_id, &item.path, "error", &e.to_string())?,
        Err(e) => return Err(e),
    }
    Ok(None)
}

/// Find likely duplicates: same size, then same ends, then same inner samples.
/// Under 1 MB is read from even the largest file. Small files are read whole by the first
/// pass, so they are proven at once; others are proven only by `verify`.
pub fn hash_candidates(con: &Connection, root: &Path, tick: &mut Tick) -> Result<()> {
    hash_ends(con, root, tick)?;
    hash_samples(con, root, tick)
}

/// First pass: both ends of files that share a size.
pub fn hash_ends(con: &Connection, root: &Path, tick: &mut Tick) -> Result<()> {
    pass(con, root, false, tick)
}

/// Second pass: five pieces inside files whose ends matched.
pub fn hash_samples(con: &Connection, root: &Path, tick: &mut Tick) -> Result<()> {
    pass(con, root, true, tick)
}

fn pass(con: &Connection, root: &Path, sampling: bool, tick: &mut Tick) -> Result<()> {
    let scan_id: Option<i64> =
        con.query_row("SELECT MAX(id) FROM scans WHERE finished IS NOT NULL", [], |r| r.get(0))?;
    let scan_id = scan_id.ok_or("Read the folders first")?;
    {
        let (column, group, known, matching) = if sampling {
            ("sample_hash", "size, partial_hash", "AND partial_hash IS NOT NULL",
             "n.size=g.size AND n.partial_hash=g.partial_hash")
        } else {
            ("partial_hash", "size", "", "n.size=g.size")
        };
        con.execute_batch(&format!(
            "DROP TABLE IF EXISTS temp.todo;
             CREATE TEMP TABLE todo AS SELECT n.id FROM nodes n JOIN (
               SELECT {group} FROM nodes WHERE kind='file' AND present=1 AND size>0 {known}
               GROUP BY {group} HAVING COUNT(DISTINCT dev||':'||inode)>1) g ON {matching}
             WHERE n.kind='file' AND n.present=1 AND n.{column} IS NULL ORDER BY n.dev, n.inode;"
        ))?;
        let total: u64 = con.query_row("SELECT COUNT(*) FROM temp.todo", [], |r| r.get::<_, i64>(0))? as u64;
        let (mut last, mut done) = (0, 0);
        // what is already known counts too, so a resumed pass shows the whole figure
        let mut seen: HashMap<u64, u32> = HashMap::new();
        let mut found: u64 = 0;
        let mut note = |size: i64, value: &str, found: &mut u64| {
            let mut h = DefaultHasher::new();
            (size, value).hash(&mut h);
            let n = seen.entry(h.finish()).or_default();
            *n += 1;
            match *n {
                1 => {}
                2 => *found += 2,
                _ => *found += 1,
            }
        };
        {
            let mut known = con.prepare(&format!("SELECT size,{column} FROM nodes WHERE kind='file' AND present=1 AND size>0 AND {column} IS NOT NULL"))?;
            let mut rows = known.query([])?;
            while let Some(r) = rows.next()? {
                note(r.get(0)?, &r.get::<_, String>(1)?, &mut found);
            }
        }
        loop {
            let batch: Vec<Todo> = con
                .prepare_cached(&format!(
                    "SELECT t.rowid,{ITEM} FROM temp.todo t JOIN nodes n ON n.id=t.id
                     WHERE t.rowid>?1 ORDER BY t.rowid LIMIT 500"
                ))?
                .query_map([last], todo)?
                .collect::<rusqlite::Result<_>>()?;
            let Some(end) = batch.last() else { break };
            last = end.row;
            // One transaction for a hundred files or two seconds of work. Whatever ends the loop,
            // including a stop, commits what is done, so nothing is held open.
            con.execute_batch("BEGIN")?;
            let (mut pending, mut since) = (0, Instant::now());
            let outcome: Result<()> = (|| {
            for item in batch {
                tick(Progress::Hash { sampling, done, total, found, path: &item.path })?;
                done += 1;
                let small = item.size as u64 <= 2 * EDGE;
                let path = full_path(root, &item.path);
                let value = match same(con, column, &item)? {
                    Some(v) => Ok(Some(v)),
                    None if !sampling => digest(&path, item.size, item.mtime, Read_::Ends, tick),
                    None => {
                        let ends: String =
                            con.query_row("SELECT partial_hash FROM nodes WHERE id=?1", [item.node], |r| r.get(0))?;
                        let inside = if small {
                            Ok(Some(String::new()))
                        } else {
                            digest(&path, item.size, item.mtime, Read_::Samples, tick)
                        };
                        inside.map(|i| {
                            i.map(|i| blake3::hash(format!("{}:{ends}:{i}", item.size).as_bytes()).to_hex().to_string())
                        })
                    }
                };
                let stored = record(con, scan_id, column, &item, value)?;
                if let Some(v) = &stored {
                    note(item.size, v, &mut found);
                }
                if let (false, true, Some(v)) = (sampling, small, stored) {
                    // that was the whole file
                    con.execute("UPDATE nodes SET full_hash=?1 WHERE id=?2", params![v, item.node])?;
                }
                pending += 1;
                if pending >= 100 || since.elapsed() >= Duration::from_secs(2) {
                    // committed in groups: one sync per hundred files, not one per file
                    con.execute_batch("COMMIT; BEGIN")?;
                    (pending, since) = (0, Instant::now());
                }
            }
            Ok(())
            })();
            con.execute_batch("COMMIT")?;
            outcome?;
        }
        db::touch(con)?;
    }
    Ok(())
}

/// Read these duplicate sets completely. Returns (sets proven, files in sets that turned out
/// to differ). Those lose their delete marks. A stop keeps what was already read.
pub fn verify(con: &Connection, root: &Path, sets: &[String], tick: &mut Tick) -> Result<(usize, Vec<i64>)> {
    let scan_id: i64 = con.query_row("SELECT MAX(id) FROM scans", [], |r| r.get(0))?;
    let mut total = 0u64;
    for set in sets {
        total += con.query_row(
            "SELECT COUNT(*) FROM nodes WHERE sample_hash=?1 AND present=1 AND full_hash IS NULL",
            [set],
            |r| r.get::<_, i64>(0),
        )? as u64;
    }
    let (mut done, mut proven, mut differ) = (0, 0, Vec::new());
    for set in sets {
        let members: Vec<(Todo, Option<String>)> = con
            .prepare_cached(&format!(
                "SELECT 0,{ITEM},n.full_hash FROM nodes n WHERE n.sample_hash=?1 AND n.present=1"
            ))?
            .query_map([set], |r| Ok((todo(r)?, r.get(7)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut found = Vec::new();
        for (item, have) in &members {
            if have.is_some() {
                found.push(have.clone());
                continue;
            }
            tick(Progress::Verify { done, total, path: &item.path })?;
            done += 1;
            let value = match same(con, "full_hash", item)? {
                Some(v) => Ok(Some(v)),
                None => digest(&full_path(root, &item.path), item.size, item.mtime, Read_::Full, tick),
            };
            found.push(record(con, scan_id, "full_hash", item, value)?);
        }
        if found.iter().any(Option::is_none) {
            continue;
        }
        if found.windows(2).all(|w| w[0] == w[1]) {
            proven += 1;
            continue;
        }
        // not identical after all: split the set, and keep every file until you look again
        let t = con.unchecked_transaction()?;
        t.execute("UPDATE nodes SET sample_hash='full:'||full_hash WHERE sample_hash=?1", [set])?;
        let planned = t.prepare("SELECT 1 FROM sqlite_master WHERE name='decisions'")?.exists([])?;
        for (item, _) in &members {
            if planned {
                t.execute("DELETE FROM decisions WHERE node_id=?1 AND field='delete' AND value='1'", [item.node])?;
            }
            // nor may a folder holding it be thrown out as a copy
            if planned {
                t.execute(
                    "WITH RECURSIVE up(id) AS (SELECT parent_id FROM nodes WHERE id=?1
                       UNION SELECT n.parent_id FROM nodes n JOIN up ON n.id=up.id)
                     DELETE FROM decisions WHERE field='delete' AND value='1'
                       AND node_id IN (SELECT id FROM up) AND node_id IN (SELECT node_id FROM folder_members)",
                    [item.node],
                )?;
            }
            differ.push(item.node);
        }
        t.commit()?;
    }
    db::touch(con)?;
    Ok((proven, differ))
}
