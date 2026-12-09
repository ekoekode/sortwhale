use std::collections::{HashMap, HashSet};
use std::fs;

use rusqlite::Connection;
use sortwhale::plan::{edit, Model, ROOT};
use sortwhale::{analyze, projects, scan};

fn index(name: &str, files: &[(&str, &[u8])]) -> Connection {
    let base = std::env::temp_dir().join(format!("sortwhale-p-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let root = base.join("share");
    for (path, data) in files {
        let full = root.join(path);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, data).unwrap();
    }
    let (con, root) = scan::open(&root, &base.join("c.db")).unwrap();
    scan::scan(&con, &root, &HashSet::new(), &mut |_| Ok(())).unwrap();
    scan::hash_candidates(&con, &root, &mut |_| Ok(())).unwrap();
    projects::read(&con, &root, &mut |_, _, _| Ok(())).unwrap();
    analyze::find_candidates(&con).unwrap();
    analyze::propose(&con).unwrap();
    con
}

const OLD: &[(&str, &[u8])] = &[("Old/a.mov", b"a"), ("Old/b.mov", b"bb"), ("Old/c.mov", b"ccc")];

fn node(con: &Connection, path: &str) -> i64 {
    con.query_row("SELECT id FROM nodes WHERE path=?1", [path.as_bytes()], |r| r.get(0)).unwrap()
}

fn planned(m: &Model, path: &str) -> String {
    m.con
        .query_row("SELECT CAST(vpath AS TEXT) FROM eff WHERE id=?1", [node(m.con, path)], |r| r.get(0))
        .unwrap()
}

fn move_to(m: &Model, path: &str, into: &str) -> i64 {
    let edits = m.move_edits(&[node(m.con, path)], &[], into.as_bytes(), None).unwrap();
    m.apply("user", "m", &edits).unwrap().change_set.unwrap()
}

fn marked(m: &Model, path: &str, column: &str) -> bool {
    m.con.query_row(&format!("SELECT {column} FROM eff WHERE id=?1"), [node(m.con, path)], |r| r.get(0)).unwrap()
}

#[test]
fn branch_edits_stay_apart_until_merged_and_can_be_undone() {
    let con = index("apart", OLD);
    let m = Model::new(&con).unwrap();
    move_to(&m, "Old/a.mov", "Main");
    m.switch(&m.create_branch("trial").unwrap()).unwrap();
    let change = move_to(&m, "Old/b.mov", "Trial");
    assert_eq!(planned(&m, "Old/a.mov"), "Main/a.mov");
    m.switch(ROOT).unwrap();
    assert_eq!(planned(&m, "Old/b.mov"), "Old/b.mov");
    assert!(m.flip(change).is_err());
    let diff = m.compare(ROOT, "trial", false).unwrap();
    assert_eq!(diff.len(), 1);
    assert_eq!(diff[0].there.as_deref(), Some(&b"Trial/b.mov"[..]));
    let (merged, conflicts) = m.merge("trial", None, false).unwrap();
    assert_eq!((planned(&m, "Old/b.mov").as_str(), conflicts), ("Trial/b.mov", 0));
    m.flip(merged.change_set.unwrap()).unwrap();
    assert_eq!(planned(&m, "Old/b.mov"), "Old/b.mov");
}

#[test]
fn conflicts_wait_for_you() {
    let con = index("conflict", OLD);
    let m = Model::new(&con).unwrap();
    m.switch(&m.create_branch("trial").unwrap()).unwrap();
    move_to(&m, "Old/a.mov", "Trial");
    move_to(&m, "Old/c.mov", "Trial");
    m.switch(ROOT).unwrap();
    move_to(&m, "Old/a.mov", "Main");
    let rows = m.branch_changes("trial", 100).unwrap();
    assert_eq!(rows.iter().map(|r| r.conflict).collect::<Vec<_>>(), [true, false]);
    assert_eq!(m.merge("trial", None, false).unwrap().1, 1);
    assert_eq!(planned(&m, "Old/a.mov"), "Main/a.mov");
    assert_eq!(planned(&m, "Old/c.mov"), "Trial/c.mov");
    m.merge("trial", Some(&HashSet::from([node(&con, "Old/a.mov")])), true).unwrap();
    assert_eq!(planned(&m, "Old/a.mov"), "Trial/a.mov");
}

#[test]
fn claude_waits_on_its_branch_and_your_decision_wins() {
    let con = index("claude", OLD);
    let m = Model::new(&con).unwrap();
    let a = node(&con, "Old/a.mov");
    let out = m.apply("claude", "c", &[edit(a, "delete", Some("1"))]).unwrap();
    assert_eq!(out.branch.as_deref(), Some("claude"));
    assert!(!marked(&m, "Old/a.mov", "dele"));
    assert!(m.apply("claude", "c", &[edit(a, "verified", Some("1"))]).is_err());
    m.apply("user", "u", &[edit(a, "delete", Some("0"))]).unwrap();
    assert_eq!(m.merge("claude", None, false).unwrap().1, 1);
    // and Claude cannot touch a folder holding something you decided
    let old = node(&con, "Old");
    assert_eq!(m.apply("claude", "c", &[edit(old, "delete", Some("1"))]).unwrap().locked, 1);
}

#[test]
fn plans_are_independent_and_private_is_shared() {
    let con = index("plans", OLD);
    let m = Model::new(&con).unwrap();
    move_to(&m, "Old/a.mov", "One");
    m.switch(&m.create_plan("Plan 2", None).unwrap()).unwrap();
    assert_eq!(planned(&m, "Old/a.mov"), "Old/a.mov");
    move_to(&m, "Old/b.mov", "Two");
    m.apply("user", "p", &[edit(node(&con, "Old/c.mov"), "private", Some("1"))]).unwrap();
    m.switch(&m.create_branch("side").unwrap()).unwrap();
    move_to(&m, "Old/a.mov", "Side");
    m.switch(ROOT).unwrap();
    assert_eq!(planned(&m, "Old/a.mov"), "One/a.mov");
    assert_eq!(planned(&m, "Old/b.mov"), "Old/b.mov");
    assert!(marked(&m, "Old/c.mov", "priv"));
    m.merge("side", None, false).unwrap();
    assert_eq!(m.current().unwrap(), "Plan 2");
    assert_eq!(planned(&m, "Old/a.mov"), "Side/a.mov");
    m.switch(&m.create_plan("Copy", Some(ROOT)).unwrap()).unwrap();
    assert_eq!(planned(&m, "Old/a.mov"), "One/a.mov");
    m.rename_line("Copy", "Copy 2").unwrap();
    m.delete_line("Plan 2").unwrap();
    let names: Vec<String> = m.list().unwrap().into_iter().map(|l| l.name).collect();
    assert_eq!(names, [ROOT, "Copy 2"]);
    assert!(m.create_branch(ROOT).is_err());
}

#[test]
fn suggestions_keep_one_copy_and_merging_them_is_not_review() {
    let con = index("seed", &[
        ("PC1/Windows/w", b"w1"), ("PC1/Users/a/Downloads/x.mp4", b"same"),
        ("PC1/Program Files/p", b"p1"),
        ("PC2/Windows/w", b"w22"), ("PC2/Users/b/Downloads/x.mp4", b"same"),
        ("PC2/Program Files/p", b"p222"),
    ]);
    let m = Model::new(&con).unwrap();
    m.switch(&m.create_branch("try").unwrap()).unwrap();
    m.apply_suggestions().unwrap();
    m.merge("try", None, false).unwrap();
    let kept = [marked(&m, "PC1/Users/a/Downloads/x.mp4", "dele"), marked(&m, "PC2/Users/b/Downloads/x.mp4", "dele")];
    assert_eq!(kept.iter().filter(|&&gone| !gone).count(), 1);
    let waiting = m.confirm_deletes(true).unwrap().changes;
    assert!(waiting > 0);
    m.confirm_deletes(false).unwrap();
    assert_eq!(m.confirm_deletes(true).unwrap().changes, 0);
}

#[test]
fn totals_and_collisions_follow_edits() {
    let con = index("totals", &[("A/x.mov", b"aaaa"), ("B/x.mov", b"bb")]);
    let m = Model::new(&con).unwrap();
    let clashes = || -> i64 { con.query_row("SELECT SUM(conflict) FROM eff", [], |r| r.get(0)).unwrap() };
    let change = move_to(&m, "B/x.mov", "A");
    assert_eq!(clashes(), 2);
    let folder: (i64, i64) = con
        .query_row("SELECT size,conflict FROM vd WHERE side=1 AND path=CAST('A' AS BLOB)", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(folder, (6, 2));
    m.flip(change).unwrap();
    assert_eq!(clashes(), 0);
    assert!(m.apply_as("user", "n", &[], &HashMap::new(), true).unwrap().change_set.is_none());
    assert!(m.move_edits(&[node(&con, "A")], &[], b"A/inner", None).is_err());
    assert!(m.move_edits(&[node(&con, "A")], &[], b"_deleted", None).is_err());
}
