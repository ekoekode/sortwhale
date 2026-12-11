//! The browsable tree kept in the database: `eff` is each node's effective state, `vd` the
//! folders with their totals. Only what an edit reaches is recomputed, so millions of files
//! are never held in memory.
use unicode_normalization::UnicodeNormalization;
use std::collections::{HashMap, HashSet};

use rusqlite::{params, Connection, OptionalExtension, Row};

use crate::plan::{below, dec, Model, Said};
use crate::Result;

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS eff (
  id INTEGER PRIMARY KEY, isdir INTEGER, cdir INTEGER, pdir INTEGER, clname BLOB,
  lname BLOB, pname BLOB, vpath BLOB, own INTEGER, size INTEGER, mtime REAL, cats TEXT,
  dele INTEGER, ver INTEGER, priv INTEGER, moved INTEGER, conflict INTEGER, score INTEGER, rec TEXT);
CREATE TABLE IF NOT EXISTS vd (
  id INTEGER PRIMARY KEY, side INTEGER, parent INTEGER, depth INTEGER, path BLOB, name BLOB,
  lname BLOB, size INTEGER DEFAULT 0, n INTEGER DEFAULT 0, mtime REAL DEFAULT 0,
  moved INTEGER DEFAULT 0, deleted INTEGER DEFAULT 0, duplicate INTEGER DEFAULT 0,
  candidate INTEGER DEFAULT 0, verified INTEGER DEFAULT 0, private INTEGER DEFAULT 0,
  conflict INTEGER DEFAULT 0, dsize INTEGER DEFAULT 0, dupsize INTEGER DEFAULT 0, UNIQUE (side, path));
";
/// Edits reaching more files than this are applied by building the tree again.
const REBUILD_FROM: usize = 20_000;
const INDEXES: [(&str, &str); 11] = [
    ("eff_dele", "eff(dele) WHERE dele=1"),
    ("eff_conflict", "eff(conflict) WHERE conflict=1"),
    ("vd_path", "vd(side, path)"),
    ("eff_rec", "eff(rec) WHERE rec IS NOT NULL"), // the sidebar counts re-encodes on every refresh
    ("eff_c", "eff(cdir, isdir, size)"),
    ("eff_p", "eff(pdir, isdir, size)"),
    ("eff_name", "eff(pdir, lname)"),
    ("eff_vpath", "eff(vpath)"),
    ("eff_size", "eff(isdir, size)"),
    ("vd_kids", "vd(parent, size)"),
    ("vd_name", "vd(parent, lname)"),
];
/// size, files, moved, deleted, duplicate, candidate, verified, private, conflict, bytes to delete,
/// bytes that have a copy elsewhere
type Totals = [i64; 11];
const CONFLICT: usize = 8;
const NODE: &str = "SELECT n.id,n.parent_id,n.path,n.name,n.kind='dir',n.size,n.mtime_ns,
  (SELECT group_concat(category) FROM candidates c WHERE c.node_id=n.id) FROM nodes n";

struct Node {
    id: i64,
    parent: Option<i64>,
    path: Vec<u8>,
    name: Vec<u8>,
    dir: bool,
    size: i64,
    mtime: Option<i64>,
    cats: Option<String>,
}

impl Node {
    fn read(r: &Row) -> rusqlite::Result<Node> {
        Ok(Node {
            id: r.get(0)?,
            parent: r.get(1)?,
            path: r.get(2)?,
            name: r.get(3)?,
            dir: r.get(4)?,
            size: r.get(5)?,
            mtime: r.get(6)?,
            cats: r.get(7)?,
        })
    }
}

/// What a folder passes down: where it is planned to be, and its marks.
#[derive(Clone, Default)]
struct State {
    vpath: Vec<u8>,
    dele: bool,
    ver: bool,
    private: bool,
    rec: Option<String>,
}

/// The parts of an `eff` row that count towards folder totals.
struct Counted {
    cdir: i64,
    pdir: i64,
    lname: Vec<u8>,
    dir: bool,
    totals: Totals,
}

fn totals(size: i64, moved: bool, dele: bool, cats: &str, ver: bool, private: bool, conflict: bool) -> Totals {
    let copy = cats.contains("duplicate");
    [size, 1, moved.into(), dele.into(), copy.into(), (!cats.is_empty()).into(),
     ver.into(), private.into(), conflict.into(), size * i64::from(dele), size * i64::from(copy)]
}

