//! Folders and projects that repeat each other: what is found, and what may be thrown out.
use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;

use rusqlite::Connection;
use serde_json::Value;
use sortwhale::plan::{edit, Model};
use sortwhale::{analyze, folders, projects, scan, slim};

struct Site {
    root: PathBuf,
    con: Connection,
}

/// Files are named by their path; the same text means the same content.
fn site(label: &str, files: &[(&str, &str)]) -> Site {
    let base = std::env::temp_dir().join(format!("sortwhale-f-{}-{label}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let root = base.join("share");
    for (rel, text) in files {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let (con, root) = scan::open(&root, &base.join("c.db")).unwrap();
    let s = Site { root, con };
    s.index();
    s
}

impl Site {
    fn index(&self) {
        let con = &self.con;
        scan::scan(con, &self.root, &HashSet::new(), &mut |_| Ok(())).unwrap();
        scan::hash_candidates(con, &self.root, &mut |_| Ok(())).unwrap();
        projects::read(con, &self.root, &mut |_, _, _| Ok(())).unwrap();
        analyze::find_candidates(con).unwrap();
        slim::find(con, &self.root).unwrap();
        folders::find(con, &self.root).unwrap();
    }

    fn model(&self) -> Model<'_> {
        Model::new(&self.con).unwrap()
    }

    fn node(&self, path: &str) -> i64 {
        self.con.query_row("SELECT id FROM nodes WHERE path=?1", [path.as_bytes()], |r| r.get(0)).unwrap()
    }

    /// (kind, member paths) of every set
    fn sets(&self) -> Vec<(String, Vec<String>)> {
        let found = self.model().folder_sets(0, b"", false, 0, false).unwrap();
        found["sets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| {
                let mut paths: Vec<String> = s["members"].as_array().unwrap().iter().map(|m| m["path"].as_str().unwrap().into()).collect();
                paths.sort();
                (s["kind"].as_str().unwrap().into(), paths)
            })
            .collect()
    }

    fn set_of(&self, path: &str) -> i64 {
        let found = self.model().folder_sets(0, b"", false, 0, false).unwrap();
        let has = |s: &&Value| s["members"].as_array().unwrap().iter().any(|m| m["path"] == path);
        found["sets"].as_array().unwrap().iter().find(has).unwrap()["id"].as_i64().unwrap()
    }

    fn keep(&self, set_with: &str, keep: &str) -> Result<(), String> {
        let m = self.model();
        let edits = m.keep_set(self.set_of(set_with), self.node(keep)).map_err(|e| e.to_string())?;
        m.apply("user", "test", &edits).unwrap();
        Ok(())
    }

    fn marked(&self, path: &str) -> bool {
        self.model().refresh().unwrap();
        self.con.query_row("SELECT dele FROM eff WHERE id=?1", [self.node(path)], |r| r.get(0)).unwrap()
    }

    fn file_sets(&self) -> i64 {
        self.model().duplicates(0, "", false).unwrap()["total"].as_i64().unwrap()
    }
}

fn list(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn identical_folders_make_one_card_at_the_top() {
    let s = site("same", &[
        ("Card/a.mov", "alpha-1"), ("Card/sub/b.mov", "bravo-22"), ("Card/sub/c.mov", "charlie-333"),
        ("Backup/Card/a.mov", "alpha-1"), ("Backup/Card/sub/b.mov", "bravo-22"), ("Backup/Card/sub/c.mov", "charlie-333"),
        ("Backup/Card/.DS_Store", "noise"), ("Backup/other.txt", "only here"),
    ]);
    assert_eq!(s.sets(), vec![("identical".to_string(), list(&["Backup/Card", "Card"]))]);
    assert_eq!(s.file_sets(), 0, "the files are accounted for by the folder card");
    s.keep("Card", "Card").unwrap();
    assert!(s.marked("Backup/Card") && s.marked("Backup/Card/sub/b.mov") && !s.marked("Card"));
    // choosing the other one instead swaps the mark
    s.keep("Card", "Backup/Card").unwrap();
    assert!(s.marked("Card") && !s.marked("Backup/Card"));
}

#[test]
fn a_folder_inside_a_bigger_one_is_contained() {
    let s = site("inside", &[
        ("Archive/day/one.mov", "alpha-1"), ("Archive/two.mov", "bravo-22"), ("Archive/extra.mov", "extra-4444"),
        ("Dump/one.mov", "alpha-1"), ("Dump/two.mov", "bravo-22"),
    ]);
    assert_eq!(s.sets(), vec![("contained".to_string(), list(&["Archive", "Dump"]))]);
    assert!(s.keep("Dump", "Dump").is_err(), "the bigger folder is the one to keep");
    s.keep("Dump", "Archive").unwrap();
    assert!(s.marked("Dump") && !s.marked("Archive"));
}

#[test]
fn two_copies_are_never_both_thrown_out() {
    let s = site("loop", &[
        ("A/x.mov", "alpha-1"), ("A/y.mov", "bravo-22"),
        ("B/y.mov", "alpha-1"), ("B/z/x.mov", "bravo-22"),
    ]);
    assert_eq!(s.sets(), vec![("same".to_string(), list(&["A", "B"]))]);
    s.keep("A", "A").unwrap();
    let m = s.model();
    m.apply("user", "test", &[edit(s.node("A"), "delete", Some("1"))]).unwrap();
    assert!(s.marked("A") && s.marked("B"));
    // asking to keep A lifts A's own mark
    s.keep("A", "A").unwrap();
    assert!(!s.marked("A") && s.marked("B"));
    // one file of A marked on its own: throwing out B would now lose it
    m.apply("user", "test", &[edit(s.node("B"), "delete", None), edit(s.node("A/x.mov"), "delete", Some("1"))]).unwrap();
    assert!(s.keep("A", "A").unwrap_err().contains("no other copy"));
    assert!(!s.marked("B"));
}

#[test]
fn something_kept_private_or_skipped_blocks_it() {
    let s = site("held", &[
        ("A/x.mov", "alpha-1"), ("A/y.mov", "bravo-22"),
        ("B/x.mov", "alpha-1"), ("B/y.mov", "bravo-22"),
    ]);
    let m = s.model();
    m.apply("user", "test", &[edit(s.node("B/x.mov"), "private", Some("1"))]).unwrap();
    assert!(s.keep("A", "A").unwrap_err().contains("private"));
    assert!(!s.marked("B"));

    fs::create_dir_all(s.root.join("A/#recycle")).unwrap();
    s.index();
    let found = s.model().folder_sets(0, b"", false, 0, false).unwrap();
    assert!(found.to_string().contains("something in it was skipped"));
}

#[test]
fn links_must_point_the_same_way() {
    let s = site("links", &[("A/x.mov", "alpha-1"), ("A/y.mov", "bravo-22"), ("B/x.mov", "alpha-1"), ("B/y.mov", "bravo-22")]);
    std::os::unix::fs::symlink("/somewhere/one", s.root.join("A/l")).unwrap();
    std::os::unix::fs::symlink("/somewhere/two", s.root.join("B/l")).unwrap();
    s.index();
    assert!(s.sets().is_empty(), "{:?}", s.sets());
}

#[test]
fn render_files_do_not_make_two_libraries_differ() {
    let mut files = Vec::new();
    for lib in ["Work/Film.fcpbundle", "Old/Film.fcpbundle"] {
        for (rel, text) in [("Event/CurrentVersion.fcpevent", "database"), ("Event/Original Media/clip.mov", "footage-1234")] {
            files.push((format!("{lib}/{rel}"), text));
        }
    }
    files.push(("Work/Film.fcpbundle/Event/Render Files/r.mov".into(), "rendered-only-here"));
    let files: Vec<(&str, &str)> = files.iter().map(|(a, b)| (a.as_str(), *b)).collect();
    let s = site("render", &files);
    let sets = s.sets();
    assert_eq!(sets.len(), 1, "{sets:?}");
    assert_eq!(sets[0].0, "identical");
    assert_eq!(s.file_sets(), 0);
}

#[test]
fn projects_with_the_same_footage_are_only_shown() {
    let s = site("media", &[
        ("P/One.fcpbundle/E/CurrentVersion.fcpevent", "edit one"), ("P/One.fcpbundle/E/Original Media/c.mov", "footage-1234"),
        ("Q/Two.fcpbundle/E/CurrentVersion.fcpevent", "edit two!"), ("Q/Two.fcpbundle/E/Original Media/c.mov", "footage-1234"),
        ("loose/c.mov", "footage-1234"),
    ]);
    assert_eq!(s.sets(), vec![("media".to_string(), list(&["P/One.fcpbundle", "Q/Two.fcpbundle"]))]);
    s.model().apply_suggestions().unwrap();
    for path in ["P/One.fcpbundle", "Q/Two.fcpbundle", "P/One.fcpbundle/E/Original Media/c.mov", "Q/Two.fcpbundle/E/Original Media/c.mov"] {
        assert!(!s.marked(path), "{path} must not be marked by the index");
    }
    s.keep("P/One.fcpbundle", "P/One.fcpbundle").unwrap();
    assert!(s.marked("Q/Two.fcpbundle"));
}

#[test]
fn suggestions_mark_the_folder_once_and_leave_one_copy_of_everything() {
    let s = site("suggest", &[
        ("A/x.mov", "alpha-1"), ("A/y.mov", "bravo-22"),
        ("Longer/name/x.mov", "alpha-1"), ("Longer/name/y.mov", "bravo-22"),
        ("z.mov", "alpha-1"),
    ]);
    s.model().apply_suggestions().unwrap();
    assert!(s.marked("Longer/name") && !s.marked("A/x.mov") && !s.marked("A/y.mov"));
    let direct: i64 = s.con.query_row(
        "SELECT COUNT(*) FROM decisions d JOIN nodes n ON n.id=d.node_id WHERE d.field='delete' AND n.path>CAST('Longer/' AS BLOB) AND n.path<CAST('Longer0' AS BLOB) AND n.kind='file'",
        [], |r| r.get(0)).unwrap();
    assert_eq!(direct, 0, "the folder carries the mark");
}

#[test]
fn a_full_check_that_differs_unmarks_the_folder() {
    // two big files that agree where they are sampled and differ in between
    let mut one = vec![7u8; 4_000_000];
    let s = site("verify", &[("A/small.mov", "alpha-1"), ("B/small.mov", "alpha-1")]);
    fs::write(s.root.join("A/big.mov"), &one).unwrap();
    one[300_000] = 9;
    fs::write(s.root.join("B/big.mov"), &one).unwrap();
    s.index();
    assert!(!s.sets().is_empty(), "the sampled pieces must not cover the changed byte");
    s.keep("A", "A").unwrap();
    let sets = s.model().sets_to_verify(None, Some(b"B"), false).unwrap();
    let (_, differ) = scan::verify(&s.con, &s.root, &sets, &mut |_| Ok(())).unwrap();
    assert!(!differ.is_empty());
    assert!(!s.marked("B"));
}

#[test]
fn a_part_copy_beside_two_whole_ones_is_one_card_not_one_per_folder() {
    let mut files = Vec::new();
    for top in ["One", "Two", "Part"] {
        for day in ["d1", "d2", "d3"] {
            if top == "Part" && day == "d3" {
                continue;
            }
            for n in ["a", "b"] {
                files.push((format!("{top}/{day}/{n}.mov"), format!("{day}-{n}-{}", day.repeat(3))));
            }
        }
    }
    let files: Vec<(&str, &str)> = files.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    let s = site("part", &files);
    let sets = s.sets();
    assert_eq!(sets.len(), 2, "{sets:?}");
    assert_eq!(sets[0], ("identical".to_string(), list(&["One", "Two"])));
    assert_eq!(sets[1].0, "contained");
    assert!(sets[1].1.contains(&"Part".to_string()), "{sets:?}");
    s.model().apply_suggestions().unwrap();
    let whole = [s.marked("One"), s.marked("Two"), s.marked("Part")];
    assert_eq!(whole.iter().filter(|m| **m).count(), 2, "one whole copy is left: {whole:?}");
}

#[test]
fn a_folder_that_only_wraps_another_is_not_listed_twice() {
    let s = site("wrap", &[
        ("photos/2023/a.jpg", "alpha-1"), ("photos/2023/b.jpg", "bravo-22"),
        ("old backup/photos 2023/a.jpg", "alpha-1"), ("old backup/photos 2023/b.jpg", "bravo-22"),
    ]);
    assert_eq!(s.sets(), vec![("identical".to_string(), list(&["old backup/photos 2023", "photos/2023"]))]);
}

#[test]
fn protected_folders_are_never_marked_by_bulk_actions() {
    let s = site("protect", &[
        ("Masters/set/x.mov", "alpha-1"), ("Masters/set/y.mov", "bravo-22"),
        ("A/x.mov", "alpha-1"), ("A/y.mov", "bravo-22"), ("loose.mov", "alpha-1"),
    ]);
    let m = s.model();
    m.apply("index", "test", &[edit(s.node("Masters/set/x.mov"), "delete", Some("1"))]).unwrap();
    m.protect(s.node("Masters"), true).unwrap();
    assert!(!s.marked("Masters/set/x.mov"), "an earlier suggestion is taken back");
    assert!(s.keep("A", "A").unwrap_err().contains("protected"));
    let (edits, left) = m.keep_only(s.node("loose.mov")).unwrap();
    assert!(left >= 1 && !edits.iter().any(|e| e.node == s.node("Masters/set/x.mov")));
    m.apply_suggestions().unwrap();
    assert!(!s.marked("Masters/set") && !s.marked("Masters/set/x.mov") && !s.marked("Masters/set/y.mov"));
    assert!(s.marked("A"), "the other copy goes");
}

#[test]
fn keep_only_leaves_private_and_kept_files() {
    let s = site("held-files", &[("a/x.mov", "alpha-1"), ("b/x.mov", "alpha-1"), ("c/x.mov", "alpha-1"), ("d/x.mov", "alpha-1")]);
    let m = s.model();
    m.apply("user", "t", &[edit(s.node("b"), "private", Some("1")), edit(s.node("c/x.mov"), "delete", Some("0"))]).unwrap();
    let (edits, left) = m.keep_only(s.node("a/x.mov")).unwrap();
    assert_eq!(left, 2);
    m.apply("user", "keep", &edits).unwrap();
    assert!(s.marked("d/x.mov") && !s.marked("b/x.mov") && !s.marked("c/x.mov"));
}

#[test]
fn everything_that_can_be_made_again_in_one_step() {
    let s = site("spare", &[
        ("Lib.fcpbundle/E/CurrentVersion.fcpevent", "database"), ("Lib.fcpbundle/E/Original Media/c.mov", "footage-1234"),
        ("Lib.fcpbundle/E/Render Files/r.mov", "rendered-12345"), ("job/clip.pek", "peaks"), ("job/keep.pek", "peaks-too"),
    ]);
    let m = s.model();
    m.apply("user", "t", &[edit(s.node("job/keep.pek"), "delete", Some("0"))]).unwrap();
    let found = m.spare_summary().unwrap();
    assert_eq!((found["files"].as_i64(), found["left"].as_i64()), (Some(2), Some(1)), "{found}");
    m.mark_spare().unwrap();
    assert!(s.marked("Lib.fcpbundle/E/Render Files") && s.marked("job/clip.pek") && !s.marked("job/keep.pek"));
    assert!(!s.marked("Lib.fcpbundle/E/Original Media/c.mov"));
}

#[test]
fn keeper_rules_preview_then_mark_untouched_sets_only() {
    let s = site("rules", &[
        ("Library/a.mov", "alpha-1"), ("Dump/one/a.mov", "alpha-1"),
        ("Library/b.mov", "bravo-22"), ("Dump/two/b.mov", "bravo-22"),
        ("Library/c.mov", "charlie-333"), ("Dump/three/c.mov", "charlie-333"),
    ]);
    let m = s.model();
    m.apply("user", "t", &[edit(s.node("Library/c.mov"), "delete", Some("1"))]).unwrap();
    let rules = serde_json::json!([{ "kind": "folder", "folder": "Library" }]);
    let found = m.preview_rules(&rules).unwrap();
    assert_eq!((found["marks"].as_i64(), found["rules"][0]["sets"].as_i64()), (Some(2), Some(2)), "{found}");
    assert!(!s.marked("Dump/one/a.mov"), "a preview marks nothing");
    m.save_keeper_rules(&rules).unwrap();
    m.run_rules().unwrap();
    assert!(s.marked("Dump/one/a.mov") && s.marked("Dump/two/b.mov"));
    assert!(!s.marked("Dump/three/c.mov") && !s.marked("Library/a.mov"), "the decided set is left");
    assert!(m.save_keeper_rules(&serde_json::json!([{ "kind": "folder" }])).is_err());
}

#[test]
fn the_same_choice_is_offered_for_the_rest_of_the_folder() {
    let s = site("like", &[
        ("keep/a.mov", "alpha-1"), ("keep/b.mov", "bravo-22"), ("keep/c.mov", "charlie-333"), ("keep/own.mov", "only-in-keep-9999"),
        ("dump/a.mov", "alpha-1"), ("dump/b.mov", "bravo-22"), ("dump/c.mov", "charlie-333"), ("dump/own.mov", "only-in-dump-88"),
    ]);
    let m = s.model();
    let (edits, _) = m.keep_only(s.node("keep/a.mov")).unwrap();
    let change = m.apply("user", "keep", &edits).unwrap().change_set.unwrap();
    let found = m.like_preview(change).unwrap();
    assert_eq!(found["sets"], 2, "{found}");
    assert!(!s.marked("dump/b.mov"));
    m.like_apply(change).unwrap();
    assert!(s.marked("dump/b.mov") && s.marked("dump/c.mov") && !s.marked("keep/b.mov") && !s.marked("dump/own.mov"));
}

#[test]
fn a_folder_mostly_elsewhere_is_shown_and_never_thrown_out() {
    let mut files = Vec::new();
    for n in 0..20 {
        let text = format!("clip number {n:02} {}", "x".repeat(200 + n));
        files.push((format!("Library/card/A{n:02}.mov"), text.clone()));
        files.push((format!("Dump/A{n:02}.mov"), text));
    }
    files.push(("Dump/only.txt".into(), "just here".into()));
    files.push(("Library/card/more.mov".into(), "library has more".into()));
    let files: Vec<(&str, &str)> = files.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    let s = site("partial", &files);
    let found = s.model().folder_sets(0, b"", false, 0, false).unwrap();
    let set = &found["sets"][0];
    assert_eq!((set["kind"].as_str(), set["camera"].as_bool()), (Some("partial"), Some(true)), "{found}");
    assert!(set["share"].as_i64().unwrap() >= 90 && set["share"].as_i64().unwrap() < 100);
    let only = s.model().only_here(set["id"].as_i64().unwrap()).unwrap();
    assert!(only.to_string().contains("only.txt"), "{only}");
    assert!(s.keep("Dump", "Library/card").unwrap_err().contains("nowhere else"));
    s.model().apply_suggestions().unwrap();
    assert!(!s.marked("Dump"));
}

#[test]
fn leftovers_and_what_is_new() {
    let s = site("left", &[
        ("job/clip.mov", "footage-1234"), ("job/clip (1).mov", "footage-1234"), ("job/clip copy 2.mov", "footage-1234"),
        ("job/notes (final).txt", "not a twin"), ("job/empty.txt", ""), ("job/.DS_Store", "x"),
    ]);
    fs::create_dir_all(s.root.join("nothing/deeper")).unwrap();
    s.index();
    let m = s.model();
    assert_eq!(m.new_files().unwrap()["total"], 0, "everything at the first scan is old");
    let paths = |part: &str| -> Vec<String> {
        s.model().leftovers(part, false).unwrap()["rows"].as_array().unwrap().iter().map(|r| r["path"].as_str().unwrap().into()).collect()
    };
    assert_eq!(paths("folders"), list(&["nothing"]));
    assert_eq!(paths("files"), list(&["job/empty.txt"]));
    assert_eq!(paths("twins").len(), 2, "{:?}", paths("twins"));
    m.mark_leftovers("twins", false).unwrap();
    assert!(s.marked("job/clip (1).mov") && !s.marked("job/clip.mov"));
    fs::write(s.root.join("job/again.mov"), "footage-1234").unwrap();
    s.index();
    let new = s.model().new_files().unwrap();
    assert_eq!((new["total"].as_i64(), new["known"].as_i64()), (Some(1), Some(1)), "{new}");
}

#[test]
fn an_empty_folder_marked_is_moved_by_apply() {
    let s = site("empty-apply", &[("job/clip.mov", "footage-1234")]);
    fs::create_dir_all(s.root.join("nothing")).unwrap();
    s.index();
    s.model().mark_leftovers("folders", false).unwrap();
    let plan = sortwhale::executor::operations(&s.model()).unwrap();
    assert!(plan.0.iter().any(|m| m.src == b"nothing" && m.dir && m.trash), "{plan:?}");
}

#[test]
fn one_choice_covers_the_other_contained_folders() {
    let mut files = Vec::new();
    for (day, text) in [("d1", "alpha"), ("d2", "bravo"), ("d3", "charlie")] {
        for n in ["a", "b"] {
            files.push((format!("dump/{day}/{n}.mov"), format!("{text}-{n}-{day}{day}")));
            files.push((format!("lib/{day}x/{n}.mov"), format!("{text}-{n}-{day}{day}")));
        }
        files.push((format!("lib/{day}x/extra.mov"), format!("library only {text}")));
    }
    files.push(("dump/note.txt".into(), "x".repeat(400)));
    let files: Vec<(&str, &str)> = files.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    let s = site("contained-like", &files);
    let m = s.model();
    let edits = m.keep_set(s.set_of("dump/d1"), s.node("lib/d1x")).unwrap();
    let change = m.apply("user", "keep", &edits).unwrap().change_set.unwrap();
    assert_eq!(m.like_preview(change).unwrap()["sets"], 2);
    m.like_apply(change).unwrap();
    assert!(s.marked("dump/d2") && s.marked("dump/d3") && !s.marked("lib/d2x"));
}

#[test]
fn projects_are_filed_by_their_oldest_media() {
    let s = site("organize", &[
        ("dump/My Launch/edit.prproj", "not really a project"), ("dump/My Launch/a.mov", "clip-one"), ("dump/My Launch/b.mov", "clip-two-longer"),
        ("dump/My Launch/music/stock.wav", "old stock track"),
        ("2019-02-02 Gala/cut.prproj", "another"), ("2019-02-02 Gala/g.mov", "gala-footage-1"),
    ]);
    let at = |file: &str, day: u64| {
        let f = fs::File::options().write(true).open(s.root.join(file)).unwrap();
        f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(day * 86_400 + 43_200)).unwrap();
    };
    at("dump/My Launch/a.mov", 18_000); // 2019-04-14
    at("dump/My Launch/b.mov", 18_005);
    at("dump/My Launch/music/stock.wav", 12_000); // years older, and not part of the job's date
    at("2019-02-02 Gala/g.mov", 18_500);
    s.index();
    let m = s.model();
    let rows = m.project_dates().unwrap();
    let row = |path: &str| rows.as_array().unwrap().iter().find(|r| r["path"] == path).unwrap_or_else(|| panic!("{rows}")).clone();
    let launch = row("dump/My Launch");
    // where the system lets a file's created date follow an older modified date, it is the source
    assert_eq!(launch["date"], "2019-04-14", "{launch}");
    assert_eq!(launch["media"], 2, "{launch}");
    assert_eq!(launch["dest"].as_str().unwrap().split_once('/').unwrap().1, "Projects/2019/2019-04-14_My-Launch", "{launch}");
    let gala = row("2019-02-02 Gala");
    assert!(gala["check"] == true && gala["note"].as_str().unwrap().contains("folder name says 2019-02-02"), "{gala}");
    assert_eq!(gala["name"], "Gala");

    assert!(m.file_projects(&serde_json::json!([{ "id": launch["id"], "date": "2019-13-01", "name": "x" }]), "", true).is_err());
    m.file_projects(&serde_json::json!([{ "id": launch["id"], "date": "2019-04-14", "name": "My Launch" },
        { "id": gala["id"], "date": "2019-04-14", "name": "My Launch" }]), "", true).unwrap();
    let after = s.model().project_dates().unwrap();
    let paths: Vec<&str> = after.as_array().unwrap().iter().filter(|r| r["filed"] == true).map(|r| r["path"].as_str().unwrap()).collect();
    assert_eq!(paths.len(), 2, "{after}");
    assert!(paths.iter().any(|p| p.ends_with("2019-04-14_My-Launch_2")), "{paths:?}");
    let plan = sortwhale::executor::operations(&s.model()).unwrap();
    assert!(plan.0.iter().any(|m| m.src == b"dump/My Launch" && m.dir), "{plan:?}");
    assert!(s.root.join("dump/My Launch/a.mov").exists(), "only planned");
}

#[test]
fn the_files_page_follows_what_you_do() {
    let s = site("home", &[
        ("dump/a.mov", "clip-one"), ("dump/b.mov", "clip-two-longer"), ("dump/deep/c.txt", "notes"), ("other/d.mov", "another-clip-here"),
    ]);
    s.index();
    let m = s.model();
    let names = |side: &str, at: &str| -> Vec<String> {
        let out = s.model().side_list(side, at, 0, true).unwrap();
        let mut v: Vec<String> = out["rows"].as_array().unwrap().iter()
            .map(|r| format!("{}{}", r["name"].as_str().unwrap(), if r["ghost"] == true { "*" } else { "" })).collect();
        v.sort();
        v
    };
    let go = |to: &str, from: &str, path: &str, into: &str| {
        s.model().arrange(to, into, &serde_json::json!([{ "from": from, "path": path }]), false, false).unwrap()
    };
    assert_eq!(names("source", ""), ["dump", "other"], "a new plan holds nothing");
    assert!(names("sorted", "").is_empty() && names("deleted", "").is_empty());
    let tree = s.model().side_list("source", "", 3, true).unwrap()["tree"].clone();
    assert_eq!((tree["count"].as_i64(), tree["children"].as_array().unwrap().len()), (Some(4), 2), "{tree}");

    go("sorted", "source", "dump", "sorted/Footage");
    assert_eq!(names("source", ""), ["other"]);
    assert_eq!(names("sorted", "sorted/Footage/dump"), ["a.mov", "b.mov", "deep"]);

    // one file back: only it returns, and the folder can be sorted again without moving the rest
    go("source", "sorted", "sorted/Footage/dump/a.mov", "");
    assert_eq!(names("source", "dump"), ["a.mov"]);
    assert_eq!(names("sorted", "sorted/Footage/dump"), ["b.mov", "deep"]);
    go("sorted", "source", "dump", "sorted/Photos");
    assert_eq!(names("sorted", "sorted/Photos/dump"), ["a.mov"]);
    assert_eq!(names("sorted", "sorted/Footage/dump"), ["b.mov", "deep"]);

    // deleted keeps the original path
    go("deleted", "sorted", "sorted/Footage/dump/deep", "");
    assert_eq!(names("deleted", "dump/deep"), ["c.txt"]);
    go("source", "deleted", "dump", "");
    assert_eq!(names("source", "dump"), ["deep"]);

    // a re-encode mark shows only in Source until the file is sorted
    let id = s.model().side_list("source", "other", 0, true).unwrap()["rows"][0]["id"].as_i64().unwrap();
    let mark = sortwhale::writes::answer(&m, "edit", &serde_json::json!({ "action": "recode", "profile": "medium", "ids": [id] }));
    mark.unwrap();
    assert!(names("recode", "").is_empty() && names("deleted", "").is_empty());
    go("sorted", "source", "other/d.mov", "");
    assert_eq!(names("recode", ""), ["d.mov"]);
    assert_eq!(names("deleted", "other"), ["d.mov*"]);
    assert!(names("sorted", "").contains(&"d.mov*".to_string()));
    go("sorted", "sorted", "sorted/d.mov", "sorted/Footage");
    assert_eq!(names("recode", "sorted/Footage"), ["d.mov"], "re-encode follows sorted");
    go("source", "deleted", "other/d.mov", "");
    assert!(names("recode", "").is_empty() && names("deleted", "").is_empty());
    assert_eq!(s.model().side_list("source", "other", 0, true).unwrap()["rows"][0]["profile"], "medium", "the mark stays");
    // "leave here" hides it from Source until you ask to see decided things
    go("stay", "source", "other", "");
    assert_eq!(names("source", ""), ["dump"]);
    let all = s.model().side_list("source", "", 0, false).unwrap();
    assert_eq!(all["rows"].as_array().unwrap().len(), 2, "{all}");
    // the count is of files: the one left here, and the two already sorted
    assert_eq!(s.model().side_list("source", "", 0, true).unwrap()["hidden"], 3);
    go("open", "source", "other", "");
    assert_eq!(names("source", ""), ["dump", "other"]);

    // what is already sorted stays visible, greyed, when decided things are shown
    let shown = s.model().side_list("source", "dump", 0, false).unwrap();
    let went = |name: &str| shown["rows"].as_array().unwrap().iter().find(|r| r["name"] == name).map(|r| r["went"].clone());
    assert_eq!(went("a.mov"), Some(serde_json::json!("sorted")), "{shown}");
    assert_eq!(went("deep"), Some(serde_json::Value::Null), "{shown}");

    // Trash removes a folder you made, empty or not
    s.model().set_bucket("", "Mine").unwrap();
    let out = go("deleted", "sorted", "sorted/Mine", "");
    assert_eq!((out["removed"].as_i64(), out["changes"].as_i64()), (Some(1), Some(0)));
    assert!(!s.model().buckets().unwrap().contains(&"Mine".to_string()));
    go("deleted", "sorted", "sorted/Photos", "");
    assert!(!s.model().buckets().unwrap().contains(&"Photos".to_string()));
    assert!(names("sorted", "").iter().all(|n| n != "Photos"));
    assert!(s.root.join("dump/a.mov").exists(), "only planned");
}

#[test]
fn keeping_every_copy_answers_the_set() {
    let s = site("keepall", &[("a/x.mov", "same-bytes-here"), ("b/x.mov", "same-bytes-here"), ("c/empty.txt", "")]);
    s.index();
    let m = s.model();
    let left = |todo: bool| s.model().leftovers("files", todo).unwrap()["total"].as_i64().unwrap();
    assert_eq!((left(true), left(false)), (1, 1));
    m.mark_leftovers("files", true).unwrap();
    assert_eq!((left(true), s.model().leftovers("files", true).unwrap()["hidden"].as_i64().unwrap()), (0, 1));

    let ask = |todo: bool| sortwhale::writes::answer(&s.model(), "keep_all", &serde_json::json!({ "id": todo }));
    assert!(ask(true).is_err());
    let id: i64 = s.con.query_row("SELECT id FROM nodes WHERE path=?1", [b"a/x.mov".as_slice()], |r| r.get(0)).unwrap();
    let out = sortwhale::writes::answer(&m, "keep_all", &serde_json::json!({ "id": id })).unwrap();
    assert_eq!(out["changes"], 2, "{out}");
}

#[test]
fn keeping_a_whole_folder_set_hides_it() {
    let files = [("a/shoot/one.mov", "first clip bytes"), ("a/shoot/two.mov", "second clip bytes!"),
        ("b/shoot/one.mov", "first clip bytes"), ("b/shoot/two.mov", "second clip bytes!")];
    let s = site("keepset", &files);
    s.index();
    let count = |todo: bool| s.model().folder_sets(0, b"", todo, 0, false).unwrap()["total"].as_i64().unwrap();
    assert_eq!((count(true), count(false)), (1, 1));
    let set: i64 = s.con.query_row("SELECT id FROM folder_sets", [], |r| r.get(0)).unwrap();
    sortwhale::writes::answer(&s.model(), "keep_set_all", &serde_json::json!({ "set": set })).unwrap();
    assert_eq!((count(true), count(false)), (0, 1));
}

#[test]
fn apply_all_keeps_one_copy_and_never_overturns_an_answer() {
    let files = [("shoot/a.mov", "clip one bytes"), ("backup/old/a.mov", "clip one bytes"),
        ("pics/b.jpg", "picture bytes!!"), ("backup/old/b.jpg", "picture bytes!!"), ("notes/empty.txt", "")];
    let s = site("applyall", &files);
    s.index();
    let id = |p: &str| -> i64 { s.con.query_row("SELECT id FROM nodes WHERE path=?1", [p.as_bytes()], |r| r.get(0)).unwrap() };
    let ask = |args: serde_json::Value| sortwhale::writes::answer(&s.model(), "apply_page", &args).unwrap();
    let trash = || -> i64 {
        s.model().refresh().unwrap();
        s.con.query_row("SELECT COUNT(*) FROM eff WHERE isdir=0 AND dele=1", [], |r| r.get(0)).unwrap()
    };
    // you keep one set whole: Apply all leaves it
    sortwhale::writes::answer(&s.model(), "keep_all", &serde_json::json!({ "id": id("pics/b.jpg") })).unwrap();
    let dry = ask(serde_json::json!({ "page": "duplicates", "filter": {}, "dry": true }));
    assert!(dry["files"].as_i64().unwrap() >= 1, "{dry}");
    assert_eq!(trash(), 0, "a dry run changes nothing");
    ask(serde_json::json!({ "page": "duplicates", "filter": {} }));
    assert_eq!(trash(), 1, "one of the two a.mov copies");
    assert_eq!(ask(serde_json::json!({ "page": "duplicates", "filter": {}, "dry": true }))["items"], 0);

    // picking a leftover applies only to it
    let out = ask(serde_json::json!({ "page": "leftovers", "part": "files", "ids": [id("notes/empty.txt")] }));
    assert_eq!(out["items"], 1, "{out}");
    // nothing on the deletes list may take the last copy of a file
    ask(serde_json::json!({ "page": "deletions", "filter": {} }));
    for pair in [["shoot/a.mov", "backup/old/a.mov"], ["pics/b.jpg", "backup/old/b.jpg"]] {
        s.model().refresh().unwrap();
        let left: i64 = s.con.query_row("SELECT COUNT(*) FROM eff WHERE id IN (?1,?2) AND dele=0", [id(pair[0]), id(pair[1])], |r| r.get(0)).unwrap();
        assert!(left >= 1, "{pair:?}");
    }
}

#[test]
fn review_lists_every_change_and_puts_it_back() {
    let s = site("review", &[("dump/a.mov", "first clip bytes"), ("dump/b.mov", "second clip bytes!"), ("other/c.jpg", "picture"), ("other/d.txt", "words here")]);
    s.index();
    let go = |to: &str, into: &str, path: &str, skip: bool| {
        s.model().arrange(to, into, &serde_json::json!([{ "from": "source", "path": path }]), false, skip).unwrap()
    };
    let changes = || -> Vec<String> {
        let m = s.model();
        sortwhale::executor::changes(&m).unwrap().0.iter().map(|c| String::from_utf8_lossy(&c.src).into_owned()).collect()
    };
    go("stay", "", "other/d.txt", false);
    go("sorted", "sorted/Footage", "dump", false);
    go("sorted", "sorted/Photos", "other", true);
    assert_eq!(changes(), ["dump", "other/c.jpg"], "what you left here stays");
    go("deleted", "", "other/d.txt", false);
    assert_eq!(changes()[0], "other/d.txt", "deletes first");
    // works on a branch too, which Move files itself refuses
    let m = s.model();
    m.switch(&m.create_branch("try").unwrap()).unwrap();
    assert_eq!(changes().len(), 3);
    assert!(sortwhale::executor::operations(&s.model()).is_err());
    s.model().put_back(&[b"dump".to_vec()]).unwrap();
    assert_eq!(changes(), ["other/d.txt", "other/c.jpg"]);
    s.model().put_back(&[b"other/d.txt".to_vec(), b"other/c.jpg".to_vec()]).unwrap();
    assert_eq!(changes(), Vec::<String>::new());

    s.model().set_bucket("", "Stills").unwrap();
    s.model().set_bucket("Photos", "Pictures").unwrap();
    let all = s.model().buckets().unwrap();
    assert!(all.contains(&"Stills".to_string()) && all.contains(&"Pictures".to_string()) && !all.contains(&"Photos".to_string()), "{all:?}");
    assert!(s.model().set_bucket("", "a/../b").is_err());
    s.model().set_bucket("", "Stills/2024").unwrap();
    s.model().set_bucket("Stills", "Raw").unwrap();
    assert!(s.model().buckets().unwrap().contains(&"Raw/2024".to_string()));
    assert!(s.root.join("dump/a.mov").exists(), "only planned");
}

#[test]
fn stats_account_for_every_byte() {
    let s = site("stats", &[("a/clip.mov", "0123456789"), ("a/shot.jpg", "01234"), ("b/notes.txt", "012"), ("b/old.wav", "0123456")]);
    s.index();
    let go = |to: &str, into: &str, path: &str| {
        s.model().arrange(to, into, &serde_json::json!([{ "from": "source", "path": path }]), false, false).unwrap()
    };
    go("sorted", "sorted/Footage", "a");
    go("deleted", "", "b/old.wav");
    let n = s.model().stats().unwrap();
    let size = |k: &str| n[k]["size"].as_i64().unwrap();
    assert_eq!((size("total"), size("sorted"), size("deleted"), size("unsorted"), size("saved")), (25, 15, 7, 3, 0), "{n}");
    assert_eq!(n["after"], 18);
}

#[test]
fn tools_work_inside_one_folder_and_never_take_the_last_copy() {
    let s = site("tools", &[("a/one.txt", "same bytes"), ("a/two.txt", "same bytes"), ("b/three.txt", "same bytes"), ("b/other.txt", "alone")]);
    s.index();
    let list = |under: &str| s.model().tool_list(&serde_json::json!({ "tool": "duplicates", "under": under })).unwrap();
    assert_eq!(list("a")["total"], 2, "only what is in the folder");
    assert_eq!(list("")["total"], 3);
    let apply = |a: serde_json::Value| s.model().tool_apply(&a).unwrap();
    // everything everywhere: one copy stays
    let out = apply(serde_json::json!({ "tool": "duplicates", "under": "", "keep": false }));
    assert_eq!((out["items"].as_i64(), out["left"].as_i64()), (Some(2), Some(1)), "{out}");
    let states: Vec<String> = s.model().tool_list(&serde_json::json!({ "tool": "duplicates", "under": "", "all": true })).unwrap()["rows"].as_array().unwrap().iter().map(|r| r["state"].as_str().unwrap().to_string()).collect();
    assert_eq!(states.iter().filter(|x| *x == "remove").count(), 2, "{states:?}");
    let junk = |kind: &str| s.model().tool_list(&serde_json::json!({ "tool": "junk", "under": "", "kind": kind })).unwrap()["total"].as_i64().unwrap();
    assert_eq!(junk(""), 0, "duplicates are left to their own tool");
    assert_eq!(junk("*"), junk("duplicate"));
    let media = s.model().tool_media(&serde_json::json!({ "under": "a" })).unwrap();
    assert_eq!(media["total"], 0, "text files are not media: {media}");
    assert!(s.model().tool_moves(&serde_json::json!({ "under": "" })).is_ok());
    assert_eq!(s.model().tool_list(&serde_json::json!({ "tool": "regen", "under": "" })).unwrap()["total"], 0);
    assert_eq!((list("")["total"].as_i64(), list("")["hidden"].as_i64()), (Some(0), Some(3)), "decided rows are hidden");
    let shown = |a: serde_json::Value| s.model().tool_list(&a).unwrap();
    assert_eq!(shown(serde_json::json!({ "tool": "duplicates", "under": "", "all": true, "q": "THREE" }))["total"], 1, "search ignores case");
    apply(serde_json::json!({ "tool": "duplicates", "under": "b", "keep": true, "all": true }));
    assert!(shown(serde_json::json!({ "tool": "duplicates", "under": "b", "all": true }))["rows"][0]["state"] == "keep");
}

#[test]
fn a_long_tool_list_comes_in_pages() {
    let names: Vec<String> = (0..230).map(|i| format!("a/{i:03}.txt")).collect();
    let files: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), "same bytes")).collect();
    let s = site("pages", &files);
    s.index();
    let page = |offset: i64| s.model().tool_list(&serde_json::json!({ "tool": "duplicates", "under": "", "sort": "name", "offset": offset })).unwrap();
    let first = page(0);
    assert_eq!((first["total"].as_i64(), first["rows"].as_array().unwrap().len()), (Some(230), 100));
    assert_eq!(page(200)["rows"].as_array().unwrap().len(), 30);
    assert_eq!(page(900)["offset"], 200, "past the end lands on the last page");
    // one press answers every page, and one copy still stays
    let out = s.model().tool_apply(&serde_json::json!({ "tool": "duplicates", "under": "", "keep": false })).unwrap();
    assert_eq!((out["items"].as_i64(), out["left"].as_i64()), (Some(229), Some(1)), "{out}");
    assert_eq!(page(0)["total"], 0);
}

