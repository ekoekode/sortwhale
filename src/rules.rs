//! What counts as a system file, cache, backup, project or library folder.
//!
//! The defaults are the lists the program always used. Changes are saved in the database as
//! overrides, so a newer version can add default entries without losing yours. Rules only
//! decide what is suggested or read; they never touch files. Protections stay in the code and
//! cannot be switched off here: a project package is never picked apart, a file a project
//! uses is never suggested, and a project that was not read protects the media beside it.
use rusqlite::{Connection, OptionalExtension};
use serde_json::{json, Map, Value};

use crate::Result;

pub struct Entry {
    pub id: &'static str,
    pub group: &'static str,
    pub label: &'static str,
    /// the indexing task that has to run again after this changes
    pub task: &'static str,
    /// how a project file of this type is opened, if it can be
    pub reader: Option<&'static str>,
    /// names, extensions or "name:Folder" pairs; empty for a plain on/off rule
    pub values: Vec<String>,
    pub enabled: bool,
    /// whether the list can be edited (a switch has none)
    pub list: bool,
}

pub struct Rules {
    pub entries: Vec<Entry>,
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn switch(id: &'static str, group: &'static str, task: &'static str, label: &'static str) -> Entry {
    Entry { id, group, label, task, reader: None, values: Vec::new(), enabled: true, list: false }
}

fn list(id: &'static str, group: &'static str, task: &'static str, label: &'static str, v: &[&str]) -> Entry {
    Entry { id, group, label, task, reader: None, values: strings(v), enabled: true, list: true }
}

fn kind(id: &'static str, label: &'static str, reader: Option<&'static str>, v: &[&str]) -> Entry {
    Entry { id, group: "projects", label, task: "projects", reader, values: strings(v), enabled: true, list: true }
}

impl Rules {
    pub fn defaults() -> Rules {
        let entries = vec![
            list("sys_names", "system", "candidates", "Operating system files", &[".ds_store", "thumbs.db", "desktop.ini"]),
            switch("sys_appledouble", "system", "candidates", "Mac resource files (._ names)"),
            list("cache_dirs", "system", "candidates", "Cache and preview folders", &["media cache", "media cache files",
                "peak files", "adobe premiere pro video previews", "adobe premiere pro audio previews", "render files"]),
            list("cache_ext", "system", "candidates", "Cache file types", &[".pek", ".cfa", ".pkf"]),
            switch("backup_detect", "backups", "candidates", "Computer backups"),
            switch("backup_personal", "backups", "candidates", "Personal folders in a backup"),
            switch("backup_downloads", "backups", "candidates", "Downloads folders in a backup"),
            list("installer_ext", "backups", "candidates", "Installers", &[".dmg", ".pkg", ".msi", ".exe", ".iso"]),
            switch("backup_caches", "backups", "candidates", "Cache folders in a backup"),
            switch("backup_system", "backups", "candidates", "System, applications and app data in a backup"),
            switch("dup_candidates", "duplicates", "candidates", "Identical copies"),
            switch("unused", "duplicates", "candidates", "Footage no project uses"),
            kind("type_premiere", "Premiere", Some("premiere"), &[".prproj"]),
            kind("type_fcpxml", "Final Cut XML", Some("fcpxml"), &[".fcpxml"]),
            kind("type_aftereffects", "After Effects", None, &[".aep", ".aepx"]),
            kind("type_davinci", "DaVinci Resolve", None, &[".drp"]),
            kind("type_protools", "Pro Tools", None, &[".ptx", ".ptf"]),
            kind("type_other", "Other project types", None, &[]),
            switch("slim_fcp", "slim", "slim", "Final Cut render, analysis, proxy, optimized and cache files"),
            Entry { enabled: false, ..switch("slim_logic_freeze", "slim", "slim", "Logic freeze files (need the same plug-ins to be made again)") },
            switch("move_backups", "moves", "moves", "Computer and drive backups"),
            switch("move_events", "moves", "moves", "Folders named with a date"),
            list("move_library", "moves", "moves", "Library folders",
                &["music:Music", "sfx:Music", "stock:Stock", "graphics:Graphics", "logos:Graphics", "templates:Templates", "fonts:Fonts"]),
        ];
        Rules { entries }
    }

