//! The requests from the web page that change the plan. Real files are never touched here.
use std::collections::{BTreeSet, HashSet};

use serde_json::{json, Value};

use crate::api::{flag, number, text, within};
use crate::browse::raw;
use crate::plan::{check_dest_in, edit, enc, Applied, Edit, Model};
use crate::{db, Result};

pub fn changes(route: &str, a: &Value) -> bool {
    matches!(route, "edit" | "flip" | "keep_only" | "keep_folder" | "keep_set" | "protect" | "mark_spare" | "mark_leftovers" | "keep_all" | "keep_set_all" | "apply_page" | "tool_apply" | "tool_recode" | "put_back" | "buckets" | "rules_save" | "rules_run" | "like_apply" | "file_projects" | "suggest_all" | "confirm_deletes" | "rename_skipped" | "arrange")
        || (route == "clashes" && !text(a, "action").is_empty())
        || (route == "branches" && !text(a, "action").is_empty())
}

/// A write request that was only asked what it would do.
pub fn preview(route: &str, a: &Value) -> bool {
    matches!(route, "apply_page" | "confirm_deletes") && flag(&a["dry"])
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

fn left_alone(mut out: Value, left: usize) -> Result<Value> {
    out["left"] = left.into();
    Ok(out)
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
            let (edits, left) = model.keep_only(number(&a["id"]).ok_or("Unknown id")?)?;
            left_alone(user(model, "Keep one copy", &edits)?, left)
        }
        "keep_folder" => {
            let active = within(model, a, "duplicates", true)?;
            let keep = text(a, "keep");
            let (edits, left) = model.keep_folder(&raw(text(a, "block")), &raw(keep), text(a, "sort"), active)?;
            left_alone(user(model, &format!("Keep folder {}", if keep.is_empty() { "(top level)" } else { keep }), &edits)?, left)
        }
        "keep_set" => {
            let edits = model.keep_set(number(&a["set"]).ok_or("Unknown id")?, number(&a["keep"]).ok_or("Unknown id")?)?;
            user(model, "Keep one folder or project", &edits)
        }
        "protect" => {
            let id = match number(&a["id"]) {
                Some(id) => id,
                None => model.folder_id(&raw(text(a, "path")))?,
            };
            Ok(applied(model.protect(id, flag(&a["on"]))?))
        }
        "mark_spare" => Ok(applied(model.mark_spare()?)),
        "mark_leftovers" => Ok(applied(model.mark_leftovers(text(a, "part"), flag(&a["keep"]))?)),
        // answer a whole set of copies, or of folders, with "keep them all"
        "keep_all" => {
            let id = number(&a["id"]).ok_or("Unknown id")?;
            let ids = model.ids_of("SELECT id FROM nodes WHERE present=1 AND sample_hash=(SELECT sample_hash FROM nodes WHERE id=?1)", id)?;
            user(model, "Keep all copies", &ids.iter().map(|&i| edit(i, "delete", Some("0"))).collect::<Vec<_>>())
        }
        "keep_set_all" => {
            let set = number(&a["set"]).ok_or("Unknown id")?;
            let ids = model.ids_of("SELECT m.node_id FROM folder_members m JOIN nodes n ON n.id=m.node_id AND n.present=1 WHERE m.set_id=?1", set)?;
            user(model, "Keep all of a set", &ids.iter().map(|&i| edit(i, "delete", Some("0"))).collect::<Vec<_>>())
        }
        "rules_save" => {
            model.save_keeper_rules(&a["rules"])?;
            Ok(json!({}))
        }
        "rules_run" => Ok(applied(model.run_rules()?)),
        "like_apply" => Ok(applied(model.like_apply(number(&a["id"]).ok_or("No such change")?)?)),
        // without a folder, projects go to sorted/Projects/year, renamed by date
        "file_projects" => Ok(applied(model.file_projects(&a["rows"], text(a, "into"), a["rename"] != false)?)),
        "apply_page" => model.apply_page(a),
        "tool_apply" => model.tool_apply(a),
        "tool_recode" => model.tool_recode(a),
        "clashes" => model.standing_clashes(text(a, "action")),
        "put_back" => {
            let paths: Vec<Vec<u8>> = a["paths"].as_array().into_iter().flatten().filter_map(|p| p.as_str()).map(raw).collect();
            Ok(applied(model.put_back(&paths)?))
        }
        "buckets" => {
            model.set_bucket(text(a, "old"), text(a, "name"))?;
            Ok(json!({ "buckets": model.buckets()? }))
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
        // send files to be re-encoded at high, medium or low, or take them back with an empty profile
        "recode" => {
            let profile = text(a, "profile");
            if !profile.is_empty() && !crate::plan::PROFILES.contains(&profile) {
                return Err("Re-encode as high, medium or low".into());
            }
            let value = (!profile.is_empty()).then_some(profile);
            for &id in &ids {
                if value.is_some() && crate::reencode::is_raw(&model.node(id)?["path"].as_str().map(raw).unwrap_or_default()) {
                    return Err("Camera raw cannot be re-encoded".into());
                }
                if !model.is_media(id)? {
                    return Err("Only audio and video files can be re-encoded".into());
                }
                if value.is_some() && model.marked_keep(id, "0")? {
                    return Err("Marked Keep, so it is left as it is. Clear Keep first.".into());
                }
                if value.is_some() && model.marked_keep(id, "1")? {
                    return Err("Marked Delete, so it will not be re-encoded. Clear Delete first.".into());
                }
            }
            ids.iter().map(|&i| edit(i, "recode", value)).collect()
        }
        "rejoin" => model.rejoin_edits(&ids)?,
        // type where one folder should end up
        "set_path" => {
            let path = text(a, "path").trim_matches('/');
            check_dest_in(&raw(path), &[&db::folders(model.con)?.1, &db::recode_folder(model.con)?])?;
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
                "stay" => ("nomove", Some("1".into())),
                "unstay" => ("nomove", None),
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
            if action == "delete" && !flag(&a["sure"]) {
                for &id in &ids {
                    if model.is_protected(id)? {
                        return Ok(json!({ "protected": true, "changes": 0 }));
                    }
                }
            }
            let mut edits: Vec<_> = ids.iter().map(|&i| edit(i, field, value.as_deref())).collect();
            // Keep and Delete both take the file out of re-encoding
            if action == "keep" || action == "delete" {
                edits.extend(ids.iter().map(|&i| edit(i, "recode", None)));
            }
            edits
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
