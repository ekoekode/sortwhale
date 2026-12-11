//! The web server. On this machine it listens on 127.0.0.1 and needs the launch token. To
//! serve other machines (a container) it insists on a password and HTTPS.
//!
//! hyper speaks HTTP and keeps connections open; everything that decides is here. Strict limits,
//! no chunked request bodies, nothing is read beyond the headers until the sender has been
//! checked, and a refused request ends its connection.
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{IpAddr, SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use hyper::body::{Body, Bytes, Frame, Incoming, SizeHint};
use hyper_util::rt::{TokioIo, TokioTimer};
use rusqlite::Connection;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::ServerConfig;
use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use crate::api::Reader;
use crate::jobs::Job;
use crate::plan::Model;
use crate::runner::Runner;
use crate::{api, claude, db, executor, jobs, media, reencode, writes, Result};

macro_rules! page {
    ($name:literal, $kind:literal) => {
        (concat!("/", $name), $kind, include_str!(concat!("../web/", $name)))
    };
}

const HTML: &str = include_str!("../web/index.html");
const PAGES: [(&str, &str, &str); 12] = [
    page!("style.css", "text/css"),
    page!("core.js", "text/javascript"),
    page!("selection.js", "text/javascript"),
    page!("charts.js", "text/javascript"),
    page!("filters.js", "text/javascript"),
    page!("review.js", "text/javascript"),
    page!("screens.js", "text/javascript"),
    page!("reencode.js", "text/javascript"),
    page!("run.js", "text/javascript"),
    page!("home.js", "text/javascript"),
    page!("tools.js", "text/javascript"),
    page!("app.js", "text/javascript"),
];

/// The page and its files, compressed once.
static ZIPPED: std::sync::LazyLock<HashMap<&'static str, Vec<u8>>> = std::sync::LazyLock::new(|| {
    let zip = |text: &str| {
        let mut out = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        let _ = out.write_all(text.as_bytes());
        out.finish().unwrap_or_default()
    };
    PAGES.iter().map(|p| (p.0, zip(p.2))).chain([("/", zip(HTML))]).collect()
});

/// Changes whenever any file of the page does, so a tab left open through an update reloads.
static BUILD: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    let all: String = PAGES.iter().map(|p| p.2).chain([HTML]).collect();
    blake3::hash(all.as_bytes()).to_hex()[..16].to_string()
});

const HEAD_MOST: usize = 16 * 1024;
const BODY_MOST: usize = 5_000_000;
const UPLOAD_MOST: usize = 250_000_000; // a snapshot sent back
const UPLOAD_PATIENCE: Duration = Duration::from_secs(600);
const PATIENCE: Duration = Duration::from_secs(30); // for a whole request to arrive
const CONNECTIONS: usize = 128;
const KEEP_MOST: usize = 96; // past this many, each connection is closed after its answer
const IDLE: Duration = Duration::from_secs(10); // for the next request's headers to arrive

pub struct Options {
    pub db: PathBuf,
    pub host: IpAddr,
    pub port: u16,
    /// the launch token, for use on this machine; made up if not given
    pub token: Option<String>,
    pub password: Option<String>,
    /// addresses typed into the browser
    pub names: Vec<String>,
    /// certificate and key files
    pub tls: Option<(PathBuf, PathBuf)>,
    /// Claude's own login; None leaves its access switched off
    pub claude_key: Option<String>,
    /// whether Apply may move files; off, the screen only checks
    pub allow_moves: bool,
    /// seconds to wait between moves, for rehearsing on sample data
    pub pace: f64,
}

struct App {
    con: Connection,
    reader: Reader,
    job: Job,
    runner: Runner,
    encoder: reencode::Encoder,
}

#[derive(Default)]
struct Logins {
    sessions: HashMap<String, f64>, // token -> expiry
    failures: Vec<f64>,             // times of wrong passwords
}

struct Server {
    app: OnceLock<Mutex<App>>, // set when the start-up work (backup, tables) is done
    counted: Mutex<Option<(String, Value)>>, // rule counts, until the rules or the index change
    lanes: [Mutex<Option<Lane>>; LANES], // read connections of their own, so reads run side by side
    working: AtomicBool,                 // an index or a run is writing: reads wait their turn then
    stage: Mutex<(usize, String, bool)>, // start-up: step, what it is doing, and whether it failed
    logins: Mutex<Logins>,
    claude_failures: Mutex<Vec<f64>>, // wrong agent keys, apart from the human login
    token: String,
    key: [u8; 32], // signs file links
    password: Option<String>,
    claude_key: Mutex<Option<String>>, // from the flag, or made in the app and kept in a file
    key_from_flag: bool,
    db: Mutex<PathBuf>, // the database in use; changed when you switch
    allow_moves: bool,
    pace: f64,
    allowed: Vec<String>, // Host headers accepted
    tls: Option<Arc<ServerConfig>>,
}

pub struct Running {
    pub address: SocketAddr,
    pub url: String,
    listener: TcpListener,
    server: Arc<Server>,
    started: Mutex<Option<std::thread::JoinHandle<()>>>,
}

fn random<const N: usize>() -> Result<[u8; N]> {
    let mut out = [0; N];
    File::open("/dev/urandom")?.read_exact(&mut out)?;
    Ok(out)
}

fn secret() -> Result<String> {
    Ok(random::<24>()?.iter().map(|b| format!("{b:02x}")).collect())
}

/// Compare without giving away how much matched.
fn same(a: &str, b: &str) -> bool {
    blake3::hash(a.as_bytes()) == blake3::hash(b.as_bytes())
}

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn tls_config(cert: &Path, key: &Path) -> Result<Arc<ServerConfig>> {
    let chain = CertificateDer::pem_file_iter(cert)
        .map_err(|e| format!("Certificate: {e}"))?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|e| format!("Certificate: {e}"))?;
    let key = PrivateKeyDer::from_pem_file(key).map_err(|e| format!("Key: {e}"))?;
    // ring builds for the server without a C toolchain beyond Zig; rustls marks it deprecated only
    // for lacking post-quantum key exchange, which the other provider would add
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(chain, key)?;
    Ok(Arc::new(config))
}

fn key_file(db: &Path) -> PathBuf {
    db.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new(".")).join("agent.key")
}

/// Open a database and everything that works on it.
/// A copy newer than the database is already what a new one would hold, so a restart that changed
/// nothing does not copy the whole file again.
pub(crate) fn backup_is_current(db: &Path) -> bool {
    let Some(prefix) = db.file_name().and_then(|n| n.to_str()).map(|n| format!("{n}.")) else { return false };
    let Ok(changed) = std::fs::metadata(db).and_then(|m| m.modified()) else { return false };
    let folder = db.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix) && e.file_name().to_string_lossy().ends_with(".bak"))
        .filter_map(|e| e.metadata().ok()?.modified().ok())
        .any(|made| made >= changed)
}

const LANES: usize = 3;
/// Requests that only read, and may be answered beside each other.
const SIDE_BY_SIDE: [&str; 39] = ["copies", "summary", "branches", "sides", "stats", "tool_tree", "tool", "tool_media", "tool_moves", "tool_projects", "project_dates", "keeper_rules", "rules_preview", "like_preview", "only_here", "leftovers", "protected", "spare", "folder_sets", "list", "search", "info", "tags", "moves", "years", "media_summary", "recode_list", "projects", "folders",
    "deletions", "duplicates", "diff", "tiers", "pile", "conflicts", "history", "changes", "branch_changes", "compare"];

struct Lane {
    path: PathBuf,
    con: Connection,
    reader: Reader,
}

/// The start-up tasks the page lists, in order.
const START_STEPS: [&str; 8] = ["Back up the database", "Open the index", "Update tables and folder tree", "Count files and sizes", "Read years and media totals", "Check for hardware encoders", "Count files for the rules", "Get ready"];

