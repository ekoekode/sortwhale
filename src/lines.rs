//! Plans and branches: make, open, compare, merge, rename and delete them.
use std::collections::{HashMap, HashSet};

use rusqlite::{params, OptionalExtension};

use crate::plan::{below, dec, edit, Applied, Edit, Key, Model, CLAUDE};
use crate::{db, Result};

pub struct Line {
    pub name: String,
    /// the plan a branch belongs to; None for a plan
    pub plan: Option<String>,
    pub changes: usize,
}

pub struct Change {
    pub node: i64,
    pub path: Vec<u8>,
    pub field: String,
    pub main: Option<String>,
    pub value: Option<String>,
    pub author: String,
    pub conflict: bool,
}

pub struct Difference {
    pub node: i64,
    pub path: Vec<u8>,
    /// where each side puts it; None means deleted
    pub here: Option<Vec<u8>>,
    pub there: Option<Vec<u8>>,
    pub size: i64,
}

struct Kept {
    key: Key,
    value: Option<String>,
    author: String,
    base: Option<String>,
}

impl Model<'_> {
    pub fn id_of(&self, name: &str) -> Result<i64> {
        Ok(self
            .con
            .query_row("SELECT id FROM lines WHERE name=?1", [name], |r| r.get(0))
            .optional()?
            .ok_or("No such plan or branch")?)
    }

    pub fn name_of(&self, line: i64) -> Result<String> {
        Ok(self.con.query_row("SELECT name FROM lines WHERE id=?1", [line], |r| r.get(0))?)
    }

    pub fn current(&self) -> Result<String> {
        self.name_of(self.open_line()?)
    }

    fn is_branch(&self, line: i64) -> Result<bool> {
        Ok(self.plan_of(line)? != line)
    }

    fn new_name(&self, name: &str) -> Result<String> {
        let name = name.trim();
        let mut chars = name.chars();
        let fine = chars.next().is_some_and(|c| c.is_alphanumeric() || c == '_')
            && chars.all(|c| c.is_alphanumeric() || "_ .()-".contains(c))
            && name.chars().count() <= 40;
        if !fine || name.to_lowercase().starts_with(CLAUDE) || name.eq_ignore_ascii_case("original") {
            return Err("Use up to 40 letters, numbers, spaces, dots or dashes (not “claude” or “Original”)".into());
        }
        if self.list()?.iter().any(|l| l.name.to_lowercase() == name.to_lowercase()) {
            return Err("That name is taken".into());
        }
        Ok(name.to_string())
    }

    /// A new branch of the plan you are in.
    pub fn create_branch(&self, name: &str) -> Result<String> {
        let name = self.new_name(name)?;
        let plan = self.plan_of(self.open_line()?)?;
        self.con.execute("INSERT INTO lines(name,parent,created) VALUES (?1,?2,?3)", params![name, plan, db::now()])?;
        Ok(name)
    }

    /// A new plan, copied from a plan or branch; None starts from the original files.
    pub fn create_plan(&self, name: &str, source: Option<&str>) -> Result<String> {
        let name = self.new_name(name)?;
        let from = match source {
            Some(s) => self.id_of(s)?,
            None => self.open_line()?,
        };
        let rows = self.rows(from)?;
        let t = self.con.unchecked_transaction()?;
        t.execute("INSERT INTO lines(name,created) VALUES (?1,?2)", params![name, db::now()])?;
        let id = t.last_insert_rowid();
        for ((node, field), (value, author)) in rows {
            if source.is_some() || field == "private" {
                t.execute("INSERT INTO decisions VALUES (?1,?2,?3,?4,?5,NULL)", params![id, node, field, value, author])?;
            }
        }
        t.commit()?;
        Ok(name)
    }

    pub fn switch(&self, name: &str) -> Result<()> {
        self.refresh()?;
        self.open_id(self.id_of(name)?)
    }

    /// What a branch holds that differs from its plan.
    fn kept(&self, line: i64) -> Result<Vec<Kept>> {
        if !self.is_branch(line)? {
            return Ok(Vec::new());
        }
        let mut q = self
            .con
            .prepare("SELECT node_id,field,value,author,base FROM decisions WHERE line=?1 ORDER BY node_id,field")?;
        let rows = q.query_map([line], |r| {
            Ok(Kept {
                key: (r.get(0)?, r.get(1)?),
                value: r.get(2)?,
                author: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                base: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The plan changed this since the branch did, or you have locked it against Claude.
    fn conflicting(&self, plan: i64, item: &Kept) -> Result<bool> {
        let now = self.said(plan, item.key.0, &item.key.1)?.map(|s| s.0);
        if now != item.value && now != item.base {
            return Ok(true);
        }
        Ok(item.author == CLAUDE && self.locked_on(plan, item.key.0, &item.key.1)?)
    }

    pub fn claude_branch(&self) -> Result<String> {
        let plan = self.plan_of(self.open_line()?)?;
        let have: Option<String> = self
            .con
            .query_row("SELECT name FROM lines WHERE parent=?1 AND name LIKE 'claude%'", [plan], |r| r.get(0))
            .optional()?;
        match have {
            Some(name) => Ok(name),
            None if self.id_of(CLAUDE).is_err() => Ok(CLAUDE.into()),
            None => {
                // the plan's number keeps two long plan names from sharing one branch
                let label: String = self.name_of(plan)?.chars().take(26).collect();
                Ok(format!("{CLAUDE} {label} #{plan}"))
            }
        }
    }

    /// Put Claude's edits on its branch. Returns how many changed what is queued.
    pub(crate) fn queue(&self, edits: &[Edit]) -> Result<usize> {
        let name = self.claude_branch()?;
        let plan = self.plan_of(self.open_line()?)?;
        let t = self.con.unchecked_transaction()?;
        t.execute("INSERT OR IGNORE INTO lines(name,parent,created) VALUES (?1,?2,?3)", params![name, plan, db::now()])?;
        let line = self.id_of(&name)?;
        let mut changed = 0;
        for e in edits {
            let kept: Option<(Option<String>, Option<String>)> = t
                .query_row(
                    "SELECT value,base FROM decisions WHERE line=?1 AND node_id=?2 AND field=?3",
                    params![line, e.node, e.field],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let (now, base) = match kept {
                Some(have) => have,
                None => {
                    let said = self.said(plan, e.node, &e.field)?.map(|s| s.0);
                    (said.clone(), said)
                }
            };
            changed += usize::from(e.value != now);
            if e.value == base {
                self.forget(line, e.node, &e.field)?;
            } else {
                t.execute(
                    "INSERT OR REPLACE INTO decisions VALUES (?1,?2,?3,?4,?5,?6)",
                    params![line, e.node, e.field, e.value, CLAUDE, base],
                )?;
            }
        }
        t.commit()?;
        Ok(changed)
    }

    /// Bring a branch's edits into its plan as one change you can undo, and open that plan.
    /// Conflicts stay on the branch unless `take`. Returns (what was applied, conflicts).
    pub fn merge(&self, name: &str, ids: Option<&HashSet<i64>>, take: bool) -> Result<(Applied, usize)> {
        let line = self.id_of(name)?;
        if !self.is_branch(line)? {
            return Err("Choose a branch to merge".into());
        }
        let plan = self.plan_of(line)?;
        self.refresh()?;
        self.open_id(plan)?;
        let (mut edits, mut done, mut conflicts) = (Vec::new(), Vec::new(), 0);
        let mut suggested: HashMap<Key, String> = HashMap::new();
        for item in self.kept(line)? {
            if ids.is_some_and(|i| !i.contains(&item.key.0)) {
                continue;
            }
            let new = item.value.clone().map(|v| (v, item.author.clone()));
            if self.said(plan, item.key.0, &item.key.1)? != new {
                if !take && self.conflicting(plan, &item)? {
                    conflicts += 1;
                    continue;
                }
                edits.push(edit(item.key.0, &item.key.1, item.value.as_deref()));
                if item.author == "index" {
                    suggested.insert(item.key.clone(), item.author.clone());
                }
            }
            done.push(item.key);
        }
        let out = self.apply_as("user", &format!("Merge {name}"), &edits, &suggested, false)?;
        for (node, field) in done {
            self.forget(line, node, &field)?;
        }
        Ok((out, conflicts))
    }

    /// Throw away a branch's edits (all, or those on some items). Returns how many.
    pub fn discard(&self, name: &str, ids: Option<&HashSet<i64>>) -> Result<usize> {
        let line = self.id_of(name)?;
        if line == self.open_line()? {
            return Err("Switch to another branch first".into());
        }
        let mut gone = 0;
        for item in self.kept(line)? {
            if ids.is_none_or(|i| i.contains(&item.key.0)) {
                gone += self.forget(line, item.key.0, &item.key.1)?;
            }
        }
        Ok(gone)
    }

    pub fn rename_line(&self, name: &str, to: &str) -> Result<String> {
        let line = self.id_of(name)?;
        if to.trim() == name {
            return Ok(name.into());
        }
        let to = self.new_name(to)?;
        self.con.execute("UPDATE lines SET name=?1 WHERE id=?2", params![to, line])?;
        Ok(to)
    }

    /// Delete a branch, or a plan with its branches. One plan always remains.
    pub fn delete_line(&self, name: &str) -> Result<()> {
        let line = self.id_of(name)?;
        let plan = self.plan_of(line)?;
        let other: Option<i64> =
            self.con.query_row("SELECT MIN(id) FROM lines WHERE parent IS NULL AND id<>?1", [line], |r| r.get(0))?;
        if plan == line && other.is_none() {
            return Err("This is your only plan".into());
        }
        let gone: Vec<i64> = self
            .con
            .prepare("SELECT id FROM lines WHERE id=?1 OR parent=?1")?
            .query_map([line], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        if gone.contains(&self.open_line()?) {
            self.refresh()?;
            self.open_id(if plan == line { other.ok_or("This is your only plan")? } else { plan })?;
        }
        let t = self.con.unchecked_transaction()?;
        for id in gone {
            // the undo history of a deleted line is of no use
            for sql in [
                "DELETE FROM changes WHERE set_id IN (SELECT id FROM change_sets WHERE line=?1)",
                "DELETE FROM change_sets WHERE line=?1",
                "DELETE FROM decisions WHERE line=?1",
                "DELETE FROM lines WHERE id=?1",
            ] {
                t.execute(sql, [id])?;
            }
        }
        t.commit()?;
        Ok(())
    }

    /// Plans in the order they were made, each followed by its branches.
    pub fn list(&self) -> Result<Vec<Line>> {
        let mut q = self.con.prepare(
            "SELECT l.name,p.name,(SELECT COUNT(*) FROM decisions d WHERE d.line=l.id AND l.parent IS NOT NULL)
             FROM lines l LEFT JOIN lines p ON p.id=l.parent ORDER BY COALESCE(l.parent,l.id),l.parent IS NOT NULL,l.id",
        )?;
        let rows = q.query_map([], |r| {
            Ok(Line { name: r.get(0)?, plan: r.get(1)?, changes: r.get::<_, i64>(2)? as usize })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// A branch's edits next to what its plan says, for review before merging.
    pub fn branch_changes(&self, name: &str, limit: usize) -> Result<Vec<Change>> {
        let line = self.id_of(name)?;
        let plan = self.plan_of(line)?;
        let mut out = Vec::new();
        for item in self.kept(line)?.into_iter().take(limit) {
            let path = self.con.query_row("SELECT path FROM nodes WHERE id=?1", [item.key.0], |r| r.get(0))?;
            let show = |v: Option<String>| match v {
                Some(v) if item.key.1 == "dest" => Some(String::from_utf8_lossy(&dec(&v)).into_owned()),
                other => other,
            };
            out.push(Change {
                node: item.key.0,
                path,
                main: show(self.said(plan, item.key.0, &item.key.1)?.map(|s| s.0)),
                conflict: self.conflicting(plan, &item)?,
                value: show(item.value.clone()),
                author: item.author.clone(),
                field: item.key.1.clone(),
            });
        }
        out.sort_by(|a, b| (!a.conflict, &a.path).cmp(&(!b.conflict, &b.path)));
        Ok(out)
    }

    /// Files two lines would treat differently. Changes nothing. With `original`, also the
    /// files either one changes from where they are now.
    pub fn compare(&self, base: &str, other: &str, original: bool) -> Result<Vec<Difference>> {
        let sides = [self.rows(self.id_of(base)?)?, self.rows(self.id_of(other)?)?];
        let value = |side: usize, node: i64, field: &str| sides[side].get(&(node, field.to_string())).map(|s| &s.0);
        let mut touched = HashSet::new();
        for key in sides[0].keys().chain(sides[1].keys()) {
            if (key.1 == "dest" || key.1 == "delete") && (original || value(0, key.0, &key.1) != value(1, key.0, &key.1)) {
                touched.insert(key.0);
            }
        }
        let mut files = HashSet::new();
        for node in touched {
            let (path, dir): (Vec<u8>, bool) = self.con.query_row(
                "SELECT path,kind='dir' FROM nodes WHERE id=?1",
                [node],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            if !dir {
                files.insert(node);
                continue;
            }
            let (low, high) = if path.is_empty() { (Vec::new(), vec![0xff; 8]) } else { below(&path) };
            let mut q = self
                .con
                .prepare_cached("SELECT id FROM nodes WHERE path>=?1 AND path<?2 AND kind!='dir' AND present=1")?;
            for id in q.query_map(params![low, high], |r| r.get(0))? {
                files.insert(id?);
            }
        }
        // (planned path, deleted) of a node on one side, from the top down
        type Cache = HashMap<i64, (Vec<u8>, bool)>;
        let mut caches: [Cache; 2] = Default::default();
        let mut state = |side: usize, node: i64| -> Result<(Vec<u8>, bool)> {
            let mut chain = Vec::new();
            let mut at = Some(node);
            while let Some(id) = at.filter(|i| !caches[side].contains_key(i)) {
                chain.push(id);
                at = self.parent(id)?;
            }
            for id in chain.into_iter().rev() {
                let (up, name): (Option<i64>, Vec<u8>) = self.con.query_row(
                    "SELECT parent_id,name FROM nodes WHERE id=?1",
                    [id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?;
                let found = match up {
                    None => (Vec::new(), false),
                    Some(up) => {
                        let (above, gone) = caches[side][&up].clone();
                        let path = match value(side, id, "dest") {
                            Some(d) => dec(d),
                            None if above.is_empty() => name,
                            None => [&above[..], b"/", &name[..]].concat(),
                        };
                        (path, value(side, id, "delete").map_or(gone, |m| m == "1"))
                    }
                };
                caches[side].insert(id, found);
            }
            Ok(caches[side][&node].clone())
        };
        let mut out = Vec::new();
        for node in files {
            let (a, b) = (state(0, node)?, state(1, node)?);
            let (path, size): (Vec<u8>, i64) = self.con.query_row(
                "SELECT path,size FROM nodes WHERE id=?1",
                [node],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            if a != b || (original && a != (path.clone(), false)) {
                let shown = |s: (Vec<u8>, bool)| (!s.1).then_some(s.0);
                out.push(Difference { node, path, here: shown(a), there: shown(b), size });
            }
        }
        out.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(out)
    }
}
