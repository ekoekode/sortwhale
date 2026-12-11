//! Re-encoding with ffmpeg: the High, Medium and Low profiles, trying them on short samples, and
//! encoding the files that Apply moved into the re-encode folder.
//!
//! ffmpeg is never run through a shell: a profile is split into arguments here and passed as they
//! are. A new file is written into the sorted place under a temporary name, checked with ffprobe,
//! then given the original's name. Only then does the original move to the deleted folder; it is never
//! changed or erased.
use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Read};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

use crate::browse::name;
use crate::load::{Governor, Machine};
use crate::plan::PROFILES;
use crate::probe;
use crate::{db, Result};

const SAMPLE_SECONDS: f64 = 15.0;
const MOST_SAMPLES: usize = 3;
const MOST_TEMPLATE: usize = 2000;
const KEEP_TESTS: f64 = 24.0 * 3600.0;

/// A hardware encoder this machine really has: asked once with a tiny test encode, since a program can list an
/// encoder that has no device behind it.
#[derive(Clone, Debug)]
pub struct Hardware {
    pub codec: &'static str, // hevc or h264
    pub api: &'static str,   // videotoolbox, nvenc, vaapi or qsv
    pub encoder: String,     // hevc_vaapi and so on
    device: Option<String>,
}

fn try_encoder(ffmpeg: &Path, args: &[&str]) -> bool {
    let child = Command::new(ffmpeg)
        .args(["-hide_banner", "-nostdin", "-v", "error", "-f", "lavfi", "-i", "testsrc=duration=0.5:size=256x256:rate=10"])
        .args(args)
        .args(["-frames:v", "5", "-f", "null", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = child else { return false };
    let until = Instant::now() + Duration::from_secs(15);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

fn render_device() -> Option<String> {
    let mut found: Vec<_> = std::fs::read_dir("/dev/dri").ok()?.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with("renderD")).collect();
    found.sort();
    found.first().map(|n| format!("/dev/dri/{n}"))
}

/// What was found, and why it is not being used if it is switched off.
#[derive(Clone, Default)]
struct State {
    found: Option<Hardware>,
    off: Option<String>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static REMEMBER: OnceLock<PathBuf> = OnceLock::new();

/// Keep the answer in `folder`, beside the databases, so the slow test runs once for this machine.
pub fn remember_in(folder: &Path) {
    let _ = REMEMBER.set(folder.join("hardware.json"));
}

/// What the answer depends on: a different ffmpeg or graphics device means asking again.
fn machine(ffmpeg: &Path) -> String {
    let stamp = std::fs::metadata(ffmpeg).ok().map(|m| (m.len(), m.modified().ok()));
    format!("{ffmpeg:?} {stamp:?} {:?}", render_device())
}

fn hevc_or_h264(codec: &str) -> &'static str {
    if codec == "hevc" { "hevc" } else { "h264" }
}

fn api_name(api: &str) -> Option<&'static str> {
    ["videotoolbox", "nvenc", "vaapi", "qsv"].into_iter().find(|a| *a == api)
}

fn recall(file: &Path, key: &str) -> Option<State> {
    let v: Value = serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
    if v["machine"].as_str()? != key {
        return None;
    }
    let found = v["api"].as_str().and_then(api_name).map(|api| {
        let codec = hevc_or_h264(v["codec"].as_str().unwrap_or(""));
        Hardware { codec, api, encoder: format!("{codec}_{api}"), device: render_device() }
    });
    Some(State { found, off: v["off"].as_str().map(String::from) })
}

fn keep(state: &State, key: &str) {
    let Some(file) = REMEMBER.get() else { return };
    let v = json!({ "machine": key, "codec": state.found.as_ref().map(|h| h.codec), "api": state.found.as_ref().map(|h| h.api), "off": state.off });
    let _ = std::fs::write(file, v.to_string()); // not kept: it is only asked again
}

/// HEVC in hardware if there is any, else H.264 in hardware, else none.
fn detect(ffmpeg: &Path) -> Option<Hardware> {
    let device = render_device();
    for codec in ["hevc", "h264"] {
        for api in ["videotoolbox", "nvenc", "vaapi", "qsv"] {
            let encoder = format!("{codec}_{api}");
            let ok = match api {
                "vaapi" => device.as_deref().is_some_and(|d| try_encoder(ffmpeg, &["-vaapi_device", d, "-vf", "format=nv12,hwupload", "-c:v", &encoder])),
                _ => try_encoder(ffmpeg, &["-c:v", &encoder]),
            };
            if ok {
                return Some(Hardware { codec: hevc_or_h264(codec), api: api_name(api)?, encoder, device: device.clone() });
            }
        }
    }
    None
}

/// The state, from memory, else from the file, else by testing. `again` tests whatever is saved.
/// While a test runs, others still read the old answer.
fn state(again: bool) -> State {
    static TESTING: Mutex<()> = Mutex::new(());
    if std::env::var("SORTWHALE_HWACCEL").is_ok_and(|v| v == "0") {
        return State::default(); // switched off for this server: nothing is tested
    }
    let held = || locked(&STATE).clone();
    if let (false, Some(state)) = (again, held()) {
        return state;
    }
    let _one_at_a_time = locked(&TESTING);
    if let (false, Some(state)) = (again, held()) {
        return state;
    }
    let Some(ffmpeg) = probe::find("ffmpeg") else { return State::default() };
    let key = machine(&ffmpeg);
    let state = REMEMBER.get().filter(|_| !again).and_then(|f| recall(f, &key)).unwrap_or_else(|| {
        let state = State { found: detect(&ffmpeg), off: None };
        keep(&state, &key);
        state
    });
    *locked(&STATE) = Some(state.clone());
    state
}

/// The hardware encoder to use, if there is one and it is on. SORTWHALE_HWACCEL=0 turns it off.
pub fn hardware() -> Option<Hardware> {
    let state = state(false);
    state.found.filter(|_| state.off.is_none())
}

/// Switch the hardware encoder off (`why`) or back on (None). Stays so after a restart.
pub fn set_hardware_off(why: Option<&str>) {
    let mut now = state(false);
    now.off = why.map(String::from);
    if let Some(ffmpeg) = probe::find("ffmpeg") {
        keep(&now, &machine(&ffmpeg));
    }
    *locked(&STATE) = Some(now);
}

/// Test the machine again, which also switches back on what is found.
pub fn test_hardware() {
    state(true);
}

/// What the built-in profiles are using, for the page.
pub fn encoder_info() -> Value {
    let state = state(false);
    let called = |h: &Hardware| format!("{} ({})", if h.codec == "hevc" { "HEVC" } else { "H.264" }, h.api);
    let found = state.found.as_ref().map(called);
    match hardware() {
        Some(h) => json!({ "hardware": true, "codec": h.codec, "name": called(&h), "encoder": h.encoder, "found": found }),
        None => json!({ "hardware": false, "codec": "h264", "name": "H.264 (software)", "encoder": "libx264", "found": found, "off": state.off }),
    }
}

/// With no hardware it is H.264 in software; with hardware, whatever it offers (HEVC first).
/// None of them changes the size or frame rate of the picture, and video keeps every audio track.
/// The extension "same" means the original's, wherever it can hold the result (see `fit`).
fn builtin(profile: &str, kind: &str, hw: Option<&Hardware>) -> (&'static str, String) {
    let level = match profile { "high" => 0, "medium" => 1, _ => 2 };
    let audio = ["256k", "160k", "96k"][level];
    if kind == "audio" {
        return (SAME, format!("-i {{in}} -vn -map_metadata 0 -c:a aac -b:a {audio} {{out}}"));
    }
    let head = "-i {in} -map 0:v:0 -map 0:a? -map 0:s? -map_metadata 0";
    let tail = "-c:a copy -c:s copy {out}";
    let args = match hw {
        None => {
            let (crf, preset) = [(18, "slow"), (22, "medium"), (26, "fast")][level];
            format!("{head} -c:v libx264 -crf {crf} -preset {preset} {tail}")
        }
        Some(h) => {
            let tag = if h.codec == "hevc" { "-tag:v hvc1 " } else { "" };
            let quality = if h.codec == "hevc" { [22, 27, 32][level] } else { [20, 25, 30][level] };
            let enc = &h.encoder;
            match h.api {
                "videotoolbox" => format!("{head} -c:v {enc} -q:v {} {tag}{tail}", [70, 55, 40][level]),
                "nvenc" => format!("{head} -c:v {enc} -rc vbr -cq {quality} -b:v 0 {tag}{tail}"),
                "vaapi" => format!(
                    "-vaapi_device {} {head} -vf \"format=nv12,hwupload\" -c:v {enc} -qp {quality} {tag}{tail}",
                    h.device.as_deref().unwrap_or("/dev/dri/renderD128")),
                _ => format!("{head} -c:v {enc} -global_quality {quality} {tag}{tail}"),
            }
        }
    };
    (SAME, args)
}

const SAME: &str = "same";

/// The new file's extension: the original's where it can hold the new video or audio, else the nearest that can.
pub fn out_ext(input: &str, kind: &str) -> String {
    let e = input.to_ascii_lowercase();
    let keeps: &[&str] = if kind == "video" { &["mp4", "mov", "m4v", "mkv", "mts", "m2ts", "ts", "3gp"] } else { &["m4a", "mp4", "mp3", "aac"] };
    if keeps.contains(&e.as_str()) {
        input.to_string() // as written, capitals and all
    } else if kind == "audio" {
        "m4a".into()
    } else if e == "webm" {
        "mkv".into()
    } else {
        "mov".into()
    }
}

/// A built-in profile adjusted to one file. A profile you wrote yourself is used as written.
fn fit(template: &str, ext: &str, input: &str, kind: &str, level_audio: &str) -> (String, String) {
    if ext != SAME {
        return (ext.to_string(), template.to_string());
    }
    let out = out_ext(input, kind);
    let lower = out.to_ascii_lowercase();
    let mut args = template.to_string();
    if !["mp4", "mov", "m4v"].contains(&lower.as_str()) {
        args = args.replace("-tag:v hvc1 ", "").replace("-c:s copy ", "");
    }
    // a different container may not hold the old audio or subtitles
    if kind == "video" && !out.eq_ignore_ascii_case(input) {
        args = args.replace("-c:a copy", &format!("-c:a aac -b:a {level_audio}")).replace("-c:s copy ", "").replace("-map 0:s? ", "");
    }
    if lower == "mp3" {
        args = args.replace("-c:a aac", "-c:a libmp3lame");
    }
    (out, args)
}

fn audio_rate(profile: &str) -> &'static str {
    match profile { "high" => "256k", "medium" => "160k", _ => "96k" }
}

