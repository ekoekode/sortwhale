//! Re-encoding with real ffmpeg: Apply first moves a sorted, marked file, then the queue writes the new
//! one into the sorted folder and retires the original, and the profiles can be tried on short samples. Skipped where ffmpeg is missing.
use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use sortwhale::plan::{edit, Model};
use sortwhale::reencode::{self, Encoder};
use sortwhale::runner::Runner;
use sortwhale::{db, probe, scan};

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
fn a_sorted_file_is_encoded_into_place_keeping_its_name_and_picture() {
    if !have_ffmpeg() {
        return;
    }
    let base = std::env::temp_dir().join(format!("sortwhale-re-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let share = base.join("share");
    fs::create_dir_all(share.join("clips")).unwrap();
    let make = |args: &[&str], file: &str| {
        let ok = Command::new("ffmpeg").args(["-v", "error", "-y"]).args(args).arg(share.join(file)).status().unwrap().success();
        assert!(ok, "{file}");
    };
    let picture = "testsrc=size=1920x1080:rate=30000/1001:duration=2";
    // 10-bit 4:2:2 with two audio tracks, as a camera might write it; and a container that cannot hold the result
    make(&["-f", "lavfi", "-i", picture, "-f", "lavfi", "-i", "sine=duration=2", "-f", "lavfi", "-i", "sine=frequency=300:duration=2",
        "-map", "0:v", "-map", "1:a", "-map", "2:a", "-c:v", "libx264", "-pix_fmt", "yuv422p10le", "-c:a", "pcm_s16le"], "clips/A001.MOV");
    make(&["-f", "lavfi", "-i", "testsrc=size=640x480:rate=25:duration=2", "-c:v", "mpeg4"], "clips/old.avi");
    make(&["-f", "lavfi", "-i", "testsrc=size=320x240:rate=25:duration=2", "-c:v", "libx264"], "clips/loose.mp4");
    let db_path = base.join("i.db");
    let (con, root) = scan::open(&share, &db_path).unwrap();
    scan::scan(&con, &root, &HashSet::new(), &mut |_| Ok(())).unwrap();
    let m = Model::new(&con).unwrap();
    let id = |p: &str| -> i64 { con.query_row("SELECT id FROM nodes WHERE path=?1", [p.as_bytes()], |r| r.get(0)).unwrap() };
    m.apply("user", "mark", &[
        edit(id("clips/A001.MOV"), "recode", Some("low")),
        edit(id("clips/old.avi"), "recode", Some("medium")),
        edit(id("clips/loose.mp4"), "recode", Some("medium")), // marked but never sorted
        edit(id("clips/A001.MOV"), "dest", Some(&sortwhale::plan::enc(b"sorted/Footage/A001.MOV"))),
        edit(id("clips/old.avi"), "dest", Some(&sortwhale::plan::enc(b"sorted/Footage/old.avi"))),
    ]).unwrap();

    // stage A: only a move, and only of what has been sorted
    let mut runner = Runner::new(&db_path, true, 0.0).unwrap();
    runner.start(&m, 0, true).unwrap();
    runner.wait();
    let waiting = root.join("re-encode/sorted/Footage/A001.MOV");
    assert!(waiting.is_file() && !root.join("clips/A001.MOV").exists());
    assert!(root.join("clips/loose.mp4").is_file(), "not sorted, so not touched");

    // stage B: the encode
    let mut encoder = Encoder::new(&db_path);
    encoder.start_queue(root.clone(), false).unwrap();
    wait(&encoder);
    let q = reencode::queue(&con, "", 0).unwrap();
    assert_eq!(q["counts"]["done"][0], 2, "{q}");
    let ffprobe = probe::find("ffprobe").unwrap();
    let made = probe::probe(&ffprobe, &root.join("sorted/Footage/A001.MOV")).unwrap();
    assert_eq!((made.width, made.height, made.bit_depth), (Some(1920), Some(1080), Some(10)), "{made:?}");
    assert!((made.fps.unwrap() - 29.97).abs() < 0.01, "{made:?}");
    let tracks = Command::new(&ffprobe).args(["-v", "error", "-select_streams", "a", "-show_entries", "stream=codec_name", "-of", "csv=p=0"])
        .arg(root.join("sorted/Footage/A001.MOV")).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&tracks.stdout).split_whitespace().collect::<Vec<_>>(), ["pcm_s16le", "pcm_s16le"]);
    assert!(root.join("sorted/Footage/old.mov").is_file(), "avi cannot hold it");
    assert!(root.join("_deleted/clips/A001.MOV").is_file() && root.join("_deleted/clips/old.avi").is_file());
    assert!(!waiting.exists(), "the original has been retired");
    assert!(!fs::read_dir(root.join("sorted/Footage")).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().contains(".encoding.")), "no temporary file left");
    assert!(encoder.start_queue(root.clone(), false).is_err());

    // undoing the move brings the originals home; the new files stay
    runner.undo(&con).unwrap();
    runner.wait();
    assert!(root.join("clips/A001.MOV").is_file() && root.join("clips/old.avi").is_file());
    assert!(root.join("sorted/Footage/A001.MOV").is_file());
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
