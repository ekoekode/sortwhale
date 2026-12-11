//! Turn the open plan into renames, and check them against the disk. Reads only.
//!
//! Folders are held in memory while planning; files are streamed from the database.
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::{self, Metadata};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, Row};
use serde_json::{json, Value};

use crate::browse::name;
use crate::plan::{below, Model};
use crate::tree::lower;
use crate::{db, Result};

const MOST_PROBLEMS: usize = 50;

#[derive(Debug, Clone, PartialEq)]
pub struct Move {
    pub src: Vec<u8>,
    pub dst: Vec<u8>,
    pub dir: bool,
    pub files: i64,
    pub bytes: i64,
    pub trash: bool,
    /// goes to the re-encode folder to be re-encoded there
    pub recode: bool,
    /// high, medium or low, for a file going to be re-encoded
    pub profile: Option<String>,
}

struct Node {
    id: i64,
    parent: Option<i64>,
    path: Vec<u8>,
    size: i64,
    target: Vec<u8>,
    rec: Option<String>,
}

struct Dir {
    node: Node,
    whole: bool,
    files: i64,
    bytes: i64,
}

/// The folder the index was built from.
pub fn root(con: &Connection) -> Result<PathBuf> {
    let saved: Option<Vec<u8>> = con
        .query_row("SELECT CAST(value AS BLOB) FROM meta WHERE key='root'", [], |r| r.get(0))
        .optional()?;
    let root = saved.map(|s| PathBuf::from(OsStr::from_bytes(&s)));
    Ok(root
        .filter(|r| r.is_dir())
        .ok_or("The scanned folder is not reachable. Mount the share and try again.")?)
}

pub fn join(root: &Path, path: &[u8]) -> PathBuf {
    root.join(OsStr::from_bytes(path))
}

/// Everything present, folders or files, with where the plan puts it.
fn each(con: &Connection, bin: &[u8], recode: &[u8], dirs: bool, f: &mut dyn FnMut(Node)) -> Result<()> {
    let pile = below(bin).0;
    let waiting = below(recode).0;
    let sorted = below(&db::folders(con)?.0).0;
    let mut q = con.prepare(
        "SELECT n.id,n.parent_id,n.path,n.size,e.vpath,e.dele,e.rec FROM nodes n JOIN eff e ON e.id=n.id
         WHERE n.present=1 AND (n.kind='dir')=?1",
    )?;
    let mut rows = q.query([dirs])?;
    let read = |r: &Row| -> rusqlite::Result<Node> {
        let path: Vec<u8> = r.get(2)?;
        let target = if path.is_empty() || path.starts_with(&pile) || path.starts_with(&waiting) {
            path.clone()
        } else if r.get::<_, bool>(5)? {
            [&pile, &path[..]].concat()
        } else if r.get::<_, Option<String>>(6)?.is_some() && !dirs && r.get::<_, Vec<u8>>(4)?.starts_with(&sorted) {
            // waits in the re-encode folder, in the folder it would have been sorted into
            [&waiting[..], &r.get::<_, Vec<u8>>(4)?[..]].concat()
        } else {
            r.get(4)?
        };
        let rec = if dirs || !target.starts_with(&waiting) { None } else { r.get::<_, Option<String>>(6)? };
        Ok(Node { id: r.get(0)?, parent: r.get(1)?, size: r.get(3)?, path, target, rec })
    };
    while let Some(r) = rows.next()? {
        f(read(r)?);
    }
    Ok(())
}

/// Every folder above `path`, outermost first.
fn above(path: &[u8]) -> impl Iterator<Item = &[u8]> {
    path.iter().enumerate().filter(|(_, &b)| b == b'/').map(move |(i, _)| &path[..i])
}

/// A move left out of the run because of what is in its way.
#[derive(Debug, Clone)]
pub struct Skip {
    pub item: Move,
    pub reason: String,
    /// a different name would get it there
    pub renamable: bool,
}

/// The renames the open plan asks for, and what stands in the way. Moves that would collide are
/// left out (see `planned`): nothing is ever overwritten, and the rest can still be moved.
pub fn operations(model: &Model) -> Result<(Vec<Move>, Vec<String>)> {
    let (moves, problems, _) = planned(model)?;
    Ok((moves, problems))
}

