//! A snapshot goes out, is edited, and comes back as a branch without touching the open plan.
use std::collections::HashSet;
use std::fs;
use std::io::Read;

use sortwhale::plan::Model;
use sortwhale::{analyze, scan, snapshot};

fn text(gz: &[u8]) -> String {
    let mut out = String::new();
    flate2::read::MultiGzDecoder::new(gz).read_to_string(&mut out).unwrap();
    out
}

#[test]
fn out_edited_and_back_as_a_branch() {
    let base = std::env::temp_dir().join(format!("sortwhale-snap-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let root = base.join("share");
    fs::create_dir_all(root.join("Old")).unwrap();
    for (name, body) in [("Old/a, \"quoted\".txt", "a"), ("Old/two\nlines.txt", "bb"), ("junk.tmp", "ccc")] {
        fs::write(root.join(name), body).unwrap();
    }
    let (con, canon) = scan::open(&root, &base.join("c.db")).unwrap();
    scan::scan(&con, &canon, &HashSet::new(), &mut |_| Ok(())).unwrap();
    analyze::find_candidates(&con).unwrap();
    let model = Model::new(&con).unwrap();
    let plan = model.current().unwrap();

    let original = text(&snapshot::export(&model, "Original").unwrap());
    assert!(original.starts_with("id,path,planned,delete,"), "{original}");
    assert!(original.contains("\"Old/a, \"\"quoted\"\".txt\""), "{original}");
    // unchanged, it says nothing
    assert!(snapshot::import(&model, original.as_bytes(), "Nothing", "").unwrap_err().to_string().starts_with("Nothing to change"));
    assert!(model.id_of("Nothing").is_err(), "no empty branch left behind");

    // move the folder (its rows only), delete one file, and name a file that is not there
    let id = |path: &str| -> i64 { con.query_row("SELECT id FROM nodes WHERE path=?1", [path.as_bytes()], |r| r.get(0)).unwrap() };
    let edited = format!(
        "id,path,planned,delete\n{},Old,Kept/Old,\n{},junk.tmp,junk.tmp,1\n999999,gone.txt,x,1\n",
        id("Old"),
        id("junk.tmp")
    );
    let out = snapshot::import(&model, edited.as_bytes(), "From agent", "").unwrap();
    assert_eq!((out["changes"].as_i64(), out["stale"].as_i64()), (Some(2), Some(1)), "{out}");
    assert_eq!(model.current().unwrap(), plan, "your open plan is put back");

    let branch = text(&snapshot::export(&model, "From agent").unwrap());
    assert!(branch.contains(&format!("{},Old,Kept/Old,0", id("Old"))), "{branch}");
    assert!(branch.contains("\"Kept/Old/two\nlines.txt\""), "{branch}");
    assert!(branch.contains(&format!("{},junk.tmp,junk.tmp,1", id("junk.tmp"))), "{branch}");
    // a whole export of the branch, sent back, is the same branch again and not one edit per file
    let again = snapshot::import(&model, branch.as_bytes(), "Again", "").unwrap();
    assert_eq!(again["changes"].as_i64(), Some(2), "{again}");
    assert!(!text(&snapshot::export(&model, &plan).unwrap()).contains("Kept/"), "the plan itself is untouched");
    let _ = fs::remove_dir_all(&base);
}
