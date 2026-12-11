//! Whole folders and projects that repeat each other, worked out from the index alone.
//!
//! Four kinds of set: "identical" (same names, layout and content), "same" (same content,
//! arranged differently), "contained" (everything in one folder is also inside another) and
//! "media" (projects with the same originals that differ otherwise). A file with no hash has no
//! copy anywhere, so a missed comparison only ever means fewer sets, never wrong ones.
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::hash::{Hash, Hasher};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

use crate::browse::name;
use crate::plan::{below, edit, Edit, Model};
use crate::projects::{is_package, parent};
use crate::{db, Result};

const UNIQUE: u32 = u32::MAX; // a content no other file has
const NONE: u32 = u32::MAX;
const TRIES: usize = 32; // copies of the rarest file looked at when searching for a holder

/// Folder metadata the Mac and the NAS add; never part of what a folder holds.
fn noise(name: &[u8]) -> bool {
    name == b".DS_Store" || name.starts_with(b"._")
}

fn package(name: &[u8]) -> bool {
    is_package(&String::from_utf8_lossy(name).to_lowercase())
}

/// Is this inside a Final Cut or Logic package (not the package itself)?
pub fn in_package(path: &[u8]) -> bool {
    let above = parent(path);
    !above.is_empty() && above.split(|&c| c == b'/').any(package)
}

/// Is this one of a project's original recordings?
fn original(path: &[u8]) -> bool {
    let parts: Vec<&[u8]> = path.split(|&c| c == b'/').collect();
    let Some(at) = parts.iter().position(|p| package(p)) else { return false };
    let logic = parts[at].to_ascii_lowercase().ends_with(b".logicx");
    let inside = &parts[at + 1..parts.len().saturating_sub(1).max(at + 1)];
    inside.iter().any(|p| if logic { *p == b"Media" || *p == b"Audio Files" } else { *p == b"Original Media" })
}

struct Node {
    id: i64,
    parent: u32,
    name: Vec<u8>,
    kind: u8, // 0 folder, 1 file, 2 link, 3 other
    size: i64,
    key: u32,
    newest: i64,
    // folder totals, filled from the bottom up
    pre: u32,
    end: u32,
    files: u32,
    bytes: i64,
    print: u128,
    complete: bool,
    ignored: bool,
    boxed: bool, // inside a package
    blocked: Option<&'static str>,
}

fn print(parts: impl Hash) -> u128 {
    let mut a = DefaultHasher::new();
    let mut b = DefaultHasher::new();
    1u8.hash(&mut b);
    parts.hash(&mut a);
    parts.hash(&mut b);
    (u128::from(a.finish()) << 64) | u128::from(b.finish())
}

struct Tree {
    nodes: Vec<Node>,
    /// node numbers, folders before their contents, so a subtree is one run
    order: Vec<u32>,
    /// where in `order` each content sits
    places: Vec<Vec<u32>>,
}

