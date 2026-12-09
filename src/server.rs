//! The web server. On this machine it listens on 127.0.0.1 and needs the launch token. To
//! serve other machines (a container) it insists on a password and HTTPS.
//!
//! Deliberately small: one request per connection, no chunked bodies, strict limits, and
//! nothing is read beyond the headers until the sender has been checked.
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use serde_json::{json, Value};

use crate::api::Reader;
use crate::jobs::Job;
use crate::plan::Model;
use crate::runner::Runner;
use crate::{claude, db, executor, jobs, media, reencode, writes, Result};

macro_rules! page {
    ($name:literal, $kind:literal) => {
        (concat!("/", $name), $kind, include_str!(concat!("../web/", $name)))
    };
}

const HTML: &str = include_str!("../web/index.html");
const PAGES: [(&str, &str, &str); 10] = [
    page!("style.css", "text/css"),
    page!("core.js", "text/javascript"),
    page!("selection.js", "text/javascript"),
    page!("charts.js", "text/javascript"),
    page!("filters.js", "text/javascript"),
    page!("review.js", "text/javascript"),
    page!("screens.js", "text/javascript"),
    page!("reencode.js", "text/javascript"),
    page!("run.js", "text/javascript"),
    page!("app.js", "text/javascript"),
];

const HEAD_MOST: usize = 16 * 1024;
const BODY_MOST: usize = 5_000_000;
const PATIENCE: Duration = Duration::from_secs(30); // for a whole request to arrive
const CONNECTIONS: usize = 64;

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
    stage: Mutex<(String, bool)>, // what start-up is doing, and whether it failed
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
fn open_app(db: &Path, claude: bool, allow_moves: bool, pace: f64, say: &dyn Fn(&str)) -> Result<App> {
    if db.exists() {
        say("Backing up the database");
        jobs::backup(db)?;
    }
    say("Opening the index");
    let con = db::connect(db)?;
    // the folder tree is rebuilt only when a scan or analysis has changed the index since
    let value = |key: &str| con.query_row("SELECT CAST(value AS TEXT) FROM meta WHERE key=?1", [key], |r| r.get::<_, Option<String>>(0)).ok().flatten();
    if value("built").is_none_or(|b| Some(b) != value("generation").or(Some("none".into()))) {
        let files: i64 = con.query_row("SELECT COUNT(*) FROM nodes WHERE present=1", [], |r| r.get(0)).unwrap_or(0);
        say(&format!("Rebuilding the folder tree ({} items). Only needed after an index run", files));
    } else {
        say("Updating the tables");
    }
    Model::new(&con)?.seed()?; // an index made from the command line
    say("Getting ready");
    if claude {
        claude::prepare(&con)?;
    } else {
        claude::remove(db);
    }
    let runner = Runner::new(db, allow_moves, pace)?;
    Ok(App { con, reader: Reader::new(db), job: Job::new(db), runner, encoder: reencode::Encoder::new(db) })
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
        stage: Mutex::new(("Starting".into(), false)),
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
        let say = |t: &str| locked(&work.stage).0 = t.to_string();
        match open_app(&db, claude, moves, pace, &say) {
            Ok(app) => {
                let _ = work.app.set(Mutex::new(app));
            }
            Err(e) => {
                eprintln!("Could not open the index: {e}");
                *locked(&work.stage) = (format!("Could not open the index: {e}"), true);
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
        let open = Arc::new(AtomicUsize::new(0));
        for stream in self.listener.incoming() {
            let Ok(stream) = stream else {
                std::thread::sleep(Duration::from_millis(100));
                continue;
            };
            if open.fetch_add(1, Ordering::SeqCst) >= CONNECTIONS {
                open.fetch_sub(1, Ordering::SeqCst);
                continue; // dropped
            }
            let (server, slot) = (self.server.clone(), Slot(open.clone()));
            std::thread::spawn(move || {
                let _slot = slot; // given back however the request ends, a panic included
                let _ = server.connection(stream);
            });
        }
    }
}

struct Slot(Arc<AtomicUsize>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// All reading must finish by one deadline, so a client that dribbles bytes (even during the
/// TLS handshake) cannot hold a place for ever.
struct Timed {
    stream: TcpStream,
    until: Arc<Mutex<Instant>>,
}

impl Read for Timed {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let left = locked(&self.until).saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        self.stream.set_read_timeout(Some(left))?;
        self.stream.read(buffer)
    }
}

impl Write for Timed {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        self.stream.write(buffer)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.stream.flush()
    }
}

struct Request {
    method: String,
    target: String,
    headers: HashMap<String, String>,
    /// bytes already received after the headers
    rest: Vec<u8>,
}

impl Request {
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
}

