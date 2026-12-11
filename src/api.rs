//! The questions the web page asks, answered as JSON. Only reads here; changes are in
//! `writes`.
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde_json::{json, Value};

use crate::browse::{name, raw};
use crate::find::Filter;
use crate::plan::Model;
use crate::{db, Result};

/// A read-only look at a line that is not open: its own connection, with the browsable tree
/// built in temporary tables that stand in front of the real ones. Nothing is copied.
struct View {
    line: i64,
    stamp: String,
    con: Connection,
}

/// Routes whose answers take real work and only change when the data does.
const CACHED: [&str; 22] = ["summary", "branches", "sides", "stats", "tool_tree", "tool", "tool_media", "tool_moves", "tool_projects", "project_dates", "protected", "spare", "folder_sets", "duplicates", "folders", "years", "moves", "deletions", "projects", "media_summary", "recode_list", "list"];
const CACHE_ENTRIES: usize = 64;
const CACHE_BYTES: usize = 32_000_000; // the container has little memory, and a few lists are large

/// Answers shared by every connection that reads. Each is filed under the database's change
/// counter, so anything written by anyone makes the old ones miss. The oldest go first.
#[derive(Default)]
struct Saved {
    kept: std::collections::HashMap<String, (Value, usize)>,
    order: std::collections::VecDeque<String>,
    bytes: usize,
}

impl Saved {
    fn get(&self, key: &str) -> Option<Value> {
        self.kept.get(key).map(|k| k.0.clone())
    }

    fn put(&mut self, key: String, value: Value, size: usize) {
        if size > CACHE_BYTES || self.kept.contains_key(&key) {
            return;
        }
        while self.kept.len() >= CACHE_ENTRIES || self.bytes + size > CACHE_BYTES {
            let Some(old) = self.order.pop_front() else { break };
            self.bytes -= self.kept.remove(&old).map_or(0, |k| k.1);
        }
        self.bytes += size;
        self.order.push_back(key.clone());
        self.kept.insert(key, (value, size));
    }

    fn clear(&mut self) {
        *self = Saved::default();
    }
}

static SAVED: std::sync::LazyLock<std::sync::Mutex<Saved>> = std::sync::LazyLock::new(Default::default);

fn saved() -> std::sync::MutexGuard<'static, Saved> {
    SAVED.lock().unwrap_or_else(|e| e.into_inner())
}

/// SQLite's own count of committed writes, four bytes at offset 24 of the file (rollback journal).
fn changes_made(path: &Path) -> u32 {
    use std::os::unix::fs::FileExt;
    let mut b = [0u8; 4];
    let _ = std::fs::File::open(path).and_then(|f| f.read_exact_at(&mut b, 24));
    u32::from_be_bytes(b)
}

/// What an answer to this question depends on: this run of the server, which database, and how
/// many writes it has had. None for questions whose answer is not only the database's.
pub(crate) fn version(path: &Path, route: &str) -> Option<String> {
    static RUN: std::sync::LazyLock<(f64, u32)> = std::sync::LazyLock::new(|| (db::now(), std::process::id()));
    let writes = changes_made(path);
    (CACHED.contains(&route) && writes != 0)
        .then(|| blake3::hash(format!("{:?} {path:?} {writes}", *RUN).as_bytes()).to_hex()[..24].to_string())
}

pub struct Reader {
    path: PathBuf,
    view: Option<View>,
    /// the database's change counter at the last answer
    seen: String,
    /// the duplicate ranking kept in temp tables may be out of date: drop it before the next answer
    rank_stale: bool,
}

fn stamp(model: &Model, line: i64) -> Result<String> {
    let mut rows: Vec<_> = model.rows(line)?.into_iter().collect();
    rows.sort();
    let generation = model.meta("generation")?;
    Ok(blake3::hash(format!("{generation:?}{rows:?}").as_bytes()).to_hex().to_string())
}

impl Reader {
    pub fn new(path: &Path) -> Self {
        Reader { path: path.to_path_buf(), view: None, seen: String::new(), rank_stale: false }
    }