impl Tree {
    fn load(con: &Connection, root: &Path) -> Result<Tree> {
        let (_, bin) = db::folders(con)?;
        let recode = db::recode_folder(con)?;
        let regen: HashSet<i64> = con
            .prepare("SELECT node_id FROM regen")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let mut nodes = Vec::new();
        let mut at: HashMap<i64, u32> = HashMap::new();
        let mut folders: HashMap<Vec<u8>, u32> = HashMap::new();
        let mut contents: HashMap<u128, u32> = HashMap::new(); // a digest of the digest: 16 bytes, not 90
        let mut parents = Vec::new();
        let mut q = con.prepare(
            "SELECT id,parent_id,path,name,kind,size,sample_hash,mtime_ns FROM nodes WHERE present=1",
        )?;
        let mut rows = q.query([])?;
        while let Some(r) = rows.next()? {
            let (id, path, leaf): (i64, Vec<u8>, Vec<u8>) = (r.get(0)?, r.get(2)?, r.get(3)?);
            if path == bin || path == recode {
                continue; // thrown out or waiting to be re-encoded: not a copy to rely on
            }
            let kind = match r.get::<_, String>(4)?.as_str() {
                "dir" => 0,
                "file" => 1,
                "link" => 2,
                _ => 3,
            };
            let size: i64 = r.get(5)?;
            let mut content = |text: Vec<u8>| {
                let next = contents.len() as u32 + 1;
                *contents.entry(print(text)).or_insert(next)
            };
            let key = match kind {
                1 if size == 0 => 0,
                1 => r.get::<_, Option<String>>(6)?.map_or(UNIQUE, |h| content(h.into_bytes())),
                2 => fs::read_link(root.join(OsStr::from_bytes(&path)))
                    .map_or(UNIQUE, |t| content([b"link:", t.as_os_str().as_bytes()].concat())),
                _ => UNIQUE,
            };
            let index = nodes.len() as u32;
            at.insert(id, index);
            if kind == 0 {
                folders.insert(path, index);
            }
            parents.push(r.get::<_, Option<i64>>(1)?);
            nodes.push(Node {
                id,
                parent: NONE,
                ignored: noise(&leaf) || regen.contains(&id),
                name: leaf,
                kind,
                size,
                key,
                newest: r.get::<_, Option<i64>>(7)?.unwrap_or(0),
                pre: NONE,
                end: 0,
                files: 0,
                bytes: 0,
                print: 0,
                complete: true,
                boxed: false,
                blocked: None,
            });
        }
        let kinds_of_content = contents.len();
        drop((contents, regen));
        // anything the scan could not see makes a folder unsafe to throw out
        let mut issues = con.prepare(
            "SELECT path,type,detail FROM issues WHERE scan_id=(SELECT MAX(id) FROM scans WHERE finished IS NOT NULL)",
        )?;
        let mut rows = issues.query([])?;
        while let Some(r) = rows.next()? {
            let (path, kind): (Vec<u8>, String) = (r.get(0)?, r.get(1)?);
            let leaf = path.rsplit(|&c| c == b'/').next().unwrap_or(&path);
            if leaf == b"@eaDir" || (kind != "skipped" && kind != "error") {
                continue; // the NAS's own thumbnails
            }
            let why = if kind == "error" { "something in it could not be read" } else { "something in it was skipped" };
            let mut up = &path[..];
            loop {
                if let Some(&i) = folders.get(up) {
                    nodes[i as usize].blocked = Some(why);
                    break;
                }
                if up.is_empty() {
                    break;
                }
                up = parent(up);
            }
        }
        drop(folders);
        let mut top = None;
        let mut from = vec![0u32; nodes.len() + 1]; // where each folder's run starts in `children`
        for (i, up) in parents.into_iter().enumerate() {
            match up.and_then(|id| at.get(&id)) {
                Some(&p) => {
                    nodes[i].parent = p;
                    from[p as usize + 1] += 1;
                }
                None if up.is_none() => top = Some(i as u32),
                None => {} // under the Trash or re-encode folder
            }
        }
        drop(at);
        // one list for every folder's children, not a list each
        for i in 1..from.len() {
            from[i] += from[i - 1];
        }
        let mut next = from.clone();
        let mut children = vec![0u32; from[nodes.len()] as usize];
        for (i, n) in nodes.iter().enumerate() {
            if n.parent != NONE {
                let slot = &mut next[n.parent as usize];
                children[*slot as usize] = i as u32;
                *slot += 1;
            }
        }
        drop(next);
        let run = |i: usize| from[i] as usize..from[i + 1] as usize;
        let mut order = Vec::with_capacity(nodes.len());
        let mut stack: Vec<u32> = top.into_iter().collect();
        while let Some(i) = stack.pop() {
            let up = nodes[i as usize].parent;
            if up != NONE {
                let (ignored, boxed) = {
                    let p = &nodes[up as usize];
                    (p.ignored, p.boxed || package(&p.name))
                };
                nodes[i as usize].ignored |= ignored;
                nodes[i as usize].boxed = boxed;
            }
            nodes[i as usize].pre = order.len() as u32;
            order.push(i);
            let kids = &mut children[run(i as usize)];
            kids.sort_by(|&a, &b| nodes[b as usize].name.cmp(&nodes[a as usize].name));
            stack.extend(kids.iter().copied());
        }
        // totals, bottom up
        for &i in order.iter().rev() {
            let i = i as usize;
            nodes[i].end = nodes[i].end.max(nodes[i].pre + 1);
            let n = &mut nodes[i];
            if n.kind != 0 {
                n.files = u32::from(!n.ignored);
                n.bytes = if n.ignored { 0 } else { n.size };
                n.complete = n.ignored || n.key != UNIQUE;
                n.print = print((n.kind, n.key));
            } else {
                let mut parts: Vec<(&[u8], u8, u128)> = Vec::new();
                let (mut files, mut bytes, mut newest, mut complete, mut blocked) = (0, 0, 0, true, nodes[i].blocked);
                for &c in &children[run(i)] {
                    let c = &nodes[c as usize];
                    if c.ignored {
                        continue;
                    }
                    files += c.files;
                    bytes += c.bytes;
                    newest = newest.max(c.newest);
                    complete &= c.complete;
                    blocked = blocked.or(c.blocked);
                    if c.files > 0 {
                        parts.push((&c.name, c.kind, c.print));
                    }
                }
                parts.sort();
                let found = print(parts);
                let n = &mut nodes[i];
                (n.files, n.bytes, n.newest, n.complete, n.blocked, n.print) = (files, bytes, newest, complete, blocked, found);
            }
            let (end, up) = (nodes[i].end, nodes[i].parent);
            if up != NONE {
                nodes[up as usize].end = nodes[up as usize].end.max(end);
            }
        }
        drop((children, from));
        let mut places = vec![Vec::new(); kinds_of_content + 1];
        for (place, &i) in order.iter().enumerate() {
            let n = &nodes[i as usize];
            if n.kind != 0 && !n.ignored && n.key != UNIQUE && n.key != 0 {
                places[n.key as usize].push(place as u32);
            }
        }
        Ok(Tree { nodes, order, places })
    }

    fn node(&self, i: u32) -> &Node {
        &self.nodes[i as usize]
    }

