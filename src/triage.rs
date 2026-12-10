//! Deciding many sets at once: your keeper rules, and "the same for all like this". Both only
//! touch sets nothing has marked yet, preview before marking, and are one undo step.
use std::collections::{BTreeMap, HashSet};

use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};

use crate::browse::{name, raw};
use crate::folders::in_package;
use crate::plan::{edit, Applied, Edit, Model};
use crate::projects::parent;
use crate::{db, Result};

const KINDS: [&str; 7] = ["protected", "sorted", "folder", "avoid", "oldest", "newest", "shortest"];

#[derive(Clone)]
pub struct Rule {
    kind: String,
    folder: Vec<u8>,
}

#[derive(Clone)]
struct Copy_ {
    id: i64,
    path: Vec<u8>,
    born: f64,
}

fn inside(path: &[u8], folder: &[u8]) -> bool {
    path.strip_prefix(folder).is_some_and(|rest| rest.is_empty() || rest[0] == b'/')
}

fn any(path: &[u8], folders: &[Vec<u8>]) -> bool {
    folders.iter().any(|f| inside(path, f))
}

/// Narrow the copies rule by rule. Returns the one left and the rule that settled it.
fn choose<'a>(rules: &[Rule], copies: &'a [Copy_], sorted: &[u8], protected: &[Vec<u8>]) -> Option<(&'a Copy_, usize)> {
    let mut left: Vec<&Copy_> = copies.iter().collect();
    for (at, rule) in rules.iter().enumerate() {
        let best: Vec<&Copy_> = match rule.kind.as_str() {
            "protected" => left.iter().filter(|c| any(&c.path, protected)).copied().collect(),
            "sorted" => left.iter().filter(|c| inside(&c.path, sorted)).copied().collect(),
            "folder" => left.iter().filter(|c| inside(&c.path, &rule.folder)).copied().collect(),
            "avoid" => left.iter().filter(|c| !inside(&c.path, &rule.folder)).copied().collect(),
            "oldest" => {
                let first = left.iter().filter(|c| c.born > 0.0).map(|c| c.born).fold(f64::MAX, f64::min);
                left.iter().filter(|c| c.born == first).copied().collect()
            }
            "newest" => {
                let last = left.iter().map(|c| c.born).fold(0.0, f64::max);
                left.iter().filter(|c| last > 0.0 && c.born == last).copied().collect()
            }
            _ => {
                let short = left.iter().map(|c| c.path.len()).min().unwrap_or(0);
                left.iter().filter(|c| c.path.len() == short).copied().collect()
            }
        };
        if !best.is_empty() {
            left = best;
        }
        if left.len() == 1 {
            return Some((left[0], at));
        }
    }
    None
}

#[derive(Default, Clone)]
struct Count {
    sets: i64,
    files: i64,
    bytes: i64,
}

impl Count {
    fn json(&self) -> Value {
        json!({ "sets": self.sets, "files": self.files, "bytes": self.bytes })
    }
}

