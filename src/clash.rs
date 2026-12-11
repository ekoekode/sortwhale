//! A change that would put two files at one path is not saved. It is refused whole, so the page
//! can ask whether to rename them, leave them out, or change nothing. Only new clashes count.
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::fmt;

use rusqlite::OptionalExtension;
use serde_json::{json, Value};

use crate::browse::name;
use crate::organize::package_of;
use crate::plan::{enc, Edit, Key, Model, Said};
use crate::tree::lower;
use crate::Result;

#[derive(Clone, Copy, PartialEq)]
pub enum OnClash {
    /// not asked on behalf of the page: the plan shows the clash, as it always has
    Allow,
    Refuse,
    Rename,
    Skip,
}

thread_local! {
    static CHOICE: Cell<OnClash> = const { Cell::new(OnClash::Allow) };
}

/// The answer for this request, until it is dropped.
pub struct Choice;

impl Drop for Choice {
    fn drop(&mut self) {
        CHOICE.set(OnClash::Allow);
    }
}

pub fn choose(on: &str) -> Choice {
    CHOICE.set(match on {
        "rename" => OnClash::Rename,
        "skip" => OnClash::Skip,
        _ => OnClash::Refuse,
    });
    Choice
}

pub fn choice() -> OnClash {
    CHOICE.get()
}

/// Why a change was refused.
#[derive(Debug, Default)]
pub struct Clash {
    pub count: usize,
    pub paths: Vec<String>,
    /// (where it would go, the name it would be given)
    pub renames: Vec<(String, String)>,
    pub can_rename: bool,
    pub can_skip: bool,
}

impl fmt::Display for Clash {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let first = self.paths.first().map_or("", String::as_str);
        match self.count {
            1 => write!(f, "Nothing changed: two files would be at {first}"),
            n => write!(f, "Nothing changed: {n} files would collide, the first at {first}"),
        }
    }
}

impl std::error::Error for Clash {}

/// A file a change would collide: where it would be, and whether deleted.
pub type Hit = (i64, Vec<u8>, bool);
/// An edit about to be saved: what it is about, what was said, what will be.
pub type Todo = (Key, Option<Said>, Option<Said>);

fn split(path: &[u8]) -> (&[u8], &[u8]) {
    path.iter().rposition(|&c| c == b'/').map_or((b"", path), |i| (&path[..i], &path[i + 1..]))
}

/// "clip.mov" as "clip (2).mov".
fn numbered(leaf: &[u8], n: usize) -> Vec<u8> {
    let dot = leaf.iter().rposition(|&c| c == b'.').filter(|&i| i > 0).unwrap_or(leaf.len());
    [&leaf[..dot], format!(" ({n})").as_bytes(), &leaf[dot..]].concat()
}

/// What to do about a clash found inside a change that has not been saved yet.
pub struct Found {
    movers: Vec<i64>,
    renamed: Vec<(i64, Vec<u8>)>, // the whole new path
    report: Clash,
}

