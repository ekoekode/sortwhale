use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use sortwhale::scan::{self, Progress};

struct Share {
    base: PathBuf,
    root: PathBuf,
}

impl Share {
    fn new(name: &str, files: &[(&str, &[u8])]) -> Share {
        let base = std::env::temp_dir().join(format!("sortwhale-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let root = base.join("share");
        fs::create_dir_all(&root).unwrap();
        let share = Share { base, root };
        for (path, data) in files {
            share.write(path, data);
        }
        share
    }
    fn write(&self, path: &str, data: &[u8]) {
        let full = self.root.join(path);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, data).unwrap();
    }
    fn index(&self) -> Connection {
        let (con, root) = scan::open(&self.root, &self.base.join("c.db")).unwrap();
        scan::scan(&con, &root, &HashSet::new(), &mut |_| Ok(())).unwrap();
        scan::hash_candidates(&con, &root, &mut |_| Ok(())).unwrap();
        con
    }
}

impl Drop for Share {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn paths(con: &Connection, filter: &str) -> Vec<String> {
    let sql = format!("SELECT path FROM nodes WHERE present=1 AND path<>x'' AND {filter} ORDER BY path");
    let mut q = con.prepare(&sql).unwrap();
    q.query_map([], |r| r.get::<_, Vec<u8>>(0))
        .unwrap()
        .map(|p| String::from_utf8_lossy(&p.unwrap()).into_owned())
        .collect()
}

#[test]
fn skips_system_folders_and_never_follows_links() {
    let share = Share::new("skip", &[("a/clip.mp4", b"x"), ("@eaDir/t.jpg", b"t"), ("#recycle/o", b"o")]);
    fs::create_dir_all(share.base.join("outside")).unwrap();
    fs::write(share.base.join("outside/secret"), b"s").unwrap();
    symlink(share.base.join("outside"), share.root.join("away")).unwrap();
    let con = share.index();
    assert_eq!(paths(&con, "1"), ["a", "a/clip.mp4", "away"]);
    assert_eq!(paths(&con, "kind='link'"), ["away"]);
}

#[test]
fn finds_duplicates_and_notices_changes() {
    let big = vec![7u8; 3 << 20];
    let mut other = big.clone();
    other[(3 << 20) / 2 + 5] = 8; // differs inside the middle sample
    let share = Share::new("dup", &[("a", &big), ("b", &big), ("c", &other)]);
    fs::hard_link(share.root.join("a"), share.root.join("a2")).unwrap();
    let con = share.index();
    assert_eq!(paths(&con, "sample_hash IS (SELECT sample_hash FROM nodes WHERE path=CAST('a' AS BLOB))"), ["a", "a2", "b"]);
    drop(con);
    share.write("b", b"new");
    fs::remove_file(share.root.join("c")).unwrap();
    let con = share.index();
    assert_eq!(paths(&con, "sample_hash IS NOT NULL AND path=CAST('b' AS BLOB)"), Vec::<String>::new());
    assert_eq!(paths(&con, "1"), ["a", "a2", "b"]);
}

#[test]
fn a_stopped_scan_resumes() {
    let share = Share::new("stop", &[("a/1", b"1"), ("b/2", b"2"), ("c/3", b"3")]);
    let (con, root) = scan::open(&share.root, &share.base.join("c.db")).unwrap();
    let stopped = scan::scan(&con, &root, &HashSet::new(), &mut |p| match p {
        Progress::Folder { done: 2, .. } => Err("stop".into()),
        _ => Ok(()),
    });
    assert!(stopped.is_err());
    let open: i64 = con.query_row("SELECT COUNT(*) FROM scans WHERE finished IS NULL", [], |r| r.get(0)).unwrap();
    assert_eq!(open, 1);
    scan::scan(&con, &root, &HashSet::new(), &mut |_| Ok(())).unwrap();
    assert_eq!(paths(&con, "kind='file'"), ["a/1", "b/2", "c/3"]);
}

#[test]
fn an_unreadable_folder_does_not_look_deleted() {
    let share = Share::new("locked", &[("a/keep", b"k")]);
    drop(share.index());
    let folder = share.root.join("a");
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o000)).unwrap();
    let con = share.index();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(paths(&con, "kind='file'"), ["a/keep"]);
}

#[test]
fn the_database_stays_outside_and_private() {
    let share = Share::new("db", &[("a", b"a")]);
    assert!(scan::open(&share.root, &share.root.join("c.db")).is_err());
    assert!(!share.root.join("c.db").exists());
    drop(share.index());
    let mode = fs::metadata(share.base.join("c.db")).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    assert!(scan::open(Path::new("/tmp"), &share.base.join("c.db")).is_err());
}

#[test]
fn only_verifying_notices_a_difference_between_the_samples() {
    let big = vec![7u8; 4 << 20];
    let mut other = big.clone();
    other[1_500_000] = 1;
    let share = Share::new("verify", &[("a", &big), ("b", &big), ("c", &other)]);
    let con = share.index();
    let sets: Vec<String> = con
        .prepare("SELECT DISTINCT sample_hash FROM nodes WHERE sample_hash IS NOT NULL")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(sets.len(), 1);
    assert_eq!(paths(&con, "full_hash IS NOT NULL"), Vec::<String>::new());
    let (proven, differ) = scan::verify(&con, &share.root, &sets, &mut |_| Ok(())).unwrap();
    assert_eq!((proven, differ.len()), (0, 3));
    let kept: i64 = con
        .query_row("SELECT COUNT(*) FROM nodes WHERE sample_hash=(SELECT sample_hash FROM nodes WHERE path=CAST('a' AS BLOB))", [], |r| r.get(0))
        .unwrap();
    assert_eq!(kept, 2);
}
