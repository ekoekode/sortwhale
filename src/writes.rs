//! The requests from the web page that change the plan. Real files are never touched here.
use std::collections::{BTreeSet, HashSet};

use serde_json::{json, Value};

use crate::api::{flag, number, text, within};
use crate::browse::raw;
use crate::plan::{check_dest, edit, enc, Applied, Edit, Model};
use crate::{db, Result};

pub fn changes(route: &str, a: &Value) -> bool {
    matches!(route, "edit" | "flip" | "keep_only" | "keep_folder" | "suggest_all" | "confirm_deletes")
        || (route == "branches" && !text(a, "action").is_empty())
}

fn numbers(v: &Value) -> Result<Vec<i64>> {
    v.as_array().map_or(Ok(Vec::new()), |list| list.iter().map(|i| Ok(i.as_i64().ok_or("Unknown id")?)).collect())
}

fn paths(v: &Value) -> Vec<Vec<u8>> {
    v.as_array().into_iter().flatten().filter_map(|p| p.as_str().map(raw)).collect()
}

fn applied(a: Applied) -> Value {
    let mut out = json!({ "changes": a.changes, "locked": a.locked });
    if let Some(set) = a.change_set {
        out["change_set"] = set.into();
    }
    if let Some(branch) = a.branch {
        out["branch"] = branch.into();
    }
    out
}

fn user(model: &Model, label: &str, edits: &[Edit]) -> Result<Value> {
    let label: String = label.chars().take(200).collect();
    Ok(applied(model.apply("user", &label, edits)?))
}

pub fn answer(model: &Model, route: &str, a: &Value) -> Result<Value> {
    model.refresh()?;
    match route {
        "edit" => change(model, a),
        "flip" => {
            let (undone, skipped) = model.flip(number(&a["id"]).ok_or("No such change")?)?;
            Ok(json!({ "undone": undone, "skipped_later_edits": skipped }))
        }
        "keep_only" => {
            let edits = model.keep_only(number(&a["id"]).ok_or("Unknown id")?)?;
            user(model, "Keep one copy", &edits)
        }
        "keep_folder" => {
            let active = within(model, a, "duplicates", true)?;
            let keep = text(a, "keep");
            let edits = model.keep_folder(&raw(text(a, "block")), &raw(keep), text(a, "sort"), active)?;
            user(model, &format!("Keep folder {}", if keep.is_empty() { "(top level)" } else { keep }), &edits)
        }
        "suggest_all" => Ok(applied(model.apply_suggestions()?)),
        "confirm_deletes" => Ok(applied(model.confirm_deletes(flag(&a["dry"]))?)),
        "branches" => branches(model, a),
        _ => Err("Unknown request".into()),
    }
}

fn change(model: &Model, a: &Value) -> Result<Value> {
    let action = text(a, "action");
    let mut ids = numbers(&a["ids"])?;
    let folders = paths(&a["folders"]);
    for path in paths(&a["pile"]) {
        ids.extend(model.marked_under(&path)?); // a folder in the delete pile
    }
    let edits = match action {
        "accept_move" => model.accept_edits(&ids)?,
        // whole suggested units, so a project moves as one
        "accept_together" => {
            let mut tops = BTreeSet::new();
            for &id in &ids {
                tops.extend(model.proposal_of(id)?);
            }
            model.accept_edits(&tops.into_iter().collect::<Vec<_>>())?
        }
        "reject_move" => model.reject_edits(&ids)?,
        "rejoin" => model.rejoin_edits(&ids)?,
        // type where one folder should end up
        "set_path" => {
            let path = text(a, "path").trim_matches('/');
            check_dest(&raw(path), &db::folders(model.con)?.1)?;
            let [node] = ids[..] else { return Err("Choose one item".into()) };
            let found = model.node(node)?;
            let now = found["planned"].as_str().unwrap_or("");
            if path != now && (now.is_empty() || path.starts_with(&format!("{now}/"))) {
                return Err("Cannot move a folder into itself".into());
            }
            vec![edit(node, "dest", Some(&enc(&raw(path)))), edit(node, "nomove", None)]
        }
        // several destinations, one undo step
        "move_many" => {
            let mut all = Vec::new();
            for g in a["groups"].as_array().into_iter().flatten() {
                all.extend(model.move_edits(&numbers(&g["ids"])?, &paths(&g["folders"]), &raw(text(g, "into")), None)?);
            }
            all
        }
        "move" | "rename" => {
            let rename = a["rename"].as_str().map(raw);
            model.move_edits(&ids, &folders, &raw(text(a, "into")), rename.as_deref())?
        }
        _ => {
            for folder in &folders {
                ids.extend(model.files_under(folder)?); // a planned folder with no real one behind it
            }
            let typed = a["text"].as_str().map(String::from).or_else(|| a["text"].as_i64().map(|n| n.to_string()));
            let (field, value) = match action {
                "delete" => ("delete", Some("1".into())),
                "keep" => ("delete", Some("0".into())),
                "clear" => ("delete", None),
                "verify" => ("verified", Some("1".into())),
                "unverify" => ("verified", None),
                "private" => ("private", Some("1".into())),
                "unprivate" => ("private", None),
                "reviewed" => ("reviewed", Some("1".into())),
                "note" => ("note", typed),
                "score" => {
                    if !typed.as_ref().and_then(|t| t.parse::<u8>().ok()).is_some_and(|n| (1..=10).contains(&n)) {
                        return Err("Score must be 1 to 10".into());
                    }
                    ("score", typed)
                }
                _ => return Err("Unknown request".into()),
            };
            ids.iter().map(|&i| edit(i, field, value.as_deref())).collect()
        }
    };
    user(model, &format!("{action} ({})", edits.len()), &edits)
}

fn branches(model: &Model, a: &Value) -> Result<Value> {
    let name = text(a, "name");
    let ids: Option<HashSet<i64>> =
        if a["ids"].is_array() { Some(numbers(&a["ids"])?.into_iter().collect()) } else { None };
    let mut result = json!({});
    match text(a, "action") {
        "create" => model.switch(&model.create_branch(name)?)?,
        "plan" => {
            let source = Some(text(a, "source")).filter(|s| !s.is_empty());
            model.switch(&model.create_plan(name, source)?)?
        }
        "rename" => {
            model.rename_line(name, text(a, "to"))?;
        }
        "switch" => model.switch(name)?,
        "merge" => {
            let (done, conflicts) = model.merge(name, ids.as_ref(), flag(&a["take"]))?;
            result = applied(done);
            result["conflicts"] = conflicts.into();
            result["plan"] = model.name_of(model.open_line()?)?.into();
        }
        "discard" => result = json!({ "changes": model.discard(name, ids.as_ref())? }),
        "delete" => model.delete_line(name)?,
        _ => return Err("Unknown request".into()),
    }
    let mut out = crate::api::branch_list(model)?;
    out["result"] = result;
    Ok(out)
}
