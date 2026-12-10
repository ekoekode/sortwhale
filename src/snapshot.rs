//! A whole structure as one CSV: the files as they are ("Original"), or as a plan or branch
//! would have them. Uploading an edited one makes a new branch to review. Names and marks
//! only; no file contents, and no file on disk is touched.
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};

use flate2::read::MultiGzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use rusqlite::OptionalExtension;
use serde_json::{json, Value};

use crate::browse::{name, raw};
use crate::plan::{check_dest_in, edit, enc, Edit, Model};
use crate::{db, Result};

pub const ORIGINAL: &str = "Original";
/// The first seven can be changed and uploaded; the rest only describe the file.
const COLUMNS: &str = "id,path,planned,delete,recode,score,reason,note,kind,size,modified,categories,locked,private,\
                       hash,full_hash,v_codec,width,height,bit_rate,bit_depth,a_codec,duration";
const MOST_UNPACKED: u64 = 1_500_000_000;
/// Changes held in memory while an upload is read: more would not fit a small NAS.
const MOST_CHANGES: usize = 500_000;

fn cell(out: &mut String, value: &str) {
    if value.contains([',', '"', '\n', '\r']) {
        out.push('"');
        out.push_str(&value.replace('"', "\"\""));
        out.push('"');
    } else {
        out.push_str(value);
    }
}

/// The gzipped CSV of one plan or branch, or of the files as they are.
pub fn export(model: &Model, plan: &str) -> Result<Vec<u8>> {
    model.refresh()?;
    crate::probe::prepare(model.con)?; // media columns exist even before any are read
    let before = model.open_line()?;
    let original = plan.is_empty() || plan == ORIGINAL;
    if !original {
        model.open_id(model.id_of(plan)?)?;
    }
    let out = write(model, original);
    model.open_id(before)?;
    out
}

fn write(model: &Model, original: bool) -> Result<Vec<u8>> {
    let said = if original { HashMap::new() } else { model.rows(model.open_line()?)? };
    let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
    writeln!(gz, "{COLUMNS}")?;
    let mut q = model.con.prepare(
        "SELECT n.id,n.path,e.vpath,e.dele,e.rec,e.score,e.isdir,e.size,
         strftime('%Y-%m-%d',e.mtime,'unixepoch','localtime'),e.cats,e.ver,e.priv,n.sample_hash,n.full_hash,
         m.v_codec,m.width,m.height,m.bit_rate,m.bit_depth,m.a_codec,m.duration
         FROM eff e JOIN nodes n ON n.id=e.id LEFT JOIN media m ON m.node_id=n.id
         WHERE n.parent_id IS NOT NULL AND n.present=1 ORDER BY n.path",
    )?;
    let mut rows = q.query([])?;
    let mut line = String::new();
    while let Some(r) = rows.next()? {
        use rusqlite::types::ValueRef;
        let id: i64 = r.get(0)?;
        let path: Vec<u8> = r.get(1)?;
        let planned: Vec<u8> = if original { path.clone() } else { r.get(2)? };
        let note = |field: &str| said.get(&(id, field.to_string())).map_or("", |s| s.0.as_str());
        let flag = |on: bool| if on { "1" } else { "0" };
        let any = |i: usize| -> Result<String> {
            Ok(match r.get_ref(i)? {
                ValueRef::Integer(n) => n.to_string(),
                ValueRef::Real(n) => format!("{n:.2}"),
                ValueRef::Text(t) => String::from_utf8_lossy(t).into_owned(),
                _ => String::new(),
            })
        };
        let marks = !original;
        let fields = [
            id.to_string(),
            name(&path),
            name(&planned),
            flag(marks && r.get(3)?).to_string(),
            if marks { r.get::<_, Option<String>>(4)?.unwrap_or_default() } else { String::new() },
            if marks { any(5)? } else { String::new() },
            note("reason").to_string(),
            note("note").to_string(),
            if r.get(6)? { "dir" } else { "file" }.to_string(),
            any(7)?, any(8)?, any(9)?,
            flag(r.get(10)?).to_string(),
            flag(r.get(11)?).to_string(),
            any(12)?, any(13)?, any(14)?, any(15)?, any(16)?, any(17)?, any(18)?, any(19)?, any(20)?,
        ];
        line.clear();
        for (i, f) in fields.iter().enumerate() {
            if i > 0 {
                line.push(',');
            }
            cell(&mut line, f);
        }
        writeln!(gz, "{line}")?;
    }
    Ok(gz.finish()?)
}

/// The next CSV record, quoted fields and all; None at the end.
fn record(input: &mut impl BufRead) -> Result<Option<Vec<String>>> {
    let mut text = String::new();
    loop {
        if input.read_line(&mut text)? == 0 {
            if text.is_empty() {
                return Ok(None);
            }
            break;
        }
        // an odd number of quotes means the line break is inside a field
        if text.matches('"').count() % 2 == 0 {
            break;
        }
    }
    let text = text.strip_suffix('\n').unwrap_or(&text);
    let text = text.strip_suffix('\r').unwrap_or(text);
    let (mut out, mut field, mut quoted) = (Vec::new(), String::new(), false);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                field.push('"');
            }
            '"' => quoted = !quoted,
            ',' if !quoted => out.push(std::mem::take(&mut field)),
            _ => field.push(c),
        }
    }
    out.push(field);
    Ok(Some(out))
}

struct Change {
    node: i64,
    at: Vec<u8>, // where the plan has it now
    field: &'static str,
    value: String,
}