fn open_app(db: &Path, claude: bool, allow_moves: bool, pace: f64, say: &dyn Fn(usize, &str)) -> Result<App> {
    if db.exists() && !backup_is_current(db) {
        say(0, "Backing up the database");
        jobs::backup(db)?;
    }
    say(1, "Opening the index");
    let con = db::connect(db)?;
    // the folder tree is rebuilt only when a scan or analysis has changed the index since
    let value = |key: &str| con.query_row("SELECT CAST(value AS TEXT) FROM meta WHERE key=?1", [key], |r| r.get::<_, Option<String>>(0)).ok().flatten();
    if value("built").is_none_or(|b| Some(b) != value("generation").or(Some("none".into()))) {
        let files: i64 = con.query_row("SELECT COUNT(*) FROM nodes WHERE present=1", [], |r| r.get(0)).unwrap_or(0);
        say(2, &format!("Rebuilding the folder tree ({} items). Only needed after an index run", files));
    } else if con.query_row("SELECT COUNT(*) FROM sqlite_master WHERE name IN ('nodes_born','eff_rec','nodes_name_size','vd_path','issues_scan')", [], |r| r.get::<_, i64>(0)).unwrap_or(5) < 5 {
        say(2, "Building new lookups, one time only, a few minutes on a big index");
    } else {
        say(2, "Updating the tables");
    }
    Model::new(&con)?; // an index made from the command line
    say(3, "Counting files and sizes");
    let mut job = Job::new(db);
    job.warm(&con)?;
    // the first page load asks for these, and on a big index they take many seconds: they are kept
    // from here, so that request is answered at once
    say(4, "Reading years and media totals");
    let mut reader = Reader::new(db);
    for route in ["years", "media_summary"] {
        let _ = reader.answer(&Model::over(&con), route, &json!({}));
    }
    if claude {
        claude::prepare(&con)?;
    } else {
        claude::remove(db);
    }
    let runner = Runner::new(db, allow_moves, pace)?;
    Ok(App { con, reader, job, runner, encoder: reencode::Encoder::new(db) })
}

/// Prepare everything and bind the port; `Running::serve` then answers.
pub fn start(options: Options) -> Result<Running> {
    let running = begin(options)?;
    running.ready(); // waits: callers that use the server at once need it complete
    Ok(running)
}

/// Binds the port at once and does the start-up work on its own thread, so the page can already
/// say that it is busy instead of the browser finding nothing there.
pub fn start_background(options: Options) -> Result<Running> {
    begin(options)
}

fn begin(options: Options) -> Result<Running> {
    let remote = !options.host.is_loopback();
    let long = options.password.as_ref().is_some_and(|p| p.chars().count() >= 12);
    if remote && (!long || options.tls.is_none() || options.names.is_empty()) {
        return Err("Serving other machines needs a password of 12+ characters, a TLS certificate \
                    and key, and --name for the address you will type"
            .into());
    }
    let token = match options.token {
        Some(t) if t.len() < 16 => return Err("SORTWHALE_TOKEN is too short".into()),
        Some(t) => t,
        None => secret()?,
    };
    if options.claude_key.as_ref().is_some_and(|k| k.len() < 32 || Some(k) == options.password.as_ref()) {
        return Err("Claude's key needs 32+ characters and must not be your password".into());
    }
    // a key made in the app is kept next to the databases, so it lasts across restarts and updates
    let key_from_flag = options.claude_key.is_some();
    let claude_key = options.claude_key.clone().or_else(|| {
        let dir = crate::databases::remembered(&options.db);
        std::fs::read_to_string(key_file(&dir)).ok().map(|k| k.trim().to_string())
            .filter(|k| k.len() >= 32 && Some(k) != options.password.as_ref())
    });
    let has_claude = claude_key.is_some();
    let tls = options.tls.as_ref().map(|(c, k)| tls_config(c, k)).transpose()?;
    // an update starts on the database chosen last time
    let db = crate::databases::remembered(&options.db);
    let listener = TcpListener::bind((options.host, options.port))?;
    let address = listener.local_addr()?;
    let port = address.port();
    let mut allowed = vec![format!("127.0.0.1:{port}"), format!("localhost:{port}")];
    for name in &options.names {
        allowed.push(name.to_lowercase());
        allowed.push(format!("{}:{port}", name.to_lowercase()));
        if name.contains(':') {
            // an IPv6 address is written in brackets in a Host header
            allowed.push(format!("[{}]", name.to_lowercase()));
            allowed.push(format!("[{}]:{port}", name.to_lowercase()));
        }
    }
    let scheme = if tls.is_some() { "https" } else { "http" };
    let url = match (&options.password, options.names.first()) {
        (Some(_), name) => format!("{scheme}://{}:{port}/", name.map_or("127.0.0.1", String::as_str)),
        (None, _) => format!("{scheme}://127.0.0.1:{port}/#{token}"),
    };
    let server = Server {
        app: OnceLock::new(),
        counted: Mutex::new(None),
        lanes: Default::default(),
        working: AtomicBool::new(false),
        stage: Mutex::new((0, "Starting".into(), false)),
        logins: Mutex::default(),
        claude_failures: Mutex::default(),
        token,
        key: random()?,
        password: options.password,
        claude_key: Mutex::new(claude_key),
        key_from_flag,
        db: Mutex::new(db.clone()),
        allow_moves: options.allow_moves,
        pace: options.pace,
        allowed,
        tls,
    };
    let server = Arc::new(server);
    let (work, claude, moves, pace) = (server.clone(), has_claude, options.allow_moves, options.pace);
    let started = std::thread::spawn(move || {
        println!("Preparing the index (the page shows progress)…");
        let say = |n: usize, t: &str| {
            let mut stage = locked(&work.stage);
            (stage.0, stage.1) = (n, t.to_string());
        };
        if let Some(folder) = db.parent() {
            reencode::remember_in(folder);
        }
        match open_app(&db, claude, moves, pace, &say) {
            Ok(app) => {
                // the Setup and Index pages ask for these first; asked here, they are ready when the page is
                say(5, "Looking for hardware encoders");
                let _ = reencode::hardware();
                say(6, "Counting files for the rules (reads every file name)");
                // the path is copied out first: a lock held in the `if let` would still be held inside it
                let path = locked(&work.db).clone();
                if let Ok(con) = db::connect(&path) {
                    if let Ok(rules) = crate::rules::Rules::load(&con) {
                        let _ = work.rule_counts(&rules.json());
                    }
                }
                say(7, "Getting ready");
                let _ = work.app.set(Mutex::new(app));
            }
            Err(e) => {
                eprintln!("Could not open the index: {e}");
                {
                    let mut stage = locked(&work.stage);
                    (stage.1, stage.2) = (format!("Could not open the index: {e}"), true);
                }
            }
        }
    });
    Ok(Running { address, url, listener, server, started: Mutex::new(Some(started)) })
}

impl Running {
    /// Wait for the start-up work.
    pub fn ready(&self) {
        if let Some(t) = locked(&self.started).take() {
            let _ = t.join();
        }
    }

    pub fn serve(self) {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2) // they only move bytes; the work is on the blocking threads
            .max_blocking_threads(CONNECTIONS)
            .enable_all()
            .build()
            .expect("could not start the web server");
        runtime.block_on(async move {
            let listener = match self.listener.set_nonblocking(true).and_then(|()| tokio::net::TcpListener::from_std(self.listener)) {
                Ok(listener) => listener,
                Err(e) => return eprintln!("Could not listen: {e}"),
            };
            let open = Arc::new(AtomicUsize::new(0));
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                };
                if open.fetch_add(1, Ordering::SeqCst) >= CONNECTIONS {
                    open.fetch_sub(1, Ordering::SeqCst);
                    continue; // dropped
                }
                let (server, slot) = (self.server.clone(), Slot(open.clone()));
                tokio::spawn(server.connection(Patient { inner: stream, stuck: None }, slot));
            }
        });
    }
}

struct Slot(Arc<AtomicUsize>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A connection that gives up on a client which stops taking what it is sent, so it cannot hold
/// a place for ever.
struct Patient {
    inner: tokio::net::TcpStream,
    stuck: Option<Pin<Box<tokio::time::Sleep>>>,
}

impl Patient {
    fn wait<T>(&mut self, cx: &mut Context<'_>, got: Poll<std::io::Result<T>>) -> Poll<std::io::Result<T>> {
        if got.is_ready() {
            self.stuck = None;
            return got;
        }
        let timer = self.stuck.get_or_insert_with(|| Box::pin(tokio::time::sleep(PATIENCE)));
        match timer.as_mut().poll(cx) {
            Poll::Ready(()) => Poll::Ready(Err(std::io::ErrorKind::TimedOut.into())),
            Poll::Pending => Poll::Pending,
        }
    }
}

impl AsyncRead for Patient {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buffer: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buffer)
    }
}

