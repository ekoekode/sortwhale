//! Technical details of audio and video files (codec, bit rate, resolution, bit depth), read from
//! each file's header with ffprobe. Reads headers only; never changes a file.
use std::ffi::OsStr;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;

use crate::scan::{Progress, Tick};
use crate::Result;

const PATIENCE: Duration = Duration::from_secs(60);
const MOST_OUTPUT: u64 = 4_000_000;

/// File types worth probing: video and audio.
const EXTENSIONS: [&str; 34] = [
    "mp4", "m4v", "mov", "mkv", "webm", "avi", "mpg", "mpeg", "mts", "m2ts", "ts", "mxf", "wmv", "flv", "3gp", "ogv",
    "r3d", "braw", "mp3", "wav", "m4a", "aac", "flac", "ogg", "opus", "aif", "aiff", "wma", "ac3", "caf", "mka", "dts",
    "amr", "aifc",
];

pub fn is_media(name: &[u8]) -> bool {
    let Some(dot) = name.iter().rposition(|&b| b == b'.') else { return false };
    let ext = String::from_utf8_lossy(&name[dot + 1..]).to_lowercase();
    EXTENSIONS.contains(&ext.as_str())
}

/// Where ffprobe is: the folder in SORTWHALE_FFMPEG, beside this program, then the search path.
pub fn find(tool: &str) -> Option<PathBuf> {
    let mut places: Vec<PathBuf> = Vec::new();
    if let Some(dir) = std::env::var_os("SORTWHALE_FFMPEG") {
        places.push(PathBuf::from(dir));
    }
    if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)) {
        places.push(dir);
    }
    places.extend(std::env::var_os("PATH").iter().flat_map(|p| std::env::split_paths(p)));
    places.into_iter().map(|d| d.join(tool)).find(|p| p.is_file())
}

#[derive(Debug, Default, PartialEq)]
pub struct Info {
    pub container: Option<String>,
    pub duration: Option<f64>,
    pub bit_rate: Option<i64>,
    pub v_codec: Option<String>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub fps: Option<f64>,
    pub v_bit_rate: Option<i64>,
    pub bit_depth: Option<i64>,
    pub pix_fmt: Option<String>,
    pub a_codec: Option<String>,
    pub a_bit_rate: Option<i64>,
    pub channels: Option<i64>,
    pub sample_rate: Option<i64>,
}

fn whole(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_str()?.parse().ok()).filter(|n| *n > 0)
}

fn real(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str()?.parse().ok())
}

fn text(v: &Value) -> Option<String> {
    v.as_str().filter(|s| !s.is_empty() && *s != "unknown").map(String::from)
}

/// "30000/1001" as 29.97
fn rate(v: &Value) -> Option<f64> {
    let (a, b) = v.as_str()?.split_once('/')?;
    let (a, b): (f64, f64) = (a.parse().ok()?, b.parse().ok()?);
    (b > 0.0 && a > 0.0).then(|| (a / b * 1000.0).round() / 1000.0)
}

/// Bits per colour channel, from the stream, else from the pixel format name ("yuv420p10le" is 10).
fn depth(stream: &Value) -> Option<i64> {
    if let Some(n) = whole(&stream["bits_per_raw_sample"]).or_else(|| whole(&stream["bits_per_sample"])) {
        return Some(n);
    }
    let fmt = stream["pix_fmt"].as_str()?;
    let digits: String = fmt
        .trim_end_matches(|c: char| c == 'l' || c == 'e' || c == 'b')
        .chars()
        .rev()
        .take_while(char::is_ascii_digit)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    match digits.parse::<i64>() {
        Ok(n) if [9, 10, 12, 14, 16].contains(&n) => Some(n),
        _ => Some(8),
    }
}

/// Read ffprobe's JSON.
pub fn parse(json: &Value) -> Info {
    let streams = json["streams"].as_array().cloned().unwrap_or_default();
    let of = |kind: &str| {
        streams.iter().find(|s| {
            s["codec_type"] == kind && !(kind == "video" && s["disposition"]["attached_pic"] == 1)
        })
    };
    let (video, audio) = (of("video"), of("audio"));
    let mut info = Info {
        container: text(&json["format"]["format_name"]),
        duration: real(&json["format"]["duration"]),
        bit_rate: whole(&json["format"]["bit_rate"]),
        ..Info::default()
    };
    if let Some(v) = video {
        info.v_codec = text(&v["codec_name"]);
        info.width = whole(&v["width"]);
        info.height = whole(&v["height"]);
        info.fps = rate(&v["avg_frame_rate"]).or_else(|| rate(&v["r_frame_rate"]));
        info.v_bit_rate = whole(&v["bit_rate"]);
        info.pix_fmt = text(&v["pix_fmt"]);
        info.bit_depth = depth(v);
    }
    if let Some(a) = audio {
        info.a_codec = text(&a["codec_name"]);
        info.a_bit_rate = whole(&a["bit_rate"]);
        info.channels = whole(&a["channels"]);
        info.sample_rate = whole(&a["sample_rate"]);
        if video.is_none() {
            info.bit_depth = depth(a).filter(|n| *n != 8 || a["bits_per_sample"].as_i64() == Some(8));
        }
    }
    if info.duration.is_none() {
        info.duration = video.or(audio).and_then(|s| real(&s["duration"]));
    }
    info
}