/// Camera raw that ffmpeg cannot decode, so it is never offered for re-encoding.
pub fn is_raw(name: &[u8]) -> bool {
    let ext = name.rsplit(|&c| c == b'.').next().unwrap_or(b"").to_ascii_lowercase();
    [&b"braw"[..], b"r3d", b"ari", b"crm"].contains(&&ext[..])
}

fn builtin_all(hw: Option<&Hardware>) -> Value {
    let mut out = json!({});
    for profile in PROFILES {
        for kind in ["video", "audio"] {
            let (ext, args) = builtin(profile, kind, hw);
            out[profile][kind] = json!({ "ext": ext, "args": args });
        }
    }
    out
}

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The built-in profiles, as shown in Setup when a box is blank.
pub fn defaults() -> Value {
    builtin_all(hardware().as_ref())
}

/// The profiles in use: what you saved, where a box was left blank the built-in.
pub fn profiles(con: &Connection) -> Result<Value> {
    let saved: Option<String> =
        con.query_row("SELECT value FROM meta WHERE key='profiles'", [], |r| r.get(0)).optional()?;
    let saved: Value = saved.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(json!({}));
    let mut out = defaults();
    for profile in PROFILES {
        for kind in ["video", "audio"] {
            let mine = &saved[profile][kind];
            let args = mine["args"].as_str().map(str::trim).filter(|a| !a.is_empty());
            if let Some(args) = args {
                out[profile][kind]["args"] = args.into();
                if let Some(ext) = mine["ext"].as_str().filter(|e| ext_ok(e)) {
                    out[profile][kind]["ext"] = ext.into();
                }
            }
        }
    }
    Ok(out)
}

/// What is saved, as typed (blank stays blank), for Preferences to show.
pub fn saved(con: &Connection) -> Result<Value> {
    let saved: Option<String> =
        con.query_row("SELECT value FROM meta WHERE key='profiles'", [], |r| r.get(0)).optional()?;
    Ok(saved.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(json!({})))
}

fn ext_ok(e: &str) -> bool {
    !e.is_empty() && e.len() <= 5 && e.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Split a profile into arguments, with quotes for ones that hold spaces. No shell is involved.
pub fn split_args(text: &str) -> Result<Vec<String>> {
    let (mut out, mut cur, mut quote, mut any) = (Vec::new(), String::new(), None::<char>, false);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('"'), '\\') if matches!(chars.peek(), Some('"') | Some('\\')) => cur.push(chars.next().unwrap_or('\\')),
            (Some(_), c) => cur.push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                any = true;
            }
            (None, c) if c.is_whitespace() => {
                if any || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            (None, c) => cur.push(c),
        }
    }
    if quote.is_some() {
        return Err("A quote is not closed".into());
    }
    if any || !cur.is_empty() {
        out.push(cur);
    }
    Ok(out)
}

/// Options that take one value, by name without any stream suffix (`-c:v` is `c`). Anything else is refused.
const VALUE_FLAGS: [&str; 44] = ["rc", "cq", "global_quality", "vaapi_device","c", "codec", "crf", "preset", "b", "maxrate", "minrate", "bufsize", "pix_fmt", "tag", "movflags", "map", "map_metadata",
    "r", "ar", "ac", "profile", "level", "x265-params", "x264-params", "vf", "af", "filter", "g", "bf", "threads", "qp", "q", "tune", "compression_level",
    "sample_fmt", "aspect", "fps_mode", "color_primaries", "color_trc", "colorspace", "color_range", "max_muxing_queue_size", "refs", "keyint_min"];
/// Options with no value.
const SWITCH_FLAGS: [&str; 4] = ["vn", "an", "sn", "dn"];
/// Filters a profile may use. None of these read or write another file.
const FILTERS: [&str; 23] = ["hwupload","scale", "fps", "format", "setsar", "setdar", "setpts", "asetpts", "aresample", "volume", "loudnorm", "crop", "pad", "transpose",
    "hqdn3d", "yadif", "unsharp", "eq", "fade", "afade", "atempo", "pan", "aformat"];

