//! Search and filter, the review lists, and project cards. Reads the plan only.
//! A filter's matches go into temp.hit, which the other queries can be limited to.
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use rusqlite::functions::FunctionFlags;
use rusqlite::types::Value as Sql;
use rusqlite::{params_from_iter, OptionalExtension};
use serde_json::{json, Map, Value};

use crate::browse::{file_flags, head, last, name, raw};
use crate::plan::{below, enc, Model};
use crate::projects::ext;
use crate::{db, Result};

const TYPES: [(&str, &str); 5] = [
    ("video", "mp4 mov mxf avi mkv m4v r3d braw mts m2ts mpg"),
    ("audio", "wav mp3 aif aiff m4a aac flac"),
    ("image", "jpg jpeg png gif tif tiff heic psd cr2 cr3 arw nef dng raw ai svg"),
    ("project", "prproj aep aepx fcpxml drp logicx ptx ptf"),
    ("archive", "zip dmg iso pkg rar 7z sparsebundle"),
];

#[derive(Default)]
pub struct Filter {
    pub q: String,
    pub kind: String,
    pub year: Option<i64>,
    pub min: i64,
}

fn lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).to_lowercase()
}

/// The folders one level down that hold any of the paths added.
pub(crate) struct Children {
    base: Vec<u8>,
    found: BTreeMap<Vec<u8>, i64>,
}

impl Children {
    pub fn new(under: &[u8]) -> Self {
        let base = if under.is_empty() { Vec::new() } else { below(under).0 };
        Children { base, found: BTreeMap::new() }
    }

    pub fn add(&mut self, path: &[u8]) {
        let Some(rest) = path.strip_prefix(&self.base[..]) else { return };
        if let Some(i) = rest.iter().position(|&c| c == b'/') {
            *self.found.entry(rest[..i].to_vec()).or_default() += 1;
        }
    }

    pub fn into(self, out: &mut Value) {
        let mut listed: Vec<_> = self.found.into_iter().collect();
        listed.sort_by_cached_key(|f| f.0.to_ascii_lowercase());
        out["more_folders"] = listed.len().saturating_sub(2000).into();
        out["folders"] = listed.into_iter().take(2000).map(|(n, c)| json!({ "name": name(&n), "count": c })).collect();
    }
}

