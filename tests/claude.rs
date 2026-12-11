//! What Claude can and cannot do, through the same bridge Claude Code uses.
use std::path::PathBuf;
use std::time::Duration;

use serde_json::{json, Value};
use sortwhale::bridge::{handle, Remote};
use sortwhale::plan::{edit, Model};
use sortwhale::server::{start, Options};
use sortwhale::{analyze, db, projects, scan};

/// The server keeps one copy of the index in the making per process, so tests that make one take turns.
static EXPORTING: std::sync::Mutex<()> = std::sync::Mutex::new(());

const KEY: &str = "claude-test-key-0123456789-abcdefgh";

struct Site {
    port: u16,
    base: PathBuf,
    db: PathBuf,
    remote: Remote,
}

impl Drop for Site {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn options(db: PathBuf, key: Option<&str>) -> Options {
    Options {
        db, host: [127, 0, 0, 1].into(), port: 0, token: Some("test-token-0123456789".into()),
        password: None, names: vec![], tls: None, claude_key: key.map(Into::into), allow_moves: false, pace: 0.0,
    }
}

fn site(label: &str, key: Option<&str>) -> Site {
    let base = std::env::temp_dir().join(format!("sortwhale-claude-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    for (path, size) in [("open/a.mp4", 300), ("open/b.mp4", 301), ("secret/hidden.mp4", 302), ("mine/c.mp4", 303)] {
        let full = base.join("share").join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, vec![0u8; size]).unwrap();
    }
    let database = base.join("c.db");
    {
        let (con, root) = scan::open(&base.join("share"), &database).unwrap();
        scan::scan(&con, &root, &Default::default(), &mut |_| Ok(())).unwrap();
        projects::read(&con, &root, &mut |_, _, _| Ok(())).unwrap();
        analyze::find_candidates(&con).unwrap();
        analyze::propose(&con).unwrap();
        let m = Model::new(&con).unwrap();
        m.seed().unwrap();
        let node = |p: &str| -> i64 {
            con.query_row("SELECT id FROM nodes WHERE path=?1", [p.as_bytes()], |r| r.get(0)).unwrap()
        };
        m.apply("user", "mine", &[edit(node("secret"), "private", Some("1")), edit(node("mine"), "delete", Some("0"))])
            .unwrap();
    }
    let running = start(options(database.clone(), key)).unwrap();
    let port = running.address.port();
    let address = format!("http://127.0.0.1:{port}");
    std::thread::spawn(|| running.serve());
    Site { port, db: database, remote: Remote::new(&address, None, KEY.into()).unwrap(), base }
}

impl Site {
    fn sql(&self, sql: &str) -> Result<Value, String> {
        self.remote.call("query", &json!({ "sql": sql })).map_err(|e| e.to_string())
    }
}

#[test]
fn private_items_are_visible_but_stay_locked() {
    let site = site("private", Some(KEY));
    let all = site.sql("SELECT path, private, locked FROM files WHERE path LIKE 'secret%'").unwrap().to_string();
    assert!(all.contains("secret/hidden.mp4"), "{all}");
    assert!(site.remote.call("suggestions", &json!({})).is_ok());
    // nothing reaches file contents or downloads
    assert!(site.remote.call("app", &json!({ "route": "preview", "args": { "id": 8 } })).is_err());
    let branches = site.remote.call("app", &json!({ "route": "branches" })).unwrap();
    assert!(branches["branches"].is_array(), "{branches}");
    assert!(site.remote.call("app", &json!({ "route": "duplicates" })).is_ok());
}

#[test]
fn sql_can_only_read_the_copy() {
    let site = site("sql", Some(KEY));
    let database = site.db.to_str().unwrap();
    for sql in [
        "DELETE FROM files".to_string(),
        "UPDATE files SET note='x'".to_string(),
        format!("ATTACH DATABASE '{database}' AS real"),
        "PRAGMA database_list".to_string(),
        "SELECT * FROM nodes".to_string(),
        "SELECT load_extension('x')".to_string(),
        "SELECT 1; DELETE FROM files".to_string(),
        "SELECT zeroblob(100000000)".to_string(),
    ] {
        assert!(site.sql(&sql).is_err(), "{sql}");
    }
    assert!(site.remote.call("change", &json!({ "label": "x", "where": "1; DROP TABLE nodes", "action": "keep" })).is_err());
}

#[test]
fn changes_wait_on_a_branch_and_leave_your_decisions_alone() {
    let site = site("change", Some(KEY));
    let ask = |apply: bool| {
        site.remote
            .call("change", &json!({ "label": "x", "where": "path LIKE '%.mp4'", "action": "mark_delete", "apply": apply }))
            .unwrap()
    };
    let preview = ask(false);
    assert_eq!((preview["matched"].as_i64(), preview["applied"].as_bool()), (Some(4), Some(false)));
    assert!(preview["locked"].as_i64() >= Some(2), "the folder you kept: {preview}");
    let con = db::connect(&site.db).unwrap();
    let count = |sql: &str| -> i64 { con.query_row(sql, [], |r| r.get(0)).unwrap() };
    assert_eq!(count("SELECT COUNT(*) FROM lines"), 1, "a preview makes nothing");
    let done = ask(true);
    assert_eq!(done["branch"], "claude");
    assert_eq!(count("SELECT COUNT(*) FROM eff WHERE dele=1"), 0, "the open plan is untouched");
    assert!(count("SELECT COUNT(*) FROM decisions WHERE author='claude'") >= 2);
    for action in ["verify", "private"] {
        let refused = site.remote.call("change", &json!({ "label": "x", "where": "1", "action": action, "apply": true }));
        assert!(refused.is_err(), "{action}");
    }
}

#[test]
fn the_key_opens_nothing_else_and_nothing_else_opens_claude() {
    let on = site("key", Some(KEY));
    let off = site("off", None);
    assert!(off.sql("SELECT 1").is_err(), "switched off unless a key is given");
    let wrong = Remote::new(&format!("http://127.0.0.1:{}", 1), None, "nope".into()).unwrap();
    assert!(wrong.call("query", &json!({})).is_err());
    assert!(on.remote.call("../edit", &json!({})).is_err());
    assert!(Remote::new("http://server.local:8765", None, KEY.into()).is_err(), "no key over plain HTTP");
    assert!(Remote::new("https://server.local:8765", None, KEY.into()).is_err(), "certificate required");
    assert!(start(options(on.base.join("d.db"), Some("short"))).is_err());
    std::thread::sleep(Duration::from_millis(10));
    // through the protocol Claude Code speaks
    let list = handle(&on.remote, &json!({ "id": 1, "method": "tools/list" })).unwrap();
    assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 7);
    let call = handle(&on.remote, &json!({ "id": 2, "method": "tools/call",
        "params": { "name": "query", "arguments": { "sql": "SELECT COUNT(*) FROM files" } } }))
    .unwrap();
    assert!(call["result"]["isError"].is_null(), "{call}");
}

