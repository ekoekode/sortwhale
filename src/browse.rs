//! What the screens read: folders, items, deletes, the Trash, and where data goes.
//! Everything returns the JSON the web page expects.
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashMap, HashSet};

use rusqlite::types::Value as Sql;
use rusqlite::{params, params_from_iter, OptionalExtension, Row};
use serde_json::{json, Map, Value};

use crate::plan::{below, dec, Model};
use crate::{db, Result};

/// Bytes that are not UTF-8 are carried as private-use characters, so a path survives
/// the trip to the page and back.
const ODD: u32 = 0x10FE00;

pub fn name(raw: &[u8]) -> String {
    let mut out = String::new();
    for chunk in raw.utf8_chunks() {
        out.push_str(chunk.valid());
        out.extend(chunk.invalid().iter().filter_map(|&b| char::from_u32(ODD + u32::from(b))));
    }
    out
}

pub fn raw(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for c in text.chars() {
        match u32::from(c).checked_sub(ODD) {
            Some(b @ 0..=255) => out.push(b as u8),
            _ => out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
        }
    }
    out
}

pub(crate) fn last(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or("")
}

pub(crate) fn head(path: &[u8]) -> &[u8] {
    path.iter().rposition(|&c| c == b'/').map_or(b"", |i| &path[..i])
}

/// Only the flags that are set.
fn flags(names: &[&str], values: &[i64]) -> Value {
    Value::Object(
        names.iter().zip(values).filter(|(_, &v)| v != 0).map(|(n, &v)| (n.to_string(), v.into())).collect::<Map<_, _>>(),
    )
}

pub(crate) const FILE_FLAGS: [&str; 7] =
    ["moved", "deleted", "duplicate", "candidate", "verified", "private", "conflict"];

/// A file row's flags, from moved, dele, cats, ver, priv, conflict starting at `at`.
pub(crate) fn file_flags(r: &Row, at: usize) -> rusqlite::Result<Value> {
    let cats: String = r.get(at)?;
    let get = |i: usize| r.get::<_, i64>(at + i);
    Ok(flags(
        &FILE_FLAGS,
        &[get(1)?, get(2)?, cats.contains("duplicate").into(), (!cats.is_empty()).into(), get(3)?, get(4)?, get(5)?],
    ))
}

const FOLDER: &str = "id,path,name,size,n,mtime,moved,deleted,duplicate,candidate,verified,private,conflict,dsize";
const FOLDER_FLAGS: [&str; 8] =
    ["moved", "deleted", "duplicate", "candidate", "verified", "private", "conflict", "dsize"];
const MOST: [usize; 6] = [300, 40, 16, 10, 8, 6]; // children shown at each level

struct Listing<'a> {
    side: bool,
    depth: usize,
    left: usize,
    model: &'a Model<'a>,
}