fn receive(stream: &mut impl Read, buffer: &mut Vec<u8>, since: Instant) -> std::io::Result<usize> {
    if since.elapsed() > PATIENCE {
        return Err(std::io::ErrorKind::TimedOut.into());
    }
    let mut piece = [0; 4096];
    let n = stream.read(&mut piece)?;
    buffer.extend_from_slice(&piece[..n]);
    Ok(n)
}

fn head(stream: &mut impl Read, since: Instant) -> Option<Request> {
    let mut buffer = Vec::new();
    let end = loop {
        if let Some(at) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
            break at;
        }
        if buffer.len() > HEAD_MOST || receive(stream, &mut buffer, since).ok()? == 0 {
            return None;
        }
    };
    let rest = buffer.split_off(end + 4);
    let text = std::str::from_utf8(&buffer[..end]).ok()?;
    let mut lines = text.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let (method, target, version) = (first.next()?, first.next()?, first.next()?);
    if first.next().is_some() || !version.starts_with("HTTP/1.") || !target.starts_with('/') {
        return None;
    }
    let mut headers = HashMap::new();
    for line in lines {
        let (name, value) = line.split_once(':')?;
        if name.is_empty() || name.contains(char::is_whitespace) {
            return None;
        }
        let name = name.to_ascii_lowercase();
        let value = value.trim().to_string();
        // two answers to the same question is how requests get smuggled
        if headers.insert(name.clone(), value).is_some() && (name == "host" || name == "content-length") {
            return None;
        }
    }
    if headers.contains_key("transfer-encoding") {
        return None;
    }
    Some(Request { method: method.into(), target: target.into(), headers, rest })
}

fn body(stream: &mut impl Read, request: &mut Request, most: usize, since: Instant) -> Result<Vec<u8>> {
    let length = request.length().filter(|&n| n <= most).ok_or("Request too large")?;
    let mut out = std::mem::take(&mut request.rest);
    while out.len() < length {
        if receive(stream, &mut out, since)? == 0 {
            return Err("Request cut short".into());
        }
    }
    out.truncate(length);
    Ok(out)
}

impl Server {
    fn connection(&self, stream: TcpStream) -> std::io::Result<()> {
        stream.set_write_timeout(Some(PATIENCE))?;
        let until = Arc::new(Mutex::new(Instant::now() + PATIENCE));
        let stream = Timed { stream, until: until.clone() };
        match &self.tls {
            Some(config) => {
                let session = ServerConnection::new(config.clone()).map_err(std::io::Error::other)?;
                let mut secure = StreamOwned::new(session, stream);
                self.request(&mut secure, &until)?;
                secure.conn.send_close_notify();
                secure.flush()
            }
            None => {
                let mut stream = stream;
                self.request(&mut stream, &until)
            }
        }
    }

    fn start_reply(&self, out: &mut impl Write, code: u16, headers: &[(&str, String)]) -> std::io::Result<()> {
        let reason = match code {
            200 => "OK",
            206 => "Partial Content",
            400 => "Bad Request",
            401 => "Unauthorized",
            403 => "Forbidden",
            404 => "Not Found",
            416 => "Range Not Satisfiable",
            _ => "Too Many Requests",
        };
        let mut head = format!("HTTP/1.1 {code} {reason}\r\nConnection: close\r\n");
        for (name, value) in headers {
            head += &format!("{name}: {value}\r\n");
        }
        if self.tls.is_some() {
            head += "Strict-Transport-Security: max-age=31536000\r\n";
        }
        head += "Cache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\n\r\n";
        out.write_all(head.as_bytes())
    }

    fn reply(&self, out: &mut impl Write, code: u16, kind: &str, body: &[u8]) -> std::io::Result<()> {
        let policy = "default-src 'self'; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'; \
                      base-uri 'none'; form-action 'self'";
        let headers = [
            ("Content-Type", format!("{kind}; charset=utf-8")),
            ("Content-Length", body.len().to_string()),
            ("Content-Security-Policy", policy.to_string()),
        ];
        self.start_reply(out, code, &headers)?;
        out.write_all(body)?;
        out.flush()
    }

    fn json(&self, out: &mut impl Write, code: u16, value: &Value) -> std::io::Result<()> {
        self.reply(out, code, "application/json", value.to_string().as_bytes())
    }