impl AsyncWrite for Patient {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, data: &[u8]) -> Poll<std::io::Result<usize>> {
        let got = Pin::new(&mut self.inner).poll_write(cx, data);
        self.wait(cx, got)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        let got = Pin::new(&mut self.inner).poll_flush(cx);
        self.wait(cx, got)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        let got = Pin::new(&mut self.inner).poll_shutdown(cx);
        self.wait(cx, got)
    }
}

struct Request {
    method: String,
    target: String,
    headers: HashMap<String, String>,
    /// not read until whoever sent it has been checked
    body: Option<Incoming>,
    runtime: tokio::runtime::Handle,
    since: Instant,
}

impl Request {
    /// What was sent, or None for a request this server does not take: another form of address,
    /// a body sent in pieces, or two answers to the same question (how requests get smuggled).
    fn from(incoming: hyper::Request<Incoming>) -> Option<Request> {
        let (head, body) = incoming.into_parts();
        let target = head.uri.path_and_query()?.as_str();
        if head.uri.scheme().is_some() || head.uri.authority().is_some() || !target.starts_with('/') {
            return None;
        }
        if head.headers.contains_key("transfer-encoding")
            || ["host", "content-length"].iter().any(|&n| head.headers.get_all(n).iter().count() > 1)
        {
            return None;
        }
        let mut headers = HashMap::new();
        for (name, value) in &head.headers {
            headers.insert(name.as_str().to_string(), std::str::from_utf8(value.as_bytes()).ok()?.trim().to_string());
        }
        Some(Request {
            method: head.method.as_str().to_string(),
            target: target.to_string(),
            headers,
            body: Some(body),
            runtime: tokio::runtime::Handle::current(),
            since: Instant::now(),
        })
    }

    fn header(&self, name: &str) -> &str {
        self.headers.get(name).map_or("", String::as_str)
    }

    fn length(&self) -> Option<usize> {
        match self.header("content-length") {
            "" => Some(0),
            n if n.bytes().all(|b| b.is_ascii_digit()) => n.parse().ok(),
            _ => None,
        }
    }

    /// The body: no more than `most` bytes, all in within `patience` of the request arriving.
    fn body(&mut self, most: usize, patience: Duration) -> Result<Vec<u8>> {
        let length = self.length().filter(|&n| n <= most).ok_or("Request too large")?;
        let mut incoming = self.body.take().ok_or("Request cut short")?;
        let left = patience.saturating_sub(self.since.elapsed());
        let out = self.runtime.block_on(async move {
            tokio::time::timeout(left, async {
                let mut out = Vec::new();
                while let Some(frame) = std::future::poll_fn(|cx| Pin::new(&mut incoming).poll_frame(cx)).await {
                    if let Ok(data) = frame.map_err(|_| ())?.into_data() {
                        if out.len() + data.len() > length {
                            return Err(());
                        }
                        out.extend_from_slice(&data);
                    }
                }
                Ok(out)
            })
            .await
        });
        match out {
            Ok(Ok(out)) if out.len() == length => Ok(out),
            _ => Err("Request cut short".into()),
        }
    }
}

struct Reply {
    code: u16,
    headers: Vec<(&'static str, String)>,
    body: Content,
}

enum Content {
    Bytes(Vec<u8>),
    /// a file, already at the first byte wanted, and how many to send
    File(File, u64),
}

/// A reply's body on its way out. A file is read on a thread of its own as the client takes it.
enum Outgoing {
    Whole(Option<Bytes>),
    Pieces(tokio::sync::mpsc::Receiver<std::io::Result<Bytes>>, u64),
}

impl Outgoing {
    fn from(content: Content) -> Outgoing {
        match content {
            Content::Bytes(b) => Outgoing::Whole((!b.is_empty()).then(|| b.into())),
            Content::File(mut file, length) => {
                let (send, receive) = tokio::sync::mpsc::channel(2);
                std::thread::spawn(move || {
                    let mut left = length;
                    while left > 0 {
                        let mut block = vec![0; (1u64 << 18).min(left) as usize];
                        let piece = match file.read(&mut block) {
                            Ok(0) => Err(std::io::ErrorKind::UnexpectedEof.into()), // it shrank
                            Ok(n) => {
                                block.truncate(n);
                                left -= n as u64;
                                Ok(Bytes::from(block))
                            }
                            Err(e) => Err(e),
                        };
                        let failed = piece.is_err();
                        if send.blocking_send(piece).is_err() || failed {
                            break; // the client left, or the file could not be read
                        }
                    }
                });
                Outgoing::Pieces(receive, length)
            }
        }
    }
}

impl Body for Outgoing {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<std::io::Result<Frame<Bytes>>>> {
        match self.get_mut() {
            Outgoing::Whole(b) => Poll::Ready(b.take().map(|b| Ok(Frame::data(b)))),
            Outgoing::Pieces(receive, left) => receive.poll_recv(cx).map(|piece| {
                piece.map(|p| {
                    p.map(|b| {
                        *left = left.saturating_sub(b.len() as u64);
                        Frame::data(b)
                    })
                })
            }),
        }
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(match self {
            Outgoing::Whole(b) => b.as_ref().map_or(0, |b| b.len() as u64),
            Outgoing::Pieces(_, left) => *left,
        })
    }

    fn is_end_stream(&self) -> bool {
        match self {
            Outgoing::Whole(b) => b.is_none(),
            Outgoing::Pieces(_, left) => *left == 0,
        }
    }
}

impl Server {
    async fn connection(self: Arc<Self>, stream: Patient, slot: Slot) {
        match self.tls.clone() {
            Some(config) => {
                let handshake = tokio_rustls::TlsAcceptor::from(config).accept(stream);
                if let Ok(Ok(secure)) = tokio::time::timeout(IDLE, handshake).await {
                    self.talk(secure, slot).await;
                }
            }
            None => self.talk(stream, slot).await,
        }
    }

    /// One request after another on the same connection, until either side is done with it.
    async fn talk(self: Arc<Self>, stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static, slot: Slot) {
        let open = slot.0.clone();
        let service = hyper::service::service_fn(move |incoming| {
            let (server, crowded) = (self.clone(), open.load(Ordering::SeqCst) > KEEP_MOST);
            async move { Ok::<_, std::convert::Infallible>(server.handle(incoming, crowded).await) }
        });
        let _ = hyper::server::conn::http1::Builder::new()
            .timer(TokioTimer::new())
            .header_read_timeout(IDLE)
            .max_buf_size(HEAD_MOST)
            .max_headers(64)
            .title_case_headers(true)
            .serve_connection(TokioIo::new(stream), service)
            .await;
    }

    async fn handle(self: Arc<Self>, incoming: hyper::Request<Incoming>, crowded: bool) -> hyper::Response<Outgoing> {
        let server = self.clone();
        let reply = match Request::from(incoming) {
            Some(mut request) => tokio::task::spawn_blocking(move || server.respond(&mut request)).await.ok(),
            None => None,
        };
        let reply = reply.unwrap_or_else(|| self.reply(400, "text/plain", b""));
        let mut out = hyper::Response::builder().status(reply.code);
        let cached = reply.headers.iter().any(|h| h.0 == "Cache-Control");
        for (name, value) in reply.headers {
            out = out.header(name, value);
        }
        if self.tls.is_some() {
            out = out.header("Strict-Transport-Security", "max-age=31536000");
        }
        if !cached {
            out = out.header("Cache-Control", "no-store"); // nothing about your files is left in a browser's cache
        }
        out = out.header("X-Content-Type-Options", "nosniff").header("Referrer-Policy", "no-referrer");
        // what was refused may have more behind it that must not be read as the next request
        if crowded || reply.code >= 400 {
            out = out.header("Connection", "close");
        }
        out.body(Outgoing::from(reply.body)).unwrap_or_else(|_| hyper::Response::new(Outgoing::Whole(None)))
    }