fn count(delta: &mut HashMap<i64, Totals>, row: &Counted, sign: i64) {
    if row.dir {
        return;
    }
    for (folder, planned) in [(row.cdir, false), (row.pdir, true)] {
        let total = delta.entry(folder).or_default();
        for (i, (t, v)) in total.iter_mut().zip(row.totals).enumerate() {
            // names only collide where files are planned to be, so only that side counts it
            if planned || i != CONFLICT {
                *t += sign * v;
            }
        }
    }
}

/// Names folded for comparing, accents too: the one way used everywhere.
pub(crate) fn lower(raw: &[u8]) -> Vec<u8> {
    match std::str::from_utf8(raw) {
        // "é" written as one character or two is the same name
        Ok(s) => s.nfc().collect::<String>().to_lowercase().into_bytes(),
        Err(_) => raw.to_ascii_lowercase(),
    }
}

fn split(path: &[u8]) -> (&[u8], &[u8]) {
    path.iter().rposition(|&c| c == b'/').map_or((b"", path), |i| (&path[..i], &path[i + 1..]))
}

/// A (folder, name) place where two things could collide.
type Slot = (i64, Vec<u8>);

struct Folders<'c> {
    con: &'c Connection,
    cache: HashMap<(u8, Vec<u8>), i64>,
}

impl Folders<'_> {
    /// Id of the folder row for a path, creating it and its parents.
    fn id(&mut self, side: u8, path: &[u8]) -> Result<i64> {
        let key = (side, path.to_vec());
        if let Some(&id) = self.cache.get(&key) {
            return Ok(id);
        }
        let found: Option<i64> = self
            .con
            .prepare_cached("SELECT id FROM vd WHERE side=?1 AND path=?2")?
            .query_row(params![side, path], |r| r.get(0))
            .optional()?;
        let id = match found {
            Some(id) => id,
            None => {
                let (head, name) = split(path);
                let parent = if path.is_empty() { None } else { Some(self.id(side, head)?) };
                let depth = if path.is_empty() { 0 } else { path.iter().filter(|&&c| c == b'/').count() + 1 };
                self.con
                    .prepare_cached("INSERT INTO vd(side,parent,depth,path,name,lname) VALUES (?1,?2,?3,?4,?5,?6)")?
                    .execute(params![side, parent, depth as i64, path, name, lower(name)])?;
                self.con.last_insert_rowid()
            }
        };
        self.cache.insert(key, id);
        Ok(id)
    }
}