/// Make a new branch of `plan` (or of the plan that is open) holding what the file changes.
pub fn import(model: &Model, file: &[u8], branch: &str, plan: &str) -> Result<Value> {
    model.refresh()?;
    let before = model.open_line()?;
    let base = if plan.is_empty() || plan == ORIGINAL { before } else { model.id_of(plan)? };
    model.open_id(model.plan_of(base)?)?;
    let made = model.create_branch(branch);
    let out = made.and_then(|made| {
        model.open_id(model.id_of(&made)?)?;
        let out = fill(model, file, &made);
        if out.is_err() {
            model.open_id(model.plan_of(model.open_line()?)?)?;
            model.delete_line(&made)?;
        }
        out
    });
    model.open_id(before)?;
    out
}

fn fill(model: &Model, file: &[u8], branch: &str) -> Result<Value> {
    let packed = file.starts_with(&[0x1f, 0x8b]);
    let plain: Box<dyn Read + '_> = if packed { Box::new(MultiGzDecoder::new(file)) } else { Box::new(file) };
    let mut input = BufReader::new(plain.take(MOST_UNPACKED));
    let header = record(&mut input)?.ok_or("The file is empty")?;
    let column = |wanted: &str| header.iter().position(|h| h.trim_start_matches('\u{feff}') == wanted);
    let (Some(id_at), Some(path_at)) = (column("id"), column("path")) else {
        return Err("Not a SortWhale snapshot: it needs id and path columns".into());
    };
    let wanted: Vec<(&str, Option<usize>)> = ["planned", "delete", "recode", "score", "reason", "note"].iter().map(|&n| (n, column(n))).collect();
    let said = model.rows(model.open_line()?)?;
    let mut find = model.con.prepare(
        "SELECT n.path,e.vpath,e.dele,e.rec,e.score FROM nodes n JOIN eff e ON e.id=n.id WHERE n.id=?1 AND n.present=1",
    )?;
    let mut changes: Vec<Change> = Vec::new();
    let (mut rows, mut stale) = (0, 0);
    while let Some(r) = record(&mut input)? {
        if r.len() == 1 && r[0].is_empty() {
            continue;
        }
        rows += 1;
        let get = |at: Option<usize>| at.and_then(|i| r.get(i)).map_or("", String::as_str);
        let node: i64 = get(Some(id_at)).parse().map_err(|_| format!("Row {rows}: bad id"))?;
        type Now = (Vec<u8>, Vec<u8>, bool, Option<String>, Option<i64>);
        let now: Option<Now> = find.query_row([node], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).optional()?;
        // an id is only trusted with the path it was exported with
        let Some((_, at, dele, rec, score)) = now.filter(|n| n.0 == raw(get(Some(path_at)))) else {
            stale += 1;
            continue;
        };
        for &(field, index) in &wanted {
            let value = get(index);
            if value.is_empty() {
                continue; // blank leaves it as it is
            }
            let (field, same): (&'static str, bool) = match field {
                "planned" => ("dest", raw(value) == at),
                "delete" if value == "0" || value == "1" => ("delete", (value == "1") == dele),
                "delete" => return Err(format!("Row {rows}: delete is 1, 0 or blank").into()),
                "recode" => ("recode", rec.as_deref() == Some(value)),
                "score" => ("score", value.parse().ok() == score),
                "reason" => ("reason", said.get(&(node, "reason".into())).is_some_and(|s| s.0 == value)),
                _ => ("note", said.get(&(node, "note".into())).is_some_and(|s| s.0 == value)),
            };
            if field == "score" && !value.parse::<u8>().is_ok_and(|n| (1..=10).contains(&n)) {
                return Err(format!("Row {rows}: score is 1 to 10").into());
            }
            if !same {
                if changes.len() >= MOST_CHANGES {
                    return Err(format!("This file changes more than {MOST_CHANGES} things. Upload it in parts.").into());
                }
                changes.push(Change { node, at: at.clone(), field, value: value.to_string() });
            }
        }
    }
    // Folders first. A row that only says what its folder's change already does adds nothing.
    changes.sort_by(|a, b| a.at.cmp(&b.at));
    let (bin, recode) = (db::folders(model.con)?.1, db::recode_folder(model.con)?);
    let mut done: HashMap<(Vec<u8>, &str), String> = HashMap::new();
    let (mut edits, mut locked): (Vec<Edit>, usize) = (Vec::new(), 0);
    for c in changes {
        let mut above = &c.at[..];
        let mut follows = false;
        while let Some(i) = above.iter().rposition(|&b| b == b'/') {
            above = &above[..i];
            if let Some(v) = done.get(&(above.to_vec(), c.field)) {
                follows = if c.field == "dest" {
                    [&raw(v)[..], &c.at[above.len()..]].concat() == raw(&c.value)
                } else {
                    (c.field == "delete" || c.field == "recode") && *v == c.value
                };
                break;
            }
        }
        if follows {
            continue;
        }
        let value = if c.field == "dest" {
            let to = raw(&c.value);
            check_dest_in(&to, &[&bin, &recode]).map_err(|e| format!("{}: {e}", c.value))?;
            if to.starts_with(&[&c.at[..], b"/"].concat()) {
                return Err(format!("{}: a folder cannot move into itself", c.value).into());
            }
            enc(&to)
        } else {
            c.value.clone()
        };
        if model.locked(c.node, c.field)? {
            locked += 1;
            continue;
        }
        done.insert((c.at, c.field), c.value);
        edits.push(edit(c.node, c.field, Some(&value)));
    }
    if edits.is_empty() {
        return Err(format!("Nothing to change: {rows} rows read, {stale} no longer match the index, {locked} locked by your decisions").into());
    }
    // as suggestions, so deletes still have to be confirmed before they can be applied
    let applied = model.apply("index", &format!("Uploaded: {branch}"), &edits)?;
    Ok(json!({ "branch": branch, "changes": applied.changes, "rows": rows, "stale": stale, "locked": locked }))
}
