//! System and application files in Mac, Windows and Linux backups.
use std::collections::HashSet;
use std::fs;

use sortwhale::{analyze, scan};

#[test]
fn system_and_app_files_are_flagged_and_own_work_is_for_review() {
    let cases: &[(&str, &str)] = &[
        // Mac system disk
        ("mac/System/a", "system"),
        ("mac/private/a", "system"),
        ("mac/usr/lib/a", "system"),
        ("mac/Applications/X.app/a", "application"),
        ("mac/Library/Application Support/Vendor/a", "application"),
        ("mac/Library/Fonts/a.otf", "user_file"),
        ("mac/Users/ann/Library/Application Support/Vendor/a", "application"),
        ("mac/Users/ann/Library/Application Support/MobileSync/Backup/a", "user_file"),
        ("mac/Users/ann/Library/Application Support/Vendor/edit.prproj", "user_file"),
        ("mac/Users/ann/Library/Logs/a", "cache"),
        ("mac/Users/ann/.Trash/a", "junk"),
        ("mac/Users/ann/Projects/Library/a.wav", ""),
        ("mac/Users/ann/Footage/a.mov", ""),
        // Windows
        ("win/Windows/a", "system"),
        ("win/pagefile.sys", "system"),
        ("win/ProgramData/Vendor/a", "application"),
        ("win/Program Files/Vendor/a", "application"),
        ("win/$Recycle.Bin/a", "junk"),
        ("win/Users/bo/AppData/Local/Temp/a", "cache"),
        ("win/Users/bo/AppData/Roaming/Vendor/a", "application"),
        ("win/Users/bo/NTUSER.DAT", "system"),
        // Linux
        ("nix/usr/bin/a", "system"),
        ("nix/etc/a.conf", "user_file"),
        ("nix/var/www/a.html", "user_file"),
        ("nix/opt/tool/a", "application"),
        ("nix/home/cy/.cache/a", "cache"),
        ("nix/home/cy/work/a.mov", ""),
        // only a home folder: names like bin mean nothing there
        ("home/Desktop/a", "user_file"),
        ("home/Documents/b", "user_file"),
        ("home/Downloads/c", "download"),
        ("home/bin/script", ""),
        ("home/Library/Application Support/Vendor/a", "application"),
        // not a backup at all
        ("job/System/a", ""),
        ("job/Library/a", ""),
    ];
    let base = std::env::temp_dir().join(format!("sortwhale-backup-rules-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let root = base.join("share");
    for (i, (path, _)) in cases.iter().enumerate() {
        let full = root.join(path);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, vec![b'x'; i + 1]).unwrap(); // every size differs: no duplicates
    }
    let (con, root) = scan::open(&root, &base.join("c.db")).unwrap();
    scan::scan(&con, &root, &HashSet::new(), &mut |_| Ok(())).unwrap();
    analyze::find_candidates(&con).unwrap();
    let mut q = con
        .prepare("SELECT category FROM candidates c JOIN nodes n ON n.id=c.node_id WHERE n.path=?1")
        .unwrap();
    let wrong: Vec<String> = cases
        .iter()
        .filter_map(|(path, want)| {
            let got: Vec<String> = q.query_map([path.as_bytes()], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
            (got.join(",") != *want).then(|| format!("{path}: wanted '{want}', got '{}'", got.join(",")))
        })
        .collect();
    fs::remove_dir_all(&base).unwrap();
    assert!(wrong.is_empty(), "{wrong:#?}");
}
