//! Deletion candidates and suggested moves. Reads and writes the database only.
use std::collections::{HashMap, HashSet};

use rusqlite::{params, Connection};

use crate::projects::{self, ext, is_package, parent};
use crate::rules::Rules;
use crate::{db, groups, Result};

struct Folder {
    id: i64,
    parent: Option<i64>,
    path: Vec<u8>,
    name: Vec<u8>,
}

/// Folders only, with each one's subfolders (as positions). Files are streamed separately.
fn folders(con: &Connection) -> Result<(Vec<Folder>, HashMap<i64, Vec<usize>>)> {
    let list: Vec<Folder> = con
        .prepare("SELECT id,parent_id,path,name FROM nodes WHERE present=1 AND kind='dir' ORDER BY path")?
        .query_map([], |r| Ok(Folder { id: r.get(0)?, parent: r.get(1)?, path: r.get(2)?, name: r.get(3)? }))?
        .collect::<rusqlite::Result<_>>()?;
    let mut kids: HashMap<i64, Vec<usize>> = HashMap::new();
    for (i, f) in list.iter().enumerate() {
        if let Some(p) = f.parent {
            kids.entry(p).or_default().push(i);
        }
    }
    Ok((list, kids))
}

fn text(raw: &[u8]) -> String {
    String::from_utf8_lossy(raw).into_owned()
}

fn is_backup(list: &[Folder], children: &[usize]) -> bool {
    let names: HashSet<String> = children.iter().map(|&i| text(&list[i].name).to_lowercase()).collect();
    let has = |n: &str| names.contains(n);
    let mac = has("users") && ["system", "applications", "library"].iter().any(|n| has(n));
    let home = has("desktop") && has("documents") && has("downloads");
    is_system_disk(list, children) || mac || home || has("backups.backupdb")
}

/// A copy of a whole system disk (Mac, Windows or Linux), not only someone's home folder.
fn is_system_disk(list: &[Folder], children: &[usize]) -> bool {
    let names: HashSet<String> = children.iter().map(|&i| text(&list[i].name).to_lowercase()).collect();
    let has = |n: &str| names.contains(n);
    let mac = has("users") && has("library") && (has("system") || has("applications"));
    let windows = has("windows") && (has("users") || has("program files"));
    let linux = has("etc") && has("usr") && (has("var") || has("home"));
    mac || windows || linux
}

/// Things people made that applications keep among their own files.
const KEEP: &[&str] = &["fonts", "mobilesync", "mail", "messages", "keychains", "mobile documents", "cloudstorage",
    "containers", "group containers", "autosave information", "addressbook", "calendars", "safari", "presets", "lut",
    "luts", "plug-ins", "audio", "motion templates", "templates", "auto-save", "adobe premiere pro auto-save",
    "resolve project library", "resolve disk database", "outlook", "thunderbird", "firefox", "chrome"];

