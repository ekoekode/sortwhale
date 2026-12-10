//! One answer to "may a bulk action or a suggestion mark this for Trash?", and the protected
//! folders. Marking one item by hand is not a bulk action.
use std::collections::HashSet;

use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};

use crate::browse::name;
use crate::plan::{below, edit, Applied, Model};
use crate::projects::parent;
use crate::Result;

/// Is `path` this folder or something under one of these?
fn under(path: &[u8], folders: &[Vec<u8>]) -> bool {
    folders.iter().any(|f| path.strip_prefix(&f[..]).is_some_and(|rest| rest.is_empty() || rest[0] == b'/' || f.is_empty()))
}

/// What is held back, read once for a whole bulk action.
pub struct Guard {
    pub protected: Vec<Vec<u8>>,
    /// private, verified or marked Keep by you
    held: Vec<Vec<u8>>,
    exact: HashSet<Vec<u8>>,
}

impl Guard {
    /// Why this must be left alone, or None. A folder is also held by anything held inside it.
    pub fn why(&self, path: &[u8]) -> Option<&'static str> {
        let mut up = path;
        while !up.is_empty() {
            if self.exact.contains(up) {
                return Some("private, verified or marked Keep");
            }
            up = parent(up);
        }
        if under(path, &self.protected) {
            return Some("in a protected folder");
        }
        let inside = [path, b"/"].concat();
        let has = |list: &[Vec<u8>]| list.get(list.partition_point(|p| *p < inside)).is_some_and(|p| p.starts_with(&inside));
        if has(&self.protected) {
            return Some("holds a protected folder");
        }
        has(&self.held).then_some("holds something private, verified or marked Keep")
    }

    pub fn protects(&self, path: &[u8]) -> bool {
        under(path, &self.protected)
    }
}