    /// The model to answer from: the open one, or a view of the line asked for.
    fn of<'a>(&'a mut self, model: &'a Model<'a>, wanted: &str) -> Result<Model<'a>> {
        let open = Model { con: model.con, view: None };
        if wanted.is_empty() {
            return Ok(open);
        }
        let line = model.id_of(wanted)?;
        if line == model.open_line()? {
            return Ok(open);
        }
        let stamp = stamp(model, line)?;
        if self.view.as_ref().is_none_or(|v| v.line != line || v.stamp != stamp) {
            self.view = None;
            let con = db::connect(&self.path)?;
            con.execute_batch(&crate::tree::SCHEMA.replace("CREATE TABLE", "CREATE TEMP TABLE"))?;
            let t = con.unchecked_transaction()?;
            Model { con: &con, view: Some(line) }.rebuild()?;
            t.commit()?;
            self.view = Some(View { line, stamp, con });
        }
        let view = self.view.as_ref().ok_or("no view")?;
        Ok(Model { con: &view.con, view: Some(line) })
    }

    /// Forget saved answers: call after anything that writes or re-indexes.
    pub fn forget(&mut self) {
        saved().clear();
        self.rank_stale = true;
    }

    pub fn answer(&mut self, model: &Model, route: &str, a: &Value) -> Result<Value> {
        model.refresh()?;
        let version = format!("{:?}:{}", self.path, changes_made(&self.path));
        if version != self.seen {
            self.rank_stale = true; // the duplicate ranking in this connection's temp tables is old
            self.seen = version.clone();
        }
        if std::mem::take(&mut self.rank_stale) {
            model.con.execute_batch("DROP TABLE IF EXISTS temp.rankkey")?;
        }
        let key = CACHED.contains(&route).then(|| format!("{version} {route} {a}"));
        if let Some(found) = key.as_ref().and_then(|k| saved().get(k)) {
            return Ok(found);
        }
        let on_view = matches!(route, "list" | "search" | "diff");
        let model = self.of(model, if on_view { text(a, "branch") } else { "" })?;
        let mut out = answer(&model, route, a)?;
        if flag(&a["both"]) {
            // how many there are with the decided ones too, so the page need not ask twice
            let mut rest = a.clone();
            if let Some(rest) = rest.as_object_mut() {
                for key in ["both", "todo", "state", "offset"] {
                    rest.remove(key);
                }
                if route == "projects" {
                    rest.insert("review".into(), "".into());
                    rest.insert("limit".into(), 1.into());
                }
            }
            out["all"] = answer(&model, route, &rest)?["total"].clone();
        }
        if let Some(key) = key {
            let size = out.to_string().len();
            saved().put(key, out.clone(), size);
        }
        Ok(out)
    }
}

pub(crate) fn text<'a>(a: &'a Value, key: &str) -> &'a str {
    a[key].as_str().unwrap_or("")
}

pub(crate) fn number(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_str()?.parse().ok())
}

pub(crate) fn flag(v: &Value) -> bool {
    v.as_bool().unwrap_or_else(|| number(v).is_some_and(|n| n != 0))
}

fn ids(a: &Value, most: usize) -> Vec<i64> {
    a["ids"].as_array().into_iter().flatten().filter_map(Value::as_i64).take(most).collect()
}

pub(crate) fn filter(a: &Value) -> Filter {
    let f = &a["filter"];
    Filter {
        q: text(f, "q").into(),
        kind: text(f, "type").into(),
        year: number(&f["year"]).filter(|&y| (1..9999).contains(&y)),
        min: number(&f["min"]).unwrap_or(0),
        codec: text(f, "codec").into(),
        depth: (number(&f["dmin"]).filter(|n| *n > 0), number(&f["dmax"]).filter(|n| *n > 0)),
        dates: (text(f, "from").into(), text(f, "to").into()),
        height: number(&f["height"]).unwrap_or(0).max(0),
        born: (text(f, "cfrom").into(), text(f, "cto").into()),
        rate: (number(&f["bmin"]).filter(|n| *n >= 0), number(&f["bmax"]).filter(|n| *n >= 0)),
    }
}

/// The items a Review list is limited to: filter, "Undecided only" and folder.
pub(crate) fn within(model: &Model, a: &Value, kind: &str, folder: bool) -> Result<bool> {
    let mut active = if flag(&a["todo"]) {
        model.undecided(&filter(a), kind)?;
        true
    } else {
        model.hits(&filter(a))?
    };
    if folder && !text(a, "under").is_empty() {
        model.inside(&raw(text(a, "under")), active)?;
        active = true;
    }
    Ok(active)
}