    /// The defaults with your changes on top.
    pub fn load(con: &Connection) -> Result<Rules> {
        let mut rules = Rules::defaults();
        let saved: Option<String> =
            con.query_row("SELECT CAST(value AS TEXT) FROM meta WHERE key='rules'", [], |r| r.get(0)).optional()?;
        if let Some(Value::Object(changes)) = saved.and_then(|s| serde_json::from_str(&s).ok()) {
            for entry in &mut rules.entries {
                entry.apply(changes.get(entry.id));
            }
        }
        Ok(rules)
    }

    /// Change one rule and remember it. Returns the task that now needs to run again.
    pub fn set(con: &Connection, id: &str, change: &Value) -> Result<&'static str> {
        let mut rules = Rules::defaults();
        let task = rules.entries.iter().find(|e| e.id == id).ok_or("No such rule")?.task;
        let saved: Option<String> =
            con.query_row("SELECT CAST(value AS TEXT) FROM meta WHERE key='rules'", [], |r| r.get(0)).optional()?;
        let mut all: Map<String, Value> = match saved.and_then(|s| serde_json::from_str(&s).ok()) {
            Some(Value::Object(m)) => m,
            _ => Map::new(),
        };
        let entry = rules.entries.iter_mut().find(|e| e.id == id).ok_or("No such rule")?;
        entry.apply(all.get(id));
        entry.apply(Some(change));
        if entry.values.iter().any(|v| v.is_empty() || v.len() > 200 || v.contains(['/', '\0', '\n'])) {
            return Err("Names cannot be empty, contain / or be very long".into());
        }
        all.insert(id.to_string(), json!({ "enabled": entry.enabled, "values": entry.values }));
        con.execute("INSERT OR REPLACE INTO meta VALUES ('rules', ?1)", [Value::Object(all).to_string()])?;
        Ok(task)
    }

    pub fn json(&self) -> Value {
        self.entries
            .iter()
            .map(|e| json!({ "id": e.id, "group": e.group, "label": e.label, "task": e.task, "reader": e.reader,
                "values": e.values, "enabled": e.enabled, "list": e.list }))
            .collect::<Vec<_>>()
            .into()
    }