    /// A folder (or project) worth a card of its own.
    fn unit(&self, i: u32) -> bool {
        let n = self.node(i);
        n.kind == 0 && n.parent != NONE && !n.ignored && !n.boxed && n.bytes > 0 && (n.files > 1 || package(&n.name))
    }

    fn within(&self, folder: u32) -> impl Iterator<Item = &Node> {
        let n = self.node(folder);
        self.order[n.pre as usize..n.end as usize].iter().map(|&i| self.node(i))
    }

    /// The different contents under a folder, rarest first.
    fn keys(&self, folder: u32) -> Vec<u32> {
        let mut keys: Vec<u32> = self
            .within(folder)
            .filter(|n| n.kind != 0 && !n.ignored && n.key != 0 && n.key != UNIQUE)
            .map(|n| n.key)
            .collect();
        keys.sort_unstable_by_key(|&k| (self.places[k as usize].len(), k));
        keys.dedup();
        keys
    }

    fn has(&self, folder: u32, key: u32) -> bool {
        let n = self.node(folder);
        let places = &self.places[key as usize];
        places.get(places.partition_point(|&p| p < n.pre)).is_some_and(|&p| p < n.end)
    }

    /// The smallest folder away from this one that holds everything in it.
    fn holder(&self, folder: u32, keys: &[u32]) -> Option<u32> {
        let d = self.node(folder);
        let outside = self.places[*keys.first()? as usize].iter().filter(|&&p| p < d.pre || p >= d.end).take(TRIES);
        let mut best: Option<u32> = None;
        let mut tried = HashSet::new();
        for &place in outside {
            let mut up = self.node(self.order[place as usize]).parent;
            while up != NONE {
                let a = self.node(up);
                if a.parent == NONE || (a.pre <= d.pre && d.pre < a.end) || !tried.insert(up) {
                    break;
                }
                if !a.boxed && !a.ignored && keys.iter().all(|&k| self.has(up, k)) {
                    if best.is_none_or(|b| a.files < self.node(b).files) {
                        best = Some(up);
                    }
                    break;
                }
                up = a.parent;
            }
        }
        best
    }
}

const MOST_MISSING: i64 = 10; // percent: a part match is at least 90% found elsewhere

/// The folder elsewhere that holds nearly all of this one: (folder, percent, same file names).
fn part(tree: &Tree, folder: u32) -> Option<(u32, i64, bool)> {
    let d = tree.node(folder);
    let allowed = d.bytes / 100 * MOST_MISSING;
    let mut files: Vec<&Node> = tree.within(folder).filter(|f| f.kind != 0 && !f.ignored && f.size > 0).collect();
    let away = |f: &Node| {
        f.key != UNIQUE && f.key != 0 && tree.places[f.key as usize].iter().any(|&p| p < d.pre || p >= d.end)
    };
    let mut missing = 0;
    files.retain(|f| {
        let found = away(f);
        if !found {
            missing += f.size;
        }
        found
    });
    if missing > allowed || files.is_empty() {
        return None;
    }
    files.sort_by_key(|f| std::cmp::Reverse(f.size));
    let mut tried: HashSet<u32> = HashSet::new();
    for f in files.iter().take(8) {
        for &place in tree.places[f.key as usize].iter().filter(|&&p| p < d.pre || p >= d.end).take(4) {
            let mut up = tree.node(tree.order[place as usize]).parent;
            while up != NONE {
                let a = tree.node(up);
                if a.parent == NONE || (a.pre <= d.pre && d.pre < a.end) || !tried.insert(up) {
                    break;
                }
                up = a.parent;
            }
        }
    }
    let mut candidates: Vec<u32> = tried.into_iter().filter(|&c| !tree.node(c).boxed && !tree.node(c).ignored).collect();
    // smallest first, and of equals the one deepest in
    candidates.sort_by_key(|&c| (tree.node(c).files, std::cmp::Reverse(tree.node(c).pre)));
    'next: for other in candidates {
        let mut lost = missing;
        for f in &files {
            if !tree.has(other, f.key) {
                lost += f.size;
                if lost > allowed {
                    continue 'next;
                }
            }
        }
        // are they there under the same names, as a card imported twice would be?
        let a = tree.node(other);
        let (mut named, mut found) = (0, 0);
        for f in files.iter().filter(|f| tree.has(other, f.key)).take(200) {
            found += 1;
            let places = &tree.places[f.key as usize];
            let from = places.partition_point(|&p| p < a.pre);
            named += usize::from(
                places[from..].iter().take_while(|&&p| p < a.end).any(|&p| tree.node(tree.order[p as usize]).name == f.name),
            );
        }
        let share = ((d.bytes - lost) * 100 / d.bytes.max(1)).min(if lost > 0 { 99 } else { 100 });
        return Some((other, share, found > 1 && named * 10 >= found * 9));
    }
    None
}

