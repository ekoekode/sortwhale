//! Which media editing projects refer to. Project files are read, never changed.
//!
//! Premiere (.prproj) and Final Cut XML (.fcpxml) are read; anything else is unreadable.
//! Doubt protects a file: a loose name match counts as used, and a project that cannot be
//! fully read makes the media around it "unknown", never "unused".
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::OpenOptions;
use std::io::{self, BufReader, Read, Seek};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::rc::Rc;

use flate2::read::MultiGzDecoder;
use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;
use rusqlite::{params, Connection, OptionalExtension};
use unicode_normalization::UnicodeNormalization;

use crate::rules::Rules;
use crate::{db, Result};

pub const PROJECT_EXT: [&str; 6] = [".prproj", ".aep", ".aepx", ".drp", ".ptx", ".ptf"];
const FCPXML: &str = ".fcpxml";
pub const PACKAGE_EXT: [&str; 2] = [".fcpbundle", ".logicx"];
pub const FOOTAGE: [&str; 18] = [".mp4", ".mov", ".mxf", ".avi", ".mts", ".m2ts", ".m4v", ".mkv",
    ".mpg", ".braw", ".r3d", ".wav", ".aif", ".aiff", ".mp3", ".m4a", ".aac", ".flac"];
const PICTURES: [&str; 8] = [".jpg", ".jpeg", ".png", ".tif", ".tiff", ".psd", ".ai", ".gif"];
const PREMIERE_TAGS: [&[u8]; 3] = [b"ActualMediaFilePath", b"FilePath", b"RelativePath"];
const MAX_BYTES: u64 = 1_000_000_000; // unpacked
const MAX_EVENT: u64 = 64_000_000; // one tag or run of text, so memory stays bounded
const MAX_REFS: usize = 200_000;

/// The extension of a name, lower case, with its dot. A leading dot is not an extension.
pub fn ext(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or("");
    let trimmed = name.trim_start_matches('.');
    trimmed.rfind('.').map_or(String::new(), |i| trimmed[i..].to_lowercase())
}

pub fn is_project_file(ext: &str) -> bool {
    PROJECT_EXT.contains(&ext) || ext == FCPXML
}

pub fn is_package(name: &str) -> bool {
    PACKAGE_EXT.iter().any(|e| name.ends_with(e))
}

pub fn is_footage(ext: &str) -> bool {
    FOOTAGE.contains(&ext)
}

pub(crate) fn is_media(ext: &str) -> bool {
    is_footage(ext) || PICTURES.contains(&ext) || ext == ".heic"
}

/// Counts what is read, to stop a hostile project from filling memory or running for ever.
struct Limited<R> {
    inner: R,
    total: u64,
    event: Rc<Cell<u64>>,
}

impl<R: Read> Read for Limited<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.total += n as u64;
        self.event.set(self.event.get() + n as u64);
        if self.total > MAX_BYTES || self.event.get() > MAX_EVENT {
            return Err(io::Error::other("too large"));
        }
        Ok(n)
    }
}

fn add(found: &mut HashSet<String>, value: &str) -> Result<()> {
    let value = value.trim();
    let value = value.strip_prefix("file:").map_or_else(|| value.to_string(), unquote);
    if is_media(&ext(&value)) {
        found.insert(value);
        if found.len() > MAX_REFS {
            return Err("too many references".into());
        }
    }
    Ok(())
}

