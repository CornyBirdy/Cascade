//! Importing clips other apps saved into Cascade's clips folder
//! (`Videos\Cascade Clips\<Game>`), for the Clips app's Import window
//! (`apps::clipimport`): Steam's game recording (its pieces joined into one
//! MP4 by `fmp4`, nothing re-encoded) and Medal (ordinary MP4s, copied), or
//! any folder the user adds. The originals stay where they are.
//!
//! Screenshots too, copied into `Screenshots\<Game>` there: Steam's, Game
//! Bar's, and pictures in the folders added.
//!
//! What's been imported, the folders added and the Steam games' names are
//! remembered in `<clips>\.import.json` (hidden from the gallery: it lists
//! videos only).

pub mod scan;

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub use scan::{Found, How, Source};

/// WM_COPYDATA kind for a notch pop-up from the Import window (see `note`).
pub const COPY_NOTE: usize = 0x4349_4D50;

/// What the Import window remembers, in the clips folder.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct State {
    /// The `Found::key`s imported already.
    #[serde(default)]
    pub done: Vec<String>,
    /// Folders the user added to look in.
    #[serde(default)]
    pub folders: Vec<PathBuf>,
    /// Steam games' names by app id, once found.
    #[serde(default)]
    pub names: HashMap<String, String>,
}

impl State {
    fn path(root: &Path) -> PathBuf {
        root.join(".import.json")
    }

    pub fn load(root: &Path) -> State {
        std::fs::read_to_string(Self::path(root)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn save(&self, root: &Path) {
        if let Ok(text) = serde_json::to_string_pretty(self) {
            let p = Self::path(root);
            let _ = std::fs::write(&p, text);
            // Hidden, like the timeline's folder.
            unsafe {
                let _ = windows::Win32::Storage::FileSystem::SetFileAttributesW(
                    &HSTRING::from(p.as_os_str()),
                    windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_HIDDEN,
                );
            }
        }
    }
}

// ------------------------------------------------------------- where --

fn reg_string(root: HKEY, key: &str, value: &str) -> Option<String> {
    let mut buf = [0u16; 1024];
    let mut size = (buf.len() * 2) as u32;
    let ok = unsafe {
        RegGetValueW(
            root,
            &HSTRING::from(key),
            &HSTRING::from(value),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut _),
            Some(&mut size),
        )
        .is_ok()
    };
    if !ok {
        return None;
    }
    let n = buf.iter().position(|&c| c == 0).unwrap_or(0);
    Some(String::from_utf16_lossy(&buf[..n])).filter(|s| !s.is_empty())
}

/// Where Steam is installed.
pub fn steam_dir() -> Option<PathBuf> {
    let from_reg = reg_string(HKEY_CURRENT_USER, "Software\\Valve\\Steam", "SteamPath")
        .or_else(|| reg_string(HKEY_LOCAL_MACHINE, "SOFTWARE\\WOW6432Node\\Valve\\Steam", "InstallPath"))
        .map(|s| PathBuf::from(s.replace('/', "\\")));
    let fallback = std::env::var("ProgramFiles(x86)").ok().map(|p| PathBuf::from(p).join("Steam"));
    from_reg.into_iter().chain(fallback).find(|p| p.join("userdata").is_dir())
}

fn dirs_in(p: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(p).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect()
}

/// Steam's game recording folders: each account's `gamerecordings`, and
/// any other place Steam was told to record to (its `localconfig.vdf`).
pub fn steam_recordings(steam: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut add = |p: PathBuf| {
        let looks = p.join("clips").is_dir() || p.join("video").is_dir();
        if looks && !out.iter().any(|o| o.as_os_str().eq_ignore_ascii_case(p.as_os_str())) {
            out.push(p);
        }
    };
    for user in dirs_in(&steam.join("userdata")) {
        add(user.join("gamerecordings"));
        let Ok(cfg) = std::fs::read_to_string(user.join("config").join("localconfig.vdf")) else { continue };
        for line in cfg.lines() {
            let l = line.trim();
            let key = l.split('"').nth(1).unwrap_or("").to_ascii_lowercase();
            if !(key.contains("recordpath") || key.contains("recordingpath")) {
                continue;
            }
            for v in scan::vdf_values(l, l.split('"').nth(1).unwrap_or("")) {
                let p = PathBuf::from(v.replace('/', "\\"));
                add(p.join("gamerecordings"));
                add(p);
            }
        }
    }
    out
}

/// Steam's library folders (where games' `appmanifest_<id>.acf` are).
fn steam_libraries(steam: &Path) -> Vec<PathBuf> {
    let mut libs = vec![steam.to_path_buf()];
    let vdf = std::fs::read_to_string(steam.join("steamapps").join("libraryfolders.vdf")).unwrap_or_default();
    for p in scan::vdf_values(&vdf, "path") {
        let p = PathBuf::from(p);
        if !libs.iter().any(|l| l.as_os_str().eq_ignore_ascii_case(p.as_os_str())) {
            libs.push(p);
        }
    }
    libs
}

/// Where Medal may keep clips: its usual folders on each drive and in the
/// user's folders, and any folder its settings name.
pub fn medal_roots() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut add = |p: PathBuf| {
        if p.is_dir() && !out.iter().any(|o| o.as_os_str().eq_ignore_ascii_case(p.as_os_str())) {
            out.push(p);
        }
    };
    let drives = unsafe { windows::Win32::Storage::FileSystem::GetLogicalDrives() };
    for i in 0..26u32 {
        if drives & (1 << i) != 0 {
            let d = format!("{}:\\", (b'A' + i as u8) as char);
            // Only fixed drives (a slow network or empty card drive stalls).
            let kind = unsafe { windows::Win32::Storage::FileSystem::GetDriveTypeW(&HSTRING::from(d.as_str())) };
            if kind == 3 {
                add(PathBuf::from(&d).join("Medal"));
                add(PathBuf::from(&d).join("MedalTV"));
            }
        }
    }
    if let Ok(home) = std::env::var("USERPROFILE") {
        let home = PathBuf::from(home);
        add(home.join("Videos").join("Medal"));
        add(home.join("Medal"));
    }
    if let Some(v) = crate::apps::known_folder(&windows::Win32::UI::Shell::FOLDERID_Videos) {
        add(v.join("Medal"));
    }
    // Medal's settings (JSON files under %APPDATA%\Medal), two folders deep.
    if let Ok(app) = std::env::var("APPDATA") {
        let base = PathBuf::from(app).join("Medal");
        let mut dirs = vec![base.clone()];
        dirs.extend(dirs_in(&base));
        for d in dirs.iter().flat_map(|d| std::iter::once(d.clone()).chain(dirs_in(d))) {
            for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                let p = e.path();
                let small = e.metadata().is_ok_and(|m| m.len() < 4 << 20);
                if small && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("json")) {
                    if let Ok(text) = std::fs::read_to_string(&p) {
                        scan::medal_folders(&text).into_iter().for_each(&mut add);
                    }
                }
            }
        }
    }
    out
}

