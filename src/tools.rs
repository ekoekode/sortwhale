//! The Tools panel on the Files page: one clean-up job at a time, limited to the folder you picked.

use std::collections::{BTreeSet, HashMap, HashSet};

use serde_json::{json, Value};

use crate::api::{flag, number, text};
use crate::browse::{name, raw};
use crate::organize::package_of;
use crate::plan::{below, edit, Edit, Model};
use crate::Result;

/// Rows on one page. "Keep all" and "Remove all" still cover every page.
const PAGE: usize = 100;

/// A folder with fewer files than this is worth reading on its own. Larger, it is quicker to go
/// through the whole table in order than to jump around it folder by path (hours, on a NAS).
const SMALL: i64 = 50_000;

/// What the page is narrowed to, on top of the folder: the search box (`q`) and whether to
/// bring back what is already decided (`all`).
fn wanted(a: &Value, path: &[u8], decided: bool) -> bool {
    let q = text(a, "q").to_lowercase();
    (flag(&a["all"]) || !decided) && (q.is_empty() || name(path).to_lowercase().contains(&q))
}

fn page(a: &Value, total: usize) -> usize {
    // stay on a page that exists when rows have just been decided away
    (number(&a["offset"]).unwrap_or(0).max(0) as usize).min(total.saturating_sub(1) / PAGE * PAGE)
}

fn file_name(path: &[u8]) -> &[u8] {
    path.rsplit(|&c| c == b'/').next().unwrap_or(path)
}

struct Media {
    id: i64,
    path: Vec<u8>,
    size: i64,
    when: Option<f64>,
    video: bool,
    codec: Option<String>,
    height: Option<i64>,
    rate: Option<i64>,
    profile: Option<String>,
    gone: bool,
}