impl Listing<'_> {
    fn folder(&self, r: &Row) -> Result<(i64, Value)> {
        let id: i64 = r.get(0)?;
        let column = if self.side { "pdir" } else { "cdir" };
        let ids: Vec<i64> = self
            .model
            .con
            .prepare_cached(&format!("SELECT id FROM eff WHERE {column}=?1 AND isdir=1 LIMIT 50"))?
            .query_map([id], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let born = match ids[..] {
            [one] => self.model.born(one)?,
            _ => None,
        };
        let mut counts = [0i64; 8];
        for (i, c) in counts.iter_mut().enumerate() {
            *c = r.get(6 + i)?;
        }
        let entry = json!({
            "born": born, "path": name(&r.get::<_, Vec<u8>>(1)?), "name": name(&r.get::<_, Vec<u8>>(2)?),
            "kind": "dir", "size": r.get::<_, i64>(3)?, "count": r.get::<_, i64>(4)?,
            "mtime": r.get::<_, f64>(5)?, "ids": ids, "flags": flags(&FOLDER_FLAGS, &counts),
        });
        Ok((id, entry))
    }

    fn expand(&mut self, entry: &mut Value, folder: i64, level: usize, needle: &str, sort: &str) -> Result<()> {
        let con = self.model.con;
        let limit = MOST[level].min(self.left);
        let (column, lname) = if self.side { ("pdir", "lname") } else { ("cdir", "clname") };
        let order = match sort {
            "name" => "lname",
            "count" => "n DESC",
            "mtime" | "born" => "mtime DESC",
            _ => "size DESC",
        };
        let file_order = match sort {
            "name" => format!("e.{lname}"),
            "mtime" => "e.mtime DESC".into(),
            "born" => "n.born DESC".into(),
            _ => "e.size DESC".into(),
        };
        let visible = if self.side { " AND n>0" } else { "" };
        let needle = needle.to_lowercase().into_bytes(); // empty is found everywhere
        let find = |c: &str| if needle.is_empty() { "?2 IS ?2".to_string() } else { format!("instr({c},?2)>0") };
        let mut kids: Vec<(Option<i64>, Value)> = Vec::new();
        {
            let mut q = con.prepare_cached(&format!(
                "SELECT {FOLDER} FROM vd WHERE parent=?1{visible} AND {} ORDER BY {order} LIMIT ?3",
                find("lname")
            ))?;
            let mut rows = q.query(params![folder, needle, limit as i64])?;
            while let Some(r) = rows.next()? {
                let (id, v) = self.folder(r)?;
                kids.push((Some(id), v));
            }
            let mut q = con.prepare_cached(&format!(
                "SELECT e.id,n.path,n.name,e.vpath,e.pname,e.size,e.mtime,n.kind,n.born,
                 e.cats,e.moved,e.dele,e.ver,e.priv,e.conflict
                 FROM eff e JOIN nodes n ON n.id=e.id WHERE e.{column}=?1 AND e.isdir=0 AND {}
                 ORDER BY {file_order} LIMIT ?3",
                find(&format!("e.{lname}"))
            ))?;
            let mut rows = q.query(params![folder, needle, limit as i64])?;
            while let Some(r) = rows.next()? {
                let (path, own) = if self.side { (3, 4) } else { (1, 2) };
                kids.push((None, json!({
                    "path": name(&r.get::<_, Vec<u8>>(path)?), "name": name(&r.get::<_, Vec<u8>>(own)?),
                    "kind": r.get::<_, String>(7)?, "size": r.get::<_, i64>(5)?, "count": 1,
                    "mtime": r.get::<_, f64>(6)?, "born": r.get::<_, Option<f64>>(8)?,
                    "ids": [r.get::<_, i64>(0)?], "flags": file_flags(r, 9)?,
                })));
            }
        }
        let number = |v: &Value, k: &str| v[k].as_f64().unwrap_or(0.0);
        match sort {
            "name" => kids.sort_by_cached_key(|k| k.1["name"].as_str().unwrap_or("").to_lowercase()),
            _ => {
                let key = match sort {
                    "count" => "count",
                    "mtime" => "mtime",
                    "born" => "born",
                    _ => "size",
                };
                kids.sort_by(|a, b| number(&b.1, key).total_cmp(&number(&a.1, key)));
            }
        }
        kids.truncate(limit);
        self.left -= kids.len();
        let total: i64 = con.query_row(
            &format!(
                "SELECT (SELECT COUNT(*) FROM vd WHERE parent=?1{visible} AND {}) +
                 (SELECT COUNT(*) FROM eff e WHERE e.{column}=?1 AND e.isdir=0 AND {})",
                find("lname"),
                find(&format!("e.{lname}"))
            ),
            params![folder, needle],
            |r| r.get(0),
        )?;
        let hidden = total - kids.len() as i64;
        if level + 1 < self.depth {
            for (id, child) in kids.iter_mut() {
                if let (Some(id), true) = (*id, self.left > 0) {
                    self.expand(child, id, level + 1, "", "size")?;
                }
            }
        }
        entry["children"] = kids.into_iter().map(|k| k.1).collect();
        entry["hidden"] = hidden.into();
        Ok(())
    }
}

/// `limit` is how many files are named; the totals always cover everything.
const LIST: usize = 500;