// ------------------------------------------------------------- names --

/// A Steam game's name: remembered, from its install, from a clip's title,
/// or from Steam's store (once, then remembered).
fn steam_name(appid: u32, libs: &[PathBuf], titles: &HashMap<u32, String>, state: &mut State) -> String {
    let key = appid.to_string();
    if let Some(n) = state.names.get(&key) {
        return n.clone();
    }
    let local = libs.iter().find_map(|l| {
        let acf = std::fs::read_to_string(l.join("steamapps").join(format!("appmanifest_{appid}.acf"))).ok()?;
        scan::acf_name(&acf)
    });
    // Non-Steam games added to Steam have ids from 2^31 up: the store doesn't know them.
    let online = || {
        if appid >= 0x8000_0000 {
            return None;
        }
        let url = format!("https://store.steampowered.com/api/appdetails?appids={appid}&filters=basic");
        let text = crate::http::get_text(&url)?;
        let v: serde_json::Value = serde_json::from_str(&text).ok()?;
        v.get(&key)?.get("data")?.get("name")?.as_str().map(str::to_string)
    };
    match local.or_else(|| titles.get(&appid).cloned()).or_else(online) {
        Some(n) => {
            state.names.insert(key, n.clone());
            n
        }
        None if appid >= 0x8000_0000 => "Non-Steam game".into(),
        None => format!("Steam game {appid}"),
    }
}