impl Model<'_> {
    /// Everything this tool finds in `under` ("" is the whole share), as node ids.
    /// `a.kind` narrows Junk files: "" is everything but duplicates (they have their own tool),
    /// "*" adds them, anything else is one type. Media takes its filters from `a` too.
    fn tool_ids(&self, tool: &str, under: &[u8], a: &Value) -> Result<Vec<i64>> {
        let kind = text(a, "kind");
        let (low, high) = if under.is_empty() { (vec![0], vec![0xff]) } else { below(under) };
        let within = |ids: Vec<i64>| -> Result<Vec<i64>> {
            let mut q = self.con.prepare("SELECT 1 FROM nodes WHERE id=?1 AND present=1 AND (path=?2 OR (path>=?3 AND path<?4))")?;
            let mut out = Vec::new();
            for id in ids {
                if q.exists(rusqlite::params![id, under, low, high])? {
                    out.push(id);
                }
            }
            Ok(out)
        };
        match tool {
            // `loose`: only the files no repeated folder already accounts for
            "duplicates" if flag(&a["loose"]) => {
                let folders: Vec<Vec<u8>> = self
                    .con
                    .prepare(
                        "SELECT n.path FROM folder_sets s JOIN folder_members m ON m.set_id=s.id JOIN nodes n ON n.id=m.node_id AND n.present=1
                         WHERE s.kind IN ('identical','same','contained')",
                    )?
                    .query_map([], |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()?;
                let mut path = self.con.prepare("SELECT path FROM nodes WHERE id=?1")?;
                let mut out = Vec::new();
                for id in self.tool_ids("duplicates", under, &json!({}))? {
                    let p: Vec<u8> = path.query_row([id], |r| r.get(0))?;
                    if !folders.iter().any(|f| p.strip_prefix(&f[..]).is_some_and(|rest| rest.first() == Some(&b'/'))) {
                        out.push(id);
                    }
                }
                Ok(out)
            }
            "duplicates" if self.is_small(under)? => {
                let mut q = self.con.prepare(
                    "SELECT n.id FROM nodes n INDEXED BY sqlite_autoindex_nodes_1 WHERE n.path>=?1 AND n.path<?2
                       AND n.present=1 AND n.kind='file' AND n.sample_hash IS NOT NULL
                       AND EXISTS(SELECT 1 FROM nodes o WHERE o.sample_hash=n.sample_hash AND o.id!=n.id AND o.present=1 AND o.kind='file')
                     ORDER BY n.size DESC, n.sample_hash, n.path",
                )?;
                let ids = q.query_map([&low, &high], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
                Ok(ids)
            }
            "duplicates" => {
                let ids = self.ids(
                    "SELECT n.id FROM nodes n NOT INDEXED WHERE n.present=1 AND n.kind='file' AND n.sample_hash IN
                       (SELECT sample_hash FROM nodes NOT INDEXED WHERE present=1 AND kind='file' AND sample_hash IS NOT NULL
                        GROUP BY sample_hash HAVING COUNT(*)>1)
                     ORDER BY n.size DESC, n.sample_hash, n.path",
                )?;
                if under.is_empty() { Ok(ids) } else { within(ids) }
            }
            "junk" => {
                let mut q = self.con.prepare("SELECT id,cats FROM eff WHERE isdir=0 AND (cats!='' OR score IS NOT NULL) ORDER BY size DESC")?;
                let mut rows = q.query([])?;
                let mut found = Vec::new();
                while let Some(r) = rows.next()? {
                    let (id, cats): (i64, String) = (r.get(0)?, r.get(1)?);
                    let take = match kind {
                        "*" => true,
                        "" => !cats.split(',').any(|c| c == "duplicate"),
                        one => cats.split(',').any(|c| c == one),
                    };
                    if take {
                        found.push(id);
                    }
                }
                within(found)
            }
            "regen" => within(self.ids("SELECT r.node_id FROM regen r JOIN eff e ON e.id=r.node_id ORDER BY e.size DESC")?),
            "media" => Ok(self.media_found(under, a)?.into_iter().map(|m| m.id).collect()),
            "leftovers" => {
                let mut all = Vec::new();
                for part in ["folders", "files", "twins"] {
                    let (open, answered) = self.leftover_ids(part)?;
                    let mut answered: Vec<i64> = answered.into_iter().collect();
                    answered.sort_unstable();
                    all.extend(open);
                    all.extend(answered);
                }
                let mut seen = HashSet::new();
                all.retain(|i| seen.insert(*i));
                within(all)
            }
            _ => Err("Unknown tool".into()),
        }
    }

    /// The rows a list tool shows: found, narrowed and sorted, each with its answer so far
    /// ("remove", "keep" or ""). Also how many were left out because they are decided.
    fn tool_rows(&self, under: &[u8], a: &Value) -> Result<(Vec<(i64, Vec<u8>, &'static str)>, usize)> {
        let tool = text(a, "tool");
        let mine = self.mine(&["delete"])?;
        let mut one = self.con.prepare("SELECT n.path,n.sample_hash,e.dele FROM nodes n JOIN eff e ON e.id=n.id WHERE n.id=?1")?;
        // copies with only one left staying, counted once: asking file by file is slow in big sets
        let mut last: HashSet<String> = HashSet::new();
        let near = tool == "duplicates" && self.is_small(under)?; // then ask only about the copies met
        if tool == "duplicates" && !near {
            let mut q = self.con.prepare(
                "SELECT n.sample_hash FROM nodes n NOT INDEXED CROSS JOIN eff e ON e.id=n.id
                 WHERE n.present=1 AND n.sample_hash IS NOT NULL GROUP BY n.sample_hash HAVING COUNT(*)>1 AND SUM(NOT e.dele)=1",
            )?;
            last = q.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        }
        let matched = self.matching(a)?;
        let mut staying = self.con.prepare("SELECT SUM(NOT e.dele)=1 FROM nodes n JOIN eff e ON e.id=n.id WHERE n.sample_hash=?1 AND n.present=1")?;
        let mut asked: HashMap<String, bool> = HashMap::new();
        let (mut rows, mut hidden) = (Vec::new(), 0);
        for id in self.tool_ids(tool, under, a)? {
            let (path, digest, gone): (Vec<u8>, Option<String>, bool) = one.query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            if matched.as_ref().is_some_and(|m| !m.has(id, &path)) {
                continue;
            }
            let mut state = if gone { "remove" } else if self.nearest(&mine, id)?.is_some() { "keep" } else { "" };
            // the one copy left after the others were removed is settled too
            if let (true, Some(d)) = (state.is_empty(), digest) {
                let only = match near {
                    false => last.contains(&d),
                    true => match asked.get(&d) {
                        Some(&known) => known,
                        None => {
                            let found: bool = staying.query_row([&d], |r| r.get(0))?;
                            asked.insert(d, found);
                            found
                        }
                    },
                };
                if only {
                    state = "keep";
                }
            }
            if wanted(a, &path, !state.is_empty()) {
                rows.push((id, path, state));
            } else if wanted(a, &path, false) {
                hidden += 1;
            }
        }
        match text(a, "sort") {
            "name" => rows.sort_by_cached_key(|r| file_name(&r.1).to_ascii_lowercase()),
            "folder" => rows.sort_by(|x, y| x.1.cmp(&y.1)),
            _ => {}
        }
        self.in_order(a, &mut rows, |r| (r.0, r.1.clone()))?;
        Ok((rows, hidden))
    }

    /// For each folder, how many files and bytes in it a tool is about. One pass over the files
    /// in table order; the answer is kept until something changes.
    fn tool_hits(&self, tool: &str, a: &Value) -> Result<HashMap<Vec<u8>, (i64, i64)>> {
        let mut ids: HashSet<i64> = HashSet::new();
        let mut folders: HashSet<Vec<u8>> = HashSet::new(); // everything in these counts
        match tool {
            "duplicates" => ids.extend(self.tool_ids("duplicates", b"", &json!({}))?),
            "clean" => {
                ids.extend(self.tool_ids("junk", b"", &json!({}))?);
                for part in ["folders", "files", "twins"] {
                    let (open, answered) = self.leftover_ids(part)?;
                    ids.extend(open);
                    ids.extend(answered);
                }
            }
            "organize" => {
                let mut q = self.con.prepare("SELECT n.id,n.path,n.kind='dir' FROM proposals p JOIN nodes n ON n.id=p.node_id AND n.present=1")?;
                let mut rows = q.query([])?;
                while let Some(r) = rows.next()? {
                    if r.get(2)? {
                        folders.insert(r.get(1)?);
                    } else {
                        ids.insert(r.get(0)?);
                    }
                }
            }
            "projects" => {
                // those still waiting to be filed
                let found = self.tool_projects(&json!({}))?;
                for row in found["rows"].as_array().into_iter().flatten() {
                    if !flag(&row["sorted"]) && !flag(&row["skipped"]) {
                        folders.insert(raw(row["was"].as_str().unwrap_or("")));
                    }
                }
            }
            "media" => ids.extend(self.media_found(b"", &json!({}))?.into_iter().filter(|m| !crate::reencode::is_raw(&m.path)).map(|m| m.id)),
            _ => return Err("Unknown tool".into()),
        }
        let matched = self.matching(a)?;
        let mut out: HashMap<Vec<u8>, (i64, i64)> = HashMap::new();
        if ids.is_empty() && folders.is_empty() {
            return Ok(out);
        }
        let above = |path: &[u8]| path.iter().enumerate().filter(|(_, &c)| c == b'/').map(|(i, _)| i).collect::<Vec<_>>();
        let mut q = self.con.prepare("SELECT id,path,COALESCE(size,0) FROM nodes NOT INDEXED WHERE present=1 AND kind='file'")?;
        let mut rows = q.query([])?;
        while let Some(r) = rows.next()? {
            let (id, path, size): (i64, Vec<u8>, i64) = (r.get(0)?, r.get(1)?, r.get(2)?);
            let cuts = above(&path);
            let hit = ids.contains(&id)
                || (!folders.is_empty() && (folders.contains(&path) || cuts.iter().any(|&i| folders.contains(&path[..i]))));
            if !hit || matched.as_ref().is_some_and(|m| !m.file(id)) {
                continue;
            }
            for end in std::iter::once(0).chain(cuts) {
                match out.get_mut(&path[..end]) {
                    Some(total) => *total = (total.0 + 1, total.1 + size),
                    None => {
                        out.insert(path[..end].to_vec(), (1, size));
                    }
                }
            }
        }
        Ok(out)
    }

    /// The left side of the Tools page: folders under `at`, `depth` levels down, each with how
    /// much of it the tool is about. Duplicates are read from the saved folder totals.
    pub fn tool_tree(&self, a: &Value) -> Result<Value> {
        self.refresh()?;
        let hits = match text(a, "tool") {
            "duplicates" if !a["filter"].is_object() => None, // from the saved totals
            tool => Some(self.tool_hits(tool, a)?),
        };
        let at = raw(text(a, "at"));
        let depth = number(&a["depth"]).unwrap_or(2).clamp(1, 6) as usize;
        const COLUMNS: &str = "id,path,name,n,size,duplicate,dupsize";
        type Row = (i64, Vec<u8>, Vec<u8>, i64, i64, i64, i64);
        let read = |r: &rusqlite::Row| -> rusqlite::Result<Row> {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?))
        };
        let top = self
            .con
            .query_row(&format!("SELECT {COLUMNS} FROM vd WHERE side=0 AND path=?1"), [&at], read)
            .map_err(|_| "No such folder")?;
        let mut kids = self
            .con
            .prepare(&format!("SELECT {COLUMNS} FROM vd WHERE parent=?1 AND n>0 ORDER BY size DESC LIMIT ?2"))?;
        // every folder directly here is listed; deeper, only what is big enough to be seen
        type Hits = Option<HashMap<Vec<u8>, (i64, i64)>>;
        fn node(kids: &mut rusqlite::Statement, read: &dyn Fn(&rusqlite::Row) -> rusqlite::Result<Row>, hits: &Hits, r: &Row, level: usize, depth: usize, seen: i64) -> Result<Value> {
            let (id, path, leaf, n, size, saved, savedsize) = r;
            let (hit, hitsize) = match hits {
                Some(found) => found.get(path).copied().unwrap_or_default(),
                None => (*saved, *savedsize),
            };
            let mut children = Vec::new();
            if level < depth && (level == 0 || *size >= seen) {
                let found: Vec<Row> = kids.query_map(rusqlite::params![id, if level == 0 { 1000 } else { 60 }], read)?.collect::<rusqlite::Result<_>>()?;
                for child in &found {
                    children.push(node(kids, read, hits, child, level + 1, depth, seen)?);
                }
            }
            Ok(json!({ "name": name(leaf), "path": name(path), "kind": "dir", "count": n, "size": size, "hit": hit,
                "hitsize": hitsize, "ids": [], "children": children }))
        }
        node(&mut kids, &read, &hits, &top, 0, depth, top.4 / 300)
    }

    /// Does `under` name a folder small enough to read on its own? ("" never is.)
    fn is_small(&self, under: &[u8]) -> Result<bool> {
        let files: Option<i64> = self.con.query_row("SELECT n FROM vd WHERE side=0 AND path=?1", [under], |r| r.get(0)).ok();
        Ok(!under.is_empty() && files.is_some_and(|n| n < SMALL))
    }

    pub fn tool_list(&self, a: &Value) -> Result<Value> {
        self.refresh()?;
        let under = raw(text(a, "under"));
        let (found, hidden) = self.tool_rows(&under, a)?;
        // the types there are to choose from in this folder
        let mut types = BTreeSet::new();
        if text(a, "tool") == "junk" {
            let ids = json!(self.tool_ids("junk", &under, &json!({ "kind": "*" }))?).to_string();
            let mut cats = self.con.prepare("SELECT DISTINCT cats FROM eff WHERE id IN (SELECT value FROM json_each(?1))")?;
            for all in cats.query_map([ids], |r| r.get::<_, String>(0))? {
                let all = all?;
                types.extend(all.split(',').filter(|c| !c.is_empty()).map(String::from));
            }
        }
        let mut one = self.con.prepare(
            "SELECT n.kind='dir',COALESCE(e.size,0),n.sample_hash,e.cats FROM nodes n JOIN eff e ON e.id=n.id WHERE n.id=?1",
        )?;
        let mut copies = self.con.prepare("SELECT path FROM nodes WHERE sample_hash=?1 AND present=1 AND id!=?2 ORDER BY path")?;
        let mut held = self.con.prepare("SELECT COALESCE(SUM(size),0) FROM nodes WHERE present=1 AND kind='file' AND path>=?1 AND path<?2")?;
        let offset = page(a, found.len());
        let (mut rows, mut bytes) = (Vec::new(), 0i64);
        for (at, (id, path, state)) in found.iter().enumerate() {
            let (dir, size, digest, cats): (bool, i64, Option<String>, String) = one.query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
            // a folder is as big as the files in it
            let size = if dir {
                let (low, high) = below(path);
                held.query_row([low, high], |r| r.get(0))?
            } else {
                size
            };
            bytes += size;
            if at < offset || rows.len() >= PAGE {
                continue;
            }
            let note = match (text(a, "tool"), digest) {
                ("duplicates", Some(digest)) => {
                    let others: Vec<Vec<u8>> = copies.query_map(rusqlite::params![digest, id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
                    let more = if others.len() > 1 { format!(" and {} more", others.len() - 1) } else { String::new() };
                    format!("also at {}{more}", others.first().map(|p| name(p)).unwrap_or_default())
                }
                ("junk", _) => cats,
                ("regen", _) => "the editing app can make this again".to_string(),
                ("leftovers", _) => if dir { "empty folder" } else if size == 0 { "empty file" } else { "a “copy” beside the original" }.to_string(),
                _ => String::new(),
            };
            rows.push(json!({ "id": id, "path": name(path), "dir": dir, "size": size, "note": note, "state": state }));
        }
        Ok(json!({ "total": found.len(), "bytes": bytes, "rows": rows, "types": types, "offset": offset, "page": PAGE, "hidden": hidden }))
    }

    /// Keep or remove: the one row picked (`id`), or everything the tool finds in the folder.
    /// Removing never takes the last copy, footage a project uses, or anything protected; the
    /// bulk button also leaves alone what you already chose to keep.
    pub fn tool_apply(&self, a: &Value) -> Result<Value> {
        self.refresh()?;
        let keep = flag(&a["keep"]);
        // repeated folders first, so the files left over are judged by what they leave behind
        let (mut sets_done, mut sets_left, mut changes) = (Vec::new(), 0, 0);
        // keeping goes with the files in one change, so a collision is asked about once
        let mut kept: Vec<Edit> = Vec::new();
        for pair in a["sets"].as_array().into_iter().flatten() {
            let set = number(&pair[0]).ok_or("Unknown id")?;
            if keep {
                let ids = self.ids_of("SELECT m.node_id FROM folder_members m JOIN nodes n ON n.id=m.node_id AND n.present=1 WHERE m.set_id=?1", set)?;
                kept.extend(ids.iter().map(|&i| edit(i, "delete", Some("0"))));
                continue;
            }
            let edits = self.keep_set(set, number(&pair[1]).ok_or("Unknown id")?);
            match edits.and_then(|e| self.apply("user", "Tools: folders", &e)) {
                Ok(done) => {
                    changes += done.changes;
                    sets_done.extend(done.change_set);
                }
                Err(_) => sets_left += 1,
            }
        }
        let picked = number(&a["id"]);
        let ids = match picked {
            Some(id) => vec![id],
            None => self.tool_rows(&raw(text(a, "under")), a)?.0.into_iter().map(|r| r.0).collect(),
        };
        let (edits, left): (Vec<Edit>, usize) = if keep {
            kept.extend(ids.iter().map(|&i| edit(i, "delete", Some("0"))));
            (kept, 0)
        } else {
            let guard = self.guard()?;
            let used: HashSet<i64> = self.ids("SELECT node_id FROM refs")?.into_iter().collect();
            // the copy the app would throw away goes first, so the better one is what stays
            let suggested: HashSet<i64> = self.suggestions()?.0.into_iter().filter(|e| e.field == "delete").map(|e| e.node).collect();
            let mut order = ids.clone();
            order.sort_by_key(|i| !suggested.contains(i));
            let mut node = self.con.prepare("SELECT n.path,n.sample_hash,e.dele FROM nodes n JOIN eff e ON e.id=n.id WHERE n.id=?1")?;
            let mut copies = self.con.prepare("SELECT n.id,e.dele FROM nodes n JOIN eff e ON e.id=n.id WHERE n.sample_hash=?1 AND n.present=1 AND n.id!=?2")?;
            let (mut taking, mut left) = (HashSet::new(), 0);
            let mut edits = Vec::new();
            for id in order {
                let (path, digest, gone): (Vec<u8>, Option<String>, bool) = node.query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
                if gone {
                    continue;
                }
                let held = match picked {
                    Some(_) => guard.protected.iter().any(|p| path.strip_prefix(&p[..]).is_some_and(|r| r.is_empty() || r[0] == b'/')),
                    None => guard.why(&path).is_some(),
                };
                let mut ok = !held && !used.contains(&id);
                if let (true, Some(digest)) = (ok, digest) {
                    let others: Vec<(i64, bool)> = copies.query_map(rusqlite::params![digest, id], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
                    ok = others.is_empty() || others.iter().any(|(other, gone)| !gone && !taking.contains(other));
                }
                if ok {
                    taking.insert(id);
                    edits.push(edit(id, "delete", Some("1")));
                } else {
                    left += 1;
                }
            }
            (edits, left)
        };
        let label = if keep { "Tools: keep" } else { "Tools: remove" };
        let done = self.apply("user", label, &edits)?;
        // the whole click is one undo step
        sets_done.extend(done.change_set);
        let change_set = self.merge_sets(&sets_done, label)?;
        Ok(json!({ "items": edits.len(), "left": left, "sets_left": sets_left, "changes": changes + done.changes, "change_set": change_set }))
    }

    /// Every folder planned under the sorted folder, at any depth, as paths relative to it.
    /// Projects and what is inside them are not places to file other projects.
    fn sorted_folders(&self, sorted: &[u8], projects: &[Vec<u8>]) -> Result<BTreeSet<Vec<u8>>> {
        let (low, high) = below(sorted);
        let mut q = self.con.prepare("SELECT vpath,isdir FROM eff WHERE dele=0 AND vpath>=?1 AND vpath<?2")?;
        let mut rows = q.query([&low, &high])?;
        let mut out = BTreeSet::new();
        while let Some(r) = rows.next()? {
            let (path, dir): (Vec<u8>, bool) = (r.get(0)?, r.get(1)?);
            let mut end = if dir { path.len() } else { path.iter().rposition(|&c| c == b'/').unwrap_or(0) };
            while end > sorted.len() {
                let folder = &path[..end];
                let taken = package_of(folder).is_some()
                    || projects.iter().any(|p| folder.strip_prefix(&p[..]).is_some_and(|rest| rest.is_empty() || rest[0] == b'/'));
                if !taken {
                    out.insert(folder[low.len()..].to_vec());
                }
                end = folder.iter().rposition(|&c| c == b'/').unwrap_or(0);
            }
        }
        Ok(out)
    }

    /// Audio and video in `under` that passes the filters: `show` (video, audio), `min_size` in bytes,
    /// `min_rate` in bits a second, `older` in years, `codec`; biggest first unless `sort` says otherwise.
    fn media_found(&self, under: &[u8], a: &Value) -> Result<Vec<Media>> {
        let (low, high) = if under.is_empty() { (vec![0], vec![0xff]) } else { below(under) };
        let bin = below(&crate::db::folders(self.con)?.1).0;
        let (show, codec, sort) = (text(a, "show"), text(a, "codec"), text(a, "sort"));
        let (min_size, min_rate) = (number(&a["min_size"]).unwrap_or(0), number(&a["min_rate"]).unwrap_or(0));
        let older = number(&a["older"]).unwrap_or(0);
        let before = crate::db::now() - older as f64 * 365.25 * 86400.0;
        crate::probe::prepare(self.con)?; // an index that never read media details has no table yet
        // Files picked by hand are looked up one by one. Everything is read in the table's own order:
        // left to itself SQLite walks the path index, one disk seek per file.
        let picked: Vec<i64> = a["ids"].as_array().into_iter().flatten().filter_map(number).collect();
        let (from, which) = if !picked.is_empty() {
            ("nodes n", "n.id IN (SELECT value FROM json_each(?1))")
        } else if under.is_empty() {
            ("nodes n NOT INDEXED", "1")
        } else {
            ("nodes n", "(n.path=?1 OR (n.path>=?2 AND n.path<?3))")
        };
        let mut q = self.con.prepare(&format!(
            "SELECT n.id,n.path,COALESCE(n.size,0),COALESCE(n.born,n.mtime_ns/1e9),m.v_codec,m.a_codec,m.width,m.height,m.bit_rate,e.rec,e.dele
             FROM {from} CROSS JOIN eff e ON e.id=n.id LEFT JOIN media m ON m.node_id=n.id AND m.error IS NULL
             WHERE n.present=1 AND n.kind='file' AND {which}",
        ))?;
        let list = json!(picked).to_string();
        let mut rows = if !picked.is_empty() {
            q.query([&list])?
        } else if under.is_empty() {
            q.query([])?
        } else {
            q.query(rusqlite::params![under, low, high])?
        };
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            let path: Vec<u8> = r.get(1)?;
            let elsewhere = !picked.is_empty() && !under.is_empty() && path != under && !path.starts_with(&low);
            if !crate::probe::is_media(&path) || path.starts_with(&bin) || elsewhere {
                continue;
            }
            let video: Option<String> = r.get(4)?;
            let audio: Option<String> = r.get(5)?;
            let m = Media {
                id: r.get(0)?,
                size: r.get(2)?,
                when: r.get::<_, Option<f64>>(3)?,
                height: r.get(7)?,
                rate: r.get(8)?,
                profile: r.get(9)?,
                gone: r.get(10)?,
                video: video.is_some(),
                codec: video.or(audio),
                path,
            };
            let kind_ok = match show {
                "video" => m.video,
                "audio" => !m.video && m.codec.is_some(),
                _ => true,
            };
            if !kind_ok
                || m.size < min_size
                || (min_rate > 0 && m.rate.unwrap_or(0) < min_rate)
                || (older > 0 && m.when.is_none_or(|t| t > before))
                || (!codec.is_empty() && m.codec.as_deref() != Some(codec))
            {
                continue;
            }
            out.push(m);
        }
        match sort {
            "rate" => out.sort_by_key(|m| -m.rate.unwrap_or(0)),
            "name" => out.sort_by_cached_key(|m| file_name(&m.path).to_ascii_lowercase()),
            "folder" => out.sort_by(|a, b| a.path.cmp(&b.path)),
            "oldest" => out.sort_by(|a, b| a.when.unwrap_or(f64::MAX).total_cmp(&b.when.unwrap_or(f64::MAX))),
            _ => out.sort_by_key(|m| -m.size),
        }
        Ok(out)
    }

    /// The media a page of the Media tool is about, and how many decided ones were left out.
    fn media_rows(&self, under: &[u8], a: &Value) -> Result<(Vec<(Media, bool)>, usize)> {
        let mine = self.mine(&["delete"])?;
        let (mut out, mut hidden) = (Vec::new(), 0);
        let matched = self.matching(a)?;
        for m in self.media_found(under, a)? {
            if matched.as_ref().is_some_and(|x| !x.file(m.id)) {
                continue;
            }
            let decided = m.gone || m.profile.is_some() || self.nearest(&mine, m.id)?.is_some();
            if wanted(a, &m.path, decided) {
                out.push((m, decided));
            } else if wanted(a, &m.path, false) {
                hidden += 1;
            }
        }
        self.in_order(a, &mut out, |r| (r.0.id, r.0.path.clone()))?;
        Ok((out, hidden))
    }

    /// The codecs there are under a folder, from the media details alone.
    fn codecs_in(&self, under: &[u8]) -> Result<BTreeSet<String>> {
        let (low, high) = if under.is_empty() { (vec![0], vec![0xff]) } else { below(under) };
        let mut q = self.con.prepare(
            "SELECT DISTINCT COALESCE(m.v_codec,m.a_codec) FROM media m CROSS JOIN nodes n ON n.id=m.node_id
             WHERE m.error IS NULL AND n.present=1 AND (n.path=?1 OR (n.path>=?2 AND n.path<?3))",
        )?;
        let found = q.query_map(rusqlite::params![under, low, high], |r| r.get::<_, Option<String>>(0))?;
        Ok(found.collect::<rusqlite::Result<Vec<_>>>()?.into_iter().flatten().collect())
    }

    pub fn tool_media(&self, a: &Value) -> Result<Value> {
        self.refresh()?;
        let under = raw(text(a, "under"));
        let (found, hidden) = self.media_rows(&under, a)?;
        let codecs = self.codecs_in(&under)?;
        let offset = page(a, found.len());
        let rows: Vec<Value> = found
            .iter()
            .skip(offset)
            .take(PAGE)
            .map(|(m, decided)| json!({ "id": m.id, "path": name(&m.path), "size": m.size, "when": m.when, "codec": m.codec, "height": m.height,
                             "rate": m.rate, "profile": m.profile, "remove": m.gone, "decided": decided, "raw": crate::reencode::is_raw(&m.path) }))
            .collect();
        Ok(json!({ "total": found.len(), "bytes": found.iter().map(|m| m.0.size).sum::<i64>(), "rows": rows, "codecs": codecs,
                   "offset": offset, "page": PAGE, "hidden": hidden }))
    }

    /// Mark for re-encoding at `profile` ("" takes the mark off): the ids picked, or everything the
    /// filters find. Camera raw and files you marked Keep or Delete are left alone.
    pub fn tool_recode(&self, a: &Value) -> Result<Value> {
        self.refresh()?;
        let profile = text(a, "profile");
        if !profile.is_empty() && !crate::plan::PROFILES.contains(&profile) {
            return Err("Re-encode as high, medium or low".into());
        }
        let picked: HashSet<i64> = a["ids"].as_array().into_iter().flatten().filter_map(number).collect();
        let (mut edits, mut left) = (Vec::new(), 0);
        let under = raw(text(a, "under"));
        let found: Vec<Media> = if picked.is_empty() {
            self.media_rows(&under, a)?.0.into_iter().map(|m| m.0).collect()
        } else {
            self.media_found(&under, a)? // picked by hand counts, decided or not
        };
        for m in found {
            if !picked.is_empty() && !picked.contains(&m.id) {
                continue;
            }
            if profile.is_empty() {
                if m.profile.is_some() {
                    edits.push(edit(m.id, "recode", None));
                }
            } else if m.gone || crate::reencode::is_raw(&m.path) || self.marked_keep(m.id, "0")? {
                left += 1;
            } else {
                edits.push(edit(m.id, "recode", Some(profile)));
            }
        }
        let done = self.apply("user", "Tools: re-encode", &edits)?;
        Ok(json!({ "items": edits.len(), "left": left, "changes": done.changes, "change_set": done.change_set }))
    }

    /// Where the index suggests things in `under` could go.
    pub fn tool_moves(&self, a: &Value) -> Result<Value> {
        self.refresh()?;
        let under = raw(text(a, "under"));
        let (low, high) = if under.is_empty() { (vec![0], vec![0xff]) } else { below(&under) };
        let mine = self.mine(&["dest", "nomove", "delete"])?;
        let matched = self.matching(a)?;
        let mut q = self.con.prepare(
            "SELECT n.id,n.path,p.dest,p.reason,e.vpath,COALESCE(e.size,0),n.kind='dir' FROM proposals p
             JOIN nodes n ON n.id=p.node_id AND n.present=1 JOIN eff e ON e.id=n.id
             WHERE n.path=?1 OR (n.path>=?2 AND n.path<?3) ORDER BY n.path",
        )?;
        let mut rows = q.query(rusqlite::params![under, low, high])?;
        let (mut found, mut ids, mut hidden) = (Vec::new(), Vec::new(), 0);
        while let Some(r) = rows.next()? {
            let (id, path, dest, reason, now): (i64, Vec<u8>, Vec<u8>, Option<String>, Vec<u8>) = (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?);
            if matched.as_ref().is_some_and(|m| !m.has(id, &path)) {
                continue;
            }
            let state = if now == dest { "keep" } else if self.nearest(&mine, id)?.is_some() { "remove" } else { "" };
            if !wanted(a, &path, !state.is_empty()) {
                hidden += usize::from(wanted(a, &path, false));
                continue;
            }
            if state.is_empty() {
                ids.push(id);
            }
            found.push(json!({ "id": id, "path": name(&path), "to": name(&dest), "note": reason, "size": r.get::<_, i64>(5)?, "dir": r.get::<_, bool>(6)?, "state": state }));
        }
        self.in_order(a, &mut found, |r| (r["id"].as_i64().unwrap_or(0), raw(r["path"].as_str().unwrap_or(""))))?;
        let (total, offset) = (found.len(), page(a, found.len()));
        let rows: Vec<Value> = found.into_iter().skip(offset).take(PAGE).collect();
        Ok(json!({ "rows": rows, "open": ids, "total": total, "offset": offset, "page": PAGE, "hidden": hidden }))
    }

    /// The projects inside `under`, with the date each would be filed by.
    pub fn tool_projects(&self, a: &Value) -> Result<Value> {
        let under = raw(text(a, "under"));
        let all = self.project_dates()?;
        let projects: Vec<Vec<u8>> = all.as_array().into_iter().flatten().map(|r| raw(r["path"].as_str().unwrap_or(""))).collect();
        let mut real = self.con.prepare("SELECT path FROM nodes WHERE id=?1")?;
        let sorted = crate::db::folders(self.con)?.0;
        let (mut rows, base) = (Vec::new(), if under.is_empty() { Vec::new() } else { below(&under).0 });
        let matched = self.matching(a)?;
        for mut row in all.as_array().cloned().unwrap_or_default() {
            let path: Vec<u8> = real.query_row([row["id"].as_i64()], |r| r.get(0))?;
            if (!under.is_empty() && path != under && !path.starts_with(&base))
                || matched.as_ref().is_some_and(|m| !m.has(row["id"].as_i64().unwrap_or(0), &path))
            {
                continue;
            }
            let now = raw(row["path"].as_str().unwrap_or(""));
            row["sorted"] = json!(now.starts_with(&below(&sorted).0));
            row["was"] = json!(name(&path));
            rows.push(row);
        }
        self.in_order(a, &mut rows, |r| (r["id"].as_i64().unwrap_or(0), raw(r["was"].as_str().unwrap_or(""))))?;
        let folders: Vec<String> = self.sorted_folders(&sorted, &projects)?.iter().map(|f| name(f)).collect();
        Ok(json!({ "rows": rows, "sorted": name(&sorted), "folders": folders }))
    }
}