/// Run ffprobe on one file.
pub fn probe(ffprobe: &Path, file: &Path) -> Result<Info> {
    let mut child = Command::new(ffprobe)
        .args(["-v", "error", "-print_format", "json", "-show_streams", "-show_format", "--"])
        .arg(file)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut out = child.stdout.take().ok_or("No output")?;
    let mut err = child.stderr.take().ok_or("No output")?;
    let reader = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = (&mut out).take(MOST_OUTPUT).read_to_end(&mut b);
        b
    });
    let errors = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = (&mut err).take(4_000).read_to_end(&mut b);
        b
    });
    let started = Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break s;
        }
        if started.elapsed() > PATIENCE {
            let _ = child.kill();
            let _ = child.wait();
            return Err("ffprobe took too long".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let (out, err) = (reader.join().unwrap_or_default(), errors.join().unwrap_or_default());
    if !status.success() {
        let line = String::from_utf8_lossy(&err).lines().next().unwrap_or("ffprobe failed").to_string();
        return Err(line.into());
    }
    Ok(parse(&serde_json::from_slice(&out)?))
}

/// The table, made on first use.
pub fn prepare(con: &Connection) -> Result<()> {
    con.execute_batch(
        "CREATE TABLE IF NOT EXISTS media (node_id INTEGER PRIMARY KEY, mtime_ns INTEGER, size INTEGER,
           container TEXT, duration REAL, bit_rate INTEGER, v_codec TEXT, width INTEGER, height INTEGER,
           fps REAL, v_bit_rate INTEGER, bit_depth INTEGER, pix_fmt TEXT, a_codec TEXT, a_bit_rate INTEGER,
           channels INTEGER, sample_rate INTEGER, error TEXT);",
    )?;
    Ok(())
}

/// Probe every media file not yet probed (or changed since). Resumable: each file is committed alone.
pub fn read(con: &Connection, root: &Path, force: bool, tick: &mut Tick) -> Result<()> {
    prepare(con)?;
    let ffprobe = find("ffprobe").ok_or("ffprobe not found. Put ffprobe beside the program, or set SORTWHALE_FFMPEG to its folder")?;
    if force {
        con.execute("DELETE FROM media", [])?;
    }
    // names are checked here, so only media files are listed. Taken in pages, so a big archive
    // does not sit in memory, and committed in groups rather than one sync per file.
    let total: u64 = {
        let mut n = 0u64;
        let mut q = con.prepare(
            "SELECT n.path FROM nodes n LEFT JOIN media m ON m.node_id=n.id
             WHERE n.kind='file' AND n.present=1 AND (m.node_id IS NULL OR m.size<>n.size OR m.mtime_ns<>n.mtime_ns)",
        )?;
        let mut rows = q.query([])?;
        while let Some(r) = rows.next()? {
            if is_media(&r.get::<_, Vec<u8>>(0)?) {
                n += 1;
            }
        }
        n
    };
    let (mut last, mut done) = (0i64, 0u64);
    loop {
        let page: Vec<(i64, Vec<u8>, i64, i64)> = con
            .prepare_cached(
                "SELECT n.id,n.path,n.size,n.mtime_ns FROM nodes n LEFT JOIN media m ON m.node_id=n.id
                 WHERE n.id>?1 AND n.kind='file' AND n.present=1 AND (m.node_id IS NULL OR m.size<>n.size OR m.mtime_ns<>n.mtime_ns)
                 ORDER BY n.id LIMIT 500",
            )?
            .query_map([last], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let Some(end) = page.last() else { break };
        last = end.0;
        con.execute_batch("BEGIN")?;
        let (mut pending, mut since) = (0, std::time::Instant::now());
        let outcome: Result<()> = (|| {
            for (id, rel, size, mtime) in page {
                if !is_media(&rel) {
                    continue;
                }
                tick(Progress::Media { done, total, path: &rel })?;
                done += 1;
                let file = root.join(OsStr::from_bytes(&rel));
                // never hand ffprobe a link, or a file inside a linked folder
                let plain = std::fs::symlink_metadata(&file).is_ok_and(|m| m.is_file()) && crate::executor::link_above(root, &rel).is_none();
                let (info, error) = if !plain {
                    (Info::default(), Some("not an ordinary file".to_string()))
                } else {
                    match probe(&ffprobe, &file) {
                        Ok(i) => (i, None),
                        Err(e) => (Info::default(), Some(e.to_string())),
                    }
                };
                con.prepare_cached(
                    "INSERT OR REPLACE INTO media VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18)",
                )?
                .execute(params![
                    id, mtime, size, info.container, info.duration, info.bit_rate, info.v_codec, info.width, info.height,
                    info.fps, info.v_bit_rate, info.bit_depth, info.pix_fmt, info.a_codec, info.a_bit_rate, info.channels,
                    info.sample_rate, error
                ])?;
                pending += 1;
                if pending >= 50 || since.elapsed().as_secs() >= 2 {
                    con.execute_batch("COMMIT; BEGIN")?;
                    (pending, since) = (0, std::time::Instant::now());
                }
            }
            Ok(())
        })();
        con.execute_batch("COMMIT")?;
        outcome?;
    }
    Ok(())
}

/// How many media files are known, for the Index page.
pub fn known(con: &Connection) -> i64 {
    con.query_row("SELECT COUNT(*) FROM media WHERE error IS NULL", [], |r| r.get(0)).optional().ok().flatten().unwrap_or(0)
}