struct Found {
    kind: &'static str,
    share: i64,
    camera: bool,
    bytes: i64,
    members: Vec<(u32, &'static str)>,
}

fn search(tree: &Tree) -> Vec<Found> {
    let mut found = Vec::new();
    let mut claimed: HashSet<u32> = HashSet::new();
    // identical: only the highest ones
    let mut groups: HashMap<u128, Vec<u32>> = HashMap::new();
    for &i in &tree.order {
        if tree.node(i).complete && tree.unit(i) {
            groups.entry(tree.node(i).print).or_default().push(i);
        }
    }
    let mut groups: Vec<Vec<u32>> = groups.into_values().filter(|g| g.len() > 1).collect();
    // bigger folders first, a folder before the one thing inside it
    groups.sort_by_key(|g| (std::cmp::Reverse(tree.node(g[0]).files), tree.node(g[0]).pre));
    // the second and later copies of a reported set: what is in them is already spoken for
    let mut shadowed: Vec<u32> = Vec::new();
    let mut holds: HashMap<u32, Option<u32>> = HashMap::new();
    for group in groups {
        let mut live = Vec::new();
        'member: for &i in &group {
            let mut up = tree.node(i).parent;
            if shadowed.iter().any(|&s| tree.node(s).pre <= tree.node(i).pre && tree.node(i).pre < tree.node(s).end) {
                continue;
            }
            // a folder above that is wholly somewhere else will be listed instead
            while up != NONE {
                let a = tree.node(up);
                // a folder that only wraps this one says nothing more
                if a.files > tree.node(i).files
                    && !claimed.contains(&up)
                    && a.complete
                    && a.blocked.is_none()
                    && tree.unit(up)
                    && holds.entry(up).or_insert_with(|| tree.holder(up, &tree.keys(up))).is_some()
                {
                    continue 'member;
                }
                up = a.parent;
            }
            live.push(i);
        }
        if live.len() < 2 {
            continue;
        }
        claimed.extend(&live);
        shadowed.extend(&live[1..]);
        let bytes = tree.node(live[0]).bytes * (live.len() as i64 - 1);
        found.push(Found { kind: "identical", share: 100, camera: false, bytes, members: live.into_iter().map(|i| (i, "copy")).collect() });
    }
    // folders that hold nothing but a folder already listed
    let mut wraps: HashSet<u32> = HashSet::new();
    for &i in &claimed {
        let mut up = tree.node(i).parent;
        while up != NONE && tree.node(up).files == tree.node(i).files {
            wraps.insert(up);
            up = tree.node(up).parent;
        }
    }
    // contained: from the top down, so only the highest folder is listed
    let mut place = 0;
    while place < tree.order.len() {
        let i = tree.order[place];
        let n = tree.node(i);
        if claimed.contains(&i) {
            place = n.end as usize;
            continue;
        }
        place += 1;
        if !n.complete || n.blocked.is_some() || wraps.contains(&i) || !tree.unit(i) {
            continue;
        }
        let keys = tree.keys(i);
        let Some(other) = tree.holder(i, &keys) else { continue };
        // if the copy sits in a folder that is wholly inside one around this one, that is the card
        let mut up = other;
        let mut told = false;
        while up != NONE && !told {
            let b = tree.node(up);
            if b.complete && b.blocked.is_none() && tree.unit(up) {
                let held = *holds.entry(up).or_insert_with(|| tree.holder(up, &tree.keys(up)));
                told = held.map(|h| tree.node(h)).is_some_and(|h| h.pre < n.pre && n.pre < h.end);
            }
            up = b.parent;
        }
        if told {
            continue;
        }
        let a = tree.node(other);
        let theirs = tree.keys(other);
        let mine: HashSet<u32> = keys.iter().copied().collect();
        if a.complete && theirs.iter().all(|k| mine.contains(k)) && tree.unit(other) {
            claimed.insert(other);
            found.push(Found { kind: "same", share: 100, camera: false, bytes: n.bytes.min(a.bytes), members: vec![(i, "copy"), (other, "copy")] });
        } else {
            found.push(Found { kind: "contained", share: 100, camera: false, bytes: n.bytes, members: vec![(i, "inside"), (other, "holder")] });
        }
        claimed.insert(i);
        place = n.end as usize;
    }
    // nearly all of a folder somewhere else: shown, never thrown out whole
    let listed: HashSet<u32> = found.iter().flat_map(|f| f.members.iter().filter(|m| m.1 != "holder").map(|m| m.0)).collect();
    let mut near: Vec<(u32, u32)> = Vec::new(); // (folder, where nearly all of it is)
    let around = |outer: u32, inner: u32| {
        let (o, i) = (tree.node(outer), tree.node(inner));
        o.pre <= i.pre && i.pre < o.end
    };
    let mut place = 0;
    while place < tree.order.len() {
        let i = tree.order[place];
        let n = tree.node(i);
        if listed.contains(&i) {
            place = n.end as usize;
            continue;
        }
        place += 1;
        if !tree.unit(i) || n.files < 5 || wraps.contains(&i) {
            continue;
        }
        let Some((other, share, camera)) = part(tree, i) else { continue };
        // the same pair, seen from the other side
        if near.iter().any(|&(a, b)| (around(other, a) || around(a, other)) && (around(i, b) || around(b, i))) {
            continue;
        }
        near.push((i, other));
        let bytes = n.bytes / 100 * share;
        found.push(Found { kind: "partial", share, camera, bytes, members: vec![(i, "inside"), (other, "holder")] });
        place = n.end as usize;
    }
    // projects with the same originals
    let listed: HashSet<u32> = found
        .iter()
        .filter(|f| f.kind != "partial")
        .flat_map(|f| f.members.iter().filter(|m| m.1 != "holder").map(|m| m.0))
        .collect();
    let mut media: HashMap<Vec<u32>, Vec<u32>> = HashMap::new();
    for &i in &tree.order {
        let n = tree.node(i);
        if !tree.unit(i) || !package(&n.name) {
            continue;
        }
        let mut up = i;
        while up != NONE && !listed.contains(&up) {
            up = tree.node(up).parent;
        }
        if up != NONE {
            continue;
        }
        // the path from the package down, enough to tell originals apart
        let mut keys = Vec::new();
        let mut whole = true;
        for file in tree.within(i).filter(|f| f.kind != 0 && !f.ignored) {
            let mut parts = vec![&file.name[..]];
            let mut up = file.parent;
            while up != NONE && up != n.parent {
                parts.push(&tree.node(up).name);
                up = tree.node(up).parent;
            }
            parts.reverse();
            if original(&parts.join(&b'/')) {
                whole &= file.key != UNIQUE;
                keys.push(file.key);
            }
        }
        keys.sort_unstable();
        keys.dedup();
        keys.retain(|&k| k != 0);
        if whole && !keys.is_empty() {
            media.entry(keys).or_default().push(i);
        }
    }
    let mut media: Vec<Vec<u32>> = media.into_values().filter(|g| g.len() > 1).collect();
    media.sort_by_key(|g| tree.node(g[0]).pre);
    for group in media {
        let total: i64 = group.iter().map(|&i| tree.node(i).bytes).sum();
        let largest = group.iter().map(|&i| tree.node(i).bytes).max().unwrap_or(0);
        found.push(Found { kind: "media", share: 100, camera: false, bytes: total - largest, members: group.into_iter().map(|i| (i, "copy")).collect() });
    }
    found
}

