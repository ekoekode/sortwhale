//! Odds and ends worth clearing: empty folders and files, "name (1)" twins beside an identical
//! original, and what appeared since the last scan. Worked out when asked, never marked unasked.
use std::collections::HashSet;

use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};

use crate::browse::name;
use crate::folders::in_package;
use crate::plan::{edit, Applied, Model};
use crate::projects::{is_package, parent};
use crate::{db, Result};

const SHOWN: usize = 500;

fn noise(name: &[u8]) -> bool {
    name == b".DS_Store" || name.starts_with(b"._") || name == b"Thumbs.db"
}

fn inside(path: &[u8], folder: &[u8]) -> bool {
    path.strip_prefix(folder).is_some_and(|rest| rest.is_empty() || rest[0] == b'/')
}

/// "clip (1).mov", "clip copy.mov" and "clip copy 2.mov" were probably "clip.mov".
pub fn original_of(name: &[u8]) -> Option<Vec<u8>> {
    let dot = name.iter().rposition(|&c| c == b'.').filter(|&i| i > 0).unwrap_or(name.len());
    let (stem, ext) = name.split_at(dot);
    let digits = |s: &[u8]| !s.is_empty() && s.len() <= 3 && s.iter().all(u8::is_ascii_digit);
    let base = if let Some(inner) = stem.strip_suffix(b")") {
        let open = inner.iter().rposition(|&c| c == b'(')?;
        digits(&inner[open + 1..]).then(|| inner[..open].strip_suffix(b" ")).flatten()?
    } else if let Some(base) = stem.strip_suffix(b" copy") {
        base
    } else {
        let space = stem.iter().rposition(|&c| c == b' ')?;
        digits(&stem[space + 1..]).then(|| stem[..space].strip_suffix(b" copy")).flatten()?
    };
    (!base.is_empty()).then(|| [base, ext].concat())
}

struct Left {
    id: i64,
    path: Vec<u8>,
    size: i64,
    beside: Option<Vec<u8>>,
}

