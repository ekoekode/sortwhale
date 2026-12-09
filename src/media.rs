//! Preview and download: read-only access to one indexed file, chosen by its id.
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

use rusqlite::{Connection, OptionalExtension};
use serde_json::{json, Value};

use crate::browse::name;
use crate::{db, Result};

const LIFETIME: u64 = 3600;

/// Only these are ever shown inside the browser. HTML and SVG can run code, so they are not here.
pub fn kind(name: &str) -> (Option<&'static str>, &'static str) {
    let ext = name.rsplit_once('.').map_or(String::new(), |(_, e)| e.to_lowercase());
    let (group, mime) = match ext.as_str() {
        "jpg" | "jpeg" => ("image", "image/jpeg"),
        "png" => ("image", "image/png"),
        "gif" => ("image", "image/gif"),
        "webp" => ("image", "image/webp"),
        "mp4" | "m4v" => ("video", "video/mp4"),
        "mov" => ("video", "video/quicktime"),
        "webm" => ("video", "video/webm"),
        "mp3" => ("audio", "audio/mpeg"),
        "wav" => ("audio", "audio/wav"),
        "m4a" => ("audio", "audio/mp4"),
        "aac" => ("audio", "audio/aac"),
        "flac" => ("audio", "audio/flac"),
        "pdf" => ("pdf", "application/pdf"),
        "txt" | "md" | "csv" | "log" | "json" | "xml" => ("text", "text/plain; charset=utf-8"),
        _ => return (None, "application/octet-stream"),
    };
    (Some(group), mime)
}

fn sign(key: &[u8; 32], node: i64, expires: u64) -> blake3::Hash {
    blake3::keyed_hash(key, format!("{node}:{expires}").as_bytes())
}

/// Is this a link we handed out, and still fresh?
pub fn signed(key: &[u8; 32], node: i64, expires: u64, given: &str) -> bool {
    // Hash equality takes the same time whatever differs
    blake3::Hash::from_hex(given).is_ok_and(|g| g == sign(key, node, expires)) && expires as f64 >= db::now()
}

/// (full path, name) of an indexed regular file that is still inside the scanned folder.
pub fn locate(con: &Connection, node: i64) -> Result<(PathBuf, String)> {
    let row: Option<(Vec<u8>, Vec<u8>)> = con
        .query_row("SELECT path,name FROM nodes WHERE id=?1 AND kind='file' AND present=1", [node], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?;
    let root: Option<Vec<u8>> =
        con.query_row("SELECT CAST(value AS BLOB) FROM meta WHERE key='root'", [], |r| r.get(0)).optional()?;
    let (Some((path, file)), Some(root)) = (row, root) else { return Err("Not an indexed file".into()) };
    let gone = "Cannot reach the file. Is the share mounted?";
    let full = fs::canonicalize(OsStr::from_bytes(&root)).map_err(|_| gone)?.join(OsStr::from_bytes(&path));
    if fs::canonicalize(&full).map_err(|_| gone)? != full {
        return Err("A link is in the way".into());
    }
    Ok((full, name(&file)))
}

/// Open for reading, refusing links and anything that is not an ordinary file.
pub fn open(full: &PathBuf) -> Result<(File, u64)> {
    let f = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(full)?;
    let st = f.metadata()?;
    if !st.is_file() {
        return Err("Not an ordinary file".into());
    }
    Ok((f, st.len()))
}

/// A signed, expiring link to something the server may stream: `prefix` is "" for an indexed file, or
/// "t" for a test sample; `id` is its number.
pub fn link(key: &[u8; 32], prefix: &str, id: i64) -> String {
    let expires = db::now() as u64 + LIFETIME;
    format!("/file/{prefix}{id}?e={expires}&k={}", sign(key, id + if prefix == "t" { TEST_BASE } else { 0 }, expires).to_hex())
}
/// Test samples are signed as if they were nodes this far up, so a link to one never opens a real file.
pub const TEST_BASE: i64 = 1 << 40;

pub fn describe(con: &Connection, key: &[u8; 32], node: i64) -> Result<Value> {
    let (full, name) = locate(con, node)?;
    let size = fs::symlink_metadata(full)?.len();
    let expires = db::now() as u64 + LIFETIME;
    let signature = sign(key, node, expires).to_hex().to_string();
    Ok(json!({ "name": name, "size": size, "kind": kind(&name).0,
        "url": format!("/file/{node}?e={expires}&k={signature}") }))
}

/// (start, end) inclusive; Ok(None) for the whole file; Err if it cannot be satisfied.
pub fn byte_range(header: Option<&str>, size: u64) -> std::result::Result<Option<(u64, u64)>, ()> {
    let Some(spec) = header.and_then(|h| h.strip_prefix("bytes=")) else { return Ok(None) };
    let Some((first, last)) = spec.trim().split_once('-') else { return Ok(None) };
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if !digits(first) || !digits(last) || (first.is_empty() && last.is_empty()) {
        return Ok(None);
    }
    let number = |s: &str| s.parse::<u64>().unwrap_or(u64::MAX);
    let (start, end) = if first.is_empty() {
        (size.saturating_sub(number(last)), size.saturating_sub(1))
    } else {
        let end = if last.is_empty() { u64::MAX } else { number(last) };
        (number(first), end.min(size.saturating_sub(1)))
    };
    if start > end || start >= size {
        return Err(());
    }
    Ok(Some((start, end)))
}