pub fn unquote(value: &str) -> String {
    let b = value.as_bytes();
    let hex = |c: u8| (c as char).to_digit(16);
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn sources(tag: &BytesStart, found: &mut HashSet<String>) -> Result<()> {
    for attr in tag.attributes() {
        let attr = attr?;
        if attr.key.as_ref() == b"src" {
            let raw = std::str::from_utf8(&attr.value)?;
            add(found, &quick_xml::escape::unescape(raw)?)?;
        }
    }
    Ok(())
}

/// Media paths named in a project, streamed so large projects fit in a small server.
/// Anything not well formed is an error: a half-read project must never count as read.
fn paths_in(stream: impl Read, fcpxml: bool) -> Result<HashSet<String>> {
    let event_size = Rc::new(Cell::new(0));
    let limited = Limited { inner: stream, total: 0, event: event_size.clone() };
    let mut reader = Reader::from_reader(BufReader::new(limited));
    let (mut buf, mut found, mut text) = (Vec::new(), HashSet::new(), String::new());
    let (mut depth, mut roots, mut wanted) = (0usize, 0usize, false);
    loop {
        buf.clear();
        event_size.set(0);
        match reader.read_event_into(&mut buf)? {
            Event::Eof => break,
            // entity definitions are how XML expansion attacks work
            Event::DocType(d) => {
                if d.windows(8).any(|w| w == b"<!ENTITY") {
                    return Err("declares XML entities".into());
                }
            }
            Event::Start(tag) => {
                roots += usize::from(depth == 0);
                depth += 1;
                if fcpxml {
                    sources(&tag, &mut found)?;
                } else if PREMIERE_TAGS.contains(&tag.name().as_ref()) {
                    wanted = true;
                    text.clear();
                }
            }
            Event::Empty(tag) => {
                roots += usize::from(depth == 0);
                if fcpxml {
                    sources(&tag, &mut found)?;
                }
            }
            Event::End(tag) => {
                depth = depth.checked_sub(1).ok_or("unmatched end tag")?;
                if wanted && PREMIERE_TAGS.contains(&tag.name().as_ref()) {
                    add(&mut found, &text)?;
                    wanted = false;
                }
            }
            Event::Text(t) => {
                let t = std::str::from_utf8(&t)?;
                if depth == 0 && !t.trim_start_matches('\u{feff}').trim().is_empty() {
                    return Err("text outside the document".into());
                }
                if wanted && text.len() < 10_000 {
                    text.push_str(t);
                }
            }
            Event::CData(t) => {
                if wanted && text.len() < 10_000 {
                    text.push_str(std::str::from_utf8(&t)?);
                }
            }
            Event::GeneralRef(r) => {
                let name = std::str::from_utf8(&r)?;
                let value = quick_xml::escape::unescape(&format!("&{name};"))?.into_owned();
                if wanted && text.len() < 10_000 {
                    text.push_str(&value);
                }
            }
            _ => {}
        }
        if roots > 1 {
            return Err("more than one document".into());
        }
    }
    if depth != 0 || roots == 0 {
        return Err("incomplete document".into());
    }
    Ok(found)
}

fn parse(path: &Path, fcpxml: bool) -> Result<HashSet<String>> {
    let mut f = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)?;
    if !f.metadata()?.is_file() {
        return Err("not a file".into());
    }
    let mut magic = [0u8; 2];
    let packed = f.read_exact(&mut magic).is_ok() && magic == [0x1f, 0x8b];
    f.rewind()?;
    if packed {
        paths_in(MultiGzDecoder::new(f), fcpxml)
    } else {
        paths_in(f, fcpxml)
    }
}

/// A path as comparable pieces: same accents, same case, either kind of slash.
fn parts(path: &str) -> Vec<String> {
    let folded = path.replace('\\', "/").nfc().collect::<String>().to_lowercase();
    let folded = folded.replace('ß', "ss").replace('ς', "σ");
    folded.split('/').filter(|p| !matches!(*p, "" | "." | "..")).map(str::to_string).collect()
}