/// Files and folders that belong to an operating system or its programs. `dirs` and `name` are
/// lowercased and relative to the backup; `disk` says the backup is a whole system disk.
fn system_rules(dirs: &[&str], name: &str, disk: bool, project: bool) -> Option<(&'static str, &'static str)> {
    const REVIEW: (&str, &str) = ("user_file", "app data that may be your own work: review carefully");
    // inside someone's home folder, wherever that sits in the backup
    let home = if matches!(dirs.first(), Some(&("users" | "home" | "documents and settings"))) {
        dirs.get(2..).unwrap_or_default()
    } else {
        dirs
    };
    if dirs.iter().any(|d| matches!(*d, ".trash" | ".trashes" | "$recycle.bin")) {
        return Some(("junk", "in the trash of a backed up computer"));
    }
    if dirs.contains(&".cache") {
        return Some(("cache", "cache folder in a backup"));
    }
    let data = matches!(home.first(), Some(&("library" | "appdata" | "application data" | "local settings")))
        || (disk && dirs.first() == Some(&"programdata"));
    if data {
        return Some(if project || dirs.iter().any(|d| KEEP.contains(d)) {
            REVIEW
        } else if dirs.iter().any(|d| matches!(*d, "cache" | "caches" | "logs" | "temp")) {
            ("cache", "cache or log in a backup")
        } else {
            ("application", "application support files in a backup")
        });
    }
    if home.first() == Some(&"applications") {
        return Some(("application", "installed application in a backup"));
    }
    if home.is_empty() && name.starts_with("ntuser.") {
        return Some(("system", "Windows user settings file"));
    }
    if !disk {
        return None; // names like bin, var or system only mean this on a system disk
    }
    let Some(&top) = dirs.first() else {
        return matches!(name, "pagefile.sys" | "hiberfil.sys" | "swapfile.sys" | "bootmgr")
            .then_some(("system", "operating system file in a backup"));
    };
    match top {
        "windows" | "windows.old" | "$windows.~bt" | "$winreagent" | "system volume information" | "recovery"
        | "perflogs" | "boot" | "system" | "private" | "usr" | "bin" | "sbin" | "lib" | "lib32" | "lib64" | "cores"
        | "dev" | "proc" | "run" | "sys" | "tmp" | "lost+found" | ".spotlight-v100" | ".fseventsd"
        | ".documentrevisions-v100" | ".temporaryitems" | ".mobilebackups" | ".vol" => {
            Some(("system", "operating system folder in a backup"))
        }
        "program files" | "program files (x86)" | "opt" | "msocache" => {
            Some(("application", "installed application in a backup"))
        }
        // Linux keeps settings, websites and databases here
        "etc" | "var" => Some(("user_file", "settings and server data in a backup: review carefully")),
        _ => None,
    }
}

/// parts: lowercased path components; backup: those below a backup root.
fn classify(parts: &[&str], backup: Option<&[&str]>, disk: bool, rules: &Rules) -> Option<(&'static str, &'static str)> {
    let (name, above) = parts.split_last()?;
    if rules.has("sys_names", name) || (rules.on("sys_appledouble") && name.starts_with("._")) {
        return Some(("junk", "operating system metadata file"));
    }
    if above.iter().any(|p| is_package(p)) {
        return None; // never pick apart a project package
    }
    if rules.has("cache_ext", &ext(name)) || rules.has_any("cache_dirs", above) {
        return Some(("cache", "editing cache or preview"));
    }
    let inside = backup?; // the rules below only make sense inside a computer backup
    let dirs = &inside[..inside.len() - 1];
    let under = |n: &str| dirs.contains(&n);
    if rules.on("backup_personal") && ["documents", "desktop", "pictures", "movies", "music"].iter().any(|n| under(n)) {
        return Some(("user_file", "personal folder in a backup: review carefully"));
    }
    if rules.on("backup_downloads") && under("downloads") {
        return Some(if rules.has("installer_ext", &ext(name)) {
            ("installer", "installer in Downloads")
        } else {
            ("download", "in a Downloads folder")
        });
    }
    if rules.on("backup_caches") && under("caches") {
        return Some(("cache", "cache folder in a backup"));
    }
    if !rules.on("backup_system") {
        return None;
    }
    system_rules(dirs, name, disk, rules.project_type(&ext(name)).is_some())
}

