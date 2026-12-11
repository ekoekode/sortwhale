//! What Claude can and cannot do, through the same bridge Claude Code uses.
use std::path::PathBuf;
use std::time::Duration;

use serde_json::{json, Value};
use sortwhale::bridge::{handle, Remote};
use sortwhale::plan::{edit, Model};
use sortwhale::server::{start, Options};
use sortwhale::{analyze, db, projects, scan};

const KEY: &str = "claude-test-key-0123456789-abcdefgh";

struct Site {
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
    let address = format!("http://127.0.0.1:{}", running.address.port());
    std::thread::spawn(|| running.serve());
    Site { db: database, remote: Remote::new(&address, None, KEY.into()).unwrap(), base }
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
}