#[test]
fn a_change_can_target_another_plan_and_your_open_one_stays() {
    let site = site("target", Some(KEY));
    let ask = |plan: &str| site.remote.call("change", &json!({ "label": "x", "plan": plan, "where": "path='open/a.mp4'", "action": "note", "value": "hi", "apply": true }));
    assert!(ask("No such").is_err());
    let con = db::connect(&site.db).unwrap();
    let open = |c: &rusqlite::Connection| -> Option<String> { c.query_row("SELECT value FROM meta WHERE key='open'", [], |r| r.get(0)).ok() };
    let before = open(&con);
    ask("claude").ok(); // may or may not exist yet: either way the open plan is put back
    assert_eq!(open(&con), before);
}

#[test]
fn the_whole_index_can_be_kept_as_a_database() {
    let _turn = EXPORTING.lock().unwrap_or_else(|e| e.into_inner());
    let site = site("database", Some(KEY));
    std::env::set_var("HOME", &site.base); // the bridge saves under the home folder
    let call = |args: Value| {
        let message = json!({ "id": 1, "method": "tools/call", "params": { "name": "database", "arguments": args } });
        handle(&site.remote, &message).unwrap()["result"].clone()
    };
    let moved = site.remote.call("change", &json!({ "label": "tidy", "where": "path='open/a.mp4'", "action": "move", "value": "kept", "apply": true }));
    assert!(moved.is_ok(), "{moved:?}");
    let out = call(json!({}));
    assert!(out["isError"].is_null(), "{out}");
    let file = site.base.join("sortwhale-snapshots/sortwhale.db");
    let con = rusqlite::Connection::open(&file).unwrap();
    let one = |sql: &str| con.query_row(sql, [], |r| r.get::<_, String>(0)).unwrap();
    assert_eq!(one("SELECT path FROM files WHERE path='open/a.mp4'"), "open/a.mp4");
    // planned places come as paths, from every plan and branch
    assert_eq!(one("SELECT value FROM decisions d JOIN files f ON f.id=d.node_id WHERE f.path='open/a.mp4' AND d.field='dest' AND d.line!=1"), "kept/a.mp4");
    assert!(one("SELECT group_concat(name) FROM sqlite_master WHERE type='table'").split(',').all(|t| !["meta", "project_cache", "nodes"].contains(&t)));
    assert!(!std::fs::read(&file).unwrap().windows(KEY.len()).any(|w| w == KEY.as_bytes()));
    // only the one file, owner-only, and nowhere else on the computer
    assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&file).unwrap().permissions()) & 0o777, 0o600);
    assert!(call(json!({ "file": "../elsewhere.db" }))["isError"] == true);
    assert!(!site.base.join("c.db.export").exists() && !site.base.join("c.db.export.gz").exists());
    // the index itself, as the program reads it (the home folder is shared, so this is one test)
    let indexed = call(json!({ "format": "index", "file": "mac/index.db" }));
    assert!(indexed["isError"].is_null(), "{indexed}");
    let file = site.base.join("sortwhale-snapshots/mac/index.db");
    // the program's own tables, paths as bytes, and opens the way the program opens an index
    {
        let con = db::connect(&file).unwrap();
        let kind: String = con.query_row("SELECT typeof(path) FROM nodes WHERE path=CAST('open/a.mp4' AS BLOB)", [], |r| r.get(0)).unwrap();
        assert_eq!(kind, "blob");
        let left: i64 = con.query_row("SELECT COUNT(*) FROM meta WHERE key IN ('settings','link')", [], |r| r.get(0)).unwrap();
        assert_eq!(left, 0, "settings stay on the server");
        assert!(Model::new(&con).is_ok());
    }
    assert!(!std::fs::read(&file).unwrap().windows(KEY.len()).any(|w| w == KEY.as_bytes()));
    assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&file).unwrap().permissions()) & 0o777, 0o600);
    // nothing is left behind, here or on the server
    let beside = |end: &str| {
        let mut p = site.db.clone().into_os_string();
        p.push(end);
        PathBuf::from(p)
    };
    assert!(!beside(".index-export").exists() && !beside(".index-export.gz").exists());
    assert!(!site.base.join("sortwhale-snapshots/mac/index.db.status").exists());
    // a copy is handed over once: asking again without building says so
    let again = site.remote.call("database", &json!({ "format": "index" }));
    assert!(again.is_err());
}