pub fn find_candidates(con: &Connection) -> Result<()> {
    let rules = Rules::load(con)?;
    let (list, kids) = folders(con)?;
    let mut backups: Vec<(String, bool)> = list
        .iter()
        .filter_map(|f| {
            let k = kids.get(&f.id).filter(|k| rules.on("backup_detect") && is_backup(&list, k))?;
            Some((text(&f.path), is_system_disk(&list, k)))
        })
        .collect();
    // whole system disks before anything around them (a Time Machine folder), then outermost first
    backups.sort_by_key(|(path, disk)| (!disk, path.len()));
    let t = con.unchecked_transaction()?;
    t.execute("DELETE FROM candidates WHERE category!='regen'", [])?;
    {
        let mut q = t.prepare("SELECT id,path FROM nodes WHERE present=1 AND kind='file'")?;
        let mut put = t.prepare("INSERT INTO candidates VALUES (?1,?2,?3)")?;
        let mut rows = q.query([])?;
        while let Some(row) = rows.next()? {
            let (id, path): (i64, Vec<u8>) = (row.get(0)?, row.get(1)?);
            let path = text(&path);
            let lower = path.to_lowercase();
            let parts: Vec<&str> = lower.split('/').collect();
            let root = backups.iter().find(|(b, _)| {
                b.is_empty() || path.strip_prefix(b.as_str()).is_some_and(|rest| rest.starts_with('/'))
            });
            // a backup root is that many components deep
            let inside = root.map(|(b, _)| &parts[if b.is_empty() { 0 } else { b.split('/').count() }..]);
            if let Some((category, reason)) = classify(&parts, inside, root.is_some_and(|r| r.1), &rules) {
                put.execute(params![id, category, reason])?;
            }
        }
    }
    // Duplicates: every copy is listed; choosing which to keep is a review step.
    if rules.on("dup_candidates") {
        t.execute(
        "INSERT OR IGNORE INTO candidates
         SELECT id,'duplicate','identical content in more than one file' FROM nodes
         WHERE present=1 AND sample_hash IN (SELECT sample_hash FROM nodes
           WHERE present=1 AND sample_hash IS NOT NULL
           GROUP BY sample_hash HAVING COUNT(DISTINCT dev||':'||inode)>1)",
            [],
        )?;
    }
    let (used, unused) = projects::usage(&t)?;
    for id in unused.into_iter().filter(|_| rules.on("unused")) {
        t.prepare_cached(
            "INSERT OR IGNORE INTO candidates VALUES (?1,'unused','beside a project, but no project uses it')",
        )?
        .execute([id])?;
    }
    // A file a project refers to is never suggested; its extra copies still are.
    for id in used {
        t.prepare_cached("DELETE FROM candidates WHERE node_id=?1 AND category!='duplicate'")?.execute([id])?;
        t.prepare_cached("UPDATE candidates SET reason='used by a project: keep this copy' WHERE node_id=?1")?
            .execute([id])?;
    }
    groups::build(&t)?;
    db::touch(&t)?;
    t.commit()?;
    Ok(())
}

fn this_year() -> i64 {
    // civil year from days since 1970 (Howard Hinnant's method)
    let z = (db::now() as i64) / 86_400 + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    yoe + era * 400 + i64::from((5 * doy + 2) / 153 >= 10)
}

/// A folder named like an event: "2019-04-21 Launch" or "180805_Wedding".
/// Returns (year, "yyyy-mm-dd", the rest of the name).
pub(crate) fn event_date(name: &[u8]) -> Option<(i64, String, Vec<u8>)> {
    let number = |at: usize, len: usize| -> Option<i64> {
        let digits = name.get(at..at + len)?;
        digits.iter().all(u8::is_ascii_digit).then(|| digits.iter().fold(0, |n, d| n * 10 + i64::from(d - b'0')))
    };
    let ends = |at: usize| !name.get(at).is_some_and(u8::is_ascii_digit);
    let long = || -> Option<(i64, i64, i64, usize)> {
        let year = number(0, 4).filter(|y| (2000..2100).contains(y))?;
        let skip = |at: usize| at + usize::from(matches!(name.get(at), Some(b'-' | b'_' | b'.')));
        let at = skip(4);
        let month = number(at, 2)?;
        let at = skip(at + 2);
        let day = number(at, 2)?;
        ends(at + 2).then_some((year, month, day, at + 2))
    };
    let short = || -> Option<(i64, i64, i64, usize)> {
        let all = (2000 + number(0, 2)?, number(2, 2)?, number(4, 2)?, 6);
        ends(6).then_some(all)
    };
    let (year, month, day, mut at) = long().or_else(short)?;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => 28 + i64::from(leap),
        _ => return None,
    };
    if day < 1 || day > days || !(2000..=this_year()).contains(&year) {
        return None;
    }
    while matches!(name.get(at), Some(b' ' | b'_' | b'.' | b'-')) {
        at += 1;
    }
    let rest = name[at..].trim_ascii().iter().map(|&c| if c == b' ' { b'-' } else { c }).collect();
    Some((year, format!("{year:04}-{month:02}-{day:02}"), rest))
}