/// Split at top-level commas, leaving quotes and brackets alone: `scale=-2:'min(720,ih)',fps=30`.
fn filters_of(text: &str) -> Vec<&str> {
    let (mut out, mut depth, mut quoted, mut start) = (Vec::new(), 0i32, false, 0);
    for (i, c) in text.char_indices() {
        match c {
            '\'' => quoted = !quoted,
            '(' if !quoted => depth += 1,
            ')' if !quoted => depth -= 1,
            ',' if !quoted && depth == 0 => {
                out.push(&text[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&text[start..]);
    out
}

fn graph_ok(value: &str) -> bool {
    if value.contains(['/', '\\', ';', '[', ']', '@', '\n']) || value.to_lowercase().contains("file") {
        return false;
    }
    filters_of(value).iter().all(|f| FILTERS.contains(&f.split('=').next().unwrap_or("").trim()))
}

fn plain(value: &str, extra: &str) -> bool {
    !value.is_empty() && value.len() <= 200 && value.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.-:+= ".contains(&b) || extra.as_bytes().contains(&b))
}

/// Is this profile text safe to keep? Only known encoding options, each with its one value, then `-i {in}` and `{out}`
/// last. There is no room for a second output file, a log or stats file, or a filter that reads a file.
pub fn check(text: &str) -> Result<()> {
    if text.len() > MOST_TEMPLATE || text.contains(['\0', '\n', '\r']) {
        return Err("A profile is one line of ffmpeg arguments".into());
    }
    let args = split_args(text)?;
    if args.last().map(String::as_str) != Some("{out}") {
        return Err("{out} comes last".into());
    }
    let (mut inputs, mut outs, mut i) = (0, 0, 0);
    while i < args.len() {
        let a = args[i].as_str();
        i += 1;
        match a {
            "-i" => {
                if args.get(i).map(String::as_str) != Some("{in}") {
                    return Err("A profile reads one input, with -i {in}".into());
                }
                inputs += 1;
                i += 1;
            }
            "{out}" => outs += 1,
            "{in}" => return Err("{in} follows -i".into()),
            _ if a.starts_with('-') => {
                let flag = &a[1..];
                let base = flag.split(':').next().unwrap_or("");
                if SWITCH_FLAGS.contains(&flag) {
                    continue;
                }
                if !VALUE_FLAGS.contains(&base) {
                    return Err(format!("{a} is not allowed in a profile").into());
                }
                let value = args.get(i).ok_or_else(|| format!("{a} needs a value"))?;
                i += 1;
                let good = match base {
                    "vf" | "af" => graph_ok(value),
                    "filter" => graph_ok(value),
                    "x265-params" | "x264-params" => {
                        let low = value.to_lowercase();
                        plain(value, ",") && !["csv", "stats", "analysis", "log", "output", "dump", "recon", "qpfile", "scenecut-file"].iter().any(|w| low.contains(w))
                    }
                    "map" => plain(value, "?-") && !value.contains("="),
                    "vaapi_device" => value.strip_prefix("/dev/dri/renderD").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())),
                    "movflags" => value.bytes().all(|b| b.is_ascii_lowercase() || b"+_-".contains(&b)),
                    _ => plain(value, "") && !value.starts_with('-'),
                };
                if !good {
                    return Err(format!("The value for {a} is not allowed").into());
                }
            }
            _ => return Err(format!("Unexpected {a}: every value follows its option").into()),
        }
    }
    if inputs != 1 || outs != 1 {
        return Err("A profile needs -i {in} and {out}, each once".into());
    }
    Ok(())
}

/// Save what you typed. A blank box means "use the built-in".
pub fn save(con: &Connection, input: &Value) -> Result<()> {
    let mut keep = json!({});
    for profile in PROFILES {
        for kind in ["video", "audio"] {
            let args = input[profile][kind]["args"].as_str().unwrap_or("").trim();
            let ext = input[profile][kind]["ext"].as_str().unwrap_or("").trim().trim_start_matches('.');
            if args.is_empty() {
                continue;
            }
            check(args).map_err(|e| format!("{profile} {kind}: {e}"))?;
            if !ext.is_empty() && !ext_ok(ext) {
                return Err(format!("{profile} {kind}: the extension is letters and digits, like mp4").into());
            }
            keep[profile][kind] = json!({ "args": args, "ext": ext });
        }
    }
    con.execute("INSERT OR REPLACE INTO meta VALUES ('profiles', ?1)", [keep.to_string()])?;
    Ok(())
}

/// The command for one file: ffmpeg's arguments, with `{in}` and `{out}` filled and any sample range placed before the input.
pub fn command(template: &str, input: &Path, output: &Path, sample: Option<(f64, f64)>) -> Result<Vec<std::ffi::OsString>> {
    let mut out: Vec<std::ffi::OsString> =
        ["-hide_banner", "-nostdin", "-y", "-v", "error", "-progress", "pipe:1", "-nostats"].iter().map(Into::into).collect();
    for a in split_args(template)? {
        match a.as_str() {
            // the range is an input option, so it goes just before -i
            "-i" => {
                if let Some((start, length)) = sample {
                    out.extend(["-ss".into(), format!("{start:.2}").into(), "-t".into(), format!("{length:.2}").into()]);
                }
                out.push("-i".into());
            }
            "{in}" => out.push(input.as_os_str().into()),
            "{out}" => out.push(output.as_os_str().into()),
            _ => out.push(a.into()),
        }
    }
    // an input beginning with a dash would be read as an option
    Ok(out)
}

/// What a template is for: video if the file has a picture, else audio.
fn kind_of(info: &probe::Info) -> &'static str {
    if info.v_codec.is_some() { "video" } else { "audio" }
}

fn safe_input(path: &Path) -> PathBuf {
    if path.as_os_str().as_bytes().first() == Some(&b'-') { Path::new(".").join(path) } else { path.to_path_buf() }
}

// ---------- tables ----------

pub fn prepare(con: &Connection) -> Result<()> {
    con.execute_batch(
        "CREATE TABLE IF NOT EXISTS reencodes (dst BLOB PRIMARY KEY, src BLOB, profile TEXT, status TEXT NOT NULL DEFAULT 'waiting',
           started REAL, finished REAL, seconds REAL, in_size INTEGER, out_size INTEGER, out BLOB, error TEXT);
         CREATE TABLE IF NOT EXISTS recode_tests (id INTEGER PRIMARY KEY, batch INTEGER, node INTEGER, profile TEXT, file TEXT,
           status TEXT NOT NULL DEFAULT 'waiting', path TEXT, view TEXT, in_size INTEGER, out_size INTEGER, seconds REAL,
           codec TEXT, bit_rate INTEGER, width INTEGER, height INTEGER, error TEXT, created REAL);",
    )?;
    // where the new file goes, and where the original went: the folder names can change later
    for column in ["place", "retired"] {
        if !con.prepare("SELECT 1 FROM pragma_table_info('reencodes') WHERE name=?1")?.exists([column])? {
            con.execute(&format!("ALTER TABLE reencodes ADD COLUMN {column} BLOB"), [])?;
        }
    }
    Ok(())
}