impl Site {
    /// One POST to /mcp the way an agent app sends it; the status and the body.
    fn mcp(&self, bearer: &str, body: &str) -> (u16, Value) {
        use std::io::{Read, Write};
        let mut c = std::net::TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        let head = format!("POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {bearer}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", self.port, body.len());
        c.write_all(head.as_bytes()).unwrap();
        c.write_all(body.as_bytes()).unwrap();
        let mut said = String::new();
        c.read_to_string(&mut said).unwrap();
        let code = said[9..12].parse().unwrap();
        (code, serde_json::from_str(said.split("\r\n\r\n").nth(1).unwrap_or("")).unwrap_or(Value::Null))
    }
}

#[test]
fn an_agent_can_connect_over_http_with_its_key() {
    let _turn = EXPORTING.lock().unwrap_or_else(|e| e.into_inner());
    let site = site("http", Some(KEY));
    assert_eq!(site.mcp("wrong-key", r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#).0, 403);
    let (code, listed) = site.mcp(KEY, r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#);
    assert_eq!(code, 200);
    let names: Vec<&str> = listed["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["query", "app", "suggestions", "change", "database"], "nothing that touches the agent's files");
    let (_, rows) = site.mcp(KEY, r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"query","arguments":{"sql":"SELECT path FROM files WHERE path='open/a.mp4'"}}}"#);
    assert!(rows["result"]["content"][0]["text"].as_str().unwrap().contains("open/a.mp4"), "{rows}");
    // the database comes as a one-time address, built in the background
    let ask = r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"database","arguments":{}}}"#;
    let mut url = String::new();
    for _ in 0..60 {
        let (_, said) = site.mcp(KEY, ask);
        let text: Value = serde_json::from_str(said["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        if text["state"] == "ready" {
            url = text["url"].as_str().unwrap().to_string();
            break;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    assert!(url.contains("/download/") && !url.contains(KEY), "{url}");
    let path = url.split(&format!("127.0.0.1:{}", site.port)).nth(1).unwrap().to_string();
    let get = |path: &str| -> (u16, Vec<u8>) {
        use std::io::{Read, Write};
        let mut c = std::net::TcpStream::connect(("127.0.0.1", site.port)).unwrap();
        write!(c, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n", site.port).unwrap();
        let mut said = Vec::new();
        c.read_to_end(&mut said).unwrap();
        let at = said.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
        (String::from_utf8_lossy(&said[9..12]).parse().unwrap(), said[at..].to_vec())
    };
    let (code, packed) = get(&path);
    assert_eq!(code, 200);
    assert_eq!(&packed[..2], &[0x1f, 0x8b], "a gzip file");
    assert_eq!(get(&path).0, 404, "the address works once");
    assert_eq!(site.mcp(KEY, r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).0, 202);
}
