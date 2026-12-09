//! Re-encoding with real ffmpeg: Apply first moves a marked file, then the queue encodes it beside the
//! original, and the profiles can be tried on short samples. Skipped where ffmpeg is missing.
use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use sortwhale::plan::{edit, Model};
use sortwhale::reencode::{self, Encoder};
use sortwhale::runner::Runner;
use sortwhale::{analyze, db, probe, scan};

fn have_ffmpeg() -> bool {
    probe::find("ffmpeg").is_some() && probe::find("ffprobe").is_some() && Command::new("ffmpeg").arg("-version").output().is_ok()
}

fn wait(e: &Encoder) {
    for _ in 0..600 {
        if !e.busy() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("still encoding: {}", e.status());
}

#[test]
fn a_marked_file_is_moved_then_encoded_beside_its_original() {
    if !have_ffmpeg() {
        return;
    }
    let base = std::env::temp_dir().join(format!("sortwhale-re-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let share = base.join("share");
    fs::create_dir_all(share.join("clips")).unwrap();
    let ok = Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc=size=320x240:rate=25:duration=3", "-f", "lavfi", "-i", "sine=duration=3",
            "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac"])
        .arg(share.join("clips/a.mp4"))
        .status()
        .unwrap()
        .success();
    assert!(ok);
    fs::write(share.join("clips/notes.txt"), "x").unwrap();
    let db_path = base.join("i.db");
    let (con, root) = scan::open(&share, &db_path).unwrap();
    scan::scan(&con, &root, &HashSet::new(), &mut |_| Ok(())).unwrap();
    analyze::find_candidates(&con).unwrap();
    analyze::propose(&con).unwrap();
    let m = Model::new(&con).unwrap();
    let id: i64 = con.query_row("SELECT id FROM nodes WHERE path=?1", [b"clips/a.mp4".as_slice()], |r| r.get(0)).unwrap();
    m.apply("user", "mark", &[edit(id, "recode", Some("medium"))]).unwrap();

    // stage A: only a move
    let mut runner = Runner::new(&db_path, true, 0.0).unwrap();
    runner.start(&m, 0, true).unwrap();
    runner.wait();
    let waiting = root.join("re-encode/clips/a.mp4");
    assert!(waiting.is_file() && !root.join("clips/a.mp4").exists());
    assert!(root.join("clips/notes.txt").is_file(), "nothing else moved");
    let q = reencode::queue(&con, "", 0).unwrap();
    assert_eq!((q["counts"]["waiting"][0].as_i64(), q["rows"][0]["profile"].as_str()), (Some(1), Some("medium")));

    // stage B: the encode
    let mut encoder = Encoder::new(&db_path);
    encoder.start_queue(root.clone(), false).unwrap();
    wait(&encoder);
    let q = reencode::queue(&con, "", 0).unwrap();
    assert_eq!(q["counts"]["done"][0], 1, "{q}");
    let made = root.join("re-encode/clips/a.re-encoded.mp4");
    assert!(made.is_file(), "{q}");
    assert!(waiting.is_file(), "the original is kept");
    let info = probe::probe(&probe::find("ffprobe").unwrap(), &made).unwrap();
    assert!(matches!(info.v_codec.as_deref(), Some("hevc" | "h264")), "{:?}", info.v_codec);
    assert!(!fs::read_dir(root.join("re-encode/clips")).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().contains(".encoding.")), "no temporary file left");
    // nothing waits, so there is nothing to start
    assert!(encoder.start_queue(root.clone(), false).is_err());
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn profiles_are_tried_on_short_samples_that_can_be_watched() {
    if !have_ffmpeg() {
        return;
    }
    let base = std::env::temp_dir().join(format!("sortwhale-rt-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let share = base.join("share");
    fs::create_dir_all(&share).unwrap();
    let ok = Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "lavfi", "-i", "sine=duration=3", "-c:a", "pcm_s16le"])
        .arg(share.join("b.wav"))
        .status()
        .unwrap()
        .success();
    assert!(ok);
    let db_path: PathBuf = base.join("i.db");
    let (con, root) = scan::open(&share, &db_path).unwrap();
    scan::scan(&con, &root, &HashSet::new(), &mut |_| Ok(())).unwrap();
    let id: i64 = con.query_row("SELECT id FROM nodes WHERE path=?1", [b"b.wav".as_slice()], |r| r.get(0)).unwrap();
    let mut encoder = Encoder::new(&db_path);
    // an unsaved edit can be tried: a blank box means the built-in
    let typed = serde_json::json!({ "low": { "audio": { "args": "-i {in} -vn -c:a aac -b:a 48k {out}" } }, "high": { "audio": { "args": "" } } });
    encoder.start_test(root.clone(), vec![id], typed).unwrap();
    wait(&encoder);
    let key = [7u8; 32];
    let tests = reencode::tests(&con, &key).unwrap();
    let rows = tests["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 4, "the original and three profiles: {tests}");
    assert!(rows.iter().all(|r| r["status"] == "done" && r["url"].is_string()), "{tests}");
    let size = |p: &str| rows.iter().find(|r| r["profile"] == p).unwrap()["out_size"].as_i64().unwrap();
    assert!(size("low") < size("high"), "{tests}");
    assert_eq!(rows.iter().find(|r| r["profile"] == "low").unwrap()["codec"], "aac");
    // nothing was written beside the media
    assert_eq!(fs::read_dir(&share).unwrap().count(), 1);
    reencode::clear_tests(&con, &db_path).unwrap();
    assert_eq!(reencode::tests(&con, &key).unwrap()["rows"].as_array().unwrap().len(), 0);
    let _ = db::now();
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn keep_and_delete_take_a_file_out_of_re_encoding_and_block_marking_it() {
    use serde_json::json;
    let base = std::env::temp_dir().join(format!("sortwhale-rk-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let share = base.join("share");
    fs::create_dir_all(&share).unwrap();
    fs::write(share.join("a.mp4"), "x").unwrap();
    let db_path = base.join("i.db");
    let (con, root) = scan::open(&share, &db_path).unwrap();
    scan::scan(&con, &root, &HashSet::new(), &mut |_| Ok(())).unwrap();
    let id: i64 = con.query_row("SELECT id FROM nodes WHERE path=?1", [b"a.mp4".as_slice()], |r| r.get(0)).unwrap();
    let m = Model::new(&con).unwrap();
    sortwhale::writes::answer(&m, "edit", &json!({ "action": "recode", "ids": [id], "profile": "low" })).unwrap();
    assert!(m.said(m.open_line().unwrap(), id, "recode").unwrap().is_some());
    sortwhale::writes::answer(&m, "edit", &json!({ "action": "keep", "ids": [id] })).unwrap();
    assert!(m.said(m.open_line().unwrap(), id, "recode").unwrap().is_none(), "keep clears the mark");
    let e = sortwhale::writes::answer(&m, "edit", &json!({ "action": "recode", "ids": [id], "profile": "low" })).unwrap_err().to_string();
    assert!(e.contains("Keep"), "{e}");
    // Delete does the same
    sortwhale::writes::answer(&m, "edit", &json!({ "action": "clear", "ids": [id] })).unwrap();
    sortwhale::writes::answer(&m, "edit", &json!({ "action": "recode", "ids": [id], "profile": "low" })).unwrap();
    sortwhale::writes::answer(&m, "edit", &json!({ "action": "delete", "ids": [id] })).unwrap();
    assert!(m.said(m.open_line().unwrap(), id, "recode").unwrap().is_none(), "delete clears the mark");
    let e = sortwhale::writes::answer(&m, "edit", &json!({ "action": "recode", "ids": [id], "profile": "low" })).unwrap_err().to_string();
    assert!(e.contains("Delete"), "{e}");
    let _ = fs::remove_dir_all(&base);
}