/// `operations`, and what was left out and why.
pub fn planned(model: &Model) -> Result<(Vec<Move>, Vec<String>, Vec<Skip>)> {
    let line = model.open_line()?;
    if model.plan_of(line)? != line {
        return Err("Merge or leave the branch first: only a plan can be applied".into());
    }
    let (moves, _) = changes(model)?;
    let problems = blockers(model, line)?;
    let (moves, skipped) = apart(model.con, moves)?;
    Ok((moves, problems, skipped))
}

/// Everything the open version, plan or branch, would change on disk.
pub fn changes(model: &Model) -> Result<(Vec<Move>, Vec<String>)> {
    model.refresh()?;
    let con = model.con;
    let bin = db::folders(con)?.1;
    let recode = db::recode_folder(con)?;
    let mut dirs: Vec<Dir> = Vec::new();
    each(con, &bin, &recode, true, &mut |node| {
        let whole = node.path != node.target;
        let bytes = node.size;
        dirs.push(Dir { node, whole, files: 0, bytes });
    })?;
    dirs.sort_by(|a, b| a.node.path.cmp(&b.node.path));
    let at: HashMap<i64, usize> = dirs.iter().enumerate().map(|(i, d)| (d.node.id, i)).collect();

    // A folder moves in one piece only if everything in it goes along unchanged.
    // Into a folder that already exists, or one that two folders share: move the contents.
    let staying: HashSet<Vec<u8>> =
        dirs.iter().filter(|d| !d.whole).map(|d| lower(&d.node.path)).collect();
    let mut heading: HashMap<Vec<u8>, Vec<usize>> = HashMap::new();
    for (i, d) in dirs.iter().enumerate().filter(|(_, d)| d.whole) {
        heading.entry(lower(&d.node.target)).or_default().push(i);
    }
    let own: Vec<Vec<u8>> = dirs.iter().map(|d| lower(&d.node.path)).collect();
    let mut split: HashSet<usize> = HashSet::new();
    for (target, ids) in &heading {
        if staying.contains(target) || ids.len() > 1 {
            split.extend(ids);
        }
    }
    // Something from outside lands inside a folder's destination: move that folder's contents.
    let mut outsider = |n: &Node| {
        if n.path == n.target {
            return;
        }
        let (source, target) = (lower(&n.path), lower(&n.target));
        for folder in above(&target) {
            for &i in heading.get(folder).into_iter().flatten() {
                let inside = source.strip_prefix(&own[i][..]).is_some_and(|r| r.is_empty() || r[0] == b'/');
                if !inside {
                    split.insert(i);
                }
            }
        }
    };
    dirs.iter().for_each(|d| outsider(&d.node));
    each(con, &bin, &recode, false, &mut |n| outsider(&n))?;
    for i in split {
        dirs[i].whole = false;
    }

    let follows = |n: &Node, up: &Node| n.target == [&up.target[..], &n.path[up.path.len()..]].concat();
    // Deletes are done first, so what is thrown out of a folder does not stop it moving in one
    // piece. That holds only where nothing inside is kept: `kept` is a folder with something to keep.
    let pile = below(&bin).0;
    let thrown = |n: &Node| n.path != n.target && n.target.starts_with(&pile);
    let mut kept: Vec<bool> = dirs.iter().map(|d| !thrown(&d.node)).collect();
    each(con, &bin, &recode, false, &mut |n| {
        let Some(&p) = n.parent.and_then(|p| at.get(&p)) else { return };
        if !thrown(&n) {
            kept[p] = true;
        } else if !thrown(&dirs[p].node) {
            return; // gone before the folder moves
        }
        if !follows(&n, &dirs[p].node) {
            dirs[p].whole = false;
        }
        dirs[p].files += 1;
        dirs[p].bytes += n.size;
    })?;
    for i in (0..dirs.len()).rev() {
        let Some(&p) = dirs[i].node.parent.and_then(|p| at.get(&p)) else { continue };
        if kept[i] {
            kept[p] = true;
        } else if !thrown(&dirs[p].node) {
            continue;
        }
        if !follows(&dirs[i].node, &dirs[p].node) || !dirs[i].whole {
            dirs[p].whole = false;
        }
        let (files, bytes) = (dirs[i].files, dirs[i].bytes);
        dirs[p].files += files;
        dirs[p].bytes += bytes;
    }
    // Where something was not indexed, do not carry the folders around it blindly.
    let mut unsure: HashSet<Vec<u8>> = HashSet::new();
    let mut q = con.prepare(
        "SELECT CAST(path AS BLOB) FROM issues WHERE scan_id=(SELECT MAX(id) FROM scans)
         AND NOT (type='skipped' AND detail='system folder')",
    )?;
    let mut rows = q.query([])?;
    while let Some(r) = rows.next()? {
        let path: Vec<u8> = r.get(0)?;
        unsure.extend(above(&path).map(<[u8]>::to_vec));
        unsure.insert(path);
    }
    for d in &mut dirs {
        if unsure.contains(&d.node.path) {
            d.whole = false;
        }
    }

    let waiting = below(&recode).0;
    let mut moves = Vec::new();
    let mut covered: HashMap<i64, bool> = HashMap::new(); // folder carried along, and whether to the bin
    let step = |n: &Node, dir, files, bytes| Move {
        src: n.path.clone(),
        dst: n.target.clone(),
        dir,
        files,
        bytes,
        trash: n.target.starts_with(&pile),
        recode: n.target.starts_with(&waiting) && n.path != n.target,
        profile: n.rec.clone().filter(|_| n.target.starts_with(&waiting) && n.path != n.target),
    };
    for d in &dirs {
        let carried = d.node.parent.and_then(|p| covered.get(&p).copied()).filter(|&bin| bin || !thrown(&d.node));
        if let Some(bin) = carried {
            covered.insert(d.node.id, bin);
        } else if d.node.path != d.node.target && d.whole {
            covered.insert(d.node.id, thrown(&d.node));
            moves.push(step(&d.node, true, d.files, d.bytes));
        }
    }
    each(con, &bin, &recode, false, &mut |n| {
        let carried = n.parent.and_then(|p| covered.get(&p).copied()).is_some_and(|bin| bin || !thrown(&n));
        if n.path != n.target && !carried {
            moves.push(step(&n, false, 1, n.size));
        }
    })?;
    // deletes first, while every path is still where the index saw it
    moves.sort_by(|a, b| (!a.trash, &a.src).cmp(&(!b.trash, &b.src)));
    Ok((moves, Vec::new()))
}

