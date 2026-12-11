//! Filing editing projects as Projects/YYYY/YYYY-MM-DD_Name. The date is the earliest "created"
//! date of the media in the project; every row says where its date came from. Filing only plans
//! the move: nothing on disk changes until Apply.
use std::collections::{BTreeMap, BTreeSet, HashSet};

use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};

use crate::analyze::event_date;
use crate::browse::{name, raw};
use crate::plan::{check_dest_in, edit, enc, Applied, Model};
use crate::projects::{ext, is_media, is_package, parent};
use crate::rules::Rules;
use crate::tree::lower;
use crate::{db, Result};

const FIRST_YEAR: f64 = 788_918_400.0; // 1995: anything older is a camera or drive with no clock

fn leaf(path: &[u8]) -> &[u8] {
    path.rsplit(|&c| c == b'/').next().unwrap_or(path)
}

fn under(path: &[u8], folder: &[u8]) -> bool {
    path.strip_prefix(folder).is_some_and(|rest| rest.starts_with(b"/"))
}

/// The project package a path is, or is inside.
pub(crate) fn package_of(path: &[u8]) -> Option<&[u8]> {
    let ends = path.iter().enumerate().filter(|(_, &c)| c == b'/').map(|(i, _)| i).chain([path.len()]);
    for end in ends {
        if is_package(&String::from_utf8_lossy(&path[..end]).to_lowercase()) {
            return Some(&path[..end]);
        }
    }
    None
}

/// The folder's name with a number; a package keeps its extension, or its app cannot open it.
fn numbered(path: &[u8], n: usize) -> Vec<u8> {
    let name = leaf(path);
    let package = package_of(path).is_some_and(|p| p.len() == path.len());
    let dot = name.iter().rposition(|&c| c == b'.').filter(|&i| package && i > 0).unwrap_or(name.len());
    [&name[..dot], format!("_{n}").as_bytes(), &name[dot..]].concat()
}

/// "My Launch Film" -> "My-Launch-Film"; a date already at the front is dropped.
fn tidy(folder: &[u8]) -> (Option<String>, String) {
    let mut stem = leaf(folder);
    if package_of(folder).is_some_and(|p| p.len() == folder.len()) {
        stem = &stem[..stem.iter().rposition(|&c| c == b'.').unwrap_or(stem.len())];
    }
    match event_date(stem) {
        Some((_, date, rest)) => (Some(date), name(&rest)),
        None => (None, name(stem).trim().replace(' ', "-")),
    }
}

/// True for "…/Projects/2023/2023-04-21…", which is where filed projects are.
fn filed(path: &[u8], projects: &[u8]) -> bool {
    let Some(rest) = path.strip_prefix(projects).and_then(|r| r.strip_prefix(b"/")) else { return false };
    let mut parts = rest.split(|&c| c == b'/');
    let (Some(year), Some(folder)) = (parts.next(), parts.next()) else { return false };
    event_date(folder).is_some_and(|(y, _, _)| year == y.to_string().as_bytes())
}

struct Unit {
    path: Vec<u8>,
    projects: Vec<(i64, Vec<u8>)>,
}