impl Model<'_> {
    fn paths(&self, sql: &str, args: impl rusqlite::Params) -> Result<Vec<Vec<u8>>> {
        let mut q = self.con.prepare(sql)?;
        let rows = q.query_map(args, |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn protected_paths(&self) -> Result<Vec<Vec<u8>>> {
        self.paths("SELECT n.path FROM protected p CROSS JOIN nodes n ON n.id=p.node_id WHERE n.present=1 ORDER BY n.path", [])
    }

    pub fn guard(&self) -> Result<Guard> {
        let line = self.open_line()?;
        let held = self.paths(
            "SELECT n.path FROM eff e JOIN nodes n ON n.id=e.id WHERE e.priv=1 OR e.ver=1
             UNION SELECT n.path FROM decisions d JOIN nodes n ON n.id=d.node_id
               WHERE d.field='delete' AND d.value='0' AND d.author='user' AND d.line IN (?1,?2)
             ORDER BY 1",
            params![line, self.plan_of(line)?],
        )?;
        // a branch can take its plan's Keep away again
        let mut exact = HashSet::new();
        let mut keep = Vec::new();
        for path in held {
            let (id, off): (i64, bool) = self.con.query_row(
                "SELECT n.id, e.priv=1 OR e.ver=1 FROM nodes n JOIN eff e ON e.id=n.id WHERE n.path=?1",
                [&path],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            if off || self.said(line, id, "delete")?.is_some_and(|s| s.0 == "0" && s.1 == "user") {
                exact.insert(path.clone());
                keep.push(path);
            }
        }
        Ok(Guard { protected: self.protected_paths()?, held: keep, exact })
    }

    /// Is this node in a protected folder, or a folder holding one?
    pub fn is_protected(&self, node: i64) -> Result<bool> {
        let protected = self.protected_paths()?;
        if protected.is_empty() {
            return Ok(false);
        }
        let path = self.path_of(node)?;
        let inside = below(&path).0;
        Ok(under(&path, &protected) || protected.iter().any(|p| p.starts_with(&inside)))
    }

    pub fn folder_id(&self, path: &[u8]) -> Result<i64> {
        let found = self
            .con
            .query_row("SELECT id FROM nodes WHERE path=?1 AND present=1 AND kind='dir'", [path], |r| r.get(0))
            .optional()?;
        Ok(found.ok_or("No folder with that path in the index")?)
    }

    /// Protect a folder, or stop protecting it. Suggested deletes already in it are taken back.
    pub fn protect(&self, node: i64, on: bool) -> Result<Applied> {
        self.refresh()?;
        let found: Option<(Vec<u8>, String)> = self
            .con
            .query_row("SELECT path,kind FROM nodes WHERE id=?1 AND present=1", [node], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        let (path, kind) = found.ok_or("No such folder")?;
        if kind != "dir" || path.is_empty() {
            return Err("Choose a folder".into());
        }
        if !on {
            self.con.execute("DELETE FROM protected WHERE node_id=?1", [node])?;
            return Ok(Applied::default());
        }
        self.con.execute("INSERT OR IGNORE INTO protected VALUES (?1)", [node])?;
        let line = self.open_line()?;
        let (low, high) = below(&path);
        let marked: Vec<i64> = self
            .con
            .prepare(
                "SELECT DISTINCT d.node_id FROM decisions d JOIN nodes n ON n.id=d.node_id
                 WHERE d.field='delete' AND d.value='1' AND d.author<>'user' AND d.line IN (?1,?2)
                 AND (n.id=?3 OR (n.path>=?4 AND n.path<?5))",
            )?
            .query_map(params![line, self.plan_of(line)?, node, low, high], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let edits: Vec<_> = marked.into_iter().map(|i| edit(i, "delete", None)).collect();
        self.apply("user", "Protect a folder", &edits)
    }

    pub fn protected_list(&self) -> Result<Value> {
        let mut q = self
            .con
            .prepare("SELECT n.id,n.path FROM protected p JOIN nodes n ON n.id=p.node_id WHERE n.present=1 ORDER BY n.path")?;
        let rows = q.query_map([], |r| Ok(json!({ "id": r.get::<_, i64>(0)?, "path": name(&r.get::<_, Vec<u8>>(1)?) })))?;
        Ok(Value::Array(rows.collect::<rusqlite::Result<_>>()?))
    }

    /// What can be made again and is not yet decided: (node, files, bytes), and how many were
    /// left because something holds them.
    fn spare(&self) -> Result<(Vec<(i64, i64, i64)>, usize)> {
        let guard = self.guard()?;
        let used = self.paths("SELECT DISTINCT n.path FROM refs r CROSS JOIN nodes n ON n.id=r.node_id ORDER BY n.path", [])?;
        let decided: HashSet<i64> = self
            .rows(self.open_line()?)?
            .into_iter()
            .filter(|((_, field), (value, author))| field == "delete" && (author == "user" || value == "1"))
            .map(|((node, _), _)| node)
            .collect();
        let mut found: Vec<(i64, Vec<u8>, bool, i64)> = Vec::new();
        let mut q = self.con.prepare(
            "SELECT n.id,n.path,n.kind='dir',n.size,e.dele FROM nodes n JOIN eff e ON e.id=n.id WHERE n.present=1
             AND (n.id IN (SELECT node_id FROM regen) OR n.id IN (SELECT node_id FROM candidates WHERE category='cache'))
             ORDER BY n.path",
        )?;
        let mut rows = q.query([])?;
        while let Some(r) = rows.next()? {
            if !r.get::<_, bool>(4)? {
                found.push((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?));
            }
        }
        let folders: HashSet<&[u8]> = found.iter().filter(|f| f.2).map(|f| &f.1[..]).collect();
        let (mut out, mut left) = (Vec::new(), 0);
        for (id, path, dir, size) in &found {
            let mut up = parent(path);
            while !up.is_empty() && !folders.contains(up) {
                up = parent(up);
            }
            if !up.is_empty() {
                continue; // goes with its folder
            }
            let inside = below(path).0;
            let in_use = used.binary_search(path).is_ok()
                || (*dir && used.get(used.partition_point(|p| *p < inside)).is_some_and(|p| p.starts_with(&inside)));
            if decided.contains(id) || in_use || guard.why(path).is_some() {
                left += 1;
                continue;
            }
            let (files, bytes) = if *dir {
                let (low, high) = below(path);
                self.con.query_row(
                    "SELECT COUNT(*), COALESCE(SUM(size),0) FROM nodes WHERE path>=?1 AND path<?2 AND present=1 AND kind='file'",
                    params![low, high],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?
            } else {
                (1, *size)
            };
            out.push((*id, files, bytes));
        }
        Ok((out, left))
    }

    pub fn spare_summary(&self) -> Result<Value> {
        let (found, left) = self.spare()?;
        Ok(json!({ "files": found.iter().map(|f| f.1).sum::<i64>(), "bytes": found.iter().map(|f| f.2).sum::<i64>(), "left": left }))
    }

    /// Mark everything that can be made again, as your decision, in one undo step.
    pub fn mark_spare(&self) -> Result<Applied> {
        self.refresh()?;
        let (found, left) = self.spare()?;
        let edits: Vec<_> = found.into_iter().map(|f| edit(f.0, "delete", Some("1"))).collect();
        let mut out = self.apply("user", "Mark what can be made again", &edits)?;
        out.locked += left;
        Ok(out)
    }
}