/// What stops the whole run.
fn blockers(model: &Model, line: i64) -> Result<Vec<String>> {
    let con = model.con;
    let mut out = Vec::new();
    if con.prepare("SELECT 1 FROM scans WHERE finished IS NULL")?.exists([])? {
        out.push("The index is incomplete. Resume it first.".to_string());
    }
    let unreviewed: i64 = con.query_row(
        "SELECT COUNT(*) FROM decisions d JOIN nodes n ON n.id=d.node_id JOIN eff e ON e.id=n.id
         WHERE d.line=?1 AND d.field='delete' AND d.value='1' AND d.author='index'
         AND n.present=1 AND e.dele=1",
        [line],
        |r| r.get(0),
    )?;
    if unreviewed > 0 {
        out.push(format!(
            "{unreviewed} suggested deletes are not reviewed. Open Deletes to keep or confirm them."
        ));
    }
    Ok(out)
}

/// Is `path` the folder itself, or something in it?
fn within(path: &[u8], folder: &[u8]) -> bool {
    path.strip_prefix(folder).is_some_and(|rest| rest.is_empty() || rest[0] == b'/')
}

/// Separate the moves that can be made from those with something in the way, by the index and by
/// what is on disk now.
fn apart(con: &Connection, moves: Vec<Move>) -> Result<(Vec<Move>, Vec<Skip>)> {
    let targets: HashSet<Vec<u8>> = moves.iter().map(|m| lower(&m.dst)).collect();
    let mut taken: HashSet<Vec<u8>> = HashSet::new();
    let mut files_there: HashSet<Vec<u8>> = HashSet::new();
    let needed: HashSet<Vec<u8>> = targets.iter().flat_map(|t| above(t).map(<[u8]>::to_vec)).collect();
    let mut q = con.prepare("SELECT path,kind FROM nodes WHERE present=1")?;
    let mut rows = q.query([])?;
    while let Some(r) = rows.next()? {
        let path = lower(&r.get::<_, Vec<u8>>(0)?);
        if targets.contains(&path) {
            taken.insert(path.clone());
        }
        // a file already sitting where a destination folder has to go blocks it too
        if needed.contains(&path) && r.get::<_, String>(1)? != "dir" {
            files_there.insert(path);
        }
    }
    let disk = root(con).ok();
    let bin = below(&db::folders(con)?.1).0;
    // a library the app has open is not moved, nor anything in or around it
    let open: Vec<Vec<u8>> = match &disk {
        Some(r) => con
            .prepare("SELECT path FROM nodes WHERE present=1 AND kind='dir' AND lower(CAST(name AS TEXT)) LIKE '%.fcpbundle'")?
            .query_map([], |row| row.get::<_, Vec<u8>>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .filter(|l| moves.iter().any(|m| within(&m.src, l) || within(l, &m.src)) && crate::slim::looks_open(&join(r, l)))
            .collect(),
        None => Vec::new(),
    };
    let mut seen: HashSet<Vec<u8>> = HashSet::new();
    let (mut go, mut skipped) = (Vec::new(), Vec::new());
    for m in moves {
        let key = lower(&m.dst);
        let blocked = above(&key).find(|f| files_there.contains(*f)).map(name);
        let (reason, renamable) = if open.iter().any(|l| within(&m.src, l) || within(l, &m.src)) {
            ("A Final Cut library here looks open. Close it, then move again".to_string(), false)
        } else if let Some(file) = blocked {
            (format!("A file is where a folder has to go: {file}"), false)
        } else if key.starts_with(&below(&lower(&m.src)).0) {
            ("A folder would move into itself".to_string(), false)
        } else if seen.contains(&key) {
            ("Another item is going to that name".to_string(), true)
        } else if taken.contains(&key) {
            ("Something is already at that name".to_string(), true)
        } else if needed.contains(&key) {
            ("Another move needs a folder with that name".to_string(), true)
        } else if disk.as_ref().is_some_and(|r| present(&join(r, &m.dst)) && present(&join(r, &m.src))) {
            ("Something not in the index is already at that name".to_string(), true)
        } else {
            seen.insert(key);
            go.push(m);
            continue;
        };
        // what is thrown out keeps its own path under the deleted folder, so a new name cannot help
        let renamable = renamable && !m.dst.starts_with(&bin) && crate::organize::package_of(&m.dst).is_none_or(|p| p.len() == m.dst.len());
        skipped.push(Skip { item: m, reason, renamable });
    }
    Ok((go, skipped))
}

/// (size, mtime in nanoseconds), as the index stores them.
pub fn stamp(meta: &Metadata) -> (i64, i64) {
    (meta.len() as i64, meta.mtime().saturating_mul(1_000_000_000).saturating_add(meta.mtime_nsec()))
}

/// Is this what was indexed there?
fn same(con: &Connection, path: &[u8], meta: &Metadata) -> Result<bool> {
    let row: Option<(i64, Option<i64>)> = con
        .prepare_cached("SELECT size,mtime_ns FROM nodes WHERE path=?1 AND present=1")?
        .query_row([path], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    Ok(row.is_some_and(|(size, mtime)| {
        let now = stamp(meta);
        !meta.is_file() || (now.0 == size && Some(now.1) == mtime)
    }))
}

fn walk(con: &Connection, root: &Path, device: u64, path: &[u8], out: &mut Vec<String>) -> Result<()> {
    for entry in fs::read_dir(join(root, path))? {
        if out.len() >= MOST_PROBLEMS {
            break;
        }
        let entry = entry?;
        let leaf = entry.file_name();
        let child = [path, b"/", leaf.as_bytes()].concat();
        let meta = fs::symlink_metadata(entry.path())?;
        if meta.is_dir() && leaf.as_bytes().starts_with(b"@") {
            continue;
        }
        if meta.dev() != device {
            out.push(format!("On another volume, so not a plain rename: {}", name(&child)));
        } else if !same(con, &child, &meta)? {
            out.push(format!("New or changed since indexing: {}", name(&child)));
        } else if meta.is_dir() {
            walk(con, root, device, &child, out)?;
        }
    }
    Ok(())
}

fn present(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// Is any folder on the way to `path` a link? It would lead the move somewhere else.
pub fn link_above<'a>(root: &Path, path: &'a [u8]) -> Option<&'a [u8]> {
    above(path).find(|folder| fs::symlink_metadata(join(root, folder)).is_ok_and(|m| m.is_symlink()))
}

/// Compare each move with the disk. Returns problems.
pub fn check(con: &Connection, moves: &[Move]) -> Result<Vec<String>> {
    let root = match root(con) {
        Ok(r) => r,
        Err(e) => return Ok(vec![e.to_string()]),
    };
    let device = fs::metadata(&root)?.dev();
    let mut out = Vec::new();
    for m in moves {
        if out.len() >= MOST_PROBLEMS {
            break;
        }
        if let Some(folder) = link_above(&root, &m.src) {
            out.push(format!("A link is in the way: {}", name(folder)));
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(join(&root, &m.src)) else {
            out.push(format!("Missing or unreadable: {}", name(&m.src)));
            continue;
        };
        // a rename cannot cross volumes, so look at where it would land
        let landing = above(&m.dst).map(|f| join(&root, f)).filter(|f| present(f)).last();
        let there = match fs::metadata(landing.as_deref().unwrap_or(&root)) {
            Ok(x) => x.dev(),
            Err(e) => {
                out.push(format!("Cannot read where {} would go: {e}", name(&m.dst)));
                continue;
            }
        };
        if meta.dev() != device || there != device {
            out.push(format!("On another volume, so not a plain rename: {}", name(&m.src)));
        } else if !same(con, &m.src, &meta)? {
            out.push(format!("Changed since indexing: {}", name(&m.src)));
        } else if m.dir && walk(con, &root, device, &m.src, &mut out).is_err() {
            out.push(format!("Missing or unreadable: {}", name(&m.src)));
            continue;
        }
        if present(&join(&root, &m.dst)) {
            out.push(format!("Already exists: {}", name(&m.dst)));
        }
        if let Some(folder) = link_above(&root, &m.dst) {
            out.push(format!("A link is in the way: {}", name(folder)));
        }
    }
    out.truncate(MOST_PROBLEMS);
    Ok(out)
}

fn shown<'a>(moves: impl Iterator<Item = &'a Move>) -> Vec<Value> {
    moves
        .take(200)
        .map(|m| json!({ "from": name(&m.src), "to": name(&m.dst), "dir": m.dir,
            "trash": m.trash, "recode": m.recode, "files": m.files, "bytes": m.bytes }))
        .collect()
}

/// Files marked for deletion that match another file only by ends and samples, not the whole file.
/// A warning, not a block: such a match by chance is very unlikely.
pub fn unproven(con: &Connection) -> Result<i64> {
    Ok(con.query_row(
        "SELECT COUNT(*) FROM eff e JOIN nodes n ON n.id=e.id
         WHERE e.dele=1 AND n.present=1 AND n.kind='file' AND n.sample_hash IS NOT NULL AND n.full_hash IS NULL
         AND EXISTS (SELECT 1 FROM nodes o WHERE o.sample_hash=n.sample_hash AND o.present=1 AND o.kind='file'
                     AND o.dev||':'||o.inode<>n.dev||':'||n.inode)",
        [],
        |r| r.get(0),
    )?)
}

/// What the Apply screen shows about the plan as a whole.
pub fn summary(model: &Model, moves: &[Move], problems: &[String]) -> Result<Value> {
    let broken = model.broken()?;
    Ok(json!({ "unproven": unproven(model.con)?, "broken": broken.len(), "links": broken.iter().take(100).collect::<Vec<_>>(),
        "moves": moves.iter().filter(|m| !m.trash && !m.recode).count(),
        "recoded": moves.iter().filter(|m| m.recode).count(),
        "binned": moves.iter().filter(|m| m.trash).count(),
        "folders": moves.iter().filter(|m| m.dir).count(),
        "files": moves.iter().map(|m| m.files).sum::<i64>(),
        "size": moves.iter().map(|m| m.bytes).sum::<i64>(),
        "problems": problems, "sample": shown(moves.iter()),
        "scripts": false }))
}

/// The moves to show on screen, filtered and sorted. Adds `matching` and `sample` to `out`.
pub fn listed(out: &mut Value, moves: &[Move], needle: &str, kind: &str, sort: &str) {
    let needle = needle.to_lowercase();
    let mut found: Vec<&Move> = moves
        .iter()
        .filter(|m| match kind {
            "" => true,
            "trash" => m.trash,
            "recode" => m.recode,
            _ => !m.trash && !m.recode,
        })
        .filter(|m| {
            if needle.trim().is_empty() {
                return true;
            }
            let text = format!("{}\n{}", name(&m.src), name(&m.dst)).to_lowercase();
            needle.split_whitespace().all(|w| text.contains(w))
        })
        .collect();
    match sort {
        "size" => found.sort_by_key(|m| -m.bytes),
        "name" => found.sort_by_cached_key(|m| lower(&m.src)),
        _ => {}
    }
    out["matching"] = found.len().into();
    out["sample"] = shown(found.into_iter()).into();
}

fn skip_json(src: &[u8], dst: &[u8], reason: &str, renamable: bool) -> Value {
    json!({ "from": name(src), "to": name(dst), "reason": reason, "renamable": renamable })
}

/// What the Apply screen lists as left out.
pub fn skips_shown(skipped: &[Skip]) -> Value {
    json!({ "count": skipped.len(), "renamable": skipped.iter().filter(|s| s.renamable).count(),
        "items": skipped.iter().take(200).map(|s| skip_json(&s.item.src, &s.item.dst, &s.reason, s.renamable)).collect::<Vec<_>>() })
}

/// Give every skipped item that can take one a new name in the plan, "clip (2).mov", so the next
/// run moves it with the rest. One change, undone in one step.
pub fn rename_skipped(model: &Model) -> Result<Value> {
    let (moves, _, skipped) = planned(model)?;
    let con = model.con;
    let disk = root(con).ok();
    let sorted_into_waiting = below(&db::recode_folder(con)?).0;
    let mut used: HashSet<Vec<u8>> = moves.iter().map(|m| lower(&m.dst)).collect();
    // names already indexed, read only for the folders something is renamed into
    let mut indexed: HashMap<Vec<u8>, HashSet<Vec<u8>>> = HashMap::new();
    let mut beside = con.prepare("SELECT c.name FROM nodes p JOIN nodes c ON c.parent_id=p.id WHERE p.path=?1 AND c.present=1")?;
    let mut node = con.prepare("SELECT id FROM nodes WHERE present=1 AND path=?1")?;
    let mut edits = Vec::new();
    for s in skipped.iter().filter(|s| s.renamable) {
        let m = &s.item;
        let at = m.dst.iter().rposition(|&c| c == b'/').map_or(0, |i| i + 1);
        let (folder, leaf) = m.dst.split_at(at);
        let dot = leaf.iter().rposition(|&c| c == b'.').filter(|&i| i > 0 && !m.dir).unwrap_or(leaf.len());
        let parent = folder.strip_suffix(b"/").unwrap_or(folder);
        if !indexed.contains_key(parent) {
            let names = beside.query_map([parent], |r| r.get::<_, Vec<u8>>(0))?.map(|n| n.map(|n| lower(&n))).collect::<rusqlite::Result<_>>()?;
            indexed.insert(parent.to_vec(), names);
        }
        for n in 2.. {
            let fresh = [folder, &leaf[..dot], format!(" ({n})").as_bytes(), &leaf[dot..]].concat();
            if indexed[parent].contains(&lower(&fresh[folder.len()..])) || used.contains(&lower(&fresh)) || disk.as_ref().is_some_and(|r| present(&join(r, &fresh))) {
                continue;
            }
            used.insert(lower(&fresh));
            let id: i64 = node.query_row([&m.src], |r| r.get(0))?;
            // a file waiting to be re-encoded is planned where it will be sorted
            let planned = fresh.strip_prefix(&sorted_into_waiting[..]).filter(|_| m.recode).unwrap_or(&fresh);
            edits.push(crate::plan::edit(id, "dest", Some(&crate::plan::enc(planned))));
            break;
        }
    }
    let done = model.apply("user", &format!("Rename skipped ({})", edits.len()), &edits)?;
    Ok(json!({ "changes": done.changes, "locked": done.locked, "change_set": done.change_set }))
}