impl Model<'_> {
    /// The folder (or lone package) each project would be filed as.
    fn project_units(&self) -> Result<Vec<Unit>> {
        let (_, bin) = db::folders(self.con)?;
        let recode = db::recode_folder(self.con)?;
        // folder -> (project files, packages)
        let mut found: BTreeMap<Vec<u8>, (Vec<(i64, Vec<u8>)>, BTreeSet<Vec<u8>>, bool)> = BTreeMap::new();
        let mut q = self.con.prepare("SELECT n.id,n.path FROM projects p CROSS JOIN nodes n ON n.id=p.node_id WHERE n.present=1")?;
        let mut rows = q.query([])?;
        while let Some(r) = rows.next()? {
            let (id, path): (i64, Vec<u8>) = (r.get(0)?, r.get(1)?);
            let package = package_of(&path);
            let mut folder = parent(package.unwrap_or(&path));
            if String::from_utf8_lossy(leaf(folder)).to_lowercase().contains("auto-save") {
                folder = parent(folder);
            }
            let entry = found.entry(folder.to_vec()).or_default();
            match package {
                Some(p) => {
                    entry.1.insert(p.to_vec());
                }
                None => entry.2 = true,
            }
            entry.0.push((id, path));
        }
        let mut units = Vec::new();
        for (folder, (projects, packages, loose)) in found {
            // a folder that only collects libraries is not one project: each library is its own
            if folder.is_empty() || (packages.len() > 1 && !loose) {
                for package in packages {
                    let mine = projects.iter().filter(|p| p.1 == package || under(&p.1, &package)).cloned().collect();
                    units.push(Unit { path: package, projects: mine });
                }
            } else {
                units.push(Unit { path: folder, projects });
            }
        }
        units.retain(|u| ![&bin, &recode].iter().any(|m| u.path == **m || under(&u.path, m)));
        // a project folder inside another moves with it
        let all: HashSet<Vec<u8>> = units.iter().map(|u| u.path.clone()).collect();
        units.retain(|u| {
            let mut above = parent(&u.path);
            while !above.is_empty() {
                if all.contains(above) {
                    return false;
                }
                above = parent(above);
            }
            true
        });
        Ok(units)
    }

    /// (earliest created, earliest modified, media files counted)
    fn media_dates(&self, unit: &Unit, rules: &Rules) -> Result<(Option<f64>, Option<f64>, i64)> {
        let now = db::now();
        let sane = |t: f64| t >= FIRST_YEAR && t <= now + 86_400.0;
        let (mut born, mut modified, mut count) = (None::<f64>, None::<f64>, 0);
        let mut take = |b: Option<f64>, m: f64| {
            count += 1;
            if let Some(b) = b.filter(|&b| sane(b)) {
                born = Some(born.map_or(b, |x: f64| x.min(b)));
            }
            if sane(m) {
                modified = Some(modified.map_or(m, |x: f64| x.min(m)));
            }
        };
        let low = [&unit.path[..], b"/"].concat();
        let high = [&unit.path[..], b"0"].concat(); // '0' follows '/'
        let mut inside = self.con.prepare_cached(
            "SELECT path,born,mtime_ns/1e9 FROM nodes WHERE path>=?1 AND path<?2 AND kind='file' AND present=1",
        )?;
        let mut rows = inside.query(params![low, high])?;
        while let Some(r) = rows.next()? {
            let path: Vec<u8> = r.get(0)?;
            let text = String::from_utf8_lossy(&path[low.len()..]).to_lowercase();
            let file = text.rsplit('/').next().unwrap_or("");
            // stock music, logos and the like are older than the job that uses them
            let library = text.split('/').rev().skip(1).any(|part| rules.mapped("move_library", part).is_some());
            if is_media(&ext(file)) && !file.starts_with("._") && !library {
                take(r.get(1)?, r.get(2)?);
            }
        }
        // media a project uses from outside its folder
        let mut used = self.con.prepare_cached(
            "SELECT n.path,n.born,n.mtime_ns/1e9 FROM refs r CROSS JOIN nodes n ON n.id=r.node_id WHERE r.project_id=?1 AND n.present=1",
        )?;
        for (project, _) in &unit.projects {
            let mut rows = used.query([project])?;
            while let Some(r) = rows.next()? {
                let path: Vec<u8> = r.get(0)?;
                let text = String::from_utf8_lossy(&path).to_lowercase();
                let outside = !under(&path, &unit.path);
                let library = text.split('/').rev().skip(1).any(|part| rules.mapped("move_library", part).is_some());
                if outside && !library && is_media(&ext(&text)) {
                    take(r.get(1)?, r.get(2)?);
                }
            }
        }
        Ok((born, modified, count))
    }

    fn day(&self, time: f64) -> Result<String> {
        Ok(self.con.query_row("SELECT date(?1,'unixepoch','localtime')", [time], |r| r.get(0))?)
    }

    pub fn project_dates(&self) -> Result<Value> {
        self.refresh()?;
        let left = self.mine(&["nomove"])?;
        let rules = Rules::load(self.con)?;
        let projects = [&db::folders(self.con)?.0[..], b"/Projects"].concat();
        let mut planned = self.con.prepare("SELECT n.id,e.vpath,e.dele FROM nodes n JOIN eff e ON e.id=n.id WHERE n.path=?1 AND n.present=1")?;
        let mut taken: HashSet<Vec<u8>> = HashSet::new();
        let mut out = Vec::new();
        for unit in self.project_units()? {
            let found: Option<(i64, Vec<u8>, bool)> =
                planned.query_row([&unit.path], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
            let Some((id, now, gone)) = found else { continue };
            if gone {
                continue;
            }
            let (born, modified, media) = self.media_dates(&unit, &rules)?;
            let (mut date, mut source) = match (born, modified) {
                (Some(b), _) => (self.day(b)?, "media created"),
                (None, Some(m)) => (self.day(m)?, "media modified"),
                (None, None) => (String::new(), "none"),
            };
            let mut notes = Vec::new();
            if date.is_empty() {
                let file: Option<f64> = match unit.projects.first() {
                    Some((p, _)) => self.con.query_row("SELECT COALESCE(born,mtime_ns/1e9) FROM nodes WHERE id=?1", [p], |r| r.get(0)).optional()?,
                    None => None,
                };
                if let Some(t) = file {
                    (date, source) = (self.day(t)?, "project file");
                    notes.push("no media found".to_string());
                }
            } else if source == "media modified" {
                notes.push("no created dates here".to_string());
            } else if let Some(m) = modified {
                // a copy gets a new created date but keeps the modified one
                let earlier = self.day(m)?;
                if earlier < date {
                    notes.push(format!("modified earlier, {earlier}"));
                }
            }
            let (named, title) = tidy(&unit.path);
            if let Some(named) = named.filter(|n| *n != date) {
                notes.push(format!("folder name says {named}"));
            }
            let is_filed = filed(&now, &projects);
            let mut dest = Vec::new();
            if !is_filed && !date.is_empty() {
                dest = self.filing(&projects, &date, &title, &unit.path, &mut taken);
            } else if is_filed {
                taken.insert(lower(&now));
            }
            out.push(json!({ "id": id, "path": name(&now), "date": date, "source": source, "name": title,
                "check": source != "media created" || !notes.is_empty(), "note": notes.join(" · "),
                "media": media, "skipped": left.contains_key(&id), "filed": is_filed, "dest": name(&dest) }));
        }
        out.sort_by(|a, b| (a["filed"].as_bool(), a["date"].as_str()).cmp(&(b["filed"].as_bool(), b["date"].as_str())));
        Ok(Value::Array(out))
    }

    /// Projects/2023/2023-04-21_Name, with a number added when two would share it.
    fn filing(&self, projects: &[u8], date: &str, title: &str, path: &[u8], taken: &mut HashSet<Vec<u8>>) -> Vec<u8> {
        let package = package_of(path).is_some_and(|p| p.len() == path.len());
        let mut n = 1;
        loop {
            let mut folder = date.to_string();
            if !title.is_empty() {
                folder = format!("{folder}_{title}");
            }
            if n > 1 {
                folder = format!("{folder}_{n}");
            }
            let mut dest = [projects, b"/", date[..4].as_bytes(), b"/", &raw(&folder)].concat();
            if package {
                dest = [&dest[..], b"/", leaf(path)].concat();
            }
            if taken.insert(lower(&dest)) {
                return dest;
            }
            n += 1;
        }
    }

    /// Plan the moves for these rows ({id, date, name}), as one undo step. They go into `into`
    /// (sorted/Projects when empty): renamed by date, into a folder for the year, or moved as they are.
    pub fn file_projects(&self, rows: &Value, into: &str, rename: bool) -> Result<Applied> {
        self.refresh()?;
        let (sorted, bin) = db::folders(self.con)?;
        let recode = db::recode_folder(self.con)?;
        let projects = if into.is_empty() { [&sorted[..], b"/Projects"].concat() } else { raw(into) };
        if projects != sorted && !projects.starts_with(&[&sorted[..], b"/"].concat()) {
            return Err("Choose a folder inside the sorted folder".into());
        }
        // names already spoken for in the plan
        let (low, high) = ([&projects[..], b"/"].concat(), [&projects[..], b"0"].concat());
        let mut taken: HashSet<Vec<u8>> = HashSet::new();
        let mut q = self.con.prepare("SELECT vpath FROM eff WHERE vpath>=?1 AND vpath<?2")?;
        let mut found = q.query(params![low, high])?;
        while let Some(r) = found.next()? {
            taken.insert(lower(&r.get::<_, Vec<u8>>(0)?));
        }
        let mut edits = Vec::new();
        for row in rows.as_array().ok_or("Nothing to file")? {
            let id = row["id"].as_i64().ok_or("Unknown id")?;
            let date = row["date"].as_str().unwrap_or("");
            if !rename {
                let path: Vec<u8> = self.con.query_row("SELECT path FROM nodes WHERE id=?1 AND present=1", [id], |r| r.get(0))?;
                let mut dest = [&projects[..], b"/", leaf(&path)].concat();
                let mut n = 1;
                while !taken.insert(lower(&dest)) {
                    n += 1;
                    dest = [&projects[..], b"/", &numbered(&path, n)].concat();
                }
                check_dest_in(&dest, &[&bin, &recode])?;
                edits.push(edit(id, "dest", Some(&enc(&dest))));
                edits.push(edit(id, "nomove", None));
                continue;
            }
            let valid = date.len() == 10 && event_date(date.as_bytes()).is_some_and(|(_, d, rest)| d == date && rest.is_empty());
            if !valid {
                return Err(format!("{date:?} is not a date written YYYY-MM-DD").into());
            }
            let title = row["name"].as_str().unwrap_or("").trim().replace(' ', "-");
            if title.contains('/') {
                return Err("A name cannot contain a slash".into());
            }
            let path: Vec<u8> = self.con.query_row("SELECT path FROM nodes WHERE id=?1 AND present=1", [id], |r| r.get(0))?;
            let dest = self.filing(&projects, date, &title, &path, &mut taken);
            check_dest_in(&dest, &[&bin, &recode])?;
            edits.push(edit(id, "dest", Some(&enc(&dest))));
            edits.push(edit(id, "nomove", None));
        }
        self.apply("user", "File projects by date", &edits)
    }
}
