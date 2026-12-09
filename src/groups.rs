//! Projects as groups of tagged files. Nothing here locks a file: grouping informs
//! suggestions and warnings, and the user decides.
use std::collections::{BTreeMap, HashMap, HashSet};

use rusqlite::{params, Connection};

use crate::projects::{ext, is_footage, parent};
use crate::Result;

#[derive(Default)]
struct Group {
    projects: Vec<(i64, Vec<u8>, String)>, // id, path, status
    refs: HashMap<i64, Vec<u8>>,
}

/// The folder a project belongs to. Premiere auto-saves belong to the folder above.
fn project_folder(path: &[u8]) -> &[u8] {
    let folder = parent(path);
    let name = folder.rsplit(|&c| c == b'/').next().unwrap_or(b"");
    if name.to_ascii_lowercase().windows(9).any(|w| w == b"auto-save") { parent(folder) } else { folder }
}

/// The deepest folder holding all of these folders (empty is the top).
fn common<'a>(paths: impl IntoIterator<Item = &'a [u8]>) -> Vec<u8> {
    let mut shared: Option<Vec<&[u8]>> = None;
    for path in paths {
        let parts: Vec<&[u8]> = if path.is_empty() { Vec::new() } else { path.split(|&c| c == b'/').collect() };
        shared = Some(match shared {
            None => parts,
            Some(have) => have.iter().zip(&parts).take_while(|(a, b)| a == b).map(|(a, _)| *a).collect(),
        });
    }
    shared.unwrap_or_default().join(&b'/')
}

fn found(con: &Connection) -> Result<BTreeMap<Vec<u8>, Group>> {
    let mut out: BTreeMap<Vec<u8>, Group> = BTreeMap::new();
    let mut q = con.prepare(
        "SELECT n.id,n.path,p.status FROM projects p JOIN nodes n ON n.id=p.node_id WHERE n.present=1 ORDER BY n.path",
    )?;
    let mut refs = con.prepare(
        "SELECT n.id,n.path FROM refs r JOIN nodes n ON n.id=r.node_id WHERE r.project_id=?1 AND n.present=1",
    )?;
    let mut rows = q.query([])?;
    while let Some(row) = rows.next()? {
        let (id, path, status): (i64, Vec<u8>, String) = (row.get(0)?, row.get(1)?, row.get(2)?);
        let group = out.entry(project_folder(&path).to_vec()).or_default();
        for r in refs.query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))? {
            let (node, at): (i64, Vec<u8>) = r?;
            group.refs.insert(node, at);
        }
        group.projects.push((id, path, status));
    }
    Ok(out)
}

fn shared_folder(folder: &[u8], group: &Group) -> Vec<u8> {
    common(std::iter::once(folder).chain(group.refs.values().map(|p| parent(p))))
}

/// (folders to move whole, paths to leave alone) so suggestions keep projects together.
pub fn units(con: &Connection) -> Result<(HashSet<Vec<u8>>, HashSet<Vec<u8>>)> {
    let (mut whole, mut pinned) = (HashSet::new(), HashSet::new());
    for (folder, group) in found(con)? {
        let shared = shared_folder(&folder, &group);
        if !shared.is_empty() {
            whole.insert(shared);
        } else if !group.refs.is_empty() {
            // nothing below the top holds it all: suggest no move for any of it
            pinned.extend(group.refs.values().cloned());
            if folder.is_empty() {
                pinned.extend(group.projects.iter().map(|p| p.1.clone()));
            } else {
                pinned.insert(folder);
            }
        }
    }
    Ok((whole, pinned))
}

/// Rebuild the project groups from what the scan and project reading found.
pub fn build(con: &Connection) -> Result<()> {
    let unused: HashSet<i64> = con
        .prepare("SELECT node_id FROM candidates WHERE category='unused'")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    con.execute_batch("DELETE FROM groups; DELETE FROM members;")?;
    for (folder, group) in found(con)? {
        let mut roles: HashMap<i64, &str> = HashMap::new();
        if !folder.is_empty() {
            let (low, high) = ([&folder[..], b"/"].concat(), [&folder[..], b"0"].concat());
            let mut q = con.prepare_cached(
                "SELECT id,path FROM nodes WHERE path>=?1 AND path<?2 AND present=1 AND kind='file'",
            )?;
            let mut rows = q.query(params![low, high])?;
            while let Some(row) = rows.next()? {
                let (id, path): (i64, Vec<u8>) = (row.get(0)?, row.get(1)?);
                let footage = is_footage(&ext(&String::from_utf8_lossy(&path)));
                roles.insert(id, if unused.contains(&id) { "unused" } else if footage { "unknown" } else { "file" });
            }
        }
        let mut outside = false;
        let inside_prefix = [&folder[..], b"/"].concat();
        for (&node, path) in &group.refs {
            let inside = folder.is_empty() || path.starts_with(&inside_prefix);
            roles.insert(node, if inside { "used" } else { "outside" });
            outside |= !inside;
        }
        roles.extend(group.projects.iter().map(|p| (p.0, "project")));
        let scattered = outside && !group.refs.is_empty() && shared_folder(&folder, &group).is_empty();
        let status = if scattered {
            "scattered"
        } else if group.projects.iter().all(|p| p.2 == "read") {
            "read"
        } else {
            "check"
        };
        // One project names the card after itself; several share their folder's name.
        let file = String::from_utf8_lossy(&group.projects[0].1).rsplit('/').next().unwrap_or("").to_string();
        let only = file[..file.len() - ext(&file).len()].to_string();
        let own = String::from_utf8_lossy(&folder).rsplit('/').next().unwrap_or("").to_string();
        let name = if group.projects.len() == 1 || own.is_empty() { only } else { own };
        con.execute("INSERT INTO groups(folder,name,status) VALUES (?1,?2,?3)", params![folder, name, status])?;
        let id = con.last_insert_rowid();
        let mut put = con.prepare_cached("INSERT OR IGNORE INTO members VALUES (?1,?2,?3)")?;
        for (node, role) in roles {
            put.execute(params![id, node, role])?;
        }
    }
    Ok(())
}
