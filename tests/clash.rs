//! A change that would put two files at one path is refused, renamed or skipped, as asked.
use std::collections::HashSet;
use std::fs;

use rusqlite::Connection;
use sortwhale::clash::{choose, Clash};
use sortwhale::plan::{edit, enc, Model};
use sortwhale::{analyze, scan};

fn site(label: &str) -> Connection {
    let base = std::env::temp_dir().join(format!("sortwhale-c-{}-{label}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    for (path, text) in [("a/clip.mov", "one"), ("b/Clip.mov", "two!"), ("b/other.mov", "three"), ("c/free.txt", "x")] {
        let path = base.join("share").join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let (con, root) = scan::open(&base.join("share"), &base.join("c.db")).unwrap();
    scan::scan(&con, &root, &HashSet::new(), &mut |_| Ok(())).unwrap();
    analyze::find_candidates(&con).unwrap();
    Model::new(&con).unwrap();
    con
}

fn node(con: &Connection, path: &str) -> i64 {
    con.query_row("SELECT id FROM nodes WHERE path=?1", [path.as_bytes()], |r| r.get(0)).unwrap()
}

fn at(con: &Connection, path: &str) -> String {
    let found: Vec<u8> = con.query_row("SELECT vpath FROM eff WHERE id=?1", [node(con, path)], |r| r.get(0)).unwrap();
    String::from_utf8(found).unwrap()
}

fn colliding(con: &Connection) -> i64 {
    con.query_row("SELECT COUNT(*) FROM eff WHERE conflict=1", [], |r| r.get(0)).unwrap()
}

#[test]
fn refused_whole_with_the_names_it_would_give() {
    let con = site("refuse");
    let m = Model::over(&con);
    let _choice = choose("");
    let edits = [edit(node(&con, "b"), "dest", Some(&enc(b"a")))];
    let refused = m.apply("user", "merge folders", &edits).unwrap_err();
    let clash = refused.downcast_ref::<Clash>().expect("a clash");
    assert_eq!((clash.count, clash.can_rename, clash.can_skip), (1, true, true), "{clash:?}");
    assert_eq!(clash.renames, vec![("a/Clip.mov".to_string(), "Clip (2).mov".to_string())]);
    assert_eq!((at(&con, "b/Clip.mov").as_str(), at(&con, "b/other.mov").as_str(), colliding(&con)), ("b/Clip.mov", "b/other.mov", 0));
    assert_eq!(con.query_row("SELECT COUNT(*) FROM change_sets", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
}

#[test]
fn rename_moves_everything_and_undoes_in_one_step() {
    let con = site("rename");
    let m = Model::over(&con);
    let _choice = choose("rename");
    let done = m.apply("user", "merge folders", &[edit(node(&con, "b"), "dest", Some(&enc(b"a")))]).unwrap();
    assert_eq!((at(&con, "b/Clip.mov").as_str(), at(&con, "b/other.mov").as_str(), colliding(&con)), ("a/Clip (2).mov", "a/other.mov", 0));
    m.flip(done.change_set.unwrap()).unwrap();
    assert_eq!(at(&con, "b/Clip.mov"), "b/Clip.mov");
}

#[test]
fn skip_leaves_only_the_clashing_file_behind() {
    let con = site("skip");
    let m = Model::over(&con);
    let _choice = choose("skip");
    m.apply("user", "merge folders", &[edit(node(&con, "b"), "dest", Some(&enc(b"a")))]).unwrap();
    assert_eq!((at(&con, "b/Clip.mov").as_str(), at(&con, "b/other.mov").as_str(), colliding(&con)), ("b/Clip.mov", "a/other.mov", 0));
}

#[test]
fn an_old_clash_does_not_block_other_work() {
    let con = site("old");
    let m = Model::over(&con);
    m.apply("user", "before the rule", &[edit(node(&con, "b"), "dest", Some(&enc(b"a")))]).unwrap();
    assert_eq!(colliding(&con), 2);
    let _choice = choose("");
    m.apply("user", "unrelated", &[edit(node(&con, "c/free.txt"), "dest", Some(&enc(b"a/free.txt")))]).unwrap();
}

#[test]
fn accented_names_that_differ_only_in_case_still_clash() {
    let con = site("accent");
    let base = std::env::temp_dir().join(format!("sortwhale-c-{}-accent/share", std::process::id()));
    fs::write(base.join("a/café.mov"), "1").unwrap();
    fs::write(base.join("b/CAFÉ.mov"), "22").unwrap();
    scan::scan(&con, &base, &HashSet::new(), &mut |_| Ok(())).unwrap();
    analyze::find_candidates(&con).unwrap();
    let m = Model::new(&con).unwrap();
    let _choice = choose("");
    let refused = m.apply("user", "move", &[edit(node(&con, "b/CAFÉ.mov"), "dest", Some(&enc("a/CAFÉ.mov".as_bytes())))]).unwrap_err();
    let clash = refused.downcast_ref::<Clash>().expect("a clash");
    assert_eq!((clash.count, clash.can_rename, clash.can_skip), (1, true, true), "{clash:?}");
}

#[test]
fn moving_on_the_files_page_counts_as_a_change() {
    // so it waits while files are being moved, and saved answers are thrown away
    assert!(sortwhale::writes::changes("arrange", &serde_json::json!({})));
}

#[test]
fn what_the_agent_queues_may_not_collide_either() {
    let con = site("agent");
    let m = Model::over(&con);
    let _choice = choose("");
    let branches = || con.query_row("SELECT COUNT(*) FROM lines WHERE name LIKE 'claude%'", [], |r| r.get::<_, i64>(0)).unwrap();
    let refused = m.apply("claude", "merge folders", &[edit(node(&con, "b"), "dest", Some(&enc(b"a")))]).unwrap_err();
    assert!(refused.downcast_ref::<Clash>().is_some(), "{refused}");
    assert_eq!(branches(), 0, "nothing is queued");
    let done = m.apply("claude", "tidy", &[edit(node(&con, "c/free.txt"), "dest", Some(&enc(b"a/free.txt")))]).unwrap();
    assert_eq!((done.changes, branches(), at(&con, "c/free.txt").as_str()), (1, 1, "c/free.txt"), "queued, the plan untouched");
}

#[test]
fn a_clash_already_in_the_plan_can_be_renamed_or_left_in_source() {
    for (action, expect) in [("rename", "a/Clip (2).mov"), ("source", "b/Clip.mov")] {
        let con = site(&format!("standing-{action}"));
        let m = Model::over(&con);
        // as after a new index: saved without anyone being asked
        m.apply("user", "move", &[edit(node(&con, "b/Clip.mov"), "dest", Some(&enc(b"a/Clip.mov")))]).unwrap();
        let found = m.standing_clashes("").unwrap();
        assert_eq!((found["count"].as_i64(), found["skip"].as_bool()), (Some(1), Some(true)), "{found}");
        m.standing_clashes(action).unwrap();
        assert_eq!((at(&con, "b/Clip.mov").as_str(), at(&con, "a/clip.mov").as_str(), colliding(&con)), (expect, "a/clip.mov", 0));
    }
}

#[test]
fn the_same_accent_written_two_ways_is_one_name() {
    let con = site("forms");
    let m = Model::over(&con);
    m.apply("user", "one", &[edit(node(&con, "c/free.txt"), "dest", Some(&enc("a/caf\u{e9}.mov".as_bytes())))]).unwrap();
    let _choice = choose("");
    let two = [edit(node(&con, "b/other.mov"), "dest", Some(&enc("a/cafe\u{301}.mov".as_bytes())))];
    assert!(m.apply("user", "two", &two).unwrap_err().downcast_ref::<Clash>().is_some());
}

#[test]
fn an_open_final_cut_library_is_not_moved() {
    let base = std::env::temp_dir().join(format!("sortwhale-c-{}-open", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let library = base.join("share/Show.fcpbundle");
    fs::create_dir_all(&library).unwrap();
    fs::write(library.join("CurrentVersion.flexolibrary"), "db").unwrap();
    let (con, root) = scan::open(&base.join("share"), &base.join("c.db")).unwrap();
    scan::scan(&con, &root, &HashSet::new(), &mut |_| Ok(())).unwrap();
    analyze::find_candidates(&con).unwrap();
    let m = Model::new(&con).unwrap();
    m.apply("user", "move", &[edit(node(&con, "Show.fcpbundle"), "dest", Some(&enc(b"Projects/Show.fcpbundle")))]).unwrap();
    assert!(!sortwhale::slim::looks_open(&library));
    // opened after indexing: the disk is what counts
    fs::write(library.join("CurrentVersion.flexolibrary-wal"), "").unwrap();
    assert!(sortwhale::slim::looks_open(&library));
    let (moves, _, skipped) = sortwhale::executor::planned(&m).unwrap();
    assert_eq!((moves.len(), skipped.len()), (0, 1));
}
