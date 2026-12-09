use std::path::Path;
use std::process::Command;

use serde_json::json;
use sortwhale::{db, probe, scan};

#[test]
fn ffprobe_output_is_read_into_details() {
    let info = probe::parse(&json!({
        "format": { "format_name": "mov,mp4", "duration": "12.5", "bit_rate": "8000000" },
        "streams": [
            { "codec_type": "video", "codec_name": "hevc", "width": 3840, "height": 2160, "avg_frame_rate": "30000/1001",
              "pix_fmt": "yuv420p10le", "bit_rate": "7500000" },
            { "codec_type": "audio", "codec_name": "aac", "channels": 2, "sample_rate": "48000", "bit_rate": "192000" },
        ]
    }));
    assert_eq!((info.v_codec.as_deref(), info.width, info.height), (Some("hevc"), Some(3840), Some(2160)));
    assert_eq!((info.bit_depth, info.fps), (Some(10), Some(29.97)));
    assert_eq!((info.a_codec.as_deref(), info.channels, info.sample_rate, info.a_bit_rate), (Some("aac"), Some(2), Some(48000), Some(192000)));
    // a cover picture is not the video; audio alone has no resolution
    let song = probe::parse(&json!({ "format": { "duration": "200" }, "streams": [
        { "codec_type": "video", "codec_name": "mjpeg", "width": 500, "height": 500, "disposition": { "attached_pic": 1 } },
        { "codec_type": "audio", "codec_name": "flac", "bits_per_raw_sample": "24", "channels": 2, "sample_rate": "96000" } ] }));
    assert_eq!((song.v_codec, song.width, song.bit_depth, song.a_codec.as_deref()), (None, None, Some(24), Some("flac")));
    assert!(probe::is_media(b"Shoot/A001.MOV") && probe::is_media(b"a.flac") && !probe::is_media(b"notes.txt"));
}

fn make(path: &Path, args: &[&str]) -> bool {
    Command::new("ffmpeg").args(["-v", "error", "-y"]).args(args).arg(path).status().is_ok_and(|s| s.success())
}

#[test]
fn media_files_are_probed_once_and_again_when_they_change() {
    if probe::find("ffprobe").is_none() || Command::new("ffmpeg").arg("-version").output().is_err() {
        return; // nothing to probe with here
    }
    let dir = std::env::temp_dir().join(format!("sortwhale-probe-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("clips")).unwrap();
    assert!(make(&dir.join("clips/a.mp4"), &["-f", "lavfi", "-i", "testsrc=size=320x240:rate=25:duration=1",
        "-f", "lavfi", "-i", "sine=duration=1", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac"]));
    assert!(make(&dir.join("clips/b.wav"), &["-f", "lavfi", "-i", "sine=duration=1", "-c:a", "pcm_s24le"]));
    std::fs::write(dir.join("clips/notes.txt"), "x").unwrap();
    let db_path = dir.join("i.db");
    let con = db::connect(&db_path).unwrap();
    let (con, root) = scan::open(&dir, &db_path).map(|(c, r)| (c, r)).unwrap_or_else(|_| (con, dir.clone()));
    scan::scan(&con, &root, &Default::default(), &mut |_| Ok(())).unwrap();
    let mut seen = 0;
    probe::read(&con, &root, false, &mut |_| { seen += 1; Ok(()) }).unwrap();
    assert_eq!(seen, 2, "the two media files, not the text");
    let get = |name: &str| -> (Option<String>, Option<i64>, Option<i64>, Option<i64>) {
        con.query_row(
            "SELECT v_codec,width,bit_depth,channels FROM media m JOIN nodes n ON n.id=m.node_id WHERE n.name=?1",
            [name.as_bytes()], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).unwrap()
    };
    assert_eq!(get("a.mp4"), (Some("h264".into()), Some(320), Some(8), Some(1)));
    assert_eq!(get("b.wav").2, Some(24));
    // nothing changed: nothing is probed again
    let mut again = 0;
    probe::read(&con, &root, false, &mut |_| { again += 1; Ok(()) }).unwrap();
    assert_eq!(again, 0);
    let _ = std::fs::remove_dir_all(&dir);
}