impl Model<'_> {
    pub fn keeper_rules(&self) -> Result<Value> {
        let saved = self.meta("keeper_rules")?.and_then(|s| serde_json::from_str::<Value>(&s).ok());
        Ok(saved.unwrap_or_else(|| json!([{ "kind": "protected" }, { "kind": "sorted" }, { "kind": "shortest" }])))
    }

    fn parse_rules(list: &Value) -> Result<Vec<Rule>> {
        let list = list.as_array().ok_or("No rules")?;
        if list.len() > 20 {
            return Err("At most 20 rules".into());
        }
        list.iter()
            .map(|r| {
                let kind = r["kind"].as_str().unwrap_or("").to_string();
                let folder = raw(r["folder"].as_str().unwrap_or("").trim_matches('/'));
                if !KINDS.contains(&kind.as_str()) {
                    return Err("Unknown rule".into());
                }
                if (kind == "folder" || kind == "avoid") && folder.is_empty() {
                    return Err("Name the folder for that rule".into());
                }
                Ok(Rule { kind, folder })
            })
            .collect()
    }

    pub fn save_keeper_rules(&self, list: &Value) -> Result<()> {
        Self::parse_rules(list)?;
        self.set_meta("keeper_rules", &list.to_string())
    }

    fn used_files(&self) -> Result<HashSet<i64>> {
        Ok(self.ids("SELECT node_id FROM refs")?.into_iter().collect())
    }

    fn anything_marked(&self, path: &[u8]) -> Result<bool> {
        let (low, high) = crate::plan::below(path);
        Ok(self
            .con
            .prepare_cached(
                "SELECT 1 FROM nodes n CROSS JOIN eff e ON e.id=n.id WHERE e.dele=1 AND (n.path=?1 OR (n.path>=?2 AND n.path<?3)) LIMIT 1",
            )?
            .exists(params![path, low, high])?)
    }

    /// Work out what the rules would mark. Folder sets first, then single files.
    fn by_rules(&self, rules: &[Rule]) -> Result<(Vec<Edit>, Vec<Count>, i64)> {
        let guard = self.guard()?;
        let sorted = db::folders(self.con)?.0;
        let used = self.used_files()?;
        let mut counts = vec![Count::default(); rules.len()];
        let mut open = 0;
        let mut edits = Vec::new();
        let (mut thrown, mut kept): (Vec<Vec<u8>>, Vec<Vec<u8>>) = (Vec::new(), Vec::new());
        let regen = self.regen_paths()?;
        let sets: Vec<(i64, String)> = self
            .con
            .prepare("SELECT id,kind FROM folder_sets WHERE kind IN ('identical','same','contained') ORDER BY bytes DESC, id")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (set, kind) in sets {
            let members: Vec<(Copy_, i64, i64, bool)> = self
                .con
                .prepare_cached(
                    "SELECT n.id,n.path,COALESCE(n.born,0),m.files,m.size,m.role='holder' FROM folder_members m
                     JOIN nodes n ON n.id=m.node_id AND n.present=1 WHERE m.set_id=?1",
                )?
                .query_map([set], |r| Ok((Copy_ { id: r.get(0)?, path: r.get(1)?, born: r.get(2)? }, r.get(3)?, r.get(4)?, r.get(5)?)))?
                .collect::<rusqlite::Result<_>>()?;
            if members.len() < 2 || members.iter().any(|m| any(&m.0.path, &thrown)) {
                continue;
            }
            let mut touched = false;
            for m in &members {
                touched |= self.anything_marked(&m.0.path)?;
            }
            if touched {
                continue;
            }
            let copies: Vec<Copy_> = members.iter().map(|m| m.0.clone()).collect();
            let Some((keep, rule)) = choose(rules, &copies, &sorted, &guard.protected) else {
                open += 1;
                continue;
            };
            // only the folder that holds everything can be the one kept
            if kind == "contained" && !members.iter().any(|m| m.3 && m.0.id == keep.id) {
                open += 1;
                continue;
            }
            let mut marked = false;
            for (c, files, size, _) in members.iter().filter(|m| m.0.id != keep.id) {
                if guard.why(&c.path).is_some()
                    || any(&c.path, &kept)
                    || inside(&c.path, &keep.path)
                    || inside(&keep.path, &c.path)
                    || self.refusal(c.id, &c.path, &thrown, None, false, &regen)?.is_some()
                {
                    continue;
                }
                edits.push(edit(c.id, "delete", Some("1")));
                thrown.push(c.path.clone());
                kept.push(keep.path.clone());
                marked = true;
                counts[rule].files += files;
                counts[rule].bytes += size;
            }
            counts[rule].sets += i64::from(marked);
        }
        // single files, one set at a time in hash order
        let mut q = self.con.prepare(
            "SELECT n.sample_hash,n.id,n.path,COALESCE(n.born,0),n.size,e.dele FROM nodes n JOIN eff e ON e.id=n.id
             WHERE n.present=1 AND n.sample_hash IN (SELECT sample_hash FROM nodes WHERE present=1 AND sample_hash IS NOT NULL
               GROUP BY sample_hash HAVING COUNT(DISTINCT dev||':'||inode)>1)
             ORDER BY n.sample_hash",
        )?;
        let mut rows = q.query([])?;
        let (mut digest, mut set): (String, Vec<(Copy_, i64, bool)>) = (String::new(), Vec::new());
        loop {
            let next = match rows.next()? {
                Some(r) => Some((
                    r.get::<_, String>(0)?,
                    (Copy_ { id: r.get(1)?, path: r.get(2)?, born: r.get(3)? }, r.get::<_, i64>(4)?, r.get::<_, bool>(5)?),
                )),
                None => None,
            };
            if next.as_ref().is_none_or(|(d, _)| *d != digest) && !set.is_empty() {
                // nothing marked yet, here or by the folders above
                if !set.iter().any(|f| f.2 || any(&f.0.path, &thrown)) {
                    // a copy a kept folder or a project relies on stays; so does one inside a package
                    let stays = |c: &Copy_| {
                        used.contains(&c.id) || in_package(&c.path) || guard.why(&c.path).is_some() || any(&c.path, &kept)
                    };
                    if set.iter().any(|f| !stays(&f.0)) {
                        let copies: Vec<Copy_> = set.iter().map(|f| f.0.clone()).collect();
                        match choose(rules, &copies, &sorted, &guard.protected) {
                            Some((keep, rule)) => {
                                let mut marked = false;
                                for (c, size, _) in set.iter().filter(|f| f.0.id != keep.id && !stays(&f.0)) {
                                    edits.push(edit(c.id, "delete", Some("1")));
                                    marked = true;
                                    counts[rule].files += 1;
                                    counts[rule].bytes += size;
                                }
                                counts[rule].sets += i64::from(marked);
                            }
                            None => open += 1,
                        }
                    }
                }
                set.clear();
            }
            let Some((d, file)) = next else { break };
            digest = d;
            set.push(file);
        }
        Ok((edits, counts, open))
    }

    /// What the rules would do, rule by rule.
    pub fn preview_rules(&self, list: &Value) -> Result<Value> {
        let rules = Self::parse_rules(list)?;
        let (edits, counts, open) = self.by_rules(&rules)?;
        Ok(json!({ "rules": counts.iter().map(Count::json).collect::<Vec<_>>(), "marks": edits.len(), "open": open }))
    }

    pub fn run_rules(&self) -> Result<Applied> {
        self.refresh()?;
        let rules = Self::parse_rules(&self.keeper_rules()?)?;
        let (edits, _, _) = self.by_rules(&rules)?;
        self.apply("user", "Keeper rules", &edits)
    }

    /// The (removed from, kept in) folder pairs of one change.
    fn pairs(&self, change: i64) -> Result<(HashSet<(Vec<u8>, Vec<u8>)>, HashSet<(Vec<u8>, Vec<u8>)>)> {
        let marked: Vec<(i64, Vec<u8>, String, Option<String>)> = self
            .con
            .prepare(
                "SELECT n.id,n.path,n.kind,n.sample_hash FROM changes c JOIN nodes n ON n.id=c.node_id
                 WHERE c.set_id=?1 AND c.field='delete' AND c.new='1' LIMIT 500",
            )?
            .query_map([change], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let (mut files, mut folders) = (HashSet::new(), HashSet::new());
        for (id, path, kind, digest) in marked {
            let others: Vec<Vec<u8>> = if kind == "dir" {
                self.con
                    .prepare_cached(
                        "SELECT n.path FROM folder_members a JOIN folder_members b ON b.set_id=a.set_id AND b.node_id<>a.node_id
                         JOIN folder_sets s ON s.id=a.set_id AND (s.kind IN ('identical','same') OR (s.kind='contained' AND a.role='inside'))
                         JOIN nodes n ON n.id=b.node_id JOIN eff e ON e.id=n.id WHERE a.node_id=?1 AND e.dele=0",
                    )?
                    .query_map([id], |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()?
            } else if let Some(digest) = digest {
                self.con
                    .prepare_cached(
                        "SELECT n.path FROM nodes n JOIN eff e ON e.id=n.id WHERE n.sample_hash=?1 AND n.id<>?2 AND n.present=1 AND e.dele=0",
                    )?
                    .query_map(params![digest, id], |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()?
            } else {
                Vec::new()
            };
            // only a clear pair counts: one copy left
            if let [kept] = &others[..] {
                let pair = (parent(&path).to_vec(), parent(kept).to_vec());
                if pair.0 != pair.1 {
                    if kind == "dir" { folders.insert(pair) } else { files.insert(pair) };
                }
            }
        }
        Ok((files, folders))
    }

    fn like(&self, change: i64) -> Result<(Vec<Edit>, Count, BTreeMap<String, String>)> {
        let guard = self.guard()?;
        let used = self.used_files()?;
        let (files, folders) = self.pairs(change)?;
        let (mut edits, mut count) = (Vec::new(), Count::default());
        let mut shown = BTreeMap::new();
        let mut thrown: Vec<Vec<u8>> = Vec::new();
        let regen = self.regen_paths()?;
        for (from, to) in &folders {
            let sets: Vec<(i64, Vec<u8>, Vec<u8>, i64, i64)> = self
                .con
                .prepare(
                    "SELECT x.id,x.path,y.path,a.files,a.size FROM folder_members a
                     JOIN folder_sets s ON s.id=a.set_id AND (s.kind IN ('identical','same') OR (s.kind='contained' AND a.role='inside'))
                     JOIN folder_members b ON b.set_id=a.set_id AND b.node_id<>a.node_id
                     JOIN nodes x ON x.id=a.node_id AND x.present=1 JOIN nodes y ON y.id=b.node_id AND y.present=1",
                )?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
                .collect::<rusqlite::Result<_>>()?;
            for (id, gone, keep, n, size) in sets {
                if parent(&gone) != &from[..] || parent(&keep) != &to[..] || any(&gone, &thrown) || any(&keep, &thrown) {
                    continue;
                }
                if self.anything_marked(&gone)? || self.anything_marked(&keep)? || guard.why(&gone).is_some()
                    || self.refusal(id, &gone, &thrown, None, false, &regen)?.is_some()
                {
                    continue;
                }
                edits.push(edit(id, "delete", Some("1")));
                thrown.push(gone);
                count.sets += 1;
                count.files += n;
                count.bytes += size;
                shown.insert(name(from), name(to));
            }
        }
        for (from, to) in &files {
            let (low, high) = if from.is_empty() { (Vec::new(), vec![0xff; 8]) } else { crate::plan::below(from) };
            let found: Vec<(i64, Vec<u8>, String, i64)> = self
                .con
                .prepare(
                    "SELECT n.id,n.path,n.sample_hash,n.size FROM nodes n JOIN eff e ON e.id=n.id
                     WHERE n.path>=?1 AND n.path<?2 AND n.present=1 AND +n.sample_hash IS NOT NULL AND e.dele=0",
                )?
                .query_map(params![low, high], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
                .collect::<rusqlite::Result<_>>()?;
            for (id, path, digest, size) in found {
                if parent(&path) != &from[..] || used.contains(&id) || in_package(&path) || guard.why(&path).is_some() || any(&path, &thrown) {
                    continue;
                }
                let copies: Vec<(Vec<u8>, bool)> = self
                    .con
                    .prepare_cached("SELECT n.path,e.dele FROM nodes n JOIN eff e ON e.id=n.id WHERE n.sample_hash=?1 AND n.id<>?2 AND n.present=1")?
                    .query_map(params![digest, id], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<rusqlite::Result<_>>()?;
                // untouched so far, and a copy stays in the folder you keep
                if copies.iter().any(|c| c.1) || !copies.iter().any(|c| parent(&c.0) == &to[..] && !any(&c.0, &thrown)) {
                    continue;
                }
                edits.push(edit(id, "delete", Some("1")));
                count.sets += 1;
                count.files += 1;
                count.bytes += size;
                shown.insert(name(from), name(to));
            }
        }
        Ok((edits, count, shown))
    }

    /// "212 more like this": what the same choice would mark elsewhere in the same folders.
    pub fn like_preview(&self, change: i64) -> Result<Value> {
        let known: Option<i64> = self.con.query_row("SELECT id FROM change_sets WHERE id=?1", [change], |r| r.get(0)).optional()?;
        known.ok_or("No such change")?;
        let (_, count, shown) = self.like(change)?;
        let mut out = count.json();
        out["pairs"] = shown.iter().take(5).map(|(f, t)| json!({ "from": f, "to": t })).collect();
        Ok(out)
    }

    pub fn like_apply(&self, change: i64) -> Result<Applied> {
        self.refresh()?;
        let (edits, _, _) = self.like(change)?;
        self.apply("user", "The same for all like this", &edits)
    }
}
