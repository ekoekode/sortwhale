//! Task records: outdated when an earlier task finished later, interrupted after a crash.
use sortwhale::{db, tasks};

fn status(con: &rusqlite::Connection) -> Vec<String> {
    tasks::list(con).unwrap().iter().map(|t| t["status"].as_str().unwrap().to_string()).collect()
}

#[test]
fn outdated_and_interrupted() {
    let path = std::env::temp_dir().join(format!("sortwhale-tasks-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let con = db::connect(&path).unwrap();
    assert!(status(&con).iter().all(|s| s == "never"));

    for id in ["scan", "ends", "samples"] {
        tasks::begin(&con, id).unwrap();
        tasks::finish(&con, id, 1).unwrap();
    }
    assert_eq!(status(&con)[..3], ["done", "done", "done"]);

    // the folders were read again: what was built on them is out of date, the folder task is not
    tasks::begin(&con, "scan").unwrap();
    tasks::finish(&con, "scan", 2).unwrap();
    assert_eq!(status(&con)[..3], ["done", "outdated", "outdated"]);

    // running them again clears it, in order
    for id in ["ends", "samples"] {
        tasks::begin(&con, id).unwrap();
        tasks::finish(&con, id, 1).unwrap();
    }
    assert_eq!(status(&con)[..3], ["done", "done", "done"]);

    // a stop keeps the task part way; a crash leaves "running", which a restart reports
    tasks::begin(&con, "candidates").unwrap();
    tasks::stop(&con, "candidates", "partial", "").unwrap();
    tasks::begin(&con, "moves").unwrap();
    assert_eq!([&status(&con)[5], &status(&con)[8]], ["partial", "running"]);
    tasks::interrupted(&con).unwrap();
    assert_eq!([&status(&con)[5], &status(&con)[8]], ["partial", "interrupted"]);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn an_index_from_before_tasks_resumes_where_it_stopped() {
    let path = std::env::temp_dir().join(format!("sortwhale-adopt-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let con = db::connect(&path).unwrap();
    // an index the last version left part way through comparing files: folders read, nothing after
    con.execute("INSERT INTO scans(id,started,finished) VALUES (1, 1.0, 2.0)", []).unwrap();
    tasks::adopt(&con).unwrap();
    assert_eq!(status(&con), ["done", "partial", "partial", "never", "never", "never", "never", "never", "never", "never"]);
    // looking again changes nothing
    tasks::adopt(&con).unwrap();
    assert_eq!(status(&con)[..3], ["done", "partial", "partial"]);
    drop(con);
    let _ = std::fs::remove_file(&path);

    // one that had gone on to make suggestions had finished comparing
    let con = db::connect(&path).unwrap();
    con.execute("INSERT INTO scans(id,started,finished) VALUES (1, 1.0, 2.0)", []).unwrap();
    con.execute("INSERT INTO candidates VALUES (1,'duplicate','x')", []).unwrap();
    tasks::adopt(&con).unwrap();
    assert_eq!(status(&con), ["done", "done", "done", "never", "never", "done", "never", "never", "never", "never"]);
    drop(con);

    // a new, empty index and one where a task has already run are left alone
    let _ = std::fs::remove_file(&path);
    let con = db::connect(&path).unwrap();
    tasks::adopt(&con).unwrap();
    assert!(status(&con).iter().all(|s| s == "never"));
    drop(con);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn what_an_update_improved_shows_as_outdated_once() {
    let path = std::env::temp_dir().join(format!("sortwhale-logic-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let con = db::connect(&path).unwrap();
    for id in ["scan", "ends", "samples", "media", "projects", "candidates", "slim", "folders", "moves", "build"] {
        tasks::begin(&con, id).unwrap();
        tasks::finish(&con, id, 1).unwrap();
    }
    // an update that improved how projects are read: they, what is made from them, and the view
    tasks::mark_changed_with(&con, &[(2, &["projects"])], 2).unwrap();
    assert_eq!(status(&con), ["done", "done", "done", "done", "outdated", "outdated", "done", "done", "outdated", "outdated"]);
    // re-running them clears it, and the same update does not mark them again
    for id in ["projects", "candidates", "slim", "folders", "moves", "build"] {
        tasks::begin(&con, id).unwrap();
        tasks::finish(&con, id, 1).unwrap();
    }
    tasks::mark_changed_with(&con, &[(2, &["projects"])], 2).unwrap();
    assert!(status(&con).iter().all(|s| s == "done"));
    // a task that never ran is left as it is
    drop(con);
    let _ = std::fs::remove_file(&path);
    let con = db::connect(&path).unwrap();
    tasks::mark_changed_with(&con, &[(2, &["projects"])], 2).unwrap();
    assert!(status(&con).iter().all(|s| s == "never"));
    drop(con);
    let _ = std::fs::remove_file(&path);
}
