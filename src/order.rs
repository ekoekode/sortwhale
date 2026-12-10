//! One search, filter and sort for the Files page and the tools (`filter` and `order` in a request).
use std::cmp::Ordering;
use std::collections::HashSet;

use serde_json::Value;

use crate::plan::{below, Model};
use crate::Result;

/// The files a filter matches.
pub struct Matching {
    ids: HashSet<i64>,
    paths: Vec<Vec<u8>>, // sorted, so a folder can ask whether anything in it matches
}

impl Matching {
    pub fn file(&self, id: i64) -> bool {
        self.ids.contains(&id)
    }

    /// A file that matches, or a folder holding one.
    pub fn has(&self, id: i64, path: &[u8]) -> bool {
        if self.ids.contains(&id) {
            return true;
        }
        let low = below(path).0;
        let at = self.paths.partition_point(|p| *p < low);
        self.paths.get(at).is_some_and(|p| p.starts_with(&low))
    }
}

/// The sort keys asked for, each with +1 or -1.
pub fn keys(a: &Value) -> Vec<(String, i64)> {
    a["order"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|k| Some((k[0].as_str().filter(|s| !s.is_empty())?.to_string(), if k[1].as_i64() == Some(-1) { -1 } else { 1 })))
        .take(2)
        .collect()
}

#[derive(Default, Clone)]
pub struct Facts {
    pub name: Vec<u8>,
    pub path: Vec<u8>,
    pub size: i64,
    pub files: i64,
    pub modified: f64,
    pub created: f64,
    pub rate: i64,
}

pub fn compare(keys: &[(String, i64)], a: &Facts, b: &Facts) -> Ordering {
    for (key, way) in keys {
        let found = match key.as_str() {
            "name" => a.name.cmp(&b.name),
            "folder" => a.path.cmp(&b.path),
            "size" => a.size.cmp(&b.size),
            "files" => a.files.cmp(&b.files),
            "modified" => a.modified.total_cmp(&b.modified),
            "created" => a.created.total_cmp(&b.created),
            "rate" => a.rate.cmp(&b.rate),
            _ => Ordering::Equal,
        };
        if found != Ordering::Equal {
            return if *way < 0 { found.reverse() } else { found };
        }
    }
    a.path.cmp(&b.path)
}

impl Model<'_> {
    /// What `a.filter` matches; None when nothing is filtered.
    pub fn matching(&self, a: &Value) -> Result<Option<Matching>> {
        if !a["filter"].is_object() || !self.hits(&crate::api::filter(a))? {
            return Ok(None);
        }
        let mut q = self.con.prepare("SELECT n.id,n.path FROM temp.hit h JOIN nodes n ON n.id=h.id")?;
        let mut rows = q.query([])?;
        let (mut ids, mut paths) = (HashSet::new(), Vec::new());
        while let Some(r) = rows.next()? {
            ids.insert(r.get(0)?);
            paths.push(r.get(1)?);
        }
        paths.sort_unstable();
        Ok(Some(Matching { ids, paths }))
    }

    /// Put `rows` in the order asked for; unchanged when none is. `of` gives a row's id and path.
    pub fn in_order<T>(&self, a: &Value, rows: &mut Vec<T>, of: impl Fn(&T) -> (i64, Vec<u8>)) -> Result<()> {
        let keys = keys(a);
        if keys.is_empty() {
            return Ok(());
        }
        crate::probe::prepare(self.con)?;
        let mut q = self.con.prepare(
            "SELECT COALESCE(e.size,0),COALESCE(n.mtime_ns/1e9,0),COALESCE(n.born,0),COALESCE(m.bit_rate,0)
             FROM nodes n JOIN eff e ON e.id=n.id LEFT JOIN media m ON m.node_id=n.id AND m.error IS NULL WHERE n.id=?1",
        )?;
        let mut held = Vec::with_capacity(rows.len());
        for row in rows.drain(..) {
            let (id, path) = of(&row);
            let name = path.rsplit(|&c| c == b'/').next().unwrap_or(&path).to_ascii_lowercase();
            let mut facts = q.query_row([id], |r| {
                Ok(Facts { size: r.get(0)?, modified: r.get(1)?, created: r.get(2)?, rate: r.get(3)?, ..Facts::default() })
            })?;
            (facts.name, facts.path) = (name, path);
            held.push((facts, row));
        }
        held.sort_by(|x, y| compare(&keys, &x.0, &y.0));
        rows.extend(held.into_iter().map(|x| x.1));
        Ok(())
    }
}