/// (files that fit this reference, whether the folder matches as well as the name)
fn matches(con: &Connection, reference: &str) -> Result<(Vec<i64>, bool)> {
    let wanted = parts(reference);
    let Some(name) = wanted.last() else { return Ok((Vec::new(), false)) };
    let (mut best, mut ids) = (0, Vec::new());
    let mut q = con.prepare_cached("SELECT id,path FROM temp.media WHERE name=?1")?;
    let mut rows = q.query([name])?;
    while let Some(row) = rows.next()? {
        let have: String = row.get(1)?;
        let n = wanted.iter().rev().zip(have.split('/').rev()).take_while(|(a, b)| a.as_str() == *b).count();
        if n > best {
            (best, ids) = (n, vec![row.get(0)?]);
        } else if n == best {
            ids.push(row.get(0)?);
        }
    }
    Ok((ids, best >= 2))
}

/// Raise this when the readers change what they pull out, so saved reads are not reused.
const READER_VERSION: &str = "1";

/// Read every project and record what it refers to. A project file that has not changed since
/// the last read is not opened again.
pub fn read(con: &Connection, root: &Path, tick: &mut dyn FnMut(usize, usize, &[u8]) -> Result<()>) -> Result<()> {
    let rules = Rules::load(con)?;
    let saved: Option<String> = con.query_row("SELECT CAST(value AS TEXT) FROM meta WHERE key='reader_version'", [], |r| r.get(0)).optional()?;
    if saved.as_deref() != Some(READER_VERSION) {
        con.execute("DELETE FROM project_cache", [])?;
        con.execute("INSERT OR REPLACE INTO meta VALUES ('reader_version', ?1)", [READER_VERSION])?;
    }
    // Media names go in a temporary table, not in memory: there can be millions.
    con.execute_batch(
        "DROP TABLE IF EXISTS temp.media; CREATE TEMP TABLE media (name TEXT, id INTEGER, path TEXT);",
    )?;
    let mut found: Vec<(i64, Vec<u8>, String)> = Vec::new();
    {
        let t = con.unchecked_transaction()?;
        {
        let mut q = t.prepare("SELECT id,path,kind FROM nodes WHERE present=1")?;
        let mut put = t.prepare("INSERT INTO temp.media VALUES (?1,?2,?3)")?;
        let mut rows = q.query([])?;
        while let Some(row) = rows.next()? {
            let (id, path, kind): (i64, Vec<u8>, String) = (row.get(0)?, row.get(1)?, row.get(2)?);
            let text = String::from_utf8_lossy(&path);
            let name = text.rsplit('/').next().unwrap_or("").to_lowercase();
            let e = ext(&name);
            if name.starts_with("._") {
                continue;
            }
            if kind == "file" && is_media(&e) {
                let pieces = parts(&text);
                if let Some(last) = pieces.last() {
                    put.execute(params![last, id, pieces.join("/")])?;
                }
            } else if (kind == "file" && rules.is_project_ext(&e)) || (kind == "dir" && is_package(&name)) {
                found.push((id, path, e));
            }
        }
        }
        t.execute_batch("CREATE INDEX temp.media_name ON media(name); DELETE FROM projects; DELETE FROM refs;")?;
        t.commit()?;
    }
    let total = found.len();
    for (i, (node, path, e)) in found.into_iter().enumerate() {
        tick(i, total, &path)?;
        let (mut status, mut detail) = ("unreadable", "format not supported yet".to_string());
        let t = con.unchecked_transaction()?;
        // A type switched off is not opened, but its project is still recorded as not read, so the
        // media beside it is never judged unused.
        let off = rules.project_type(&e).is_some_and(|t| !t.enabled);
        if off {
            (status, detail) = ("skipped", "switched off in the rules".to_string());
        } else if e == ".prproj" || e == FCPXML {
            // an unchanged file (same size and modified time) is not opened again
            let stamp: (Option<i64>, i64) = t.query_row("SELECT mtime_ns,size FROM nodes WHERE id=?1", [node], |r| Ok((r.get(0)?, r.get(1)?)))?;
            let kept: Option<String> = match stamp.0 {
                Some(m) => t.query_row("SELECT refs FROM project_cache WHERE node_id=?1 AND mtime_ns=?2 AND size=?3", params![node, m, stamp.1],
                    |r| r.get(0)).optional()?,
                None => None,
            };
            let parsed = match kept.and_then(|k| serde_json::from_str::<HashSet<String>>(&k).ok()) {
                Some(refs) => Ok(refs),
                // a folder swapped for a link since the scan must not lead outside the archive
                None if crate::executor::link_above(root, &path).is_some() => Err("a link is in the way".into()),
                None => parse(&root.join(OsStr::from_bytes(&path)), e == FCPXML).inspect(|refs| {
                    if let Some(m) = stamp.0 {
                        let list = serde_json::to_string(refs).unwrap_or_default();
                        let _ = t.execute("INSERT OR REPLACE INTO project_cache VALUES (?1,?2,?3,?4)", params![node, m, stamp.1, list]);
                    }
                }),
            };
            match parsed {
                Ok(refs) => {
                    let mut missing = 0;
                    for reference in &refs {
                        let (ids, sure) = matches(&t, reference)?;
                        missing += usize::from(!sure);
                        for m in ids {
                            t.prepare_cached("INSERT OR IGNORE INTO refs VALUES (?1,?2)")?.execute([node, m])?;
                        }
                    }
                    if refs.is_empty() {
                        detail = "no media paths found".into();
                    } else if missing > 0 {
                        (status, detail) = ("missing", format!("{missing} of {} media not found", refs.len()));
                    } else {
                        (status, detail) = ("read", format!("{} media", refs.len()));
                    }
                }
                Err(error) => detail = error.to_string().chars().take(200).collect(),
            }
        }
        t.execute("INSERT INTO projects VALUES (?1,?2,?3)", params![node, status, detail])?;
        t.commit()?;
    }
    con.execute_batch("DROP TABLE temp.media")?;
    db::touch(con)
}