/// The new file goes where the plan sorted it: the waiting path without the re-encode folder.
pub(crate) fn sorted_place(waiting: &[u8], dst: &[u8]) -> Vec<u8> {
    dst.strip_prefix(waiting).and_then(|p| p.strip_prefix(b"/")).unwrap_or(dst).to_vec()
}

// ---------- running ffmpeg ----------

const GO: u8 = 0;
const PAUSE: u8 = 1;
const STOP: u8 = 2;

/// One thing at a time: a sample set, or the queue.
#[derive(Default)]
pub struct Shared {
    want: AtomicU8,
    state: Mutex<Value>,
}

pub struct Encoder {
    db: PathBuf,
    shared: Arc<Shared>,
    handle: Option<std::thread::JoinHandle<()>>,
}

fn kill(child: &Child, signal: libc::c_int) {
    // SAFETY: the pid is our own child's.
    unsafe { libc::kill(child.id() as libc::pid_t, signal) };
}

/// Run ffmpeg to the end, reporting progress as 0..1 of `length` seconds. Returns the last error lines on failure.
fn run_ffmpeg(ffmpeg: &Path, args: &[std::ffi::OsString], length: f64, shared: &Shared, progress: &dyn Fn(f64), mut gov: Option<&mut Governor>) -> std::result::Result<(), String> {
    let mut child = Command::new(ffmpeg)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Could not start ffmpeg: {e}"))?;
    if !gov.as_ref().is_some_and(|g| g.is_full_speed()) {
        // SAFETY: lower priority for our own child, so the NAS stays usable.
        unsafe { libc::setpriority(libc::PRIO_PROCESS, child.id() as libc::id_t, 10) };
    }
    let stdout = child.stdout.take().ok_or("No output")?;
    let mut stderr = child.stderr.take().ok_or("No output")?;
    let errors = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = (&mut stderr).take(20_000).read_to_string(&mut text);
        text
    });
    let (mut paused, mut held) = (false, false); // paused by you; held because the server is struggling
    let (mut looked, mut calm_since) = (Instant::now(), None::<Instant>);
    let reader = std::thread::scope(|scope| {
        let (tx, rx) = std::sync::mpsc::channel::<f64>();
        scope.spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(std::result::Result::ok) {
                if let Some(us) = line.strip_prefix("out_time_us=").or_else(|| line.strip_prefix("out_time_ms=")) {
                    if let Ok(us) = us.trim().parse::<f64>() {
                        let _ = tx.send(us / 1e6);
                    }
                }
            }
        });
        loop {
            match shared.want.load(Ordering::SeqCst) {
                STOP => {
                    if paused || held {
                        kill(&child, libc::SIGCONT);
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("stopped".to_string());
                }
                PAUSE if !paused => {
                    if !held {
                        kill(&child, libc::SIGSTOP);
                    }
                    paused = true;
                }
                GO if paused => {
                    if !held {
                        kill(&child, libc::SIGCONT);
                    }
                    paused = false;
                }
                _ => {}
            }
            // a heavy encode must not starve the NAS: hold it while memory is low or the load is very high
            if let Some(g) = gov.as_deref_mut() {
                if looked.elapsed() >= Duration::from_secs(3) {
                    looked = Instant::now();
                    let (level, why, calm) = g.look();
                    if level == 2 && !held {
                        if !paused {
                            kill(&child, libc::SIGSTOP);
                        }
                        held = true;
                        calm_since = None;
                        locked(&shared.state)["throttle"] = why.into();
                    } else if held {
                        if calm {
                            let since = *calm_since.get_or_insert_with(Instant::now);
                            if since.elapsed() >= Duration::from_secs(10) {
                                if !paused {
                                    kill(&child, libc::SIGCONT);
                                }
                                held = false;
                                locked(&shared.state)["throttle"] = "".into();
                            }
                        } else {
                            calm_since = None;
                        }
                    }
                }
            }
            while let Ok(t) = rx.try_recv() {
                if length > 0.0 {
                    progress((t / length).clamp(0.0, 1.0));
                }
            }
            match child.try_wait() {
                Ok(Some(status)) => return Ok(status.success()),
                Ok(None) => std::thread::sleep(Duration::from_millis(100)),
                Err(e) => return Err(e.to_string()),
            }
        }
    });
    let text = errors.join().unwrap_or_default();
    match reader {
        Ok(true) => Ok(()),
        Ok(false) => Err(text.lines().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join(" ").chars().take(400).collect()),
        Err(e) => Err(e),
    }
}

fn same_length(a: f64, b: f64) -> bool {
    a <= 0.0 || (a - b).abs() <= (a * 0.02).max(1.0)
}

/// The temporary name, and a final name nothing has yet (a second file with the same stem gets a number).
fn final_name(dir: &Path, stem: &OsStr, ext: &str) -> (PathBuf, PathBuf) {
    let named = |before: &str, after: String| OsStr::from_bytes(&[before.as_bytes(), stem.as_bytes(), after.as_bytes()].concat()).to_os_string();
    let mut n = 1;
    let out = loop {
        let name = named("", if n == 1 { format!(".{ext}") } else { format!(" {n}.{ext}") });
        let out = dir.join(name);
        if std::fs::symlink_metadata(&out).is_err() {
            break out;
        }
        n += 1;
    };
    (dir.join(named(".", format!(".encoding.{ext}"))), out)
}

fn same_picture(before: &probe::Info, after: &probe::Info) -> bool {
    // a phone's variable frame rate moves a little when it is encoded again
    let rate = match (before.fps, after.fps) {
        (Some(a), Some(b)) => (a - b).abs() < (a * 0.02).max(0.1),
        _ => true,
    };
    // a portrait phone video is stored sideways with a rotate tag: ffmpeg writes it upright
    let size = (before.width, before.height) == (after.width, after.height) || (before.width, before.height) == (after.height, after.width);
    size && rate
}

/// Move an encoded original to the deleted folder, under its original path.
fn retire(con: &Connection, root: &Path, input: &Path, src: &[u8]) -> Result<Vec<u8>> {
    let place = [&db::folders(con)?.1[..], b"/", src].concat();
    let to = root.join(OsStr::from_bytes(&place));
    if crate::executor::link_above(root, &place).is_some() {
        return Err("the deleted folder is behind a link".into());
    }
    crate::runner::make_folders(to.parent().ok_or("Unsafe path")?)?;
    crate::runner::no_replace(input, &to)?;
    Ok(place)
}

