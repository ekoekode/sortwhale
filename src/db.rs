//! The index database. Paths are stored as raw bytes so any file name survives.
use std::fs::OpenOptions;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension};

use crate::Result;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value BLOB);
CREATE TABLE IF NOT EXISTS scans (id INTEGER PRIMARY KEY, started REAL NOT NULL, finished REAL);
CREATE TABLE IF NOT EXISTS nodes (
  id INTEGER PRIMARY KEY,
  parent_id INTEGER REFERENCES nodes(id),
  path BLOB NOT NULL UNIQUE,          -- relative to the scanned root
  name BLOB NOT NULL,
  kind TEXT NOT NULL,                 -- dir, file, link, other
  size INTEGER NOT NULL DEFAULT 0,
  mtime_ns INTEGER, dev INTEGER, inode INTEGER,
  partial_hash TEXT, sample_hash TEXT, full_hash TEXT,
  seen_scan INTEGER NOT NULL,
  present INTEGER NOT NULL DEFAULT 1,
  born REAL);
CREATE INDEX IF NOT EXISTS nodes_parent ON nodes(parent_id);
CREATE INDEX IF NOT EXISTS nodes_size ON nodes(size) WHERE kind='file';
-- totals over live files read this small index instead of every row
CREATE INDEX IF NOT EXISTS nodes_live_files ON nodes(size) WHERE kind='file' AND present=1;
CREATE INDEX IF NOT EXISTS nodes_inode ON nodes(dev, inode);
CREATE INDEX IF NOT EXISTS nodes_sample ON nodes(sample_hash) WHERE sample_hash IS NOT NULL;
CREATE TABLE IF NOT EXISTS queue (node_id INTEGER PRIMARY KEY);
CREATE TABLE IF NOT EXISTS issues (scan_id INTEGER, path BLOB, type TEXT, detail TEXT);
CREATE TABLE IF NOT EXISTS candidates (
  node_id INTEGER, category TEXT, reason TEXT, PRIMARY KEY (node_id, category));
CREATE TABLE IF NOT EXISTS proposals (
  node_id INTEGER PRIMARY KEY, dest BLOB NOT NULL, reason TEXT, conflict INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS regen (node_id INTEGER PRIMARY KEY); -- what to throw out, whole
-- folders and projects that repeat each other; set 0 in `covered` is the inside of a package
-- folders no bulk action or suggestion may mark anything in
CREATE TABLE IF NOT EXISTS protected (node_id INTEGER PRIMARY KEY);
CREATE TABLE IF NOT EXISTS folder_sets (id INTEGER PRIMARY KEY, kind TEXT, bytes INTEGER,
  share INTEGER, camera INTEGER); -- for a part match: percent found elsewhere, and under the same names
CREATE TABLE IF NOT EXISTS folder_members (set_id INTEGER, node_id INTEGER, role TEXT, files INTEGER,
  size INTEGER, newest REAL, blocked TEXT, PRIMARY KEY (set_id, node_id));
CREATE INDEX IF NOT EXISTS folder_members_node ON folder_members(node_id);
CREATE TABLE IF NOT EXISTS covered (node_id INTEGER, set_id INTEGER, PRIMARY KEY (node_id, set_id));
CREATE TABLE IF NOT EXISTS projects (node_id INTEGER PRIMARY KEY, status TEXT, detail TEXT);
-- what a project file named, kept until the file changes so it is not opened again
CREATE TABLE IF NOT EXISTS project_cache (node_id INTEGER PRIMARY KEY, mtime_ns INTEGER, size INTEGER, refs TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS refs (project_id INTEGER, node_id INTEGER, PRIMARY KEY (node_id, project_id));
CREATE INDEX IF NOT EXISTS refs_project ON refs(project_id);
CREATE TABLE IF NOT EXISTS tasks (id TEXT PRIMARY KEY, enabled INTEGER NOT NULL DEFAULT 1,
  status TEXT NOT NULL DEFAULT 'never', started REAL, finished REAL, seconds REAL,
  count INTEGER NOT NULL DEFAULT 0, detail TEXT NOT NULL DEFAULT '', ran INTEGER NOT NULL DEFAULT 0,
  stale INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS groups (id INTEGER PRIMARY KEY, folder BLOB, name TEXT, status TEXT);
CREATE TABLE IF NOT EXISTS members (group_id INTEGER, node_id INTEGER, role TEXT,
  PRIMARY KEY (node_id, group_id));
CREATE INDEX IF NOT EXISTS members_group ON members(group_id);
";

pub fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// Record that scan facts or suggestions changed.
pub fn touch(con: &Connection) -> Result<()> {
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos().to_string();
    con.execute("INSERT OR REPLACE INTO meta VALUES ('generation', ?1)", [stamp])?;
    Ok(())
}

/// Where organised and deleted files go, relative to the scanned folder.
pub fn folders(con: &Connection) -> Result<(Vec<u8>, Vec<u8>)> {
    let get = |key: &str, other: &str| -> Result<Vec<u8>> {
        let saved: Option<Vec<u8>> =
            con.query_row("SELECT value FROM meta WHERE key=?1", [key], |r| r.get(0)).optional()?;
        Ok(saved.unwrap_or_else(|| other.as_bytes().to_vec()))
    };
    Ok((get("sorted", "sorted")?, get("deleted", "_deleted")?))
}

/// Where files wait to be re-encoded, relative to the scanned folder.
pub fn recode_folder(con: &Connection) -> Result<Vec<u8>> {
    let saved: Option<Vec<u8>> =
        con.query_row("SELECT value FROM meta WHERE key='recode'", [], |r| r.get(0)).optional()?;
    Ok(saved.unwrap_or_else(|| b"re-encode".to_vec()))
}

pub fn connect(path: &Path) -> Result<Connection> {
    // Created owner-only before SQLite sees it: the names in here can be sensitive.
    OpenOptions::new().write(true).create(true).truncate(false).mode(0o600).open(path)?;
    let con = Connection::open(path)?;
    // long: a write waits for reads running beside it, and an index run must never give up on one
    con.busy_timeout(Duration::from_secs(600))?;
    // TRUNCATE rather than WAL: safe on shared and network volumes.
    con.query_row("PRAGMA journal_mode=TRUNCATE", [], |_| Ok(()))?;
    // up to 100 MiB of table and index pages kept in memory per connection (the default is 2): repeat
    // page loads on a big index then come from memory and not from the NAS disks
    con.execute_batch("PRAGMA cache_size=-102400")?;
    con.execute_batch(SCHEMA)?;
    // a tasks table made before `stale` existed
    if !con.prepare("SELECT 1 FROM pragma_table_info('tasks') WHERE name='stale'")?.exists([])? {
        con.execute("ALTER TABLE tasks ADD COLUMN stale INTEGER NOT NULL DEFAULT 0", [])?;
    }
    // the scan a file first turned up in; empty for what was there at the first one
    if !con.prepare("SELECT 1 FROM pragma_table_info('nodes') WHERE name='first_scan'")?.exists([])? {
        con.execute("ALTER TABLE nodes ADD COLUMN first_scan INTEGER", [])?;
    }
    con.execute("CREATE INDEX IF NOT EXISTS nodes_first ON nodes(first_scan) WHERE first_scan IS NOT NULL", [])?;
    // the folder tree keeps folded names: build it again once when the folding changes
    if !con.prepare("SELECT 1 FROM meta WHERE key='folding' AND value='nfc'")?.exists([])? {
        con.execute_batch("DELETE FROM meta WHERE key='built'; INSERT OR REPLACE INTO meta(key,value) VALUES ('folding','nfc');")?;
    }
    Ok(con)
}