impl Model<'_> {
    pub(crate) fn born(&self, node: i64) -> Result<Option<f64>> {
        Ok(self
            .con
            .prepare_cached("SELECT born FROM nodes WHERE id=?1")?
            .query_row([node], |r| r.get(0))
            .optional()?
            .flatten())
    }

    /// A folder and `depth` levels inside it, largest first.
    pub fn listing(&self, side: &str, path: &[u8], depth: usize, needle: &str, sort: &str) -> Result<Value> {
        let planned = side == "planned";
        let mut listing = Listing { side: planned, depth: depth.clamp(1, 6), left: 3000, model: self };
        let sql = format!("SELECT {FOLDER} FROM vd WHERE side=?1 AND path=?2");
        let mut q = self.con.prepare_cached(&sql)?;
        let mut rows = q.query(params![planned, path])?;
        let (id, mut out) = match rows.next()? {
            Some(r) => listing.folder(r)?,
            None if path.is_empty() => return Err("Nothing is indexed".into()),
            None => return self.listing(side, b"", depth, needle, sort),
        };
        listing.expand(&mut out, id, 0, needle, sort)?;
        Ok(out)
    }

    pub fn node(&self, id: i64) -> Result<Value> {
        let said = self.of_node(self.open_line()?, id)?;
        let value = |f: &str| said.get(f).map(|s| s.0.clone());
        let locked = said.values().any(|s| s.1 == "user");
        let born = self.born(id)?;
        let found = self
            .con
            .prepare_cached(
                "SELECT n.path,e.vpath,e.size,e.isdir,e.cats,e.dele,e.ver,e.priv,e.mtime
                 FROM nodes n JOIN eff e ON e.id=n.id WHERE n.id=?1",
            )?
            .query_row([id], |r| {
                let cats: String = r.get(4)?;
                Ok(json!({
                    "id": id, "path": name(&r.get::<_, Vec<u8>>(0)?), "planned": name(&r.get::<_, Vec<u8>>(1)?),
                    "size": r.get::<_, i64>(2)?, "kind": if r.get::<_, bool>(3)? { "dir" } else { "file" },
                    "categories": cats.split(',').filter(|c| !c.is_empty()).collect::<Vec<_>>(),
                    "delete": r.get::<_, bool>(5)?, "verified": r.get::<_, bool>(6)?, "private": r.get::<_, bool>(7)?,
                    "score": value("score"), "reason": value("reason"), "note": value("note"),
                    "locked": locked, "born": born, "mtime": r.get::<_, f64>(8)?,
                }))
            })
            .optional()?;
        Ok(found.ok_or("Unknown id")?)
    }

    pub(crate) fn id_list(&self, sql: &str, args: &[Sql]) -> Result<Vec<i64>> {
        Ok(self.con.prepare(sql)?.query_map(params_from_iter(args), |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn count(&self, sql: &str, args: &[Sql]) -> Result<i64> {
        Ok(self.con.query_row(sql, params_from_iter(args), |r| r.get(0))?)
    }

    /// `within` limits any of these to what a filter put in temp.hit.
    /// Every row of the Deletes list, not just the first page. temp.hit must be filled.
    pub(crate) fn listed_deletes(&self, category: &str, marked: bool, min_score: i64) -> Result<Vec<i64>> {
        let mut clause = "isdir=0 AND (dele=1 OR cats!='' OR score IS NOT NULL) AND id IN (SELECT id FROM temp.hit)".to_string();
        let mut args = Vec::new();
        if !category.is_empty() {
            clause += " AND instr(','||cats||',', ?)>0";
            args.push(Sql::Text(format!(",{category},")));
        }
        if marked {
            clause += " AND dele=1";
        }
        if min_score != 0 {
            clause += " AND score>=?";
            args.push(Sql::Integer(min_score));
        }
        self.id_list(&format!("SELECT id FROM eff WHERE {clause}"), &args)
    }

    pub fn deletions(&self, category: &str, marked: bool, min_score: i64, sort: &str, within: bool) -> Result<Value> {
        let mut clause = "isdir=0 AND (dele=1 OR cats!='' OR score IS NOT NULL)".to_string();
        let mut args = Vec::new();
        if within {
            clause += " AND id IN (SELECT id FROM temp.hit)";
        }
        if !category.is_empty() {
            clause += " AND instr(','||cats||',', ?)>0";
            args.push(Sql::Text(format!(",{category},")));
        }
        if marked {
            clause += " AND dele=1";
        }
        if min_score != 0 {
            clause += " AND score>=?";
            args.push(Sql::Integer(min_score));
        }
        let total = self.count(&format!("SELECT COUNT(*) FROM eff WHERE {clause}"), &args)?;
        let born = "(SELECT born FROM nodes WHERE nodes.id=eff.id)";
        let order = match sort {
            "created" => format!("{born} DESC"),
            "created_old" => format!("{born} IS NULL, {born}"),
            "score" => "score DESC, size DESC".into(),
            "name" => "clname".into(),
            "newest" => "mtime DESC".into(),
            "oldest" => "mtime".into(),
            "smallest" => "size".into(),
            _ => "size DESC".into(),
        };
        let ids = self.id_list(&format!("SELECT id FROM eff WHERE {clause} ORDER BY {order} LIMIT {LIST}"), &args)?;
        let rows = ids.into_iter().map(|i| self.node(i)).collect::<Result<Vec<_>>>()?;
        Ok(json!({ "total": total, "rows": rows }))
    }

    pub fn collisions(&self, within: bool) -> Result<Value> {
        let only = if within { " AND id IN (SELECT id FROM temp.hit)" } else { "" };
        let slots: Vec<(i64, Vec<u8>)> = self
            .con
            .prepare(&format!("SELECT DISTINCT pdir,lname FROM eff WHERE conflict=1{only} ORDER BY lname LIMIT 200"))?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut out = Vec::new();
        for (folder, slot) in slots {
            let ids: Vec<i64> = self
                .con
                .prepare_cached("SELECT id FROM eff WHERE pdir=?1 AND lname=?2 AND isdir=0 LIMIT 20")?
                .query_map(params![folder, slot], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            out.push(Value::Array(ids.into_iter().map(|i| self.node(i)).collect::<Result<_>>()?));
        }
        Ok(Value::Array(out))
    }

    /// One folder of the delete pile, by original location (as the Trash will keep it).
    pub fn pile(&self, path: &[u8]) -> Result<Value> {
        let found: Option<(i64, i64, i64)> = self
            .con
            .query_row("SELECT id,deleted,dsize FROM vd WHERE side=0 AND path=?1", [path], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .optional()?;
        let Some((folder, count, size)) = found else {
            return Ok(json!({ "count": 0, "size": 0, "children": [], "hidden": 0 }));
        };
        let mut children: Vec<Value> = self
            .con
            .prepare("SELECT path,name,deleted,dsize FROM vd WHERE parent=?1 AND deleted>0 ORDER BY dsize DESC LIMIT 300")?
            .query_map([folder], |r| {
                Ok(json!({ "path": name(&r.get::<_, Vec<u8>>(0)?), "name": name(&r.get::<_, Vec<u8>>(1)?),
                    "dir": true, "count": r.get::<_, i64>(2)?, "size": r.get::<_, i64>(3)? }))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut q = self.con.prepare(
            "SELECT n.path,n.name,e.id,e.size,n.born FROM eff e JOIN nodes n ON n.id=e.id
             WHERE e.cdir=?1 AND e.isdir=0 AND e.dele=1 ORDER BY e.size DESC LIMIT 300",
        )?;
        for row in q.query_map([folder], |r| {
            Ok(json!({ "path": name(&r.get::<_, Vec<u8>>(0)?), "name": name(&r.get::<_, Vec<u8>>(1)?),
                "dir": false, "id": r.get::<_, i64>(2)?, "count": 1, "size": r.get::<_, i64>(3)?,
                "born": r.get::<_, Option<f64>>(4)? }))
        })? {
            children.push(row?);
        }
        let total: i64 = self.con.query_row(
            "SELECT (SELECT COUNT(*) FROM vd WHERE parent=?1 AND deleted>0)
             + (SELECT COUNT(*) FROM eff WHERE cdir=?1 AND isdir=0 AND dele=1)",
            [folder],
            |r| r.get(0),
        )?;
        let hidden = total - children.len() as i64;
        Ok(json!({ "count": count, "size": size, "children": children, "hidden": hidden }))
    }

    /// Marked files matching the filter, as a flat list.
    pub fn marked(&self, sort: &str) -> Result<Value> {
        let order = match sort {
            "name" => "e.clname",
            "newest" => "e.mtime DESC",
            _ => "e.size DESC",
        };
        let base = "FROM eff e JOIN nodes n ON n.id=e.id WHERE e.dele=1 AND e.isdir=0
                    AND e.id IN (SELECT id FROM temp.hit)";
        let rows: Vec<Value> = self
            .con
            .prepare(&format!("SELECT e.id,n.path,e.size,n.born {base} ORDER BY {order} LIMIT {LIST}"))?
            .query_map([], |r| {
                Ok(json!({ "id": r.get::<_, i64>(0)?, "path": name(&r.get::<_, Vec<u8>>(1)?),
                    "size": r.get::<_, i64>(2)?, "born": r.get::<_, Option<f64>>(3)? }))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(json!({ "total": self.count(&format!("SELECT COUNT(*) {base}"), &[])?, "rows": rows }))
    }

    /// Everything marked for deletion at or under an original folder.
    pub fn marked_under(&self, path: &[u8]) -> Result<Vec<i64>> {
        let (low, high) = below(path);
        self.id_list(
            "SELECT e.id FROM nodes n JOIN eff e ON e.id=n.id WHERE e.dele=1 AND n.present=1
             AND (n.path=?1 OR (n.path>=?2 AND n.path<?3))",
            &[Sql::Blob(path.to_vec()), Sql::Blob(low), Sql::Blob(high)],
        )
    }

    /// Files planned to be under a folder of the planned view.
    pub fn files_under(&self, folder: &[u8]) -> Result<Vec<i64>> {
        let (low, high) = below(folder);
        self.id_list("SELECT id FROM eff WHERE vpath>=?1 AND vpath<?2 AND isdir=0", &[Sql::Blob(low), Sql::Blob(high)])
    }

    pub fn history(&self) -> Result<Value> {
        let rows: Vec<Value> = self
            .con
            .prepare("SELECT id,author,label,created,undone FROM change_sets WHERE line=?1 ORDER BY id DESC LIMIT 200")?
            .query_map([self.open_line()?], |r| {
                Ok(json!({ "id": r.get::<_, i64>(0)?, "author": r.get::<_, String>(1)?,
                    "label": r.get::<_, String>(2)?, "created": r.get::<_, f64>(3)?, "undone": r.get::<_, i64>(4)? }))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Value::Array(rows))
    }

    pub fn changes(&self, set: i64) -> Result<Value> {
        let rows: Vec<Value> = self
            .con
            .prepare(
                "SELECT n.path,c.field,c.old,c.new FROM changes c JOIN nodes n ON n.id=c.node_id
                 WHERE c.set_id=?1 LIMIT 500",
            )?
            .query_map([set], |r| {
                let field: String = r.get(1)?;
                let show = |v: Option<String>| match v {
                    Some(v) if field == "dest" => Some(name(&dec(&v))),
                    other => other,
                };
                Ok(json!({ "path": name(&r.get::<_, Vec<u8>>(0)?), "field": field,
                    "old": show(r.get(2)?), "new": show(r.get(3)?) }))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Value::Array(rows))
    }

    /// Where data goes: flows from current folders to planned ones, plus the files in them.
    /// `depth` folder levels are shown on each side; `pick` narrows the files listed.
    pub fn diff(&self, depth: usize, pick: &[(String, String)], within: bool) -> Result<Value> {
        let (top_dir, _) = db::folders(self.con)?;
        let backups = [&top_dir[..], b"/Drive-Backups"].concat();
        let short = |path: &[u8]| {
            let out = name(path).split('/').take(depth).collect::<Vec<_>>().join("/");
            if out.is_empty() { "(top level)".to_string() } else { out }
        };
        let only = if within { " AND e.id IN (SELECT id FROM temp.hit)" } else { "" };
        type Place = (i64, i64, bool, bool);
        let mut rows: Vec<(String, String, &str, i64, i64, Place)> = Vec::new();
        {
            let mut q = self.con.prepare(&format!(
                "SELECT c.path,p.path,e.cdir,e.pdir,e.dele,e.moved,COUNT(*),SUM(e.size) FROM eff e
                 JOIN vd c ON c.id=e.cdir JOIN vd p ON p.id=e.pdir WHERE e.isdir=0{only}
                 GROUP BY e.cdir,e.pdir,e.dele,e.moved"
            ))?;
            let mut found = q.query([])?;
            while let Some(r) = found.next()? {
                let (from, to): (Vec<u8>, Vec<u8>) = (r.get(0)?, r.get(1)?);
                let place: Place = (r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?);
                let (dst, kind) = if place.2 {
                    ("Delete".into(), "delete")
                } else if !place.3 {
                    ("Stays".into(), "stay")
                } else if to == backups || to.starts_with(&below(&backups).0) {
                    (short(&to), "backup")
                } else {
                    (short(&to), "move")
                };
                rows.push((short(&from), dst, kind, r.get(6)?, r.get(7)?, place));
            }
        }
        let biggest = |pairs: Vec<(&String, i64)>| -> HashSet<String> {
            let mut totals: BTreeMap<&String, i64> = BTreeMap::new();
            for (k, v) in pairs {
                *totals.entry(k).or_default() += v;
            }
            let mut ranked: Vec<_> = totals.into_iter().collect();
            ranked.sort_by_key(|&(_, v)| Reverse(v));
            ranked.into_iter().take(12).map(|(k, _)| k.clone()).chain(["Delete".into(), "Stays".into()]).collect()
        };
        let sources = biggest(rows.iter().map(|r| (&r.0, r.4)).collect());
        let targets = biggest(rows.iter().map(|r| (&r.1, r.4)).collect());
        let or_other = |keep: &HashSet<String>, n: &String| if keep.contains(n) { n.clone() } else { "Other".into() };
        type Flow = (i64, i64, Vec<(i64, Place)>); // files, bytes, where they are
        let mut flows: BTreeMap<(String, String, &str), Flow> = BTreeMap::new();
        for (src, dst, kind, n, size, place) in &rows {
            let flow = flows.entry((or_other(&sources, src), or_other(&targets, dst), kind)).or_default();
            flow.0 += n;
            flow.1 += size;
            flow.2.push((*size, *place));
        }
        let mut flows: Vec<_> = flows.into_iter().collect();
        flows.sort_by_key(|f| Reverse(f.1 .1));
        let (mut out, mut groups, mut left) = (Vec::new(), Vec::new(), 300i64);
        let mut files = self.con.prepare(&format!(
            "SELECT n.id,n.path,e.vpath,e.size FROM eff e JOIN nodes n ON n.id=e.id
             WHERE e.cdir=?1 AND e.pdir=?2 AND e.dele=?3 AND e.moved=?4 AND e.isdir=0{only}
             ORDER BY e.size DESC LIMIT ?5"
        ))?;
        for ((src, dst, kind), (count, size, mut places)) in flows {
            let mut flow = json!({ "src": src, "dst": dst, "kind": kind, "count": count, "size": size });
            out.push(flow.clone());
            let wanted = pick.iter().all(|(k, v)| flow[k.as_str()].as_str() == Some(v))
                && (!pick.is_empty() || kind != "stay");
            if !wanted {
                continue;
            }
            places.sort_by_key(|p| Reverse(p.0));
            let mut listed = Vec::new();
            for (_, (cdir, pdir, dele, moved)) in places {
                if left <= 0 {
                    break;
                }
                let found: Vec<Value> = files
                    .query_map(params![cdir, pdir, dele, moved, left], |r| {
                        Ok(json!({ "id": r.get::<_, i64>(0)?, "from": name(&r.get::<_, Vec<u8>>(1)?),
                            "to": name(&r.get::<_, Vec<u8>>(2)?), "size": r.get::<_, i64>(3)? }))
                    })?
                    .collect::<rusqlite::Result<_>>()?;
                left -= found.len() as i64;
                listed.extend(found);
            }
            if !listed.is_empty() {
                flow["files"] = listed.into();
                groups.push(flow);
            }
        }
        Ok(json!({ "flows": out, "groups": groups }))
    }

    /// For each plan or branch after the first: what it does differently from the one above.
    /// Only files that some decision treats differently from what is open are worked out one
    /// by one; the rest are counted by the database.
    pub fn tiers(&self, names: &[String], depth: usize, within: bool) -> Result<Value> {
        let lines = names.iter().map(|n| self.id_of(n)).collect::<Result<Vec<_>>>()?;
        let mut out = Vec::new();
        for i in 1..lines.len() {
            let mut tier = self.tier(lines[i - 1], lines[i], depth, within)?;
            tier["above"] = names[i - 1].clone().into();
            tier["name"] = names[i].clone().into();
            out.push(tier);
        }
        Ok(Value::Array(out))
    }

    fn moves_of(&self, line: i64) -> Result<HashMap<(i64, String), String>> {
        Ok(self
            .rows(line)?
            .into_iter()
            .filter(|(k, _)| k.1 == "dest" || k.1 == "delete")
            .map(|(k, v)| (k, v.0))
            .collect())
    }

    fn tier(&self, above: i64, here: i64, depth: usize, within: bool) -> Result<Value> {
        let opened = self.moves_of(self.open_line()?)?;
        let plans = [self.moves_of(above)?, self.moves_of(here)?];
        let boxed = |folder: &[u8]| {
            let out = name(folder).split('/').take(depth).collect::<Vec<_>>().join("/");
            if out.is_empty() { "(top level)".to_string() } else { out }
        };
        self.con.execute_batch(
            "CREATE TEMP TABLE IF NOT EXISTS touched (id INTEGER PRIMARY KEY); DELETE FROM temp.touched;",
        )?;
        let mut differ = HashSet::new();
        for plan in &plans {
            for key in plan.keys().chain(opened.keys()) {
                if plan.get(key) != opened.get(key) {
                    differ.insert(key.0);
                }
            }
        }
        for node in differ {
            let (path, dir): (Vec<u8>, bool) = self.con.query_row(
                "SELECT path,kind='dir' FROM nodes WHERE id=?1",
                [node],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            if !dir {
                self.con.execute("INSERT OR IGNORE INTO temp.touched VALUES (?1)", [node])?;
                continue;
            }
            let (low, high) = if path.is_empty() { (Vec::new(), vec![0xff; 8]) } else { below(&path) };
            self.con.execute(
                "INSERT OR IGNORE INTO temp.touched SELECT id FROM nodes
                 WHERE path>=?1 AND path<?2 AND kind!='dir' AND present=1",
                [low, high],
            )?;
        }
        // (box above, box here, kind) -> (files, bytes)
        let mut flows: BTreeMap<(String, String, &str), (i64, i64)> = BTreeMap::new();
        let only = if within { " AND e.id IN (SELECT id FROM temp.hit)" } else { "" };
        {
            let mut q = self.con.prepare(&format!(
                "SELECT v.path,e.dele,e.moved,COUNT(*),SUM(e.size) FROM eff e JOIN vd v ON v.id=e.pdir
                 WHERE e.isdir=0 AND e.id NOT IN (SELECT id FROM temp.touched){only}
                 GROUP BY e.pdir,e.dele,e.moved"
            ))?;
            let mut rows = q.query([])?;
            while let Some(r) = rows.next()? {
                let place = if r.get(1)? {
                    "Delete".into()
                } else if !r.get::<_, bool>(2)? {
                    "Stays".into()
                } else {
                    boxed(&r.get::<_, Vec<u8>>(0)?)
                };
                let flow = flows.entry((place.clone(), place, "stay")).or_default();
                flow.0 += r.get::<_, i64>(3)?;
                flow.1 += r.get::<_, i64>(4)?;
            }
        }
        // per side: folder id -> (planned path, deleted)
        let mut folders: [HashMap<i64, (Vec<u8>, bool)>; 2] = Default::default();
        let mut biggest: BinaryHeap<Reverse<(i64, i64, (Vec<u8>, bool), (Vec<u8>, bool))>> = BinaryHeap::new();
        let mut total = 0;
        let mut q = self.con.prepare(&format!(
            "SELECT n.id,n.parent_id,n.path,n.name,n.size FROM temp.touched t JOIN nodes n ON n.id=t.id
             JOIN eff e ON e.id=n.id WHERE 1{only}"
        ))?;
        let mut rows = q.query([])?;
        while let Some(r) = rows.next()? {
            let (id, parent): (i64, Option<i64>) = (r.get(0)?, r.get(1)?);
            let (path, own, size): (Vec<u8>, Vec<u8>, i64) = (r.get(2)?, r.get(3)?, r.get(4)?);
            let mut states = Vec::new();
            for side in 0..2 {
                states.push(self.state_in(&plans[side], &mut folders[side], id, parent, &own)?);
            }
            let (new, old) = (states.pop().unwrap_or_default(), states.pop().unwrap_or_default());
            let place = |s: &(Vec<u8>, bool)| match s {
                (_, true) => "Delete".to_string(),
                (to, _) if *to == path => "Stays".to_string(),
                (to, _) => boxed(head(to)),
            };
            let kind = if old == new { "stay" } else if new.1 { "delete" } else { "move" };
            let flow = flows.entry((place(&old), place(&new), kind)).or_default();
            flow.0 += 1;
            flow.1 += size;
            if old != new {
                total += 1;
                biggest.push(Reverse((size, id, old, new)));
                if biggest.len() > 100 {
                    biggest.pop();
                }
            }
        }
        let mut sizes: BTreeMap<&String, i64> = BTreeMap::new();
        for ((_, new, _), v) in &flows {
            *sizes.entry(new).or_default() += v.1;
        }
        let mut ranked: Vec<_> = sizes.into_iter().collect();
        ranked.sort_by_key(|&(_, v)| Reverse(v));
        let keep: HashSet<String> =
            ranked.into_iter().take(12).map(|(k, _)| k.clone()).chain(["Delete".into(), "Stays".into()]).collect();
        let mut out: BTreeMap<(String, String, &str), (i64, i64)> = BTreeMap::new();
        for ((old, new, kind), v) in flows {
            let new = if keep.contains(&new) { new } else { "Other".into() };
            let flow = out.entry((old, new, kind)).or_default();
            flow.0 += v.0;
            flow.1 += v.1;
        }
        let mut out: Vec<_> = out.into_iter().collect();
        out.sort_by_key(|f| Reverse(f.1 .1));
        let flows: Vec<Value> = out
            .into_iter()
            .map(|((src, dst, kind), (count, size))| json!({ "src": src, "dst": dst, "kind": kind, "count": count, "size": size }))
            .collect();
        let say = |s: &(Vec<u8>, bool)| if s.1 { "(delete)".to_string() } else { name(&s.0) };
        let files: Vec<Value> = biggest
            .into_sorted_vec()
            .into_iter()
            .map(|Reverse((size, id, a, b))| json!({ "id": id, "from": say(&a), "to": say(&b), "size": size }))
            .collect();
        Ok(json!({ "total": total, "flows": flows, "files": files }))
    }

    /// (planned path, deleted) of a node as one set of decisions has it.
    fn state_in(
        &self,
        plan: &HashMap<(i64, String), String>,
        folders: &mut HashMap<i64, (Vec<u8>, bool)>,
        node: i64,
        parent: Option<i64>,
        own: &[u8],
    ) -> Result<(Vec<u8>, bool)> {
        let Some(parent) = parent else { return Ok((Vec::new(), false)) };
        if !folders.contains_key(&parent) {
            let (up, its): (Option<i64>, Vec<u8>) = self
                .con
                .prepare_cached("SELECT parent_id,name FROM nodes WHERE id=?1")?
                .query_row([parent], |r| Ok((r.get(0)?, r.get(1)?)))?;
            let state = self.state_in(plan, folders, parent, up, &its)?;
            folders.insert(parent, state);
        }
        let (path, gone) = &folders[&parent];
        let to = match plan.get(&(node, "dest".to_string())) {
            Some(d) => dec(d),
            None if path.is_empty() => own.to_vec(),
            None => [&path[..], b"/", own].concat(),
        };
        Ok((to, plan.get(&(node, "delete".to_string())).map_or(*gone, |m| m == "1")))
    }
}