impl Encoder {
    pub fn new(db: &Path) -> Encoder {
        // an encode cut short by a crash or restart goes back in the queue
        if let Ok(con) = db::connect(db) {
            if prepare(&con).is_ok() {
                // the half-written file of an encode that was cut off is not kept
                let waiting = db::recode_folder(&con).unwrap_or_default();
                if let (Ok(root), Ok(mut q)) = (crate::executor::root(&con), con.prepare("SELECT dst,place FROM reencodes WHERE status='running'")) {
                    let rows: Vec<(Vec<u8>, Option<Vec<u8>>)> = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map(|m| m.flatten().collect()).unwrap_or_default();
                    for (dst, place) in rows {
                        let place = place.unwrap_or_else(|| sorted_place(&waiting, &dst));
                        let full = root.join(OsStr::from_bytes(&place));
                        let (Some(dir), Some(stem)) = (full.parent(), full.file_stem()) else { continue };
                        let prefix = [b".", stem.as_bytes(), b".encoding."].concat();
                        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                            if e.file_name().as_bytes().starts_with(&prefix) {
                                let _ = std::fs::remove_file(e.path());
                            }
                        }
                    }
                }
                let _ = con.execute("UPDATE reencodes SET status='waiting' WHERE status='running'", []);
            }
        }
        Encoder { db: db.to_path_buf(), shared: Arc::new(Shared::default()), handle: None }
    }

    pub fn busy(&self) -> bool {
        self.handle.as_ref().is_some_and(|h| !h.is_finished())
    }

    pub fn status(&self) -> Value {
        let mut s = locked(&self.shared.state).clone();
        if !s.is_object() {
            s = json!({});
        }
        s["running"] = self.busy().into();
        s["paused"] = (self.shared.want.load(Ordering::SeqCst) == PAUSE).into();
        s
    }

    pub fn pause(&self, on: bool) {
        if self.busy() {
            self.shared.want.store(if on { PAUSE } else { GO }, Ordering::SeqCst);
        }
    }

    pub fn stop(&self) {
        if self.busy() {
            self.shared.want.store(STOP, Ordering::SeqCst);
        }
    }

    fn spawn(&mut self, label: &str, work: impl FnOnce(&Shared, &Path) -> Result<()> + Send + 'static) -> Result<()> {
        if self.busy() {
            return Err("Something is already encoding".into());
        }
        self.shared.want.store(GO, Ordering::SeqCst);
        *locked(&self.shared.state) = json!({ "label": label, "done": 0, "total": 0, "progress": 0.0, "current": "" });
        let (shared, db) = (self.shared.clone(), self.db.clone());
        self.handle = Some(std::thread::spawn(move || {
            // whatever happens, nothing stays "running" with nothing working on it
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&shared, &db)))
                .unwrap_or_else(|_| Err("The encoder stopped unexpectedly".into()));
            if let Ok(con) = db::connect(&db) {
                let _ = con.execute("UPDATE reencodes SET status='waiting' WHERE status='running'", []);
            }
            let mut s = locked(&shared.state);
            match outcome {
                Ok(()) => s["label"] = "Finished".into(),
                Err(e) if e.to_string() == "stopped" => s["label"] = "Stopped".into(),
                Err(e) => {
                    s["label"] = "Failed".into();
                    s["error"] = e.to_string().into();
                }
            }
        }));
        Ok(())
    }

    /// Encode the files waiting in the re-encode folder. `retry` puts failed ones back in the queue.
    pub fn start_queue(&mut self, root: PathBuf, retry: bool) -> Result<()> {
        let ffmpeg = probe::find("ffmpeg").ok_or("ffmpeg not found")?;
        let ffprobe = probe::find("ffprobe").ok_or("ffprobe not found")?;
        {
            let con = db::connect(&self.db)?;
            prepare(&con)?;
            if retry {
                con.execute("UPDATE reencodes SET status='waiting', error=NULL WHERE status IN ('failed','missing')", [])?;
            }
            let waiting: i64 = con.query_row("SELECT COUNT(*) FROM reencodes WHERE status='waiting'", [], |r| r.get(0))?;
            if waiting == 0 {
                return Err("Nothing is waiting to be re-encoded".into());
            }
        }
        self.spawn("Re-encoding", move |shared, db| {
            let con = db::connect(db)?;
            let mut chosen_profiles = profiles(&con)?;
            let chosen = crate::jobs::settings(&con)?;
            let mut governor = Governor::new(chosen["autopause"].as_bool().unwrap_or(true), Machine::default()).full_speed(chosen["fullspeed"] == true);
            let total: i64 = con.query_row("SELECT COUNT(*) FROM reencodes WHERE status='waiting'", [], |r| r.get(0))?;
            let mut done = 0;
            loop {
                if shared.want.load(Ordering::SeqCst) == STOP {
                    return Err("stopped".into());
                }
                type Next = (Vec<u8>, Option<String>, Vec<u8>, Option<Vec<u8>>);
                let next: Option<Next> = con
                    .query_row("SELECT dst,profile,src,place FROM reencodes WHERE status='waiting' ORDER BY rowid LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                    .optional()?;
                let Some((dst, profile, src, place)) = next else { return Ok(()) };
                // rest or wait while the server is busy; a stop while waiting ends the run
                governor.step(
                    &|| if shared.want.load(Ordering::SeqCst) == STOP { Err("stopped".into()) } else { Ok(()) },
                    &|_, why| locked(&shared.state)["throttle"] = why.into(),
                )?;
                let input = root.join(OsStr::from_bytes(&dst));
                let started = db::now();
                let fail = |status: &str, why: &str| -> Result<()> {
                    con.execute("UPDATE reencodes SET status=?2, error=?3, finished=?4 WHERE dst=?1", params![dst, status, why, db::now()])?;
                    Ok(())
                };
                {
                    let mut s = locked(&shared.state);
                    s["current"] = name(&dst).into();
                    s["progress"] = 0.0.into();
                    s["total"] = total.into();
                    s["done"] = done.into();
                }
                // only an ordinary file inside the scanned folder, never a link
                let ok = std::fs::symlink_metadata(&input).is_ok_and(|m| m.is_file())
                    && std::fs::canonicalize(&input).is_ok_and(|p| p.starts_with(&root))
                    && crate::executor::link_above(&root, &dst).is_none();
                if !ok {
                    fail("missing", "The file is not where Apply put it")?;
                    done += 1;
                    continue;
                }
                let profile = profile.filter(|p| PROFILES.contains(&p.as_str())).unwrap_or_else(|| "medium".into());
                let info = match probe::probe(&ffprobe, &input) {
                    Ok(i) => i,
                    Err(e) => {
                        fail("failed", &format!("ffprobe: {e}"))?;
                        done += 1;
                        continue;
                    }
                };
                let kind = kind_of(&info);
                let spec = &chosen_profiles[&profile][kind];
                let (template, ext) = (spec["args"].as_str().unwrap_or(""), spec["ext"].as_str().unwrap_or(SAME));
                let place = match place {
                    Some(p) => p,
                    None => sorted_place(&db::recode_folder(&con)?, &dst),
                };
                let target = root.join(OsStr::from_bytes(&place));
                let dir = target.parent().unwrap_or(&root).to_path_buf();
                if crate::executor::link_above(&root, &place).is_some() || crate::runner::make_folders(&dir).is_err() {
                    fail("failed", "Could not make the folder for the new file")?;
                    done += 1;
                    continue;
                }
                let stem = target.file_stem().unwrap_or(OsStr::new("file")).to_os_string(); // the bytes as they are
                let old = target.extension().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                let builtin_now = template == defaults()[&profile][kind]["args"].as_str().unwrap_or("");
                // hardware encoders can quietly drop 10-bit or 4:2:2, so those go to software
                let plain_picture = info.bit_depth.unwrap_or(8) <= 8 && info.pix_fmt.as_deref().is_none_or(|p| p.contains("420"));
                let use_soft = builtin_now && hardware().is_some() && kind == "video" && !plain_picture;
                let software = builtin(&profile, kind, None);
                let template = if use_soft { software.1.as_str() } else { template };
                let (ext, template) = fit(template, ext, &old, kind, audio_rate(&profile));
                // the built-in hardware profile, if a hardware encoder fails on this file, gives way to software
                let soft = (builtin_now && !use_soft && hardware().is_some()).then(|| fit(&software.1, software.0, &old, kind, audio_rate(&profile)));
                let (tmp, out) = final_name(&dir, &stem, &ext);
                let _ = std::fs::remove_file(&tmp);
                let in_size = std::fs::metadata(&input).map(|m| m.len() as i64).unwrap_or(0);
                let args = match command(&template, &safe_input(&input), &tmp, None) {
                    Ok(args) => args,
                    Err(e) => {
                        fail("failed", &e.to_string())?;
                        done += 1;
                        continue;
                    }
                };
                con.execute("UPDATE reencodes SET status='running', started=?2, in_size=?3, place=?4, error=NULL WHERE dst=?1", params![dst, started, in_size, place])?;
                let length = info.duration.unwrap_or(0.0);
                let mut result = run_ffmpeg(&ffmpeg, &args, length, shared, &|p| locked(&shared.state)["progress"] = p.into(), Some(&mut governor));
                if let (Err(e), Some((_, sargs))) = (&result, &soft) {
                    if e != "stopped" {
                        let said: String = format!("Failed on {}: {e}", name(&dst)).chars().take(300).collect();
                        let _ = std::fs::remove_file(&tmp);
                        let again = command(sargs, &safe_input(&input), &tmp, None)?;
                        result = run_ffmpeg(&ffmpeg, &again, length, shared, &|p| locked(&shared.state)["progress"] = p.into(), Some(&mut governor));
                        // software managed what the hardware could not: leave the hardware off from now on
                        if result.is_ok() {
                            set_hardware_off(Some(&said));
                        }
                    }
                }
                match result {
                    Err(e) if e == "stopped" => {
                        let _ = std::fs::remove_file(&tmp);
                        con.execute("UPDATE reencodes SET status='waiting' WHERE dst=?1", [&dst])?;
                        return Err("stopped".into());
                    }
                    Err(e) => {
                        let _ = std::fs::remove_file(&tmp);
                        fail("failed", &e)?;
                    }
                    Ok(()) => match probe::probe(&ffprobe, &tmp) {
                        Ok(made) if builtin_now && !same_picture(&info, &made) => {
                            let _ = std::fs::remove_file(&tmp);
                            fail("failed", "The new file's size or frame rate differs from the original")?;
                        }
                        Ok(made) if same_length(length, made.duration.unwrap_or(0.0)) && crate::runner::no_replace(&tmp, &out).is_ok() => {
                            // the new file is in place and reads: only now does the original go to the deleted folder
                            let (gone_to, kept) = match retire(&con, &root, &input, &src) {
                                Ok(to) => (Some(to), None),
                                Err(e) => (None, Some(format!("Original left in the re-encode folder: {e}"))),
                            };
                            let out_size = std::fs::metadata(&out).map(|m| m.len() as i64).unwrap_or(0);
                            con.execute(
                                "UPDATE reencodes SET status='done', finished=?2, seconds=?3, out_size=?4, out=?5, error=?6, retired=?7 WHERE dst=?1",
                                params![dst, db::now(), db::now() - started, out_size, out.strip_prefix(&root).unwrap_or(&out).as_os_str().as_bytes(), kept, gone_to],
                            )?;
                        }
                        Ok(_) => {
                            let _ = std::fs::remove_file(&tmp);
                            fail("failed", if std::fs::symlink_metadata(&out).is_ok() { "A re-encoded file with that name already exists" } else { "The new file is not the same length as the original" })?;
                        }
                        Err(e) => {
                            let _ = std::fs::remove_file(&tmp);
                            fail("failed", &format!("The new file does not read: {e}"))?;
                        }
                    },
                }
                done += 1;
                chosen_profiles = profiles(&con)?; // the built-ins change if the hardware was switched off
            }
        })
    }

    /// Try High, Medium and Low on a short piece from the middle of up to three files.
    pub fn start_test(&mut self, _root: PathBuf, nodes: Vec<i64>, overrides: Value) -> Result<()> {
        let ffmpeg = probe::find("ffmpeg").ok_or("ffmpeg not found")?;
        let ffprobe = probe::find("ffprobe").ok_or("ffprobe not found")?;
        if nodes.is_empty() {
            return Err("Choose a file to test".into());
        }
        let nodes: Vec<i64> = nodes.into_iter().take(MOST_SAMPLES).collect();
        let dir = test_dir(&self.db);
        self.spawn("Testing profiles", move |shared, db| {
            let con = db::connect(db)?;
            prepare(&con)?;
            let mut profiles = profiles(&con)?;
            for profile in PROFILES {
                for kind in ["video", "audio"] {
                    if let Some(args) = overrides[profile][kind]["args"].as_str().map(str::trim).filter(|a| !a.is_empty()) {
                        check(args)?;
                        profiles[profile][kind]["args"] = args.into();
                    }
                }
            }
            clear_old(&con, &dir)?;
            std::fs::create_dir_all(&dir)?;
            let batch = db::now() as i64;
            let total = (nodes.len() * (PROFILES.len() + 1)) as i64;
            let mut done = 0;
            for node in nodes {
                let (input, file) = crate::media::locate(&con, node)?;
                let info = probe::probe(&ffprobe, &input).map_err(|e| format!("{file}: {e}"))?;
                let length = info.duration.unwrap_or(0.0);
                let start = if length > SAMPLE_SECONDS * 2.0 { (length / 2.0 - SAMPLE_SECONDS / 2.0).max(0.0) } else { 0.0 };
                let piece = SAMPLE_SECONDS.min(length.max(1.0));
                let kind = kind_of(&info);
                let jobs: Vec<(&str, String, String)> = std::iter::once(("original", "-i {in} -c copy {out}".to_string(), if kind == "video" { "mp4".into() } else { input.extension().map(|e| e.to_string_lossy().into_owned()).filter(|e| ext_ok(e)).unwrap_or_else(|| "m4a".into()) }))
                    .chain(PROFILES.iter().map(|p| {
                        let spec = &profiles[*p][kind];
                        {
                            let old = input.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
                            let (ext, args) = fit(spec["args"].as_str().unwrap_or(""), spec["ext"].as_str().unwrap_or(SAME), &old, kind, audio_rate(p));
                            (*p, args, ext)
                        }
                    }))
                    .collect();
                for (profile, template, ext) in jobs {
                    if shared.want.load(Ordering::SeqCst) == STOP {
                        return Err("stopped".into());
                    }
                    con.execute(
                        "INSERT INTO recode_tests(batch,node,profile,file,status,created) VALUES (?1,?2,?3,?4,'running',?5)",
                        params![batch, node, profile, file, db::now()],
                    )?;
                    let id = con.last_insert_rowid();
                    {
                        let mut s = locked(&shared.state);
                        s["current"] = format!("{file}: {profile}").into();
                        s["done"] = done.into();
                        s["total"] = total.into();
                        s["progress"] = 0.0.into();
                    }
                    let out = dir.join(format!("{id}.{ext}"));
                    let began = Instant::now();
                    let args = command(&template, &safe_input(&input), &out, Some((start, piece)))?;
                    let result = run_ffmpeg(&ffmpeg, &args, piece, shared, &|p| locked(&shared.state)["progress"] = p.into(), None);
                    let seconds = began.elapsed().as_secs_f64();
                    match result {
                        Err(e) if e == "stopped" => {
                            let _ = std::fs::remove_file(&out);
                            con.execute("DELETE FROM recode_tests WHERE id=?1", [id])?;
                            return Err("stopped".into());
                        }
                        Err(e) => {
                            let _ = std::fs::remove_file(&out);
                            con.execute("UPDATE recode_tests SET status='failed', error=?2 WHERE id=?1", params![id, e])?;
                        }
                        Ok(()) => {
                            let made = probe::probe(&ffprobe, &out).unwrap_or_default();
                            let size = std::fs::metadata(&out).map(|m| m.len() as i64).unwrap_or(0);
                            // a codec a browser may not play gets a small H.264 copy to watch; the numbers stay the real file's
                            let view = if playable(&made) { None } else { watch_copy(&ffmpeg, &out, &dir, id, shared) };
                            con.execute(
                                "UPDATE recode_tests SET status='done', path=?2, view=?3, in_size=?4, out_size=?5, seconds=?6, codec=?7,
                                 bit_rate=?8, width=?9, height=?10 WHERE id=?1",
                                params![id, out.file_name().map(|n| n.to_string_lossy().into_owned()), view,
                                    (info.bit_rate.unwrap_or(0) as f64 / 8.0 * piece) as i64, size, seconds,
                                    made.v_codec.clone().or(made.a_codec.clone()), made.bit_rate, made.width, made.height],
                            )?;
                        }
                    }
                    done += 1;
                }
            }
            Ok(())
        })
    }
}