/// Suggested moves, only where there is a reason. A folder carries its contents.
/// Anything that cannot be identified gets no suggestion and stays where it is.
pub fn propose(con: &Connection) -> Result<()> {
    let rules = Rules::load(con)?;
    let (list, kids) = folders(con)?;
    let mut has_project: HashSet<i64> = list
        .iter()
        .filter(|f| is_package(&text(&f.name).to_lowercase()))
        .filter_map(|f| f.parent)
        .collect();
    {
        let mut q = con.prepare("SELECT parent_id,name,kind FROM nodes WHERE present=1 AND kind!='dir'")?;
        let mut rows = q.query([])?;
        while let Some(row) = rows.next()? {
            let (above, name, kind): (i64, Vec<u8>, String) = (row.get(0)?, row.get(1)?, row.get(2)?);
            let name = text(&name).to_lowercase();
            if (kind == "file" && rules.is_project_ext(&ext(&name))) || is_package(&name) {
                has_project.insert(above);
            }
        }
    }
    let (units, pinned) = groups::units(con)?; // keep a project and the clips it uses together
    let mut holds_pinned: HashSet<&[u8]> = HashSet::new();
    for path in &pinned {
        let mut above = &path[..];
        while above.contains(&b'/') {
            above = parent(above);
            holds_pinned.insert(above);
        }
    }
    let (top_dir, bin_dir) = db::folders(con)?;
    let recode_dir = db::recode_folder(con)?;
    let mut out: Vec<(i64, Vec<u8>, &str)> = Vec::new();
    let below = |id: i64| kids.get(&id).map_or(&[][..], Vec::as_slice);
    let mut stack: Vec<usize> = list.iter().find(|f| f.parent.is_none()).map_or(Vec::new(), |t| below(t.id).to_vec());
    while let Some(i) = stack.pop() {
        let node = &list[i];
        if node.path == top_dir || node.path == bin_dir || node.path == recode_dir || pinned.contains(&node.path) {
            continue;
        }
        let children = below(node.id);
        if holds_pinned.contains(&node.path[..]) {
            stack.extend(children); // part of it must stay, so look inside
            continue;
        }
        let name = text(&node.name).to_lowercase();
        if rules.on("move_backups") && is_backup(&list, children) {
            out.push((node.id, [b"Drive-Backups/", &node.name[..]].concat(), "computer or drive backup"));
        } else if let Some((year, date, event)) = event_date(&node.name).filter(|_| rules.on("move_events")) {
            let mut dest = format!("{year}/{date}").into_bytes();
            if !event.is_empty() {
                dest.push(b'_');
                dest.extend(event);
            }
            out.push((node.id, dest, "date in folder name"));
        } else if let Some(kind) = rules.mapped("move_library", &name) {
            out.push((node.id, format!("Library/{kind}").into_bytes(), "library folder name"));
        } else if !(is_package(&name) || has_project.contains(&node.id) || units.contains(&node.path)) {
            stack.extend(children); // a project folder is never taken apart
        }
    }

    // Flag destinations that collide (ignoring case) or sit inside one another.
    let mut keys: HashMap<Vec<u8>, usize> = HashMap::new();
    for (_, dest, _) in &out {
        *keys.entry(dest.to_ascii_lowercase()).or_default() += 1;
    }
    let mut nested: HashSet<Vec<u8>> = HashSet::new();
    for dest in keys.keys() {
        let mut above = &dest[..];
        while above.contains(&b'/') {
            above = parent(above);
            if keys.contains_key(above) {
                nested.insert(above.to_vec());
                nested.insert(dest.clone());
            }
        }
    }
    let t = con.unchecked_transaction()?;
    t.execute("DELETE FROM proposals", [])?;
    for (id, dest, why) in out {
        let key = dest.to_ascii_lowercase();
        let conflict = keys[&key] > 1 || nested.contains(&key);
        t.prepare_cached("INSERT INTO proposals VALUES (?1,?2,?3,?4)")?
            .execute(params![id, [&top_dir[..], b"/", &dest[..]].concat(), why, conflict])?;
    }
    db::touch(&t)?;
    t.commit()?;
    Ok(())
}