impl Model<'_> {
    /// Work out one node's effective state and store it.
    fn place(&self, folders: &mut Folders, node: &Node, above: &State, said: &HashMap<String, Said>) -> Result<(Counted, State)> {
        let value = |f: &str| said.get(f).map(|s| s.0.as_str());
        // Suggestions never move anything by themselves: only an accepted or typed move does.
        let dest = value("dest").map(dec);
        let own = dest.is_some();
        let vpath = match (node.parent, dest) {
            (None, _) => Vec::new(),
            (_, Some(d)) => d,
            _ if above.vpath.is_empty() => node.name.clone(),
            _ => [&above.vpath[..], b"/", &node.name[..]].concat(),
        };
        let state = State {
            dele: value("delete").map_or(above.dele, |v| v == "1"),
            ver: value("verified").is_some() || above.ver,
            private: value("private").is_some() || above.private,
            rec: match value("recode") { Some(v) => Some(v.to_string()), None => above.rec.clone() },
            vpath,
        };
        let (head, pname) = split(&state.vpath);
        let (cdir, pdir) = if node.dir {
            (folders.id(0, &node.path)?, folders.id(1, &state.vpath)?)
        } else {
            (folders.id(0, split(&node.path).0)?, folders.id(1, head)?)
        };
        let cats = node.cats.as_deref().unwrap_or("");
        let moved = state.vpath != node.path;
        let lname = lower(pname);
        let score: Option<i64> = value("score").and_then(|v| v.parse().ok());
        self.con
            .prepare_cached("INSERT OR REPLACE INTO eff VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,0,?17,?18)")?
            .execute(params![
                node.id, node.dir, cdir, pdir, lower(&node.name), lname, pname, state.vpath, own, node.size,
                node.mtime.unwrap_or(0) as f64 / 1e9, cats, state.dele, state.ver, state.private, moved, score,
                // a folder marked for re-encoding sends only its audio and video
                if node.dir || crate::probe::is_media(&node.name) { state.rec.clone() } else { None }
            ])?;
        let totals = totals(node.size, moved, state.dele, cats, state.ver, state.private, false);
        Ok((Counted { cdir, pdir, lname, dir: node.dir, totals }, state))
    }

    /// Push changes in folder totals up to every ancestor. Returns the folders touched,
    /// deepest first.
    fn roll_up(&self, delta: HashMap<i64, Totals>) -> Result<Vec<i64>> {
        let mut info: HashMap<i64, (Option<i64>, usize)> = HashMap::new();
        let mut look = |id: i64| -> Result<(Option<i64>, usize)> {
            if let Some(&known) = info.get(&id) {
                return Ok(known);
            }
            let row = self
                .con
                .prepare_cached("SELECT parent,depth FROM vd WHERE id=?1")?
                .query_row([id], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? as usize)))?;
            info.insert(id, row);
            Ok(row)
        };
        let mut levels: Vec<HashMap<i64, Totals>> = Vec::new();
        for (id, values) in delta {
            let depth = look(id)?.1;
            if levels.len() <= depth {
                levels.resize_with(depth + 1, HashMap::new);
            }
            levels[depth].insert(id, values);
        }
        let mut touched = Vec::new();
        let mut update = self.con.prepare_cached(
            "UPDATE vd SET size=size+?1,n=n+?2,moved=moved+?3,deleted=deleted+?4,duplicate=duplicate+?5,
             candidate=candidate+?6,verified=verified+?7,private=private+?8,conflict=conflict+?9,
             dsize=dsize+?10,dupsize=dupsize+?11 WHERE id=?12",
        )?;
        while let Some(level) = levels.pop() {
            for (id, v) in level {
                touched.push(id);
                update.execute(params![v[0], v[1], v[2], v[3], v[4], v[5], v[6], v[7], v[8], v[9], v[10], id])?;
                if let (Some(parent), Some(above)) = (look(id)?.0, levels.last_mut()) {
                    for (t, x) in above.entry(parent).or_default().iter_mut().zip(v) {
                        *t += x;
                    }
                }
            }
        }
        Ok(touched)
    }

    /// Recheck which files in these (folder, name) places would collide.
    fn conflicts(&self, slots: impl IntoIterator<Item = Slot>) -> Result<()> {
        let mut delta: HashMap<i64, Totals> = HashMap::new();
        for (folder, name) in slots {
            let files: Vec<(i64, bool, bool)> = self
                .con
                .prepare_cached("SELECT id,dele,conflict FROM eff WHERE pdir=?1 AND lname=?2 AND isdir=0")?
                .query_map(params![folder, name], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<rusqlite::Result<_>>()?;
            if files.is_empty() {
                continue;
            }
            let live = files.iter().filter(|f| !f.1).count();
            let blocked = self
                .con
                .prepare_cached("SELECT 1 FROM vd WHERE parent=?1 AND lname=?2 AND n>0")?
                .exists(params![folder, name])?;
            for (id, dele, was) in files {
                let now = !dele && (live > 1 || blocked);
                if now != was {
                    self.con.prepare_cached("UPDATE eff SET conflict=?1 WHERE id=?2")?.execute(params![now, id])?;
                    delta.entry(folder).or_default()[CONFLICT] += i64::from(now) - i64::from(was);
                }
            }
        }
        self.roll_up(delta)?;
        Ok(())
    }

    /// For a tree built before duplicated bytes were counted: add them from what is already
    /// there, without building it again.
    pub(crate) fn fill_dupsize(&self) -> Result<()> {
        let mut delta: HashMap<i64, Totals> = HashMap::new();
        let mut q = self.con.prepare("SELECT cdir,pdir,SUM(size) FROM eff WHERE isdir=0 AND instr(cats,'duplicate') GROUP BY cdir,pdir")?;
        let mut rows = q.query([])?;
        while let Some(r) = rows.next()? {
            let bytes: i64 = r.get(2)?;
            for folder in [r.get::<_, i64>(0)?, r.get(1)?] {
                delta.entry(folder).or_default()[10] += bytes;
            }
        }
        self.roll_up(delta)?;
        Ok(())
    }

    /// Rebuild only after a new scan or analysis.
    pub fn refresh(&self) -> Result<()> {
        if self.view.is_some() {
            return Ok(()); // built once, when the view was made
        }
        let generation = self.meta("generation")?.unwrap_or_else(|| "none".into());
        if self.meta("built")?.as_deref() != Some(&generation) {
            let t = self.con.unchecked_transaction()?;
            self.rebuild()?;
            self.set_meta("built", &generation)?;
            t.commit()?;
        }
        Ok(())
    }

    pub(crate) fn rebuild(&self) -> Result<()> {
        // a view keeps its tree in temporary tables of the same names
        let schema = if self.view.is_some() { "temp" } else { "main" };
        self.con.execute_batch("DELETE FROM eff; DELETE FROM vd;")?;
        for (name, _) in INDEXES {
            self.con.execute_batch(&format!("DROP INDEX IF EXISTS {schema}.{name}"))?;
        }
        let mut said: HashMap<i64, HashMap<String, Said>> = HashMap::new();
        for ((node, field), row) in self.rows(self.open_line()?)? {
            said.entry(node).or_default().insert(field, row);
        }
        let mut folders = Folders { con: self.con, cache: HashMap::new() };
        folders.id(0, b"")?;
        folders.id(1, b"")?;
        let mut states: HashMap<i64, State> = HashMap::new(); // folders only
        let mut delta: HashMap<i64, Totals> = HashMap::new();
        let mut newest: HashMap<i64, f64> = HashMap::new();
        let none = HashMap::new();
        // Folders first (a parent path always sorts before its children), then files.
        for part in ["n.kind='dir' AND n.present=1 ORDER BY n.path", "n.kind!='dir' AND n.present=1"] {
            let mut q = self.con.prepare(&format!("{NODE} WHERE {part}"))?;
            let mut rows = q.query([])?;
            while let Some(r) = rows.next()? {
                let node = Node::read(r)?;
                let above = node.parent.and_then(|p| states.get(&p)).cloned().unwrap_or_default();
                let (row, state) = self.place(&mut folders, &node, &above, said.get(&node.id).unwrap_or(&none))?;
                if node.dir {
                    states.insert(node.id, state);
                } else {
                    count(&mut delta, &row, 1);
                    let when = node.mtime.unwrap_or(0) as f64 / 1e9;
                    for key in [row.cdir, row.pdir] {
                        let have = newest.entry(key).or_default();
                        *have = have.max(when);
                    }
                }
            }
        }
        for (name, columns) in INDEXES {
            self.con.execute_batch(&format!("CREATE INDEX {schema}.{name} ON {columns}"))?;
        }
        self.roll_up(delta)?;
        for (id, when) in newest {
            self.con.prepare_cached("UPDATE vd SET mtime=?1 WHERE id=?2")?.execute(params![when, id])?;
        }
        let order: Vec<(i64, i64)> = self
            .con
            .prepare("SELECT id,parent FROM vd WHERE parent IS NOT NULL ORDER BY depth DESC")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (id, parent) in order {
            self.con
                .prepare_cached("UPDATE vd SET mtime=max(mtime,(SELECT mtime FROM vd WHERE id=?1)) WHERE id=?2")?
                .execute([id, parent])?;
        }
        let slots: Vec<Slot> = self
            .con
            .prepare(
                "SELECT pdir,lname FROM eff WHERE isdir=0 AND dele=0 GROUP BY pdir,lname HAVING COUNT(*)>1
                 UNION SELECT parent,lname FROM vd WHERE side=1 AND n>0 AND parent IS NOT NULL",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        self.conflicts(slots)
    }

    /// Recompute nodes after an edit. `deep`: ids whose contents are affected too.
    pub(crate) fn update(&self, deep: &HashSet<i64>, shallow: &HashSet<i64>) -> Result<()> {
        let mut wanted: HashSet<i64> = deep.union(shallow).copied().collect();
        // a folder inside another that is read anyway needs no second look at what it holds
        let mut tops: Vec<Vec<u8>> = Vec::new();
        for &id in deep {
            let found: Option<(Vec<u8>, bool)> = self
                .con
                .query_row("SELECT path,kind='dir' FROM nodes WHERE id=?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            if let Some((path, true)) = found {
                tops.push(path);
            }
        }
        tops.sort();
        let mut kept: Vec<Vec<u8>> = Vec::new();
        for path in tops {
            let inside = kept.last().is_some_and(|k| k.is_empty() || (path.starts_with(k) && path.get(k.len()) == Some(&b'/')));
            if !inside {
                kept.push(path);
            }
        }
        let everything = self.con.query_row("SELECT COALESCE(MAX(id),0) FROM eff", [], |r| r.get::<_, i64>(0))? as usize;
        for path in &kept {
            let (low, high) = if path.is_empty() { (Vec::new(), vec![0xff; 8]) } else { below(path) };
            let mut q = self.con.prepare_cached("SELECT id FROM nodes WHERE present=1 AND path>=?1 AND path<?2")?;
            for child in q.query_map(params![low, high], |r| r.get(0))? {
                wanted.insert(child?);
            }
            // so much changes that building it again, with the indexes made once at the end, is faster
            if wanted.len() > REBUILD_FROM && wanted.len() * 4 > everything {
                return self.rebuild();
            }
        }

        let mut nodes = Vec::new();
        let mut read = self.con.prepare_cached(&format!("{NODE} WHERE n.present=1 AND n.id=?1"))?;
        for id in wanted {
            if let Some(node) = read.query_row([id], Node::read).optional()? {
                nodes.push(node);
            }
        }
        nodes.sort_by(|a, b| a.path.cmp(&b.path)); // parents before children
        let line = self.open_line()?;
        let mut folders = Folders { con: self.con, cache: HashMap::new() };
        let mut states: HashMap<i64, State> = HashMap::new();
        let mut delta: HashMap<i64, Totals> = HashMap::new();
        let mut slots: HashSet<Slot> = HashSet::new();
        for node in &nodes {
            let above = match node.parent {
                None => State::default(),
                Some(p) => match states.get(&p) {
                    Some(s) => s.clone(),
                    None => self
                        .con
                        .prepare_cached("SELECT vpath,dele,ver,priv,rec FROM eff WHERE id=?1")?
                        .query_row([p], |r| {
                            Ok(State { vpath: r.get(0)?, dele: r.get(1)?, ver: r.get(2)?, private: r.get(3)?, rec: r.get(4)? })
                        })
                        .optional()?
                        .unwrap_or_default(),
                },
            };
            let was = self
                .con
                .prepare_cached(
                    "SELECT cdir,pdir,lname,isdir,size,moved,dele,cats,ver,priv,conflict FROM eff WHERE id=?1",
                )?
                .query_row([node.id], |r| {
                    let cats: String = r.get(7)?;
                    Ok(Counted {
                        cdir: r.get(0)?,
                        pdir: r.get(1)?,
                        lname: r.get(2)?,
                        dir: r.get(3)?,
                        totals: totals(r.get(4)?, r.get(5)?, r.get(6)?, &cats, r.get(8)?, r.get(9)?, r.get(10)?),
                    })
                })
                .optional()?;
            let (row, state) = self.place(&mut folders, node, &above, &self.of_node(line, node.id)?)?;
            states.insert(node.id, state);
            if let Some(was) = was {
                count(&mut delta, &was, -1);
                slots.insert((was.pdir, was.lname));
            }
            count(&mut delta, &row, 1);
            slots.insert((row.pdir, row.lname));
        }
        let mut place_of = self
            .con
            .prepare_cached("SELECT parent,lname FROM vd WHERE id=?1 AND side=?2 AND parent IS NOT NULL")?;
        for id in self.roll_up(delta)? {
            self.con
                .prepare_cached(
                    "UPDATE vd SET mtime=max(coalesce((SELECT max(mtime) FROM eff WHERE pdir=vd.id AND isdir=0),0),
                     coalesce((SELECT max(mtime) FROM vd c WHERE c.parent=vd.id AND c.n>0),0))
                     WHERE id=?1 AND side=1",
                )?
                .execute([id])?;
            if let Some(slot) = place_of.query_row([id, 1], |r| Ok((r.get(0)?, r.get(1)?))).optional()? {
                slots.insert(slot);
            }
        }
        // folders created by this edit, even if still empty, can block a file name
        for (&(side, _), &id) in &folders.cache {
            if side == 1 {
                if let Some(slot) = place_of.query_row([id, 1], |r| Ok((r.get(0)?, r.get(1)?))).optional()? {
                    slots.insert(slot);
                }
            }
        }
        self.conflicts(slots)
    }
}