/// Browsers play H.264, VP9 and AV1 video and the common audio codecs.
fn playable(info: &probe::Info) -> bool {
    let v = info.v_codec.as_deref().is_none_or(|c| ["h264", "vp9", "av1", "vp8"].contains(&c));
    let a = info.a_codec.as_deref().is_none_or(|c| ["aac", "mp3", "opus", "vorbis", "flac", "pcm_s16le", "pcm_s24le", "alac"].contains(&c));
    v && a
}

fn watch_copy(ffmpeg: &Path, source: &Path, dir: &Path, id: i64, shared: &Shared) -> Option<String> {
    let name = format!("{id}.view.mp4");
    let args = command("-i {in} -c:v libx264 -preset veryfast -crf 23 -pix_fmt yuv420p -vf \"scale=-2:'min(720,ih)'\" -c:a aac -b:a 128k {out}", source, &dir.join(&name), None).ok()?;
    run_ffmpeg(ffmpeg, &args, 0.0, shared, &|_| {}, None).ok().map(|()| name)
}

/// Samples live beside their own database, so testing in one never clears another's.
pub fn test_dir(db: &Path) -> PathBuf {
    let mut name = db.file_name().map(|n| n.to_os_string()).unwrap_or_else(|| "database".into());
    name.push(".recode-tests");
    db.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new(".")).join(name)
}

