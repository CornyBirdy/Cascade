//! "Compress to ZIP file" and "Extract all..." in a file's right-click menu,
//! as Windows 11's Explorer has them. Windows 11 draws those two from its
//! own new-style menu, which a shell menu read the classic way never holds,
//! so Cascade adds them and does the work with the `tar.exe` Windows ships
//! (it writes and reads zips). Runs on a thread of its own, hidden.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};

use crate::menu::{Entry, Item};

/// Menu ids of the two commands (clear of the shell's, which count up from 1).
pub const ZIP_ID: usize = 0x7FFF_FFE4;
pub const UNZIP_ID: usize = 0x7FFF_FFE5;

fn is_zip(p: &str) -> bool {
    p.to_lowercase().ends_with(".zip") && Path::new(p).is_file()
}

/// Adds Compress to ZIP file (and Extract all for a lone zip) to a file's
/// menu: Extract all after Open, Compress before Copy as path. Left alone
/// where the shell already offered them.
pub fn add_to_menu(entries: &mut Vec<Entry>, paths: &[String]) {
    if paths.is_empty() || paths.iter().any(|p| p.len() <= 3) {
        return; // a drive's menu
    }
    let has = |entries: &[Entry], needle: &str| {
        entries.iter().any(|e| matches!(e, Entry::Item(i) if i.text.to_lowercase().contains(needle)))
    };
    let mk = |id, text: &str, icon| {
        Entry::Item(Item { id, text: text.into(), icon, enabled: true, ..Default::default() })
    };
    let pos = |entries: &[Entry], t: &str| {
        entries.iter().position(|e| matches!(e, Entry::Item(i) if i.text.eq_ignore_ascii_case(t)))
    };
    if !has(entries, "compress to") {
        let at = pos(entries, "copy as path")
            .or_else(|| pos(entries, "properties").map(|p| p.saturating_sub(1)))
            .unwrap_or(entries.len());
        entries.insert(at, mk(ZIP_ID, "Compress to ZIP file", 0xE8B7));
    }
    if paths.len() == 1 && is_zip(&paths[0]) && !has(entries, "extract all") {
        let at = pos(entries, "open").map_or(0, |p| p + 1);
        entries.insert(at, mk(UNZIP_ID, "Extract all...", 0xF012));
    }
}

fn tar() -> PathBuf {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    Path::new(&root).join("System32").join("tar.exe")
}

fn run(args: &[&std::ffi::OsStr]) -> bool {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    std::process::Command::new(tar())
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .is_ok_and(|s| s.success())
}

/// Zips `paths` (all in one folder) into "<name>.zip" beside them: named
/// after the item if there's one, "Archive.zip" for several, as Explorer does.
pub fn compress(paths: &[String]) {
    let Some(first) = paths.first().map(PathBuf::from) else { return };
    let Some(dir) = first.parent().map(Path::to_path_buf) else { return };
    let stem = if paths.len() == 1 {
        first.file_stem().or(first.file_name()).map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
    } else {
        "Archive".into()
    };
    let Some(out) = crate::deskicons::free_name(&dir, &stem, ".zip") else { return };
    let names: Vec<std::ffi::OsString> =
        paths.iter().filter_map(|p| Path::new(p).file_name().map(|n| n.to_os_string())).collect();
    let (a, c, f, d) = ("-a".as_ref(), "-c".as_ref(), "-f".as_ref(), "-C".as_ref());
    let mut args: Vec<&std::ffi::OsStr> = vec![a, c, f, out.as_os_str(), d, dir.as_os_str()];
    args.extend(names.iter().map(|n| n.as_os_str()));
    let ok = run(&args);
    crate::config::log(&format!("archive: zip {} item(s) to {}: {ok}", paths.len(), out.display()));
    if !ok {
        let _ = std::fs::remove_file(&out);
    }
}

/// Extracts a zip into a new folder named after it, beside it.
pub fn extract(zip: &str) {
    let zip = PathBuf::from(zip);
    let (Some(dir), Some(stem)) = (zip.parent(), zip.file_stem()) else { return };
    let Some(dest) = crate::deskicons::free_name(dir, &stem.to_string_lossy(), "") else { return };
    if std::fs::create_dir(&dest).is_err() {
        return;
    }
    let (x, f, d) = ("-x".as_ref(), "-f".as_ref(), "-C".as_ref());
    let ok = run(&[x, f, zip.as_os_str(), d, dest.as_os_str()]);
    crate::config::log(&format!("archive: extract {} to {}: {ok}", zip.display(), dest.display()));
}