/// Rebuild the folder sets from the index. Only links are read from disk.
pub fn find(con: &Connection, root: &Path) -> Result<()> {
    let tree = Tree::load(con, root)?;
    let found = search(&tree);
    // a hard link to the same file frees nothing
    let linked: HashSet<i64> = con
        .prepare(
            "SELECT id FROM nodes WHERE present=1 AND kind='file' AND (dev,inode) IN
             (SELECT dev,inode FROM nodes WHERE present=1 AND kind='file' GROUP BY dev,inode HAVING COUNT(*)>1)",
        )?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let t = con.unchecked_transaction()?;
    t.execute_batch("DELETE FROM folder_sets; DELETE FROM folder_members; DELETE FROM covered;")?;
    {
        let mut cover = t.prepare("INSERT OR IGNORE INTO covered VALUES (?1,?2)")?;
        for n in tree.order.iter().map(|&i| tree.node(i)).filter(|n| n.kind != 0 && n.boxed) {
            cover.execute(params![n.id, 0])?;
        }
        for set in &found {
            let mut bytes = set.bytes;
            if !linked.is_empty() {
                let shared: i64 = tree
                    .within(set.members[0].0)
                    .filter(|n| n.kind == 1 && !n.ignored && linked.contains(&n.id))
                    .map(|n| n.size)
                    .sum();
                bytes = (bytes - shared).max(0);
            }
            t.execute(
                "INSERT INTO folder_sets(kind,bytes,share,camera) VALUES (?1,?2,?3,?4)",
                params![set.kind, bytes, set.share, set.camera],
            )?;
            let id = t.last_insert_rowid();
            for &(member, role) in &set.members {
                let n = tree.node(member);
                t.execute(
                    "INSERT OR IGNORE INTO folder_members VALUES (?1,?2,?3,?4,?5,?6,?7)",
                    params![id, n.id, role, n.files, n.bytes, n.newest as f64 / 1e9, n.blocked],
                )?;
                if set.kind != "media" && set.kind != "partial" {
                    for file in tree.within(member).filter(|f| f.kind != 0 && !f.boxed) {
                        cover.execute(params![file.id, id])?;
                    }
                }
            }
        }
    }
    db::touch(&t)?;
    t.commit()?;
    Ok(())
}

#[derive(Clone)]
struct Member {
    id: i64,
    path: Vec<u8>,
    role: String,
    files: i64,
    size: i64,
    newest: f64,
    blocked: Option<String>,
}

fn inside(path: &[u8], folder: &[u8]) -> bool {
    path == folder || (path.starts_with(folder) && path.get(folder.len()) == Some(&b'/'))
}

/// What marking folder sets would do, built up one folder at a time.
#[derive(Default)]
pub struct Choice {
    pub edits: Vec<Edit>,
    /// folders being thrown out
    pub thrown: Vec<Vec<u8>>,
    /// folders whose copies the thrown ones rely on
    pub kept: Vec<Vec<u8>>,
}