/// Add each listed file's projects to a table of files.
fn tagged(model: &Model, mut folder: Value) -> Result<Value> {
    // one lookup for the whole page, not one per file
    let files: Vec<&Value> = folder["children"].as_array().into_iter().flatten().filter(|e| e["kind"] != "dir").collect();
    let every: Vec<i64> = files.iter().flat_map(|e| ids(e, usize::MAX)).collect();
    let first: Vec<i64> = files.iter().filter_map(|e| e["ids"][0].as_i64()).collect();
    let found = model.tags(&every)?;
    let mut recoded = model.recoding(&first)?;
    for entry in folder["children"].as_array_mut().into_iter().flatten() {
        if entry["kind"] == "dir" {
            continue;
        }
        let mut names: Vec<&String> = ids(entry, usize::MAX).iter().filter_map(|i| found.get(i)).flatten().collect();
        names.sort();
        names.dedup();
        entry["projects"] = json!(names);
        if let Some(info) = entry["ids"][0].as_i64().and_then(|id| recoded.remove(&id)) {
            entry["recode"] = info;
        }
    }
    Ok(folder)
}

pub(crate) fn branch_list(model: &Model) -> Result<Value> {
    let current = model.open_line()?;
    let rows: Vec<Value> = model
        .list()?
        .into_iter()
        .map(|l| json!({ "name": l.name, "plan": l.plan, "changes": l.changes }))
        .collect();
    let plan = model.name_of(model.plan_of(current)?)?;
    Ok(json!({ "current": model.name_of(current)?, "plan": plan, "branches": rows, "result": {} }))
}