/// Everything there is to import, newest first, with games named. Reads
/// lengths of plain videos too (Media Foundation must be started).
pub fn find(root: &Path) -> (Vec<Found>, State) {
    let mut state = State::load(root);
    let mut all = Vec::new();
    let mut libs = Vec::new();
    let mut titles = HashMap::new();
    if let Some(steam) = steam_dir() {
        libs = steam_libraries(&steam);
        let found: Vec<Found> = steam_recordings(&steam).iter().flat_map(|r| scan::steam(r)).collect();
        titles =
            found.iter().filter(|f| !f.game.is_empty()).filter_map(|f| Some((f.appid?, f.game.clone()))).collect();
        all.extend(found);
        all.extend(dirs_in(&steam.join("userdata")).iter().flat_map(|u| scan::steam_shots(u)));
    }
    for r in medal_roots() {
        all.extend(scan::videos(&r, Source::Medal));
        all.extend(scan::pictures(&r.join("Screenshots"), Source::Medal));
    }
    if let Some(v) = crate::apps::known_folder(&windows::Win32::UI::Shell::FOLDERID_Videos) {
        all.extend(scan::pictures(&v.join("Captures"), Source::GameBar));
    }
    for r in state.folders.clone() {
        all.extend(scan::videos(&r, Source::Folder));
        all.extend(scan::pictures(&r, Source::Folder));
    }
    // Not Cascade's own clips folder, and each clip once.
    let own = root.to_string_lossy().to_lowercase();
    let mut seen = std::collections::HashSet::new();
    all.retain(|f| {
        let mine = matches!(&f.how, How::Copy(p) if p.to_string_lossy().to_lowercase().starts_with(&own));
        !mine && seen.insert(f.key.clone())
    });
    // The Steam games' names, each looked for once.
    let mut names: HashMap<u32, String> = HashMap::new();
    for f in &mut all {
        if f.game.is_empty() {
            if let Some(a) = f.appid {
                f.game = names.entry(a).or_insert_with(|| steam_name(a, &libs, &titles, &mut state)).clone();
            } else if f.source == Source::Steam {
                f.game = "Steam".into();
            }
        }
        if std::mem::take(&mut f.local) {
            f.when = crate::calendar::to_utc(f.when);
        }
        if let (How::Copy(p), None, false) = (&f.how, f.secs, f.shot) {
            f.secs = crate::clips::duration(p);
        }
    }
    all.sort_by_key(|f| std::cmp::Reverse(f.when));
    (all, state)
}

// ------------------------------------------------------------ import --

fn file_safe(s: &str) -> String {
    let clean: String = s.chars().map(|c| if "<>:\"/\\|?*".contains(c) || c.is_control() { ' ' } else { c }).collect();
    let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    clean.trim().trim_end_matches('.').to_string()
}

/// `dir\<base>.<ext>`, or with (2), (3)... if taken.
fn unique(dir: &Path, base: &str, ext: &str) -> PathBuf {
    let mut p = dir.join(format!("{base}.{ext}"));
    let mut n = 2;
    while p.exists() || part_of(&p).exists() {
        p = dir.join(format!("{base} ({n}).{ext}"));
        n += 1;
    }
    p
}

/// What `p` is called until it's whole.
fn part_of(p: &Path) -> PathBuf {
    let mut name = p.as_os_str().to_owned();
    name.push(".part");
    PathBuf::from(name)
}

