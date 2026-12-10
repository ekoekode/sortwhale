//! The Files page of a plan: Source on the left, and on the right Sorted, Deleted or Re-encode.
//!
//! Source is the original tree, holding what has not been sorted or deleted. Sorted shows the
//! planned tree under the sorted folder. A re-encoded file that has been sorted is in Re-encode,
//! with a ghost in Sorted (the new file) and in Deleted (the original).
use std::collections::{BTreeMap, HashMap, HashSet, BTreeSet};

use rusqlite::{params, OptionalExtension, Row};
use serde_json::{json, Value};

use crate::browse::{name, raw};
use crate::plan::{below, check_dest_in, edit, enc, Applied, Edit, Model};
use crate::{db, reencode, Result};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Side {
    Source,
    Sorted,
    Deleted,
    Recode,
    /// Source with what was already sorted or deleted still in it, for showing only
    Original,
}

impl Side {
    fn from(text: &str) -> Result<Side> {
        Ok(match text {
            "source" => Side::Source,
            "sorted" => Side::Sorted,
            "deleted" => Side::Deleted,
            "recode" => Side::Recode,
            _ => return Err("Unknown side".into()),
        })
    }

    /// Sorted and Re-encode are laid out by planned path, the other two by original path.
    fn planned(self) -> bool {
        matches!(self, Side::Sorted | Side::Recode)
    }
}

struct File {
    id: i64,
    path: Vec<u8>,
    vpath: Vec<u8>,
    size: i64,
    dele: bool,
    rec: Option<String>,
    modified: f64,
    created: f64,
}

struct Folders {
    sorted: Vec<u8>,
    bin: Vec<u8>,
    recode: Vec<u8>,
}

fn inside(path: &[u8], folder: &[u8]) -> bool {
    path.starts_with(folder) && path.get(folder.len()) == Some(&b'/')
}

impl Folders {
    fn holds(&self, side: Side, f: &File) -> bool {
        let sorted = inside(&f.vpath, &self.sorted);
        let waiting = f.rec.is_some() && sorted && !f.dele;
        match side {
            Side::Source => !f.dele && !sorted && self.holds(Side::Original, f),
            Side::Original => ![&self.sorted, &self.bin, &self.recode].iter().any(|d| inside(&f.path, d)),
            Side::Sorted => !f.dele && sorted,
            Side::Deleted => (f.dele || waiting) && !inside(&f.path, &self.bin),
            Side::Recode => waiting,
        }
    }
}

const COLUMNS: &str = "n.id,n.path,e.vpath,n.size,e.dele,e.rec,COALESCE(n.mtime_ns/1e9,0),COALESCE(n.born,0)";

fn read(r: &Row) -> rusqlite::Result<File> {
    Ok(File { id: r.get(0)?, path: r.get(1)?, vpath: r.get(2)?, size: r.get(3)?, dele: r.get(4)?, rec: r.get(5)?, modified: r.get(6)?, created: r.get(7)? })
}

fn shown(side: Side, f: &File) -> &[u8] {
    if side.planned() {
        &f.vpath
    } else {
        &f.path
    }
}

fn join(folder: &[u8], leaf: &[u8]) -> Vec<u8> {
    if folder.is_empty() {
        leaf.to_vec()
    } else {
        [folder, b"/", leaf].concat()
    }
}

/// A folder or file as the chart draws it.
#[derive(Default)]
struct Branch {
    size: i64,
    count: i64,
    marked: i64,
    went: i64,
    dir: bool,
    id: i64,
    kids: BTreeMap<Vec<u8>, Branch>,
}

impl Branch {
    fn add(&mut self, size: i64, f: &File) {
        self.size += size;
        self.count += 1;
        self.marked += f.rec.is_some() as i64;
    }

    fn json(&self, path: &[u8], leaf: &[u8]) -> Value {
        let mut kids: Vec<(&Vec<u8>, &Branch)> = self.kids.iter().collect();
        kids.sort_by_key(|(_, b)| -b.size);
        let children: Vec<Value> = kids.into_iter().take(80).map(|(k, b)| b.json(&join(path, k), k)).collect();
        let dir = self.dir || leaf.is_empty();
        json!({ "name": name(leaf), "path": name(path), "kind": if dir { "dir" } else { "file" }, "size": self.size,
            "count": self.count, "marked": self.marked, "went": self.went == self.count && self.count > 0, "ids": if dir { vec![] } else { vec![self.id] }, "children": children })
    }
}

