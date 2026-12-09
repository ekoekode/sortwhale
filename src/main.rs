use std::collections::HashSet;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use sortwhale::{analyze, bridge, db, projects, scan, server, Result};

const USE: &str = "Use:
  sortwhale scan <folder> <database>
  sortwhale serve <database> [--port 8765] [--host 127.0.0.1] [--password-file <file>]
      [--name <address>]... [--tls-cert <file> --tls-key <file>] [--claude-key-file <file>]
      [--allow-moves]                 (without it, Apply only checks)
      [--folder <folder>]             (the folder to index; fixed, not typed in the page)
  sortwhale mcp <https://address:port> [--ca <certificate>]     (for Claude Code; key from the macOS Keychain)";

fn index(root: &str, database: &str) -> Result<()> {
    let (con, root) = scan::open(Path::new(root), Path::new(database))?;
    scan::scan(&con, &root, &HashSet::new(), &mut |_| Ok(()))?;
    scan::hash_candidates(&con, &root, &mut |_| Ok(()))?;
    projects::read(&con, &root, &mut |_, _, _| Ok(()))?;
    analyze::find_candidates(&con)?;
    analyze::propose(&con)?;
    let files: i64 = con.query_row("SELECT COUNT(*) FROM nodes WHERE kind='file' AND present=1", [], |r| r.get(0))?;
    println!("{files} files indexed");
    Ok(())
}

/// Tie the database to the folder given at start, so it cannot be mistyped in the page. An index
/// that was pointed elsewhere and holds no files is set aside (renamed, not deleted).
fn use_folder(folder: &str, database: &Path) -> Result<()> {
    if database.exists() {
        let con = db::connect(database)?;
        let wrong: bool = con.query_row(
            "SELECT EXISTS(SELECT 1 FROM meta WHERE key='root' AND value<>?1)
               AND NOT EXISTS(SELECT 1 FROM nodes WHERE kind='file')",
            [std::fs::canonicalize(folder)?.as_os_str().as_bytes()],
            |r| r.get(0),
        )?;
        drop(con);
        if wrong {
            let mut aside = database.as_os_str().to_owned();
            aside.push(".empty");
            std::fs::rename(database, aside)?;
            println!("The earlier index held no files and was for another folder: set aside");
        }
    }
    scan::open(Path::new(folder), database)?;
    Ok(())
}

fn serve(database: &str, mut rest: std::slice::Iter<String>) -> Result<()> {
    let mut options = server::Options {
        db: PathBuf::from(database),
        host: [127, 0, 0, 1].into(),
        port: 8765,
        token: std::env::var("SORTWHALE_TOKEN").ok(),
        password: None,
        names: Vec::new(),
        tls: None,
        claude_key: None,
        allow_moves: false,
        pace: 0.0,
    };
    let (mut cert, mut key, mut folder) = (None, None, None);
    while let Some(flag) = rest.next() {
        if flag == "--allow-moves" {
            options.allow_moves = true;
            continue;
        }
        let value = rest.next().ok_or(USE)?;
        match flag.as_str() {
            "--port" => options.port = value.parse().map_err(|_| "Port is a number")?,
            "--host" => options.host = value.parse().map_err(|_| "Host is an IP address")?,
            "--password-file" => options.password = Some(std::fs::read_to_string(value)?.trim().to_string()),
            "--name" => options.names.push(value.clone()),
            "--claude-key-file" => options.claude_key = Some(std::fs::read_to_string(value)?.trim().to_string()),
            "--pace" => options.pace = value.parse::<f64>().ok().filter(|p| (0.0..=10.0).contains(p)).ok_or(USE)?,
            "--folder" => folder = Some(value.clone()),
            "--tls-cert" => cert = Some(PathBuf::from(value)),
            "--tls-key" => key = Some(PathBuf::from(value)),
            _ => return Err(USE.into()),
        }
    }
    options.tls = match (cert, key) {
        (Some(c), Some(k)) => Some((c, k)),
        (None, None) => None,
        _ => return Err("Give both --tls-cert and --tls-key".into()),
    };
    if let Some(folder) = folder {
        use_folder(&folder, &options.db)?;
    }
    let running = server::start_background(options)?;
    println!("Open {}", running.url);
    running.serve();
    Ok(())
}

fn run(args: &[String]) -> Result<()> {
    let mut args = args.iter();
    match (args.next().map(String::as_str), args.next()) {
        (Some("scan"), Some(root)) => match (args.next(), args.next()) {
            (Some(database), None) => index(root, database),
            _ => Err(USE.into()),
        },
        (Some("serve"), Some(database)) => serve(database, args),
        (Some("mcp"), Some(address)) => match (args.next().map(String::as_str), args.next(), args.next()) {
            (None, _, _) => bridge::run(address, None),
            (Some("--ca"), Some(ca), None) => bridge::run(address, Some(Path::new(ca))),
            _ => Err(USE.into()),
        },
        _ => Err(USE.into()),
    }
}

fn main() -> ExitCode {
    // SAFETY: only sets which permissions new files get. Databases hold file names: owner only.
    unsafe {
        libc::umask(0o077);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