impl Model<'_> {
    fn members(&self, set: i64) -> Result<Vec<Member>> {
        let mut q = self.con.prepare_cached(
            "SELECT n.id,n.path,m.role,m.files,m.size,m.newest,m.blocked FROM folder_members m
             CROSS JOIN nodes n ON n.id=m.node_id AND n.present=1 WHERE m.set_id=?1 ORDER BY m.role DESC, n.path",
        )?;
        let rows = q.query_map([set], |r| {
            Ok(Member { id: r.get(0)?, path: r.get(1)?, role: r.get(2)?, files: r.get(3)?, size: r.get(4)?,
                newest: r.get(5)?, blocked: r.get(6)? })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn going(&self, node: i64) -> Result<bool> {
        Ok(self.con.query_row("SELECT dele FROM eff WHERE id=?1", [node], |r| r.get(0))?)
    }

    /// A file in this folder that a project outside it uses.
    fn used_outside(&self, folder: &[u8]) -> Result<bool> {
        let (low, high) = below(folder);
        Ok(self
            .con
            .prepare_cached(
                "SELECT 1 FROM nodes f CROSS JOIN refs r ON r.node_id=f.id CROSS JOIN nodes p ON p.id=r.project_id
                 WHERE f.path>=?1 AND f.path<?2 AND NOT (p.path>=?1 AND p.path<?2) LIMIT 1",
            )?
            .exists(params![low, high])?)
    }

    pub(crate) fn regen_paths(&self) -> Result<HashSet<Vec<u8>>> {
        Ok(self
            .con
            .prepare("SELECT n.path FROM regen r JOIN nodes n ON n.id=r.node_id")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Why this folder must not be thrown out, or None. Everything in it has to stay somewhere
    /// that is neither being thrown out now nor already marked. `spared` is a folder whose own
    /// delete mark is being lifted. For projects with the same media only originals must stay.
    pub(crate) fn refusal(&self, node: i64, folder: &[u8], thrown: &[Vec<u8>], spared: Option<&[u8]>, media: bool,
        regen: &HashSet<Vec<u8>>) -> Result<Option<String>> {
        let shown = name(folder);
        let blocked: Option<String> = self
            .con
            .query_row("SELECT blocked FROM folder_members WHERE node_id=?1 AND blocked IS NOT NULL LIMIT 1", [node], |r| r.get(0))
            .optional()?;
        if let Some(why) = blocked {
            return Ok(Some(format!("{shown}: {why}")));
        }
        if self.is_protected(node)? {
            return Ok(Some(format!("{shown}: protected folder")));
        }
        let (low, high) = below(folder);
        let line = self.open_line()?;
        let held = self
            .con
            .prepare_cached(
                "SELECT 1 FROM nodes n CROSS JOIN eff e ON e.id=n.id WHERE (n.id=?5 OR (n.path>=?1 AND n.path<?2))
                 AND (e.ver=1 OR e.priv=1 OR EXISTS (SELECT 1 FROM decisions d WHERE d.node_id=n.id
                 AND d.field='delete' AND d.value='0' AND d.author='user' AND d.line IN (?3,?4))) LIMIT 1",
            )?
            .exists(params![low, high, line, self.plan_of(line)?, node])?;
        if held || self.marked_keep(node, "0")? {
            return Ok(Some(format!("{shown}: holds something private, verified or marked Keep")));
        }
        if self.used_outside(folder)? {
            return Ok(Some(format!("{shown}: a project elsewhere uses a file in it")));
        }
        let (_, bin) = db::folders(self.con)?;
        let recode = db::recode_folder(self.con)?; // about to be re-encoded: not a copy to rely on
        let mut files = self.con.prepare_cached(
            "SELECT path,name,sample_hash FROM nodes WHERE path>=?1 AND path<?2 AND present=1 AND kind='file' AND size>0",
        )?;
        let mut copies = self.con.prepare_cached(
            "SELECT o.path,e.dele FROM nodes o JOIN eff e ON e.id=o.id WHERE o.sample_hash=?1 AND o.present=1",
        )?;
        let mut checked: HashSet<String> = HashSet::new();
        let mut rows = files.query(params![low, high])?;
        while let Some(r) = rows.next()? {
            let (path, leaf, digest): (Vec<u8>, Vec<u8>, Option<String>) = (r.get(0)?, r.get(1)?, r.get(2)?);
            let mut up = &path[..];
            let mut again = noise(&leaf) || (media && !original(&path));
            while !again && !up.is_empty() {
                again = regen.contains(up);
                up = parent(up);
            }
            if again {
                continue;
            }
            let lost = Some(format!("{}: no other copy would be left", name(&path)));
            let Some(digest) = digest else { return Ok(lost) };
            if checked.contains(&digest) {
                continue;
            }
            let mut found = copies.query([&digest])?;
            let mut stays = false;
            while let Some(c) = found.next()? {
                let (at, gone): (Vec<u8>, bool) = (c.get(0)?, c.get(1)?);
                let leaving = inside(&at, folder) || inside(&at, &bin) || inside(&at, &recode) || thrown.iter().any(|t| inside(&at, t));
                if !leaving && (!gone || spared.is_some_and(|s| inside(&at, s))) {
                    stays = true;
                    break;
                }
            }
            if !stays {
                return Ok(lost);
            }
            checked.insert(digest);
        }
        Ok(None)
    }

    /// Mark one set: keep `keep` and throw out the rest (for "contained", the inner folder).
    pub fn keep_set(&self, set: i64, keep: i64) -> Result<Vec<Edit>> {
        self.refresh()?;
        let kind: String = self
            .con
            .query_row("SELECT kind FROM folder_sets WHERE id=?1", [set], |r| r.get(0))
            .optional()?
            .ok_or("This list is out of date; reload it")?;
        let members = self.members(set)?;
        let keeper = members.iter().find(|m| m.id == keep).ok_or("Not part of this set")?;
        if kind == "partial" {
            return Err("Some of it is nowhere else, so it is not thrown out whole".into());
        }
        if kind == "contained" && keeper.role != "holder" {
            return Err("Keep the folder that holds everything".into());
        }
        let line = self.open_line()?;
        let own = self.said(line, keep, "delete")?.is_some_and(|s| s.0 == "1");
        if self.going(keep)? && !own {
            return Err("That one is inside a folder marked for Trash".into());
        }
        let mut edits = Vec::new();
        if own {
            edits.push(edit(keep, "delete", None));
        }
        let regen = self.regen_paths()?;
        let mut thrown = Vec::new();
        for m in members.iter().filter(|m| m.id != keep) {
            if inside(&m.path, &keeper.path) || inside(&keeper.path, &m.path) {
                return Err("Those folders are inside each other".into());
            }
            let spared = own.then_some(&keeper.path[..]);
            if let Some(why) = self.refusal(m.id, &m.path, &thrown, spared, kind == "media", &regen)? {
                return Err(why.into());
            }
            thrown.push(m.path.clone());
            edits.push(edit(m.id, "delete", Some("1")));
            edits.push(edit(m.id, "recode", None));
        }
        Ok(edits)
    }

    /// The copy to suggest keeping: one that cannot be thrown out, else one a project uses,
    /// else one already sorted, else the shortest path.
    fn best(&self, members: &[Member], sorted: &[u8]) -> Result<Option<i64>> {
        if let Some(holder) = members.iter().find(|m| m.role == "holder") {
            return Ok(Some(holder.id));
        }
        let mut best = None;
        for m in members {
            let rank = (self.going(m.id)?, !self.is_protected(m.id)?, m.blocked.is_none(), !self.used_outside(&m.path)?, !inside(&m.path, sorted),
                m.path.len(), m.path.clone(), m.id);
            if best.as_ref().is_none_or(|b| rank < *b) {
                best = Some(rank);
            }
        }
        Ok(best.map(|b| b.7))
    }

    /// Every set the index can safely answer, for "Suggestions from the index". Projects that
    /// differ are left to you.
    pub fn folder_choice(&self, marks: &dyn Fn(i64) -> Result<Option<bool>>) -> Result<Choice> {
        let mut out = Choice::default();
        let sorted = db::folders(self.con)?.0;
        let regen = self.regen_paths()?;
        let sets: Vec<i64> = self
            .con
            .prepare("SELECT id FROM folder_sets WHERE kind NOT IN ('media','partial') ORDER BY bytes DESC, id")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for set in sets {
            let members = self.members(set)?;
            let open: Vec<Member> = members
                .into_iter()
                .filter(|m| !out.thrown.iter().any(|t| inside(&m.path, t)))
                .collect();
            if open.len() < 2 {
                continue;
            }
            let Some(keep) = self.best(&open, &sorted)? else { continue };
            let Some(keeper) = open.iter().find(|m| m.id == keep) else { continue };
            if self.going(keep)? {
                continue;
            }
            for m in open.iter().filter(|m| m.id != keep) {
                if marks(m.id)?.is_some() || out.kept.iter().any(|k| inside(k, &m.path) || inside(&m.path, k))
                    || inside(&m.path, &keeper.path) || inside(&keeper.path, &m.path)
                {
                    continue;
                }
                if self.refusal(m.id, &m.path, &out.thrown, None, false, &regen)?.is_some() {
                    continue;
                }
                out.thrown.push(m.path.clone());
                out.kept.push(keeper.path.clone());
                out.edits.push(edit(m.id, "delete", Some("1")));
            }
        }
        Ok(out)
    }

    /// For a part match: the files of the smaller folder that the other one does not hold.
    pub fn only_here(&self, set: i64) -> Result<Value> {
        let members = self.members(set)?;
        let (Some(this), Some(other)) = (members.iter().find(|m| m.role == "inside"), members.iter().find(|m| m.role == "holder"))
        else {
            return Err("This list is out of date; reload it".into());
        };
        let (low, high) = below(&this.path);
        let (a, b) = below(&other.path);
        let mut q = self.con.prepare(
            "SELECT n.path,n.size FROM nodes n WHERE n.path>=?1 AND n.path<?2 AND n.present=1 AND n.kind='file'
             AND n.size>0 AND n.name<>CAST('.DS_Store' AS BLOB) AND substr(n.name,1,2)<>CAST('._' AS BLOB)
             AND NOT EXISTS (SELECT 1 FROM nodes o WHERE o.sample_hash=n.sample_hash AND o.present=1 AND o.path>=?3 AND o.path<?4)
             ORDER BY n.size DESC LIMIT 200",
        )?;
        let rows = q.query_map(params![low, high, a, b], |r| {
            Ok(json!({ "path": name(&r.get::<_, Vec<u8>>(0)?), "size": r.get::<_, i64>(1)? }))
        })?;
        Ok(Value::Array(rows.collect::<rusqlite::Result<_>>()?))
    }

    /// A page of folder sets, biggest saving first within each kind.
    pub fn folder_sets(&self, offset: usize, under: &[u8], todo: bool, min: i64, by_space: bool) -> Result<Value> {
        let (low, high) = if under.is_empty() { (Vec::new(), vec![0xff; 8]) } else { below(under) };
        let mut where_ = String::from(
            "FROM folder_sets s WHERE EXISTS (SELECT 1 FROM folder_members m CROSS JOIN nodes n ON n.id=m.node_id
             AND n.present=1 WHERE m.set_id=s.id AND n.path>=?1 AND n.path<?2)
             AND (SELECT COUNT(*) FROM folder_members m CROSS JOIN nodes n ON n.id=m.node_id AND n.present=1 WHERE m.set_id=s.id)>1",
        );
        if todo {
            // answered "keep them all": every member has your own mark
            let marks = self.mine(&["delete"])?;
            self.con.execute_batch("CREATE TEMP TABLE IF NOT EXISTS answered (id INTEGER PRIMARY KEY); DELETE FROM temp.answered;")?;
            let mut open: std::collections::HashMap<i64, bool> = std::collections::HashMap::new();
            let pairs: Vec<(i64, i64)> = self
                .con
                .prepare("SELECT m.set_id,m.node_id FROM folder_members m JOIN nodes n ON n.id=m.node_id AND n.present=1")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            for (set, node) in pairs {
                let marked = !marks.is_empty() && self.nearest(&marks, node)?.is_some();
                *open.entry(set).or_insert(false) |= !marked;
            }
            for (set, _) in open.iter().filter(|(_, open)| !**open) {
                self.con.execute("INSERT INTO temp.answered VALUES (?1)", [set])?;
            }
            where_ += " AND s.id NOT IN (SELECT id FROM temp.answered)";
            // still to decide: nothing in it has been marked
            where_ += " AND NOT EXISTS (SELECT 1 FROM folder_members m JOIN eff e ON e.id=m.node_id WHERE m.set_id=s.id AND e.dele=1)";
        }
        where_ += &format!(" AND s.bytes>={}", min.max(0));
        let kinds = if by_space { "" } else {
            "CASE s.kind WHEN 'identical' THEN 0 WHEN 'same' THEN 1 WHEN 'contained' THEN 2 WHEN 'partial' THEN 3 ELSE 4 END, "
        };
        let (total, bytes): (i64, i64) = self.con.query_row(
            &format!("SELECT COUNT(*), COALESCE(SUM(CASE WHEN s.kind IN ('partial','media') THEN 0 ELSE s.bytes END),0) {where_}"),
            params![low, high],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let page: Vec<(i64, String, i64, i64, bool)> = self
            .con
            .prepare(&format!(
                "SELECT s.id,s.kind,s.bytes,COALESCE(s.share,100),COALESCE(s.camera,0) {where_} ORDER BY {kinds}s.bytes DESC, s.id LIMIT 20 OFFSET ?3"
            ))?
            .query_map(params![low, high, offset as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let sorted = db::folders(self.con)?.0;
        let line = self.open_line()?;
        let mut sets = Vec::new();
        for (id, kind, saving, share, camera) in page {
            let members = self.members(id)?;
            let best = self.best(&members, &sorted)?;
            let mut verified = kind != "media" && kind != "partial";
            let mut listed = Vec::new();
            for m in members.iter().take(20) {
                if verified {
                    let (low, high) = below(&m.path);
                    let unread = m.role != "holder"
                        && self
                            .con
                            .prepare_cached(
                                "SELECT 1 FROM nodes WHERE path>=?1 AND path<?2 AND present=1 AND size>0
                                 AND +sample_hash IS NOT NULL AND full_hash IS NULL LIMIT 1",
                            )?
                            .exists(params![low, high])?;
                    verified = !unread;
                }
                listed.push(json!({ "id": m.id, "path": name(&m.path), "role": m.role, "files": m.files, "size": m.size,
                    "newest": m.newest, "blocked": m.blocked, "delete": self.going(m.id)?,
                    "kept": self.said(line, m.id, "delete")?.is_some_and(|s| s.0 == "0"),
                    "used": self.used_outside(&m.path)?, "protected": self.is_protected(m.id)?, "best": best == Some(m.id) }));
            }
            sets.push(json!({ "id": id, "kind": kind, "bytes": saving, "share": share, "camera": camera, "verified": verified,
                "more": members.len().saturating_sub(20), "members": listed }));
        }
        Ok(json!({ "total": total, "bytes": bytes, "sets": sets }))
    }
}