/// Unix seconds as local "YYYY-MM-DD HH-MM-SS".
pub fn local_stamp(unix: i64) -> String {
    use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    let ft = (unix.max(0) as u64) * 10_000_000 + 116_444_736_000_000_000;
    let f = FILETIME { dwLowDateTime: ft as u32, dwHighDateTime: (ft >> 32) as u32 };
    let (mut utc, mut t) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        if FileTimeToSystemTime(&f, &mut utc).is_err() || SystemTimeToTzSpecificLocalTime(None, &utc, &mut t).is_err() {
            t = utc;
        }
    }
    format!("{:04}-{:02}-{:02} {:02}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

/// Where a found clip goes: its game's folder (a screenshot, the one in
/// Screenshots), under its own name or the game's and when.
pub fn target(f: &Found, root: &Path) -> PathBuf {
    let game = file_safe(&f.game);
    let game = if game.is_empty() { "Imported".to_string() } else { game };
    let dir = if f.shot { root.join(crate::clips::SHOTS).join(&game) } else { root.join(&game) };
    let base = match (&f.title, f.source) {
        (Some(t), _) if !file_safe(t).is_empty() => file_safe(t),
        _ => format!("{game} {}", local_stamp(f.when)),
    };
    // (Both eyes' views of a VR one: Clips tells it by that.)
    let vr = matches!(&f.how, How::Copy(p) if f.shot && f.title.is_none() && crate::clips::both_eyes(p).is_some());
    let base = if vr { base + crate::clips::BOTH_EYES } else { base };
    let base = if f.recording { format!("{base} (recording)") } else { base };
    let ext = match &f.how {
        How::Copy(p) if f.shot => p.extension().map(|e| e.to_string_lossy().to_lowercase()),
        _ => None,
    };
    unique(&dir, &base, ext.as_deref().unwrap_or("mp4"))
}

/// Copies `from` to `to`, telling `progress` how far (0 to 1); false from it stops.
fn copy(from: &Path, to: &Path, progress: &mut dyn FnMut(f64) -> bool) -> std::io::Result<()> {
    let mut src = std::fs::File::open(from)?;
    let len = src.metadata()?.len().max(1);
    let mut dst = std::fs::File::create(to)?;
    let mut buf = vec![0u8; 4 << 20];
    let mut done = 0u64;
    loop {
        let n = src.read(&mut buf)?;
        if n == 0 {
            break;
        }
        dst.write_all(&buf[..n])?;
        done += n as u64;
        if !progress(done as f64 / len as f64) {
            return Err(std::io::Error::new(std::io::ErrorKind::Interrupted, "stopped"));
        }
    }
    dst.flush()
}

/// Imports one found clip or screenshot into `root`; the new file's path.
/// It's written with `.part` after its name, and named only once it's whole.
pub fn import(f: &Found, root: &Path, progress: &mut dyn FnMut(f64) -> bool) -> Result<PathBuf, String> {
    let dst = target(f, root);
    if let Some(d) = dst.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let part = part_of(&dst);
    let mut side = crate::clips::Side {
        game: f.game.clone(),
        kind: if f.recording { "recording".into() } else { "clip".into() },
        ..Default::default()
    };
    let done = match &f.how {
        How::Copy(src) => copy(src, &part, progress).map_err(|e| e.to_string()),
        How::Steam { parts, marks } => {
            let mut list = Vec::new();
            for (dir, range) in parts {
                let (streams, _) = crate::fmp4::dash_folder(dir).map_err(|e| e.to_string())?;
                list.push(crate::fmp4::Part { streams, range: *range });
            }
            // Folders that don't match (a game changed its picture size) are joined one at a time: the first kept.
            let joined = crate::fmp4::join(&list, &part, progress)
                .or_else(|e| if list.len() > 1 { crate::fmp4::join(&list[..1], &part, progress) } else { Err(e) })
                .map_err(|e| e.to_string());
            joined.map(|j| {
                side.codec = j.codec.into();
                side.audio_tracks = vec!["Mix".into()];
                side.bookmarks = marks
                    .iter()
                    .map(|m| ((m - j.start) * 10.0).round() / 10.0)
                    .filter(|m| *m >= 0.0 && *m <= j.secs)
                    .collect();
            })
        }
    };
    if let Err(e) = done {
        let _ = std::fs::remove_file(&part);
        return Err(e);
    }
    std::fs::rename(&part, &dst).map_err(|e| {
        let _ = std::fs::remove_file(&part);
        e.to_string()
    })?;
    // Sorted in the gallery by when it was played, not when it was imported.
    if f.when > 0 {
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(f.when as u64);
        if let Ok(file) = std::fs::OpenOptions::new().write(true).open(&dst) {
            let _ = file.set_modified(t);
        }
    }
    if !f.shot {
        side.save(&dst);
    }
    Ok(dst)
}

// ------------------------------------------------------------- notch --

/// What a pop-up from the Import window is about.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Note {
    /// Done: `path` opens the clip.
    Done,
    Problem,
}

/// Shows `text` in the notch (Cascade's main window), as game capture's
/// pop-ups are; false if Cascade isn't running.
pub fn note(kind: Note, text: &str, path: Option<&Path>, ms: u32) -> bool {
    let Some(main) = crate::helper::main_window() else { return false };
    let k = match kind {
        Note::Done => "done",
        Note::Problem => "problem",
    };
    let line = format!("{k}\t{ms}\t{}\t{text}", path.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default());
    let wide: Vec<u16> = line.encode_utf16().collect();
    let cds = COPYDATASTRUCT { dwData: COPY_NOTE, cbData: (wide.len() * 2) as u32, lpData: wide.as_ptr() as *mut _ };
    let mut result = 0usize;
    unsafe {
        SendMessageTimeoutW(
            main,
            WM_COPYDATA,
            WPARAM(0),
            LPARAM(&cds as *const _ as isize),
            SMTO_ABORTIFHUNG | SMTO_NORMAL,
            2000,
            Some(&mut result),
        )
        .0 != 0
    }
}

/// The main window's side of `note`: (kind, text, clip, ms), if `cds` is one.
pub fn read_note(cds: &COPYDATASTRUCT) -> Option<(Note, String, Option<PathBuf>, u32)> {
    if cds.dwData != COPY_NOTE {
        return None;
    }
    let line = crate::run::copied_text(cds);
    let mut it = line.splitn(4, '\t');
    let kind = match it.next()? {
        "done" => Note::Done,
        _ => Note::Problem,
    };
    let ms = it.next()?.parse().unwrap_or(3000).clamp(800, 10_000);
    let path = it.next().filter(|p| !p.is_empty()).map(PathBuf::from);
    Some((kind, it.next().unwrap_or("").to_string(), path, ms))
}

/// The Import window, or opens it (`cascade.exe --clips-import`).
pub fn open_window() {
    unsafe {
        if let Ok(h) = FindWindowW(windows::core::w!("CascadeClipImport"), PCWSTR::null()) {
            if IsIconic(h).as_bool() {
                let _ = ShowWindow(h, SW_RESTORE);
            }
            let _ = SetForegroundWindow(h);
            return;
        }
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
    crate::appwin::launch(&["--clips-import"]);
}