    fn reply(&self, code: u16, kind: &str, body: &[u8]) -> Reply {
        let policy = "default-src 'self'; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'; \
                      base-uri 'none'; form-action 'self'";
        let headers = vec![
            ("Content-Type", format!("{kind}; charset=utf-8")),
            ("Content-Security-Policy", policy.to_string()),
            ("X-Build", BUILD.clone()),
        ];
        Reply { code, headers, body: Content::Bytes(body.to_vec()) }
    }

    /// The page's own files hold nothing of yours, so a browser may keep them: it asks each time
    /// whether its copy is still this build, and gets a short "yes" or the new one.
    fn page(&self, request: &Request, path: &str, kind: &str, content: &str) -> Reply {
        let tag = format!("W/\"{}\"", *BUILD);
        let same = request.header("if-none-match") == tag;
        let zipped = ZIPPED.get(path).filter(|_| request.header("accept-encoding").contains("gzip"));
        let body: &[u8] = match (same, zipped) {
            (true, _) => b"",
            (false, Some(small)) => small,
            (false, None) => content.as_bytes(),
        };
        let policy = "default-src 'self'; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'; \
                      base-uri 'none'; form-action 'self'";
        let mut headers = vec![
            ("Content-Type", format!("{kind}; charset=utf-8")),
            ("Content-Security-Policy", policy.to_string()),
            ("X-Build", BUILD.clone()),
            ("Cache-Control", "no-cache".to_string()),
            ("ETag", tag),
            ("Vary", "Accept-Encoding".to_string()),
        ];
        if !same && zipped.is_some() {
            headers.push(("Content-Encoding", "gzip".to_string()));
        }
        Reply { code: if same { 304 } else { 200 }, headers, body: Content::Bytes(body.to_vec()) }
    }

    /// An answer the page may hold in memory, or (`same`) word that the one it holds still stands.
    fn versioned(&self, body: &[u8], version: &Option<String>, same: bool) -> Reply {
        let mut headers = vec![
            ("Content-Type", "application/json; charset=utf-8".to_string()),
            ("X-Build", BUILD.clone()),
            ("X-Version", version.clone().unwrap_or_default()),
        ];
        if same {
            headers.push(("X-Same", "1".to_string()));
        }
        Reply { code: 200, headers, body: Content::Bytes(body.to_vec()) }
    }

    fn json(&self, code: u16, value: &Value) -> Reply {
        self.reply(code, "application/json", value.to_string().as_bytes())
    }

    fn respond(&self, request: &mut Request) -> Reply {
        // Rejecting other host names blocks DNS rebinding.
        let known = self.allowed.contains(&request.header("host").to_lowercase());
        let target = request.target.clone();
        let (path, query) = target.split_once('?').unwrap_or((&target, ""));
        match request.method.as_str() {
            "GET" if known && path.starts_with("/download/") => {
                let made = claude::take_index_by_link(&locked(&self.db).clone(), &path[10..]);
                match made {
                    Ok((file, length)) => Reply { code: 200, headers: vec![("Content-Type", "application/gzip".into()),
                        ("Content-Disposition", "attachment; filename=\"sortwhale.db.gz\"".into())], body: Content::File(file, length) },
                    Err(e) => self.json(404, &json!({ "error": e.to_string() })),
                }
            }
            "GET" if known && path.starts_with("/file/") => {
                self.file(request, &path[6..], query)
            }
            "GET" => {
                let page = if path == "/" && query.is_empty() {
                    Some(("text/html", HTML))
                } else {
                    PAGES.iter().find(|p| p.0 == target).map(|p| (p.1, p.2))
                };
                match page.filter(|_| known) {
                    Some((kind, content)) => self.page(request, &target, kind, content),
                    None => self.reply(404, "text/plain", b""),
                }
            }
            "POST" if path == "/mcp" => self.mcp(request),
            "POST" => {
                let route = path.strip_prefix("/api/").unwrap_or("").to_string();
                if let Some(route) = route.strip_prefix("claude/") {
                    let query = query.to_string();
                    return self.claude(request, route, &query);
                }
                if known && route == "login" {
                    return self.login(request);
                }
                let given = request.header("x-token").to_string();
                if !known || !self.authorized(&given) {
                    let code = if self.password.is_some() { 401 } else { 403 };
                    return self.json(code, &json!({ "error": "Not authorized" }));
                }
                if route == "logout" {
                    locked(&self.logins).sessions.remove(&given);
                    return self.json(200, &json!({}));
                }
                if route == "export" {
                    let made = request.body(BODY_MOST, PATIENCE).and_then(|b| {
                        let args: Value = serde_json::from_slice(&b)?;
                        self.snapshot(args["plan"].as_str().unwrap_or(""))
                    });
                    return match made {
                        Ok(file) => self.reply(200, "application/gzip", &file),
                        Err(e) => self.json(400, &json!({ "error": e.to_string() })),
                    };
                }
                if route == "import" {
                    let query = query.to_string();
                    let made = request.body(UPLOAD_MOST, UPLOAD_PATIENCE).and_then(|b| self.upload(&b, &query));
                    return match made {
                        Ok(out) => self.json(200, &out),
                        Err(e) => self.json(400, &json!({ "error": e.to_string() })),
                    };
                }
                let args = request.body(BODY_MOST, PATIENCE).and_then(|b| {
                    Ok(if b.is_empty() { json!({}) } else { serde_json::from_slice(&b)? })
                });
                // read before answering: a write in between only means the page asks again
                // never for a request that changes something (a branch action): it must always run
                let reading = args.as_ref().is_ok_and(|a| !writes::changes(&route, a));
                let version = self.app.get().filter(|_| reading).and_then(|_| api::version(&locked(&self.db), &route));
                if version.is_some() && version.as_deref() == Some(request.header("x-have")) {
                    return self.versioned(b"{}", &version, true);
                }
                let answer = args.and_then(|args| self.api(&route, &args));
                match answer {
                    Ok(out) if version.is_some() => self.versioned(out.to_string().as_bytes(), &version, false),
                    Ok(out) => self.json(200, &out),
                    Err(e) => match e.downcast_ref::<crate::clash::Clash>() {
                        // nothing was saved: the page asks what to do and sends it again
                        Some(c) => self.json(409, &json!({ "error": c.to_string(), "clash": { "count": c.count, "paths": c.paths,
                            "renames": c.renames, "rename": c.can_rename, "skip": c.can_skip } })),
                        None => self.json(400, &json!({ "error": e.to_string() })),
                    },
                }
            }
            _ => self.reply(404, "text/plain", b""),
        }
    }

    fn authorized(&self, given: &str) -> bool {
        match self.password {
            None => same(given, &self.token),
            Some(_) => locked(&self.logins).sessions.get(given).is_some_and(|&until| until > db::now()),
        }
    }

    /// The whole structure of one plan or branch, or of the files as they are, as gzipped CSV.
    fn snapshot(&self, plan: &str) -> Result<Vec<u8>> {
        let app = self.app()?;
        if app.job.running() || app.runner.busy() || app.encoder.busy() {
            return Err("Wait for the indexing or the run to finish".into());
        }
        crate::snapshot::export(&Model::over(&app.con), plan)
    }

    /// A snapshot sent back, as a new branch. `query` is name=…&plan=…
    fn upload(&self, file: &[u8], query: &str) -> Result<Value> {
        let part = |key: &str| {
            query.split('&').find_map(|p| p.strip_prefix(key)?.strip_prefix('=')).map_or(String::new(), crate::projects::unquote)
        };
        let mut app = self.app()?;
        if app.job.running() || app.runner.busy() || app.encoder.busy() {
            return Err("Wait for the indexing or the run to finish".into());
        }
        app.reader.forget();
        let _choice = crate::clash::choose(""); // two files may not be planned for one place
        crate::snapshot::import(&Model::over(&app.con), file, &part("name"), &part("plan"))
    }

