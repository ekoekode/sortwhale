//! Decisions and edits to them. Never touches real files.
//!
//! Every plan and branch is a "line". A plan holds its own decisions in `decisions`; a
//! branch holds only what differs from its plan, in the same table (a NULL value means
//! "taken away"). Opening another line moves no rows: only the browsable tree is updated.
//! Edits are grouped into change sets so they can be undone.
use std::collections::{BTreeSet, HashMap, HashSet};

use rusqlite::{params, Connection, OptionalExtension};

use crate::{db, Result};

pub const ROOT: &str = "Plan 1 (Suggested)";
pub const CLAUDE: &str = "claude";
const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS lines (
  id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL UNIQUE, parent INTEGER, created REAL);
CREATE TABLE IF NOT EXISTS decisions (
  line INTEGER, node_id INTEGER, field TEXT, value TEXT, author TEXT, base TEXT,
  PRIMARY KEY (line, node_id, field)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS decisions_node ON decisions(node_id);
CREATE TABLE IF NOT EXISTS change_sets (
  id INTEGER PRIMARY KEY, author TEXT, label TEXT, created REAL,
  undone INTEGER NOT NULL DEFAULT 0, line INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS changes (
  set_id INTEGER, node_id INTEGER, field TEXT,
  old TEXT, old_author TEXT, new TEXT, new_author TEXT);
CREATE INDEX IF NOT EXISTS changes_set ON changes(set_id);
";
/// these reach into a folder
pub const INHERITED: [&str; 5] = ["dest", "delete", "verified", "private", "recode"];
/// What a file marked for re-encoding is made with.
pub const PROFILES: [&str; 3] = ["high", "medium", "low"];
const CLAUDE_FIELDS: [&str; 7] = ["dest", "delete", "score", "reason", "note", "nomove", "recode"];
const USER_ONLY: [&str; 3] = ["verified", "private", "reviewed"];

/// (value, author)
pub type Said = (String, String);
pub type Key = (i64, String);

#[derive(Clone, Debug)]
pub struct Edit {
    pub node: i64,
    pub field: String,
    pub value: Option<String>,
}

pub fn edit(node: i64, field: &str, value: Option<&str>) -> Edit {
    Edit { node, field: field.into(), value: value.map(Into::into) }
}

#[derive(Debug, Default)]
pub struct Applied {
    pub changes: usize,
    pub locked: usize,
    pub change_set: Option<i64>,
    pub branch: Option<String>,
}

/// dest is stored as hex of the raw path bytes, so unusual names survive.
pub fn enc(path: &[u8]) -> String {
    path.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn dec(value: &str) -> Vec<u8> {
    let digit = |c: u8| (c as char).to_digit(16).unwrap_or(0) as u8;
    value.as_bytes().chunks_exact(2).map(|p| digit(p[0]) * 16 + digit(p[1])).collect()
}

/// Bounds of everything under a folder, for an indexed range query.
pub fn below(path: &[u8]) -> (Vec<u8>, Vec<u8>) {
    ([path, b"/"].concat(), [path, b"0"].concat())
}

fn under(path: &[u8], folder: &[u8]) -> bool {
    folder.is_empty() || path == folder || (path.starts_with(folder) && path.get(folder.len()) == Some(&b'/'))
}

fn join(folder: &[u8], name: &[u8]) -> Vec<u8> {
    if folder.is_empty() { name.to_vec() } else { [folder, b"/", name].concat() }
}

pub fn check_dest(path: &[u8], bin: &[u8]) -> Result<()> {
    check_dest_in(path, &[bin])
}

/// A destination may not be inside Trash or the re-encode folder, which the app manages.
pub(crate) fn check_dest_in(path: &[u8], managed: &[&[u8]]) -> Result<()> {
    let bad_part = |p: &[u8]| p.is_empty() || p == b"." || p == b".." || p[0] == b'@' || p[0] == b'#';
    if path.contains(&0) || managed.iter().any(|m| under(path, m)) || path.split(|&c| c == b'/').any(bad_part) {
        return Err("Not a usable destination (Trash and system folders are set by the app)".into());
    }
    Ok(())
}

pub struct Model<'a> {
    pub con: &'a Connection,
    /// set when this only looks at a line that is not open
    pub(crate) view: Option<i64>,
}

impl<'a> Model<'a> {
    pub fn new(con: &'a Connection) -> Result<Self> {
        con.execute_batch(SCHEMA)?;
        con.execute_batch(crate::tree::SCHEMA)?;
        // an index made before re-encoding existed: its derived rows get the new column, empty
        let has: bool = con.prepare("SELECT 1 FROM pragma_table_info('eff') WHERE name='rec'")?.exists([])?;
        if !has {
            con.execute("ALTER TABLE eff ADD COLUMN rec TEXT", [])?;
        }
        let counted: bool = con.prepare("SELECT 1 FROM pragma_table_info('vd') WHERE name='dupsize'")?.exists([])?;
        if !counted {
            let t = con.unchecked_transaction()?;
            con.execute("ALTER TABLE vd ADD COLUMN dupsize INTEGER DEFAULT 0", [])?;
            Model { con, view: None }.fill_dupsize()?;
            t.commit()?;
        }
        // the date range on the media page: without it, min and max read every file row
        con.execute("CREATE INDEX IF NOT EXISTS nodes_born ON nodes(born) WHERE kind='file' AND present=1 AND born>0", [])?;
        // folder sizes by path (one lookup per suggested folder move), and the issue count per scan
        con.execute("CREATE INDEX IF NOT EXISTS vd_path ON vd(side, path)", [])?;
        let _ = con.execute("CREATE INDEX IF NOT EXISTS issues_scan ON issues(scan_id)", []);
        // the rules page counts every file name: from this narrow copy, not from the wide file rows
        con.execute("CREATE INDEX IF NOT EXISTS nodes_name_size ON nodes(name, size) WHERE present=1", [])?;
        // the few colliding files, found before and after each change
        con.execute("CREATE INDEX IF NOT EXISTS eff_conflict ON eff(conflict) WHERE conflict=1", [])?;
        // what is marked for deletion, without reading the whole tree: the Files page asks each time
        con.execute("CREATE INDEX IF NOT EXISTS eff_dele ON eff(dele) WHERE dele=1", [])?;
        // without it every sidebar refresh scanned the whole tree to count a few marked files
        con.execute("CREATE INDEX IF NOT EXISTS eff_rec ON eff(rec) WHERE rec IS NOT NULL", [])?;
        con.execute(
            "INSERT INTO lines(name,created) SELECT ?1,?2 WHERE NOT EXISTS (SELECT 1 FROM lines)",
            params![ROOT, db::now()],
        )?;
        let model = Model { con, view: None };
        model.refresh()?;
        Ok(model)
    }

    /// A model on a database that `new` has already prepared.
    pub fn over(con: &'a Connection) -> Self {
        Model { con, view: None }
    }

    /// Is this an audio or video file (by its name)?
    pub fn is_media(&self, node: i64) -> Result<bool> {
        let path: Vec<u8> = self.con.query_row("SELECT path FROM nodes WHERE id=?1", [node], |r| r.get(0)).optional()?.ok_or("Unknown id")?;
        let kind: String = self.con.query_row("SELECT kind FROM nodes WHERE id=?1", [node], |r| r.get(0))?;
        Ok(kind == "dir" || crate::probe::is_media(&path))
    }

    pub fn meta(&self, key: &str) -> Result<Option<String>> {
        Ok(self.con.query_row("SELECT CAST(value AS TEXT) FROM meta WHERE key=?1", [key], |r| r.get(0)).optional()?)
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.con.execute("INSERT OR REPLACE INTO meta VALUES (?1,?2)", [key, value])?;
        Ok(())
    }

    /// The line that is open.
    pub fn open_line(&self) -> Result<i64> {
        if let Some(line) = self.view {
            return Ok(line);
        }
        let saved = self.meta("open")?.and_then(|v| v.parse().ok());
        match saved {
            Some(id) => Ok(id),
            None => self.first_plan(),
        }
    }

    pub fn first_plan(&self) -> Result<i64> {
        Ok(self.con.query_row("SELECT MIN(id) FROM lines WHERE parent IS NULL", [], |r| r.get(0))?)
    }

    /// The plan a line belongs to: itself for a plan.
    pub fn plan_of(&self, line: i64) -> Result<i64> {
        Ok(self.con.query_row("SELECT COALESCE(parent,id) FROM lines WHERE id=?1", [line], |r| r.get(0))?)
    }

    /// What one line says about one thing.
    pub fn said(&self, line: i64, node: i64, field: &str) -> Result<Option<Said>> {
        let plan = self.plan_of(line)?;
        let row: Option<(Option<String>, Option<String>)> = self
            .con
            .prepare_cached(
                "SELECT value,author FROM decisions WHERE node_id=?2 AND field=?3 AND line IN (?1,?4)
                 ORDER BY line=?1 DESC LIMIT 1",
            )?
            .query_row(params![line, node, field, plan], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        Ok(row.and_then(|(v, a)| Some((v?, a.unwrap_or_default()))))
    }

    /// Everything one line says about one node.
    pub fn of_node(&self, line: i64, node: i64) -> Result<HashMap<String, Said>> {
        let plan = self.plan_of(line)?;
        let mut q = self.con.prepare_cached(
            "SELECT field,value,author FROM decisions WHERE node_id=?1 AND line IN (?2,?3) ORDER BY line=?2",
        )?;
        let mut rows = q.query([node, line, plan])?;
        let mut out = HashMap::new();
        while let Some(r) = rows.next()? {
            let field: String = r.get(0)?;
            match r.get::<_, Option<String>>(1)? {
                Some(value) => out.insert(field, (value, r.get::<_, Option<String>>(2)?.unwrap_or_default())),
                None => out.remove(&field),
            };
        }
        Ok(out)
    }

    /// Everything one line says.
    pub fn rows(&self, line: i64) -> Result<HashMap<Key, Said>> {
        let plan = self.plan_of(line)?;
        let mut out = HashMap::new();
        for id in BTreeSet::from([plan, line]) {
            // a plan's id is always lower than its branches'
            let mut q = self.con.prepare_cached("SELECT node_id,field,value,author FROM decisions WHERE line=?1")?;
            let mut rows = q.query([id])?;
            while let Some(r) = rows.next()? {
                let key: Key = (r.get(0)?, r.get(1)?);
                match r.get::<_, Option<String>>(2)? {
                    Some(v) => out.insert(key, (v, r.get::<_, Option<String>>(3)?.unwrap_or_default())),
                    None => out.remove(&key),
                };
            }
        }
        Ok(out)
    }

    fn put(&self, line: i64, node: i64, field: &str, said: Option<&Said>) -> Result<()> {
        match said {
            Some((value, author)) => self
                .con
                .prepare_cached("INSERT OR REPLACE INTO decisions VALUES (?1,?2,?3,?4,?5,NULL)")?
                .execute(params![line, node, field, value, author])?,
            None => self.forget(line, node, field)?,
        };
        Ok(())
    }

    pub(crate) fn forget(&self, line: i64, node: i64, field: &str) -> Result<usize> {
        Ok(self
            .con
            .prepare_cached("DELETE FROM decisions WHERE line=?1 AND node_id=?2 AND field=?3")?
            .execute(params![line, node, field])?)
    }

    fn write(&self, line: i64, node: i64, field: &str, said: Option<&Said>) -> Result<()> {
        if field == "private" {
            // the same answer everywhere: private must not depend on which plan is open
            self.con.execute("DELETE FROM decisions WHERE node_id=?1 AND field='private'", [node])?;
            let plans: Vec<i64> = self
                .con
                .prepare("SELECT id FROM lines WHERE parent IS NULL")?
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            for plan in plans {
                self.put(plan, node, field, said)?;
            }
            return Ok(());
        }
        let plan = self.plan_of(line)?;
        if plan == line {
            return self.put(line, node, field, said);
        }
        let under = self.said(plan, node, field)?;
        if under.as_ref() == said {
            self.forget(line, node, field)?;
            return Ok(());
        }
        // remember what the plan said when this was decided, to notice later changes
        let kept: Option<(Option<String>, Option<String>)> = self
            .con
            .query_row(
                "SELECT value,base FROM decisions WHERE line=?1 AND node_id=?2 AND field=?3",
                params![line, node, field],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let value = said.map(|s| s.0.clone());
        let base = match kept {
            Some((old, base)) if old == value => base,
            _ => under.map(|s| s.0),
        };
        self.con.execute(
            "INSERT OR REPLACE INTO decisions VALUES (?1,?2,?3,?4,?5,?6)",
            params![line, node, field, value, said.map(|s| &s.1), base],
        )?;
        Ok(())
    }

    fn after(&self, changed: &[Key]) -> Result<()> {
        let deep: HashSet<i64> =
            changed.iter().filter(|k| INHERITED.contains(&k.1.as_str())).map(|k| k.0).collect();
        let shallow: HashSet<i64> = changed.iter().map(|k| k.0).filter(|i| !deep.contains(i)).collect();
        self.update(&deep, &shallow)
    }

    /// Open another plan or branch.
    pub(crate) fn open_id(&self, line: i64) -> Result<()> {
        let now = self.open_line()?;
        if now == line {
            return Ok(());
        }
        let t = self.con.unchecked_transaction()?;
        let (before, after) = (self.rows(now)?, self.rows(line)?);
        self.set_meta("open", &line.to_string())?;
        let changed: Vec<Key> = before
            .keys()
            .chain(after.keys())
            .collect::<HashSet<_>>()
            .into_iter()
            .filter(|k| before.get(*k) != after.get(*k))
            .cloned()
            .collect();
        self.after(&changed)?;
        t.commit()?;
        Ok(())
    }

    /// Did you mark this file, or a folder above it, Keep ("0") or Delete ("1")? Neither is re-encoded.
    pub fn marked_keep(&self, node: i64, value: &str) -> Result<bool> {
        let line = self.open_line()?;
        let mut at = node;
        loop {
            if self.said(line, at, "delete")?.is_some_and(|s| s.1 == "user" && s.0 == value) {
                return Ok(true);
            }
            match self.parent(at)? {
                Some(up) => at = up,
                None => return Ok(false),
            }
        }
    }

    /// May Claude change this? Not if it is private, verified or something you decided.
    pub fn locked(&self, node: i64, field: &str) -> Result<bool> {
        self.locked_on(self.open_line()?, node, field)
    }

    /// The same, as seen from a given plan or branch rather than the one that is open.
    pub fn locked_on(&self, line: i64, node: i64, field: &str) -> Result<bool> {
        let row: Option<(bool, bool)> = self
            .con
            .query_row("SELECT priv,ver FROM eff WHERE id=?1", [node], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        let Some((private, verified)) = row else { return Err("Unknown id".into()) };
        if private {
            return Ok(true);
        }
        if verified || self.of_node(line, node)?.values().any(|s| s.1 == "user") {
            return Ok(true);
        }
        // a folder-level move or delete decision of yours covers what is inside it
        if field == "dest" || field == "delete" || field == "recode" {
            let mut at = node;
            while let Some(up) = self.parent(at)? {
                if self.said(line, up, field)?.is_some_and(|s| s.1 == "user") {
                    return Ok(true);
                }
                at = up;
            }
        }
        if field == "delete" && self.is_protected(node)? {
            return Ok(true);
        }
        // a folder change reaches its contents, so anything of yours inside locks it
        if INHERITED.contains(&field) {
            let (path, dir): (Vec<u8>, bool) = self.con.query_row(
                "SELECT path,kind='dir' FROM nodes WHERE id=?1",
                [node],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            if dir {
                let (low, high) = if path.is_empty() { (Vec::new(), vec![0xff; 8]) } else { below(&path) };
                let found: Option<i64> = self
                    .con
                    .query_row(
                        "SELECT 1 FROM nodes n JOIN eff e ON e.id=n.id WHERE n.path>=?1 AND n.path<?2
                         AND (e.ver=1 OR e.priv=1 OR EXISTS (SELECT 1 FROM decisions d WHERE
                         d.node_id=n.id AND d.author='user' AND d.line IN (?3,?4))) LIMIT 1",
                        params![low, high, line, self.plan_of(line)?],
                        |r| r.get(0),
                    )
                    .optional()?;
                return Ok(found.is_some());
            }
        }
        Ok(false)
    }

    pub(crate) fn parent(&self, node: i64) -> Result<Option<i64>> {
        Ok(self
            .con
            .prepare_cached("SELECT parent_id FROM nodes WHERE id=?1")?
            .query_row([node], |r| r.get(0))
            .optional()?
            .flatten())
    }

    pub fn apply(&self, author: &str, label: &str, edits: &[Edit]) -> Result<Applied> {
        self.apply_as(author, label, edits, &HashMap::new(), false)
    }

    /// Claude cannot override your decisions, and its edits wait on a branch of their own.
    /// `authors` keeps who first decided some edits (merging a suggestion stays a suggestion).
    pub fn apply_as(
        &self,
        author: &str,
        label: &str,
        edits: &[Edit],
        authors: &HashMap<Key, String>,
        dry_run: bool,
    ) -> Result<Applied> {
        if self.view.is_some() {
            return Err("Open that plan to change it".into());
        }
        self.refresh()?;
        let line = self.open_line()?;
        let mut out = Applied::default();
        let (mut todo, mut open_edits) = (Vec::new(), Vec::new());
        let mut seen: HashSet<Key> = HashSet::new();
        for e in edits {
            let field = e.field.as_str();
            if !(CLAUDE_FIELDS.contains(&field) || (author == "user" && USER_ONLY.contains(&field))) {
                return Err(format!("{author} may not set {field}").into());
            }
            if field == "recode" && e.value.as_deref().is_some_and(|v| !PROFILES.contains(&v)) {
                return Err("Re-encode as high, medium or low".into());
            }
            if author == CLAUDE {
                if self.locked(e.node, field)? {
                    out.locked += 1;
                    continue;
                }
                open_edits.push(e.clone());
            }
            let key = (e.node, e.field.clone());
            if !seen.insert(key.clone()) {
                continue;
            }
            let old = self.said(line, e.node, field)?;
            let who = authors.get(&key).map_or(author, String::as_str);
            let new = e.value.as_ref().map(|v| (v.clone(), who.to_string()));
            if new != old {
                todo.push((key, old, new));
            }
        }
        out.changes = todo.len();
        let name: String = self.con.query_row("SELECT name FROM lines WHERE id=?1", [line], |r| r.get(0))?;
        // what the agent queues is tried on the plan first when it may not collide
        let queued = author == CLAUDE && !name.starts_with(CLAUDE);
        if queued {
            out.branch = Some(self.claude_branch()?);
        }
        if queued && (dry_run || todo.is_empty() || crate::clash::choice() != crate::clash::OnClash::Refuse) {
            if !dry_run {
                out.changes = self.queue(&open_edits)?;
            }
            return Ok(out);
        }
        if todo.is_empty() || dry_run {
            return Ok(out);
        }
        let mut todo = todo;
        let asked = crate::clash::choice() != crate::clash::OnClash::Allow;
        // a second and third round only after renaming or skipping what clashed
        for round in 0.. {
            let before: HashSet<i64> = if asked { self.clashing()?.iter().map(|h| h.0).collect() } else { HashSet::new() };
            let mut old = HashMap::new();
            let t = self.con.unchecked_transaction()?;
            t.execute(
                "INSERT INTO change_sets(author,label,created,line) VALUES (?1,?2,?3,?4)",
                params![author, label, db::now(), line],
            )?;
            let set = t.last_insert_rowid();
            let mut changed = Vec::new();
            for (key, was, new) in &todo {
                t.prepare_cached("INSERT INTO changes VALUES (?1,?2,?3,?4,?5,?6,?7)")?.execute(params![
                    set,
                    key.0,
                    key.1,
                    was.as_ref().map(|s| &s.0),
                    was.as_ref().map(|s| &s.1),
                    new.as_ref().map(|s| &s.0),
                    new.as_ref().map(|s| &s.1)
                ])?;
                self.write(line, key.0, &key.1, new.as_ref())?;
                changed.push(key.clone());
            }
            self.after(&changed)?;
            let new: Vec<crate::clash::Hit> =
                if asked { self.clashing()?.into_iter().filter(|h| !before.contains(&h.0)).collect() } else { Vec::new() };
            if new.is_empty() {
                if queued {
                    t.rollback()?; // only a trial: it goes to the agent's branch
                    out.changes = self.queue(&open_edits)?;
                    return Ok(out);
                }
                t.commit()?;
                out.change_set = Some(set);
                out.changes = todo.len();
                return Ok(out);
            }
            let found = {
                // where they were, read with the attempt undone, then the attempt again to name them
                t.rollback()?;
                for hit in &new {
                    if let Some(was) = self.con.query_row("SELECT vpath,dele FROM eff WHERE id=?1", [hit.0], |r| Ok((r.get(0)?, r.get(1)?))).optional()? {
                        old.insert(hit.0, was);
                    }
                }
                let again = self.con.unchecked_transaction()?;
                for (key, _, new) in &todo {
                    self.write(line, key.0, &key.1, new.as_ref())?;
                }
                self.after(&changed)?;
                let found = self.weigh_clash(&new, &old)?;
                again.rollback()?;
                found
            };
            if round == 3 {
                return Err("Nothing changed: those files keep colliding".into());
            }
            self.settle(line, author, &mut todo, found)?;
            if todo.is_empty() {
                out.changes = 0;
                return Ok(out);
            }
        }
        unreachable!()
    }

    /// Undo a change set, or redo an undone one. Later edits are left alone.
    /// Returns (now undone, edits skipped because something changed since).
    /// Make several changes just applied into one: what was there before the first, and what the last left.
    pub(crate) fn merge_sets(&self, sets: &[i64], label: &str) -> Result<Option<i64>> {
        let Some((&keep, rest)) = sets.split_first() else { return Ok(None) };
        if rest.is_empty() {
            return Ok(Some(keep));
        }
        type Said = (Option<String>, Option<String>);
        let t = self.con.unchecked_transaction()?;
        let mut order: Vec<(i64, String)> = Vec::new();
        let mut rows: HashMap<(i64, String), (Said, Said)> = HashMap::new();
        {
            let mut q = t.prepare("SELECT node_id,field,old,old_author,new,new_author FROM changes WHERE set_id=?1 ORDER BY rowid")?;
            for &set in sets {
                let mut found = q.query([set])?;
                while let Some(r) = found.next()? {
                    let key: (i64, String) = (r.get(0)?, r.get(1)?);
                    let new: Said = (r.get(4)?, r.get(5)?);
                    match rows.get_mut(&key) {
                        Some(row) => row.1 = new,
                        None => {
                            order.push(key.clone());
                            rows.insert(key, ((r.get(2)?, r.get(3)?), new));
                        }
                    }
                }
            }
        }
        for &set in sets {
            t.execute("DELETE FROM changes WHERE set_id=?1", [set])?;
        }
        for &set in rest {
            t.execute("DELETE FROM change_sets WHERE id=?1", [set])?;
        }
        {
            let mut add = t.prepare("INSERT INTO changes(set_id,node_id,field,old,old_author,new,new_author) VALUES (?1,?2,?3,?4,?5,?6,?7)")?;
            for key in &order {
                let (old, new) = &rows[key];
                add.execute(params![keep, key.0, key.1, old.0, old.1, new.0, new.1])?;
            }
        }
        t.execute("UPDATE change_sets SET label=?2 WHERE id=?1", params![keep, label])?;
        t.commit()?;
        Ok(Some(keep))
    }

    pub fn flip(&self, set: i64) -> Result<(bool, usize)> {
        self.refresh()?;
        let found: Option<(bool, i64)> = self
            .con
            .query_row("SELECT undone,line FROM change_sets WHERE id=?1", [set], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        let (undone, line) = found.ok_or("No such change")?;
        if line != self.open_line()? {
            return Err("Switch to the plan or branch it was made in to undo or redo that".into());
        }
        type Row = (i64, String, Option<String>, Option<String>, Option<String>, Option<String>);
        let rows: Vec<Row> = self
            .con
            .prepare("SELECT node_id,field,old,old_author,new,new_author FROM changes WHERE set_id=?1")?
            .query_map([set], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let asked = crate::clash::choice() != crate::clash::OnClash::Allow;
        let before: HashSet<i64> = if asked { self.clashing()?.iter().map(|h| h.0).collect() } else { HashSet::new() };
        let t = self.con.unchecked_transaction()?;
        let (mut skipped, mut changed) = (0, Vec::new());
        for (node, field, old, old_a, new, new_a) in rows {
            let old = old.map(|v| (v, old_a.unwrap_or_default()));
            let new = new.map(|v| (v, new_a.unwrap_or_default()));
            let (expect, target) = if undone { (old, new) } else { (new, old) };
            if self.said(line, node, &field)? != expect {
                skipped += 1;
            } else {
                self.write(line, node, &field, target.as_ref())?;
                changed.push((node, field));
            }
        }
        t.execute("UPDATE change_sets SET undone=?1 WHERE id=?2", params![!undone, set])?;
        self.after(&changed)?;
        if asked {
            let new: Vec<_> = self.clashing()?.into_iter().filter(|h| !before.contains(&h.0)).collect();
            if !new.is_empty() {
                // undo has nothing to rename or skip: it is all or nothing
                let paths = new.iter().take(20).map(|h| crate::browse::name(&h.1)).collect();
                return Err(crate::clash::Clash { count: new.len(), paths, ..Default::default() }.into());
            }
        }
        t.commit()?;
        Ok((!undone, skipped))
    }

    /// Edits that move items (and folders of the planned view) into a folder, or rename one.
    pub fn move_edits(&self, ids: &[i64], folders: &[Vec<u8>], into: &[u8], rename: Option<&[u8]>) -> Result<Vec<Edit>> {
        self.refresh()?;
        let mut items: Vec<(Vec<u8>, Option<i64>)> = Vec::new();
        for &id in ids {
            let at = self
                .con
                .query_row("SELECT vpath FROM eff WHERE id=?1", [id], |r| r.get(0))
                .optional()?
                .ok_or("Unknown id")?;
            items.push((at, Some(id)));
        }
        items.extend(folders.iter().map(|f| (f.clone(), None)));
        let bin = db::folders(self.con)?.1;
        let recode = db::recode_folder(self.con)?;
        let mut out: HashMap<i64, Vec<u8>> = HashMap::new();
        for (source, own) in &items {
            let at = source.iter().rposition(|&c| c == b'/');
            let target = match rename {
                Some(name) => {
                    if items.len() != 1 || name.contains(&b'/') {
                        return Err("Rename one item, without slashes".into());
                    }
                    join(at.map_or(b"", |i| &source[..i]), name)
                }
                None => join(into, at.map_or(&source[..], |i| &source[i + 1..])),
            };
            check_dest_in(&target, &[&bin, &recode])?;
            if &target == source {
                continue;
            }
            if under(&target, source) {
                return Err("Cannot move a folder into itself".into());
            }
            if let Some(id) = own {
                out.insert(*id, target);
                continue;
            }
            // a folder in the planned view: re-point everything placed at or under it
            let (low, high) = below(source);
            let mut q = self.con.prepare(
                "SELECT id,vpath FROM eff WHERE (vpath=?1 AND (own=1 OR isdir=1))
                 OR (vpath>=?2 AND vpath<?3 AND own=1)",
            )?;
            let mut rows = q.query(params![source, low, high])?;
            while let Some(r) = rows.next()? {
                let vpath: Vec<u8> = r.get(1)?;
                out.insert(r.get(0)?, [&target[..], &vpath[source.len()..]].concat());
            }
        }
        out.into_iter()
            .map(|(node, path)| {
                check_dest_in(&path, &[&bin, &recode])?;
                Ok(edit(node, "dest", Some(&enc(&path))))
            })
            .collect()
    }

    /// The item whose suggestion covers this one: itself or the nearest folder above.
    pub fn proposal_of(&self, node: i64) -> Result<Option<i64>> {
        let mut at = Some(node);
        while let Some(id) = at {
            let has: Option<i64> =
                self.con.query_row("SELECT 1 FROM proposals WHERE node_id=?1", [id], |r| r.get(0)).optional()?;
            if has.is_some() {
                break;
            }
            at = self.parent(id)?;
        }
        Ok(at)
    }

    pub(crate) fn path_of(&self, node: i64) -> Result<Vec<u8>> {
        Ok(self
            .con
            .query_row("SELECT path FROM nodes WHERE id=?1", [node], |r| r.get(0))
            .optional()?
            .ok_or("Unknown id")?)
    }

    pub fn accept_edits(&self, ids: &[i64]) -> Result<Vec<Edit>> {
        let mut out = Vec::new();
        for &id in ids {
            let Some(top) = self.proposal_of(id)? else { continue };
            let dest: Vec<u8> =
                self.con.query_row("SELECT dest FROM proposals WHERE node_id=?1", [top], |r| r.get(0))?;
            let (path, base) = (self.path_of(id)?, self.path_of(top)?);
            out.push(edit(id, "dest", Some(&enc(&[&dest[..], &path[base.len()..]].concat()))));
            out.push(edit(id, "nomove", None));
        }
        Ok(out)
    }

    pub fn reject_edits(&self, ids: &[i64]) -> Result<Vec<Edit>> {
        let mut out = Vec::new();
        for &id in ids {
            // one item taken out of a folder's suggestion is pinned where it is
            let stay = match self.proposal_of(id)? {
                Some(top) if top != id => Some(enc(&self.path_of(id)?)),
                _ => None,
            };
            out.push(edit(id, "dest", stay.as_deref()));
            out.push(edit(id, "nomove", Some("1")));
        }
        Ok(out)
    }

    /// Once, after the first index: put every suggestion into the first plan.
    pub fn seed(&self) -> Result<Option<Applied>> {
        self.refresh()?;
        let used: i64 = self.con.query_row(
            "SELECT (SELECT COUNT(*) FROM decisions)+(SELECT COUNT(*) FROM change_sets)+(SELECT COUNT(*)-1 FROM lines)",
            [],
            |r| r.get(0),
        )?;
        let scanned: i64 =
            self.con.query_row("SELECT COUNT(*) FROM scans WHERE finished IS NOT NULL", [], |r| r.get(0))?;
        if self.meta("seeded")?.is_some() || used != 0 || scanned == 0 {
            return Ok(None);
        }
        let out = self.apply_suggestions()?;
        self.set_meta("seeded", "1")?;
        Ok(Some(out))
    }

    pub(crate) fn ids_of(&self, sql: &str, one: i64) -> Result<Vec<i64>> {
        Ok(self.con.prepare(sql)?.query_map([one], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn ids(&self, sql: &str) -> Result<Vec<i64>> {
        Ok(self.con.prepare(sql)?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    /// The first plan is filled from the index once; before that, suggestions only need listing.
    pub fn seeded(&self) -> Result<bool> {
        let used: i64 = self.con.query_row(
            "SELECT (SELECT COUNT(*) FROM decisions)+(SELECT COUNT(*) FROM change_sets)+(SELECT COUNT(*)-1 FROM lines)",
            [],
            |r| r.get(0),
        )?;
        Ok(self.meta("seeded")?.is_some() || used != 0)
    }

    /// Mark what project apps can make again, as the index's suggestion. Your own delete or
    /// keep, on it or on a folder around it, is left alone.
    pub fn mark_regenerable(&self) -> Result<Applied> {
        self.refresh()?;
        let marks: HashSet<i64> = self
            .rows(self.open_line()?)?
            .into_iter()
            .filter(|((_, field), (_, author))| field == "delete" && author == "user")
            .map(|((node, _), _)| node)
            .collect();
        let off: HashSet<i64> = self.ids("SELECT id FROM eff WHERE priv=1 OR ver=1")?.into_iter().collect();
        let mut edits = Vec::new();
        let guard = self.guard()?;
        'next: for id in self.ids("SELECT r.node_id FROM regen r JOIN nodes n ON n.id=r.node_id WHERE n.present=1")? {
            let mut at = Some(id);
            while let Some(i) = at {
                if marks.contains(&i) {
                    continue 'next;
                }
                at = self.parent(i)?;
            }
            if !off.contains(&id) && guard.why(&self.path_of(id)?).is_none() {
                edits.push(edit(id, "delete", Some("1")));
            }
        }
        self.apply("index", "Regenerable project files", &edits)
    }

    /// Every suggested move and delete you have not answered, into what is open, marked as
    /// the index's. A file a project uses is never marked, and one copy of each set of
    /// identical files is always left.
    pub fn apply_suggestions(&self) -> Result<Applied> {
        let (mut edits, folders) = self.suggestions()?;
        edits.extend(folders);
        self.apply("index", "Suggestions from the index", &edits)
    }

    /// What the index would change in the open version, leaving alone what you have answered:
    /// moves and single deletes, then whole repeating folders.
    pub(crate) fn suggestions(&self) -> Result<(Vec<Edit>, Vec<Edit>)> {
        self.refresh()?;
        let off: HashSet<i64> = self.ids("SELECT id FROM eff WHERE priv=1 OR ver=1")?.into_iter().collect();
        let mut mine: HashMap<i64, HashSet<String>> = HashMap::new();
        let mut marks: HashMap<i64, String> = HashMap::new(); // your own delete or keep
        for ((node, field), (value, author)) in self.rows(self.open_line()?)? {
            if author == "user" {
                if field == "delete" {
                    marks.insert(node, value);
                }
                mine.entry(node).or_default().insert(field);
            }
        }
        let mark = |node: i64| -> Result<Option<&String>> {
            let mut at = Some(node);
            while let Some(id) = at {
                if let Some(v) = marks.get(&id) {
                    return Ok(Some(v));
                }
                at = self.parent(id)?;
            }
            Ok(None)
        };
        let answered = |id: &i64| mine.get(id).is_some_and(|f| ["dest", "nomove", "delete"].iter().any(|n| f.contains(*n)));
        let mut open = self.ids("SELECT node_id FROM proposals")?;
        open.retain(|i| !off.contains(i) && !answered(i));
        let mut edits = self.accept_edits(&open)?;

        let used: HashSet<i64> = self.ids("SELECT node_id FROM refs")?.into_iter().collect();
        let mut used_paths = used.iter().map(|&i| self.path_of(i)).collect::<Result<Vec<_>>>()?;
        used_paths.sort();
        let mut remove: BTreeSet<i64> = self
            .ids("SELECT c.node_id FROM candidates c JOIN nodes n ON n.id=c.node_id WHERE n.present=1 AND c.category NOT IN ('duplicate','regen')
                  UNION SELECT r.node_id FROM regen r JOIN nodes n ON n.id=r.node_id WHERE n.present=1")?
            .into_iter()
            .collect();
        let guard = self.guard()?;
        // whole folders and projects that repeat, before single files
        let choice = if crate::rules::Rules::load(self.con)?.on("dup_candidates") {
            self.folder_choice(&|i| Ok(mark(i)?.map(|v| v == "1")))?
        } else {
            Default::default()
        };
        let within = |path: &[u8], folders: &[Vec<u8>]| {
            folders.iter().any(|f| path.strip_prefix(&f[..]).is_some_and(|rest| rest.is_empty() || rest[0] == b'/'))
        };
        // sets of identical files, one at a time, in hash order
        let mut q = self.con.prepare(
            "SELECT n.sample_hash,n.id,n.path,EXISTS(SELECT 1 FROM candidates c WHERE c.node_id=n.id AND c.category='duplicate')
             FROM nodes n WHERE n.present=1 AND n.sample_hash IS NOT NULL ORDER BY n.sample_hash",
        )?;
        let mut rows = q.query([])?;
        let (mut digest, mut set): (String, Vec<(i64, Vec<u8>, bool)>) = (String::new(), Vec::new());
        loop {
            let next = match rows.next()? {
                Some(r) => Some((r.get::<_, String>(0)?, (r.get(1)?, r.get(2)?, r.get(3)?))),
                None => None,
            };
            if next.as_ref().is_none_or(|(d, _)| *d != digest) {
                if set.len() > 1 && set.iter().any(|f| f.2) {
                    // keep: a project's copy, else one nothing else wants gone, with the shortest path
                    let mut best = None;
                    for (id, path, _) in &set {
                        let gone = if within(path, &choice.thrown) {
                            2 // leaving with its folder, whatever is decided here
                        } else {
                            u8::from(remove.contains(id) || mark(*id)?.is_some_and(|v| v == "1"))
                        };
                        let rank = (!used.contains(id), gone, !guard.protects(path), !within(path, &choice.kept),
                            path.len(), path.clone(), *id);
                        if best.as_ref().is_none_or(|b| rank < *b) {
                            best = Some(rank);
                        }
                    }
                    let keeper = best.ok_or("empty set")?.6;
                    if mark(keeper)?.is_none_or(|v| v != "1") {
                        remove.remove(&keeper);
                    }
                    remove.extend(set.iter().map(|f| f.0).filter(|&i| i != keeper));
                }
                set.clear();
            }
            let Some((d, file)) = next else { break };
            digest = d;
            set.push(file);
        }
        let again: HashSet<i64> = self.ids("SELECT node_id FROM regen")?.into_iter().collect();
        for id in remove {
            if used.contains(&id) || off.contains(&id) || mark(id)?.is_some() {
                continue;
            }
            let (path, dir): (Vec<u8>, bool) = self.con.query_row(
                "SELECT path,kind='dir' FROM nodes WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            // a kept copy stays whole, a project is not picked apart, and a thrown folder goes as one
            if !again.contains(&id)
                && (within(&path, &choice.kept) || within(&path, &choice.thrown) || crate::folders::in_package(&path))
            {
                continue;
            }
            if guard.why(&path).is_some() {
                continue;
            }
            let prefix = below(&path).0;
            let at = used_paths.partition_point(|p| *p < prefix);
            if dir && used_paths.get(at).is_some_and(|p| p.starts_with(&prefix)) {
                continue; // a folder holding something a project uses
            }
            edits.push(edit(id, "delete", Some("1")));
        }
        Ok((edits, choice.edits))
    }

    /// Make every suggested delete in what is open your own decision, so it can be applied.
    pub fn confirm_deletes(&self, dry_run: bool) -> Result<Applied> {
        self.refresh()?;
        let mut edits = Vec::new();
        for ((node, field), (value, author)) in self.rows(self.open_line()?)? {
            if field == "delete" && value == "1" && author == "index" {
                let live: Option<i64> = self
                    .con
                    .query_row(
                        "SELECT 1 FROM nodes n JOIN eff e ON e.id=n.id WHERE n.id=?1 AND n.present=1 AND e.dele=1",
                        [node],
                        |r| r.get(0),
                    )
                    .optional()?;
                if live.is_some() {
                    edits.push(edit(node, "delete", Some("1")));
                }
            }
        }
        let label = format!("Confirm suggested deletes ({})", edits.len());
        self.apply_as("user", &label, &edits, &HashMap::new(), dry_run)
    }
}