impl Model<'_> {
    fn empty_folders(&self) -> Result<Vec<Left>> {
        let (sorted, bin) = db::folders(self.con)?;
        let recode = db::recode_folder(self.con)?;
        let mut holds: HashSet<Vec<u8>> = HashSet::new();
        let mut full = |path: &[u8]| {
            let mut up = parent(path);
            while !up.is_empty() && holds.insert(up.to_vec()) {
                up = parent(up);
            }
        };
        let mut folders: Vec<(i64, Vec<u8>)> = Vec::new();
        let mut q = self.con.prepare("SELECT id,path,kind,name FROM nodes NOT INDEXED WHERE present=1 AND path<>CAST('' AS BLOB)")?;
        let mut rows = q.query([])?;
        while let Some(r) = rows.next()? {
            let (path, kind): (Vec<u8>, String) = (r.get(1)?, r.get(2)?);
            if kind == "dir" {
                folders.push((r.get(0)?, path));
            } else if !noise(&r.get::<_, Vec<u8>>(3)?) {
                full(&path);
            }
        }
        // something the scan did not look into is not known to be empty
        let mut unread = Vec::new();
        let mut q = self.con.prepare(
            "SELECT path FROM issues WHERE scan_id=(SELECT MAX(id) FROM scans WHERE finished IS NOT NULL) AND type IN ('skipped','error')",
        )?;
        let mut rows = q.query([])?;
        while let Some(r) = rows.next()? {
            let path: Vec<u8> = r.get(0)?;
            if !path.ends_with(b"@eaDir") {
                full(&path);
                unread.push(path);
            }
        }
        holds.extend(unread);
        let empty: HashSet<&[u8]> = folders.iter().map(|f| &f.1[..]).filter(|p| !holds.contains(*p)).collect();
        Ok(folders
            .iter()
            .filter(|(_, p)| {
                empty.contains(&p[..])
                    && !empty.contains(parent(p))
                    && !in_package(p)
                    && !is_package(&String::from_utf8_lossy(p).to_lowercase())
                    && ![&sorted, &bin, &recode].iter().any(|m| inside(p, m))
            })
            .map(|(id, path)| Left { id: *id, path: path.clone(), size: 0, beside: None })
            .collect())
    }

    fn empty_files(&self) -> Result<Vec<Left>> {
        let mut q = self.con.prepare("SELECT id,path,name FROM nodes WHERE kind='file' AND present=1 AND size=0 ORDER BY path")?;
        let mut rows = q.query([])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            let path: Vec<u8> = r.get(1)?;
            if !noise(&r.get::<_, Vec<u8>>(2)?) && !in_package(&path) {
                out.push(Left { id: r.get(0)?, path, size: 0, beside: None });
            }
        }
        Ok(out)
    }

    fn twins(&self) -> Result<Vec<Left>> {
        let mut q = self.con.prepare(
            "SELECT id,path,name,size,sample_hash FROM nodes WHERE kind='file' AND present=1 AND sample_hash IS NOT NULL
             AND (instr(name,CAST(' (' AS BLOB))>0 OR instr(name,CAST(' copy' AS BLOB))>0) ORDER BY size DESC, path",
        )?;
        let mut same = self.con.prepare("SELECT 1 FROM nodes n JOIN eff e ON e.id=n.id WHERE n.path=?1 AND n.present=1 AND n.sample_hash=?2 AND e.dele=0")?;
        let mut rows = q.query([])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            let (path, leaf, digest): (Vec<u8>, Vec<u8>, String) = (r.get(1)?, r.get(2)?, r.get(4)?);
            let Some(original) = original_of(&leaf) else { continue };
            let up = parent(&path);
            let beside = if up.is_empty() { original } else { [up, b"/", &original].concat() };
            if !in_package(&path) && same.exists(params![beside, digest])? {
                out.push(Left { id: r.get(0)?, path, size: r.get(3)?, beside: Some(beside) });
            }
        }
        Ok(out)
    }

    /// The list, without what is already marked or held.
    fn leftover(&self, part: &str) -> Result<Vec<Left>> {
        Ok(self.sorted_leftovers(part)?.0)
    }

    /// Leftovers still to answer, and those already marked for Trash or to keep.
    fn sorted_leftovers(&self, part: &str) -> Result<(Vec<Left>, Vec<Left>)> {
        let found = match part {
            "folders" => self.empty_folders()?,
            "files" => self.empty_files()?,
            "twins" => self.twins()?,
            _ => return Err("Unknown list".into()),
        };
        let guard = self.guard()?;
        let used: HashSet<i64> = self.ids("SELECT node_id FROM refs")?.into_iter().collect();
        let mine = self.mine(&["delete"])?;
        let mut marked = self.con.prepare("SELECT dele FROM eff WHERE id=?1")?;
        let (mut open, mut answered) = (Vec::new(), Vec::new());
        for item in found {
            if used.contains(&item.id) {
                continue;
            }
            let gone: bool = marked.query_row([item.id], |r| r.get(0)).optional()?.unwrap_or(true);
            if gone || self.nearest(&mine, item.id)?.is_some() {
                answered.push(item);
            } else if guard.why(&item.path).is_none() {
                open.push(item);
            }
        }
        Ok((open, answered))
    }

    pub(crate) fn leftover_ids(&self, part: &str) -> Result<(Vec<i64>, HashSet<i64>)> {
        let (open, answered) = self.sorted_leftovers(part)?;
        Ok((open.into_iter().map(|l| l.id).collect(), answered.into_iter().map(|l| l.id).collect()))
    }

    pub fn leftovers(&self, part: &str, todo: bool) -> Result<Value> {
        let (mut found, answered) = self.sorted_leftovers(part)?;
        let hidden = if todo { answered.len() } else { 0 };
        if !todo {
            found.extend(answered);
        }
        let rows: Vec<Value> = found
            .iter()
            .take(SHOWN)
            .map(|l| json!({ "id": l.id, "path": name(&l.path), "size": l.size, "beside": l.beside.as_ref().map(|b| name(b)) }))
            .collect();
        Ok(json!({ "total": found.len(), "bytes": found.iter().map(|l| l.size).sum::<i64>(), "rows": rows, "hidden": hidden }))
    }

    /// Mark every leftover not yet answered: for Trash, or to keep.
    pub fn mark_leftovers(&self, part: &str, keep: bool) -> Result<Applied> {
        self.refresh()?;
        let value = if keep { "0" } else { "1" };
        let edits: Vec<_> = self.leftover(part)?.into_iter().map(|l| edit(l.id, "delete", Some(value))).collect();
        self.apply("user", if keep { "Keep leftovers" } else { "Clear leftovers" }, &edits)
    }

    /// Files first seen in the last finished scan, and which of them you already had.
    pub fn new_files(&self) -> Result<Value> {
        let latest: Option<i64> = self.con.query_row("SELECT MAX(id) FROM scans WHERE finished IS NOT NULL", [], |r| r.get(0))?;
        let latest = latest.unwrap_or(0);
        let had = "(SELECT o.path FROM nodes o WHERE o.sample_hash=n.sample_hash AND o.present=1 AND o.id<>n.id
                     AND COALESCE(o.first_scan,0)<?1 LIMIT 1)";
        let fresh = "FROM nodes n WHERE n.first_scan=?1 AND n.present=1 AND n.kind='file'
                     AND n.name<>CAST('.DS_Store' AS BLOB) AND substr(n.name,1,2)<>CAST('._' AS BLOB)";
        let (total, bytes): (i64, i64) =
            self.con.query_row(&format!("SELECT COUNT(*), COALESCE(SUM(n.size),0) {fresh}"), [latest], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let (known, known_bytes): (i64, i64) = self.con.query_row(
            &format!("SELECT COUNT(*), COALESCE(SUM(n.size),0) {fresh} AND n.sample_hash IS NOT NULL AND {had} IS NOT NULL"),
            [latest],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let mut q = self.con.prepare(&format!("SELECT n.id,n.path,n.size,{had} {fresh} ORDER BY n.size DESC, n.path LIMIT {SHOWN}"))?;
        let rows: Vec<Value> = q
            .query_map([latest], |r| {
                Ok(json!({ "id": r.get::<_, i64>(0)?, "path": name(&r.get::<_, Vec<u8>>(1)?), "size": r.get::<_, i64>(2)?,
                    "had": r.get::<_, Option<Vec<u8>>>(3)?.map(|p| name(&p)) }))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(json!({ "total": total, "bytes": bytes, "known": known, "known_bytes": known_bytes, "rows": rows }))
    }
}