impl Model<'_> {
    pub(crate) fn clashing(&self) -> Result<Vec<Hit>> {
        let mut q = self.con.prepare("SELECT id,vpath,dele FROM eff WHERE conflict=1 AND isdir=0 ORDER BY vpath,id")?;
        let all = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
        Ok(all)
    }

    fn where_is(&self, id: i64) -> Result<Option<(Vec<u8>, bool)>> {
        Ok(self.con.query_row("SELECT vpath,dele FROM eff WHERE id=?1", [id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?)
    }

    /// Call while the change is applied but not committed. `old` is where each file was before it.
    pub(crate) fn weigh_clash(&self, new: &[Hit], old: &HashMap<i64, (Vec<u8>, bool)>) -> Result<Found> {
        // the ones this change brought there; one already in place is left alone
        let came: Vec<&Hit> = new.iter().filter(|h| old.get(&h.0).is_some_and(|was| *was != (h.1.clone(), h.2))).collect();
        let arriving: HashSet<i64> = came.iter().map(|h| h.0).collect();
        let settled: HashSet<Vec<u8>> = new.iter().filter(|h| !arriving.contains(&h.0)).map(|h| lower(&h.1)).collect();
        let mut met: HashSet<Vec<u8>> = HashSet::new();
        let movers: Vec<&Hit> = came
            .iter()
            .copied()
            // where two arrive at an empty place, the first keeps the name
            .filter(|h| {
                let key = lower(&h.1); // as the tree folds names
                settled.contains(&key) || !met.insert(key)
            })
            .collect();
        let mut taken: HashSet<(i64, Vec<u8>)> = HashSet::new();
        let mut renamed = Vec::new();
        let mut packaged = false;
        let mut exists = self.con.prepare("SELECT 1 FROM eff WHERE pdir=?1 AND lname=?2")?;
        for (id, vpath, _) in movers.iter().copied() {
            packaged |= package_of(vpath).is_some();
            let (folder, leaf) = split(vpath);
            let pdir: i64 = self.con.query_row("SELECT pdir FROM eff WHERE id=?1", [id], |r| r.get(0))?;
            for n in 2.. {
                let fresh = numbered(leaf, n);
                let folded = lower(&fresh);
                if !exists.exists(rusqlite::params![pdir, folded])? && taken.insert((pdir, folded)) {
                    renamed.push((*id, if folder.is_empty() { fresh } else { [folder, b"/", &fresh].concat() }));
                    break;
                }
            }
        }
        let shown: &[&Hit] = &movers;
        let paths: Vec<String> = if shown.is_empty() {
            new.iter().take(20).map(|h| name(&h.1)).collect()
        } else {
            shown.iter().take(20).map(|h| name(&h.1)).collect()
        };
        let renames = renamed.iter().zip(&movers).take(20).map(|((_, to), h)| (name(&h.1), name(split(to).1))).collect();
        let report = Clash {
            count: if movers.is_empty() { new.len() } else { movers.len() },
            paths,
            renames,
            // a file inside an editing package must keep its name, or the project loses it
            can_rename: !movers.is_empty() && !packaged,
            can_skip: !movers.is_empty(),
        };
        Ok(Found { movers: movers.iter().map(|h| h.0).collect(), renamed, report })
    }

    /// Clashes already in the plan, which a new index can bring: report them, or settle them by
    /// renaming what was planned to go there, or leaving it in Source.
    pub fn standing_clashes(&self, action: &str) -> Result<Value> {
        self.refresh()?;
        let new = self.clashing()?;
        let mut path = self.con.prepare("SELECT path FROM nodes WHERE id=?1")?;
        let mut old = HashMap::new();
        for hit in &new {
            old.insert(hit.0, (path.query_row([hit.0], |r| r.get::<_, Vec<u8>>(0))?, false));
        }
        let found = self.weigh_clash(&new, &old)?;
        let applied = match action {
            "rename" if found.report.can_rename => {
                let edits: Vec<Edit> = found.renamed.iter().map(|(id, to)| crate::plan::edit(*id, "dest", Some(&enc(to)))).collect();
                self.apply("user", "Rename clashing files", &edits)?
            }
            "source" if found.report.can_skip => {
                let paths: Vec<Vec<u8>> = found.movers.iter().filter_map(|id| old.remove(id)).map(|(p, _)| p).collect();
                self.put_back(&paths)?
            }
            "" => {
                let c = found.report;
                return Ok(json!({ "count": c.count, "paths": c.paths, "renames": c.renames, "rename": c.can_rename, "skip": c.can_skip }));
            }
            _ => return Err("That cannot be done for these files".into()),
        };
        Ok(json!({ "changes": applied.changes, "change_set": applied.change_set }))
    }

    /// Change what is about to be saved as chosen, or give back the refusal. Call after the
    /// attempt has been rolled back.
    pub(crate) fn settle(&self, line: i64, author: &str, todo: &mut Vec<Todo>, found: Found) -> Result<()> {
        let on = choice();
        if !((on == OnClash::Rename && found.report.can_rename) || (on == OnClash::Skip && found.report.can_skip)) {
            return Err(found.report.into());
        }
        let set = |todo: &mut Vec<Todo>, e: Edit| -> Result<()> {
            let key = (e.node, e.field);
            todo.retain(|t| t.0 != key);
            let old = self.said(line, key.0, &key.1)?;
            let new = e.value.map(|v| (v, author.to_string()));
            if new != old {
                todo.push((key, old, new));
            }
            Ok(())
        };
        if on == OnClash::Rename {
            for (id, to) in found.renamed {
                set(todo, crate::plan::edit(id, "dest", Some(&enc(&to))))?;
            }
            return Ok(());
        }
        // leave them where they were: drop what was said about them, and where a folder around
        // them is what moves, say their old place outright
        let mut parent = self.con.prepare("SELECT parent_id FROM nodes WHERE id=?1")?;
        for id in found.movers {
            todo.retain(|t| t.0 .0 != id);
            let carried: HashSet<&str> = {
                let mut out = HashSet::new();
                let mut at = id;
                while let Some(up) = parent.query_row([at], |r| r.get::<_, Option<i64>>(0))? {
                    out.extend(todo.iter().filter(|t| t.0 .0 == up).map(|t| if t.0 .1 == "delete" { "delete" } else { "dest" }));
                    at = up;
                }
                out
            };
            let Some((was, deleted)) = self.where_is(id)? else { continue };
            if carried.contains("dest") {
                set(todo, crate::plan::edit(id, "dest", Some(&enc(&was))))?;
            }
            if carried.contains("delete") {
                set(todo, crate::plan::edit(id, "delete", Some(if deleted { "1" } else { "0" })))?;
            }
        }
        Ok(())
    }
}
