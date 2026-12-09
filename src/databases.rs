//! The indexes kept side by side, one per folder, in one directory. One is active at a time.
//! The choice is remembered in a small file next to them so an update starts on the same one.
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::{json, Value};

use crate::{scan, Result};

const REMEMBER: &str = "active-database";

fn folder_of(db: &Path) -> PathBuf {
    db.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new(".")).to_path_buf()
}

/// A name that is only a file name: no folders, no dots at the front, ends in .db.
fn plain(file: &str) -> bool {
    !file.is_empty()
        && file.len() <= 120
        && file.ends_with(".db")
        && !file.starts_with('.')
        && !file.contains(['/', '\\', '\0'])
}

/// The database to start on: the one chosen last time if it is still there, else `given`.
pub fn remembered(given: &Path) -> PathBuf {
    let dir = folder_of(given);
    match fs::read_to_string(dir.join(REMEMBER)) {
        Ok(name) if plain(name.trim()) && dir.join(name.trim()).is_file() => dir.join(name.trim()),
        _ => given.to_path_buf(),
    }
}

pub fn remember(db: &Path) -> Result<()> {
    let name = db.file_name().and_then(|n| n.to_str()).ok_or("Database name")?;
    fs::write(folder_of(db).join(REMEMBER), name)?;
    Ok(())
}

/// Every database in the directory, with the folder it indexes and when it was last indexed.
pub fn list(active: &Path) -> Result<Vec<Value>> {
    let mut found: Vec<(String, PathBuf)> = fs::read_dir(folder_of(active))?
        .filter_map(|e| e.ok())
        .filter_map(|e| Some((e.file_name().to_str()?.to_string(), e.path())))
        .filter(|(n, p)| plain(n) && p.is_file())
        .collect();
    found.sort();
    let active_name = active.file_name().and_then(|n| n.to_str()).unwrap_or("");
    Ok(found
        .into_iter()
        .map(|(file, path)| {
            let meta = fs::metadata(&path).ok();
            let (folder, finished) = peek(&path);
            json!({ "file": file, "name": file.trim_end_matches(".db"), "folder": folder, "finished": finished,
                "size": meta.as_ref().map_or(0, |m| m.len()),
                "active": file == active_name })
        })
        .collect())
}

/// The folder and last finished scan of a database, read without changing it.
fn peek(path: &Path) -> (Option<String>, Option<f64>) {
    let Ok(con) = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY) else { return (None, None) };
    let _ = con.busy_timeout(std::time::Duration::from_secs(2));
    let folder = con
        .query_row("SELECT CAST(value AS BLOB) FROM meta WHERE key='root'", [], |r| r.get::<_, Vec<u8>>(0))
        .optional()
        .ok()
        .flatten()
        .map(|b| String::from_utf8_lossy(&b).into_owned());
    let finished = con.query_row("SELECT MAX(finished) FROM scans", [], |r| r.get::<_, Option<f64>>(0)).ok().flatten();
    (folder, finished)
}

/// A database for a folder: the existing one if there is one, else a new one named after it.
/// Returns the path and whether it was already there.
pub fn create(active: &Path, folder: &str) -> Result<(PathBuf, bool)> {
    let wrong = "Enter the full path of a folder that exists";
    let full = Some(Path::new(folder.trim())).filter(|p| p.is_absolute()).and_then(|p| fs::canonicalize(p).ok());
    let full = full.filter(|p| p.is_dir()).ok_or(wrong)?;
    let dir = folder_of(active);
    if fs::canonicalize(&dir)?.starts_with(&full) {
        return Err("The databases must be outside that folder".into());
    }
    let wanted = full.as_os_str().as_bytes();
    for entry in list(active)? {
        if entry["folder"].as_str().map(str::as_bytes) == Some(wanted) {
            return Ok((dir.join(entry["file"].as_str().unwrap_or("")), true));
        }
    }
    let base: String = full
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("archive")
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let base = base.trim_matches('-');
    let base = if base.is_empty() { "archive" } else { &base[..base.len().min(60)] };
    let mut path = dir.join(format!("{base}.db"));
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("{base}-{n}.db"));
        n += 1;
    }
    scan::open(&full, &path)?; // makes the database and ties it to the folder
    Ok((path, false))
}

/// Remove one database file (and its journal and Claude's copy). Backups are left alone.
pub fn delete(active: &Path, file: &str) -> Result<()> {
    if !plain(file) {
        return Err("No such database".into());
    }
    let dir = folder_of(active);
    let path = dir.join(file);
    if !path.is_file() {
        return Err("No such database".into());
    }
    if path.file_name() == active.file_name() {
        return Err("Switch to another database first".into());
    }
    for extra in ["-journal", ".claude"] {
        let mut p = path.as_os_str().to_owned();
        p.push(extra);
        let _ = fs::remove_file(PathBuf::from(p));
    }
    let _ = fs::remove_dir_all(crate::reencode::test_dir(&path));
    let mut extra = path.as_os_str().to_owned();
    extra.push(".claude.new");
    let _ = fs::remove_file(PathBuf::from(extra));
    fs::remove_file(path)?;
    Ok(())
}
