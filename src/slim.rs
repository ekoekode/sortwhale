//! What Final Cut and Logic can make again, found by where it sits in a project. The apps'
//! databases are never opened or changed: only whole folders and files are listed.
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

use rusqlite::{params, Connection};

use crate::executor::join;
use crate::projects::parent;
use crate::rules::Rules;
use crate::{db, Result};

struct Item {
    id: i64,
    path: Vec<u8>,
    kind: String,
}

fn leaf(path: &[u8]) -> &[u8] {
    path.rsplit(|&c| c == b'/').next().unwrap_or(path)
}

/// A name without its extension, lower case: how a proxy is matched to its original.
fn stem(path: &[u8]) -> Vec<u8> {
    let name = leaf(path);
    let end = name.iter().rposition(|&c| c == b'.').filter(|&i| i > 0).unwrap_or(name.len());
    name[..end].to_ascii_lowercase()
}

fn inside(path: &[u8], ext: &[u8]) -> bool {
    path.split(|&c| c == b'/').any(|p| p.len() > ext.len() && p[p.len() - ext.len()..].eq_ignore_ascii_case(ext))
}

/// The Final Cut library a path is, or is inside.
pub fn library_of(path: &[u8]) -> Option<&[u8]> {
    let mut end = 0;
    for part in path.split(|&c| c == b'/') {
        end += part.len();
        if part.len() > 10 && part[part.len() - 10..].eq_ignore_ascii_case(b".fcpbundle") {
            return Some(&path[..end]);
        }
        end += 1;
    }
    None
}

fn under(con: &Connection, folder: &[u8]) -> Result<Vec<Item>> {
    let (low, high) = ([folder, b"/"].concat(), [folder, b"0"].concat()); // '0' follows '/'
    let mut q = con.prepare_cached("SELECT id,path,kind FROM nodes WHERE path>?1 AND path<?2 AND present=1")?;
    let rows = q.query_map([low, high], |r| Ok(Item { id: r.get(0)?, path: r.get(1)?, kind: r.get(2)? }))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// A database with its working file beside it: the app has the library open, or did not close it.
fn busy_file(name: &[u8]) -> bool {
    name.starts_with(b"CurrentVersion.") && (name.ends_with(b"-wal") || name.ends_with(b"-journal"))
}

/// Whether a library on disk looks open: its own database, or one of an event or project in it.
pub fn looks_open(library: &Path) -> bool {
    fn any(folder: &Path, depth: u8) -> bool {
        let Ok(entries) = fs::read_dir(folder) else { return false };
        entries.flatten().any(|e| {
            let name = e.file_name();
            busy_file(name.as_encoded_bytes()) || (depth > 0 && e.file_type().is_ok_and(|t| t.is_dir()) && any(&e.path(), depth - 1))
        })
    }
    any(library, 2)
}

/// Names of the originals an event still has. A link counts only if it leads to a file from
/// here: a link to a drive on someone's Mac proves nothing.
fn originals(con: &Connection, root: &Path, event: &[u8]) -> Result<HashSet<Vec<u8>>> {
    let folder = [event, b"/Original Media"].concat();
    Ok(under(con, &folder)?
        .into_iter()
        .filter(|i| i.kind == "file" || (i.kind == "link" && fs::metadata(join(root, &i.path)).is_ok_and(|m| m.is_file())))
        .map(|i| stem(&i.path))
        .collect())
}

/// Fill `regen` (what to throw out, whole) and list each file of it as a candidate.
pub fn find(con: &Connection, root: &Path) -> Result<()> {
    let rules = Rules::load(con)?;
    let folders: Vec<(i64, Vec<u8>)> = con
        .prepare("SELECT id,path FROM nodes WHERE present=1 AND kind='dir'")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    // events and projects are the folders of a library that hold a database of their own
    let events: HashSet<Vec<u8>> = con
        .prepare("SELECT path FROM nodes WHERE present=1 AND kind='file' AND name=CAST('CurrentVersion.fcpevent' AS BLOB)")?
        .query_map([], |r| r.get::<_, Vec<u8>>(0))?
        .map(|p| p.map(|p| parent(&p).to_vec()))
        .collect::<rusqlite::Result<_>>()?;
    // libraries that look open are left whole
    let open: Vec<Vec<u8>> = con
        .prepare("SELECT path,name FROM nodes WHERE present=1 AND kind='file' AND instr(name,CAST('CurrentVersion.' AS BLOB))=1")?
        .query_map([], |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Vec<u8>>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter(|(_, name)| busy_file(name))
        .filter_map(|(path, _)| library_of(&path).map(<[u8]>::to_vec))
        .collect();
    let mut have: HashMap<Vec<u8>, HashSet<Vec<u8>>> = HashMap::new();
    let mut whole: Vec<(i64, Vec<u8>, &str)> = Vec::new(); // folders
    let mut single: Vec<(i64, &str)> = Vec::new(); // files
    for (id, path) in &folders {
        let name = leaf(path);
        let above = parent(path);
        if library_of(path).is_some_and(|l| open.iter().any(|o| o == l)) {
            continue;
        }
        if rules.on("slim_fcp") && inside(path, b".fcpcache") && !inside(above, b".fcpcache") {
            whole.push((*id, path.clone(), "Final Cut cache"));
            continue;
        }
        if rules.on("slim_fcp") && inside(above, b".fcpbundle") {
            if events.contains(above) && (name == b"Render Files" || name == b"Analysis Files") {
                let why = if name == b"Render Files" { "Final Cut render files" } else { "Final Cut analysis files" };
                whole.push((*id, path.clone(), why));
                continue;
            }
            let event = parent(above);
            if leaf(above) == b"Transcoded Media" && events.contains(event) && (name == b"Proxy Media" || name == b"High Quality Media") {
                if !have.contains_key(event) {
                    have.insert(event.to_vec(), originals(con, root, event)?);
                }
                let known = &have[event];
                let files: Vec<Item> = under(con, path)?.into_iter().filter(|i| i.kind != "dir").collect();
                let safe: Vec<&Item> = files.iter().filter(|f| known.contains(&stem(&f.path))).collect();
                let why = "Final Cut proxy or optimized media, original still there";
                if !files.is_empty() && safe.len() == files.len() {
                    whole.push((*id, path.clone(), why));
                } else {
                    single.extend(safe.into_iter().map(|f| (f.id, why)));
                }
                continue;
            }
        }
        if rules.on("slim_logic_freeze") && (name == b"Freeze Files" || name == b"Freeze Files.nosync") {
            // inside a package, or beside one in a folder-style project
            let beside = || -> Result<bool> {
                Ok(under(con, above)?.iter().any(|i| parent(&i.path) == above && inside(leaf(&i.path), b".logicx")))
            };
            if inside(above, b".logicx") || beside()? {
                whole.push((*id, path.clone(), "Logic freeze files"));
            }
        }
    }
    let t = con.unchecked_transaction()?;
    t.execute("DELETE FROM regen", [])?;
    t.execute("DELETE FROM candidates WHERE category='regen'", [])?;
    {
        let mut mark = t.prepare("INSERT OR IGNORE INTO regen VALUES (?1)")?;
        let mut put = t.prepare("INSERT OR IGNORE INTO candidates VALUES (?1,'regen',?2)")?;
        for (id, path, why) in &whole {
            mark.execute([id])?;
            for file in under(&t, path)?.iter().filter(|i| i.kind != "dir") {
                put.execute(params![file.id, why])?;
            }
        }
        for (id, why) in single {
            mark.execute([id])?;
            put.execute(params![id, why])?;
        }
    }
    db::touch(&t)?;
    t.commit()?;
    Ok(())
}