impl Model<'_> {
    /// Fill temp.hit with the files matching a filter. False when there is no filter. Every
    /// word must be in the current or planned path, or the file must belong to a project whose
    /// name has all the words.
    pub fn hits(&self, f: &Filter) -> Result<bool> {
        if f.q.is_empty() && f.kind.is_empty() && f.year.is_none() && f.min == 0 {
            return Ok(false);
        }
        let con = self.con;
        let flags = FunctionFlags::SQLITE_UTF8;
        let mut clause = "e.isdir=0 AND n.present=1".to_string();
        let mut args = Vec::new();
        if f.min != 0 {
            clause += " AND e.size>=?";
            args.push(Sql::Integer(f.min));
        }
        if let Some(year) = f.year {
            clause += " AND e.mtime>=CAST(strftime('%s',?,'utc') AS REAL) AND e.mtime<CAST(strftime('%s',?,'utc') AS REAL)";
            args.push(Sql::Text(format!("{year:04}-01-01")));
            args.push(Sql::Text(format!("{:04}-01-01", year + 1)));
        }
        if !f.kind.is_empty() {
            let kind = f.kind.clone();
            if kind != "other" && !TYPES.iter().any(|t| t.0 == kind) {
                return Err("Unknown type".into());
            }
            con.create_scalar_function("right_type", 1, flags, move |c| {
                let e = ext(&String::from_utf8_lossy(c.get_raw(0).as_blob()?)).to_lowercase();
                let e = e.trim_start_matches('.');
                let found = TYPES.iter().find(|t| t.1.split(' ').any(|x| x == e)).map(|t| t.0);
                Ok(found.unwrap_or("other") == kind)
            })?;
            clause += " AND right_type(n.name)";
        }
        con.execute_batch(
            "CREATE TEMP TABLE IF NOT EXISTS hit (id INTEGER PRIMARY KEY); DELETE FROM temp.hit;
             CREATE TEMP TABLE IF NOT EXISTS owned (id INTEGER PRIMARY KEY); DELETE FROM temp.owned;",
        )?;
        let words: Vec<String> = f.q.to_lowercase().split_whitespace().map(String::from).collect();
        if !words.is_empty() {
            let mut names: HashMap<i64, String> = HashMap::new();
            let mut q = con.prepare(
                "SELECT g.id,g.folder,n.path FROM groups g JOIN members m ON m.group_id=g.id AND m.role='project'
                 JOIN nodes n ON n.id=m.node_id",
            )?;
            let mut rows = q.query([])?;
            while let Some(r) = rows.next()? {
                let folder: Vec<u8> = r.get(1)?;
                let path: Vec<u8> = r.get(2)?;
                let all = names.entry(r.get(0)?).or_insert_with(|| lossy(&folder));
                *all = format!("{all} {}", lossy(&path));
            }
            for (group, all) in names {
                if words.iter().all(|w| all.contains(w)) {
                    con.execute("INSERT OR IGNORE INTO temp.owned SELECT node_id FROM members WHERE group_id=?1", [group])?;
                }
            }
            con.create_scalar_function("found", 2, flags, move |c| {
                let both = format!("{}\n{}", lossy(c.get_raw(0).as_blob()?), lossy(c.get_raw(1).as_blob()?));
                Ok(words.iter().all(|w| both.contains(w)))
            })?;
            clause += " AND (n.id IN (SELECT id FROM temp.owned) OR found(n.path,e.vpath))";
        }
        con.execute(
            &format!("INSERT INTO temp.hit SELECT e.id FROM eff e JOIN nodes n ON n.id=e.id WHERE {clause}"),
            params_from_iter(args),
        )?;
        Ok(true)
    }

    pub fn years(&self) -> Result<Value> {
        let years: Vec<String> = self
            .con
            .prepare("SELECT DISTINCT strftime('%Y',mtime,'unixepoch','localtime') y FROM eff WHERE isdir=0 AND mtime>0 ORDER BY y DESC")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(json!(years))
    }

    /// Files matching the filter anywhere below a folder.
    pub fn search(&self, side: &str, path: &[u8], f: &Filter, sort: &str) -> Result<Value> {
        if !self.hits(f)? {
            self.con.execute_batch("CREATE TEMP TABLE IF NOT EXISTS hit (id INTEGER PRIMARY KEY); DELETE FROM temp.hit;")?;
        }
        let planned = side == "planned";
        let mut clause = "e.id IN (SELECT id FROM temp.hit)".to_string();
        let mut args = Vec::new();
        if !path.is_empty() {
            let column = if planned { "e.vpath" } else { "n.path" };
            clause += &format!(" AND {column}>=? AND {column}<?");
            let (low, high) = below(path);
            args = vec![Sql::Blob(low), Sql::Blob(high)];
        }
        let base = format!("FROM eff e JOIN nodes n ON n.id=e.id WHERE {clause}");
        let order = match sort {
            "name" if planned => "e.lname",
            "name" => "e.clname",
            "mtime" => "e.mtime DESC",
            "born" => "n.born DESC",
            _ => "e.size DESC",
        };
        let out: Vec<Value> = self
            .con
            .prepare(&format!(
                "SELECT e.id,n.path,e.vpath,e.size,e.mtime,n.born,e.cats,e.moved,e.dele,e.ver,e.priv,e.conflict
                 {base} ORDER BY {order} LIMIT 500"
            ))?
            .query_map(params_from_iter(&args), |r| {
                let full = name(&r.get::<_, Vec<u8>>(if planned { 2 } else { 1 })?);
                Ok(json!({ "path": full, "name": last(&full), "label": full, "kind": "file",
                    "size": r.get::<_, i64>(3)?, "count": 1, "mtime": r.get::<_, f64>(4)?,
                    "born": r.get::<_, Option<f64>>(5)?, "ids": [r.get::<_, i64>(0)?], "flags": file_flags(r, 6)? }))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let hidden = self.count(&format!("SELECT COUNT(*) {base}"), &args)? - out.len() as i64;
        Ok(json!({ "children": out, "hidden": hidden }))
    }

    /// What you decided in the open plan, as node -> value, for the fields named.
    fn mine(&self, fields: &[&str]) -> Result<HashMap<i64, String>> {
        Ok(self
            .rows(self.open_line()?)?
            .into_iter()
            .filter(|(k, v)| v.1 == "user" && fields.contains(&k.1.as_str()))
            .map(|(k, v)| (k.0, v.0))
            .collect())
    }

    /// The value on an item or the nearest folder above that has one.
    fn nearest(&self, said: &HashMap<i64, String>, node: i64) -> Result<Option<String>> {
        let mut at = Some(node);
        while let Some(id) = at {
            if let Some(v) = said.get(&id) {
                return Ok(Some(v.clone()));
            }
            at = self.parent(id)?;
        }
        Ok(None)
    }

    /// Say which rows you have decided: "1" delete, "0" keep.
    pub fn add_marks<'v>(&self, rows: impl Iterator<Item = &'v mut Value>) -> Result<()> {
        let marks = self.mine(&["delete"])?;
        for row in rows {
            row["mark"] = json!(self.nearest(&marks, row["id"].as_i64().ok_or("row without id")?)?);
        }
        Ok(())
    }

    /// Fill temp.hit with what still needs a decision (and matches the filter).
    pub fn undecided(&self, f: &Filter, kind: &str) -> Result<()> {
        let filtered = self.hits(f)?;
        self.con.execute_batch(
            "CREATE TEMP TABLE IF NOT EXISTS hit (id INTEGER PRIMARY KEY);
             CREATE TEMP TABLE IF NOT EXISTS keep (id INTEGER PRIMARY KEY); DELETE FROM temp.keep;",
        )?;
        let marks = self.mine(&["delete"])?;
        let mut keep = self.con.prepare("INSERT OR IGNORE INTO temp.keep VALUES (?1)")?;
        if kind == "deletes" {
            for id in self.id_list("SELECT DISTINCT node_id FROM candidates", &[])? {
                if self.nearest(&marks, id)?.is_none() {
                    keep.execute([id])?;
                }
            }
        } else {
            let mut q = self.con.prepare(
                "SELECT sample_hash,id,EXISTS(SELECT 1 FROM refs WHERE node_id=nodes.id) FROM nodes
                 WHERE present=1 AND sample_hash IS NOT NULL ORDER BY sample_hash",
            )?;
            let mut rows = q.query([])?;
            let mut matches = self.con.prepare("SELECT 1 FROM temp.hit WHERE id=?1")?;
            let (mut digest, mut set): (String, Vec<(i64, bool)>) = (String::new(), Vec::new());
            loop {
                let next = match rows.next()? {
                    Some(r) => Some((r.get::<_, String>(0)?, (r.get::<_, i64>(1)?, r.get::<_, bool>(2)?))),
                    None => None,
                };
                if next.as_ref().is_none_or(|n| n.0 != digest) && !set.is_empty() {
                    let said = set.iter().map(|f| self.nearest(&marks, f.0)).collect::<Result<Vec<_>>>()?;
                    let decided = said.iter().any(Option::is_some);
                    // a project's copy needs no answer once you have dealt with another copy
                    let left = said.iter().zip(&set).filter(|(m, f)| m.is_none() && !(decided && f.1)).count();
                    let kept_one = said.iter().any(|m| m.as_deref() == Some("0"));
                    // deleting all but one settles it; keeping one says nothing about the others
                    if left > 1 || (left > 0 && kept_one) || !decided {
                        let mut wanted = !filtered;
                        for f in &set {
                            wanted = wanted || matches.exists([f.0])?;
                        }
                        if wanted {
                            for f in &set {
                                keep.execute([f.0])?;
                            }
                        }
                    }
                    set.clear();
                }
                let Some((d, file)) = next else { break };
                digest = d;
                set.push(file);
            }
        }
        // a matching set of copies is kept whole; other lists keep only what matches
        if filtered && kind == "deletes" {
            self.con.execute("DELETE FROM temp.keep WHERE id NOT IN (SELECT id FROM temp.hit)", [])?;
        }
        self.con.execute_batch("DELETE FROM temp.hit; INSERT INTO temp.hit SELECT id FROM temp.keep;")?;
        Ok(())
    }

    /// Limit temp.hit to what lies in a folder. `active`: temp.hit is already filled.
    pub fn inside(&self, folder: &[u8], active: bool) -> Result<()> {
        let (low, high) = below(folder);
        if active {
            self.con.execute("DELETE FROM temp.hit WHERE id NOT IN (SELECT id FROM nodes WHERE path>=?1 AND path<?2)", [low, high])?;
        } else {
            self.con.execute_batch("CREATE TEMP TABLE IF NOT EXISTS hit (id INTEGER PRIMARY KEY); DELETE FROM temp.hit;")?;
            self.con.execute("INSERT INTO temp.hit SELECT id FROM nodes WHERE path>=?1 AND path<?2", [low, high])?;
        }
        Ok(())
    }

    /// Folders to drill into on the Deletes and Duplicates lists. `active`: temp.hit limits it.
    pub fn folder_counts(&self, tab: &str, under: &[u8], active: bool) -> Result<Value> {
        let source = if tab == "deletes" {
            let marked: Vec<String> = self
                .rows(self.open_line()?)?
                .into_iter()
                .filter(|(k, v)| k.1 == "delete" && v.0 == "1")
                .map(|(k, _)| k.0.to_string())
                .collect();
            format!("id IN (SELECT node_id FROM candidates) OR id IN ({})", marked.join(","))
        } else {
            "sample_hash IN (SELECT sample_hash FROM nodes WHERE present=1 AND sample_hash IS NOT NULL
             GROUP BY sample_hash HAVING COUNT(DISTINCT dev||':'||inode)>1)"
                .to_string()
        };
        let only = match (active, tab) {
            (false, _) => "",
            (true, "duplicates") => " AND sample_hash IN (SELECT sample_hash FROM nodes WHERE id IN (SELECT id FROM temp.hit))",
            (true, _) => " AND id IN (SELECT id FROM temp.hit)",
        };
        let mut children = Children::new(under);
        let mut q = self.con.prepare(&format!("SELECT path FROM nodes WHERE present=1 AND ({source}){only}"))?;
        let mut rows = q.query([])?;
        while let Some(r) = rows.next()? {
            children.add(&r.get::<_, Vec<u8>>(0)?);
        }
        let mut out = json!({});
        children.into(&mut out);
        Ok(out)
    }

    /// Where the suggestions would put this item, through the nearest folder that has one.
    pub fn suggested(&self, node: i64) -> Result<Option<Vec<u8>>> {
        let Some(top) = self.proposal_of(node)? else { return Ok(None) };
        let (dest, base): (Vec<u8>, Vec<u8>) = self.con.query_row(
            "SELECT p.dest,n.path FROM proposals p JOIN nodes n ON n.id=p.node_id WHERE p.node_id=?1",
            [top],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let path: Vec<u8> = self.con.query_row("SELECT path FROM nodes WHERE id=?1", [node], |r| r.get(0))?;
        Ok(Some([&dest[..], &path[base.len()..]].concat()))
    }

    /// {node id: [project names]}
    pub fn tags(&self, ids: &[i64]) -> Result<HashMap<i64, Vec<String>>> {
        let mut q = self.con.prepare(
            "SELECT g.name FROM members m JOIN groups g ON g.id=m.group_id WHERE m.node_id=?1 ORDER BY g.name",
        )?;
        let mut out = HashMap::new();
        for &id in ids {
            let names: Vec<String> = q.query_map([id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            if !names.is_empty() {
                out.insert(id, names);
            }
        }
        Ok(out)
    }

    /// Project links the plan would break: the clip no longer sits where its project looks.
    pub fn broken(&self) -> Result<Vec<Value>> {
        let bin = db::folders(self.con)?.1;
        let mut q = self.con.prepare(
            "SELECT p.id,c.id,p.path,c.path,ep.vpath,ec.vpath,ec.dele FROM refs r
             JOIN nodes p ON p.id=r.project_id JOIN nodes c ON c.id=r.node_id
             JOIN eff ep ON ep.id=p.id JOIN eff ec ON ec.id=c.id
             WHERE p.present=1 AND c.present=1 AND ep.dele=0",
        )?;
        let mut rows = q.query([])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            let (project, clip): (Vec<u8>, Vec<u8>) = (r.get(2)?, r.get(3)?);
            let (moved_to, clip_to, gone): (Vec<u8>, Vec<u8>, bool) = (r.get(4)?, r.get(5)?, r.get(6)?);
            let now = relative(&clip, head(&project));
            let planned = final_place(&bin, &clip, &clip_to, gone);
            let then = relative(&planned, head(&moved_to));
            if now != then && !lossy(&project).contains("auto-save") {
                let mut home: Vec<&[u8]> = parts(head(&moved_to));
                for part in &now {
                    if *part == b".." {
                        home.pop();
                    } else {
                        home.push(part);
                    }
                }
                out.push(json!({ "project_id": r.get::<_, i64>(0)?, "clip_id": r.get::<_, i64>(1)?,
                    "project": name(&project), "clip": name(&clip), "deleted": gone,
                    "home": name(&home.join(&b'/')) }));
            }
        }
        Ok(out)
    }

    /// Suggested moves and what you have decided about each.
    /// `public` leaves out private items.
    pub fn moves(&self, needle: &str, state: &str, reason: &str, sort: &str, under: &[u8], public: bool) -> Result<Value> {
        let words: Vec<String> = needle.to_lowercase().split_whitespace().map(String::from).collect();
        let base = if under.is_empty() { Vec::new() } else { below(under).0 };
        let mut said: HashMap<i64, HashMap<String, (String, String)>> = HashMap::new();
        for ((node, field), row) in self.rows(self.open_line()?)? {
            if ["dest", "nomove", "delete"].contains(&field.as_str()) {
                said.entry(node).or_default().insert(field, row);
            }
        }
        let hide = if public { " AND n.id IN (SELECT id FROM eff WHERE priv=0)" } else { "" };
        let mut q = self.con.prepare(&format!(
            "SELECT n.id,n.path,n.kind,n.size,p.dest,p.reason,p.conflict FROM proposals p
             JOIN nodes n ON n.id=p.node_id WHERE n.present=1{hide}"
        ))?;
        let mut rows = q.query([])?;
        let mut out: Vec<(Vec<u8>, Vec<u8>, i64, Value)> = Vec::new(); // sort keys and the row
        let mut reasons = BTreeSet::new();
        let mut children = Children::new(under);
        while let Some(r) = rows.next()? {
            let (id, path, kind): (i64, Vec<u8>, String) = (r.get(0)?, r.get(1)?, r.get(2)?);
            let (dest, why): (Vec<u8>, String) = (r.get(4)?, r.get(5)?);
            reasons.insert(why.clone());
            let mine = said.get(&id);
            let get = |f: &str| mine.and_then(|m| m.get(f));
            let now = if get("nomove").is_some() {
                "rejected"
            } else if get("delete").is_some_and(|v| v.0 == "1") {
                "deleted"
            } else {
                match get("dest") {
                    None => "pending",
                    Some(d) if d.0 != enc(&dest) => "changed",
                    Some(d) if d.1 == "index" => "applied",
                    Some(_) => "accepted",
                }
            };
            let both = format!("{}\n{}", lossy(&path), lossy(&dest));
            let right = match state {
                "" => true,
                "undecided" => now == "pending" || now == "applied",
                other => now == other,
            };
            if !right || (!reason.is_empty() && why != reason) || !words.iter().all(|w| both.contains(w)) {
                continue;
            }
            children.add(&path);
            if !under.is_empty() && !below(&path).0.starts_with(&base) {
                continue;
            }
            let (size, files) = if kind == "dir" {
                self.con
                    .query_row("SELECT size,n FROM vd WHERE side=0 AND path=?1", [&path], |r| Ok((r.get(0)?, r.get(1)?)))
                    .optional()?
                    .unwrap_or((0, 0))
            } else {
                (r.get::<_, i64>(3)?, 1i64)
            };
            let row = json!({ "id": id, "path": name(&path), "dest": name(&dest), "dir": kind == "dir",
                "size": size, "count": files, "reason": why, "state": now, "conflict": r.get::<_, bool>(6)? });
            out.push((path.to_ascii_lowercase(), dest.to_ascii_lowercase(), size, row));
        }
        match sort {
            "name" => out.sort_by(|a, b| a.0.cmp(&b.0)),
            "dest" => out.sort_by(|a, b| a.1.cmp(&b.1)),
            _ => out.sort_by_key(|r| std::cmp::Reverse(r.2)),
        }
        let ids: Vec<&Value> = out.iter().map(|r| &r.3["id"]).collect();
        let mut result = json!({ "total": out.len(), "ids": ids, "reasons": reasons });
        let folders: Vec<(Vec<u8>, String)> = self
            .con
            .prepare("SELECT folder,name FROM groups")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut page = Vec::new();
        for (_, _, _, mut row) in out.into_iter().take(500) {
            let id = row["id"].as_i64().ok_or("row without id")?;
            let vpath: Vec<u8> = self.con.query_row("SELECT vpath FROM eff WHERE id=?1", [id], |r| r.get(0))?;
            row["planned"] = name(&vpath).into();
            row["projects"] = if row["dir"] == true {
                let inside = below(&raw(row["path"].as_str().unwrap_or(""))).0;
                let mut names = BTreeSet::new();
                for f in folders.iter().filter(|f| below(&f.0).0.starts_with(&inside)) {
                    names.insert(&f.1);
                }
                json!(names)
            } else {
                json!(self.tags(&[id])?.remove(&id).unwrap_or_default())
            };
            page.push(row);
        }
        result["rows"] = page.into();
        children.into(&mut result);
        Ok(result)
    }

    /// What moves when a project moves, and where it is, is planned and is suggested to be.
    fn place_of_project(&self, folder: &[u8], project: i64) -> Result<Value> {
        let kind_of = |id: i64| -> Result<(Vec<u8>, String)> {
            Ok(self.con.query_row("SELECT path,kind FROM nodes WHERE id=?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))?)
        };
        let mut target = None;
        if let Some(top) = self.proposal_of(project)? {
            if kind_of(top)?.1 == "dir" {
                target = Some(top);
            }
        }
        // no folder suggestion: the project's own folder
        if target.is_none() && !folder.is_empty() {
            target = self.con.query_row("SELECT id FROM nodes WHERE path=?1", [folder], |r| r.get(0)).optional()?;
        }
        let Some(target) = target else { return Ok(Value::Null) };
        let planned: Vec<u8> = self.con.query_row("SELECT vpath FROM eff WHERE id=?1", [target], |r| r.get(0))?;
        Ok(json!({ "id": target, "current": name(&kind_of(target)?.0), "planned": name(&planned),
            "suggested": self.suggested(target)?.map(|s| name(&s)) }))
    }

    /// Each project with every file tagged to it, a folder level at a time.
    pub fn projects(&self, f: &Filter, sort: &str, limit: usize, under: &[u8], review: &str) -> Result<Value> {
        let filtered = self.hits(f)?;
        let decided = self.mine(&["dest", "nomove", "delete", "verified", "reviewed"])?;
        #[derive(Default)]
        struct Card {
            id: i64,
            folder: Vec<u8>,
            name: String,
            status: String,
            ids: Vec<i64>,
            paths: Vec<Vec<u8>>,
            totals: BTreeMap<String, i64>,
            split: i64,
            reviewed: bool,
        }
        let mut found: BTreeMap<i64, Card> = BTreeMap::new();
        let mut q = self.con.prepare("SELECT id,folder,name,status FROM groups")?;
        let mut rows = q.query([])?;
        while let Some(r) = rows.next()? {
            let card = Card { id: r.get(0)?, folder: r.get(1)?, name: r.get(2)?, status: r.get(3)?, ..Card::default() };
            found.insert(card.id, card);
        }
        let mut q = self.con.prepare(
            "SELECT m.group_id,n.id,n.path FROM members m JOIN nodes n ON n.id=m.node_id
             WHERE m.role='project' AND n.present=1 ORDER BY n.path",
        )?;
        let mut rows = q.query([])?;
        while let Some(r) = rows.next()? {
            if let Some(card) = found.get_mut(&r.get(0)?) {
                card.ids.push(r.get(1)?);
                card.paths.push(r.get(2)?);
            }
        }
        let mut q = self.con.prepare(
            "SELECT m.group_id,m.role,SUM(n.size) FROM members m JOIN nodes n ON n.id=m.node_id
             WHERE n.present=1 GROUP BY m.group_id,m.role",
        )?;
        let mut rows = q.query([])?;
        while let Some(r) = rows.next()? {
            if let Some(card) = found.get_mut(&r.get(0)?) {
                card.totals.insert(r.get(1)?, r.get(2)?);
            }
        }
        let split: HashSet<i64> = self.broken()?.iter().filter_map(|b| b["clip_id"].as_i64()).collect();
        let mut q = self.con.prepare("SELECT group_id FROM members WHERE node_id=?1")?;
        for &clip in &split {
            for group in q.query_map([clip], |r| r.get(0))? {
                if let Some(card) = found.get_mut(&group?) {
                    card.split += 1;
                }
            }
        }
        let matched: HashSet<i64> = if filtered {
            self.id_list("SELECT DISTINCT group_id FROM members WHERE node_id IN (SELECT id FROM temp.hit)", &[])?
                .into_iter()
                .collect()
        } else {
            HashSet::new()
        };

        let base = if under.is_empty() { Vec::new() } else { below(under).0 };
        let (mut out, mut todo) = (Vec::new(), 0);
        let mut folders: BTreeMap<Vec<u8>, (i64, i64)> = BTreeMap::new();
        for mut card in found.into_values() {
            if card.ids.is_empty() || (filtered && !matched.contains(&card.id)) || !below(&card.folder).0.starts_with(&base) {
                continue;
            }
            card.reviewed = true;
            for &i in &card.ids {
                card.reviewed &= self.nearest(&decided, i)?.is_some();
            }
            todo += i64::from(!card.reviewed);
            if (review == "todo" && card.reviewed) || (review == "done" && !card.reviewed) {
                continue;
            }
            if card.folder.len() > base.len() {
                let child = card.folder[base.len()..].split(|&c| c == b'/').next().unwrap_or(b"");
                if !child.is_empty() {
                    let entry = folders.entry(child.to_vec()).or_default();
                    entry.0 += 1;
                    entry.1 += i64::from(!card.reviewed);
                }
            }
            out.push(card);
        }
        let size = |c: &Card| c.totals.values().sum::<i64>();
        match sort {
            "unused" => out.sort_by_cached_key(|c| (-c.totals.get("unused").copied().unwrap_or(0), c.folder.clone())),
            "size" => out.sort_by_key(|c| -size(c)),
            "name" => out.sort_by_cached_key(|c| c.name.to_lowercase()),
            "split" => out.sort_by_cached_key(|c| (-c.split, c.name.to_lowercase())),
            _ => out.sort_by(|a, b| a.folder.cmp(&b.folder)),
        }

        let bin = db::folders(self.con)?.1;
        let order = ["project", "unused", "unknown", "outside", "used", "file"];
        let total = out.len();
        let mut page = Vec::new();
        for card in out.into_iter().take(limit) {
            // files are only read for the cards on screen
            let mut files: Vec<(bool, usize, i64, i64, Value)> = Vec::new();
            let mut q = self.con.prepare_cached(
                "SELECT n.id,m.role,n.path,e.vpath,e.size,e.dele,n.born FROM members m
                 JOIN nodes n ON n.id=m.node_id JOIN eff e ON e.id=n.id WHERE m.group_id=?1 AND n.present=1",
            )?;
            let mut rows = q.query([card.id])?;
            let mut hit = if filtered { Some(self.con.prepare_cached("SELECT 1 FROM temp.hit WHERE id=?1")?) } else { None };
            while let Some(r) = rows.next()? {
                let id: i64 = r.get(0)?;
                if let Some(hit) = hit.as_mut() {
                    if !hit.exists([id])? {
                        continue;
                    }
                }
                let role: String = r.get(1)?;
                let (path, vpath, bytes, gone): (Vec<u8>, Vec<u8>, i64, bool) = (r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?);
                let broke = split.contains(&id);
                let rank = order.iter().position(|o| *o == role).unwrap_or(order.len());
                let row = json!({ "id": id, "role": role, "path": name(&path),
                    "planned": name(&final_place(&bin, &path, &vpath, gone)), "size": bytes, "delete": gone,
                    "born": r.get::<_, Option<f64>>(6)?, "split": broke,
                    "suggested": self.suggested(id)?.map(|s| name(&s)) });
                files.push((!broke, rank, -bytes, id, row));
            }
            files.sort_by_key(|f| (f.0, f.1, f.2));
            let ids: Vec<i64> = files.iter().map(|f| f.3).collect();
            let totals: Map<String, Value> = card.totals.iter().map(|(k, v)| (k.clone(), (*v).into())).collect();
            page.push(json!({
                "id": card.id, "folder": name(&card.folder), "name": card.name, "status": card.status,
                "reviewed": card.reviewed, "split": card.split, "project_ids": card.ids, "totals": totals,
                "count": files.len(), "size": size(&card), "ids": ids,
                "files": files.into_iter().take(200).map(|f| f.4).collect::<Vec<_>>(),
                "projects": card.paths.iter().take(20).map(|p| last(&name(p)).to_string()).collect::<Vec<_>>(),
                "place": self.place_of_project(&card.folder, card.ids[0])?,
            }));
        }
        let mut listed: Vec<_> = folders.into_iter().collect();
        listed.sort_by_cached_key(|f| (-f.1 .1, f.0.to_ascii_lowercase()));
        let more = listed.len().saturating_sub(2000);
        let folders: Vec<Value> = listed
            .into_iter()
            .take(2000)
            .map(|(n, (c, t))| json!({ "name": name(&n), "count": c, "todo": t }))
            .collect();
        Ok(json!({ "total": total, "todo": todo, "groups": page, "folders": folders, "more_folders": more }))
    }

    /// The edits that put split clips back where their projects look for them.
    pub fn rejoin_edits(&self, ids: &[i64]) -> Result<Vec<crate::plan::Edit>> {
        let homes: HashMap<i64, String> = self
            .broken()?
            .into_iter()
            .filter_map(|b| Some((b["clip_id"].as_i64()?, b["home"].as_str()?.to_string())))
            .collect();
        let mut out = Vec::new();
        for id in ids {
            if let Some(home) = homes.get(id) {
                out.push(crate::plan::edit(*id, "dest", Some(&enc(&raw(home)))));
                out.push(crate::plan::edit(*id, "delete", Some("0")));
            }
        }
        Ok(out)
    }
}

fn parts(path: &[u8]) -> Vec<&[u8]> {
    path.split(|&c| c == b'/').filter(|p| !p.is_empty()).collect()
}

/// The way from a folder to a path, as parts.
fn relative<'a>(path: &'a [u8], from: &[u8]) -> Vec<&'a [u8]> {
    let (to, from) = (parts(path), parts(from));
    let same = to.iter().zip(&from).take_while(|(a, b)| a == b).count();
    std::iter::repeat_n(&b".."[..], from.len() - same).chain(to[same..].iter().copied()).collect()
}

/// Where the plan puts a file.
fn final_place(bin: &[u8], path: &[u8], vpath: &[u8], gone: bool) -> Vec<u8> {
    if gone && !path.starts_with(&below(bin).0) { [bin, b"/", path].concat() } else { vpath.to_vec() }
}