impl Model<'_> {
    fn places(&self) -> Result<Folders> {
        let (sorted, bin) = db::folders(self.con)?;
        Ok(Folders { sorted, bin, recode: db::recode_folder(self.con)? })
    }

    /// Every file a side holds at `at` or under it ("" is everything).
    fn files_of(&self, side: Side, at: &[u8], places: &Folders, f: &mut dyn FnMut(File)) -> Result<()> {
        let column = if side.planned() { "e.vpath" } else { "n.path" };
        // Reading everything goes through the table in its own order (NOT INDEXED). Left to itself
        // SQLite walks the index on file size, which is one disk seek per file: hours on a NAS.
        let from = match (side.planned(), at.is_empty()) {
            (true, _) => "eff e CROSS JOIN nodes n ON n.id=e.id",
            (false, true) => "nodes n NOT INDEXED CROSS JOIN eff e ON e.id=n.id",
            (false, false) => "nodes n CROSS JOIN eff e ON e.id=n.id",
        };
        let base = format!("SELECT {COLUMNS} FROM {from} WHERE n.present=1 AND n.kind='file'");
        let mut take = |q: &mut rusqlite::Statement, args: &[&dyn rusqlite::ToSql]| -> Result<()> {
            let mut rows = q.query(args)?;
            while let Some(r) = rows.next()? {
                let file = read(r)?;
                if places.holds(side, &file) {
                    f(file);
                }
            }
            Ok(())
        };
        if at.is_empty() {
            return take(&mut self.con.prepare(&base)?, &[]);
        }
        let (low, high) = below(at);
        take(&mut self.con.prepare(&format!("{base} AND {column}=?1"))?, &[&at])?;
        take(&mut self.con.prepare(&format!("{base} AND {column}>=?1 AND {column}<?2"))?, &[&low, &high])
    }

    /// Where files and folders of the index are in each window, to highlight them: their path in
    /// Source and Deleted, their planned path in Sorted and To encode. A folder moved whole gives
    /// one path, its new place.
    pub fn lit(&self, paths: &[Vec<u8>]) -> Result<Value> {
        self.refresh()?;
        let places = self.places()?;
        let mut out: [(&str, Side, BTreeSet<Vec<u8>>); 4] = [("source", Side::Original, BTreeSet::new()),
            ("sorted", Side::Sorted, BTreeSet::new()), ("recode", Side::Recode, BTreeSet::new()), ("deleted", Side::Deleted, BTreeSet::new())];
        for at in paths.iter().filter(|p| !p.is_empty()).take(500) {
            self.files_of(Side::Original, at, &places, &mut |f| {
                let rest = &f.path[at.len().min(f.path.len())..];
                for (_, side, found) in out.iter_mut() {
                    if places.holds(*side, &f) {
                        let now = shown(*side, &f);
                        found.insert(now.strip_suffix(rest).unwrap_or(now).to_vec());
                    }
                }
            })?;
        }
        Ok(out.iter().map(|(key, _, found)| (key.to_string(), found.iter().take(2000).map(|p| json!(name(p))).collect())).collect::<serde_json::Map<_, _>>().into())
    }

    /// New size over old for each profile, where it has been measured.
    fn ratios(&self) -> Result<HashMap<String, f64>> {
        let space = reencode::space(self.con)?;
        let mut out = HashMap::new();
        for profile in crate::plan::PROFILES {
            let range = &space["profiles"][profile]["ratio"];
            if let (Some(low), Some(high)) = (range[0].as_f64(), range[1].as_f64()) {
                out.insert(profile.to_string(), (low + high) / 2.0);
            }
        }
        Ok(out)
    }

    /// The open version in numbers: what is kept, thrown out, saved by re-encoding and still unsorted.
    /// Every byte of the original lands in exactly one of `sorted`, `saved`, `deleted` or `unsorted`.
    pub fn stats(&self) -> Result<Value> {
        self.refresh()?;
        let places = self.places()?;
        let ratios = self.ratios()?;
        #[derive(Default, Clone, Copy)]
        struct Sum {
            files: i64,
            size: i64,
        }
        impl Sum {
            fn add(&mut self, size: i64) {
                self.files += 1;
                self.size += size;
            }
            fn json(self) -> Value {
                json!({ "files": self.files, "size": self.size })
            }
        }
        let [mut total, mut sorted, mut saved, mut deleted, mut unsorted, mut marked, mut unmeasured, mut later] = [Sum::default(); 8];
        let mut q = self.con.prepare(&format!(
            "SELECT {COLUMNS} FROM nodes n NOT INDEXED CROSS JOIN eff e ON e.id=n.id WHERE n.present=1 AND n.kind='file'"
        ))?;
        let mut rows = q.query([])?;
        while let Some(r) = rows.next()? {
            let f = read(r)?;
            if inside(&f.path, &places.bin) {
                continue; // thrown out before this version
            }
            total.add(f.size);
            if f.dele {
                deleted.add(f.size);
                continue;
            }
            let there = inside(&f.vpath, &places.sorted);
            let smaller = f.rec.as_ref().and_then(|p| ratios.get(p)).map(|r| f.size - (f.size as f64 * r) as i64).filter(|&s| s > 0);
            let mut after = f.size;
            if there {
                if f.rec.is_some() {
                    marked.add(f.size);
                    match smaller {
                        Some(s) => {
                            saved.add(s);
                            after -= s;
                        }
                        None if !f.rec.as_ref().is_some_and(|p| ratios.contains_key(p)) => unmeasured.add(f.size),
                        None => {}
                    }
                }
                sorted.add(after);
            } else {
                unsorted.add(f.size);
                if f.rec.is_some() {
                    later.add(smaller.unwrap_or(0));
                }
            }
        }
        Ok(json!({ "total": total.json(), "sorted": sorted.json(), "saved": saved.json(), "deleted": deleted.json(),
            "unsorted": unsorted.json(), "marked": marked.json(), "unmeasured": unmeasured.json(), "later": later.json(),
            "after": total.size - deleted.size - saved.size }))
    }

    /// Folders kept in Sorted ready to drop onto, empty or not, as paths inside it.
    pub fn buckets(&self) -> Result<Vec<String>> {
        Ok(match self.meta("buckets")? {
            Some(saved) => saved.lines().map(String::from).collect(),
            None => ["Footage", "Photos", "Library", "Documents", "Backups", "Unsorted"].map(String::from).to_vec(),
        })
    }

    /// Add a folder, or rename one (what is already in it is renamed by the caller).
    pub fn set_bucket(&self, old: &str, new: &str) -> Result<()> {
        let new = new.split('/').map(str::trim).collect::<Vec<_>>().join("/");
        if new.contains('\n') || new.split('/').any(|part| part.is_empty() || part.starts_with('.')) {
            return Err("Use a plain folder name".into());
        }
        let mut all = self.buckets()?;
        if all.iter().any(|b| b.eq_ignore_ascii_case(&new) && !b.eq_ignore_ascii_case(old)) {
            return Err("There is already a folder with that name".into());
        }
        // folders kept inside the renamed one go with it
        let inside = format!("{old}/");
        for b in all.iter_mut() {
            if let Some(rest) = b.strip_prefix(&inside).filter(|_| !old.is_empty()) {
                *b = format!("{new}/{rest}");
            }
        }
        match all.iter().position(|b| b == old) {
            Some(i) => all[i] = new,
            None => all.push(new),
        }
        self.set_meta("buckets", &all.join("\n"))
    }

    /// Forget the kept folders at or inside these planned paths, so they stop being listed.
    fn drop_buckets(&self, sorted: &[u8], gone: &[Vec<u8>]) -> Result<usize> {
        if gone.is_empty() {
            return Ok(0);
        }
        let mut all = self.buckets()?;
        let before = all.len();
        all.retain(|b| {
            let path = join(sorted, &raw(b));
            !gone.iter().any(|g| path == *g || inside(&path, g))
        });
        if all.len() < before {
            self.set_meta("buckets", &all.join("\n"))?;
        }
        Ok(before - all.len())
    }

    /// Undo whatever the version does to these original paths.
    pub fn put_back(&self, paths: &[Vec<u8>]) -> Result<Applied> {
        self.refresh()?;
        let said = self.rows(self.open_line()?)?;
        let has = |id: i64, field: &str| said.contains_key(&(id, field.to_string()));
        let node_at = |path: &[u8]| -> Result<Option<i64>> {
            Ok(self
                .con
                .query_row("SELECT id FROM nodes WHERE present=1 AND kind='dir' AND path=?1", [path], |r| r.get(0))
                .optional()?)
        };
        let (mut files, mut edits) = (Vec::new(), Vec::new());
        for path in paths {
            let (low, high) = below(path);
            let mut q = self.con.prepare(&format!(
                "SELECT {COLUMNS},n.kind='dir' FROM nodes n JOIN eff e ON e.id=n.id
                 WHERE n.present=1 AND (n.path=?1 OR (n.path>=?2 AND n.path<?3))"
            ))?;
            let mut rows = q.query(params![path, low, high])?;
            while let Some(r) = rows.next()? {
                let (f, dir) = (read(r)?, r.get::<_, bool>(8)?);
                if dir {
                    edits.extend(["dest", "delete"].iter().filter(|k| has(f.id, k)).map(|k| edit(f.id, k, None)));
                } else if f.dele || f.vpath != f.path {
                    files.push(f);
                }
            }
        }
        if !files.is_empty() {
            self.send_back(&files, &has, &node_at, &mut edits)?;
        }
        self.apply("user", &format!("Put back ({})", paths.len()), &edits)
    }

    /// Files and folders you chose to leave where they are.
    fn left_here(&self) -> Result<(HashSet<i64>, Vec<Vec<u8>>)> {
        let (mut files, mut dirs) = (HashSet::new(), Vec::new());
        let mut q = self.con.prepare("SELECT path,kind='dir' FROM nodes WHERE id=?1 AND present=1")?;
        for (id, _) in self.mine(&["nomove"])? {
            let found: Option<(Vec<u8>, bool)> = q.query_row([id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
            match found {
                Some((path, true)) => dirs.push(path),
                Some(_) => {
                    files.insert(id);
                }
                None => {}
            }
        }
        Ok((files, dirs))
    }

    /// One window of the Files page: the folders and files directly in `at`.
    pub fn side_list(&self, side: &str, at: &str, depth: usize, hide: bool) -> Result<Value> {
        self.side_list_with(side, at, depth, hide, &Value::Null)
    }

    /// `side_list`, narrowed by `a.filter` and sorted by `a.order`. Folders show if anything
    /// inside matches, and the rows and chart count matches only.
    pub fn side_list_with(&self, side: &str, at: &str, depth: usize, hide: bool, a: &Value) -> Result<Value> {
        self.refresh()?;
        let matched = self.matching(a)?;
        let side = Side::from(side)?;
        let places = self.places()?;
        let ratios = self.ratios()?;
        let mut at = raw(at);
        if side.planned() && at != places.sorted && !inside(&at, &places.sorted) {
            at = places.sorted.clone();
        }
        // size as this side would hold it, and whether that is a guess nobody has measured
        let weigh = |s: Side, f: &File| -> (i64, bool) {
            match (&f.rec, s) {
                (Some(p), Side::Sorted) => ratios.get(p).map_or((f.size, true), |r| ((f.size as f64 * r) as i64, false)),
                _ => (f.size, false),
            }
        };

        #[derive(Default)]
        struct Row_ {
            dir: bool,
            files: i64,
            size: i64,
            unknown: bool,
            ghosts: i64,
            marked: i64,
            stays: i64,
            // already sorted, already deleted
            went: i64,
            binned: i64,
            modified: f64,
            created: f64,
            id: i64,
            profile: Option<String>,
        }
        let mut rows: BTreeMap<Vec<u8>, Row_> = BTreeMap::new();
        let skip = if at.is_empty() { 0 } else { at.len() + 1 };
        let mut tree = Branch::default(); // for the chart, `depth` levels down
        // what you answered "leave here": hidden from Source, or shown as such
        let (stay_files, stay_dirs) = if side == Side::Source { self.left_here()? } else { Default::default() };
        let mut hidden = 0i64;
        // with "Hide decided" off, Source also shows what has been sorted or deleted, greyed
        let source = side == Side::Source;
        let looked = if source { Side::Original } else { side };
        self.files_of(looked, &at, &places, &mut |f| {
            let path = shown(side, &f);
            if path.len() <= skip || matched.as_ref().is_some_and(|m| !m.file(f.id)) {
                return;
            }
            let rest = &path[skip..];
            let stays = stay_files.contains(&f.id) || stay_dirs.iter().any(|d| inside(&f.path, d));
            let went = source && !places.holds(Side::Source, &f);
            if (stays || went) && hide {
                hidden += 1;
                return;
            }
            let weight = weigh(side, &f).0;
            let mut node = &mut tree;
            node.add(weight, &f);
            node.went += went as i64;
            let parts: Vec<&[u8]> = rest.split(|&c| c == b'/').collect();
            for (i, part) in parts.iter().enumerate().take(depth) {
                node = node.kids.entry(part.to_vec()).or_default();
                node.add(weight, &f);
                node.went += went as i64;
                if i + 1 == parts.len() {
                    node.id = f.id;
                } else {
                    node.dir = true;
                }
            }
            let cut = rest.iter().position(|&c| c == b'/');
            let row = rows.entry(rest[..cut.unwrap_or(rest.len())].to_vec()).or_default();
            let (size, unknown) = weigh(side, &f);
            row.dir |= cut.is_some();
            row.stays += stays as i64;
            row.went += went as i64;
            row.binned += (went && f.dele) as i64;
            row.files += 1;
            row.size += size;
            row.modified = row.modified.max(f.modified);
            row.created = row.created.max(f.created);
            row.unknown |= unknown;
            row.ghosts += ((side == Side::Sorted && f.rec.is_some()) || (side == Side::Deleted && !f.dele)) as i64;
            row.marked += f.rec.is_some() as i64;
            if cut.is_none() {
                row.id = f.id;
                row.profile = f.rec.clone();
            }
        })?;
        let mut list: Vec<(Vec<u8>, Row_)> = rows.into_iter().collect();
        let order = crate::order::keys(a);
        if order.is_empty() {
            list.sort_by_key(|(_, r)| -r.size);
        } else {
            let facts = |leaf: &[u8], r: &Row_| crate::order::Facts { name: leaf.to_ascii_lowercase(), path: leaf.to_vec(), size: r.size,
                files: r.files, modified: r.modified, created: r.created, rate: 0 };
            list.sort_by(|x, y| crate::order::compare(&order, &facts(&x.0, &x.1), &facts(&y.0, &y.1)));
        }
        let more = list.len().saturating_sub(1000);
        let list: Vec<Value> = list
            .into_iter()
            .take(1000)
            .map(|(leaf, r)| {
                json!({ "name": name(&leaf), "path": name(&join(&at, &leaf)), "dir": r.dir, "files": r.files, "size": r.size,
                    "unknown": r.unknown, "ghost": r.ghosts == r.files, "stays": r.stays == r.files, "marked": r.marked,
                    "id": (!r.dir).then_some(r.id), "profile": r.profile,
                    "went": (r.went == r.files).then(|| if r.binned == 0 { "sorted" } else if r.binned == r.files { "deleted" } else { "decided" }) })
            })
            .collect();

        let mut totals = serde_json::Map::new();
        for (key, s) in [("sorted", Side::Sorted), ("deleted", Side::Deleted), ("recode", Side::Recode)] {
            let (mut files, mut size) = (0i64, 0i64);
            let mut add = |f: File| {
                files += 1;
                size += weigh(s, &f).0;
            };
            if s == Side::Deleted {
                // marked files, then the originals of sorted re-encodes
                let mut q = self.con.prepare(&format!(
                    "SELECT {COLUMNS} FROM eff e CROSS JOIN nodes n ON n.id=e.id WHERE n.present=1 AND n.kind='file' AND e.dele=1"
                ))?;
                for f in q.query_map([], read)? {
                    let f = f?;
                    if places.holds(s, &f) {
                        add(f);
                    }
                }
                self.files_of(Side::Recode, &places.sorted, &places, &mut add)?;
            } else {
                self.files_of(s, &places.sorted, &places, &mut add)?;
            }
            totals.insert(key.into(), json!({ "files": files, "size": size }));
        }
        Ok(json!({ "at": name(&at), "tree": (depth > 0).then(|| tree.json(&at, b"")), "rows": list, "more": more, "totals": totals, "sorted": name(&places.sorted), "hidden": hidden, "buckets": self.buckets()? }))
    }

    /// Send what was picked in one window to Sorted, to Deleted, or back to Source.
    /// One undo step. `items` are `{from, path}`, the path as that window shows it.
    pub fn arrange(&self, to: &str, into: &str, items: &Value, sure: bool, skip_stays: bool) -> Result<Value> {
        self.refresh()?;
        let (stay_files, stay_dirs) = if skip_stays { self.left_here()? } else { Default::default() };
        let places = self.places()?;
        let said = self.rows(self.open_line()?)?;
        let has = |id: i64, field: &str| said.contains_key(&(id, field.to_string()));
        let into = if into.is_empty() { places.sorted.clone() } else { raw(into) };
        let node_at = |path: &[u8]| -> Result<Option<i64>> {
            Ok(self
                .con
                .query_row("SELECT id FROM nodes WHERE present=1 AND kind='dir' AND path=?1", [path], |r| r.get(0))
                .optional()?)
        };
        let mut edits: Vec<Edit> = Vec::new();
        let mut returning: Vec<File> = Vec::new();
        let mut count = 0;
        let mut dropped: Vec<Vec<u8>> = Vec::new(); // folders in Sorted thrown away
        for item in items.as_array().into_iter().flatten() {
            let from = Side::from(item["from"].as_str().unwrap_or(""))?;
            let path = raw(item["path"].as_str().unwrap_or(""));
            if path.is_empty() {
                return Err("Choose a file or folder".into());
            }
            if to == "deleted" && from == Side::Sorted && !item["filter"].is_object() {
                dropped.push(path.clone());
            }
            let mut files = Vec::new();
            self.files_of(from, &path, &places, &mut |f| files.push(f))?;
            files.retain(|f| !stay_files.contains(&f.id) && !stay_dirs.iter().any(|d| inside(&f.path, d)));
            let matched = self.matching(item)?; // from a filtered window: only what it showed
            if let Some(m) = &matched {
                files.retain(|f| m.file(f.id));
            }
            if files.is_empty() {
                continue;
            }
            count += 1;
            if to == "stay" || to == "open" {
                let (dir, file) = (node_at(&path)?, files.first().map(|f| f.id));
                if to == "stay" {
                    if matched.is_some() {
                        edits.extend(files.iter().map(|f| edit(f.id, "nomove", Some("1"))));
                    } else if let Some(id) = dir.or(file) {
                        edits.push(edit(id, "nomove", Some("1")));
                    }
                } else {
                    // clear it here, on anything inside, and on the folders around it
                    let (low, high) = below(&path);
                    let mut q = self.con.prepare("SELECT id FROM nodes WHERE present=1 AND (path=?1 OR (path>=?2 AND path<?3))")?;
                    let mut all: Vec<i64> = q.query_map(params![path, low, high], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
                    let mut above = &path[..];
                    while let Some(i) = above.iter().rposition(|&c| c == b'/') {
                        above = &above[..i];
                        all.extend(node_at(above)?);
                    }
                    edits.extend(all.into_iter().filter(|&id| has(id, "nomove")).map(|id| edit(id, "nomove", None)));
                }
                continue;
            }
            // sorting or deleting answers it differently
            if to != "source" {
                for id in files.iter().map(|f| f.id).chain(node_at(&path)?) {
                    if has(id, "nomove") {
                        edits.push(edit(id, "nomove", None));
                    }
                }
            }
            match to {
                "deleted" => {
                    for f in files {
                        if !sure && self.is_protected(f.id)? {
                            return Ok(json!({ "protected": true, "changes": 0 }));
                        }
                        edits.push(edit(f.id, "delete", Some("1")));
                        if f.rec.is_some() {
                            edits.push(edit(f.id, "recode", None));
                        }
                    }
                }
                "source" => returning.extend(files),
                "sorted" => {
                    if into != places.sorted && !inside(&into, &places.sorted) {
                        return Err("Drop it in the sorted side".into());
                    }
                    let leaf = path.rsplit(|&c| c == b'/').next().unwrap_or(&path).to_vec();
                    let base = join(&into, &leaf);
                    if from.planned() && inside(&base, &path) {
                        return Err("Cannot move a folder into itself".into());
                    }
                    check_dest_in(&base, &[&places.bin, &places.recode])?;
                    // a whole original folder still in Source moves as one
                    let (low, high) = below(&path);
                    let held: i64 = self.con.query_row(
                        "SELECT COUNT(*) FROM nodes WHERE present=1 AND kind='file' AND path>=?1 AND path<?2",
                        params![low, high],
                        |r| r.get(0),
                    )?;
                    let whole = if from == Side::Source && held == files.len() as i64 { node_at(&path)? } else { None };
                    if let Some(top) = whole {
                        edits.push(edit(top, "dest", Some(&enc(&base))));
                        let mut q = self.con.prepare("SELECT id FROM nodes WHERE present=1 AND path>=?1 AND path<?2")?;
                        for id in q.query_map(params![low, high], |r| r.get::<_, i64>(0))? {
                            let id = id?;
                            if has(id, "dest") {
                                edits.push(edit(id, "dest", None));
                            }
                        }
                        continue;
                    }
                    for f in files {
                        let target = [&base[..], &shown(from, &f)[path.len()..]].concat();
                        check_dest_in(&target, &[&places.bin, &places.recode])?;
                        if f.dele {
                            edits.push(edit(f.id, "delete", (!has(f.id, "delete")).then_some("0")));
                        }
                        if target != f.vpath {
                            edits.push(edit(f.id, "dest", Some(&enc(&target))));
                        }
                    }
                }
                _ => return Err("Unknown side".into()),
            }
        }
        if !returning.is_empty() {
            self.send_back(&returning, &has, &node_at, &mut edits)?;
        }
        let what = match to {
            "stay" => "Leave here",
            "open" => "Decide again",
            "sorted" => "Sort",
            "deleted" => "Delete",
            _ => "Back to Source",
        };
        let done: Applied = self.apply("user", &format!("{what} ({count})"), &edits)?;
        let removed = self.drop_buckets(&places.sorted, &dropped)?;
        Ok(json!({ "changes": done.changes, "locked": done.locked, "change_set": done.change_set, "removed": removed }))
    }

    /// Back to the original path, no longer deleted. A re-encode mark stays.
    fn send_back(
        &self,
        files: &[File],
        has: &dyn Fn(i64, &str) -> bool,
        node_at: &dyn Fn(&[u8]) -> Result<Option<i64>>,
        edits: &mut Vec<Edit>,
    ) -> Result<()> {
        let going: HashSet<i64> = files.iter().map(|f| f.id).collect();
        // folders above these that were moved as a whole
        let mut above: HashMap<Vec<u8>, Option<i64>> = HashMap::new();
        for f in files {
            let mut path = &f.path[..];
            while let Some(i) = path.iter().rposition(|&c| c == b'/') {
                path = &path[..i];
                if !above.contains_key(path) {
                    above.insert(path.to_vec(), node_at(path)?.filter(|&id| has(id, "dest")));
                }
            }
        }
        // one whose files are all coming back is simply no longer moved
        let mut cleared: HashSet<&[u8]> = HashSet::new();
        let mut stays: HashSet<&[u8]> = HashSet::new();
        for (path, id) in &above {
            let Some(id) = *id else { continue };
            let (low, high) = below(path);
            let mut q = self.con.prepare("SELECT id FROM nodes WHERE present=1 AND kind='file' AND path>=?1 AND path<?2")?;
            let mut all = true;
            for other in q.query_map(params![low, high], |r| r.get::<_, i64>(0))? {
                let other = other?;
                all &= going.contains(&other) || has(other, "dest");
            }
            if all {
                edits.push(edit(id, "dest", None));
                cleared.insert(path);
            } else {
                stays.insert(path);
            }
        }
        for f in files {
            if f.dele {
                edits.push(edit(f.id, "delete", (!has(f.id, "delete")).then_some("0")));
            }
            let carried = stays.iter().any(|d| inside(&f.path, d));
            if carried {
                edits.push(edit(f.id, "dest", Some(&enc(&f.path))));
            } else if has(f.id, "dest") {
                edits.push(edit(f.id, "dest", None));
            }
        }
        Ok(())
    }
}