    fn request<S: Read + Write>(&self, stream: &mut S, until: &Mutex<Instant>) -> std::io::Result<()> {
        let since = Instant::now();
        let Some(mut request) = head(stream, since) else { return Ok(()) };
        // Rejecting other host names blocks DNS rebinding.
        let known = self.allowed.contains(&request.header("host").to_lowercase());
        let (path, query) = request.target.split_once('?').unwrap_or((&request.target, ""));
        match request.method.as_str() {
            "GET" if known && path.starts_with("/file/") => {
                // the request is in; a long download must not be cut by the time allowed for headers
                *locked(until) = Instant::now() + Duration::from_secs(24 * 3600);
                self.file(stream, &request, &path[6..], query)
            }
            "GET" => {
                let page = if path == "/" && query.is_empty() {
                    Some(("text/html", HTML))
                } else {
                    PAGES.iter().find(|p| p.0 == request.target).map(|p| (p.1, p.2))
                };
                match page.filter(|_| known) {
                    Some((kind, content)) => self.reply(stream, 200, kind, content.as_bytes()),
                    None => self.reply(stream, 404, "text/plain", b""),
                }
            }
            "POST" => {
                let route = path.strip_prefix("/api/").unwrap_or("").to_string();
                if let Some(route) = route.strip_prefix("claude/") {
                    return self.claude(stream, &mut request, route, since);
                }
                if known && route == "login" {
                    return self.login(stream, &mut request, since);
                }
                let given = request.header("x-token").to_string();
                if !known || !self.authorized(&given) {
                    let code = if self.password.is_some() { 401 } else { 403 };
                    return self.json(stream, code, &json!({ "error": "Not authorized" }));
                }
                if route == "logout" {
                    locked(&self.logins).sessions.remove(&given);
                    return self.json(stream, 200, &json!({}));
                }
                let answer = body(stream, &mut request, BODY_MOST, since).and_then(|b| {
                    let args = if b.is_empty() { json!({}) } else { serde_json::from_slice(&b)? };
                    self.api(&route, &args)
                });
                match answer {
                    Ok(out) => self.json(stream, 200, &out),
                    Err(e) => self.json(stream, 400, &json!({ "error": e.to_string() })),
                }
            }
            _ => self.reply(stream, 404, "text/plain", b""),
        }
    }

    fn authorized(&self, given: &str) -> bool {
        match self.password {
            None => same(given, &self.token),
            Some(_) => locked(&self.logins).sessions.get(given).is_some_and(|&until| until > db::now()),
        }
    }

    /// Claude's requests carry its own key, which opens nothing else.
    fn claude<S: Read + Write>(&self, stream: &mut S, request: &mut Request, route: &str, since: Instant) -> std::io::Result<()> {
        let known = self.allowed.contains(&request.header("host").to_lowercase());
        let right = locked(&self.claude_key).as_ref().is_some_and(|k| same(request.header("x-claude-key"), k));
        if !known || !right {
            let now = db::now();
            let blocked = {
                let mut failures = locked(&self.claude_failures);
                failures.retain(|t| now - t < 300.0);
                failures.push(now);
                failures.len() > 20
            };
            if blocked {
                return self.json(stream, 429, &json!({ "error": "Too many tries. Wait five minutes." }));
            }
            std::thread::sleep(Duration::from_secs(1));
            return self.json(stream, 403, &json!({ "error": "Not authorized" }));
        }
        let answer = body(stream, request, 100_000, since).and_then(|b| {
            let a: Value = serde_json::from_slice(&b)?;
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
            claude::answer(&locked(&self.db).clone(), &Model::over(&app.con), route, &a)
        });
        match answer {
            Ok(out) => self.json(stream, 200, &out),
            Err(e) => self.json(stream, 400, &json!({ "error": e.to_string() })),
        }
    }

    fn login<S: Read + Write>(&self, stream: &mut S, request: &mut Request, since: Instant) -> std::io::Result<()> {
        let now = db::now();
        {
            let mut logins = locked(&self.logins);
            logins.failures.retain(|t| now - t < 300.0);
            if logins.failures.len() >= 10 {
                drop(logins);
                return self.json(stream, 429, &json!({ "error": "Too many tries. Wait five minutes." }));
            }
            logins.failures.push(now); // counted before checking, so tries cannot race past the limit
        }
        let given = body(stream, request, 2000, since)
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .and_then(|v| v["password"].as_str().map(String::from))
            .unwrap_or_default();
        let right = self.password.as_ref().is_some_and(|p| same(&given, p));
        let token = if right { secret().ok() } else { None };
        let Some(token) = token else {
            std::thread::sleep(Duration::from_secs(1));
            return self.json(stream, 403, &json!({ "error": "Wrong password" }));
        };
        {
            let mut logins = locked(&self.logins);
            if let Some(at) = logins.failures.iter().position(|&t| t == now) {
                logins.failures.remove(at); // it was right
            }
            logins.sessions.retain(|_, until| *until > now);
            logins.sessions.insert(token.clone(), now + 12.0 * 3600.0);
        }
        self.json(stream, 200, &json!({ "token": token }))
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
            let fresh = open_app(&path, locked(&self.claude_key).is_some(), self.allow_moves, self.pace, &|_| {})?;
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
        let (moves, mut problems) = {
            let app = self.app()?;
            if app.job.running() {
                return Err("Indexing is running".into());
            }
            executor::operations(&Model::over(&app.con))?
        };
        if problems.is_empty() {
            let path = locked(&self.db).clone();
            let con = db::connect(&path)?;
            problems = executor::check(&con, &moves)?;
        }
        let app = self.app()?;
        executor::summary(&Model::over(&app.con), &moves, &problems)
    }