    /// How much of the index each rule matches right now: per value, the live files and
    /// folders and their size; for project types, how each project file was read.
    pub fn counts(&self, con: &Connection) -> Result<Value> {
        use std::collections::HashMap;
        let mut by_name: HashMap<String, Vec<(&str, String)>> = HashMap::new();
        let mut by_ext: Vec<(&str, String)> = Vec::new();
        for e in self.entries.iter().filter(|e| e.list && e.group != "projects") {
            for v in &e.values {
                let name = v.split_once(':').map_or(v.as_str(), |(n, _)| n);
                if name.starts_with('.') && e.id.ends_with("_ext") {
                    by_ext.push((e.id, name.to_string()));
                } else {
                    by_name.entry(name.to_string()).or_default().push((e.id, name.to_string()));
                }
            }
        }
        let mut found: HashMap<(&str, String), (i64, i64)> = HashMap::new();
        let mut kinds: HashMap<&str, [i64; 5]> = HashMap::new();
        let mut files = con.prepare("SELECT CAST(name AS TEXT), size FROM nodes WHERE present=1")?;
        let mut rows = files.query([])?;
        while let Some(row) = rows.next()? {
            let (name, size): (String, i64) = (row.get::<_, Option<String>>(0)?.unwrap_or_default().to_lowercase(), row.get(1)?);
            let mut hit = |id: &'static str, key: &str| {
                let c = found.entry((id, key.to_string())).or_default();
                c.0 += 1;
                c.1 += size;
            };
            for (id, key) in by_name.get(&name).into_iter().flatten() {
                hit(id, key);
            }
            for (id, ext) in &by_ext {
                if name.ends_with(ext.as_str()) {
                    hit(id, ext);
                }
            }
            if name.starts_with("._") {
                hit("sys_appledouble", "._*");
            }
            if let Some(t) = name.rfind('.').and_then(|i| self.project_type(&name[i..])) {
                kinds.entry(t.id).or_default()[0] += 1;
            }
        }
        let mut status = con.prepare("SELECT CAST(n.name AS TEXT), p.status FROM projects p JOIN nodes n ON n.id=p.node_id WHERE n.present=1")?;
        let mut rows = status.query([])?;
        while let Some(row) = rows.next()? {
            let name = row.get::<_, Option<String>>(0)?.unwrap_or_default().to_lowercase();
            let st: String = row.get(1)?;
            if let Some(t) = name.rfind('.').and_then(|i| self.project_type(&name[i..])) {
                let slot = ["read", "missing", "unreadable", "skipped"].iter().position(|x| *x == st);
                if let Some(i) = slot {
                    kinds.entry(t.id).or_default()[i + 1] += 1;
                }
            }
        }
        let mut out = Map::new();
        for e in self.entries.iter().filter(|e| e.group != "projects") {
            let mut one = Map::new();
            for v in &e.values {
                let key = v.split_once(':').map_or(v.as_str(), |(n, _)| n);
                let (n, bytes) = found.get(&(e.id, key.to_string())).copied().unwrap_or_default();
                one.insert(v.clone(), json!([n, bytes]));
            }
            if e.id == "sys_appledouble" {
                let (n, bytes) = found.get(&(e.id, "._*".to_string())).copied().unwrap_or_default();
                one.insert("._*".into(), json!([n, bytes]));
            }
            out.insert(e.id.to_string(), Value::Object(one));
        }
        for e in self.entries.iter().filter(|e| e.group == "projects") {
            let k = kinds.get(e.id).copied().unwrap_or_default();
            out.insert(e.id.to_string(), json!({ "found": k[0], "read": k[1], "missing": k[2], "unreadable": k[3], "skipped": k[4] }));
        }
        Ok(Value::Object(out))
    }

    fn entry(&self, id: &str) -> &Entry {
        self.entries.iter().find(|e| e.id == id).expect("a rule that exists")
    }

    pub fn on(&self, id: &str) -> bool {
        self.entry(id).enabled
    }

    /// Whether `name` (lower case) is in the list and the rule is on.
    pub fn has(&self, id: &str, name: &str) -> bool {
        let e = self.entry(id);
        e.enabled && e.values.iter().any(|v| v == name)
    }

    /// Folder-name rules: is any of these parts in the list.
    pub fn has_any(&self, id: &str, parts: &[&str]) -> bool {
        parts.iter().any(|p| self.has(id, p))
    }

    /// "music:Music" lists: the folder a name maps to.
    pub fn mapped(&self, id: &str, name: &str) -> Option<&str> {
        let e = self.entry(id);
        if !e.enabled {
            return None;
        }
        e.values.iter().find_map(|v| v.split_once(':').filter(|(n, _)| *n == name).map(|(_, to)| to))
    }

    /// The project type an extension (with its dot) belongs to, on or off.
    pub fn project_type(&self, ext: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.group == "projects" && e.values.iter().any(|v| v == ext))
    }

    /// A project file of any known type, whether or not it is switched on: switching a type
    /// off stops it being read, but its folder still counts as holding a project.
    pub fn is_project_ext(&self, ext: &str) -> bool {
        self.project_type(ext).is_some()
    }
}

impl Entry {
    fn apply(&mut self, saved: Option<&Value>) {
        let Some(saved) = saved else { return };
        if let Some(on) = saved["enabled"].as_bool() {
            self.enabled = on;
        }
        if self.list {
            if let Some(values) = saved["values"].as_array() {
                // names are compared in lower case; in "name:Folder" the folder keeps its case
                self.values = values
                    .iter()
                    .filter_map(|v| v.as_str())
                    .map(|v| match v.split_once(':') {
                        Some((name, to)) => format!("{}:{to}", name.to_lowercase()),
                        None => v.to_lowercase(),
                    })
                    .collect();
            }
        }
    }
}
