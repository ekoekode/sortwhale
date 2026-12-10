//! Rules: the defaults are the old built-in lists; changes change only what is suggested.
use std::collections::HashSet;
use std::fs;

use rusqlite::Connection;
use serde_json::json;
use sortwhale::rules::Rules;
use sortwhale::{analyze, db, projects, scan, tasks};

/// Index these files, apply the rule changes, then read projects and make suggestions.
fn index(name: &str, files: &[(&str, &[u8])], changes: &[(&str, serde_json::Value)]) -> Connection {
    let base = std::env::temp_dir().join(format!("sortwhale-r-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let root = base.join("share");
    for (path, data) in files {
        let full = root.join(path);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, data).unwrap();
    }
    let (con, root) = scan::open(&root, &base.join("c.db")).unwrap();
    for (id, change) in changes {
        Rules::set(&con, id, change).unwrap();
    }
    scan::scan(&con, &root, &HashSet::new(), &mut |_| Ok(())).unwrap();
    scan::hash_candidates(&con, &root, &mut |_| Ok(())).unwrap();
    projects::read(&con, &root, &mut |_, _, _| Ok(())).unwrap();
    analyze::find_candidates(&con).unwrap();
    analyze::propose(&con).unwrap();
    fs::remove_dir_all(&base).unwrap();
    con
}

fn categories(con: &Connection, path: &str) -> Vec<String> {
    let mut q = con
        .prepare("SELECT category FROM candidates c JOIN nodes n ON n.id=c.node_id WHERE n.path=?1 ORDER BY 1")
        .unwrap();
    q.query_map([path.as_bytes()], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
}

fn moved(con: &Connection, from: &str) -> Option<String> {
    con.query_row(
        "SELECT CAST(dest AS TEXT) FROM proposals p JOIN nodes n ON n.id=p.node_id WHERE n.path=?1",
        [from.as_bytes()],
        |r| r.get(0),
    )
    .ok()
}

const PREMIERE: &[u8] = b"not a project that can be read";

#[test]
fn defaults_are_the_old_lists() {
    let con = db::connect(&std::env::temp_dir().join(format!("sortwhale-r-def-{}.db", std::process::id()))).unwrap();
    let rules = Rules::load(&con).unwrap();
    // Logic freeze files are the one thing left off until asked for
    assert!(rules.entries.iter().all(|e| e.enabled || e.id == "slim_logic_freeze"));
    assert!(rules.has("sys_names", ".ds_store") && rules.has("sys_names", "thumbs.db") && rules.has("sys_names", "desktop.ini"));
    assert!(rules.has("cache_dirs", "media cache files") && rules.has("cache_ext", ".pek"));
    assert!(rules.has("installer_ext", ".dmg"));
    assert_eq!(rules.mapped("move_library", "sfx"), Some("Music"));
    assert_eq!(rules.mapped("move_library", "logos"), Some("Graphics"));
    for ext in [".prproj", ".fcpxml", ".aep", ".aepx", ".drp", ".ptx", ".ptf"] {
        assert!(rules.is_project_ext(ext), "{ext}");
    }
    assert!(!rules.is_project_ext(".mp4"));
    assert_eq!(rules.project_type(".prproj").unwrap().reader, Some("premiere"));
    drop(con);
    let _ = fs::remove_file(std::env::temp_dir().join(format!("sortwhale-r-def-{}.db", std::process::id())));
}

#[test]
fn system_and_cache_rules_switch_and_extend() {
    let files: &[(&str, &[u8])] = &[
        ("a/.DS_Store", b"1"),
        ("a/._clip.mov", b"2"),
        ("a/Media Cache/x.mov", b"3"),
        ("a/y.pek", b"4"),
        ("a/notes.tmp", b"5"),
    ];
    let con = index("sys", files, &[]);
    assert_eq!(categories(&con, "a/.DS_Store"), ["junk"]);
    assert_eq!(categories(&con, "a/._clip.mov"), ["junk"]);
    assert_eq!(categories(&con, "a/Media Cache/x.mov"), ["cache"]);
    assert_eq!(categories(&con, "a/y.pek"), ["cache"]);
    assert!(categories(&con, "a/notes.tmp").is_empty());

    let con = index("sys-off", files, &[
        ("sys_names", json!({ "enabled": false })),
        ("sys_appledouble", json!({ "enabled": false })),
        ("cache_dirs", json!({ "enabled": false })),
    ]);
    assert!(categories(&con, "a/.DS_Store").is_empty());
    assert!(categories(&con, "a/._clip.mov").is_empty());
    assert!(categories(&con, "a/Media Cache/x.mov").is_empty());
    assert_eq!(categories(&con, "a/y.pek"), ["cache"]); // its own rule is still on

    let con = index("sys-more", files, &[("sys_names", json!({ "values": [".DS_Store", "NOTES.TMP"] }))]);
    assert_eq!(categories(&con, "a/notes.tmp"), ["junk"]);
    assert!(categories(&con, "a/.DS_Store").len() == 1); // names are compared in lower case
}

#[test]
fn a_project_type_switched_off_still_protects_footage() {
    let files: &[(&str, &[u8])] = &[("P/p.prproj", PREMIERE), ("P/b.mp4", b"bb")];
    let con = index("types-on", files, &[]);
    let status: String = con.query_row("SELECT status FROM projects", [], |r| r.get(0)).unwrap();
    assert_eq!(status, "unreadable");

    let con = index("types-off", files, &[("type_premiere", json!({ "enabled": false }))]);
    let (status, detail): (String, String) =
        con.query_row("SELECT status,detail FROM projects", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!((status.as_str(), detail.as_str()), ("skipped", "switched off in the rules"));
    assert!(categories(&con, "P/b.mp4").is_empty(), "footage beside a skipped project is never unused");
}

#[test]
fn move_rules_switch_and_map() {
    let files: &[(&str, &[u8])] = &[("2019-04-21 Launch/a.jpg", b"1"), ("Clips/b.jpg", b"2"), ("Music/c.mp3", b"3")];
    let con = index("moves", files, &[]);
    assert_eq!(moved(&con, "2019-04-21 Launch").as_deref(), Some("sorted/2019/2019-04-21_Launch"));
    assert_eq!(moved(&con, "Music").as_deref(), Some("sorted/Library/Music"));
    assert_eq!(moved(&con, "Clips"), None);

    let con = index("moves-off", files, &[
        ("move_events", json!({ "enabled": false })),
        ("move_library", json!({ "values": ["clips:Footage"] })),
    ]);
    assert_eq!(moved(&con, "2019-04-21 Launch"), None);
    assert_eq!(moved(&con, "Music"), None);
    assert_eq!(moved(&con, "Clips").as_deref(), Some("sorted/Library/Footage"));
}

#[test]
fn changes_are_checked_and_mark_the_task_outdated() {
    let con = db::connect(&std::env::temp_dir().join(format!("sortwhale-r-chk-{}.db", std::process::id()))).unwrap();
    assert!(Rules::set(&con, "no_such_rule", &json!({})).is_err());
    assert!(Rules::set(&con, "sys_names", &json!({ "values": ["a/b"] })).is_err());
    assert!(Rules::set(&con, "sys_names", &json!({ "values": [""] })).is_err());
    assert_eq!(Rules::set(&con, "move_events", &json!({ "enabled": false })).unwrap(), "moves");
    assert!(!Rules::load(&con).unwrap().on("move_events"));

    for id in ["scan", "ends", "samples", "media", "projects", "candidates", "slim", "folders", "moves", "build"] {
        tasks::begin(&con, id).unwrap();
        tasks::finish(&con, id, 1).unwrap();
    }
    tasks::stale(&con, "moves").unwrap();
    let status: Vec<String> = tasks::list(&con).unwrap().iter().map(|t| t["status"].as_str().unwrap().into()).collect();
    assert_eq!(status, ["done", "done", "done", "done", "done", "done", "done", "done", "outdated", "outdated"]);
    tasks::begin(&con, "moves").unwrap();
    tasks::finish(&con, "moves", 1).unwrap();
    tasks::begin(&con, "build").unwrap();
    tasks::finish(&con, "build", 1).unwrap();
    assert!(tasks::list(&con).unwrap().iter().all(|t| t["status"] == "done"));
    drop(con);
    let _ = fs::remove_file(std::env::temp_dir().join(format!("sortwhale-r-chk-{}.db", std::process::id())));
}
