//! Sets of identical files. Ranking and grouping happen in temporary tables, so an archive
//! full of copies is not held in memory.
use std::collections::HashSet;

use rusqlite::functions::FunctionFlags;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

use crate::browse::{head, name};
use crate::folders::in_package;
use crate::plan::{below, edit, Edit, Model};
use crate::Result;

fn functions(con: &Connection) -> Result<()> {
    con.create_scalar_function(
        "parent_of",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |c| Ok(head(c.get_raw(0).as_blob()?).to_vec()),
    )?;
    Ok(())
}

impl Model<'_> {
    /// temp.ranked: every set in order. temp.copies: which folders hold each. temp.holds: per
    /// folder. temp.home: the folder a set is listed under, when it shares one with others.
    fn rank_sets(&self, sort: &str, within: bool) -> Result<()> {
        functions(self.con)?;
        // The ranking only depends on the files, the sort and the filter. If it was just built for
        // the same ones, the next page of the same list reuses it (it is dropped on any write).
        // count and sum alone are the same for {1,4} and {2,3}
        let hits: [i64; 5] = if within {
            self.con.query_row("SELECT COUNT(*), COALESCE(SUM(id),0), COALESCE(MIN(id),0), COALESCE(MAX(id),0), COALESCE(SUM((id*id)%1000003),0) FROM temp.hit",
                [], |r| Ok([r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?]))?
        } else {
            [0; 5]
        };
        let key = format!("{sort}|{within}|{hits:?}|{:?}|{}", self.meta("generation")?, self.open_line()?);
        let kept: Option<String> = self
            .con
            .query_row("SELECT k FROM temp.rankkey", [], |r| r.get(0))
            .optional()
            .unwrap_or(None);
        if kept.as_deref() == Some(key.as_str()) {
            return Ok(());
        }
        self.con.execute_batch("CREATE TEMP TABLE IF NOT EXISTS rankkey (k TEXT); DELETE FROM temp.rankkey;")?;
        let only = if within {
            " AND sample_hash IN (SELECT sample_hash FROM nodes WHERE id IN (SELECT id FROM temp.hit))"
        } else {
            ""
        };
        let order = match sort {
            "size" => "size DESC",
            "copies" => "c DESC",
            "name" => "nm",
            _ => "(c-1)*size DESC",
        };
        self.con.execute_batch(&format!(
            "DROP TABLE IF EXISTS temp.ranked; DROP TABLE IF EXISTS temp.copies;
             DROP TABLE IF EXISTS temp.holds; DROP TABLE IF EXISTS temp.home;
             CREATE TEMP TABLE ranked (pos INTEGER PRIMARY KEY, h TEXT UNIQUE, size INTEGER, c INTEGER, nm BLOB);
             INSERT INTO temp.ranked(h,size,c,nm)
               SELECT sample_hash h, size, COUNT(DISTINCT dev||':'||inode) c, MIN(name) nm FROM nodes
               WHERE present=1 AND sample_hash IS NOT NULL{only}
               GROUP BY sample_hash HAVING c>1 ORDER BY {order}, h;
             DELETE FROM temp.ranked WHERE h IN (
               SELECT n.sample_hash FROM nodes n WHERE n.present=1 AND n.sample_hash IN (SELECT h FROM temp.ranked)
                 GROUP BY n.sample_hash
                 HAVING COUNT(*)=SUM(EXISTS(SELECT 1 FROM covered c WHERE c.node_id=n.id)));
             CREATE TEMP TABLE copies AS SELECT sample_hash h, parent_of(path) f, COUNT(*) c FROM nodes
               WHERE present=1 AND sample_hash IN (SELECT h FROM temp.ranked) GROUP BY 1,2;
             CREATE INDEX temp.copies_h ON copies(h);
             CREATE TEMP TABLE holds (f BLOB PRIMARY KEY, sets INTEGER, files INTEGER);
             INSERT INTO temp.holds SELECT f, COUNT(*), SUM(c) FROM temp.copies GROUP BY f;
             CREATE TEMP TABLE home (h TEXT PRIMARY KEY, f BLOB);
             INSERT INTO temp.home SELECT h,f FROM (SELECT c.h, c.f, o.sets,
               ROW_NUMBER() OVER (PARTITION BY c.h ORDER BY o.sets DESC, c.f) r
               FROM temp.copies c JOIN temp.holds o ON o.f=c.f) WHERE r=1 AND sets>1;
             DELETE FROM temp.home WHERE f IN (SELECT f FROM temp.home GROUP BY f HAVING COUNT(*)<2);
             CREATE INDEX temp.home_f ON home(f);"
        ))?;
        self.con.execute("INSERT INTO temp.rankkey VALUES (?1)", [key])?;
        Ok(())
    }

    /// The heading a folder gets: how much is under it and where the copies are.
    fn block(&self, folder: &[u8]) -> Result<Value> {
        let (sets, extra): (i64, i64) = self.con.query_row(
            "SELECT COUNT(*), SUM((r.c-1)*r.size) FROM temp.home m JOIN temp.ranked r ON r.h=m.h WHERE m.f=?1",
            [folder],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let dirs: Vec<(Vec<u8>, i64)> = self
            .con
            .prepare_cached(
                "SELECT o.f,o.files FROM temp.holds o WHERE o.f IN (SELECT c.f FROM temp.home m
                 JOIN temp.copies c ON c.h=m.h WHERE m.f=?1) ORDER BY o.files DESC, o.f",
            )?
            .query_map([folder], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let more = dirs.len().saturating_sub(12);
        let dirs: Vec<Value> =
            dirs.into_iter().take(12).map(|(f, n)| json!({ "path": name(&f), "files": n })).collect();
        Ok(json!({ "sets": sets, "extra": extra, "path": name(folder), "dirs": dirs, "more": more }))
    }

    /// Groups of identical files. A filter keeps the groups with any matching copy. A folder
    /// holding copies from several groups lists those groups together.
    pub fn duplicates(&self, offset: usize, sort: &str, within: bool) -> Result<Value> {
        self.rank_sets(sort, within)?;
        let (total, extra): (i64, i64) = self.con.query_row(
            "SELECT COUNT(*), COALESCE(SUM((c-1)*size),0) FROM temp.ranked",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let page: Vec<(String, i64, i64, Option<Vec<u8>>)> = self
            .con
            .prepare(
                "SELECT r.h,r.size,r.c,m.f FROM temp.ranked r LEFT JOIN temp.home m ON m.h=r.h
                 LEFT JOIN (SELECT m.f, MIN(r.pos) first FROM temp.home m JOIN temp.ranked r ON r.h=m.h
                   GROUP BY m.f) b ON b.f=m.f
                 ORDER BY m.f IS NULL, b.first, r.pos LIMIT 100 OFFSET ?1",
            )?
            .query_map([offset as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut files = self.con.prepare(
            "SELECT n.id,n.path,n.name,e.dele,n.born,EXISTS(SELECT 1 FROM refs WHERE node_id=n.id)
             FROM nodes n JOIN eff e ON e.id=n.id WHERE n.sample_hash=?1 AND n.present=1 ORDER BY n.path LIMIT 50",
        )?;
        let mut groups = Vec::new();
        for (digest, size, copies, folder) in page {
            let listed: Vec<Value> = files
                .query_map([&digest], |r| {
                    Ok(json!({ "id": r.get::<_, i64>(0)?, "path": name(&r.get::<_, Vec<u8>>(1)?),
                        "name": name(&r.get::<_, Vec<u8>>(2)?), "delete": r.get::<_, bool>(3)?,
                        "born": r.get::<_, Option<f64>>(4)?, "used": r.get::<_, bool>(5)? }))
                })?
                .collect::<rusqlite::Result<_>>()?;
            let (count, left, proven): (i64, i64, bool) = self.con.query_row(
                "SELECT COUNT(*), SUM(e.dele=0), COUNT(DISTINCT full_hash)=1 AND COUNT(full_hash)=COUNT(*)
                 FROM nodes n JOIN eff e ON e.id=n.id WHERE n.sample_hash=?1 AND n.present=1",
                [&digest],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            let folder = folder.map(|f| self.block(&f)).transpose()?;
            groups.push(json!({ "size": size, "extra": (copies - 1) * size, "count": count, "left": left,
                "verified": proven, "folder": folder, "files": listed }));
        }
        Ok(json!({ "total": total, "extra": extra, "groups": groups }))
    }

    /// Duplicate sets not yet proven: one file's set, those with a copy in a folder, or those
    /// with a copy marked for deletion.
    pub fn sets_to_verify(&self, node: Option<i64>, folder: Option<&[u8]>, marked: bool) -> Result<Vec<String>> {
        let (clause, args): (&str, Vec<rusqlite::types::Value>) = if let Some(id) = node {
            ("n.id=?1", vec![id.into()])
        } else if let Some(f) = folder {
            if f.is_empty() {
                ("1", vec![])
            } else {
                let (low, high) = below(f);
                ("n.path>=?1 AND n.path<?2", vec![low.into(), high.into()])
            }
        } else if marked {
            ("n.id IN (SELECT id FROM eff WHERE dele=1 AND isdir=0)", vec![])
        } else {
            return Err("Choose what to verify".into());
        };
        let mut q = self.con.prepare(&format!(
            "SELECT sample_hash FROM nodes WHERE present=1 AND sample_hash IN (SELECT n.sample_hash
             FROM nodes n WHERE n.present=1 AND {clause}) GROUP BY sample_hash
             HAVING COUNT(DISTINCT dev||':'||inode)>1 AND COUNT(full_hash)<COUNT(*)"
        ))?;
        let rows = q.query_map(rusqlite::params_from_iter(args), |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Under one heading, keep the copies in one folder and mark the rest for Trash. Groups
    /// with no copy there are left alone, and so are files a project uses.
    pub fn keep_folder(&self, block: &[u8], keep: &[u8], sort: &str, within: bool) -> Result<(Vec<Edit>, usize)> {
        let guard = self.guard()?;
        let mut left = 0;
        self.rank_sets(sort, within)?;
        let mut q = self.con.prepare(
            "SELECT n.id,n.path,EXISTS(SELECT 1 FROM refs WHERE node_id=n.id) FROM temp.home m
             JOIN nodes n ON n.sample_hash=m.h AND n.present=1
             WHERE m.f=?1 AND EXISTS(SELECT 1 FROM temp.copies c WHERE c.h=m.h AND c.f=?2)",
        )?;
        let mut rows = q.query(params![block, keep])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            let here = head(&r.get::<_, Vec<u8>>(1)?) == keep;
            let path = r.get::<_, Vec<u8>>(1)?;
            if !here && guard.why(&path).is_some() {
                left += 1;
            } else if here || !(r.get::<_, bool>(2)? || in_package(&path)) {
                out.push(edit(r.get(0)?, "delete", Some(if here { "0" } else { "1" })));
            }
        }
        Ok((out, left))
    }

    /// Keep this copy and mark the other identical files, except any a project uses.
    pub fn keep_only(&self, node: i64) -> Result<(Vec<Edit>, usize)> {
        let guard = self.guard()?;
        let digest: Option<String> = self
            .con
            .query_row("SELECT sample_hash FROM nodes WHERE id=?1 AND present=1", [node], |r| r.get(0))
            .optional()?
            .flatten();
        let digest = digest.ok_or("No identical copies known")?;
        // a file inside a project package is never taken out of it
        let found: Vec<(i64, Vec<u8>)> = self
            .con
            .prepare(
                "SELECT id,path FROM nodes WHERE sample_hash=?1 AND present=1 AND (id=?2
                 OR id NOT IN (SELECT node_id FROM refs))",
            )?
            .query_map(params![digest, node], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut left = 0;
        let ids: HashSet<i64> = found
            .into_iter()
            .filter(|(i, p)| {
                if *i == node {
                    return true;
                }
                let held = guard.why(p).is_some();
                left += usize::from(held);
                !held && !in_package(p)
            })
            .map(|f| f.0)
            .collect();
        Ok((ids.into_iter().map(|i| edit(i, "delete", Some(if i == node { "0" } else { "1" }))).collect(), left))
    }
}