    /// Claude's requests carry its own key, which opens nothing else.
    fn claude(&self, request: &mut Request, route: &str, query: &str) -> Reply {
        let given = request.header("x-claude-key").to_string();
        if let Some(refused) = self.agent_refused(request, &given) {
            return refused;
        }
        self.claude_routes(request, route, query)
    }

    /// Why an agent request is turned away, or None when its key is right.
    fn agent_refused(&self, request: &Request, given: &str) -> Option<Reply> {
        let known = self.allowed.contains(&request.header("host").to_lowercase());
        let right = locked(&self.claude_key).as_ref().is_some_and(|k| same(given, k));
        if !known || !right {
            let now = db::now();
            let blocked = {
                let mut failures = locked(&self.claude_failures);
                failures.retain(|t| now - t < 300.0);
                // once locked out, further tries are not counted: the wait ends
                let full = failures.len() >= 20;
                if !full {
                    failures.push(now);
                }
                full
            };
            if blocked {
                return Some(self.json(429, &json!({ "error": "Too many tries. Wait five minutes." })));
            }
            std::thread::sleep(Duration::from_secs(1));
            return Some(self.json(403, &json!({ "error": "Not authorized" })));
        }
        None
    }

    fn claude_routes(&self, request: &mut Request, route: &str, query: &str) -> Reply {
        if route == "snapshot" {
            let made = request.body(100_000, PATIENCE).and_then(|b| {
                let a: Value = serde_json::from_slice(&b)?;
                self.snapshot(a["plan"].as_str().unwrap_or(""))
            });
            return match made {
                Ok(file) => self.reply(200, "application/gzip", &file),
                Err(e) => self.json(400, &json!({ "error": e.to_string() })),
            };
        }
        // the copy of the index itself is built in the background, so nothing waits on it
        if route == "database_build" {
            let _ = request.body(100_000, PATIENCE);
            return self.json(200, &claude::start_index_export(&locked(&self.db).clone()));
        }
        if route == "database_status" {
            let _ = request.body(100_000, PATIENCE);
            return self.json(200, &claude::index_export_status(&locked(&self.db).clone()));
        }
        if route == "database" {
            let made = request.body(100_000, PATIENCE).and_then(|b| {
                let args: Value = if b.is_empty() { json!({}) } else { serde_json::from_slice(&b)? };
                if args["format"] == "index" {
                    return claude::take_index_export(&locked(&self.db).clone());
                }
                let app = self.app()?;
                if app.job.running() || app.runner.busy() || app.encoder.busy() {
                    return Err("Wait for the indexing or the run to finish".into());
                }
                claude::export(&Model::over(&app.con), &locked(&self.db).clone())
            });
            return match made {
                Ok((file, length)) => Reply { code: 200, headers: vec![("Content-Type", "application/gzip".into())], body: Content::File(file, length) },
                Err(e) => self.json(400, &json!({ "error": e.to_string() })),
            };
        }
        if route == "upload" {
            return match request.body(UPLOAD_MOST, UPLOAD_PATIENCE).and_then(|b| self.upload(&b, query)) {
                Ok(out) => self.json(200, &out),
                Err(e) => self.json(400, &json!({ "error": e.to_string() })),
            };
        }
        let answer = request.body(100_000, PATIENCE).and_then(|b| self.agent_answer(route, &serde_json::from_slice(&b)?));
        match answer {
            Ok(out) => self.json(200, &out),
            Err(e) => self.json(400, &json!({ "error": e.to_string() })),
        }
    }

