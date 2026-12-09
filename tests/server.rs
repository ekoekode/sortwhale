//! The web server as a client sees it: who gets in, what is refused, and the main requests.
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::{json, Value};
use sortwhale::server::{start, Options};

const TOKEN: &str = "test-token-0123456789";

struct Site {
    base: PathBuf,
    port: u16,
}

impl Drop for Site {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn options(db: PathBuf) -> Options {
    Options { db, host: [127, 0, 0, 1].into(), port: 0, token: Some(TOKEN.into()), password: None, names: vec![], tls: None, claude_key: None, allow_moves: false, pace: 0.0 }
}

fn site(label: &str, password: Option<&str>) -> Site {
    let base = std::env::temp_dir().join(format!("sortwhale-web-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("share/old")).unwrap();
    std::fs::write(base.join("share/notes.txt"), b"hello world").unwrap();
    std::fs::write(base.join("share/old/a.mp4"), vec![1u8; 500]).unwrap();
    std::fs::write(base.join("share/old/b.mp4"), vec![1u8; 500]).unwrap();
    let running = start(Options { password: password.map(Into::into), ..options(base.join("c.db")) }).unwrap();
    let port = running.address.port();
    std::thread::spawn(|| running.serve());
    Site { base, port }
}

impl Site {
    fn send(&self, raw: &str) -> (u16, String, Vec<u8>) {
        let mut s = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        s.write_all(raw.as_bytes()).unwrap();
        let mut got = Vec::new();
        let _ = s.read_to_end(&mut got);
        let Some(at) = got.windows(4).position(|w| w == b"\r\n\r\n") else { return (0, String::new(), got) };
        let head = String::from_utf8_lossy(&got[..at]).into_owned();
        let code = head.split(' ').nth(1).unwrap().parse().unwrap();
        (code, head, got[at + 4..].to_vec())
    }

    fn get(&self, path: &str, extra: &str) -> (u16, String, Vec<u8>) {
        self.send(&format!("GET {path} HTTP/1.1\r\nHost: localhost:{}\r\n{extra}\r\n", self.port))
    }

    fn post(&self, route: &str, token: &str, body: &str) -> (u16, Value) {
        let raw = format!(
            "POST /api/{route} HTTP/1.1\r\nHost: localhost:{}\r\nX-Token: {token}\r\nContent-Length: {}\r\n\r\n{body}",
            self.port,
            body.len()
        );
        let (code, _, body) = self.send(&raw);
        (code, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }

    fn api(&self, route: &str, args: Value) -> Value {
        let (code, out) = self.post(route, TOKEN, &args.to_string());
        assert_eq!(code, 200, "{route}: {out}");
        out
    }

    fn index(&self) {
        let root = self.base.join("share");
        self.api("index_settings", json!({ "root": root, "hash": true, "skip": [] }));
        self.api("index_start", json!({ "mode": "run" }));
        for _ in 0..200 {
            let state = self.api("index", json!({}));
            if state["running"] == false {
                assert_eq!(state["job"]["label"], "Finished", "{state}");
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("indexing did not finish");
    }
}

#[test]
fn refuses_what_it_should() {
    let site = site("refuse", None);
    assert_eq!(site.get("/", "").0, 200);
    assert_eq!(site.get("/app.js", "").0, 200);
    for path in ["/../c.db", "/c.db", "/app.js?x=1", "/%2e%2e/c.db", "/file/1?e=9999999999&k=00"] {
        assert_ne!(site.get(path, "").0, 200, "{path}");
    }
    assert_eq!(site.send("GET / HTTP/1.1\r\nHost: evil.example\r\n\r\n").0, 404);
    assert_eq!(site.post("index", "wrong", "{}").0, 403);
    assert_eq!(site.post("index", "", "{}").0, 403);
    let host = format!("Host: localhost:{}\r\nX-Token: {TOKEN}\r\n", site.port);
    for odd in ["Content-Length: 2\r\nContent-Length: 40\r\n", "Transfer-Encoding: chunked\r\n"] {
        assert_eq!(site.send(&format!("POST /api/index HTTP/1.1\r\n{host}{odd}\r\n{{}}")).0, 0, "{odd}");
    }
    let huge = format!("POST /api/index HTTP/1.1\r\n{host}Content-Length: 99999999\r\n\r\n");
    assert_eq!(site.send(&huge).0, 400);
    assert_eq!(site.post("nothing", TOKEN, "{}").0, 400);
    assert_eq!(site.post("index", TOKEN, "not json").0, 400);
}

#[test]
fn will_not_serve_other_machines_unprotected() {
    let db = std::env::temp_dir().join("sortwhale-never-made.db");
    for password in [None, Some("a long enough password".to_string())] {
        let o = Options { host: [0, 0, 0, 0].into(), password, ..options(db.clone()) };
        assert!(start(o).is_err());
    }
    assert!(!db.exists());
}

#[test]
fn password_login_with_a_limit_on_tries() {
    let site = site("login", Some("correct horse battery"));
    assert_eq!(site.post("index", TOKEN, "{}").0, 401, "the launch token is no use with a password");
    let (code, out) = site.post("login", "", r#"{"password":"correct horse battery"}"#);
    assert_eq!(code, 200);
    let session = out["token"].as_str().unwrap().to_string();
    assert_eq!(site.post("index", &session, "{}").0, 200);
    assert_eq!(site.post("logout", &session, "{}").0, 200);
    assert_eq!(site.post("index", &session, "{}").0, 401);
    let codes: Vec<u16> = std::thread::scope(|s| {
        let tries: Vec<_> = (0..14).map(|_| s.spawn(|| site.post("login", "", r#"{"password":"no"}"#).0)).collect();
        tries.into_iter().map(|t| t.join().unwrap()).collect()
    });
    assert_eq!(codes.iter().filter(|&&c| c == 403).count(), 10);
    assert_eq!(codes.iter().filter(|&&c| c == 429).count(), 4);
}

#[test]
fn index_plan_and_preview_through_the_api() {
    let site = site("api", None);
    site.index();
    let listing = site.api("list", json!({ "side": "current", "depth": 2 }));
    let find = |name: &str| listing["children"].as_array().unwrap().iter().find(|c| c["name"] == name).unwrap().clone();
    let notes = find("notes.txt")["ids"][0].clone();

    let done = site.api("edit", json!({ "action": "move", "ids": [notes], "into": "kept" }));
    assert_eq!(done["changes"], 1);
    assert_eq!(site.api("info", json!({ "ids": [notes] }))[0]["planned"], "kept/notes.txt");
    assert_eq!(site.api("flip", json!({ "id": done["change_set"] }))["undone"], true);
    assert_eq!(site.post("edit", TOKEN, &json!({ "action": "set_path", "ids": [notes], "path": "../out" }).to_string()).0, 400);

    let made = site.api("branches", json!({ "action": "create", "name": "trial" }));
    assert_eq!(made["current"], "trial");
    site.api("edit", json!({ "action": "delete", "ids": [notes] }));
    let merged = site.api("branches", json!({ "action": "merge", "name": "trial" }));
    assert_eq!(merged["result"]["changes"], 1);
    assert_eq!(merged["result"]["conflicts"], 0);

    let dupes = site.api("duplicates", json!({}));
    assert_eq!(dupes["total"], 1);
    assert_eq!(dupes["groups"][0]["verified"], true);

    let link = site.api("preview", json!({ "id": notes }))["url"].as_str().unwrap().to_string();
    let (code, _, body) = site.get(&link, "");
    assert_eq!((code, &body[..]), (200, &b"hello world"[..]));
    let (code, head, body) = site.get(&link, "Range: bytes=6-\r\n");
    assert_eq!((code, &body[..]), (206, &b"world"[..]));
    assert!(head.contains("Content-Range: bytes 6-10/11"), "{head}");
    assert_eq!(site.get(&link, "Range: bytes=50-\r\n").0, 416);
    assert_eq!(site.get(&format!("{link}0"), "").0, 403);

    // a file swapped for a link after indexing is not followed
    let path = site.base.join("share/notes.txt");
    std::fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink(site.base.join("c.db"), &path).unwrap();
    assert_eq!(site.get(&link, "").0, 404);
}
