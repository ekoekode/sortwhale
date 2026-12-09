use std::collections::HashSet;
use std::fs;
use std::io::Write;

use flate2::write::GzEncoder;
use rusqlite::Connection;
use sortwhale::{analyze, projects, scan};

fn premiere(paths: &[&str]) -> Vec<u8> {
    let body: String = paths.iter().map(|p| format!("<FilePath>{p}</FilePath>")).collect();
    let mut gz = GzEncoder::new(Vec::new(), Default::default());
    write!(gz, "<?xml version='1.0'?><PremiereData>{body}</PremiereData>").unwrap();
    gz.finish().unwrap()
}

fn index(name: &str, files: &[(&str, Vec<u8>)]) -> Connection {
    let base = std::env::temp_dir().join(format!("sortwhale-s-{}-{name}", std::process::id()));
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
    fs::remove_dir_all(&base).unwrap();
    con
}

fn categories(con: &Connection, path: &str) -> Vec<String> {
    let mut q = con
        .prepare("SELECT category FROM candidates c JOIN nodes n ON n.id=c.node_id WHERE n.path=?1 ORDER BY 1")
        .unwrap();
    q.query_map([path.as_bytes()], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
}

fn status(con: &Connection) -> String {
    con.query_row("SELECT status FROM projects", [], |r| r.get(0)).unwrap()
}

#[test]
fn only_a_fully_read_project_makes_footage_unused() {
    let con = index("used", &[
        ("P/p.prproj", premiere(&["/x/P/a.mp4"])),
        ("P/a.mp4", b"a".to_vec()),
        ("P/b.mp4", b"bb".to_vec()),
    ]);
    assert_eq!(status(&con), "read");
    assert!(categories(&con, "P/a.mp4").is_empty());
    assert_eq!(categories(&con, "P/b.mp4"), ["unused"]);
}

#[test]
fn damaged_or_hostile_projects_protect_their_footage() {
    let cut = premiere(&["/x/P/a.mp4"]);
    let cases: [(&str, Vec<u8>); 6] = [
        ("words", b"not xml".to_vec()),
        ("truncated", b"<a><FilePath>/x/P/a.mp4</FilePath>".to_vec()),
        ("halfgzip", cut[..cut.len() / 2].to_vec()),
        ("entities", br#"<!DOCTYPE x [<!ENTITY a "aaaa">]><x>&a;</x>"#.to_vec()),
        ("two", b"<a></a><b></b>".to_vec()),
        ("empty", Vec::new()),
    ];
    for (name, bytes) in cases {
        let con = index(name, &[("P/p.prproj", bytes), ("P/b.mp4", b"bb".to_vec())]);
        assert_eq!(status(&con), "unreadable", "{name}");
        assert!(categories(&con, "P/b.mp4").is_empty(), "{name}");
    }
}

#[test]
fn dated_folders_are_suggested_and_projects_stay_whole() {
    let con = index("moves", &[
        ("180805_Wedding/p.jpg", b"p".to_vec()),
        ("2019-02-30 nonsense/q.jpg", b"q".to_vec()),
        ("Far/far.prproj", premiere(&["/x/Elsewhere/c.mp4"])),
        ("Elsewhere/c.mp4", b"c".to_vec()),
    ]);
    let moves: Vec<String> = con
        .prepare("SELECT CAST(dest AS TEXT) FROM proposals")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(moves, ["sorted/2018/2018-08-05_Wedding"]);
}

#[test]
fn an_unchanged_project_is_not_opened_again() {
    use std::os::unix::fs::PermissionsExt;
    let base = std::env::temp_dir().join(format!("sortwhale-s-{}-again", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let root = base.join("share");
    fs::create_dir_all(root.join("P")).unwrap();
    fs::write(root.join("P/p.prproj"), premiere(&["/x/P/a.mp4"])).unwrap();
    fs::write(root.join("P/a.mp4"), b"aa").unwrap();
    fs::write(root.join("P/b.mp4"), b"bb").unwrap();
    let (con, root) = scan::open(&root, &base.join("c.db")).unwrap();
    let read = |con: &Connection, root: &std::path::Path| {
        scan::scan(con, root, &HashSet::new(), &mut |_| Ok(())).unwrap();
        projects::read(con, root, &mut |_, _, _| Ok(())).unwrap();
        let used: i64 = con.query_row("SELECT COUNT(*) FROM refs", [], |r| r.get(0)).unwrap();
        (status(con), used)
    };
    assert_eq!(read(&con, &root), ("read".into(), 1));
    // if the file were opened now it could not be read; the saved read is used instead
    fs::set_permissions(root.join("P/p.prproj"), fs::Permissions::from_mode(0o000)).unwrap();
    let unreadable_to_us = fs::File::open(root.join("P/p.prproj")).is_err();
    let again = read(&con, &root);
    if unreadable_to_us {
        assert_eq!(again, ("read".into(), 1));
    }
    // a changed file is read again
    fs::set_permissions(root.join("P/p.prproj"), fs::Permissions::from_mode(0o644)).unwrap();
    fs::write(root.join("P/p.prproj"), premiere(&["/x/P/a.mp4", "/x/P/b.mp4"])).unwrap();
    assert_eq!(read(&con, &root), ("read".into(), 2));
    fs::remove_dir_all(&base).unwrap();
}