#[test]
fn a_filtered_window_shows_and_changes_only_what_matches() {
    let s = site("filtered", &[("mix/a.mov", "a-longer-clip"), ("mix/b.wav", "snd"), ("mix/deep/c.mov", "clip"), ("other/d.txt", "words")]);
    s.index();
    let m = s.model();
    let video = serde_json::json!({ "type": "video" });
    let names = |out: &serde_json::Value| -> Vec<String> { out["rows"].as_array().unwrap().iter().map(|r| r["name"].as_str().unwrap().to_string()).collect() };
    let side = |at: &str, a: serde_json::Value| m.side_list_with("source", at, 2, true, &a).unwrap();
    let top = side("", serde_json::json!({ "filter": video }));
    assert_eq!(names(&top), ["mix"], "a folder shows only if something inside matches");
    assert_eq!((top["rows"][0]["files"].as_i64(), top["tree"]["count"].as_i64()), (Some(2), Some(2)), "{top}");
    let sorted = side("mix", serde_json::json!({ "order": [["name", -1]] }));
    assert_eq!(names(&sorted), ["deep", "b.wav", "a.mov"]);

    // moving a filtered folder takes the matching files and leaves the rest
    m.arrange("sorted", "sorted/Footage", &serde_json::json!([{ "from": "source", "path": "mix", "filter": video }]), false, false).unwrap();
    assert_eq!(names(&side("mix", serde_json::json!({}))), ["b.wav"]);

    // and a tool's bulk button does the same
    let want = serde_json::json!({ "under": "", "filter": { "q": "c.mov" } });
    assert_eq!(m.tool_media(&want).unwrap()["total"], 1);
    let mut ask = want.clone();
    ask["profile"] = "medium".into();
    assert_eq!(m.tool_recode(&ask).unwrap()["items"], 1);
}

