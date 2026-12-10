//! Apply moves real files, so these check what it must never do.
use std::collections::{HashMap, HashSet};
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde_json::Value;
use sortwhale::plan::{edit, enc, Model};
use sortwhale::runner::{rename, Runner};
use sortwhale::{analyze, executor, projects, scan};

const NASTY: [&str; 5] = ["it's.mov", "-rf.mov", "$(touch PWNED).mov", "a\nb.mov", "`id`;x.mov"];

struct Site {
    root: PathBuf,
    db: PathBuf,
    con: Connection,
}

fn index(site: &Path, db: &Path) -> Connection {
    let (con, root) = scan::open(site, db).unwrap();
    scan::scan(&con, &root, &HashSet::new(), &mut |_| Ok(())).unwrap();
    scan::hash_candidates(&con, &root, &mut |_| Ok(())).unwrap();
    projects::read(&con, &root, &mut |_, _, _| Ok(())).unwrap();
    analyze::find_candidates(&con).unwrap();
    analyze::propose(&con).unwrap();
    con
}

fn site(label: &str) -> Site {
    let base = std::env::temp_dir().join(format!("sortwhale-a-{}-{label}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let root = base.join("share");
    let mut files: Vec<String> = NASTY.iter().map(|n| format!("2019-04-21 Launch/Raw/{n}")).collect();
    files.extend(["Old/junk.tmp", "Old/keep.wav", "Edit.logicx/Media/a.wav"].map(String::from));
    for (i, rel) in files.iter().enumerate() {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "x".repeat(i + 1)).unwrap();
    }
    fs::create_dir_all(root.join("Edit.logicx/Empty")).unwrap();
    let db = base.join("c.db");
    let con = index(&root, &db);
    let m = Model::new(&con).unwrap();
    m.apply_suggestions().unwrap();
    // move the rest somewhere too, so there is always something to do
    let edits = [
        edit(node(&con, "2019-04-21 Launch"), "dest", Some(&enc(b"sorted/2019/Launch"))),
        edit(node(&con, "Edit.logicx"), "dest", Some(&enc(b"sorted/Edit.logicx"))),
        edit(node(&con, "Old/junk.tmp"), "delete", Some("1")),
    ];
    m.apply("user", "test", &edits).unwrap();
    Site { root: fs::canonicalize(root).unwrap(), db, con }
}

fn node(con: &Connection, path: &str) -> i64 {
    con.query_row("SELECT id FROM nodes WHERE path=?1", [path.as_bytes()], |r| r.get(0)).unwrap()
}

fn files(root: &Path) -> Vec<(String, u64)> {
    fn walk(at: &Path, root: &Path, out: &mut Vec<(String, u64)>) {
        for e in fs::read_dir(at).unwrap() {
            let e = e.unwrap();
            if e.file_type().unwrap().is_dir() {
                walk(&e.path(), root, out);
            } else {
                let rel = e.path().strip_prefix(root).unwrap().to_str().unwrap().to_string();
                out.push((rel, e.metadata().unwrap().len()));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    out
}

impl Site {
    fn model(&self) -> Model<'_> {
        Model::new(&self.con).unwrap()
    }

    fn runner(&self, pace: f64) -> Runner {
        Runner::new(&self.db, true, pace).unwrap()
    }

    fn links(&self) -> usize {
        self.model().broken().unwrap().len()
    }

    fn start(&self, r: &mut Runner) {
        r.start(&self.model(), self.links(), true).unwrap();
    }

    fn wait(&self, r: &mut Runner) -> Value {
        r.wait();
        r.status(&self.model(), 4).unwrap()
    }

    fn refused(&self, why: &str) {
        let mut r = self.runner(0.0);
        let before = files(&self.root);
        let e = r.start(&self.model(), self.links(), true).unwrap_err().to_string();
        assert!(e.contains(why), "{e}");
        r.wait();
        assert_eq!(before, files(&self.root));
    }
}

#[test]
fn run_verify_undo() {
    let s = site("run");
    let before = files(&s.root);
    let mut off = Runner::new(&s.db, false, 0.0).unwrap();
    assert!(off.start(&s.model(), s.links(), true).is_err());
    let mut r = s.runner(0.0);
    assert!(r.start(&s.model(), s.links(), false).is_err(), "no snapshot");
    s.start(&mut r);
    let out = s.wait(&mut r);
    assert_eq!(out["run"]["state"], "done", "{}", out["run"]["message"]);
    assert_eq!(out["tree"]["total"], out["tree"]["done"]);
    let after = files(&s.root);
    assert_eq!(after.len(), before.len());
    assert!(after.iter().any(|f| f.0 == "_deleted/Old/junk.tmp"));
    for name in NASTY {
        assert!(after.iter().any(|f| f.0 == format!("sorted/2019/Launch/Raw/{name}")), "{name}: {after:?}");
    }
    // the project package travelled whole, empty folder included
    assert!(s.root.join("sorted/Edit.logicx/Empty").is_dir());
    // new folders are as open as the share, not owner-only
    let mode = |p: &str| fs::metadata(s.root.join(p)).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode("sorted/2019"), mode(""));
    r.verify(&s.con).unwrap();
    let out = s.wait(&mut r);
    assert_eq!(out["problems"].as_array().unwrap().len(), 0, "{out}");
    assert!(out["run"]["message"].as_str().unwrap().starts_with("Verified: 7 files"), "{}", out["run"]["message"]);
    assert!(r.start(&s.model(), s.links(), true).is_err(), "the index is out of date now");
    r.undo(&s.con).unwrap();
    assert_eq!(s.wait(&mut r)["run"]["state"], "done");
    assert_eq!(files(&s.root), before);
}

#[test]
fn pause_resume_and_never_overwrite() {
    let s = site("pause");
    let mut r = s.runner(0.2);
    s.start(&mut r);
    r.pause();
    let out = s.wait(&mut r);
    assert_eq!(out["run"]["state"], "paused");
    assert!(out["done"].as_u64() < out["total"].as_u64());
    let dst: Vec<u8> = s
        .con
        .query_row("SELECT dst FROM steps WHERE done=0 ORDER BY seq LIMIT 1", [], |r| r.get(0))
        .unwrap();
    let blocker = executor::join(&s.root, &dst);
    fs::create_dir_all(blocker.parent().unwrap()).unwrap();
    fs::write(&blocker, "mine").unwrap();
    let mut r = s.runner(0.0); // as after a restart
    r.resume(&s.con).unwrap();
    assert_eq!(s.wait(&mut r)["run"]["state"], "failed");
    assert_eq!(fs::read_to_string(&blocker).unwrap(), "mine");
    assert!(r.start(&s.model(), s.links(), true).is_err(), "unfinished run");
    fs::remove_file(&blocker).unwrap();
    r.resume(&s.con).unwrap();
    let out = s.wait(&mut r);
    assert_eq!(out["run"]["state"], "done", "{}", out["run"]["message"]);
}

#[test]
fn indexing_again_still_lets_a_half_done_run_be_undone() {
    let s = site("reindex");
    let before = files(&s.root);
    let mut r = s.runner(0.4);
    s.start(&mut r);
    std::thread::sleep(std::time::Duration::from_millis(700));
    r.pause();
    assert!(s.wait(&mut r)["files_done"].as_u64() > Some(0));
    index(&s.root, &s.db);
    assert!(r.resume(&s.con).is_err());
    assert!(r.verify(&s.con).is_err());
    assert_eq!(r.status(&s.model(), 4).unwrap()["reindexed"], true);
    r.undo(&s.con).unwrap();
    r.wait();
    assert_eq!(files(&s.root), before);
}

#[test]
fn something_in_the_way_is_skipped_never_overwritten() {
    let s = site("blocked");
    let (moves, problems) = executor::operations(&s.model()).unwrap();
    assert!(problems.is_empty(), "{problems:?}");
    let one = moves.iter().find(|m| !m.trash).unwrap().clone();
    let blocked = executor::join(&s.root, &one.dst);
    fs::create_dir_all(blocked.parent().unwrap()).unwrap();
    fs::write(&blocked, "mine").unwrap();
    let (rest, _, skipped) = executor::planned(&s.model()).unwrap();
    assert_eq!((rest.len(), skipped.len()), (moves.len() - 1, 1));
    assert!(skipped[0].renamable && skipped[0].reason.contains("already"), "{}", skipped[0].reason);
    // a new name gets it into the next run, and one undo takes the name back
    let done = executor::rename_skipped(&s.model()).unwrap();
    let (renamed, _, left) = executor::planned(&s.model()).unwrap();
    assert!(left.is_empty() && renamed.len() == moves.len(), "{left:?}");
    assert!(renamed.iter().any(|m| m.src == one.src && String::from_utf8_lossy(&m.dst).contains(" (2)")));
    s.model().flip(done["change_set"].as_i64().unwrap()).unwrap();
    // and run as it is, the rest moves and the one in the way stays
    let mut r = s.runner(0.0);
    s.start(&mut r);
    let out = s.wait(&mut r);
    assert_eq!(out["run"]["state"], "done", "{}", out["run"]["message"]);
    assert!(out["run"]["message"].as_str().unwrap().contains("1 skipped"));
    assert_eq!(fs::read_to_string(&blocked).unwrap(), "mine");
    assert!(executor::join(&s.root, &one.src).exists());
}

#[test]
fn new_or_changed_files_stop_it() {
    let s = site("new");
    fs::write(s.root.join("2019-04-21 Launch/late.mov"), "late").unwrap();
    s.refused("New or changed");
    let s = site("changed");
    fs::write(s.root.join("Old/junk.tmp"), "edited since").unwrap();
    s.refused("Changed since indexing");
}

#[test]
fn links_are_never_followed() {
    let s = site("link");
    let outside = s.root.parent().unwrap().join("outside");
    fs::rename(s.root.join("Old"), &outside).unwrap();
    symlink(&outside, s.root.join("Old")).unwrap();
    s.refused("A link is in the way");
    assert!(rename(&s.root, b"Old/keep.wav", b"kept.wav", None).is_err());
    assert!(outside.join("keep.wav").exists());
    let s = site("link-target");
    fs::create_dir(s.root.parent().unwrap().join("elsewhere")).unwrap();
    symlink(s.root.parent().unwrap().join("elsewhere"), s.root.join("sorted")).unwrap();
    s.refused("A link is in the way");
}

#[test]
fn rename_refuses_unsafe_paths_and_taken_names() {
    let s = site("rename");
    for bad in [&b"../outside"[..], b"/etc/x", b"a//b", b"a/./b", b""] {
        assert!(rename(&s.root, b"Old/keep.wav", bad, None).is_err(), "{bad:?}");
    }
    assert!(rename(&s.root, b"Old/keep.wav", b"Old/junk.tmp", None).is_err());
    fs::create_dir(s.root.join("empty")).unwrap();
    assert!(rename(&s.root, b"Old", b"empty", None).is_err(), "an empty folder is not replaced either");
    assert!(s.root.join("Old/keep.wav").exists());
}

#[test]
fn branches_and_unreviewed_suggestions_cannot_be_applied() {
    let s = site("branch");
    let m = s.model();
    let before = executor::operations(&m).unwrap().0;
    // Claude's edits wait on its own branch, so they are not part of the moves
    m.apply("claude", "c", &[edit(node(&s.con, "Old/keep.wav"), "delete", Some("1"))]).unwrap();
    assert_eq!(executor::operations(&m).unwrap().0, before);
    // a delete only the index suggested must be confirmed first
    let keep = node(&s.con, "Old/keep.wav");
    let suggested = HashMap::from([((keep, "delete".to_string()), "index".to_string())]);
    m.apply_as("user", "x", &[edit(keep, "delete", Some("1"))], &suggested, false).unwrap();
    assert!(executor::operations(&m).unwrap().1.iter().any(|p| p.contains("not reviewed")));
    s.refused("not reviewed");
    m.switch(&m.create_branch("trial").unwrap()).unwrap();
    assert!(executor::operations(&m).unwrap_err().to_string().contains("plan"));
    let mut r = s.runner(0.0);
    assert!(r.start(&m, s.links(), true).is_err());
}

#[test]
fn a_file_swapped_for_a_link_or_folder_is_not_moved_as_the_file_that_was_indexed() {
    let s = site("swap");
    let known = fs::metadata(s.root.join("Old/keep.wav")).map(|m| (m.len() as i64, 0)).unwrap();
    // the index remembers a regular file; on disk a link now stands in its place
    let moved = s.root.join("Old/keep.wav");
    fs::remove_file(&moved).unwrap();
    symlink("/etc/hosts", &moved).unwrap();
    assert!(rename(&s.root, b"Old/keep.wav", b"kept.wav", Some(known)).is_err(), "a link must not pass for the file");
    assert!(!s.root.join("kept.wav").exists());
    // the same when the source is gone and a folder sits at the target
    fs::remove_file(&moved).unwrap();
    fs::create_dir_all(s.root.join("elsewhere")).unwrap();
    assert!(rename(&s.root, b"Old/keep.wav", b"elsewhere", Some(known)).is_err(), "a folder at the target is not 'already moved'");
}

#[test]
fn a_file_where_a_destination_folder_must_go_is_skipped() {
    let s = site("inway");
    // a plain file named like the folder the plan needs
    let way = s.root.join("sorted");
    fs::create_dir_all(&way).ok();
    fs::remove_dir_all(&way).unwrap();
    fs::write(&way, "x").unwrap();
    // a re-index sees the file, so the plan is checked against it
    drop(s.con);
    let con = index(&s.root, &s.db);
    let m = Model::new(&con).unwrap();
    m.apply_suggestions().unwrap();
    m.apply("user", "test", &[edit(node(&con, "2019-04-21 Launch"), "dest", Some(&enc(b"sorted/2019/Launch")))]).unwrap();
    let (moves, _, skipped) = executor::planned(&m).unwrap();
    assert!(skipped.iter().any(|x| x.reason.contains("A file is where a folder has to go") && !x.renamable), "{skipped:?}");
    assert!(moves.iter().all(|x| !x.dst.starts_with(b"sorted/")), "{moves:?}");
}

#[test]
fn regenerable_files_go_first_so_the_library_moves_in_one_piece() {
    let base = std::env::temp_dir().join(format!("sortwhale-a-{}-slim", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let root = base.join("share");
    let event = "Film.fcpbundle/Event";
    let kept = ["CurrentVersion.fcpevent", "Original Media/clip.mov", "Transcoded Media/Proxy Media/orphan.mov"];
    let gone = ["Render Files/High Quality Media/r.mov", "Analysis Files/a.plist", "Transcoded Media/Proxy Media/clip.mov",
        "Transcoded Media/High Quality Media/clip.mov"];
    let mut all: Vec<String> = kept.iter().chain(&gone).map(|f| format!("{event}/{f}")).collect();
    all.push("Film.fcpbundle/CurrentVersion.flexolibrary".into());
    all.push("Song.logicx/Alternatives/000/Freeze Files/t.aif".into());
    for (i, rel) in all.iter().enumerate() {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "x".repeat(i + 1)).unwrap();
    }
    let db = base.join("c.db");
    let con = index(&root, &db);
    sortwhale::slim::find(&con, &root).unwrap();
    let s = Site { root, db, con };
    let m = s.model();
    m.apply_suggestions().unwrap();
    m.apply("user", "move", &[edit(node(&s.con, "Film.fcpbundle"), "dest", Some(&enc(b"sorted/Film.fcpbundle")))]).unwrap();
    m.confirm_deletes(false).unwrap();
    let (moves, problems) = executor::operations(&s.model()).unwrap();
    assert!(problems.is_empty(), "{problems:?}");
    let first_move = moves.iter().position(|m| !m.trash).unwrap();
    assert!(moves[first_move..].iter().all(|m| !m.trash), "deletes first");
    let moved: Vec<_> = moves.iter().filter(|m| !m.trash).collect();
    assert_eq!(moved.len(), 1, "{moved:?}");
    assert!(moved[0].dir && moved[0].src == b"Film.fcpbundle" && moved[0].files == 4);

    let before = files(&s.root);
    let mut r = s.runner(0.0);
    s.start(&mut r);
    assert_eq!(s.wait(&mut r)["run"]["state"], "done");
    for f in gone {
        assert!(s.root.join(format!("_deleted/{event}/{f}")).is_file(), "{f}");
    }
    for f in kept {
        assert!(s.root.join(format!("sorted/{event}/{f}")).is_file(), "{f}");
    }
    assert!(s.root.join("sorted/Film.fcpbundle/CurrentVersion.flexolibrary").is_file());
    // Logic freeze files are left unless asked for
    assert!(s.root.join("Song.logicx/Alternatives/000/Freeze Files/t.aif").is_file());
    r.verify(&s.con).unwrap();
    let out = s.wait(&mut r);
    assert_eq!(out["problems"].as_array().unwrap().len(), 0, "{out}");
    r.undo(&s.con).unwrap();
    assert_eq!(s.wait(&mut r)["run"]["state"], "done");
    assert_eq!(files(&s.root), before);
}
