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
        s.model().leftovers(part).unwrap()["rows"].as_array().unwrap().iter().map(|r| r["path"].as_str().unwrap().into()).collect()
    };
    assert_eq!(paths("folders"), list(&["nothing"]));
    assert_eq!(paths("files"), list(&["job/empty.txt"]));
    assert_eq!(paths("twins").len(), 2, "{:?}", paths("twins"));
    m.mark_leftovers("twins").unwrap();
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
    s.model().mark_leftovers("folders").unwrap();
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

    assert!(m.file_projects(&serde_json::json!([{ "id": launch["id"], "date": "2019-13-01", "name": "x" }])).is_err());
    m.file_projects(&serde_json::json!([{ "id": launch["id"], "date": "2019-04-14", "name": "My Launch" },
        { "id": gala["id"], "date": "2019-04-14", "name": "My Launch" }])).unwrap();
    let after = s.model().project_dates().unwrap();
    let paths: Vec<&str> = after.as_array().unwrap().iter().filter(|r| r["filed"] == true).map(|r| r["path"].as_str().unwrap()).collect();
    assert_eq!(paths.len(), 2, "{after}");
    assert!(paths.iter().any(|p| p.ends_with("2019-04-14_My-Launch_2")), "{paths:?}");
    let plan = sortwhale::executor::operations(&s.model()).unwrap();
    assert!(plan.0.iter().any(|m| m.src == b"dump/My Launch" && m.dir), "{plan:?}");
    assert!(s.root.join("dump/My Launch/a.mov").exists(), "only planned");
}