#[test]
fn what_a_tool_highlights_is_found_in_every_window() {
    let s = site("lit", &[("mix/deep/a.mov", "clip"), ("mix/deep/b.wav", "snd"), ("mix/c.txt", "words")]);
    s.index();
    let m = s.model();
    let lit = |p: &str| m.lit(&[p.as_bytes().to_vec()]).unwrap();
    assert_eq!(lit("mix/deep/a.mov")["source"], serde_json::json!(["mix/deep/a.mov"]));
    assert_eq!(lit("mix/deep/a.mov")["sorted"], serde_json::json!([]));
    // a folder moved whole is found at its new place
    m.arrange("sorted", "sorted/Footage", &serde_json::json!([{ "from": "source", "path": "mix/deep" }]), false, false).unwrap();
    assert_eq!(lit("mix/deep")["sorted"], serde_json::json!(["sorted/Footage/deep"]));
    assert_eq!(lit("mix/deep/a.mov")["sorted"], serde_json::json!(["sorted/Footage/deep/a.mov"]));
}

#[test]
fn answering_folders_and_files_together_is_one_undo_step() {
    let s = site("onestep", &[("a/x/1.txt", "one"), ("a/x/2.txt", "two!"), ("b/x/1.txt", "one"), ("b/x/2.txt", "two!"), ("c/lone.txt", "same"), ("d/lone2.txt", "same")]);
    let m = s.model();
    let ask = serde_json::json!({ "tool": "duplicates", "under": "", "keep": false, "sets": [[s.set_of("a"), s.node("a")]] });
    let out = m.tool_apply(&ask).unwrap();
    let gone = || s.con.query_row("SELECT COUNT(*) FROM eff WHERE dele=1 AND isdir=0", [], |r| r.get::<_, i64>(0)).unwrap();
    assert!(gone() >= 3, "{out}");
    assert_eq!(s.con.query_row("SELECT COUNT(*) FROM change_sets", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
    m.flip(out["change_set"].as_i64().unwrap()).unwrap();
    assert_eq!(gone(), 0);
}

#[test]
fn a_folder_dragged_within_sorted_stays_one_decision() {
    let s = site("redrag", &[("a/shoot/1.mov", "one"), ("a/shoot/deep/2.mov", "two!")]);
    let m = s.model();
    let drag = |into: &str, from: &str, path: &str| m.arrange("sorted", into, &serde_json::json!([{ "from": from, "path": path }]), false, false).unwrap();
    drag("sorted/Footage", "source", "a/shoot");
    drag("sorted/Library", "sorted", "sorted/Footage/shoot");
    let dests: Vec<i64> = s.con.prepare("SELECT node_id FROM decisions WHERE field='dest'").unwrap().query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
    assert_eq!(dests, [s.node("a/shoot")]);
    let at: Vec<u8> = s.con.query_row("SELECT vpath FROM eff WHERE id=?1", [s.node("a/shoot/deep/2.mov")], |r| r.get(0)).unwrap();
    assert_eq!(at, b"sorted/Library/shoot/deep/2.mov");
}

#[test]
fn a_numbered_package_keeps_its_extension() {
    let s = site("numbered", &[("a/Wedding.fcpbundle/x.txt", "one"), ("b/Wedding.fcpbundle/y.txt", "two!")]);
    let m = s.model();
    let rows = serde_json::json!([{ "id": s.node("a/Wedding.fcpbundle") }, { "id": s.node("b/Wedding.fcpbundle") }]);
    m.file_projects(&rows, "sorted/Projects", false).unwrap();
    let at: Vec<u8> = s.con.query_row("SELECT vpath FROM eff WHERE id=?1", [s.node("b/Wedding.fcpbundle")], |r| r.get(0)).unwrap();
    assert_eq!(at, b"sorted/Projects/Wedding_2.fcpbundle");
}
