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
        // one request, then hang up: the helper reads until the server closes
        s.write_all(raw.replacen("\r\n", "\r\nConnection: close\r\n", 1).as_bytes()).unwrap();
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
        let code = site.send(&format!("POST /api/index HTTP/1.1\r\n{host}{odd}\r\n{{}}")).0;
        assert!(code == 0 || code == 400, "{odd}: {code}"); // refused or hung up on, never run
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

#[test]
fn index_records_each_task_and_counts_bytes() {
    let site = site("tasks", None);
    site.index();
    let state = site.api("index", json!({}));
    assert_eq!(state["job"]["bytes"], 11 + 500 + 500);
    let tasks = state["tasks"].as_array().unwrap();
    let ids: Vec<&str> = tasks.iter().map(|t| t["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["scan", "ends", "samples", "media", "projects", "candidates", "slim", "folders", "moves", "build"]);
    // media details wait for ffprobe, which a test machine may not have
    assert!(tasks.iter().all(|t| t["status"] == "done" || t["id"] == "media"), "{tasks:?}");
    assert_eq!(tasks[0]["count"], 3);
    assert_eq!(tasks[1]["phase"], "duplicates");
}

#[test]
fn rules_through_the_api_mark_tasks_outdated() {
    let site = site("rules", None);
    site.index();
    let got = site.api("index_rules", json!({}));
    assert!(got["rules"].as_array().unwrap().iter().any(|r| r["id"] == "sys_names" && r["enabled"] == true));
    let counts = &got["counts"];
    assert!(counts["sys_names"][".ds_store"][0].is_number() && counts["type_premiere"]["found"].is_number(), "{counts}");
    let set = site.api("index_rule", json!({ "id": "move_events", "enabled": false }));
    let status = |id: &str| set["tasks"].as_array().unwrap().iter().find(|t| t["id"] == id).unwrap()["status"].clone();
    assert_eq!((status("moves"), status("build"), status("scan")), ("outdated".into(), "outdated".into(), "done".into()));
    assert_eq!(site.post("index_rule", TOKEN, &json!({ "id": "nope" }).to_string()).0, 400);
}

fn wait(site: &Site) -> Value {
    for _ in 0..200 {
        let state = site.api("index", json!({}));
        if state["running"] == false {
            return state;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("did not finish");
}

#[test]
fn tasks_run_one_at_a_time_and_can_be_switched_off() {
    let site = site("run", None);
    let root = site.base.join("share");
    site.api("index_settings", json!({ "root": root, "hash": true, "skip": [] }));
    let status = |s: &Value, id: &str| s["tasks"].as_array().unwrap().iter().find(|t| t["id"] == id).unwrap()["status"].clone();

    // nothing can run before the folders are read
    let refused = site.api("index_run", json!({ "tasks": ["candidates"] }));
    assert_eq!(refused["running"], true);
    let state = wait(&site);
    assert_eq!(state["job"]["label"], "Failed");
    assert_eq!(state["job"]["error"], "Read the folders first");

    // one task alone
    site.api("index_run", json!({ "tasks": ["scan"] }));
    let state = wait(&site);
    assert_eq!(state["job"]["label"], "Finished", "{state}");
    assert_eq!((status(&state, "scan"), status(&state, "ends")), ("done".into(), "never".into()));

    // a phase runs only its tasks, in order
    site.api("index_run", json!({ "phase": "duplicates" }));
    let state = wait(&site);
    assert_eq!((status(&state, "ends"), status(&state, "samples"), status(&state, "projects")), ("done".into(), "done".into(), "never".into()));

    // switched off: skipped by a phase or by "everything", still runnable by name
    site.api("index_enable", json!({ "phase": "suggestions", "enabled": false }));
    site.api("index_run", json!({}));
    let state = wait(&site);
    assert_eq!((status(&state, "scan"), status(&state, "projects"), status(&state, "build")), ("done".into(), "never".into(), "done".into()));
    let enabled: Vec<bool> = state["tasks"].as_array().unwrap().iter().map(|t| t["enabled"].as_bool().unwrap()).collect();
    assert_eq!(enabled, [true, true, true, true, false, false, false, false, false, true]);
    assert_eq!(site.post("index_run", TOKEN, &json!({ "phase": "suggestions" }).to_string()).0, 400);
    site.api("index_run", json!({ "tasks": ["moves"] }));
    assert_eq!(status(&wait(&site), "moves"), "done");

    // forcing the ends read again clears what was built on them, then rebuilds it
    assert_eq!(site.post("index_run", TOKEN, &json!({ "tasks": ["ends", "samples"], "force": true }).to_string()).0, 400);
    site.api("index_run", json!({ "tasks": ["ends", "samples"], "force": true, "confirm": "reindex" }));
    let state = wait(&site);
    assert_eq!((status(&state, "ends"), status(&state, "samples")), ("done".into(), "done".into()));
    assert_eq!(site.api("duplicates", json!({}))["total"], 1);
    assert_eq!(site.post("index_run", TOKEN, &json!({ "tasks": ["nope"] }).to_string()).0, 400);
}


#[test]
fn saved_answers_never_outlive_a_change() {
    let site = site("saved", None);
    site.index();
    site.api("suggest_all", json!({})); // a new plan starts empty; this test wants the suggestions in it
    let before = site.api("duplicates", json!({}));
    assert_eq!(site.api("duplicates", json!({})), before); // the repeat comes from the saved answer
    let marked = |v: &Value| -> Vec<String> {
        v["groups"][0]["files"].as_array().unwrap().iter().filter(|f| f["delete"] == true).map(|f| f["name"].as_str().unwrap().to_string()).collect()
    };
    // by default the newer copy is marked; keeping that one instead must show at once
    let first = marked(&before);
    assert_eq!(first.len(), 1, "{before}");
    let keep = before["groups"][0]["files"].as_array().unwrap().iter().find(|f| f["delete"] == true).unwrap()["id"].clone();
    site.api("keep_only", json!({ "id": keep }));
    let after = site.api("duplicates", json!({}));
    assert_eq!(marked(&after).len(), 1, "{after}");
    assert_ne!(marked(&after), first, "{after}");
    // and undoing it brings the first answer back
    let sets = site.api("history", json!({}));
    let id = sets[0]["id"].clone();
    site.api("flip", json!({ "id": id }));
    assert_eq!(site.api("duplicates", json!({})), before);
}

#[test]
fn the_file_manager_link_is_checked_and_saved() {
    let site = site("link", None);
    let root = site.base.join("share");
    let bad = site.post("index_settings", TOKEN, &json!({ "root": root, "link": "ftp://x/{path}" }).to_string());
    assert_eq!(bad.0, 400);
    let no_path = site.post("index_settings", TOKEN, &json!({ "root": root, "link": "https://files.example.com/open" }).to_string());
    assert_eq!(no_path.0, 400);
    let ok = site.api("index_settings", json!({ "root": root, "link": "https://files.example.com/?p={path}", "base": "archive" }));
    assert_eq!(ok["settings"]["link"], json!({ "template": "https://files.example.com/?p={path}", "base": "/archive" }));
}

#[test]
fn databases_are_listed_switched_made_and_deleted() {
    let site = site("dbs", None);
    let other = site.base.join("other");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("x.txt"), b"x").unwrap();

    let first = site.api("db_list", json!({}));
    assert_eq!(first["databases"].as_array().unwrap().len(), 1);
    assert_eq!(first["databases"][0]["file"], "c.db");
    assert_eq!(first["databases"][0]["active"], true);

    // a new folder makes a new database and switches to it
    let made = site.api("db_new", json!({ "folder": other }));
    let files: Vec<&str> = made["databases"].as_array().unwrap().iter().map(|d| d["file"].as_str().unwrap()).collect();
    assert_eq!(files, ["c.db", "other.db"]);
    assert_eq!(made["databases"][1]["active"], true);
    assert_eq!(site.api("index", json!({}))["settings"]["root"], other.canonicalize().unwrap().to_str().unwrap());
    // the same folder again does not make a second one
    let again = site.api("db_new", json!({ "folder": other }));
    assert_eq!(again["databases"].as_array().unwrap().len(), 2);
    assert_eq!(site.post("db_new", TOKEN, &json!({ "folder": "relative/path" }).to_string()).0, 400);

    // the active one cannot be deleted, and a name is needed to confirm
    assert_eq!(site.post("db_delete", TOKEN, &json!({ "file": "other.db", "confirm": "other" }).to_string()).0, 400);
    site.api("db_activate", json!({ "file": "c.db" }));
    assert_eq!(site.post("db_delete", TOKEN, &json!({ "file": "other.db" }).to_string()).0, 400);
    assert_eq!(site.post("db_delete", TOKEN, &json!({ "file": "../x.db", "confirm": "x" }).to_string()).0, 400);
    assert_eq!(site.post("db_activate", TOKEN, &json!({ "file": "../c.db" }).to_string()).0, 400);
    let left = site.api("db_delete", json!({ "file": "other.db", "confirm": "other" }));
    assert_eq!(left["databases"].as_array().unwrap().len(), 1);
    assert!(!site.base.join("other.db").exists());
    // the choice is remembered for the next start
    assert_eq!(std::fs::read_to_string(site.base.join("active-database")).unwrap(), "c.db");
}

#[test]
fn deleting_a_database_asks_for_the_password() {
    let password = "a long enough password";
    let site = site("dbpw", Some(password));
    let other = site.base.join("other");
    std::fs::create_dir_all(&other).unwrap();
    let (code, out) = site.post("login", "", &json!({ "password": password }).to_string());
    assert_eq!(code, 200);
    let token = out["token"].as_str().unwrap().to_string();
    let made = site.post("db_new", &token, &json!({ "folder": other }).to_string());
    assert_eq!(made.0, 200, "{}", made.1);
    site.post("db_activate", &token, &json!({ "file": "c.db" }).to_string());
    assert_eq!(site.post("db_delete", &token, &json!({ "file": "other.db", "password": "wrong" }).to_string()).0, 400);
    assert!(site.base.join("other.db").exists());
    let gone = site.post("db_delete", &token, &json!({ "file": "other.db", "password": password }).to_string());
    assert_eq!(gone.0, 200, "{}", gone.1);
    assert!(!site.base.join("other.db").exists());
}

#[test]
fn reading_every_file_again_asks_first() {
    let site = site("again", None);
    site.index();
    let hashed = |site: &Site| site.api("duplicates", json!({}))["total"].clone();
    assert_eq!(hashed(&site), 1);
    // the comparisons are thrown away by these, so they ask: a typed word on this machine alone
    for (route, args) in [("index_start", json!({ "mode": "run" })), ("index_run", json!({ "tasks": ["ends", "samples"], "force": true }))] {
        let (code, out) = site.post(route, TOKEN, &args.to_string());
        assert_eq!(code, 400, "{route}: {out}");
        assert_eq!(out["error"], "Type reindex to confirm");
    }
    assert_eq!(hashed(&site), 1);
    // resuming and updating never ask: they keep what was compared
    site.api("index_run", json!({ "tasks": ["ends"] }));
    wait(&site);
    assert_eq!(hashed(&site), 1);
    // with the word typed, it goes ahead
    site.api("index_start", json!({ "mode": "run", "confirm": "reindex" }));
    wait(&site);
    assert_eq!(hashed(&site), 1);
}

#[test]
fn reading_every_file_again_needs_the_password_when_there_is_one() {
    let password = "a long enough password";
    let site = site("againpw", Some(password));
    let (_, out) = site.post("login", "", &json!({ "password": password }).to_string());
    let token = out["token"].as_str().unwrap().to_string();
    let root = site.base.join("share");
    site.post("index_settings", &token, &json!({ "root": root, "hash": true, "skip": [] }).to_string());
    assert_eq!(site.post("index_start", &token, &json!({ "mode": "run" }).to_string()).0, 200);
    for _ in 0..200 {
        let (_, s) = site.post("index", &token, "{}");
        if s["running"] == false { break; }
        std::thread::sleep(Duration::from_millis(50));
    }
    let body = |extra: Value| { let mut b = json!({ "mode": "run" }); b.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone()); b.to_string() };
    let (code, out) = site.post("index_start", &token, &body(json!({})));
    assert_eq!((code, out["error"].as_str()), (400, Some("Wrong password")));
    assert_eq!(site.post("index_start", &token, &body(json!({ "password": "nope" }))).0, 400);
    assert_eq!(site.post("index_start", &token, &body(json!({ "password": password }))).0, 200);
}

#[test]
fn an_agent_key_is_made_kept_and_changed_in_the_app() {
    let site = site("agentkey", None);
    let off = site.api("agent_status", json!({}));
    assert_eq!((off["enabled"].clone(), off["key"].is_null()), (json!(false), true));
    let on = site.api("agent_enable", json!({}));
    let key = on["key"].as_str().unwrap().to_string();
    assert!(key.len() >= 90);
    assert_eq!(site.api("agent_key", json!({}))["key"], key.as_str());
    assert_eq!(site.api("index", json!({}))["claude"], true);
    // a new key or turning off asks first
    assert_eq!(site.post("agent_regenerate", TOKEN, "{}").0, 400);
    let fresh = site.api("agent_regenerate", json!({ "confirm": "regenerate" }));
    assert_ne!(fresh["key"].as_str().unwrap(), key);
    assert_eq!(site.post("agent_disable", TOKEN, "{}").0, 400);
    site.api("agent_disable", json!({ "confirm": "disable" }));
    assert_eq!(site.api("agent_status", json!({}))["enabled"], false);
}

#[test]
fn files_marked_for_reencoding_wait_in_their_own_folder() {
    let site = site("recode", None);
    site.index();
    site.api("suggest_all", json!({})); // a new plan starts empty; this test wants the suggestions in it
    let settings = site.api("index", json!({}))["settings"].clone();
    assert_eq!(settings["recode"], "re-encode");
    // three folders, and they must be separate
    let mut same = settings.clone();
    same["recode"] = "sorted/clips".into();
    assert_eq!(site.post("index_settings", TOKEN, &same.to_string()).0, 400);
    // only audio and video can go, at a named profile
    let id = |path: &str, name: &str| {
        let listing = site.api("list", json!({ "side": "current", "path": path, "depth": 1 }));
        listing["children"].as_array().unwrap().iter().find(|c| c["name"] == name).unwrap()["ids"][0].clone()
    };
    let (video, text) = (id("old", "a.mp4"), id("", "notes.txt"));
    let go = |ids: Value, profile: &str| site.post("edit", TOKEN, &json!({ "action": "recode", "ids": ids, "profile": profile }).to_string());
    assert_eq!(go(json!([text]), "high").0, 400, "not media");
    assert_eq!(go(json!([video]), "ultra").0, 400, "not a profile");
    let ok = go(json!([video]), "medium");
    assert_eq!(ok.0, 200, "{}", ok.1);
    // it waits to be re-encoded only once it has been sorted
    site.api("edit", json!({ "action": "move", "ids": [video], "into": "sorted/clips" }));
    // Apply first only moves it, into the folder it would have been sorted into
    let plan = site.api("apply", json!({}));
    // (b.mp4 is a duplicate the index suggests deleting: that is a separate count)
    assert_eq!((plan["recoded"].as_i64(), plan["binned"].as_i64()), (Some(1), Some(1)), "{plan}");
    let sample = plan["sample"].as_array().unwrap();
    assert!(sample.iter().any(|m| m["from"] == "old/a.mp4" && m["to"] == "re-encode/sorted/clips/a.mp4"), "{plan}");
    // taking it back
    assert_eq!(go(json!([video]), "").0, 200);
    assert_eq!(site.api("apply", json!({}))["recoded"], 0);
    // nothing may be sorted into the re-encode folder by hand
    assert_eq!(site.post("edit", TOKEN, &json!({ "action": "set_path", "ids": [text], "path": "re-encode/x" }).to_string()).0, 400);
}

#[test]
fn files_are_filtered_by_codec_bit_depth_and_date_and_the_queue_lists_marked_ones() {
    let site = site("mediafilter", None);
    site.index();
    let con = sortwhale::db::connect(&site.base.join("c.db")).unwrap();
    sortwhale::probe::prepare(&con).unwrap();
    let node = |name: &str| -> i64 { con.query_row("SELECT id FROM nodes WHERE name=?1", [name.as_bytes()], |r| r.get(0)).unwrap() };
    for (name, codec, depth, height, rate) in [("a.mp4", "h264", 8, 1080, 2_000_000), ("b.mp4", "hevc", 10, 2160, 9_000_000)] {
        con.execute("INSERT OR REPLACE INTO media(node_id,mtime_ns,size,v_codec,width,height,bit_depth,bit_rate) VALUES (?1,0,0,?2,100,?3,?4,?5)",
            rusqlite::params![node(name), codec, height, depth, rate]).unwrap();
    }
    drop(con);
    let found = |filter: Value| -> Vec<String> {
        let out = site.api("search", json!({ "side": "current", "path": "", "filter": filter }));
        let mut names = Vec::new();
        fn walk(v: &Value, names: &mut Vec<String>) {
            if let Some(a) = v.as_array() { a.iter().for_each(|x| walk(x, names)); }
            if let Some(o) = v.as_object() {
                if o.get("kind").is_some_and(|k| k == "file") { names.push(o["name"].as_str().unwrap_or("").into()); }
                o.values().for_each(|x| walk(x, names));
            }
        }
        walk(&out, &mut names);
        names.sort();
        names
    };
    assert_eq!(found(json!({ "codec": "hevc" })), ["b.mp4"]);
    assert_eq!(found(json!({ "dmin": 10 })), ["b.mp4"]);
    assert_eq!(found(json!({ "dmax": 8 })), ["a.mp4"]);
    assert_eq!(found(json!({ "height": 2160 })), ["b.mp4"]);
    assert_eq!(found(json!({ "bmin": 5000 })), ["b.mp4"]);
    assert_eq!(found(json!({ "bmax": 5000 })), ["a.mp4"]);
    assert_eq!(found(json!({ "bmin": 1000, "bmax": 10000 })), ["a.mp4", "b.mp4"]);
    assert_eq!(found(json!({ "bmin": 3000, "bmax": 4000 })), Vec::<String>::new());
    assert_eq!(found(json!({ "dmin": 10, "dmax": 8 })), Vec::<String>::new());
    assert_eq!(found(json!({ "from": "2000-01-01", "to": "2999-12-31", "codec": "h264" })), ["a.mp4"]);
    assert_eq!(found(json!({ "to": "2001-01-01", "codec": "h264" })), Vec::<String>::new());
    assert_eq!(site.post("search", TOKEN, &json!({ "side": "current", "path": "", "filter": { "from": "yesterday" } }).to_string()).0, 400);
    assert_eq!(found(json!({ "cto": "2001-01-01", "codec": "h264" })), Vec::<String>::new());
    assert_eq!(site.post("search", TOKEN, &json!({ "side": "current", "path": "", "filter": { "cfrom": "nope" } }).to_string()).0, 400);
    let summary = site.api("media_summary", json!({}));
    assert_eq!(summary["total"], 2);
    assert_eq!(summary["bitrate"], json!([2000, 9000]));
    assert!(summary["video"].to_string().contains("hevc") && summary["depths"].to_string().contains("10"));
    // marked files show in the queue with what is known about them
    let id = |path: &str, name: &str| {
        let listing = site.api("list", json!({ "side": "current", "path": path, "depth": 1 }));
        listing["children"].as_array().unwrap().iter().find(|c| c["name"] == name).unwrap()["ids"][0].clone()
    };
    let b = id("old", "b.mp4");
    site.api("edit", json!({ "action": "recode", "ids": [b], "profile": "low" }));
    let queue = site.api("recode_list", json!({}));
    assert_eq!(queue["total"], 1);
    assert_eq!(queue["by"]["low"][0], 1);
    assert_eq!((queue["rows"][0]["v_codec"].as_str(), queue["rows"][0]["planned"].as_str()), (Some("hevc"), Some("re-encode/old/b.mp4")));
}

#[test]
fn page_files_may_be_kept_and_answers_may_not() {
    let s = site("etag", None);
    let (code, head, plain) = s.get("/core.js", "");
    assert_eq!(code, 200);
    assert!(head.contains("Cache-Control: no-cache") && !head.contains("no-store"), "{head}");
    let tag = head.lines().find_map(|l| l.strip_prefix("Etag: ")).unwrap().to_string();
    let (code, _, body) = s.get("/core.js", &format!("If-None-Match: {tag}\r\n"));
    assert_eq!((code, body.len()), (304, 0));
    let (code, _, body) = s.get("/core.js", "If-None-Match: W/\"old\"\r\n");
    assert_eq!((code, body.len()), (200, plain.len()));
    let (_, head, small) = s.get("/core.js", "Accept-Encoding: gzip, br\r\n");
    assert!(head.contains("Content-Encoding: gzip") && small.len() < plain.len() / 2, "{head}");
    let mut back = Vec::new();
    flate2::read::GzDecoder::new(&small[..]).read_to_end(&mut back).unwrap();
    assert_eq!(back, plain);
    let raw = format!("POST /api/index HTTP/1.1\r\nHost: localhost:{}\r\nX-Token: {TOKEN}\r\nAccept-Encoding: gzip\r\nContent-Length: 0\r\n\r\n", s.port);
    let (_, head, _) = s.send(&raw);
    assert!(head.contains("Cache-Control: no-store") && !head.contains("Content-Encoding"), "{head}");
}

#[test]
fn one_question_gives_both_counts() {
    let s = site("both", None);
    s.index();
    for (route, args) in [
        ("deletions", json!({})),
        ("duplicates", json!({ "offset": 0 })),
        ("moves", json!({})),
        ("projects", json!({ "review": "" })),
    ] {
        let every = s.api(route, args.clone())["total"].clone();
        let mut hiding = args.clone();
        hiding["todo"] = true.into();
        hiding["both"] = true.into();
        if route == "moves" {
            hiding["state"] = "undecided".into();
        }
        if route == "projects" {
            hiding["review"] = "todo".into();
        }
        assert_eq!(s.api(route, hiding)["all"], every, "{route}");
    }
}

#[test]
fn the_page_is_told_when_its_copy_still_stands() {
    let s = site("same", None);
    s.index();
    let ask = |route: &str, have: &str, body: &str| {
        let extra = if have.is_empty() { String::new() } else { format!("X-Have: {have}\r\n") };
        let (code, head, body) = s.send(&format!(
            "POST /api/{route} HTTP/1.1\r\nHost: localhost:{}\r\nX-Token: {TOKEN}\r\n{extra}Content-Length: {}\r\n\r\n{body}",
            s.port,
            body.len()
        ));
        assert_eq!(code, 200, "{route}: {head}");
        let version = head.lines().find_map(|l| l.strip_prefix("X-Version: ")).unwrap_or("").to_string();
        (version, head.contains("X-Same: 1"), serde_json::from_slice::<Value>(&body).unwrap(), head)
    };
    let (first, same, summary, head) = ask("summary", "", "{}");
    assert!(!first.is_empty() && !same && head.contains("no-store"), "{head}");
    // the one question says what the five used to
    assert_eq!(summary["branches"], s.api("branches", json!({})));
    assert_eq!(summary["moves"], s.api("moves", json!({ "state": "undecided" }))["total"]);
    assert_eq!(summary["recode"], s.api("recode_list", json!({ "limit": 1 }))["total"]);
    assert_eq!(summary["flags"], s.api("list", json!({ "side": "planned", "path": "" }))["flags"]);

    let (again, same, body, _) = ask("summary", &first, "{}");
    assert!(same && again == first && body == json!({}));
    // any change, from anyone, gives a new answer
    s.api("branches", json!({ "action": "create", "name": "try" }));
    let (after, same, body, _) = ask("summary", &first, "{}");
    assert!(!same && after != first && body["branches"]["current"] == "try", "{body}");
    s.api("branches", json!({ "action": "switch", "name": summary["branches"]["current"] }));
    let (_, same, body, _) = ask("summary", &after, "{}");
    assert!(!same && body["branches"]["current"] == summary["branches"]["current"]);
    // a request that changes something is always carried out, whatever copy the page says it has
    let switch = json!({ "action": "switch", "name": "try" }).to_string();
    let (version, same, _, _) = ask("branches", &after, &switch);
    assert!(version.is_empty() && !same);
    // progress and the like is never held
    assert_eq!(ask("index", "", "{}").0, "");
}

/// Everything the server sends back for these bytes, and how long until it hung up.
fn conversation(s: &Site, bytes: &[u8]) -> (String, Duration) {
    let mut line = TcpStream::connect(("127.0.0.1", s.port)).unwrap();
    line.set_read_timeout(Some(Duration::from_secs(25))).unwrap();
    let began = std::time::Instant::now();
    line.write_all(bytes).unwrap();
    let mut got = Vec::new();
    let _ = line.read_to_end(&mut got);
    (String::from_utf8_lossy(&got).into_owned(), began.elapsed())
}

fn answers(got: &str) -> usize {
    got.matches("HTTP/1.1 ").count()
}

#[test]
fn a_connection_serves_more_than_one_request() {
    let s = site("keep", None);
    let host = format!("Host: localhost:{}\r\n", s.port);
    let post = format!("POST /api/index HTTP/1.1\r\n{host}X-Token: {TOKEN}\r\nContent-Length: 2\r\n\r\n{{}}");
    let two = format!("GET /core.js HTTP/1.1\r\n{host}\r\n{post}GET /app.js HTTP/1.1\r\n{host}Connection: close\r\n\r\n");
    let (got, _) = conversation(&s, two.as_bytes());
    assert_eq!(answers(&got), 3, "{}", &got[..got.len().min(400)]);
    // and left alone, it is closed
    let (got, took) = conversation(&s, format!("GET /nothing HTTP/1.1\r\n{host}\r\n").as_bytes());
    assert!(got.contains("404") && got.contains("Connection: close") && took < Duration::from_secs(5), "{got}");
    let (got, took) = conversation(&s, format!("GET / HTTP/1.1\r\n{host}\r\n").as_bytes());
    assert!(answers(&got) == 1 && took >= Duration::from_secs(8) && took < Duration::from_secs(20), "{took:?}");
    // half a request is not waited for
    let (got, took) = conversation(&s, b"GET / HTTP/1.1\r\nHost: loc");
    assert!(!got.contains("200 OK") && took < Duration::from_secs(20), "{took:?}");
}

#[test]
fn nothing_hidden_behind_a_refused_request_is_run() {
    let s = site("smuggle", None);
    let host = format!("Host: localhost:{}\r\n", s.port);
    let hidden = format!("GET /core.js HTTP/1.1\r\n{host}\r\n");
    let long = hidden.len();
    let cases = [
        // wrong token: its body, and what follows, must be dropped
        format!("POST /api/index HTTP/1.1\r\n{host}X-Token: no\r\nContent-Length: {long}\r\n\r\n{hidden}{hidden}"),
        format!("POST /api/index HTTP/1.1\r\n{host}X-Token: {TOKEN}\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n{hidden}"),
        format!("POST /api/index HTTP/1.1\r\n{host}Content-Length: 0\r\nContent-Length: {long}\r\n\r\n{hidden}"),
        format!("GET / HTTP/1.1\r\n{host}{host}\r\n{hidden}"),
        format!("GET / HTTP/1.1\r\nHost: elsewhere\r\n\r\n{hidden}"),
        format!("GET / HTTP/1.1\r\n{host}X-Big: {}\r\n\r\n{hidden}", "a".repeat(40_000)),
        format!("GET http://elsewhere/ HTTP/1.1\r\n{host}\r\n{hidden}"),
        format!("nonsense\r\n\r\n{hidden}"),
        // promises more than it may send
        format!("POST /api/index HTTP/1.1\r\n{host}X-Token: {TOKEN}\r\nContent-Length: 999999999\r\n\r\n{hidden}"),
    ];
    for case in cases {
        let (got, took) = conversation(&s, case.as_bytes());
        let shown = &case[..case.len().min(120)];
        assert!(answers(&got) <= 1 && !got.contains("200 OK"), "{shown}\n{got}");
        assert!(took < Duration::from_secs(15), "{shown} {took:?}");
    }
}

#[test]
fn many_open_connections_do_not_shut_you_out() {
    let s = site("crowd", None);
    let idle: Vec<TcpStream> = (0..110).map(|_| TcpStream::connect(("127.0.0.1", s.port)).unwrap()).collect();
    std::thread::sleep(Duration::from_millis(300));
    let (code, head, _) = s.get("/core.js", "");
    assert_eq!(code, 200);
    // past the point of keeping them, each is closed after its answer
    let (got, took) = conversation(&s, format!("GET / HTTP/1.1\r\nHost: localhost:{}\r\n\r\n", s.port).as_bytes());
    assert!(got.contains("Connection: close") && took < Duration::from_secs(5), "{head} {took:?}");
    drop(idle);
}

#[test]
fn a_large_file_comes_whole_and_in_parts() {
    let s = site("big", None);
    let bytes: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
    s.index();
    std::fs::write(s.base.join("share/big.mp4"), &bytes).unwrap();
    s.api("index_start", json!({ "mode": "update" }));
    while s.api("index", json!({}))["running"] == true {
        std::thread::sleep(Duration::from_millis(100));
    }
    let listing = s.api("list", json!({ "side": "current", "depth": 2 }));
    let id = listing["children"].as_array().unwrap().iter().find(|c| c["name"] == "big.mp4").unwrap()["ids"][0].clone();
    let link = s.api("preview", json!({ "id": id }))["url"].as_str().unwrap().to_string();
    let (code, _, body) = s.get(&link, "");
    assert_eq!((code, body.len()), (200, bytes.len()));
    assert!(body == bytes);
    let (code, head, body) = s.get(&link, "Range: bytes=1000000-1999999\r\n");
    assert_eq!(code, 206, "{head}");
    assert!(body == bytes[1_000_000..2_000_000]);
}

#[test]
fn the_tools_map_comes_from_saved_folder_totals() {
    let s = site("toolmap", None);
    std::fs::create_dir_all(s.base.join("share/other")).unwrap();
    std::fs::write(s.base.join("share/other/one.txt"), "the very same words").unwrap();
    std::fs::write(s.base.join("share/other/two.txt"), "alone").unwrap();
    std::fs::write(s.base.join("share/old/three.txt"), "the very same words").unwrap();
    std::fs::write(s.base.join("share/other/blank.dat"), "").unwrap();
    std::fs::write(s.base.join("share/other/take.wav"), "not really audio").unwrap();
    s.index();
    let ask = || s.api("tool_tree", json!({ "tool": "duplicates", "at": "", "depth": 3 }));
    let folder = |tree: &Value, path: &str| {
        tree["children"].as_array().unwrap().iter().find(|c| c["path"] == path).cloned().unwrap()
    };
    let tree = ask();
    let other = folder(&tree, "other");
    assert_eq!((other["count"].as_i64(), other["hit"].as_i64(), other["hitsize"].as_i64()), (Some(4), Some(1), Some(19)), "{tree}");
    // the other tabs count what their own lists find
    let hit = |tool: &str| {
        let tree = s.api("tool_tree", json!({ "tool": tool, "at": "", "depth": 3 }));
        (folder(&tree, "other")["hit"].as_i64().unwrap(), tree["hit"].as_i64().unwrap())
    };
    assert_eq!(hit("media").0, 1);
    assert!(hit("clean").0 >= 1, "the empty file");
    hit("organize");
    hit("projects");
    // an index from before duplicated bytes were counted gets them on the next start, without a re-index
    let con = sortwhale::db::connect(&s.base.join("c.db")).unwrap();
    con.execute("ALTER TABLE vd DROP COLUMN dupsize", []).unwrap();
    sortwhale::plan::Model::new(&con).unwrap();
    drop(con);
    assert_eq!(folder(&ask(), "other")["hitsize"], 19);
}