/// Samples older than a day, and the ones of earlier tests, are deleted.
fn clear_old(con: &Connection, dir: &Path) -> Result<()> {
    let _ = std::fs::remove_dir_all(dir);
    con.execute("DELETE FROM recode_tests", [])?;
    Ok(())
}

pub fn clear_tests(con: &Connection, db: &Path) -> Result<()> {
    prepare(con)?;
    clear_old(con, &test_dir(db))
}

/// Delete samples that have sat for a day. Called at start and when asked for.
pub fn expire_tests(con: &Connection, db: &Path) -> Result<()> {
    prepare(con)?;
    let old: bool = con.query_row("SELECT EXISTS(SELECT 1 FROM recode_tests WHERE created<?1)", [db::now() - KEEP_TESTS], |r| r.get(0))?;
    if old {
        clear_old(con, &test_dir(db))?;
    }
    Ok(())
}

/// Samples with links to watch them, grouped by file.
pub fn tests(con: &Connection, key: &[u8; 32]) -> Result<Value> {
    prepare(con)?;
    let mut q = con.prepare(
        "SELECT id,node,profile,file,status,path,view,in_size,out_size,seconds,codec,bit_rate,width,height,error FROM recode_tests ORDER BY node, id",
    )?;
    let rows: Vec<Value> = q
        .query_map([], |r| {
            let id: i64 = r.get(0)?;
            let (path, view): (Option<String>, Option<String>) = (r.get(5)?, r.get(6)?);
            let (in_size, out_size): (Option<i64>, Option<i64>) = (r.get(7)?, r.get(8)?);
            Ok(json!({ "id": id, "node": r.get::<_, i64>(1)?, "profile": r.get::<_, String>(2)?, "file": r.get::<_, String>(3)?,
                "status": r.get::<_, String>(4)?, "url": path.as_ref().map(|_| crate::media::link(key, "t", id)),
                "watch": view.as_ref().or(path.as_ref()).map(|_| crate::media::link(key, "t", id) + if view.is_some() { "&v=1" } else { "" }),
                "converted_for_watching": view.is_some(),
                "in_size": in_size, "out_size": out_size, "seconds": r.get::<_, Option<f64>>(9)?,
                "codec": r.get::<_, Option<String>>(10)?, "bit_rate": r.get::<_, Option<i64>>(11)?,
                "width": r.get::<_, Option<i64>>(12)?, "height": r.get::<_, Option<i64>>(13)?, "error": r.get::<_, Option<String>>(14)?,
                "saved": match (in_size, out_size) { (Some(a), Some(b)) if a > 0 => Some(1.0 - b as f64 / a as f64), _ => None } }))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(json!({ "rows": rows }))
}

/// Marked size by profile, an estimate of the result from measured ratios, and what has really been saved.
/// A ratio is new size over old: from finished encodes if there are any for that profile, else from sample tests.
pub fn space(con: &Connection) -> Result<Value> {
    prepare(con)?;
    let mut out = serde_json::Map::new();
    let (mut marked, mut low, mut high) = (0i64, 0f64, 0f64);
    for p in PROFILES {
        let (files, bytes): (i64, i64) = con.query_row(
            "SELECT COUNT(*),COALESCE(SUM(e.size),0) FROM eff e INDEXED BY eff_rec JOIN nodes n ON n.id=e.id WHERE e.rec=?1 AND e.rec IS NOT NULL AND e.isdir=0 AND n.present=1",
            [p], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let mut ratios: Vec<f64> = con
            .prepare("SELECT out_size*1.0/in_size FROM reencodes WHERE status='done' AND profile=?1 AND in_size>0 AND out_size>0")?
            .query_map([p], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let measured = !ratios.is_empty();
        if !measured {
            ratios = con
                .prepare("SELECT t.out_size*1.0/o.out_size FROM recode_tests t JOIN recode_tests o ON o.node=t.node AND o.batch=t.batch AND o.profile='original'
                          WHERE t.profile=?1 AND t.status='done' AND o.status='done' AND o.out_size>0 AND t.out_size>0")?
                .query_map([p], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
        }
        let (lo, hi) = ratios.iter().fold((f64::MAX, 0f64), |(l, h), &x| (l.min(x), h.max(x)));
        let range = if ratios.is_empty() { Value::Null } else { json!([lo, hi]) };
        if !ratios.is_empty() {
            low += bytes as f64 * lo;
            high += bytes as f64 * hi;
        } else {
            low += bytes as f64;
            high += bytes as f64;
        }
        marked += bytes;
        out.insert(p.into(), json!({ "files": files, "bytes": bytes, "ratio": range, "basis": if measured { "finished" } else if range.is_null() { "none" } else { "samples" },
            "estimate": if range.is_null() { Value::Null } else { json!([(bytes as f64 * lo) as i64, (bytes as f64 * hi) as i64]) } }));
    }
    let (done, old, new): (i64, i64, i64) = con.query_row(
        "SELECT COUNT(*),COALESCE(SUM(in_size),0),COALESCE(SUM(out_size),0) FROM reencodes WHERE status='done'", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    Ok(json!({ "profiles": out, "marked_bytes": marked, "estimate": [low as i64, high as i64],
        "finished": { "files": done, "original": old, "new": new, "saved_if_originals_removed": old - new, "originals_still_kept": old } }))
}

/// The queue: counts by state and a page of files.
pub fn queue(con: &Connection, status: &str, offset: i64) -> Result<Value> {
    prepare(con)?;
    let mut counts = serde_json::Map::new();
    for s in ["waiting", "running", "done", "failed", "missing"] {
        let (n, bytes_in, bytes_out): (i64, i64, i64) = con.query_row(
            "SELECT COUNT(*),COALESCE(SUM(in_size),0),COALESCE(SUM(out_size),0) FROM reencodes WHERE status=?1", [s], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        counts.insert(s.into(), json!([n, bytes_in, bytes_out]));
    }
    let mut q = con.prepare(
        "SELECT dst,profile,status,in_size,out_size,error,out FROM reencodes WHERE (?1='' OR status=?1) ORDER BY rowid LIMIT 100 OFFSET ?2",
    )?;
    let rows: Vec<Value> = q
        .query_map(params![status, offset.max(0)], |r| {
            Ok(json!({ "path": name(&r.get::<_, Vec<u8>>(0)?), "profile": r.get::<_, Option<String>>(1)?, "status": r.get::<_, String>(2)?,
                "in_size": r.get::<_, Option<i64>>(3)?, "out_size": r.get::<_, Option<i64>>(4)?, "error": r.get::<_, Option<String>>(5)?,
                "out": r.get::<_, Option<Vec<u8>>>(6)?.map(|o| name(&o)) }))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(json!({ "counts": counts, "rows": rows }))
}

/// The file behind a test sample, if its id is one we made.
pub fn sample_path(con: &Connection, db: &Path, id: i64, watch: bool) -> Option<(PathBuf, String)> {
    let (path, view): (Option<String>, Option<String>) =
        con.query_row("SELECT path,view FROM recode_tests WHERE id=?1 AND status='done'", [id], |r| Ok((r.get(0)?, r.get(1)?))).optional().ok().flatten()?;
    let file = if watch { view.or(path)? } else { path? };
    if file.contains(['/', '\0']) || file.starts_with('.') {
        return None;
    }
    let full = test_dir(db).join(&file);
    Some((full, file))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hardware_answer_is_kept_for_this_machine_only() {
        let file = std::env::temp_dir().join(format!("sortwhale-hw-{}.json", std::process::id()));
        std::fs::write(&file, json!({ "machine": "this", "codec": "hevc", "api": "vaapi", "off": "Failed on a.mov" }).to_string()).unwrap();
        let kept = recall(&file, "this").unwrap();
        assert_eq!((kept.found.map(|h| h.encoder), kept.off.as_deref()), (Some("hevc_vaapi".to_string()), Some("Failed on a.mov")));
        assert!(recall(&file, "another ffmpeg").is_none());
        std::fs::write(&file, json!({ "machine": "this", "api": null }).to_string()).unwrap();
        assert!(recall(&file, "this").unwrap().found.is_none(), "nothing found is kept too");
        std::fs::remove_file(file).unwrap();
    }

    #[test]
    fn a_turned_phone_video_is_the_same_picture() {
        let info = |width, height, fps| probe::Info { width: Some(width), height: Some(height), fps: Some(fps), ..Default::default() };
        assert!(same_picture(&info(1920, 1080, 29.97), &info(1080, 1920, 30.2)));
        assert!(!same_picture(&info(1920, 1080, 30.0), &info(1280, 720, 30.0)));
        assert!(!same_picture(&info(1920, 1080, 60.0), &info(1920, 1080, 30.0)));
    }

    #[test]
    fn arguments_split_like_a_command_line_without_a_shell() {
        assert_eq!(split_args("-i {in} -vf \"scale=-2:'min(720,ih)'\" {out}").unwrap(), ["-i", "{in}", "-vf", "scale=-2:'min(720,ih)'", "{out}"]);
        assert_eq!(split_args("a   'b c' \"\" d").unwrap(), ["a", "b c", "", "d"]);
        assert!(split_args("a 'b").is_err());
    }

    #[test]
    fn profiles_must_name_the_files_and_stay_in_their_lane() {
        assert!(check("-i {in} -c:v libx265 {out}").is_ok());
        for bad in ["-c:v libx265 {out}", "-i {in} -c:v libx265", "-i {in} {out} -c copy", "-i {in} -i {in} {out}", "-i {in} -y {out}", "-i {in} -f lavfi {out}",
            "-i {in} -c copy /state/catalog.db {out}", "-i {in} -filter_script:v /x {out}", "-i {in} -passlogfile:0 /x {out}", "-i {in} -vstats_file /x {out}",
            "-i {in} -report {out}", "-i {in} -vf movie=/secrets/pw {out}", "-i {in} -vf drawtext=textfile=/x {out}", "-i {in} -vf scale=1:1,movie=a {out}",
            "-i {in} -c:v libx265 -x265-params csv=/state/x {out}", "-i {in} -c:v libx265 -x265-params stats=/x {out}", "-i {in} -attach /x {out}"] {
            assert!(check(bad).is_err(), "{bad}");
        }
        let fake = |codec: &'static str, api: &'static str| Hardware { codec, api, encoder: format!("{codec}_{api}"), device: Some("/dev/dri/renderD128".into()) };
        for hw in [None, Some(fake("hevc", "vaapi")), Some(fake("h264", "nvenc")), Some(fake("hevc", "videotoolbox")), Some(fake("h264", "qsv"))] {
            for profile in PROFILES {
                for kind in ["video", "audio"] {
                    let (_, args) = builtin(profile, kind, hw.as_ref());
                    check(&args).unwrap_or_else(|e| panic!("{profile} {kind} {hw:?}: {e}: {args}"));
                }
            }
        }
    }

    #[test]
    fn a_sample_range_goes_before_the_input() {
        let args = command("-i {in} -c copy {out}", Path::new("/a/in.mov"), Path::new("/b/out.mp4"), Some((12.5, 15.0))).unwrap();
        let text: Vec<String> = args.iter().map(|a| a.to_string_lossy().into_owned()).collect();
        let at = text.iter().position(|a| a == "-ss").unwrap();
        assert_eq!(&text[at..at + 6], ["-ss", "12.50", "-t", "15.00", "-i", "/a/in.mov"]);
    }
}