fn answer(model: &Model, route: &str, a: &Value) -> Result<Value> {
    let depth = |usual: i64| number(&a["depth"]).unwrap_or(usual).clamp(1, 6) as usize;
    let sort = text(a, "sort");
    let under = raw(text(a, "under"));
    Ok(match route {
        "years" => model.years()?,
        "media_summary" => model.media_summary()?,
        "recode_list" => model.recode_list(text(a, "profile"), number(&a["offset"]).unwrap_or(0), number(&a["limit"]).unwrap_or(100))?,
        "list" => {
            let found = model.listing(text(a, "side"), &raw(text(a, "path")), depth(2), text(a, "needle"), sort)?;
            tagged(model, found)?
        }
        "search" => {
            let found = model.search(text(a, "side"), &raw(text(a, "path")), &filter(a), sort)?;
            tagged(model, found)?
        }
        "info" => {
            let ids = ids(a, 50);
            let mut tags = model.tags(&ids)?;
            let mut out = Vec::new();
            for id in ids {
                let mut node = model.node(id)?;
                node["projects"] = json!(tags.remove(&id).unwrap_or_default());
                node["suggested"] = json!(model.suggested(id)?.map(|s| name(&s)));
                out.push(node);
            }
            Value::Array(out)
        }
        "tags" => Value::Object(
            model.tags(&ids(a, 5000))?.into_iter().map(|(k, v)| (k.to_string(), json!(v))).collect(),
        ),
        "moves" => model.moves(text(a, "q"), text(a, "state"), text(a, "reason"), sort, &under, false)?,
        // everything the sidebar shows, in one question
        "summary" => {
            let sorted = db::folders(model.con)?.0;
            let root = model.listing("planned", b"", 1, "", "")?;
            let inside = model.listing("planned", &sorted, 1, "", "")?;
            let places: Vec<&Value> = [&root, &inside]
                .iter()
                .flat_map(|l| l["children"].as_array().into_iter().flatten())
                .filter(|c| c["kind"] == "dir")
                .map(|c| &c["path"])
                .collect();
            json!({ "branches": branch_list(model)?, "flags": root["flags"], "places": places,
                "moves": model.moves_waiting()?, "recode": model.recode_list("", 0, 1)?["total"] })
        }
        "projects" => {
            let limit = number(&a["limit"]).unwrap_or(50).clamp(1, 500) as usize;
            let sort = if sort.is_empty() { "unused" } else { sort };
            model.projects(&filter(a), sort, limit, &under, text(a, "review"))?
        }
        "folders" => {
            let active = within(model, a, text(a, "tab"), false)?;
            model.folder_counts(text(a, "tab"), &under, active)?
        }
        "deletions" => {
            let active = within(model, a, "deletes", true)?;
            let score = number(&a["min_score"]).unwrap_or(0);
            let mut out = model.deletions(text(a, "category"), flag(&a["marked"]), score, sort, active)?;
            model.add_marks(out["rows"].as_array_mut().into_iter().flatten())?;
            out
        }
        "protected" => model.protected_list()?,
        "stats" => model.stats()?,
        "tool" => model.tool_list(a)?,
        "tool_tree" => model.tool_tree(a)?,
        "tool_media" => model.tool_media(a)?,
        "tool_moves" => model.tool_moves(a)?,
        "tool_projects" => model.tool_projects(a)?,
        "sides" => model.side_list_with(text(a, "side"), text(a, "at"), a["depth"].as_u64().unwrap_or(0).min(6) as usize, flag(&a["hide"]), a)?,
        "copies" => model.copies(&raw(text(a, "under")))?,
        "lit" => model.lit(&a["paths"].as_array().into_iter().flatten().filter_map(Value::as_str).map(raw).collect::<Vec<_>>())?,
        "project_dates" => model.project_dates()?,
        "keeper_rules" => model.keeper_rules()?,
        "rules_preview" => model.preview_rules(&a["rules"])?,
        "like_preview" => model.like_preview(number(&a["id"]).ok_or("No such change")?)?,
        "only_here" => model.only_here(number(&a["id"]).ok_or("Unknown id")?)?,
        "leftovers" => match text(a, "part") {
            "new" => model.new_files()?,
            part => model.leftovers(part, flag(&a["todo"]))?,
        },
        "spare" => model.spare_summary()?,
        "folder_sets" => {
            let offset = number(&a["offset"]).unwrap_or(0).max(0) as usize;
            let min = number(&a["min"]).unwrap_or(0);
            model.folder_sets(offset, &under, flag(&a["todo"]), min, sort == "space")?
        }
        "duplicates" => {
            let active = within(model, a, "duplicates", true)?;
            let offset = number(&a["offset"]).unwrap_or(0).max(0) as usize;
            let mut out = model.duplicates(offset, sort, active)?;
            let files = out["groups"].as_array_mut().into_iter().flatten();
            model.add_marks(files.flat_map(|g| g["files"].as_array_mut().into_iter().flatten()))?;
            out
        }
        "diff" => {
            let pick: Vec<(String, String)> = ["src", "dst", "kind"]
                .iter()
                .filter_map(|&k| Some((k.to_string(), a["pick"][k].as_str()?.to_string())))
                .collect();
            let active = model.hits(&filter(a))?;
            model.diff(depth(2), &pick, active)?
        }
        "tiers" => {
            let names: Vec<String> =
                a["names"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).take(4).collect();
            let active = model.hits(&filter(a))?;
            model.tiers(&names, depth(2), active)?
        }
        "pile" => {
            if model.hits(&filter(a))? {
                model.marked(sort)?
            } else {
                model.pile(&raw(text(a, "path")))?
            }
        }
        "clashes" => model.standing_clashes("")?,
        "conflicts" => {
            let active = model.hits(&filter(a))?;
            model.collisions(active)?
        }
        "history" => model.history()?,
        "changes" => model.changes(number(&a["id"]).ok_or("Unknown id")?)?,
        "branches" => branch_list(model)?,
        "branch_changes" => model
            .branch_changes(text(a, "name"), 500)?
            .into_iter()
            .map(|c| {
                json!({ "id": c.node, "path": name(&c.path), "field": c.field, "main": c.main,
                    "value": c.value, "author": (!c.author.is_empty()).then_some(c.author), "conflict": c.conflict })
            })
            .collect(),
        "compare" => {
            let base = match a["base"].as_str() {
                Some(b) if !b.is_empty() => b.to_string(),
                _ => model.current()?,
            };
            let found = model.compare(&base, text(a, "name"), flag(&a["original"]))?;
            let show = |p: &Option<Vec<u8>>| p.as_ref().map_or("(delete)".to_string(), |p| name(p));
            let rows: Vec<Value> = found
                .iter()
                .take(500)
                .map(|d| json!({ "id": d.node, "path": name(&d.path), "here": show(&d.here), "there": show(&d.there), "size": d.size }))
                .collect();
            json!({ "current": base, "other": text(a, "name"), "total": found.len(), "rows": rows })
        }
        _ => return Err("Unknown request".into()),
    })
}

#[cfg(test)]
mod saved_answers {
    use super::*;

    #[test]
    fn the_oldest_go_first_and_size_counts() {
        let mut s = Saved::default();
        for i in 0..CACHE_ENTRIES + 1 {
            s.put(i.to_string(), Value::Null, 1);
        }
        assert!(s.get("0").is_none() && s.get("1").is_some());
        s.put("big".into(), Value::Null, CACHE_BYTES - 1);
        assert!(s.get("big").is_some() && s.bytes <= CACHE_BYTES && s.kept.len() == 2);
        s.put("too big".into(), Value::Null, CACHE_BYTES + 1);
        assert!(s.get("too big").is_none() && s.get("big").is_some());
    }
}
