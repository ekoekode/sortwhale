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

#[derive(Clone)]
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

/// One line of a window's list.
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

/// What `plain` needs: which side's totals, what to leave out of them and how deep to go.
struct Plain<'a> {
    side: i64,
    /// files and bytes under each folder that are counted one by one instead
    special: &'a HashMap<Vec<u8>, (i64, i64)>,
    seen: &'a HashSet<i64>,
    skipped: &'a [&'a [u8]],
    depth: usize,
    /// folders smaller than this are slivers on the chart: their insides are not read
    least: i64,
}

/// Count a file against every folder above it, down from the one shown.
fn spread(into: &mut HashMap<Vec<u8>, (i64, i64)>, path: &[u8], skip: usize, size: i64) {
    let mut up = path;
    while let Some(i) = up.iter().rposition(|&c| c == b'/') {
        up = &up[..i];
        let have = into.entry(up.to_vec()).or_default();
        *have = (have.0 + 1, have.1 + size);
        if up.len() < skip {
            break;
        }
    }
    if skip == 0 {
        let have = into.entry(Vec::new()).or_default();
        *have = (have.0 + 1, have.1 + size);
    }
}

/// Past this many sorted or marked files, reading them one by one costs more than reading all.
const MANY_DECIDED: i64 = 200_000;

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

    /// Where the copies of a folder's duplicated files are, outside that folder: their places in
    /// each window, and the folders holding the most of them. `elsewhere` is how many of the
    /// folder's duplicated files have a copy outside it; none means it only repeats itself.
    pub fn copies(&self, under: &[u8]) -> Result<Value> {
        const MOST: usize = 20_000;
        self.refresh()?;
        if under.is_empty() {
            return Ok(json!({}));
        }
        let places = self.places()?;
        let (low, high) = below(under);
        let mine: Vec<(i64, String)> = self
            .con
            .prepare(&format!(
                "SELECT id,sample_hash FROM nodes WHERE ((path>?1 AND path<?2) OR path=?3) AND present=1 AND kind='file' AND size>0 AND sample_hash IS NOT NULL LIMIT {MOST}"
            ))?
            .query_map(params![low, high, under], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut q = self.con.prepare(&format!(
            "SELECT {COLUMNS} FROM nodes n JOIN eff e ON e.id=n.id WHERE n.sample_hash=?1 AND n.present=1 AND n.kind='file'"
        ))?;
        let mut asked: HashMap<&str, bool> = HashMap::new(); // by content: is there a copy outside?
        let (mut files, mut elsewhere) = (0, 0);
        let mut at: [(&str, Side, BTreeSet<Vec<u8>>); 5] = [("original", Side::Original, BTreeSet::new()), ("source", Side::Source, BTreeSet::new()),
            ("sorted", Side::Sorted, BTreeSet::new()), ("recode", Side::Recode, BTreeSet::new()), ("deleted", Side::Deleted, BTreeSet::new())];
        let mut folders: HashMap<Vec<u8>, (i64, i64)> = HashMap::new(); // original folder: copies, bytes
        let mut copied: HashSet<&str> = HashSet::new();
        for (_, digest) in &mine {
            if let Some(outside) = asked.get(digest.as_str()) {
                if copied.contains(digest.as_str()) {
                    files += 1;
                    elsewhere += i64::from(*outside);
                }
                continue;
            }
            let all: Vec<File> = q.query_map([digest], read)?.collect::<rusqlite::Result<_>>()?;
            let outside: Vec<&File> = all.iter().filter(|f| !inside(&f.path, under)).collect();
            asked.insert(digest, !outside.is_empty());
            if all.len() < 2 {
                continue;
            }
            copied.insert(digest);
            files += 1;
            elsewhere += i64::from(!outside.is_empty());
            for f in outside {
                let folder = f.path.iter().rposition(|&c| c == b'/').map_or(&b""[..], |i| &f.path[..i]);
                let total = folders.entry(folder.to_vec()).or_default();
                total.0 += 1;
                total.1 += f.size;
                for (_, side, found) in at.iter_mut() {
                    if places.holds(*side, f) && found.len() < 5000 {
                        found.insert(shown(*side, f).to_vec());
                    }
                }
            }
        }
        let mut top: Vec<(Vec<u8>, (i64, i64))> = folders.into_iter().collect();
        top.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let more = top.len().saturating_sub(5);
        let top: Vec<Value> = top.iter().take(5).map(|(p, (n, bytes))| json!({ "path": name(p), "files": n, "bytes": bytes })).collect();
        let at: serde_json::Map<_, _> = at.iter().map(|(key, _, found)| (key.to_string(), found.iter().map(|p| json!(name(p))).collect())).collect();
        Ok(json!({ "under": name(under), "files": files, "elsewhere": elsewhere, "top": top, "more": more, "at": at, "partial": mine.len() == MOST }))
    }

    /// The files one of the two small indexes holds.
    fn listed(&self, index: &str, test: &str) -> Result<Vec<File>> {
        let mut q = self.con.prepare(&format!(
            "SELECT {COLUMNS} FROM eff e INDEXED BY {index} CROSS JOIN nodes n ON n.id=e.id WHERE {test} AND n.present=1 AND n.kind='file'"
        ))?;
        let found = q.query_map([], read)?.collect::<rusqlite::Result<_>>()?;
        Ok(found)
    }

    /// Files and bytes marked for deletion under a folder, as saved.
    fn deleted_in(&self, side: i64, path: &[u8]) -> Result<(i64, i64)> {
        Ok(self
            .con
            .prepare_cached("SELECT deleted,dsize FROM vd WHERE side=?1 AND path=?2")?
            .query_row(params![side, path], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?
            .unwrap_or_default())
    }

    /// A folder's saved row: id, files and bytes. Zeros when there is none.
    fn folder_total(&self, side: i64, path: &[u8]) -> Result<(i64, i64, i64)> {
        Ok(self
            .con
            .prepare_cached("SELECT id,n,size FROM vd WHERE side=?1 AND path=?2")?
            .query_row(params![side, path], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?
            .unwrap_or((-1, 0, 0)))
    }

    /// Add the plain files of a folder: the ones directly in it, and each folder inside as one
    /// total. Goes `depth` levels down for the chart; `rows` is filled for the top level.
    fn plain(&self, p: &Plain, folder: i64, path: &[u8], level: usize, node: &mut Branch, mut rows: Option<&mut BTreeMap<Vec<u8>, Row_>>) -> Result<()> {
        let less = p.special.get(path).copied().unwrap_or_default();
        let total: (i64, i64) = self
            .con
            .prepare_cached("SELECT n,size FROM vd WHERE id=?1")?
            .query_row([folder], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?
            .unwrap_or_default();
        // this folder's own totals were already added by its parent, except at the top
        if level == 0 {
            node.count += total.0 - less.0;
            node.size += total.1 - less.1;
        }
        if level >= p.depth && rows.is_none() {
            return Ok(());
        }
        // all folders for the list; the chart draws only the biggest
        let most = if rows.is_some() { -1 } else { 80 };
        let inside_: Vec<(i64, Vec<u8>, i64, i64)> = self
            .con
            .prepare_cached("SELECT id,path,n,size FROM vd WHERE parent=?1 AND n>0 ORDER BY size DESC LIMIT ?2")?
            .query_map(params![folder, most], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (i, (id, child, n, size)) in inside_.into_iter().enumerate() {
            let less = p.special.get(&child).copied().unwrap_or_default();
            if p.skipped.contains(&&child[..]) || n <= less.0 {
                // nothing plain here, but what is special inside still has plain neighbours
                continue;
            }
            let leaf = child.rsplit(|&c| c == b'/').next().unwrap_or(&child).to_vec();
            if let Some(rows) = rows.as_deref_mut() {
                let row = rows.entry(leaf.clone()).or_default();
                row.dir = true;
                row.files += n - less.0;
                row.size += size - less.1;
            }
            if level < p.depth && i < 80 {
                let kid = node.kids.entry(leaf).or_default();
                kid.dir = true;
                kid.count += n - less.0;
                kid.size += size - less.1;
                if level + 1 < p.depth && size >= p.least {
                    self.plain(p, id, &child, level + 1, kid, None)?;
                }
            }
        }
        let column = if p.side == 0 { ("eff_c", "e.cdir") } else { ("eff_p", "e.pdir") };
        let mut q = self.con.prepare_cached(&format!(
            "SELECT {COLUMNS} FROM eff e INDEXED BY {} CROSS JOIN nodes n ON n.id=e.id
             WHERE {}=?1 AND e.isdir=0 AND n.present=1 AND n.kind='file' ORDER BY e.size DESC LIMIT ?2", column.0, column.1
        ))?;
        for f in q.query_map(params![folder, most], read)? {
            let f = f?;
            if p.seen.contains(&f.id) {
                continue;
            }
            let at = if p.side == 0 { &f.path } else { &f.vpath };
            let leaf = at.rsplit(|&c| c == b'/').next().unwrap_or(at).to_vec();
            if let Some(rows) = rows.as_deref_mut() {
                let row = rows.entry(leaf.clone()).or_default();
                row.files += 1;
                row.size += f.size;
                row.id = f.id;
            }
            if level < p.depth {
                let kid = node.kids.entry(leaf).or_default();
                kid.add(f.size, &f);
                kid.id = f.id;
            }
        }
        Ok(())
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
        let [mut saved, mut marked, mut unmeasured, mut later] = [Sum::default(); 4];
        // from the saved totals; only the files marked for re-encoding are looked at one by one
        let all = self.folder_total(0, b"")?;
        let binned = self.folder_total(0, &places.bin)?; // thrown out before this version
        let there = self.folder_total(1, &places.sorted)?;
        let (gone, gone_binned, gone_sorted) = (self.deleted_in(0, b"")?, self.deleted_in(0, &places.bin)?, self.deleted_in(1, &places.sorted)?);
        let total = Sum { files: all.1 - binned.1, size: all.2 - binned.2 };
        let deleted = Sum { files: gone.0 - gone_binned.0, size: gone.1 - gone_binned.1 };
        let mut sorted = Sum { files: there.1 - gone_sorted.0, size: there.2 - gone_sorted.1 };
        let unsorted = Sum { files: total.files - deleted.files - sorted.files, size: total.size - deleted.size - sorted.size };
        for f in self.listed("eff_rec", "e.rec IS NOT NULL")? {
            if f.dele || inside(&f.path, &places.bin) {
                continue;
            }
            let smaller = f.rec.as_ref().and_then(|p| ratios.get(p)).map(|r| f.size - (f.size as f64 * r) as i64).filter(|&s| s > 0);
            if inside(&f.vpath, &places.sorted) {
                marked.add(f.size);
                match smaller {
                    Some(s) => {
                        saved.add(s);
                        sorted.size -= s;
                    }
                    None if !f.rec.as_ref().is_some_and(|p| ratios.contains_key(p)) => unmeasured.add(f.size),
                    None => {}
                }
            } else {
                later.add(smaller.unwrap_or(0));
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

        let mut rows: BTreeMap<Vec<u8>, Row_> = BTreeMap::new();
        let skip = if at.is_empty() { 0 } else { at.len() + 1 };
        let mut tree = Branch::default(); // for the chart, `depth` levels down
        // what you answered "leave here": hidden from Source, or shown as such
        let (stay_files, stay_dirs) = if side == Side::Source { self.left_here()? } else { Default::default() };
        let mut hidden = 0i64;
        // with "Hide decided" off, Source also shows what has been sorted or deleted, greyed
        let source = side == Side::Source;
        let looked = if source { Side::Original } else { side };
        // The saved folder totals answer without reading the whole index, unless a filter or a
        // date order needs every file, or so much is decided that it would not be quicker.
        let order = crate::order::keys(a);
        let sorted_total = self.folder_total(1, &places.sorted)?;
        let (gone, gone_sorted) = (self.deleted_in(0, b"")?, self.deleted_in(1, &places.sorted)?);
        let waiting = self.listed("eff_rec", "e.rec IS NOT NULL")?;
        let mut left = stay_files.len() as i64;
        for dir in &stay_dirs {
            left += self.folder_total(0, dir)?.1;
        }
        let quick = matched.is_none() && order.iter().all(|k| matches!(k.0.as_str(), "name" | "size" | "files"))
            && gone.0 + sorted_total.1 + waiting.len() as i64 + left <= MANY_DECIDED;
        // marked files one by one, only where this window needs them
        let mut marked = waiting.clone();
        if quick && (source || side == Side::Deleted || (side == Side::Sorted && gone_sorted.0 > 0)) {
            marked.extend(self.listed("eff_dele", "e.dele=1")?);
        }
        let mut add = |f: File| {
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
        };
        // what the saved totals hold that is not a plain file of this window
        let mut special: HashMap<Vec<u8>, (i64, i64)> = HashMap::new();
        let mut seen: HashSet<i64> = HashSet::new();
        if !quick {
            self.files_of(looked, &at, &places, &mut add)?;
        } else if side == Side::Deleted || side == Side::Recode {
            // these hold marked files only
            for f in &marked {
                if places.holds(side, f) && (at.is_empty() || shown(side, f) == &at[..] || inside(shown(side, f), &at)) {
                    add(f.clone());
                }
            }
        } else {
            let mut odd: Vec<File> = marked.clone();
            if source {
                self.files_of(Side::Sorted, &places.sorted, &places, &mut |f| odd.push(f))?;
                for &id in &stay_files {
                    odd.extend(self.con.query_row(&format!("SELECT {COLUMNS} FROM nodes n JOIN eff e ON e.id=n.id WHERE n.id=?1 AND n.present=1 AND n.kind='file'"), [id], read).optional()?);
                }
                for dir in &stay_dirs {
                    self.files_of(Side::Original, dir, &places, &mut |f| odd.push(f))?;
                }
            }
            for f in odd {
                let path = shown(side, &f);
                if !seen.insert(f.id) || !(at.is_empty() || inside(path, &at)) || (source && !places.holds(Side::Original, &f)) {
                    continue;
                }
                spread(&mut special, path, skip, f.size);
                if places.holds(looked, &f) {
                    add(f);
                }
            }
        }
        drop(add);
        if quick && (side == Side::Sorted || source) {
            let column = if source { 0 } else { 1 };
            // Source leaves out the sorted, trash and re-encode folders themselves
            let mut skipped: Vec<&[u8]> = Vec::new();
            if source {
                for place in [&places.sorted, &places.bin, &places.recode] {
                    if at.is_empty() || inside(place, &at) {
                        let (_, n, size) = self.folder_total(0, place)?;
                        // take it out of itself and of every folder above, up to the one shown
                        let mut up = &place[..];
                        loop {
                            let have = special.entry(up.to_vec()).or_default();
                            *have = (have.0 + n, have.1 + size);
                            if up.len() <= at.len() {
                                break;
                            }
                            up = &up[..up.iter().rposition(|&c| c == b'/').unwrap_or(0)];
                        }
                        skipped.push(place);
                    }
                }
            }
            let here = self.folder_total(column, &at)?.0;
            let least = self.folder_total(column, &at)?.2 / 400;
            let plain = Plain { side: column, special: &special, seen: &seen, skipped: &skipped, depth, least };
            self.plain(&plain, here, &at, 0, &mut tree, Some(&mut rows))?;
        }
        let mut list: Vec<(Vec<u8>, Row_)> = rows.into_iter().collect();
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

        // from the saved totals; only the re-encodes are looked at one by one
        let binned = self.deleted_in(0, &places.bin)?;
        let mut sorted = (sorted_total.1 - gone_sorted.0, sorted_total.2 - gone_sorted.1);
        let mut deleted = (gone.0 - binned.0, gone.1 - binned.1);
        let mut recode = (0i64, 0i64);
        for f in &waiting {
            if places.holds(Side::Sorted, f) {
                sorted.1 += weigh(Side::Sorted, f).0 - f.size;
            }
            if !f.dele && places.holds(Side::Deleted, f) {
                deleted = (deleted.0 + 1, deleted.1 + f.size);
            }
            if places.holds(Side::Recode, f) {
                recode = (recode.0 + 1, recode.1 + f.size);
            }
        }
        let mut totals = serde_json::Map::new();
        for (key, (files, size)) in [("sorted", sorted), ("deleted", deleted), ("recode", recode)] {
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
                    let (whole, low, high) = match from {
                        Side::Source if held == files.len() as i64 => (node_at(&path)?, low, high),
                        // or one that sits in Sorted just as it was, nothing added or taken out
                        Side::Sorted => match self.intact(&path, &files)? {
                            Some((top, original)) => {
                                let (low, high) = below(&original);
                                (Some(top), low, high)
                            }
                            None => (None, low, high),
                        },
                        _ => (None, low, high),
                    };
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

    /// The one original folder planned at `at` whose files are exactly these, laid out as they
    /// were: its id and original path.
    fn intact(&self, at: &[u8], files: &[File]) -> Result<Option<(i64, Vec<u8>)>> {
        let mut q = self.con.prepare("SELECT n.id,n.path FROM eff e JOIN nodes n ON n.id=e.id WHERE e.vpath=?1 AND e.isdir=1 AND n.present=1 LIMIT 2")?;
        let found: Vec<(i64, Vec<u8>)> = q.query_map([at], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        let [(id, original)] = &found[..] else { return Ok(None) };
        let (low, high) = below(original);
        let held: i64 = self.con.query_row(
            "SELECT COUNT(*) FROM nodes WHERE present=1 AND kind='file' AND path>=?1 AND path<?2",
            params![low, high],
            |r| r.get(0),
        )?;
        let same = held == files.len() as i64
            && files.iter().all(|f| !f.dele && inside(&f.path, original) && inside(&f.vpath, at) && f.vpath[at.len()..] == f.path[original.len()..]);
        Ok(same.then(|| (*id, original.clone())))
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    /// The saved totals must give what reading every file gives.
    #[test]
    fn saved_totals_match_reading_every_file() {
        let base = std::env::temp_dir().join(format!("sortwhale-quick-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("share");
        for (rel, text) in [("a/one.mov", "1111111111"), ("a/deep/two.mov", "22222"), ("a/deep/three.txt", "333"), ("a/deep/er/four.mov", "4444444"),
            ("b/five.wav", "55"), ("b/six.mov", "666666666666"), ("b/keep/seven.txt", "7"), ("c/empty.txt", ""), ("c/eight.mov", "88888888"), ("top.txt", "top")] {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let (con, root) = crate::scan::open(&root, &base.join("c.db")).unwrap();
        crate::scan::scan(&con, &root, &HashSet::new(), &mut |_| Ok(())).unwrap();
        let m = Model::new(&con).unwrap();
        // asking for a date order forces the full read; without it the saved totals answer
        let check = |step: &str| {
            for side in ["source", "sorted", "deleted", "recode"] {
                for at in ["", "a", "a/deep", "b", "sorted", "sorted/F", "sorted/F/deep"] {
                    for hide in [true, false] {
                        for depth in [0, 3] {
                            let quick = m.side_list_with(side, at, depth, hide, &Value::Null).unwrap();
                            let full = m.side_list_with(side, at, depth, hide, &json!({ "order": [["created", 1]] })).unwrap();
                            let rows = |v: &Value| {
                                let mut r: Vec<String> = v["rows"].as_array().unwrap().iter().map(Value::to_string).collect();
                                r.sort();
                                r
                            };
                            let what = format!("{step}: {side} {at:?} hide={hide} depth={depth}");
                            assert_eq!(rows(&quick), rows(&full), "{what}");
                            assert_eq!((&quick["totals"], &quick["hidden"], &quick["tree"]), (&full["totals"], &full["hidden"], &full["tree"]), "{what}");
                        }
                    }
                }
            }
        };
        let send = |to: &str, into: &str, from: &str, path: &str| {
            m.arrange(to, into, &json!([{ "from": from, "path": path }]), true, false).unwrap();
        };
        check("untouched");
        send("sorted", "sorted/F", "source", "a/deep");
        send("deleted", "", "source", "b/five.wav");
        send("stay", "", "source", "b/keep");
        send("stay", "", "source", "c/eight.mov");
        check("after moves");
        send("deleted", "", "sorted", "sorted/F/deep/three.txt");
        let ids: Vec<i64> = con.prepare("SELECT id FROM nodes WHERE kind='file' AND path IN (CAST('b/six.mov' AS BLOB),CAST('a/deep/two.mov' AS BLOB))").unwrap()
            .query_map([], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
        let edits: Vec<Edit> = ids.into_iter().map(|id| edit(id, "recode", Some("medium"))).collect();
        m.apply("user", "mark", &edits).unwrap();
        check("after deletes and re-encodes");
        let _ = std::fs::remove_dir_all(&base);
    }
}