    /// MCP over HTTP: the agent key as a bearer token, JSON in and out. Only the tools that need no file
    /// on the agent's computer; saving a snapshot or the database still goes through the program.
    fn mcp(&self, request: &mut Request) -> Reply {
        let given = request.header("authorization").strip_prefix("Bearer ").unwrap_or("").trim().to_string();
        if let Some(refused) = self.agent_refused(request, &given) {
            return refused;
        }
        let message: Value = match request.body(1_000_000, PATIENCE).and_then(|b| Ok(serde_json::from_slice(&b)?)) {
            Ok(m) => m,
            Err(e) => return self.json(400, &json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": e.to_string() } })),
        };
        let Some(id) = message.get("id").cloned() else {
            return self.reply(202, "text/plain", b""); // a notification: nothing to answer
        };
        let params = &message["params"];
        let result = match message["method"].as_str().unwrap_or("") {
            "initialize" => json!({
                "protocolVersion": params["protocolVersion"].as_str().unwrap_or("2025-06-18"),
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "sortwhale", "version": env!("CARGO_PKG_VERSION") },
            }),
            "tools/list" => json!({ "tools": crate::bridge::server_tools() }),
            "ping" => json!({}),
            "tools/call" => {
                let tool = params["name"].as_str().unwrap_or("");
                let args = if params["arguments"].is_object() { params["arguments"].clone() } else { json!({}) };
                let named = crate::bridge::server_tools().as_array().is_some_and(|t| t.iter().any(|x| x["name"] == tool));
                let host = request.header("host").to_string();
                let outcome = if tool == "database" { self.database_link(&host) } else if named { self.agent_answer(tool, &args) } else {
                    Err("Not available over /mcp. Use the sortwhale program for snapshot, database and upload".into())
                };
                match outcome {
                    Ok(out) => json!({ "content": [{ "type": "text", "text": out.to_string() }] }),
                    Err(e) => json!({ "content": [{ "type": "text", "text": format!("Error: {e}") }], "isError": true }),
                }
            }
            _ => return self.json(200, &json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "Method not found" } })),
        };
        self.json(200, &json!({ "jsonrpc": "2.0", "id": id, "result": result }))
    }

    /// The `database` tool over /mcp: start building, report progress, then give a one-time address.
    fn database_link(&self, host: &str) -> Result<Value> {
        let db = locked(&self.db).clone();
        {
            let app = self.app()?;
            if app.job.running() || app.runner.busy() || app.encoder.busy() {
                return Err("Wait for the indexing or the run to finish".into());
            }
        }
        let mut status = claude::index_export_status(&db);
        if status["state"] == "idle" || status["state"] == "failed" {
            status = claude::start_index_export(&db);
        }
        if status["state"] == "ready" {
            if let Some(token) = claude::index_export_link(&db, secret()?) {
                let scheme = if self.tls.is_some() { "https" } else { "http" };
                let url = format!("{scheme}://{host}/download/{token}");
                return Ok(json!({ "state": "ready", "size": status["size"], "url": url,
                    "curl": format!("curl -fL -o sortwhale.db.gz '{url}' && gunzip sortwhale.db.gz"),
                    "note": "Works once, for 15 minutes. If the server's certificate is self-signed, add --cacert or -k to curl." }));
            }
        }
        Ok(status)
    }

    /// What the agent's read and change requests do, whether they came by the bridge or by /mcp.
    fn agent_answer(&self, route: &str, a: &Value) -> Result<Value> {
            if route == "query" {
                {
                    let app = self.app()?;
                    if app.job.running() {
                        return Err("Indexing is running".into());
                    }
                    claude::refresh(&Model::over(&app.con), &locked(&self.db))?;
                }
                // runs without the lock, so a slow query does not hold up the page
                let path = locked(&self.db).clone();
                return claude::query(&path, a["sql"].as_str().ok_or("query needs sql")?);
            }
            if route == "app" {
                // the app's own read requests, with its caching: names, hashes, duplicates, projects,
                // suggestions, branches. Never previews or file contents.
                let name = a["route"].as_str().unwrap_or("");
                if !claude::READ.contains(&name) {
                    return Err(format!("Unknown request. Use one of: {}", claude::READ.join(", ")).into());
                }
                let mut app = self.app()?;
                let args = if a["args"].is_object() { a["args"].clone() } else { json!({}) };
                if name == "index" {
                    let App { con, job, .. } = &mut *app;
                    return job.request(con, "index", &args);
                }
                if app.job.running() {
                    return Err("Indexing is running".into());
                }
                let App { con, reader, .. } = &mut *app;
                return reader.answer(&Model::over(con), name, &args);
            }
            let mut app = self.app()?;
            if app.job.running() {
                return Err("Indexing is running".into());
            }
            app.reader.forget(); // Claude's answers can change decisions
            if app.runner.busy() && route == "change" {
                return Err("A run is in progress".into());
            }
            let _choice = crate::clash::choose(""); // the agent is told what clashes, and nothing is saved
            claude::answer(&locked(&self.db).clone(), &Model::over(&app.con), route, a)
    }

    fn login(&self, request: &mut Request) -> Reply {
        let now = db::now();
        {
            let mut logins = locked(&self.logins);
            logins.failures.retain(|t| now - t < 300.0);
            if logins.failures.len() >= 10 {
                drop(logins);
                return self.json(429, &json!({ "error": "Too many tries. Wait five minutes." }));
            }
            logins.failures.push(now); // counted before checking, so tries cannot race past the limit
        }
        let given = request.body(2000, PATIENCE)
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .and_then(|v| v["password"].as_str().map(String::from))
            .unwrap_or_default();
        let right = self.password.as_ref().is_some_and(|p| same(&given, p));
        let token = if right { secret().ok() } else { None };
        let Some(token) = token else {
            std::thread::sleep(Duration::from_secs(1));
            return self.json(403, &json!({ "error": "Wrong password" }));
        };
        {
            let mut logins = locked(&self.logins);
            if let Some(at) = logins.failures.iter().position(|&t| t == now) {
                logins.failures.remove(at); // it was right
            }
            logins.sessions.retain(|_, until| *until > now);
            logins.sessions.insert(token.clone(), now + 12.0 * 3600.0);
        }
        self.json(200, &json!({ "token": token }))
    }

    /// A step that cannot be undone asks again: your password, or on this machine alone (no
    /// password) the word given typed back. Wrong tries count toward the same limit as sign-in.
    fn confirm(&self, a: &Value, word: &str) -> Result<()> {
        match &self.password {
            Some(password) => {
                let now = db::now();
                {
                    let mut logins = locked(&self.logins);
                    logins.failures.retain(|t| now - t < 300.0);
                    if logins.failures.len() >= 10 {
                        return Err("Too many tries. Wait five minutes.".into());
                    }
                    logins.failures.push(now);
                }
                if !same(a["password"].as_str().unwrap_or(""), password) {
                    std::thread::sleep(Duration::from_secs(1));
                    return Err("Wrong password".into());
                }
                let mut logins = locked(&self.logins);
                if let Some(at) = logins.failures.iter().position(|&t| t == now) {
                    logins.failures.remove(at);
                }
                Ok(())
            }
            None if a["confirm"].as_str() == Some(word) => Ok(()),
            None => Err(format!("Type {word} to confirm").into()),
        }
    }

    /// The key an agent uses: made here, shown to you, kept in a file next to the databases.
    fn agent(&self, route: &str, a: &Value) -> Result<Value> {
        let db = locked(&self.db).clone();
        let file = key_file(&db);
        let busy = {
            let app = self.app()?;
            app.job.running() || app.runner.busy() || app.encoder.busy()
        };
        match route {
            "agent_status" => {}
            "agent_enable" | "agent_regenerate" => {
                if self.key_from_flag {
                    return Err("The key is set by the server's start command".into());
                }
                if busy {
                    return Err("Pause or stop indexing and runs first".into());
                }
                let have = locked(&self.claude_key).is_some();
                if route == "agent_regenerate" {
                    self.confirm(a, "regenerate")?;
                } else if have {
                    return Err("Already on".into());
                }
                let key = secret()?.chars().chain(secret()?.chars()).collect::<String>(); // 96 hex characters
                let key = match &self.password {
                    Some(p) if *p == key => return Err("Try again".into()),
                    _ => key,
                };
                {
                    // owner-only before the key goes in
                    use std::os::unix::fs::OpenOptionsExt;
                    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&file)?;
                    f.write_all(key.as_bytes())?;
                }
                claude::prepare(&self.app()?.con)?;
                *locked(&self.claude_key) = Some(key);
            }
            "agent_disable" => {
                if self.key_from_flag {
                    return Err("The key is set by the server's start command".into());
                }
                if busy {
                    return Err("Pause or stop indexing and runs first".into());
                }
                self.confirm(a, "disable")?;
                let _ = std::fs::remove_file(&file);
                claude::remove(&db);
                *locked(&self.claude_key) = None;
            }
            "agent_key" => {} // handled below: only an authorised page can ask
            _ => return Err("Unknown request".into()),
        }
        let key = locked(&self.claude_key).clone();
        let mut out = json!({ "enabled": key.is_some(), "flag": self.key_from_flag, "password": self.password.is_some() });
        if route == "agent_key" || route == "agent_enable" || route == "agent_regenerate" {
            // shown only where you asked for it; a key set by the start command is never shown
            if !self.key_from_flag {
                out["key"] = key.into();
            }
        }
        Ok(out)
    }

    /// The list of databases, switching between them, new ones and deleting.
    /// Profiles, sample tests and the queue of files to re-encode.
    fn reencode(&self, route: &str, a: &Value) -> Result<Value> {
        // testing takes a while, so it runs without holding up the page
        if route == "recode_hardware" {
            let action = a["action"].as_str().unwrap_or("");
            if !action.is_empty() && self.app()?.encoder.busy() {
                return Err("Wait for the encoding to finish".into());
            }
            match action {
                "test" => reencode::test_hardware(),
                "off" => reencode::set_hardware_off(Some("Turned off by you")),
                "on" => reencode::set_hardware_off(None),
                _ => {}
            }
            return Ok(reencode::encoder_info());
        }
        let db = locked(&self.db).clone();
        let mut app = self.app()?;
        let App { con, job, runner, encoder, .. } = &mut *app;
        let tools = json!({ "ffmpeg": crate::probe::find("ffmpeg").is_some() && crate::probe::find("ffprobe").is_some(), "moves": self.allow_moves });
        let with = |mut v: Value, tools: &Value| { v["tools"] = tools.clone(); v };
        match route {
            "recode_profiles" => Ok(with(json!({ "encoder": reencode::encoder_info(), "defaults": reencode::defaults(), "saved": reencode::saved(con)?, "profiles": reencode::profiles(con)? }), &tools)),
            "recode_profiles_save" => {
                if encoder.busy() {
                    return Err("Wait for the encoding to finish".into());
                }
                reencode::save(con, &a["profiles"])?;
                Ok(with(json!({ "saved": reencode::saved(con)?, "profiles": reencode::profiles(con)? }), &tools))
            }
            "recode_test" => {
                if job.running() {
                    return Err("Indexing is running".into());
                }
                let ids: Vec<i64> = a["ids"].as_array().into_iter().flatten().filter_map(Value::as_i64).collect();
                encoder.start_test(executor::root(con)?, ids, a["profiles"].clone())?;
                Ok(json!({ "started": true }))
            }
            "recode_test_status" => {
                reencode::expire_tests(con, &db)?;
                Ok(with(json!({ "state": encoder.status(), "tests": reencode::tests(con, &self.key)? }), &tools))
            }
            "recode_test_clear" => {
                if encoder.busy() {
                    return Err("Wait for the encoding to finish".into());
                }
                reencode::clear_tests(con, &db)?;
                Ok(json!({ "cleared": true }))
            }
            "recode_space" => Ok(reencode::space(con)?),
            "recode_queue" => Ok(with(json!({ "state": encoder.status(), "queue": reencode::queue(con, a["status"].as_str().unwrap_or(""), a["offset"].as_i64().unwrap_or(0))? }), &tools)),
            "recode_run" => {
                match a["action"].as_str().unwrap_or("") {
                    "start" | "retry" => {
                        if !self.allow_moves {
                            return Err("Encoding writes new files next to the originals. Start the server with --allow-moves to allow it.".into());
                        }
                        if job.running() || runner.busy() || encoder.busy() {
                            return Err("Wait for indexing and Apply to finish".into());
                        }
                        encoder.start_queue(executor::root(con)?, a["action"] == "retry")?;
                    }
                    "pause" => encoder.pause(true),
                    "resume" => encoder.pause(false),
                    "stop" => encoder.stop(),
                    _ => return Err("Unknown action".into()),
                }
                Ok(json!({ "state": encoder.status() }))
            }
            _ => Err("Unknown request".into()),
        }
    }

    fn databases(&self, route: &str, a: &Value) -> Result<Value> {
        let current = locked(&self.db).clone();
        let file = a["file"].as_str().unwrap_or("");
        let switch = |path: PathBuf| -> Result<()> {
            let mut app = self.app()?;
            if app.job.running() || app.runner.busy() || app.encoder.busy() {
                return Err("Pause or stop indexing and runs before switching".into());
            }
            let fresh = open_app(&path, locked(&self.claude_key).is_some(), self.allow_moves, self.pace, &|_, _| {})?;
            *app = fresh;
            crate::databases::remember(&path)?;
            *locked(&self.db) = path;
            Ok(())
        };
        let mut note = Value::Null;
        match route {
            "db_list" => {}
            "db_activate" => {
                let path = current.with_file_name(file);
                if !crate::databases::list(&current)?.iter().any(|e| e["file"] == file) {
                    return Err("No such database".into());
                }
                switch(path)?;
            }
            "db_new" => {
                let (path, existed) = crate::databases::create(&current, a["folder"].as_str().unwrap_or(""))?;
                if existed {
                    note = "There was already a database for that folder. It is active now.".into();
                }
                switch(path)?;
            }
            "db_delete" => {
                let name = file.trim_end_matches(".db");
                self.confirm(a, name)?;
                let app = self.app()?;
                if app.job.running() || app.runner.busy() || app.encoder.busy() {
                    return Err("Pause or stop indexing and runs first".into());
                }
                crate::databases::delete(&current, file)?;
            }
            _ => return Err("Unknown request".into()),
        }
        let current = locked(&self.db).clone();
        let busy = {
            let app = self.app()?;
            app.job.running() || app.runner.busy() || app.encoder.busy()
        };
        Ok(json!({ "databases": crate::databases::list(&current)?, "busy": busy, "note": note,
            "password": self.password.is_some() }))
    }

    /// The dry run walks the disk, which can take a while. Only the database work holds the lock, so
    /// the page, previews and progress stay responsive meanwhile.
    fn dry_run(&self, a: &Value) -> Result<Value> {
        let _ = a;
        let (moves, mut problems, skipped) = {
            let app = self.app()?;
            if app.job.running() {
                return Err("Indexing is running".into());
            }
            executor::planned(&Model::over(&app.con))?
        };
        if problems.is_empty() {
            let path = locked(&self.db).clone();
            let con = db::connect(&path)?;
            problems = executor::check(&con, &moves)?;
        }
        let app = self.app()?;
        let mut out = executor::summary(&Model::over(&app.con), &moves, &problems)?;
        out["skipped"] = executor::skips_shown(&skipped);
        Ok(out)
    }

    /// The app, or an error while start-up is still going on.
    fn app(&self) -> Result<MutexGuard<'_, App>> {
        match self.app.get() {
            Some(app) => Ok(locked(app)),
            None => Err(locked(&self.stage).1.clone().into()),
        }
    }

    fn api(&self, route: &str, a: &Value) -> Result<Value> {
        let began = Instant::now();
        let _choice = crate::clash::choose(a["on_clash"].as_str().unwrap_or(""));
        let answer = self.api_timed(route, a);
        // shows in `docker logs`: which request was slow, and how long it took (waiting for the lock included)
        if began.elapsed() >= Duration::from_secs(1) && self.app.get().is_some() {
            eprintln!("slow request: {route} took {:.1}s", began.elapsed().as_secs_f64());
        }
        answer
    }

    fn api_timed(&self, route: &str, a: &Value) -> Result<Value> {
        let mut out = self.api_locked(route, a)?; // the shared lock is let go here
        if route.starts_with("index_rule") && out.get("rules").is_some() {
            out["counts"] = self.rule_counts(&out["rules"])?;
        }
        Ok(out)
    }

    /// How many files each rule matches. Reading every name takes a while on a big index, so it
    /// uses its own connection and never holds up the page's other requests; kept until the
    /// rules or the index change.
    fn rule_counts(&self, shown: &Value) -> Result<Value> {
        let con = db::connect(&locked(&self.db).clone())?;
        let generation: Option<String> = con.query_row("SELECT CAST(value AS TEXT) FROM meta WHERE key='generation'", [], |r| r.get(0)).ok();
        let key = format!("{generation:?} {shown}");
        if let Some((k, v)) = &*locked(&self.counted) {
            if *k == key {
                return Ok(v.clone());
            }
        }
        let fresh = crate::rules::Rules::load(&con)?.counts(&con)?;
        *locked(&self.counted) = Some((key, fresh.clone()));
        Ok(fresh)
    }

    /// Answer a read on a connection of its own, without the shared lock. None when it has to
    /// take its turn instead: something is writing, or the folder tree needs rebuilding.
    fn beside(&self, route: &str, a: &Value) -> Result<Option<Value>> {
        // a branch question with an action changes things, and takes its turn
        if self.working.load(Ordering::SeqCst) || !SIDE_BY_SIDE.contains(&route) || writes::changes(route, a) {
            return Ok(None);
        }
        // a free lane, or else wait for the first
        let mut lane = self.lanes.iter().find_map(|l| l.try_lock().ok()).unwrap_or_else(|| locked(&self.lanes[0]));
        let path = locked(&self.db).clone();
        if lane.as_ref().is_none_or(|l| l.path != path) {
            *lane = Some(Lane { con: db::connect(&path)?, reader: Reader::new(&path), path });
        }
        let Some(Lane { con, reader, .. }) = lane.as_mut() else { return Ok(None) };
        let value = |key: &str| con.query_row("SELECT CAST(value AS TEXT) FROM meta WHERE key=?1", [key], |r| r.get::<_, Option<String>>(0)).ok().flatten();
        if value("built").is_none() || value("built") != value("generation").or(Some("none".into())) {
            return Ok(None);
        }
        reader.answer(&Model::over(con), route, a).map(Some)
    }

    fn api_locked(&self, route: &str, a: &Value) -> Result<Value> {
        if self.app.get().is_none() {
            // the page asks "index" first: it is told what is happening, and shows it
            let (step, stage, failed) = locked(&self.stage).clone();
            return if route == "index" {
                Ok(json!({ "preparing": true, "step": step, "steps": START_STEPS, "stage": stage, "failed": failed }))
            } else {
                Err(stage.into())
            };
        }
        if route.starts_with("db_") {
            return self.databases(route, a);
        }
        if route.starts_with("agent_") {
            return self.agent(route, a);
        }
        if route.starts_with("recode_") && route != "recode_list" {
            return self.reencode(route, a);
        }
        if route == "apply_check" {
            return self.dry_run(a);
        }
        if let Some(out) = self.beside(route, a)? {
            return Ok(out);
        }
        let mut app = self.app()?;
        let App { con, reader, job, runner, encoder, .. } = &mut *app;
        // a job or run that has ended lets reads go side by side again
        if !job.running() && !runner.busy() {
            self.working.store(false, Ordering::SeqCst);
        }
        let model = Model::over(con);
        // nothing may change under a run's feet
        let changes = (writes::changes(route, a) && !writes::preview(route, a))
            || ["index_start", "index_settings", "index_rule", "index_run", "index_enable", "verify_hashes"].contains(&route);
        if runner.busy() && changes {
            return Err("A run is in progress".into());
        }
        // answers kept for repeat page loads are wrong after any write, run or re-index
        // (looking at the Index or Setup page changes nothing, and must not throw them away)
        // asking to see the run page, or what an Apply would do, changes nothing either
        let acting = route == "run" && !a["action"].as_str().unwrap_or("").is_empty();
        if changes || acting || (route.starts_with("index") && !matches!(route, "index" | "index_rules")) {
            reader.forget();
        }
        if route == "verify_hashes" {
            if job.running() {
                return Err("Wait for the current job to finish".into());
            }
            model.refresh()?;
            let folder = a["folder"].as_str().map(crate::browse::raw);
            let sets = model.sets_to_verify(a["id"].as_i64(), folder.as_deref(), a["marked"] == true)?;
            let count = sets.len();
            if count > 0 {
                job.start("verify", sets)?;
                self.working.store(true, Ordering::SeqCst);
            }
            return Ok(json!({ "sets": count }));
        }
        if route.starts_with("index") {
            // reading every file again throws away the comparisons made so far, which can be days
            // of work: ask for the password first
            let wipes = (route == "index_start" && a["mode"] == "run") || (route == "index_run" && a["force"] == true);
            if wipes && !job.running() {
                let any: bool = con.query_row("SELECT EXISTS(SELECT 1 FROM nodes WHERE partial_hash IS NOT NULL)", [], |r| r.get(0))?;
                if any {
                    self.confirm(a, "reindex")?;
                }
            }
            if encoder.busy() && matches!(route, "index_start" | "index_run") {
                return Err("Wait for the re-encoding to finish".into());
            }
            let out = job.request(con, route, a);
            self.working.store(job.running() || runner.busy(), Ordering::SeqCst);
            let mut out = out?;
            out["secret"] = self.password.is_some().into();
            out["claude"] = locked(&self.claude_key).is_some().into();
            return Ok(out);
        }
        if job.running() {
            return Err("Indexing is running".into());
        }
        match route {
            "preview" => media::describe(con, &self.key, a["id"].as_i64().ok_or("Unknown id")?),
            "run" => {
                if encoder.busy() && matches!(a["action"].as_str(), Some("start" | "resume" | "undo" | "verify")) {
                    return Err("Wait for the re-encoding to finish".into());
                }
                let depth = a["depth"].as_u64().unwrap_or(4).clamp(1, 6) as usize;
                match a["action"].as_str().unwrap_or("") {
                    "" => {}
                    "start" => {
                        let links = a["links_ok"].as_u64().unwrap_or(0) as usize;
                        runner.start(&model, links, a["snapshot"] == true)?;
                    }
                    "pause" => runner.pause(),
                    "stop" => runner.stop(con)?,
                    "resume" => runner.resume(con)?,
                    "undo" => runner.undo(con)?,
                    "verify" => runner.verify(con)?,
                    _ => return Err("Unknown action".into()),
                }
                self.working.store(job.running() || runner.busy(), Ordering::SeqCst);
                runner.status(&model, depth)
            }
            "rename_skipped" => executor::rename_skipped(&model),
            "apply" => {
                let (moves, problems, skipped) = executor::planned(&model)?;
                let mut out = executor::summary(&model, &moves, &problems)?;
                out["skipped"] = executor::skips_shown(&skipped);
                // search and sort only change the moves listed, never what is applied
                let text = |k: &str| a[k].as_str().unwrap_or("").to_string();
                executor::listed(&mut out, &moves, &text("q"), &text("kind"), &text("sort"));
                Ok(out)
            }
            "review" => {
                let (moves, _) = executor::changes(&model)?;
                let text = |k: &str| a[k].as_str().unwrap_or("").to_string();
                let mut out = json!({ "total": moves.len(), "version": model.name_of(model.open_line()?)? });
                executor::listed(&mut out, &moves, &text("q"), &text("kind"), &text("sort"));
                Ok(out)
            }
            "arrange" => {
                let text = |k: &str| a[k].as_str().unwrap_or("").to_string();
                model.arrange(&text("to"), &text("into"), &a["items"], a["sure"].as_bool().unwrap_or(false), a["skip_stays"].as_bool().unwrap_or(false))
            }
            _ if writes::changes(route, a) => writes::answer(&model, route, a),
            _ => reader.answer(&model, route, a),
        }
    }

    /// Stream a file, or the requested part of it, to whoever holds a link we signed.
    fn file(&self, request: &Request, id: &str, query: &str) -> Reply {
        let args: HashMap<&str, &str> = query.split('&').filter_map(|p| p.split_once('=')).collect();
        let sample = id.strip_prefix('t');
        let node: Option<i64> = sample.unwrap_or(id).parse::<i64>().ok().map(|n| n + if sample.is_some() { media::TEST_BASE } else { 0 });
        let expires: Option<u64> = args.get("e").and_then(|e| e.parse().ok());
        let (Some(node), Some(expires), Some(k)) = (node, expires, args.get("k")) else {
            return self.reply(404, "text/plain", b"");
        };
        if !media::signed(&self.key, node, expires, k) {
            return self.reply(403, "text/plain", b"");
        }
        let found = if sample.is_some() {
            let db = locked(&self.db).clone();
            self.app().ok().and_then(|app| reencode::sample_path(&app.con, &db, node - media::TEST_BASE, args.get("v") == Some(&"1"))).ok_or_else(|| "No such sample".into())
        } else {
            self.app().map_err(|e| e.to_string().into()).and_then(|app| media::locate(&app.con, node))
        };
        let Ok((full, name)) = found else { return self.reply(404, "text/plain", b"") };
        let Ok((mut file, size)) = media::open(&full) else { return self.reply(404, "text/plain", b"") };
        let (group, mime) = media::kind(&name);
        let range = Some(request.header("range")).filter(|r| !r.is_empty());
        let Ok(part) = media::byte_range(range, size) else {
            let headers = vec![("Content-Range", format!("bytes */{size}"))];
            return Reply { code: 416, headers, body: Content::Bytes(Vec::new()) };
        };
        let (start, length) = match part {
            Some((a, b)) => (a, b - a + 1),
            None => (0, size),
        };
        let mut headers = vec![
            ("Content-Type", mime.to_string()),
            ("Accept-Ranges", "bytes".to_string()),
            ("Content-Security-Policy", "default-src 'none'; frame-ancestors 'self'".to_string()),
        ];
        if let Some((a, b)) = part {
            headers.push(("Content-Range", format!("bytes {a}-{b}/{size}")));
        }
        if args.get("dl") == Some(&"1") || group.is_none() {
            let safe: String = name
                .bytes()
                .map(|b| if b.is_ascii_alphanumeric() || b"._-~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
                .collect();
            headers.push(("Content-Disposition", format!("attachment; filename*=UTF-8''{safe}")));
        }
        if file.seek(SeekFrom::Start(start)).is_err() {
            return self.reply(404, "text/plain", b"");
        }
        Reply { code: if part.is_some() { 206 } else { 200 }, headers, body: Content::File(file, length) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With the shared lock held (as a slow request would hold it), a read is still answered.
    #[test]
    fn reads_do_not_wait_for_the_shared_lock() {
        let dir = std::env::temp_dir().join(format!("sw-lanes-{}", std::process::id()));
        let files = dir.join("files");
        std::fs::create_dir_all(&files).unwrap();
        std::fs::write(files.join("a.txt"), "a").unwrap();
        let db = dir.join("index.db");
        let con = db::connect(&db).unwrap();
        crate::scan::scan(&con, &files, &Default::default(), &mut |_| Ok(())).unwrap();
        crate::analyze::find_candidates(&con).unwrap();
        con.execute("INSERT OR REPLACE INTO meta VALUES ('root',?1)", [files.to_str().unwrap().as_bytes()]).unwrap();
        drop(con);
        let running = start(Options { db, host: [127, 0, 0, 1].into(), port: 0, token: None, password: None, tls: None, names: Vec::new(), claude_key: None, allow_moves: false, pace: 0.0 }).unwrap();
        let server = running.server.clone();
        let held = server.app().unwrap();
        let (tell, hear) = std::sync::mpsc::channel();
        let other = running.server.clone();
        std::thread::spawn(move || tell.send(other.api("list", &json!({ "side": "planned", "path": "" })).is_ok()));
        assert_eq!(hear.recv_timeout(Duration::from_secs(10)), Ok(true), "list waited for the shared lock");
        let (tell, plain) = std::sync::mpsc::channel();
        let other = running.server.clone();
        std::thread::spawn(move || tell.send(other.api("branches", &json!({})).is_ok()));
        assert_eq!(plain.recv_timeout(Duration::from_secs(10)), Ok(true), "branches waited for the shared lock");
        let (tell, change) = std::sync::mpsc::channel();
        let other = running.server.clone();
        std::thread::spawn(move || tell.send(other.api("branches", &json!({ "action": "create", "name": "try" })).is_ok()));
        assert!(change.recv_timeout(Duration::from_millis(500)).is_err(), "a change must take its turn");
        drop(held);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