    /// The app, or an error while start-up is still going on.
    fn app(&self) -> Result<MutexGuard<'_, App>> {
        match self.app.get() {
            Some(app) => Ok(locked(app)),
            None => Err(locked(&self.stage).0.clone().into()),
        }
    }

    fn api(&self, route: &str, a: &Value) -> Result<Value> {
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

    fn api_locked(&self, route: &str, a: &Value) -> Result<Value> {
        if self.app.get().is_none() {
            // the page asks "index" first: it is told what is happening, and shows it
            let (stage, failed) = locked(&self.stage).clone();
            return if route == "index" { Ok(json!({ "preparing": true, "stage": stage, "failed": failed })) } else { Err(stage.into()) };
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
        let mut app = self.app()?;
        let App { con, reader, job, runner, encoder, .. } = &mut *app;
        let model = Model::over(con);
        // nothing may change under a run's feet
        let changes = writes::changes(route, a)
            || ["index_start", "index_settings", "index_rule", "index_run", "index_enable", "verify_hashes"].contains(&route);
        if runner.busy() && changes {
            return Err("A run is in progress".into());
        }
        // answers kept for repeat page loads are wrong after any write, run or re-index
        if changes || route == "run" || route.starts_with("index") {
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
            let mut out = job.request(con, route, a)?;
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
                runner.status(&model, depth)
            }
            "apply" => {
                let (moves, problems) = executor::operations(&model)?;
                let mut out = executor::summary(&model, &moves, &problems)?;
                // search and sort only change the moves listed, never what is applied
                let text = |k: &str| a[k].as_str().unwrap_or("").to_string();
                executor::listed(&mut out, &moves, &text("q"), &text("kind"), &text("sort"));
                Ok(out)
            }
            _ if writes::changes(route, a) => writes::answer(&model, route, a),
            _ => reader.answer(&model, route, a),
        }
    }

    /// Stream a file, or the requested part of it, to whoever holds a link we signed.
    fn file(&self, out: &mut impl Write, request: &Request, id: &str, query: &str) -> std::io::Result<()> {
        let args: HashMap<&str, &str> = query.split('&').filter_map(|p| p.split_once('=')).collect();
        let sample = id.strip_prefix('t');
        let node: Option<i64> = sample.unwrap_or(id).parse::<i64>().ok().map(|n| n + if sample.is_some() { media::TEST_BASE } else { 0 });
        let expires: Option<u64> = args.get("e").and_then(|e| e.parse().ok());
        let (Some(node), Some(expires), Some(k)) = (node, expires, args.get("k")) else {
            return self.reply(out, 404, "text/plain", b"");
        };
        if !media::signed(&self.key, node, expires, k) {
            return self.reply(out, 403, "text/plain", b"");
        }
        let found = if sample.is_some() {
            let db = locked(&self.db).clone();
            self.app().ok().and_then(|app| reencode::sample_path(&app.con, &db, node - media::TEST_BASE, args.get("v") == Some(&"1"))).ok_or_else(|| "No such sample".into())
        } else {
            self.app().map_err(|e| e.to_string().into()).and_then(|app| media::locate(&app.con, node))
        };
        let Ok((full, name)) = found else { return self.reply(out, 404, "text/plain", b"") };
        let Ok((mut file, size)) = media::open(&full) else { return self.reply(out, 404, "text/plain", b"") };
        let (group, mime) = media::kind(&name);
        let range = Some(request.header("range")).filter(|r| !r.is_empty());
        let Ok(part) = media::byte_range(range, size) else {
            let headers = [("Content-Range", format!("bytes */{size}")), ("Content-Length", "0".into())];
            return self.start_reply(out, 416, &headers);
        };
        let (start, mut length) = match part {
            Some((a, b)) => (a, b - a + 1),
            None => (0, size),
        };
        let mut headers = vec![
            ("Content-Type", mime.to_string()),
            ("Content-Length", length.to_string()),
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
        self.start_reply(out, if part.is_some() { 206 } else { 200 }, &headers)?;
        file.seek(SeekFrom::Start(start))?;
        let mut block = vec![0; 1 << 18];
        while length > 0 {
            let want = block.len().min(length as usize);
            let n = file.read(&mut block[..want])?;
            if n == 0 {
                break;
            }
            out.write_all(&block[..n])?;
            length -= n as u64;
        }
        out.flush()
    }
}
