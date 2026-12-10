//! "Apply" and "Apply all" on the clear-out pages: put the app's suggestion into the active version for
//! the picked items, or for everything the page's filters match that you have not answered.

use std::collections::{HashMap, HashSet};

use serde_json::{json, Value};

use crate::api::{flag, number, text, within};
use crate::browse::raw;
use crate::plan::{below, edit, Edit, Model};
use crate::Result;

impl Model<'_> {
    pub fn apply_page(&self, a: &Value) -> Result<Value> {
        self.refresh()?;
        let picked: HashSet<i64> = a["ids"].as_array().into_iter().flatten().filter_map(number).collect();
        let under = raw(text(a, "under"));
        let (edits, left, label) = match text(a, "page") {
            "duplicates" => self.apply_duplicates(a, &picked, &under)?,
            "deletions" => self.apply_deletes(a, &picked)?,
            "leftovers" => {
                let (open, answered) = self.leftover_ids(text(a, "part"))?;
                let take: Vec<i64> = open.into_iter().filter(|i| picked.is_empty() || picked.contains(i)).collect();
                let left = picked.iter().filter(|i| answered.contains(i)).count();
                (take.into_iter().map(|i| edit(i, "delete", Some("1"))).collect(), left, "Apply: leftovers")
            }
            _ => return Err("Nothing to apply on this page".into()),
        };
        let (mut files, mut bytes) = (0i64, 0i64);
        let mut one = self.con.prepare("SELECT path,kind='dir',COALESCE(size,0) FROM nodes WHERE id=?1")?;
        let mut all = self.con.prepare("SELECT COUNT(*),COALESCE(SUM(size),0) FROM nodes WHERE present=1 AND kind='file' AND path>=?1 AND path<?2")?;
        for e in &edits {
            let (path, dir, size): (Vec<u8>, bool, i64) = one.query_row([e.node], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            let (n, s) = if dir {
                let (low, high) = below(&path);
                all.query_row([low, high], |r| Ok((r.get(0)?, r.get(1)?)))?
            } else {
                (1, size)
            };
            files += n;
            bytes += s;
        }
        let done = self.apply_as("user", label, &edits, &HashMap::new(), flag(&a["dry"]))?;
        Ok(json!({ "items": edits.len(), "files": files, "bytes": bytes, "left": left,
                   "changes": done.changes, "change_set": done.change_set }))
    }

    /// The suggested copy stays; the others of each undecided set go to Trash.
    fn apply_duplicates(&self, a: &Value, picked: &HashSet<i64>, under: &[u8]) -> Result<(Vec<Edit>, usize, &'static str)> {
        let (singles, folders) = self.suggestions()?;
        let mut asked = a.clone();
        asked["todo"] = json!(true); // never overturn an answer
        within(self, &asked, "duplicates", true)?;
        let listed: Vec<(i64, String)> = self
            .con
            .prepare("SELECT n.id,n.sample_hash FROM temp.hit t JOIN nodes n ON n.id=t.id WHERE n.sample_hash IS NOT NULL")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let chosen: HashSet<&String> = listed.iter().filter(|l| picked.is_empty() || picked.contains(&l.0)).map(|l| &l.1).collect();
        let sets: HashMap<i64, &String> = listed.iter().filter(|l| chosen.contains(&l.1)).map(|l| (l.0, &l.1)).collect();
        let mut edits: Vec<Edit> = singles.into_iter().filter(|e| e.field == "delete" && sets.contains_key(&e.node)).collect();
        let answered: HashSet<&String> = edits.iter().map(|e| sets[&e.node]).collect();
        let mut left = chosen.len() - answered.len();
        // whole repeating folders, only when you are looking at the page unfiltered
        let plain = picked.is_empty() && a["filter"].as_object().is_none_or(|f| f.values().all(|v| v.is_null() || v == ""));
        if plain {
            let (low, high) = below(under);
            let mut path = self.con.prepare("SELECT path FROM nodes WHERE id=?1")?;
            for e in folders {
                let p: Vec<u8> = path.query_row([e.node], |r| r.get(0))?;
                if under.is_empty() || (p >= low && p < high) {
                    left = left.saturating_sub(1);
                    edits.push(e);
                }
            }
        }
        Ok((edits, left, "Apply: duplicates"))
    }

    /// Mark for Trash what the Deletes list shows and the index would suggest removing.
    fn apply_deletes(&self, a: &Value, picked: &HashSet<i64>) -> Result<(Vec<Edit>, usize, &'static str)> {
        let (singles, _) = self.suggestions()?;
        let mut asked = a.clone();
        asked["todo"] = json!(true);
        within(self, &asked, "deletes", true)?;
        let score = number(&a["min_score"]).unwrap_or(0);
        let listed = self.listed_deletes(text(a, "category"), flag(&a["marked"]), score)?;
        let listed: HashSet<i64> = listed.into_iter().filter(|i| picked.is_empty() || picked.contains(i)).collect();
        let suggested: HashSet<i64> = singles.iter().filter(|e| e.field == "delete").map(|e| e.node).collect();
        // picked by hand also covers things the index only flags, as long as nothing holds them
        let guard = self.guard()?;
        let used: HashSet<i64> = self.ids("SELECT node_id FROM refs")?.into_iter().collect();
        let mut path = self.con.prepare("SELECT path,sample_hash FROM nodes WHERE id=?1")?;
        let mut copies = self.con.prepare("SELECT id FROM nodes WHERE sample_hash=?1 AND present=1")?;
        let mut gone = self.con.prepare("SELECT dele FROM eff WHERE id=?1")?;
        let mut order: Vec<i64> = listed.iter().copied().collect();
        order.sort_unstable();
        let (mut taking, mut left) = (HashSet::new(), 0);
        for id in order {
            let (p, digest): (Vec<u8>, Option<String>) = path.query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))?;
            let mut ok = suggested.contains(&id) || (!picked.is_empty() && !used.contains(&id) && guard.why(&p).is_none());
            if let (true, Some(digest)) = (ok, digest) {
                // never the last copy
                let set: Vec<i64> = copies.query_map([digest], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
                if set.len() > 1 {
                    let mut stays = false;
                    for other in set.iter().filter(|&&o| o != id && !taking.contains(&o)) {
                        stays |= !gone.query_row([other], |r| r.get::<_, bool>(0)).unwrap_or(true);
                    }
                    ok = stays;
                }
            }
            if ok {
                taking.insert(id);
            } else {
                left += 1;
            }
        }
        let mut edits: Vec<i64> = taking.into_iter().collect();
        edits.sort_unstable();
        Ok((edits.into_iter().map(|i| edit(i, "delete", Some("1"))).collect(), left, "Apply: deletes"))
    }
}