/// (used ids, unused ids). Unused: footage beside a fully read project, named by none.
pub fn usage(con: &Connection) -> Result<(HashSet<i64>, Vec<i64>)> {
    let used: HashSet<i64> = con
        .prepare("SELECT node_id FROM refs")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    // folder holding a project -> every project in it was fully read
    let mut trees: HashMap<Vec<u8>, bool> = HashMap::new();
    let mut q = con.prepare("SELECT n.path,p.status FROM projects p JOIN nodes n ON n.id=p.node_id WHERE n.present=1")?;
    let mut rows = q.query([])?;
    while let Some(row) = rows.next()? {
        let (path, status): (Vec<u8>, String) = (row.get(0)?, row.get(1)?);
        *trees.entry(parent(&path).to_vec()).or_insert(true) &= status == "read";
    }
    let mut unused = Vec::new();
    if trees.is_empty() {
        return Ok((used, unused));
    }
    let top = trees.get(&b""[..]).copied().unwrap_or(true);
    let mut q = con.prepare("SELECT id,path FROM nodes WHERE present=1 AND kind='file'")?;
    let mut rows = q.query([])?;
    while let Some(row) = rows.next()? {
        let (id, path): (i64, Vec<u8>) = (row.get(0)?, row.get(1)?);
        let name = String::from_utf8_lossy(&path).to_lowercase();
        let mut pieces: Vec<&str> = name.split('/').collect();
        let last = pieces.pop().unwrap_or("");
        if used.contains(&id) || !is_footage(&ext(last)) || pieces.iter().any(|p| is_package(p)) || last.starts_with("._") {
            continue;
        }
        // a project at the very top says nothing about its folders
        let (mut above, mut any, mut all) = (&path[..], false, true);
        while above.contains(&b'/') {
            above = parent(above);
            if let Some(&read) = trees.get(above) {
                any = true;
                all &= read;
            }
        }
        if any && all && top {
            unused.push(id);
        }
    }
    Ok((used, unused))
}

/// The folder part of a path; empty at the top.
pub fn parent(path: &[u8]) -> &[u8] {
    path.iter().rposition(|&c| c == b'/').map_or(b"", |i| &path[..i])
}
