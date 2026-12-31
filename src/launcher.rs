//! The Cascade launcher (Start menu replacement), laid out like Windows 11
//! with a sidebar: places and power on the left, pinned apps and recent
//! files in the middle, and every app A to Z on the right. Typing searches.
//!
//! The app list comes from the shell's AppsFolder, the same source the
//! Windows Start menu uses, so Store apps are included, plus the shortcuts
//! in both Start Menu\Programs folders read directly (AppsFolder lags).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{Instant, SystemTime};

use windows::core::{Result, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, SendInput, SetFocus, TrackMouseEvent, INPUT, INPUT_MOUSE, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::backdrop::Backdrop;
use crate::config::Config;
use crate::dock::Dock;
use crate::gfx::{Align, Color, Gfx, Layer, Painter};
use crate::msg;
use crate::shell::Power;
use crate::smart::{self, Answer};
use crate::spring::Spring;
use crate::theme;
use crate::tools::{self, text as ttext};
use windows::Win32::Graphics::DirectWrite::IDWriteTextFormat;

/// Sidebar width (when shown), and the slim icon rail it shrinks to.
const SIDE: f32 = 184.0;
const RAIL: f32 = 52.0;
const CELL_W: f32 = 90.0;
const CELL_H: f32 = 84.0;
/// All-apps column width (wider when it has the menu to itself).
const RIGHT_W: f32 = 220.0;
const ALONE_W: f32 = 300.0;
const PAD: f32 = 16.0;
const TOP: f32 = 76.0;
const LIST_ROW: f32 = 34.0;
const RESULT_ROW: f32 = 46.0;
const RECENT_ROW: f32 = 46.0;
/// A package card's row in the left column, and the most it shows.
const CARD_ROW: f32 = 40.0;
const CARD_ROWS: usize = 5;
const SIDE_ROW: f32 = 38.0;
/// The Tools page: a tile's size, and where its grid starts (under the chips).
const TILE_W: f32 = 96.0;
const TILE_H: f32 = 86.0;
const TOOLS_TOP: f32 = TOP + 66.0;
const CAT_ROW: f32 = 30.0;
/// The Tools section in the left column: a tile's height, and a category's heading.
const COL_TILE_H: f32 = 80.0;
const COL_CAT: f32 = 24.0;

/// The account picture's size in pixels (drawn at 28 layout units, so sharp up to 225% scaling).
const AVATAR_PX: u32 = 64;

/// Opens Cascade's settings window (listed with the apps).
pub const SETTINGS_TARGET: &str = "cascade:settings";
/// Cascade's own apps in Start: (name, target, the flag that starts them).
pub const OWN_APPS: [(&str, &str, &str); 12] = [
    ("Files", "cascade:files", "--files"),
    ("Disk Viewer", "cascade:disk", "--disk"),
    ("Calculator", "cascade:calc", "--calc"),
    ("Camera", "cascade:camera", "--camera"),
    ("Notepad", "cascade:notepad", "--notepad"),
    ("Clock", "cascade:clock", "--clock"),
    ("Media Player", "cascade:player", "--player"),
    ("Sound Recorder", "cascade:soundrec", "--soundrec"),
    ("Clips", "cascade:clips", "--clips"),
    ("Paint", "cascade:paint", "--paint"),
    ("Snip", "cascade:snip", "--snip"),
    ("Quick Share", "cascade:quickshare", "--quickshare-send"),
];

/// Sidebar places: label, what to open, glyph.
const PLACES: [(&str, &str, Glyph); 8] = [
    ("Settings", "ms-settings:", Glyph::Gear),
    ("File Explorer", "explorer.exe", Glyph::Folder),
    ("Downloads", "shell:Downloads", Glyph::Download),
    ("Documents", "shell:Personal", Glyph::Document),
    ("Pictures", "shell:My Pictures", Glyph::Picture),
    ("Music", "shell:My Music", Glyph::Music),
    ("Videos", "shell:My Video", Glyph::Video),
    ("Network", "ms-settings:network", Glyph::Globe),
];

pub struct AppEntry {
    pub name: String,
    /// Launch / icon target: `shell:AppsFolder\<id>`.
    pub target: String,
}

#[derive(Clone)]
pub struct RecentFile {
    name: String,
    path: String,
    when: SystemTime,
    /// How long ago, as shown ("5m ago"): worked out when the menu opens.
    ago: String,
}

/// The power menu's entries, in order (a rule is drawn before Restart).
const POWER_ITEMS: [(&str, Power); 5] = [
    ("Lock", Power::Lock),
    ("Sleep", Power::Sleep),
    ("Sign out", Power::SignOut),
    ("Restart", Power::Restart),
    ("Shut down", Power::ShutDown),
];
const POWER_ROW: f32 = 34.0;
const POWER_W: f32 = 156.0;

/// The "go to letter" grid: # then A to Z.
const LETTERS: [char; 27] = [
    '#', 'A', 'B', 'C', 'D', 'E', 'F', 'G', 'H', 'I', 'J', 'K', 'L', 'M', 'N', 'O', 'P', 'Q', 'R', 'S', 'T', 'U', 'V',
    'W', 'X', 'Y', 'Z',
];

#[derive(Clone, Copy)]
enum Row {
    Letter(char),
    App(usize),
    /// A search answer (see `smart`), by its place in `Launcher::answers`.
    Answer(usize),
}

// ------------------------------------------------------------- app list --

/// Lists every app in the Start menu on a worker thread; posts `msg::APPS`.
pub fn spawn_scan() {
    std::thread::spawn(|| unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let list = scan().unwrap_or_default();
        let ptr = Box::into_raw(Box::new(list));
        if !msg::post(msg::APPS, 0, ptr as isize) {
            drop(Box::from_raw(ptr));
        }
    });
}

unsafe fn take(p: PWSTR) -> String {
    let s = p.to_string().unwrap_or_default();
    CoTaskMemFree(Some(p.0 as *const _));
    s
}

unsafe fn scan() -> Result<Vec<AppEntry>> {
    let folder: IShellItem = SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)?;
    let items: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems)?;
    // Cascade's own apps first: where Windows has one of the same name (its
    // Calculator, Camera...: Store apps, which shell mode can't run), Cascade's stays.
    let mut out: Vec<AppEntry> =
        OWN_APPS.iter().map(|(name, target, _)| AppEntry { name: (*name).into(), target: (*target).into() }).collect();
    loop {
        let mut batch = [None; 1];
        let mut fetched = 0u32;
        if items.Next(&mut batch, Some(&mut fetched)).is_err() || fetched == 0 {
            break;
        }
        let Some(item) = batch[0].take() else { break };
        let (Ok(name), Ok(id)) =
            (item.GetDisplayName(SIGDN_NORMALDISPLAY), item.GetDisplayName(SIGDN_PARENTRELATIVEPARSING))
        else {
            continue;
        };
        let (name, id) = (take(name), take(id));
        let lower = name.to_lowercase();
        let id_lower = id.to_lowercase();
        // Skip uninstallers, readmes and web links that clutter "All apps",
        // and our own settings shortcut (it is built in below).
        if name.is_empty()
            || lower.starts_with("uninstall")
            || lower == "cascade settings"
            || [".txt", ".chm", ".pdf", ".html", ".htm", ".url", ".rtf"].iter().any(|e| id_lower.ends_with(e))
        {
            continue;
        }
        out.push(AppEntry { name, target: format!("shell:AppsFolder\\{id}") });
    }
    // The shell's AppsFolder lags behind the Start Menu folders (a freshly
    // installed app can be missing for a long while), so read the shortcuts
    // there directly too. They come after the AppsFolder entries, which win
    // when both list the same name.
    for (name, path) in start_folder_shortcuts() {
        out.push(AppEntry { name, target: path });
    }
    out.push(AppEntry { name: "Cascade Settings".into(), target: SETTINGS_TARGET.into() });
    out.sort_by_key(|a| a.name.to_lowercase());
    out.dedup_by(|a, b| a.name.eq_ignore_ascii_case(&b.name));
    Ok(out)
}

/// The file behind a Start entry (`target` as `AppEntry` has it): a shortcut's
/// program, a program's own path, or, for an AppsFolder entry, the Start Menu
/// shortcut of that name. Only a path that exists comes back.
pub fn file_location(target: &str, name: &str) -> Option<String> {
    use std::path::Path;
    if target.starts_with("cascade") {
        return None;
    }
    let exists = |p: &str| Path::new(p).exists().then(|| p.to_string());
    let from_link = |lnk: &str| -> Option<String> {
        unsafe { crate::shellmode::link_target(Path::new(lnk)) }.and_then(|t| exists(&t)).or_else(|| exists(lnk))
    };
    if !target.to_ascii_lowercase().starts_with("shell:appsfolder\\") {
        return if target.to_ascii_lowercase().ends_with(".lnk") { from_link(target) } else { exists(target) };
    }
    let id = &target[17..];
    // `{known folder GUID}\rest`: a program in Program Files and the like.
    if let Some((guid, rest)) = id.strip_prefix('{').and_then(|r| r.split_once("}\\")) {
        if let Ok(g) = windows::core::GUID::try_from(format!("{{{guid}}}").as_str()) {
            unsafe {
                if let Ok(dir) = SHGetKnownFolderPath(&g, KF_FLAG_DEFAULT, None) {
                    let dir = take(dir);
                    if let Some(p) = exists(&format!("{}\\{rest}", dir.trim_end_matches('\\'))) {
                        return Some(p);
                    }
                }
            }
        }
    }
    if let Some(p) = exists(id) {
        return Some(p);
    }
    // The entry's shortcut in the Start Menu folders.
    start_folder_shortcuts().into_iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).and_then(|(_, lnk)| from_link(&lnk))
}

/// Every shortcut under the per-user and all-users Start Menu\Programs
/// folders: (display name, path of the .lnk).
pub(crate) fn start_folder_shortcuts() -> Vec<(String, String)> {
    let mut roots = Vec::new();
    for var in ["APPDATA", "ProgramData"] {
        if let Some(base) = std::env::var_os(var) {
            roots.push(std::path::PathBuf::from(base).join(r"Microsoft\Windows\Start Menu\Programs"));
        }
    }
    let mut out = Vec::new();
    let mut stack = roots;
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let path = e.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let is_lnk = path.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk"));
            let Some(name) = path.file_stem().map(|n| n.to_string_lossy().into_owned()) else { continue };
            if is_lnk && !name.to_lowercase().starts_with("uninstall") && !name.eq_ignore_ascii_case("cascade settings")
            {
                out.push((name, path.to_string_lossy().into_owned()));
            }
        }
    }
    out
}

/// What a Start-menu answer opens to show a page of Cascade's settings: this, then the page's number.
pub const SETTINGS_PAGE: &str = "cascade-settings:";

/// The newest file search asked for. A worker whose search is no longer the
/// newest (you typed on) stops and posts nothing.
static LATEST_SEARCH: AtomicU32 = AtomicU32::new(0);

fn stale(generation: u32) -> bool {
    LATEST_SEARCH.load(Ordering::Relaxed) != generation
}

/// How long typing must pause before a search starts, so a run of keys
/// asks once, not once a key.
const SEARCH_SETTLE: std::time::Duration = std::time::Duration::from_millis(90);
/// Most rows a typed path or a file search offers.
const FILE_ROWS: usize = 6;
const PATH_ROWS: usize = 8;

/// Whether `q` reads as a path rather than a name: `C:\x`, `C:/x`, `\\server\share`,
/// `~`, `~\x` or `%VAR%\x`.
fn path_like(q: &str) -> bool {
    let q = q.trim().trim_matches('"');
    let b = q.as_bytes();
    (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/'))
        || (b.len() >= 3 && q.starts_with("\\\\") && !q.starts_with("\\\\?"))
        || q == "~"
        || q.starts_with("~\\")
        || q.starts_with("~/")
        || (q.starts_with('%') && q[1..].contains('%'))
}

/// A typed path with `~` and `%VAR%` filled in.
fn expand_path(q: &str) -> String {
    let q = q.trim().trim_matches('"');
    let mut s = match q.strip_prefix('~') {
        Some(rest) => format!("{}{rest}", std::env::var("USERPROFILE").unwrap_or_default()),
        None => q.to_string(),
    };
    // %VAR% by hand (the shell's own expansion needs a buffer dance for nothing).
    let mut from = 0;
    while let Some(i) = s[from..].find('%').map(|i| from + i) {
        let Some(j) = s[i + 1..].find('%').map(|j| i + 1 + j) else { break };
        match std::env::var_os(&s[i + 1..j]) {
            Some(v) => {
                let v = v.to_string_lossy().into_owned();
                s = format!("{}{}{}", &s[..i], v, &s[j + 1..]);
                from = i + v.len();
            }
            None => from = j + 1,
        }
    }
    s.replace('/', "\\")
}

/// What a typed path offers: the path itself if it exists, then (for a
/// folder written with a closing slash) what's inside it, or (for a path
/// still being typed) its neighbours that start the same way. Folders first.
fn path_hits(q: &str, generation: u32) -> Vec<(String, String)> {
    use std::path::Path;
    let full = expand_path(q);
    let name_of = |p: &Path| {
        p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.to_string_lossy().into_owned())
    };
    let mut out: Vec<(String, String)> = Vec::new();
    let p = Path::new(&full);
    let dir_form = full.ends_with('\\');
    let list = |dir: &Path, prefix: &str, out: &mut Vec<(String, String)>| {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        let prefix = prefix.to_lowercase();
        let mut found: Vec<(bool, String, String)> = Vec::new();
        // Capped, so a folder of a million files can't hold the search up.
        for e in rd.flatten().take(3000) {
            if stale(generation) {
                return;
            }
            let n = e.file_name().to_string_lossy().into_owned();
            if !prefix.is_empty() && !n.to_lowercase().starts_with(&prefix) {
                continue;
            }
            let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
            found.push((!is_dir, n.to_lowercase(), e.path().to_string_lossy().into_owned()));
            if found.len() >= 400 {
                break;
            }
        }
        found.sort();
        for (_, _, path) in found.into_iter().take(PATH_ROWS) {
            out.push((name_of(Path::new(&path)), path));
        }
    };
    if p.exists() {
        out.push((name_of(p), full.clone()));
        if dir_form && p.is_dir() {
            list(p, "", &mut out);
        }
    } else if let Some(parent) = p.parent().filter(|d| !d.as_os_str().is_empty()) {
        if let Some(leaf) = p.file_name() {
            list(parent, &leaf.to_string_lossy(), &mut out);
        }
    }
    out
}

/// Looks for what the Start menu's search box holds, on a thread of its
/// own: a typed path is checked on disk, anything else is a file search
/// (instant index when it's on, Windows' search index otherwise). Posts
/// `msg::FILES` with the first few. A newer call cancels this one.
pub fn spawn_files(query: String, generation: u32) {
    LATEST_SEARCH.store(generation, Ordering::Relaxed);
    std::thread::spawn(move || unsafe {
        let post = |found: Vec<(String, String)>| {
            if stale(generation) {
                return;
            }
            let ptr = Box::into_raw(Box::new((generation, found)));
            if !msg::post(msg::FILES, 0, ptr as isize) {
                drop(Box::from_raw(ptr));
            }
        };
        std::thread::sleep(SEARCH_SETTLE);
        if stale(generation) {
            return;
        }
        if path_like(&query) {
            post(path_hits(&query, generation));
            return;
        }
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        // Instant search, when it's on: every drive, in milliseconds.
        if let Some(hits) = crate::fileindex::search(&query, "", FILE_ROWS) {
            if !hits.is_empty() || crate::fileindex::ready() {
                post(
                    hits.into_iter()
                        .map(|h| (h.path.rsplit('\\').next().unwrap_or(&h.path).to_string(), h.path))
                        .collect(),
                );
                return;
            }
        }
        // A moment more for Windows' (slower) search: a newer search makes this one moot.
        std::thread::sleep(std::time::Duration::from_millis(160));
        if stale(generation) {
            return;
        }
        post(search_files(&query, generation));
    });
}

unsafe fn search_files(query: &str, generation: u32) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let Some(home) = std::env::var_os("USERPROFILE") else { return out };
    let target = format!(
        "search-ms:query={}&crumb=location:{}",
        crate::shell::uri_escape(query),
        crate::shell::uri_escape(&home.to_string_lossy())
    );
    let item: Result<IShellItem> = SHCreateItemFromParsingName(&windows::core::HSTRING::from(target), None);
    let Ok(folder) = item else { return out };
    let Ok(items) = folder.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems) else { return out };
    let start = Instant::now();
    while out.len() < FILE_ROWS && !stale(generation) && start.elapsed() < std::time::Duration::from_millis(2500) {
        let mut batch = [None; 1];
        let mut fetched = 0u32;
        if items.Next(&mut batch, Some(&mut fetched)).is_err() || fetched == 0 {
            break;
        }
        let Some(it) = batch[0].take() else { break };
        let (Ok(name), Ok(path)) = (it.GetDisplayName(SIGDN_NORMALDISPLAY), it.GetDisplayName(SIGDN_FILESYSPATH))
        else {
            continue;
        };
        out.push((take(name), take(path)));
    }
    out
}

/// Reads the recent files on a worker thread; posts `msg::RECENT`. The menu
/// shows the last list it got, so opening it never waits on the folder.
pub fn spawn_recent() {
    std::thread::spawn(|| {
        let ptr = Box::into_raw(Box::new(load_recent(RECENT_KEPT)));
        if !msg::post(msg::RECENT, 0, ptr as isize) {
            drop(unsafe { Box::from_raw(ptr) });
        }
    });
}

/// "Just now", "5m ago", "3h ago", "2d ago".
fn ago(t: SystemTime) -> String {
    let secs = SystemTime::now().duration_since(t).map(|d| d.as_secs()).unwrap_or(0);
    match secs {
        0..60 => "Just now".to_string(),
        60..3600 => format!("{}m ago", secs / 60),
        3600..86400 => format!("{}h ago", secs / 3600),
        _ => format!("{}d ago", secs / 86400),
    }
}

/// Recent files read: the column shows the first `RECENT_SHOWN`, search looks through all.
const RECENT_KEPT: usize = 40;
const RECENT_SHOWN: usize = 8;

/// Recently opened files, newest first (from the shell's Recent folder).
fn load_recent(max: usize) -> Vec<RecentFile> {
    let Some(appdata) = std::env::var_os("APPDATA") else { return Vec::new() };
    let dir = std::path::PathBuf::from(appdata).join("Microsoft\\Windows\\Recent");
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut files: Vec<(SystemTime, std::path::PathBuf)> = entries
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    files.sort_by_key(|a| std::cmp::Reverse(a.0));
    files
        .into_iter()
        .take(max)
        .map(|(t, p)| {
            let name = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            RecentFile { name, path: p.to_string_lossy().into_owned(), when: t, ago: ago(t) }
        })
        .collect()
}

// ------------------------------------------------------- launch counts --

/// How often each app was started from the menu, so a search lists the ones
/// you use most first. Kept in `launches.txt` (one `count<TAB>target` a line).
static LAUNCHES: Mutex<Option<HashMap<String, u32>>> = Mutex::new(None);
/// A count past this halves them all, so what you used lately outweighs what
/// you used long ago.
const LAUNCH_CAP: u32 = 200;

fn launches_path() -> std::path::PathBuf {
    crate::config::dir().join("launches.txt")
}

fn with_launches<R>(f: impl FnOnce(&mut HashMap<String, u32>) -> R) -> R {
    let mut guard = LAUNCHES.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(|| {
        let text = std::fs::read_to_string(launches_path()).unwrap_or_default();
        text.lines()
            .filter_map(|l| {
                let (n, target) = l.split_once('\t')?;
                Some((target.to_string(), n.parse().ok()?))
            })
            .collect()
    });
    f(map)
}

fn launches_of(target: &str) -> u32 {
    with_launches(|m| m.get(target).copied().unwrap_or(0))
}

fn record_launch(target: &str) {
    let text = with_launches(|m| {
        let n = m.entry(target.to_string()).or_insert(0);
        *n += 1;
        if *n > LAUNCH_CAP {
            for v in m.values_mut() {
                *v /= 2;
            }
            m.retain(|_, v| *v > 0);
        }
        m.iter().map(|(t, n)| format!("{n}\t{t}\n")).collect::<String>()
    });
    let _ = std::fs::create_dir_all(crate::config::dir());
    let _ = std::fs::write(launches_path(), text);
}

// ------------------------------------------------------- what you pick --

/// What you picked for each thing you searched: search "vs", open Visual
/// Studio Code, and next time "vs" (or "v", or "vsc") lists it first. Kept
/// in `picks.txt` (one `count<TAB>query<TAB>target` a line).
static PICKS: Mutex<Option<Vec<(String, String, u32)>>> = Mutex::new(None);
/// Most remembered; past it the least picked are forgotten.
const PICKS_MAX: usize = 400;

fn picks_path() -> std::path::PathBuf {
    crate::config::dir().join("picks.txt")
}

fn with_picks<R>(f: impl FnOnce(&mut Vec<(String, String, u32)>) -> R) -> R {
    let mut guard = PICKS.lock().unwrap_or_else(|e| e.into_inner());
    let list = guard.get_or_insert_with(|| {
        let text = std::fs::read_to_string(picks_path()).unwrap_or_default();
        text.lines()
            .filter_map(|l| {
                let mut parts = l.splitn(3, '\t');
                let n = parts.next()?.parse().ok()?;
                Some((parts.next()?.to_string(), parts.next()?.to_string(), n))
            })
            .collect()
    });
    f(list)
}

/// How strongly `target` was picked for searches like `query`: what you
/// typed then and what you've typed now, one the start of the other.
fn picked(query: &str, target: &str) -> u32 {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return 0;
    }
    with_picks(|list| {
        list.iter()
            .filter(|(pq, t, _)| t == target && (pq.starts_with(&q) || q.starts_with(pq.as_str())))
            // The same words count most; a longer or shorter search less.
            .map(|(pq, _, n)| if *pq == q { n * 4 } else { *n })
            .sum()
    })
}

fn record_pick(query: &str, target: &str) {
    let q = query.trim().to_lowercase();
    if q.is_empty() || q.contains('\t') {
        return;
    }
    let text = with_picks(|list| {
        // What you pick now outweighs what you picked before for the same
        // words, so a wrong pick long ago doesn't keep the top place.
        for p in list.iter_mut().filter(|(pq, t, _)| *pq == q && t != target) {
            p.2 /= 2;
        }
        list.retain(|p| p.2 > 0);
        match list.iter_mut().find(|(pq, t, _)| *pq == q && t == target) {
            Some(p) => p.2 += 2,
            None => list.push((q.clone(), target.to_string(), 2)),
        }
        if list.len() > PICKS_MAX {
            list.sort_by_key(|p| std::cmp::Reverse(p.2));
            list.truncate(PICKS_MAX * 3 / 4);
        }
        list.iter().map(|(q, t, n)| format!("{n}\t{q}\t{t}\n")).collect::<String>()
    });
    let _ = std::fs::create_dir_all(crate::config::dir());
    let _ = std::fs::write(picks_path(), text);
}

/// Reads the Wi-Fi network and its password on a thread (it can take a
/// moment); posts `msg::TOOL` with a boxed `(generation, Option<Network>)`.
fn spawn_wifi(generation: u32) {
    std::thread::spawn(move || {
        let net = tools::wifi::current();
        let ptr = Box::into_raw(Box::new((generation, net)));
        if !msg::post(msg::TOOL, 0, ptr as isize) {
            drop(unsafe { Box::from_raw(ptr) });
        }
    });
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// The local time zone, in minutes east of UTC (from the clock's local and UTC times).
fn local_offset_min() -> i32 {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};
    use windows::Win32::System::Time::SystemTimeToFileTime;
    unsafe {
        let (local, utc) = (GetLocalTime(), GetSystemTime());
        let (mut a, mut b) = (FILETIME::default(), FILETIME::default());
        if SystemTimeToFileTime(&local, &mut a).is_err() || SystemTimeToFileTime(&utc, &mut b).is_err() {
            return 0;
        }
        let t = |f: FILETIME| (f.dwHighDateTime as i64) << 32 | f.dwLowDateTime as i64;
        // 100 ns ticks, rounded to the nearest minute.
        ((t(a) - t(b)) as f64 / 600_000_000.0).round() as i32
    }
}

/// A category's colour on the Tools page.
fn cat_colour(c: tools::Cat) -> Color {
    match c {
        tools::Cat::Pictures => Color(0.25, 0.55, 0.95, 1.0),
        tools::Cat::Text => Color(0.95, 0.68, 0.2, 1.0),
        tools::Cat::Developer => Color(0.6, 0.45, 0.95, 1.0),
        tools::Cat::Files => Color(0.15, 0.7, 0.65, 1.0),
        tools::Cat::Audio => Color(0.93, 0.38, 0.6, 1.0),
        tools::Cat::Video => Color(0.93, 0.33, 0.3, 1.0),
        tools::Cat::Pc => Color(0.35, 0.75, 0.4, 1.0),
        tools::Cat::Packages => Color(0.55, 0.55, 0.62, 1.0),
    }
}

/// Lower is better; None = no match.
fn score(name: &str, query: &str) -> Option<u32> {
    let n = name.to_lowercase();
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Some(0);
    }
    if n.starts_with(&q) {
        return Some(0);
    }
    if n.split(|c: char| !c.is_alphanumeric()).any(|w| w.starts_with(&q)) {
        return Some(1);
    }
    if n.contains(&q) {
        return Some(2);
    }
    // Letters in order, e.g. "vsc" -> "Visual Studio Code".
    let mut chars = n.chars();
    q.chars().all(|qc| qc == ' ' || chars.any(|c| c == qc)).then_some(3)
}

/// The icon an answer shows, where it has one: Settings' for a setting, the
/// program's for a command (Device Manager's), the file's for a file.
fn answer_icon(a: &Answer) -> Option<String> {
    let settings = || Some(crate::appwin::own_app_id("Cascade.Settings"));
    match (&a.kind, &a.run) {
        (smart::Kind::Setting, _) => settings(),
        (smart::Kind::Command, smart::Run::Open(t)) if t.starts_with("ms-settings:") => settings(),
        (smart::Kind::Command, smart::Run::Open(t)) => {
            if t.contains('\\') {
                return Some(t.clone());
            }
            let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
            let path = format!("{root}\\System32\\{t}");
            std::path::Path::new(&path).exists().then_some(path)
        }
        (smart::Kind::File, smart::Run::Open(p)) => Some(p.clone()),
        _ => None,
    }
}

fn letter_of(name: &str) -> char {
    match name.chars().next() {
        Some(c) if c.is_alphabetic() => c.to_uppercase().next().unwrap_or(c),
        _ => '#',
    }
}

// ------------------------------------------------------------- launcher --

#[derive(Clone, Copy, PartialEq)]
pub enum Target {
    Pinned(usize),
    App(usize),
    Recent(usize),
    Place(usize),
    Profile,
    Settings,
    /// The Clips button in the footer (only while game clips are on).
    Clips,
    Power,
    /// A letter heading in All apps (opens the go-to-letter grid).
    Header(char),
    /// A letter in the grid.
    Jump(char),
    /// The grid's backdrop (a click closes it).
    JumpBg,
    PowerItem(usize),
    /// A search answer: a sum, conversion, command or web search.
    Answer(usize),
    /// The power menu's backdrop (a click closes it).
    PowerBg,
    /// The sidebar's expand / collapse button.
    Burger,
    /// The expanded sidebar's backdrop (swallows clicks).
    SideBg,
    /// The Tools button at the top of the home page (opens the Tools page).
    ToolsButton,
    /// Back from the Tools page, or from a tool.
    ToolBack,
    /// A category on the Tools page (scrolls to it).
    ToolChip(usize),
    /// A tool, by its place in `tools::all()`: a tile, or a row while searching tools.
    Tool(usize),
    /// A row of the open tool's answers.
    ToolRow(usize),
    /// A package's card in the left column (see `Launcher::cards`): its
    /// title, and its rows.
    CardHead(usize),
    CardRow(usize, usize),
}

pub enum Action {
    Launch(String),
    /// Put this text on the clipboard (a sum's answer).
    Copy(String),
    /// Start a timer or set an alarm ("timer 10 min" typed in search).
    Clock(crate::clockdata::Ask),
    Settings,
    Power(Power),
    /// A package card's title or row (see `widgets::PkgClick`).
    Pkg(crate::widgets::PkgClick),
    Close,
}

#[derive(Clone, Copy, PartialEq)]
enum Glyph {
    Gear,
    Folder,
    Download,
    Document,
    Picture,
    Music,
    Video,
    Globe,
    Power,
    Clips,
    Menu,
}

/// Where the menu's parts sit, worked out from the settings.
#[derive(Clone, Copy)]
struct Geo {
    w: f32,
    h: f32,
    /// Sidebar width (0 when hidden).
    side: f32,
    /// Left edge of the middle column.
    mx: f32,
    cols: usize,
    prows: usize,
    /// Left edge of the all-apps column, and its width.
    rx: f32,
    rw: f32,
    /// Whether the middle column (pinned and / or recent) exists at all.
    mid: bool,
    /// The sidebar is a slim rail that expands over the menu.
    compact: bool,
    show_side: bool,
    show_recent: bool,
    show_pinned: bool,
    show_profile: bool,
    show_cascade: bool,
    show_clips: bool,
    places: [bool; 8],
    show_all: bool,
    show_tools: bool,
    search_tools: bool,
    search_files: bool,
    search_recent: bool,
    /// The tools sit in the left column (a section like Pinned), not behind a button.
    tools_col: bool,
    /// The left column's sections, top to bottom.
    order: [Part; 3],
}

/// A section of Start's left column.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Part {
    Pinned,
    Recent,
    Tools,
}

/// `start_order` as sections (every one once; see `config::start_order`).
fn parse_order(v: &str) -> [Part; 3] {
    let mut out = [Part::Pinned, Part::Recent, Part::Tools];
    for (slot, name) in crate::config::start_order(v).split(',').enumerate().take(3) {
        out[slot] = match name {
            "recent" => Part::Recent,
            "tools" => Part::Tools,
            _ => Part::Pinned,
        };
    }
    out
}

#[derive(Clone, Copy, PartialEq)]
enum Position {
    Auto,
    Center,
    Left,
}

impl Geo {
    fn new(cfg: &Config) -> Self {
        let show_side = cfg.start_show_sidebar;
        let compact = show_side && cfg.start_sidebar_compact;
        let side = match (show_side, compact) {
            (false, _) => 0.0,
            (true, true) => RAIL,
            (true, false) => SIDE,
        };
        let mx = side + 20.0;
        let cols = cfg.start_columns as usize;
        let tools_col = cfg.start_show_tools && cfg.start_tools_place == "column";
        let mid = cfg.start_show_pinned || cfg.start_show_recent || tools_col;
        let show_all = cfg.start_show_all_apps;
        // With no pinned apps or recent files the middle column goes away and
        // All apps takes its place.
        let (rx, rw) = if mid { (mx + cols as f32 * CELL_W + 16.0, RIGHT_W) } else { (mx, ALONE_W) };
        let w = if show_all { rx + rw + PAD } else { mx + cols as f32 * CELL_W + PAD + 4.0 };
        Geo {
            w,
            h: cfg.start_height,
            side,
            mx,
            cols,
            prows: cfg.start_pinned_rows as usize,
            rx,
            rw,
            mid,
            compact,
            show_side,
            show_recent: cfg.start_show_recent,
            show_pinned: cfg.start_show_pinned,
            show_profile: cfg.start_show_profile,
            show_cascade: cfg.start_show_cascade,
            show_clips: cfg.clips.on,
            places: cfg.start_places,
            show_all,
            show_tools: cfg.start_show_tools,
            search_tools: cfg.start_search_tools,
            search_files: cfg.start_search_files,
            search_recent: cfg.start_search_recent,
            tools_col,
            order: parse_order(&cfg.start_order),
        }
    }
}

pub struct Launcher {
    pub hwnd: HWND,
    geo: Geo,
    position: Position,
    layer: Layer,
    backdrop: Backdrop,
    acrylic: bool,
    /// The Tint slider.
    opacity: f32,
    radius: f32,
    pub open: bool,
    window_visible: bool,
    reveal: Spring,
    apps: Vec<AppEntry>,
    /// The flags of Cascade's own apps whose package is off ("--clips"):
    /// hidden from the list and search, as if they weren't installed.
    hidden: Vec<String>,
    rows: Vec<Row>,
    scanned: Option<Instant>,
    /// Pinned dock apps: (target, name), refreshed on open.
    pinned: Vec<(String, String)>,
    /// Package cards made for Start (`"start": true` in their manifest),
    /// under the left column's sections: (package, widget, glyph), and what
    /// each one sent last.
    card_slots: Vec<(String, String, u32)>,
    cards: Vec<Option<crate::packages::cards::Card>>,
    recent: Vec<RecentFile>,
    /// More of them, for search to look through.
    recent_all: Vec<RecentFile>,
    /// Recent files whose names match the search.
    recent_hits: Vec<Answer>,
    /// The search box holds a path: what was found sits at the top.
    files_top: bool,
    query: String,
    /// Ctrl+A picked all of `query`: typing replaces it, Backspace clears it.
    all_selected: bool,
    /// Where typing goes in `query` (a byte offset); `None` is the end.
    caret: Option<usize>,
    results: Vec<usize>,
    /// What the search answers besides apps: the first `answers_top` go
    /// above the apps, the rest below them.
    answers: Vec<Answer>,
    answers_top: usize,
    /// Files Windows' search index found for `files_for` (see `spawn_files`).
    files: Vec<Answer>,
    files_for: String,
    /// Bumped for every file search, so a late one's answer is dropped.
    files_gen: u32,
    /// The web search engine (`start_web_search`).
    web: String,
    selected: usize,
    scroll: f32,
    /// Where the smooth scroll is heading.
    scroll_target: f32,
    /// Fades the scroll bar in while the list moves (1 = just scrolled).
    bar: f32,
    /// Rows slide in when the list opens or the search changes.
    list_anim: Spring,
    /// The expanded sidebar (compact mode).
    side_open: bool,
    side_anim: Spring,
    /// The go-to-letter grid.
    jump_open: bool,
    jump: Spring,
    power_open: bool,
    power_anim: Spring,
    hovered: Option<Target>,
    tracking: bool,
    hits: Vec<(Target, f32, f32, f32, f32)>,
    k: f32,
    exe: String,
    /// The account button's picture (where it's from, and the circle as BGRA), if there is one.
    avatar: Option<(String, Vec<u8>)>,
    /// On the Tools page (instead of pinned, recent and all apps).
    tools_page: bool,
    /// The tool open in Start: the search box is its input, its answers the rows.
    tool: Option<&'static tools::Tool>,
    tool_rows: Vec<ttext::Out>,
    /// The QR code the open tool shows (Make a QR code, Wi-Fi): its width and modules.
    tool_qr: Option<(usize, Vec<bool>)>,
    /// Bumped each time a tool opens, so a late answer from a thread is dropped.
    tool_gen: u32,
    /// The tools that match the search on the Tools page (places in `tools::all()`).
    tool_hits: Vec<usize>,
    /// The Tools section in the left column: how far it's scrolled (and
    /// where that's easing to), and where it was last drawn (layout units),
    /// so the wheel over it scrolls it rather than All apps.
    col_scroll: f32,
    col_scroll_target: f32,
    col_area: Option<(f32, f32, f32, f32)>,
    /// The pointer, in layout units (for the wheel).
    mouse: (f32, f32),
    /// The open tool was picked from the left column: Back goes home, not to the Tools page.
    from_column: bool,
    /// Windows' icon font, for the tools' pictures (made when first needed).
    glyphs: Option<IDWriteTextFormat>,
    pub dirty: bool,
}

pub fn force_foreground(h: HWND) {
    unsafe {
        let fg = GetForegroundWindow();
        let fg_thread = GetWindowThreadProcessId(fg, None);
        let me = GetCurrentThreadId();
        let attach = fg_thread != 0 && fg_thread != me;
        if attach {
            let _ = AttachThreadInput(me, fg_thread, true);
        }
        // An empty mouse event makes this the process that received the
        // last input, which Windows requires before handing over the front.
        let nudge = INPUT { r#type: INPUT_MOUSE, ..Default::default() };
        SendInput(&[nudge], std::mem::size_of::<INPUT>() as i32);
        let _ = SetForegroundWindow(h);
        let _ = BringWindowToTop(h);
        let _ = SetFocus(Some(h));
        if attach {
            let _ = AttachThreadInput(me, fg_thread, false);
        }
    }
}

impl Launcher {
    pub fn new(hwnd: HWND, backdrop: Backdrop) -> Self {
        Self {
            hwnd,
            geo: Geo::new(&Config::default()),
            position: Position::Auto,
            layer: Layer::default(),
            backdrop,
            acrylic: true,
            opacity: 0.55,
            radius: 8.0,
            open: false,
            window_visible: false,
            reveal: Spring::reveal(0.0),
            apps: Vec::new(),
            hidden: Vec::new(),
            rows: Vec::new(),
            scanned: None,
            pinned: Vec::new(),
            card_slots: Vec::new(),
            cards: Vec::new(),
            recent: Vec::new(),
            recent_all: Vec::new(),
            recent_hits: Vec::new(),
            files_top: false,
            query: String::new(),
            all_selected: false,
            caret: None,
            results: Vec::new(),
            answers: Vec::new(),
            answers_top: 0,
            files: Vec::new(),
            files_for: String::new(),
            files_gen: 0,
            web: "google".into(),
            selected: 0,
            scroll: 0.0,
            scroll_target: 0.0,
            bar: 0.0,
            list_anim: Spring::new(1.0, 170.0, 20.0),
            side_open: false,
            side_anim: Spring::new(0.0, 420.0, 34.0),
            jump_open: false,
            jump: Spring::new(0.0, 380.0, 32.0),
            power_open: false,
            power_anim: Spring::new(0.0, 480.0, 34.0),
            hovered: None,
            tracking: false,
            hits: Vec::new(),
            k: 1.0,
            exe: std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
            avatar: None,
            tools_page: false,
            tool: None,
            tool_rows: Vec::new(),
            tool_qr: None,
            tool_gen: 0,
            tool_hits: Vec::new(),
            col_scroll: 0.0,
            col_scroll_target: 0.0,
            col_area: None,
            mouse: (0.0, 0.0),
            from_column: false,
            glyphs: None,
            dirty: false,
        }
    }

    /// Look and layout, from the settings.
    pub fn configure(&mut self, cfg: &Config) {
        self.acrylic = theme::blurs(cfg.acrylic);
        // The Start menu is big and usually over windows, where the same tint
        // as the taskbar's reads as a flat grey slab: a lighter one keeps it
        // as see-through as the taskbar looks.
        self.opacity = cfg.start_opacity.clamp(0.0, 1.0) * 0.72;
        self.radius = cfg.corner_radius();
        self.geo = Geo::new(cfg);
        self.web = cfg.start_web_search.clone();
        let slots: Vec<(String, String, u32)> = crate::packages::widgets()
            .into_iter()
            .filter(|(_, w)| w.start)
            .map(|(p, w)| (p, w.id, crate::packages::glyph(&w.icon)))
            .collect();
        if slots != self.card_slots {
            self.card_slots = slots;
            self.cards = vec![None; self.card_slots.len()];
            self.dirty = true;
        }
        let hidden = crate::packages::hidden_flags();
        if hidden != self.hidden {
            self.hidden = hidden;
            self.list_apps();
        }
        if !cfg.start_show_tools {
            self.tools_page = false;
            self.tool = None;
        }
        // The account button's picture, read again only when it changed.
        let source = if cfg.start_show_profile { crate::avatar::source(&cfg.profile_picture) } else { None };
        let key = source.as_ref().map(|p| p.to_string_lossy().into_owned());
        if self.avatar.as_ref().map(|a| &a.0) != key.as_ref() {
            self.avatar = source.and_then(|p| {
                let px = crate::avatar::circle(&p, AVATAR_PX)?;
                Some((p.to_string_lossy().into_owned(), px))
            });
        }
        self.position = match cfg.start_position.as_str() {
            "center" => Position::Center,
            "left" => Position::Left,
            _ => Position::Auto,
        };
        theme::style_backdrop(&self.backdrop, cfg.acrylic, self.opacity, self.radius);
        self.reset_scroll();
        self.close_popups();
        self.dirty = true;
    }

    pub fn set_apps(&mut self, apps: Vec<AppEntry>) {
        self.apps = apps;
        self.scanned = Some(Instant::now());
        self.list_apps();
    }

    /// Whether app `a` is listed: not one of Cascade's own whose package is off.
    fn listed(&self, a: &AppEntry) -> bool {
        !OWN_APPS.iter().any(|(_, target, flag)| *target == a.target && self.hidden.iter().any(|h| h == flag))
    }

    /// "All apps": the apps under their letters.
    fn list_apps(&mut self) {
        self.rows.clear();
        let mut last = None;
        for (i, a) in self.apps.iter().enumerate() {
            if !self.listed(a) {
                continue;
            }
            let l = letter_of(&a.name);
            if last != Some(l) {
                self.rows.push(Row::Letter(l));
                last = Some(l);
            }
            self.rows.push(Row::App(i));
        }
        self.filter();
        self.dirty = true;
    }

    /// The app behind a target, for pinning (None for files and built-ins).
    pub fn app_target(&self, t: Target) -> Option<String> {
        let s = match t {
            Target::Pinned(i) => self.pinned.get(i).map(|p| p.0.clone()),
            Target::App(i) => self.apps.get(i).map(|a| a.target.clone()),
            _ => None,
        }?;
        (s != SETTINGS_TARGET).then_some(s)
    }

    /// Every app Start lists: (name, target).
    pub fn app_list(&self) -> Vec<(String, String)> {
        self.apps.iter().filter(|a| a.target != SETTINGS_TARGET).map(|a| (a.name.clone(), a.target.clone())).collect()
    }

    /// The name of the app behind a target (see `app_target`).
    pub fn app_name(&self, t: Target) -> Option<String> {
        match t {
            Target::Pinned(i) => self.pinned.get(i).map(|p| p.1.clone()),
            Target::App(i) => self.apps.get(i).map(|a| a.name.clone()),
            _ => None,
        }
    }

    /// Where the program behind an Apps entry is: its .exe, or else the
    /// shortcut itself (None for Cascade's own apps and Store apps, which
    /// have no file to show).
    pub fn file_location(&self, t: Target) -> Option<String> {
        let target = self.app_target(t)?;
        let name = self.app_name(t).unwrap_or_default();
        file_location(&target, &name)
    }

    fn icon_id<'a>(&'a self, target: &'a str) -> &'a str {
        // Cascade's own apps each have their own icon (see `appicons`).
        const ICONS: [(&str, &str); 13] = [
            (SETTINGS_TARGET, "cascade-app:Cascade.Settings"),
            ("cascade:files", "cascade-app:Cascade.Files"),
            ("cascade:disk", "cascade-app:Cascade.DiskUsage"),
            ("cascade:calc", "cascade-app:Cascade.Calculator"),
            ("cascade:camera", "cascade-app:Cascade.Camera"),
            ("cascade:notepad", "cascade-app:Cascade.Notepad"),
            ("cascade:clock", "cascade-app:Cascade.Clock"),
            ("cascade:player", "cascade-app:Cascade.MediaPlayer"),
            ("cascade:soundrec", "cascade-app:Cascade.SoundRecorder"),
            ("cascade:clips", "cascade-app:Cascade.Clips"),
            ("cascade:paint", "cascade-app:Cascade.Paint"),
            ("cascade:snip", "cascade-app:Cascade.Snip"),
            ("cascade:quickshare", "cascade-app:Cascade.QuickShare"),
        ];
        match ICONS.iter().find(|(t, _)| *t == target) {
            Some((_, icon)) => icon,
            None if OWN_APPS.iter().any(|a| a.1 == target) => &self.exe,
            None => target,
        }
    }

    pub fn show(&mut self, k: f32, pinned: Vec<(String, String)>) {
        self.k = k;
        self.pinned = pinned;
        for r in self.recent.iter_mut().chain(&mut self.recent_all) {
            r.ago = ago(r.when);
        }
        if self.recent_all.is_empty() && (self.geo.show_recent || self.geo.search_recent) {
            // Not read yet (just turned on): they arrive in a moment.
            spawn_recent();
        }
        self.query.clear();
        self.caret = None;
        self.all_selected = false;
        self.tools_page = false;
        self.tool = None;
        self.tool_qr = None;
        self.from_column = false;
        self.col_scroll = 0.0;
        self.col_scroll_target = 0.0;
        self.filter();
        self.reset_scroll();
        self.close_popups();
        self.side_anim.snap(0.0);
        self.list_anim.snap(0.0);
        self.list_anim.set(1.0);
        self.hovered = None;
        self.open = true;
        // Re-read the Start folders every time Start opens (the scan runs off
        // the UI thread; the 3 s guard stops a rapid open/close from piling
        // them up), so added and removed shortcuts show straight away.
        if self.scanned.is_none_or(|t| t.elapsed().as_secs() >= 3) {
            self.scanned = Some(Instant::now());
            spawn_scan();
        }
        if !self.window_visible {
            self.window_visible = true;
            self.reveal.snap(0.0);
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOW);
            }
        }
        force_foreground(self.hwnd);
        if unsafe { GetForegroundWindow() } != self.hwnd {
            // Windows refused (an admin app is in front): the admin helper,
            // if it's on, is allowed to do it.
            crate::helper::request_focus(self.hwnd);
        }
        self.reveal.set(1.0);
        self.dirty = true;
    }

    /// What the packages' cards say now (Cascade's window keeps them): the
    /// ones made for Start are taken.
    pub fn set_cards(&mut self, store: &crate::packages::cards::Store) {
        let now: Vec<_> = self.card_slots.iter().map(|(p, w, _)| store.get(&(p.clone(), w.clone())).cloned()).collect();
        if now != self.cards {
            self.cards = now;
            self.dirty = true;
        }
    }

    /// The recent files, read in the background (see `spawn_recent`).
    pub fn set_recent(&mut self, recent: Vec<RecentFile>) {
        self.recent = recent.iter().take(RECENT_SHOWN).cloned().collect();
        self.recent_all = recent;
        self.dirty = true;
    }

    pub fn hide(&mut self) {
        crate::mousehook::set_rect(0, None);
        self.close_popups();
        if self.open {
            self.open = false;
            // Read them again for next time, now the menu is out of the way.
            if self.geo.show_recent || self.geo.search_recent {
                spawn_recent();
            }
            self.reveal.set(0.0);
            self.backdrop.hide();
            self.dirty = true;
        }
    }

    fn filter(&mut self) {
        if self.tool.is_some() || self.tools_page {
            if self.tool.is_some() {
                self.tool_answers();
            } else {
                self.tool_hits = tools::find(&self.query)
                    .into_iter()
                    .filter_map(|t| tools::all().iter().position(|x| x.id == t.id))
                    .collect();
            }
            self.selected = 0;
            self.reset_scroll();
            self.list_anim.snap(0.0);
            self.list_anim.set(1.0);
            return;
        }
        let searching = self.searching();
        // Names that start a word count as one kind of match; within a kind
        // the apps you open most come first, then the closer matches.
        // What you've picked for searches like this one comes before all of it.
        type Rank = (std::cmp::Reverse<u32>, u32, std::cmp::Reverse<u32>, u32, usize);
        let mut scored: Vec<Rank> = self
            .apps
            .iter()
            .enumerate()
            .filter(|(_, a)| self.listed(a))
            .filter_map(|(i, a)| {
                let s = score(&a.name, &self.query)?;
                let (used, chosen) =
                    if searching { (launches_of(&a.target), picked(&self.query, &a.target)) } else { (0, 0) };
                Some((std::cmp::Reverse(chosen), s.saturating_sub(1), std::cmp::Reverse(used), s, i))
            })
            .collect();
        scored.sort();
        self.results = scored.into_iter().map(|(.., i)| i).collect();
        // Files are looked for once the query has settled a little (3 letters on).
        let q = self.query.trim().to_string();
        if q != self.files_for {
            self.files_for = q.clone();
            self.files.clear();
            self.files_gen = self.files_gen.wrapping_add(1);
            // A newer search (or none) puts the one still running to rest.
            LATEST_SEARCH.store(self.files_gen, Ordering::Relaxed);
            self.files_top = path_like(&q);
            // A typed path is always looked up; names only when it's on.
            if self.files_top || (self.geo.search_files && q.chars().count() >= 3) {
                spawn_files(q, self.files_gen);
            }
        }
        self.rebuild_answers();
        self.selected = 0;
        self.reset_scroll();
        // Results ripple in again.
        self.list_anim.snap(0.0);
        self.list_anim.set(1.0);
    }

    /// The answers: sums and conversions first, then (below the apps)
    /// settings, files, commands and the web.
    fn rebuild_answers(&mut self) {
        let (top, bottom) = if self.searching() { smart::answers(&self.query, &self.web) } else { Default::default() };
        let settings: Vec<Answer> = if self.searching() {
            crate::settings::find(&self.query)
                .into_iter()
                .map(|(title, trail, page, key)| Answer {
                    kind: smart::Kind::Setting,
                    title,
                    detail: format!("Settings \u{203a} {trail}"),
                    // The page, and the setting to show on it.
                    run: smart::Run::Open(format!("{SETTINGS_PAGE}{page}#{key}")),
                })
                .collect()
        } else {
            Vec::new()
        };
        // One of each: a setting that's also a command (Device Manager) or
        // an app shows once, as the command or app, which opens it directly.
        let same = |a: &str, b: &str| a.trim().eq_ignore_ascii_case(b.trim());
        let apps: Vec<&str> = self.results.iter().filter_map(|&i| self.apps.get(i)).map(|a| a.name.as_str()).collect();
        let bottom: Vec<Answer> = bottom
            .into_iter()
            .filter(|a| a.kind != smart::Kind::Command || !apps.iter().any(|n| same(n, &a.title)))
            .collect();
        let settings: Vec<Answer> = settings
            .into_iter()
            .filter(|s| {
                !apps.iter().any(|n| same(n, &s.title))
                    && !bottom.iter().any(|a| a.kind == smart::Kind::Command && same(&a.title, &s.title))
            })
            .collect();
        // Tools after the apps: "tools" itself, a tool with words after it
        // ("base64 hello"), then up to three found by name or job.
        let mut found: Vec<Answer> = Vec::new();
        if self.searching() && self.geo.show_tools && self.geo.search_tools {
            let q = self.query.trim().to_lowercase();
            if q.len() >= 4 && "tools".starts_with(&q) || q == "toolbox" {
                found.push(Answer {
                    kind: smart::Kind::Tool,
                    title: "Tools".into(),
                    detail: "Every tool, by kind".into(),
                    run: smart::Run::Tool(""),
                });
            }
            if let Some((t, rest)) = tools::with_input(&self.query).filter(|(_, r)| !r.is_empty()) {
                found.push(Answer {
                    kind: smart::Kind::Tool,
                    title: format!("{} \u{201c}{rest}\u{201d}", t.name),
                    detail: format!("Tool \u{203a} {}", t.cat.name()),
                    run: smart::Run::Tool(t.id),
                });
            }
            for t in tools::find(&self.query).into_iter().take(3) {
                if !found.iter().any(|a| a.run == smart::Run::Tool(t.id)) {
                    found.push(Answer {
                        kind: smart::Kind::Tool,
                        title: t.name.into(),
                        detail: format!("Tool \u{203a} {}", t.cat.name()),
                        run: smart::Run::Tool(t.id),
                    });
                }
            }
        }
        // Files you opened lately whose names hold what's typed (and aren't
        // already among the files found).
        self.recent_hits.clear();
        if self.searching() && self.geo.search_recent && !self.files_top {
            let q = self.query.trim();
            let mut hits: Vec<(u32, usize)> = self
                .recent_all
                .iter()
                .enumerate()
                .filter(|(_, r)| !self.files.iter().any(|f| same(&f.title, &r.name)))
                .filter_map(|(i, r)| Some((score(&r.name, q)?, i)))
                .collect();
            // Closer matches first; among equals the newer (the list is newest first).
            hits.sort();
            self.recent_hits = hits
                .into_iter()
                .take(3)
                .map(|(_, i)| {
                    let r = &self.recent_all[i];
                    Answer {
                        kind: smart::Kind::File,
                        title: r.name.clone(),
                        detail: format!("Recent \u{b7} {}", r.ago),
                        run: smart::Run::Open(r.path.clone()),
                    }
                })
                .collect();
        }
        // A typed path's answers come first: Enter opens the path.
        let (path_top, files): (Vec<Answer>, Vec<Answer>) =
            if self.files_top { (self.files.clone(), Vec::new()) } else { (Vec::new(), self.files.clone()) };
        // Files you've picked for words like these come before the apps, unless
        // an app was picked more.
        let (learned, files): (Vec<Answer>, Vec<Answer>) = if self.searching() && !self.files_top {
            let q = self.query.clone();
            let best_app = self.results.iter().filter_map(|&i| self.apps.get(i)).map(|a| picked(&q, &a.target)).max().unwrap_or(0);
            let (mut l, rest): (Vec<_>, Vec<_>) = self
                .recent_hits
                .iter()
                .cloned()
                .chain(files)
                .partition(|a| matches!(&a.run, smart::Run::Open(t) if picked(&q, t) > best_app));
            l.sort_by_key(|a| match &a.run {
                smart::Run::Open(t) => std::cmp::Reverse(picked(&q, t)),
                _ => std::cmp::Reverse(0),
            });
            (l, rest)
        } else {
            (Vec::new(), files)
        };
        self.answers_top = top.len() + path_top.len() + learned.len();
        self.answers = top
            .into_iter()
            .chain(path_top)
            .chain(learned)
            .chain(found)
            .chain(settings)
            .chain(files)
            .chain(bottom)
            .collect();
    }

    /// Files found for `generation`'s search (`msg::FILES`).
    pub fn set_files(&mut self, generation: u32, found: Vec<(String, String)>) {
        if generation != self.files_gen || !self.searching() {
            return;
        }
        self.files = found
            .into_iter()
            .map(|(name, path)| Answer {
                kind: smart::Kind::File,
                title: name,
                detail: path.clone(),
                run: smart::Run::Open(path),
            })
            .collect();
        let selected = self.selected;
        self.rebuild_answers();
        self.selected = selected.min(self.result_rows().saturating_sub(1));
        self.dirty = true;
    }

    fn reset_scroll(&mut self) {
        self.scroll = 0.0;
        self.scroll_target = 0.0;
    }

    /// Closes the side panel, the letter grid and the power menu.
    fn close_popups(&mut self) {
        self.side_open = false;
        self.jump_open = false;
        self.power_open = false;
        self.side_anim.set(0.0);
        self.jump.set(0.0);
        self.power_anim.set(0.0);
    }

    fn open_jump(&mut self, on: bool) {
        self.jump_open = on;
        self.jump.set(if on { 1.0 } else { 0.0 });
        self.dirty = true;
    }

    fn open_power(&mut self, on: bool) {
        self.power_open = on;
        self.power_anim.set(if on { 1.0 } else { 0.0 });
        self.dirty = true;
    }

    fn open_side(&mut self, on: bool) {
        self.side_open = on;
        self.side_anim.set(if on { 1.0 } else { 0.0 });
        self.dirty = true;
    }

    /// Scrolls the list so a letter's heading is at the top.
    fn jump_to(&mut self, letter: char) {
        if let Some(i) = self.rows.iter().position(|r| matches!(r, Row::Letter(l) if *l == letter)) {
            self.set_scroll(i as f32 * LIST_ROW);
        }
    }

    /// Smoothly scrolls to `y` (clamped to the list).
    fn set_scroll(&mut self, y: f32) {
        let (top, bottom) = self.list_area();
        let rows = self.content_height();
        let max = (rows - (bottom - top)).max(0.0);
        self.scroll_target = y.clamp(0.0, max);
        self.bar = 1.0;
        self.dirty = true;
    }

    fn searching(&self) -> bool {
        !self.query.trim().is_empty()
    }

    /// How tall the scrolling list's contents are, for what's showing.
    fn content_height(&self) -> f32 {
        if self.tool.is_some() || (self.tools_page && self.searching()) {
            self.row_count() as f32 * RESULT_ROW
        } else if self.tools_page {
            self.tools_layout().1
        } else if self.searching() {
            self.result_rows() as f32 * RESULT_ROW
        } else {
            self.rows.len() as f32 * LIST_ROW
        }
    }

    /// Rows that can be picked with the arrow keys.
    fn row_count(&self) -> usize {
        if self.tool.is_some() {
            self.tool_rows.len()
        } else if self.tools_page {
            if self.searching() {
                self.tool_hits.len()
            } else {
                0
            }
        } else {
            self.result_rows()
        }
    }

    /// The Tools page's grid: each category's heading (its top, from the
    /// top of the list) and its tools, and the height of the lot.
    fn tools_layout(&self) -> (Vec<(tools::Cat, f32)>, f32, usize) {
        let g = self.geo;
        let cols = (((g.w - PAD - g.mx) / TILE_W) as usize).max(1);
        let mut y = 0.0;
        let mut cats = Vec::new();
        for c in tools::Cat::ALL {
            let n = tools::all().iter().filter(|t| t.cat == c).count();
            cats.push((c, y));
            y += CAT_ROW + n.div_ceil(cols) as f32 * TILE_H + 8.0;
        }
        (cats, y, cols)
    }

    /// The left column's Tools section: each category's heading (its top,
    /// from the top of the section's grid) and the height of the lot.
    fn col_layout(&self) -> (Vec<(tools::Cat, f32)>, f32) {
        let cols = self.geo.cols.max(1);
        let mut y = 0.0;
        let mut cats = Vec::new();
        for c in tools::Cat::ALL {
            let n = tools::all().iter().filter(|t| t.cat == c).count();
            cats.push((c, y));
            y += COL_CAT + n.div_ceil(cols) as f32 * COL_TILE_H + 4.0;
        }
        (cats, y)
    }

    fn col_content(&self) -> f32 {
        self.col_layout().1
    }

    /// Opens the Tools page (from its button, Tab, or Tools' taskbar button).
    pub fn open_tools(&mut self, on: bool) {
        if on && !self.geo.show_tools {
            return;
        }
        self.tools_page = on;
        self.tool = None;
        self.tool_qr = None;
        self.from_column = false;
        self.query.clear();
        self.caret = None;
        self.all_selected = false;
        self.close_popups();
        self.filter();
        self.dirty = true;
    }

    /// Opens a tool: in Start for the ones that answer as you type, its own
    /// window for the ones that work on files.
    fn open_tool(&mut self, id: &str, input: Option<String>) -> Option<Action> {
        if id.is_empty() {
            self.open_tools(true);
            return None;
        }
        let t = tools::get(id)?;
        match t.kind {
            tools::Kind::Open(target) => Some(self.launch(target.to_string())),
            tools::Kind::Window => {
                crate::appwin::launch(&["--tool", t.id]);
                Some(Action::Close)
            }
            tools::Kind::Inline => {
                self.tools_page = true;
                self.tool = Some(t);
                self.tool_qr = None;
                self.tool_gen = self.tool_gen.wrapping_add(1);
                self.close_popups();
                // What you'd want it to work on is often what you just copied.
                let takes_text = !matches!(t.id, "password" | "lorem" | "uuid" | "awake" | "wifi" | "time");
                match input {
                    Some(text) => {
                        self.query = text;
                        self.caret = None;
                        self.all_selected = false;
                    }
                    None => {
                        let clip = if takes_text { crate::tools::win::clipboard_text() } else { None };
                        match clip.filter(|c| !c.trim().is_empty() && c.len() <= 20_000) {
                            Some(c) => {
                                self.query = c;
                                self.caret = None;
                                self.all_selected = true;
                            }
                            None => {
                                self.query.clear();
                                self.caret = None;
                                self.all_selected = false;
                            }
                        }
                    }
                }
                if t.id == "wifi" {
                    self.tool_rows = vec![ttext::Out {
                        label: "Wi-Fi".into(),
                        show: "Asking Windows for the network and its password\u{2026}".into(),
                        run: ttext::Do::Info,
                        swatch: None,
                    }];
                    spawn_wifi(self.tool_gen);
                }
                self.filter();
                self.dirty = true;
                None
            }
        }
    }

    /// Back from a tool to the Tools page.
    fn close_tool(&mut self) {
        if self.from_column {
            self.open_tools(false);
            return;
        }
        self.tool = None;
        self.tool_qr = None;
        self.query.clear();
        self.caret = None;
        self.all_selected = false;
        self.filter();
        self.dirty = true;
    }

    /// The open tool's answers for what's in the search box.
    fn tool_answers(&mut self) {
        let Some(t) = self.tool else { return };
        // Wi-Fi's rows and code come from its own thread, not from typing.
        if t.id == "wifi" {
            return;
        }
        let q = self.query.clone();
        self.tool_qr = None;
        self.tool_rows = match t.id {
            "awake" => {
                let mut rows = Vec::new();
                if let Some(s) = tools::awake::status() {
                    rows.push(ttext::Out::act("On", s, "awake-off"));
                    rows[0].label = "Turn off".into();
                }
                rows.push(ttext::Out::act("Keep awake", "For 30 minutes", "awake-30"));
                rows.push(ttext::Out::act("Keep awake", "For 1 hour", "awake-60"));
                rows.push(ttext::Out::act("Keep awake", "For 2 hours", "awake-120"));
                rows.push(ttext::Out::act("Keep awake", "Until I turn it off", "awake-0"));
                rows
            }
            "qr" => {
                if q.trim().is_empty() {
                    vec![ttext::Out {
                        label: "QR code".into(),
                        show: "Type or paste a link or some text".into(),
                        run: ttext::Do::Info,
                        swatch: None,
                    }]
                } else {
                    match ttext::qr(q.trim()) {
                        Some(code) => {
                            self.tool_qr = Some(code);
                            vec![
                                ttext::Out::act("Picture", "Copy the QR code", "qr-copy"),
                                ttext::Out::act("Picture", "Save it as a PNG", "qr-save"),
                            ]
                        }
                        None => vec![ttext::Out {
                            label: "QR code".into(),
                            show: "That's too long for a QR code".into(),
                            run: ttext::Do::Info,
                            swatch: None,
                        }],
                    }
                }
            }
            id => {
                let mut random = |b: &mut [u8]| {
                    let _ = getrandom::getrandom(b);
                };
                let mut cx = ttext::Ctx { now_ms: now_ms(), offset_min: local_offset_min(), random: &mut random };
                ttext::outputs(id, &q, &mut cx)
            }
        };
    }

    /// A Wi-Fi reading from its thread (`msg::TOOL`).
    pub fn set_wifi(&mut self, generation: u32, net: Option<tools::wifi::Network>) {
        if generation != self.tool_gen || self.tool.is_none_or(|t| t.id != "wifi") {
            return;
        }
        let info = |label: &str, show: &str| ttext::Out {
            label: label.into(),
            show: show.into(),
            run: ttext::Do::Info,
            swatch: None,
        };
        self.tool_rows = match net {
            None => vec![info("Wi-Fi", "You're not connected to a Wi-Fi network")],
            Some(n) => {
                let mut rows = vec![ttext::Out {
                    label: "Network".into(),
                    show: n.ssid.clone(),
                    run: ttext::Do::Copy(n.ssid.clone()),
                    swatch: None,
                }];
                match (&n.password, n.open) {
                    (_, true) => rows.push(info("Password", "None: it's an open network")),
                    (Some(p), _) => rows.push(ttext::Out {
                        label: "Password".into(),
                        show: p.clone(),
                        run: ttext::Do::Copy(p.clone()),
                        swatch: None,
                    }),
                    (None, _) => rows.push(info("Password", "Windows wouldn't say")),
                }
                if n.password.is_some() || n.open {
                    let text = ttext::wifi_qr_text(&n.ssid, n.password.as_deref().unwrap_or(""), n.open);
                    self.tool_qr = ttext::qr(&text);
                    rows.push(info("QR code", "Scan it with a phone's camera to join"));
                    rows.push(ttext::Out::act("Picture", "Copy the QR code", "qr-copy"));
                    rows.push(ttext::Out::act("Picture", "Save it as a PNG", "qr-save"));
                }
                rows
            }
        };
        self.selected = 0;
        self.dirty = true;
    }

    /// What picking row `i` of the open tool does.
    fn tool_row_action(&mut self, i: usize) -> Option<Action> {
        let row = self.tool_rows.get(i)?.clone();
        match row.run {
            ttext::Do::Copy(v) => Some(Action::Copy(v)),
            ttext::Do::Open(t) => Some(Action::Launch(t)),
            ttext::Do::Info => None,
            ttext::Do::Act(what) => {
                if let Some(m) = what.strip_prefix("awake-") {
                    match m.parse::<u32>() {
                        Ok(min) => {
                            tools::awake::start(min);
                            crate::msg::note(tools::awake::status().unwrap_or_default());
                        }
                        Err(_) => {
                            tools::awake::stop();
                            crate::msg::note("The PC can sleep again");
                        }
                    }
                    return Some(Action::Close);
                }
                let (n, dark) = self.tool_qr.clone()?;
                let (side, px) = ttext::qr_pixels(n, &dark, 12);
                let img = tools::wic::Img { w: side as u32, h: side as u32, px };
                if what == "qr-copy" {
                    tools::wic::to_clipboard(&img);
                    crate::msg::note("QR code copied");
                    Some(Action::Close)
                } else {
                    let dir = tools::output_folder("qr");
                    let path = dir.join("QR code.png");
                    tools::wic::save(&img, &path, tools::wic::Fmt::Png, 1.0).ok()?;
                    Some(Action::Launch(path.to_string_lossy().into_owned()))
                }
            }
        }
    }

    /// Rows while searching: the answers above the apps, the apps, the rest.
    fn result_rows(&self) -> usize {
        self.answers.len() + self.results.len()
    }

    fn result_at(&self, r: usize) -> Option<Row> {
        let top = self.answers_top;
        if r < top {
            return Some(Row::Answer(r));
        }
        match self.results.get(r - top) {
            Some(&i) => Some(Row::App(i)),
            None => (r - self.results.len() < self.answers.len()).then_some(Row::Answer(r - self.results.len())),
        }
    }

    /// What picking answer `j` does.
    fn answer_action(&self, j: usize) -> Option<Action> {
        Some(match &self.answers.get(j)?.run {
            smart::Run::Copy(text) => Action::Copy(text.clone()),
            smart::Run::Clock(ask) => Action::Clock(ask.clone()),
            smart::Run::Open(target) => {
                // A file or program found by name teaches the search too (not
                // Settings pages, which have their own place).
                if self.answers[j].kind == smart::Kind::File {
                    record_launch(target);
                    record_pick(&self.query, target);
                }
                Action::Launch(target.clone())
            }
            smart::Run::Tool(_) => return None,
            smart::Run::Power(p) => Action::Power(match *p {
                "lock" => Power::Lock,
                "sleep" => Power::Sleep,
                "signout" => Power::SignOut,
                "restart" => Power::Restart,
                _ => Power::ShutDown,
            }),
        })
    }

    /// Picking answer `j`: a tool opens (with any words typed after its name), the rest act.
    fn pick_answer(&mut self, j: usize) -> Option<Action> {
        if let Some(smart::Run::Tool(id)) = self.answers.get(j).map(|a| a.run.clone()) {
            let input = tools::with_input(&self.query).filter(|(t, r)| t.id == id && !r.is_empty()).map(|(_, r)| r);
            return self.open_tool(id, input);
        }
        self.answer_action(j)
    }

    fn launch(&self, target: String) -> Action {
        if target == SETTINGS_TARGET {
            Action::Settings
        } else if let Some(rest) = target.strip_prefix("package:") {
            // A package's Start entry ("package:<id>:<n>"), or Settings' Features page ("package:").
            match rest.rsplit_once(':') {
                Some((id, n)) => crate::packages::open_entry(id, n.parse().unwrap_or(0)),
                None => crate::packages::open_page(rest),
            }
            Action::Close
        } else if let Some((_, _, flag)) = OWN_APPS.iter().find(|a| a.1 == target) {
            record_launch(&target);
            record_pick(&self.query, &target);
            crate::appwin::launch(&[flag]);
            Action::Close
        } else {
            record_launch(&target);
            record_pick(&self.query, &target);
            Action::Launch(target)
        }
    }

    // -------------------------------------------------------------- input --

    pub fn on_char(&mut self, c: char) {
        match c {
            // Ctrl+A, Ctrl+C, Ctrl+X, Ctrl+V: the search box is a plain text box too.
            '\u{1}' if !self.query.is_empty() => {
                self.all_selected = true;
                self.dirty = true;
            }
            // Ctrl+V: the clipboard's text, on one line.
            '\u{16}' => {
                let text = crate::tools::win::clipboard_text().unwrap_or_default();
                let line: String =
                    text.split(['\r', '\n']).filter(|l| !l.trim().is_empty()).collect::<Vec<_>>().join(" ");
                let line: String = line.chars().filter(|c| !c.is_control()).collect();
                if !line.is_empty() {
                    self.close_popups();
                    if self.all_selected {
                        self.query.clear();
                        self.caret = None;
                        self.all_selected = false;
                    }
                    let at = self.caret_at();
                    self.query.insert_str(at, &line);
                    self.caret = Some(at + line.len());
                    self.filter();
                    self.dirty = true;
                }
            }
            '\u{3}' | '\u{18}' if !self.query.is_empty() => {
                crate::clipboard::copy(&self.query);
                if c == '\u{18}' {
                    self.query.clear();
                    self.caret = None;
                    self.all_selected = false;
                    self.filter();
                    self.dirty = true;
                }
            }
            c if !c.is_control() => {
                self.close_popups();
                if self.all_selected {
                    self.query.clear();
                    self.caret = None;
                    self.all_selected = false;
                }
                let at = self.caret_at();
                self.query.insert(at, c);
                self.caret = Some(at + c.len_utf8());
                self.filter();
                self.dirty = true;
            }
            _ => {}
        }
    }

    /// The text cursor as a valid byte offset into the query.
    fn caret_at(&self) -> usize {
        let mut at = self.caret.unwrap_or(self.query.len()).min(self.query.len());
        while !self.query.is_char_boundary(at) {
            at -= 1;
        }
        at
    }

    /// Returns an action for keys that do something.
    pub fn on_key(&mut self, vk: u16) -> Option<Action> {
        const BACK: u16 = 0x08;
        const DELETE: u16 = 0x2E;
        const ENTER: u16 = 0x0D;
        const ESC: u16 = 0x1B;
        const LEFT: u16 = 0x25;
        const RIGHT: u16 = 0x27;
        const HOME: u16 = 0x24;
        const END: u16 = 0x23;
        const UP: u16 = 0x26;
        const DOWN: u16 = 0x28;
        const TAB: u16 = 0x09;
        match vk {
            ESC if self.power_open => self.open_power(false),
            ESC if self.jump_open => self.open_jump(false),
            ESC if self.side_open => self.open_side(false),
            ESC | BACK if self.tool.is_some() && (vk == ESC || self.query.is_empty()) => self.close_tool(),
            ESC if self.tools_page && !self.searching() => self.open_tools(false),
            TAB if self.geo.show_tools && self.tool.is_none() => self.open_tools(!self.tools_page),
            ENTER if self.tool.is_some() => return self.tool_row_action(self.selected),
            ENTER if self.tools_page => {
                let id = self.tool_hits.get(self.selected).and_then(|&i| tools::all().get(i)).map(|t| t.id)?;
                return self.open_tool(id, None);
            }
            ESC if self.searching() => {
                self.query.clear();
                self.caret = None;
                self.all_selected = false;
                self.filter();
            }
            ESC => return Some(Action::Close),
            BACK | DELETE => {
                if self.all_selected {
                    self.query.clear();
                    self.caret = None;
                    self.all_selected = false;
                } else if vk == BACK && unsafe { GetKeyState(0x11) } < 0 {
                    // Ctrl+Backspace: the word before the cursor.
                    let at = self.caret_at();
                    let from = word_before(&self.query, at);
                    self.query.replace_range(from..at, "");
                    self.caret = Some(from);
                } else if vk == BACK {
                    let at = self.caret_at();
                    if let Some(c) = self.query[..at].chars().next_back() {
                        self.query.remove(at - c.len_utf8());
                        self.caret = Some(at - c.len_utf8());
                    }
                } else if self.caret_at() < self.query.len() {
                    let at = self.caret_at();
                    self.query.remove(at);
                }
                self.filter();
            }
            ENTER => {
                return match self.result_at(self.selected).filter(|_| self.searching()) {
                    Some(Row::App(i)) => Some(self.launch(self.apps[i].target.clone())),
                    Some(Row::Answer(j)) => self.pick_answer(j),
                    _ => None,
                };
            }
            LEFT | RIGHT | HOME | END if !self.query.is_empty() => {
                // The text cursor moves; Up and Down are for the results.
                let ctrl = unsafe { GetKeyState(0x11) } < 0;
                let (at, len) = (self.caret_at(), self.query.len());
                let to = match vk {
                    HOME => 0,
                    END => len,
                    _ if self.all_selected => if vk == LEFT { 0 } else { len },
                    LEFT if ctrl => word_before(&self.query, at),
                    RIGHT if ctrl => word_after(&self.query, at),
                    LEFT => self.query[..at].char_indices().next_back().map_or(0, |(i, _)| i),
                    _ => self.query[at..].chars().next().map_or(len, |c| at + c.len_utf8()),
                };
                self.all_selected = false;
                self.caret = Some(to);
            }
            UP => self.selected = self.selected.saturating_sub(1),
            DOWN => self.selected = (self.selected + 1).min(self.row_count().saturating_sub(1)),
            _ => return None,
        }
        self.keep_selected_visible();
        self.dirty = true;
        None
    }

    fn keep_selected_visible(&mut self) {
        if self.row_count() == 0 || (!self.searching() && self.tool.is_none()) {
            return;
        }
        let (top, bottom) = self.list_area();
        let y = self.selected as f32 * RESULT_ROW;
        let view = bottom - top;
        if y < self.scroll_target {
            self.set_scroll(y);
        } else if y + RESULT_ROW > self.scroll_target + view {
            self.set_scroll(y + RESULT_ROW - view);
        }
    }

    fn hit(&self, x: i32, y: i32) -> Option<Target> {
        let (lx, ly) = (x as f32 / self.k, y as f32 / self.k);
        self.hits
            .iter()
            .find(|(_, hx, hy, hw, hh)| lx >= *hx && lx < hx + hw && ly >= *hy && ly < hy + hh)
            .map(|(t, ..)| *t)
    }

    pub fn on_move(&mut self, x: i32, y: i32) {
        self.mouse = (x as f32 / self.k, y as f32 / self.k);
        unsafe {
            if !self.tracking {
                let mut t = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: self.hwnd,
                    dwHoverTime: 0,
                };
                self.tracking = TrackMouseEvent(&mut t).is_ok();
            }
        }
        // The expanded sidebar folds away when the pointer leaves it.
        if self.side_open && x as f32 / self.k > SIDE + 4.0 {
            self.open_side(false);
        }
        let h = self.hit(x, y);
        if h != self.hovered {
            self.hovered = h;
            self.dirty = true;
        }
    }

    pub fn on_leave(&mut self) {
        self.tracking = false;
        self.hovered = None;
        if self.side_open {
            self.open_side(false);
        }
        self.dirty = true;
    }

    pub fn target_at(&self, x: i32, y: i32) -> Option<Target> {
        self.hit(x, y)
    }

    pub fn on_click(&mut self, x: i32, y: i32) -> Option<Action> {
        let t = self.hit(x, y)?;
        // Anything but the controls of an open popup closes it.
        if self.jump_open && !matches!(t, Target::Jump(_) | Target::JumpBg | Target::Header(_)) {
            self.open_jump(false);
        }
        if !matches!(t, Target::PowerItem(_) | Target::Power) && self.power_open {
            self.open_power(false);
        }
        if matches!(t, Target::Place(_) | Target::Settings | Target::Clips | Target::Profile) {
            self.open_side(false);
        }
        match t {
            Target::Header(_) => {
                self.open_jump(!self.jump_open);
                None
            }
            Target::Jump(l) => {
                self.jump_to(l);
                self.open_jump(false);
                None
            }
            Target::JumpBg | Target::PowerBg | Target::SideBg => None,
            Target::Burger => {
                self.open_side(!self.side_open);
                None
            }
            Target::PowerItem(i) => {
                self.open_power(false);
                Some(Action::Power(POWER_ITEMS[i].1))
            }
            Target::Power => {
                self.open_power(!self.power_open);
                None
            }
            Target::Pinned(i) => self.pinned.get(i).map(|p| self.launch(p.0.clone())),
            Target::CardHead(n) => {
                let (pkg, w, _) = self.card_slots.get(n)?;
                let c = self.cards.get(n)?.as_ref()?;
                Some(Action::Pkg(if c.setup && !c.error.is_empty() {
                    crate::widgets::PkgClick::Settings(pkg.clone())
                } else {
                    crate::widgets::PkgClick::Link(pkg.clone(), w.clone())
                }))
            }
            Target::CardRow(n, i) => {
                let (pkg, w, _) = self.card_slots.get(n)?;
                Some(Action::Pkg(crate::widgets::PkgClick::Row(pkg.clone(), w.clone(), i)))
            }
            Target::App(i) => self.apps.get(i).map(|a| self.launch(a.target.clone())),
            Target::Answer(j) => self.pick_answer(j),
            Target::ToolsButton => {
                self.open_tools(true);
                None
            }
            Target::ToolBack => {
                if self.tool.is_some() {
                    // (From the left column this goes straight home.)
                    self.close_tool();
                } else {
                    self.open_tools(false);
                }
                None
            }
            Target::ToolChip(c) => {
                if let Some((_, y)) = self.tools_layout().0.get(c) {
                    self.set_scroll(*y);
                }
                None
            }
            Target::Tool(i) => {
                let id = tools::all().get(i)?.id;
                let from_column = !self.tools_page;
                let action = self.open_tool(id, None);
                // (Only an in-Start tool stays open to come back from.)
                self.from_column = from_column && self.tool.is_some();
                action
            }
            Target::ToolRow(i) => self.tool_row_action(i),
            Target::Recent(i) => self.recent.get(i).map(|r| Action::Launch(r.path.clone())),
            Target::Place(i) => Some(Action::Launch(PLACES[i].1.to_string())),
            Target::Profile => Some(Action::Launch("ms-settings:yourinfo".into())),
            Target::Settings => Some(Action::Settings),
            Target::Clips => {
                crate::appwin::launch(&["--clips"]);
                Some(Action::Close)
            }
        }
    }

    pub fn on_wheel(&mut self, delta: i16) {
        if self.jump_open || self.power_open {
            return;
        }
        // Over the left column's Tools section, that scrolls instead.
        let home = !self.tools_page && self.tool.is_none() && !self.searching();
        if let Some((x, y, w, h)) = self.col_area.filter(|_| home) {
            let (mx, my) = self.mouse;
            if mx >= x && mx < x + w && my >= y && my < y + h {
                let max = (self.col_content() - h).max(0.0);
                self.col_scroll_target = (self.col_scroll_target - delta as f32 / 120.0 * COL_TILE_H).clamp(0.0, max);
                self.dirty = true;
                return;
            }
        }
        self.set_scroll(self.scroll_target - delta as f32 / 120.0 * LIST_ROW * 3.0);
    }

    // ------------------------------------------------------------- frames --

    /// Top and bottom of the scrolling list, in layout units.
    fn list_area(&self) -> (f32, f32) {
        if self.tools_page && self.tool.is_none() && !self.searching() {
            return (TOOLS_TOP, self.geo.h - PAD);
        }
        (TOP + 30.0, self.geo.h - PAD)
    }

    pub fn wants_frame(&self) -> bool {
        self.window_visible
            && (self.dirty
                || !self.reveal.settled()
                || !self.side_anim.settled()
                || !self.jump.settled()
                || !self.power_anim.settled()
                || !self.list_anim.settled()
                || self.scroll != self.scroll_target
                || self.col_scroll != self.col_scroll_target
                || self.bar > 0.0)
    }

    pub fn step(&mut self, dt: f32) -> bool {
        let mut moving = self.reveal.step(dt);
        for s in [&mut self.side_anim, &mut self.jump, &mut self.power_anim, &mut self.list_anim] {
            moving |= s.step(dt);
        }
        // Scrolling eases toward its target instead of jumping.
        let d = self.scroll_target - self.scroll;
        if d.abs() > 0.4 {
            self.scroll += d * (1.0 - (-dt * 16.0).exp());
            moving = true;
        } else if d != 0.0 {
            self.scroll = self.scroll_target;
            moving = true;
        }
        let d = self.col_scroll_target - self.col_scroll;
        if d.abs() > 0.4 {
            self.col_scroll += d * (1.0 - (-dt * 16.0).exp());
            moving = true;
        } else if d != 0.0 {
            self.col_scroll = self.col_scroll_target;
            moving = true;
        }
        if self.bar > 0.0 {
            self.bar = (self.bar - dt * 0.8).max(0.0);
            moving = true;
        }
        moving
    }

    /// Draws the launcher at `place` (off the taskbar, whichever edge it's
    /// on, with `place.bounds` the screen): centred along the bar, or with
    /// its start (left edge, or top beside an upright taskbar) at `start`
    /// when the taskbar is left-aligned.
    pub fn render(
        &mut self,
        gfx: &mut Gfx,
        dock: &mut Dock,
        place: crate::edges::Anchor,
        start: Option<i32>,
    ) -> Result<()> {
        use crate::edges::Along;
        let monitor = place.bounds;
        self.dirty = false;
        let g = self.geo;
        if !self.window_visible {
            return Ok(());
        }
        if !self.open && self.reveal.value < 0.01 {
            self.window_visible = false;
            self.layer.release();
            self.backdrop.hide();
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            return Ok(());
        }
        let k = self.k;
        let (pw, ph) = ((g.w * k).ceil() as i32, (g.h * k).ceil() as i32);
        let slide = ((1.0 - self.reveal.value.clamp(0.0, 1.0)) * 28.0 * k) as i32;
        let (lo, _) = place.edge.along(monitor);
        let along = match (self.position, start) {
            (Position::Center, _) | (Position::Auto, None) => Along::Middle,
            (Position::Left, _) => Along::Start(lo + (12.0 * k) as i32),
            (Position::Auto, Some(a)) => Along::Start(a),
        };
        let place = crate::edges::Anchor { along, ..place }.further((12.0 * k) as i32);
        let POINT { x, y } = place.place(pw, ph, 0);
        let (dx, dy) = place.slide(slide);
        let pos = POINT { x: x + dx, y: y + dy };
        if self.open {
            crate::mousehook::set_rect(0, Some(RECT { left: x, top: y, right: x + pw, bottom: y + ph }));
        }

        // Glass while it slides in and out too, not only once it has landed.
        let glass = self.acrylic && self.reveal.value > theme::GLASS_FROM;
        let screen = RECT { left: pos.x, top: pos.y, right: pos.x + pw, bottom: pos.y + ph };

        // Icons for what is on screen (loaded lazily through the dock's cache).
        // (The Tools page and an open tool draw their own.)
        let searching = self.searching() && !self.tools_page && self.tool.is_none();
        let tools_shown = self.tools_page || self.tool.is_some();
        if (tools_shown || g.tools_col) && self.glyphs.is_none() {
            self.glyphs = gfx.icon_font(22.0);
        }
        let (top, list_bottom) = self.list_area();
        let row_h = if searching { RESULT_ROW } else { LIST_ROW };
        let first = (self.scroll / row_h) as usize;
        let count = ((list_bottom - top) / row_h) as usize + 2;
        let visible: Vec<(usize, Row)> = if searching {
            (first..self.result_rows()).take(count).filter_map(|r| self.result_at(r).map(|row| (r, row))).collect()
        } else if g.show_all {
            self.rows.iter().copied().enumerate().skip(first).take(count).collect()
        } else {
            Vec::new()
        };
        // Icons are fetched at exactly the pixel size they're drawn at.
        let px = |s: f32| (s * k).round() as u32;
        let row_px = px(if searching { 30.0 } else { 22.0 });
        let mut row_icons: Vec<Option<ID2D1Bitmap>> = Vec::with_capacity(visible.len());
        for &(_, row) in &visible {
            row_icons.push(match row {
                Row::App(i) => dock.icon(self.icon_id(&self.apps[i].target), gfx, row_px),
                // Settings, commands and files with their own icons, not a glyph.
                Row::Answer(j) => self.answers.get(j).and_then(answer_icon).and_then(|id| dock.icon(&id, gfx, row_px)),
                Row::Letter(_) => None,
            });
        }
        let (pinned_icons, recent_icons): (Vec<_>, Vec<_>) = if searching || tools_shown {
            (Vec::new(), Vec::new())
        } else {
            (
                self.pinned
                    .iter()
                    .take(if g.show_pinned { g.cols * g.prows } else { 0 })
                    .map(|(t, _)| dock.icon(self.icon_id(t), gfx, px(32.0)))
                    .collect(),
                if g.show_recent {
                    self.recent.iter().map(|r| dock.icon(&r.path, gfx, px(28.0))).collect()
                } else {
                    Vec::new()
                },
            )
        };

        self.hits.clear();
        gfx.begin(&mut self.layer, pw, ph, k)?;
        {
            let p = gfx.painter();
            let f = &gfx.fonts;
            let r = self.radius;
            // Over the blur only the theme's wash (it also keeps the pixels
            // clickable); without blur a solid panel.
            theme::panel(&p, 0.0, 0.0, g.w, g.h, r, glass, self.opacity, 0.97, 1.0);
            if g.show_side {
                p.clip(1.0, 1.0, g.side - 1.0, g.h - 2.0);
                p.rrect(0.0, 0.0, g.side + r * 2.0, g.h, r, Color(0.0, 0.0, 0.0, 0.08));
                p.unclip();
            }

            // Search box across the two right-hand columns.
            let (sx, sw, sh) = (g.mx, g.w - PAD - g.mx, 38.0);
            p.rrect(sx, 18.0, sw, sh, sh / 2.0, Color::white(0.07));
            p.stroke_rrect(sx + 0.5, 18.5, sw - 1.0, sh - 1.0, sh / 2.0, Color::white(0.08), 1.0);
            p.stroke_circle(sx + 22.0, 36.0, 5.5, Color::white(0.65), 1.5);
            p.line(sx + 26.0, 40.0, sx + 30.0, 44.0, Color::white(0.65), 1.5);
            if self.query.is_empty() {
                let hint = match self.tool {
                    Some(t) if !t.hint.is_empty() => t.hint,
                    Some(t) => t.blurb,
                    None if self.tools_page => "Search tools",
                    None if g.show_tools && g.search_tools => "Search for apps and tools",
                    None => "Search for apps",
                };
                p.text(hint, &f.body, sx + 40.0, 18.0, sw - 60.0, sh, Align::Left, Color::white(0.45));
                p.line(sx + 39.0, 28.0, sx + 39.0, 46.0, Color::white(0.8), 1.2);
            } else {
                let tw = gfx.measure(&self.query, &f.body).min(sw - 62.0);
                if self.all_selected {
                    p.rrect(sx + 38.0, 26.0, tw + 4.0, 22.0, 4.0, theme::accent().alpha(0.45));
                }
                p.text(&self.query, &f.body, sx + 40.0, 18.0, sw - 60.0, sh, Align::Left, Color::white(0.95));
                if !self.all_selected {
                    let cx = gfx.measure(&self.query[..self.caret_at()], &f.body).min(sw - 62.0);
                    p.line(sx + 40.0 + cx + 1.0, 28.0, sx + 40.0 + cx + 1.0, 46.0, Color::white(0.8), 1.2);
                }
            }

            // Rows ease in one after another when the list opens or changes.
            let ripple = self.list_anim.value;
            let ease = |n: usize| {
                let t = (ripple * 1.9 - n.min(10) as f32 * 0.09).clamp(0.0, 1.0);
                t * t * (3.0 - 2.0 * t)
            };
            // Scroll bar, visible only while the list is moving.
            let bar_alpha = (self.bar * 2.0).min(1.0) * 0.3;
            let list_scroll = self.scroll;
            let draw_bar = |total: f32, x: f32| {
                let view = list_bottom - top;
                if bar_alpha > 0.01 && total > view {
                    let bh = (view * view / total).max(24.0);
                    let by = top + list_scroll / (total - view) * (view - bh);
                    p.rrect(x, by, 3.0, bh, 1.5, Color::white(bar_alpha));
                }
            };

            if tools_shown {
                self.draw_tools(&p, f, top, list_bottom);
            } else if searching {
                p.text("Best matches", &f.label, g.mx + 4.0, TOP, 300.0, 22.0, Align::Left, Color::white(0.9));
                p.clip(g.mx - 6.0, top, g.w - PAD - g.mx + 6.0, list_bottom - top);
                for (vi, (&(row, item), icon)) in visible.iter().zip(&row_icons).enumerate() {
                    let e = ease(vi);
                    let y = top + row as f32 * RESULT_ROW - self.scroll + (1.0 - e) * 14.0;
                    let i = match item {
                        Row::App(i) => i,
                        Row::Answer(j) => {
                            // A sum, conversion, command or web search.
                            let Some(a) = self.answers.get(j) else { continue };
                            let t = Target::Answer(j);
                            let selected = row == self.selected;
                            let (x, w) = (g.mx - 6.0, g.w - PAD - g.mx + 6.0);
                            if self.hovered == Some(t) || selected {
                                let fill = if selected { 0.10 } else { 0.06 };
                                p.rrect(x, y + 2.0, w, RESULT_ROW - 4.0, 6.0, Color::white(fill * e));
                            }
                            if selected {
                                p.rrect(x, y + 14.0, 3.0, RESULT_ROW - 28.0, 1.5, theme::accent().alpha(e));
                            }
                            let tool = match &a.run {
                                smart::Run::Tool(id) => {
                                    Some(tools::get(id).map_or((0xE90F, None), |t| (t.icon, Some(t.cat))))
                                }
                                _ => None,
                            };
                            match icon {
                                _ if tool.is_some() => {
                                    let (glyph, cat) = tool.unwrap_or((0xE90F, None));
                                    let c = cat.map_or(theme::accent(), cat_colour);
                                    p.rrect(g.mx + 9.0, y + 9.0, 28.0, 28.0, 7.0, c.alpha(0.25 * e));
                                    if let (Some(font), Some(ch)) = (&f.icons, char::from_u32(glyph)) {
                                        let (cx, cy) = (g.mx + 23.0, y + RESULT_ROW / 2.0);
                                        p.text(
                                            &ch.to_string(),
                                            font,
                                            cx - 8.0,
                                            cy - 8.0,
                                            16.0,
                                            16.0,
                                            Align::Center,
                                            Color::white(0.95 * e),
                                        );
                                    }
                                }
                                Some(_) => {
                                    draw_icon(&p, icon.as_ref(), g.mx + 8.0, y + (RESULT_ROW - 30.0) / 2.0, 30.0, e)
                                }
                                None => {
                                    answer_glyph(&p, a.kind, g.mx + 23.0, y + RESULT_ROW / 2.0, Color::white(0.85 * e))
                                }
                            }
                            let font = if a.kind == smart::Kind::Sum || a.kind == smart::Kind::Unit {
                                &f.title
                            } else {
                                &f.body
                            };
                            let tw = g.w - g.mx - 90.0 - 120.0;
                            p.text(&a.title, font, g.mx + 50.0, y, tw, RESULT_ROW, Align::Left, Color::white(0.95 * e));
                            let dx = g.mx + 50.0 + tw;
                            let c = Color::white(0.5 * e);
                            p.text(&a.detail, &f.small, dx, y, g.w - PAD - dx - 6.0, RESULT_ROW, Align::Right, c);
                            let (vy0, vy1) = (y.max(top), (y + RESULT_ROW).min(list_bottom));
                            if vy1 > vy0 {
                                self.hits.push((t, x, vy0, w, vy1 - vy0));
                            }
                            continue;
                        }
                        Row::Letter(_) => continue,
                    };
                    let t = Target::App(i);
                    let selected = row == self.selected;
                    if self.hovered == Some(t) || selected {
                        let a = if selected { 0.10 } else { 0.06 };
                        p.rrect(
                            g.mx - 6.0,
                            y + 2.0,
                            g.w - PAD - g.mx + 6.0,
                            RESULT_ROW - 4.0,
                            6.0,
                            Color::white(a * e),
                        );
                    }
                    if selected {
                        p.rrect(g.mx - 6.0, y + 14.0, 3.0, RESULT_ROW - 28.0, 1.5, theme::accent().alpha(e));
                    }
                    draw_icon(&p, icon.as_ref(), g.mx + 8.0, y + (RESULT_ROW - 30.0) / 2.0, 30.0, e);
                    let name = &self.apps[i].name;
                    p.text(
                        name,
                        &f.body,
                        g.mx + 50.0,
                        y,
                        g.w - g.mx - 90.0,
                        RESULT_ROW,
                        Align::Left,
                        Color::white(0.95 * e),
                    );
                    let (vy0, vy1) = (y.max(top), (y + RESULT_ROW).min(list_bottom));
                    if vy1 > vy0 {
                        self.hits.push((t, g.mx - 6.0, vy0, g.w - PAD - g.mx + 6.0, vy1 - vy0));
                    }
                }
                if self.result_rows() == 0 {
                    p.text(
                        "No apps found",
                        &f.body,
                        g.mx,
                        top + 10.0,
                        g.w - g.mx - PAD,
                        30.0,
                        Align::Left,
                        Color::white(0.5 * ease(0)),
                    );
                }
                p.unclip();
                draw_bar(self.result_rows() as f32 * RESULT_ROW, g.w - 8.0);
            } else {
                // The Tools button, top right of the first column (where
                // Windows 11 has its All apps button), unless the tools sit
                // in the column themselves.
                if g.show_tools && !g.tools_col {
                    let bw = 84.0;
                    let bx = if g.mid { g.mx + g.cols as f32 * CELL_W - bw } else { g.w - PAD - bw };
                    let t = Target::ToolsButton;
                    let hot = self.hovered == Some(t);
                    p.rrect(bx, TOP - 2.0, bw, 26.0, 13.0, Color::white(if hot { 0.13 } else { 0.07 }));
                    p.stroke_rrect(bx + 0.5, TOP - 1.5, bw - 1.0, 25.0, 12.5, Color::white(0.08), 1.0);
                    if let (Some(font), Some(ch)) = (&f.icons, char::from_u32(0xE90F)) {
                        p.text(
                            &ch.to_string(),
                            font,
                            bx + 7.0,
                            TOP + 3.0,
                            16.0,
                            16.0,
                            Align::Center,
                            Color::white(0.9),
                        );
                    }
                    p.text("Tools", &f.small, bx + 28.0, TOP - 2.0, bw - 40.0, 26.0, Align::Left, Color::white(0.92));
                    let (cx, cy) = (bx + bw - 13.0, TOP + 11.0);
                    p.line(cx - 2.0, cy - 4.0, cx + 2.0, cy, Color::white(0.7), 1.3);
                    p.line(cx + 2.0, cy, cx - 2.0, cy + 4.0, Color::white(0.7), 1.3);
                    self.hits.push((t, bx, TOP - 2.0, bw, 26.0));
                }

                // The left column's sections, in the order they're set to.
                // Pinned is as tall as its rows; Recent and Tools share the rest.
                let (pinned_h, recent_h, tools_h) = self.column_heights();
                self.col_area = None;
                let cw_col = g.cols as f32 * CELL_W;
                let mut sy = TOP;
                for part in g.order {
                    match part {
                        Part::Pinned if g.show_pinned => {
                            p.text("Pinned", &f.label, g.mx + 4.0, sy, 200.0, 22.0, Align::Left, Color::white(0.9));
                            let grid_y = sy + 28.0;
                            let pins = self.pinned.iter().zip(&pinned_icons).enumerate();
                            for (i, ((_, name), icon)) in pins {
                                let (col, row) = ((i % g.cols) as f32, (i / g.cols) as f32);
                                let (x, y) = (g.mx + col * CELL_W, grid_y + row * CELL_H);
                                let t = Target::Pinned(i);
                                if self.hovered == Some(t) {
                                    p.rrect(x + 2.0, y, CELL_W - 4.0, CELL_H - 4.0, 6.0, Color::white(0.07));
                                }
                                draw_icon(&p, icon.as_ref(), x + CELL_W / 2.0 - 16.0, y + 12.0, 32.0, 1.0);
                                p.text(
                                    name,
                                    &f.small,
                                    x + 4.0,
                                    y + 52.0,
                                    CELL_W - 8.0,
                                    18.0,
                                    Align::Center,
                                    Color::white(0.88),
                                );
                                self.hits.push((t, x + 2.0, y, CELL_W - 4.0, CELL_H - 4.0));
                            }
                            if self.pinned.is_empty() {
                                let hint = "Right-click an app to pin it";
                                p.text(hint, &f.small, g.mx + 4.0, grid_y, 300.0, 20.0, Align::Left, Color::white(0.5));
                            }
                            sy += pinned_h;
                        }
                        Part::Recent if g.show_recent => {
                            let ry = sy;
                            p.text("Recent", &f.label, g.mx + 4.0, ry, 200.0, 22.0, Align::Left, Color::white(0.9));
                            let fits = ((recent_h - 28.0) / RECENT_ROW).max(0.0) as usize;
                            for (i, (file, icon)) in self.recent.iter().zip(&recent_icons).take(fits).enumerate() {
                                let y = ry + 28.0 + i as f32 * RECENT_ROW;
                                let t = Target::Recent(i);
                                let w = cw_col;
                                if self.hovered == Some(t) {
                                    p.rrect(g.mx, y, w, RECENT_ROW - 4.0, 6.0, Color::white(0.07));
                                }
                                draw_icon(&p, icon.as_ref(), g.mx + 8.0, y + 7.0, 28.0, 1.0);
                                p.text(
                                    &file.name,
                                    &f.body,
                                    g.mx + 46.0,
                                    y + 3.0,
                                    w - 56.0,
                                    20.0,
                                    Align::Left,
                                    Color::white(0.92),
                                );
                                p.text(
                                    &file.ago,
                                    &f.small,
                                    g.mx + 46.0,
                                    y + 21.0,
                                    w - 56.0,
                                    16.0,
                                    Align::Left,
                                    Color::white(0.5),
                                );
                                self.hits.push((t, g.mx, y, w, RECENT_ROW - 4.0));
                            }
                            if self.recent.is_empty() {
                                let hint = "Files you open show up here";
                                p.text(
                                    hint,
                                    &f.small,
                                    g.mx + 4.0,
                                    ry + 28.0,
                                    300.0,
                                    20.0,
                                    Align::Left,
                                    Color::white(0.5),
                                );
                            }
                            sy += recent_h;
                        }
                        Part::Tools if g.tools_col => {
                            self.draw_col_tools(&p, f, sy, tools_h);
                            sy += tools_h;
                        }
                        _ => {}
                    }
                }
                if g.mid && !self.cards.is_empty() {
                    let bottom = g.h - PAD - if g.show_side { 0.0 } else { 40.0 };
                    self.draw_cards(&p, f, sy, bottom);
                }

                if g.show_all {
                    // All apps, A to Z.
                    let rw = g.rw;
                    let mark = self.hits.len();
                    if g.mid {
                        p.line(g.rx - 8.0, TOP, g.rx - 8.0, g.h - PAD, Color::white(0.06), 1.0);
                    }
                    p.text("All apps", &f.label, g.rx + 4.0, TOP, rw, 22.0, Align::Left, Color::white(0.9));
                    p.clip(g.rx - 4.0, top, rw + 4.0, list_bottom - top);
                    for (vi, (&(row, item), icon)) in visible.iter().zip(&row_icons).enumerate() {
                        let e = ease(vi);
                        let y = top + row as f32 * LIST_ROW - self.scroll + (1.0 - e) * 12.0;
                        match item {
                            Row::Letter(l) => {
                                let s = l.to_string();
                                if self.hovered == Some(Target::Header(l)) && !self.jump_open {
                                    p.rrect(g.rx - 4.0, y + 1.0, rw + 4.0, LIST_ROW - 2.0, 5.0, Color::white(0.05 * e));
                                }
                                p.text(
                                    &s,
                                    &f.label,
                                    g.rx + 8.0,
                                    y + 6.0,
                                    rw,
                                    LIST_ROW - 6.0,
                                    Align::Left,
                                    theme::accent().alpha(e),
                                );
                                let (vy0, vy1) = (y.max(top), (y + LIST_ROW).min(list_bottom));
                                if vy1 > vy0 {
                                    self.hits.push((Target::Header(l), g.rx - 4.0, vy0, rw + 4.0, vy1 - vy0));
                                }
                            }
                            Row::Answer(_) => {}
                            Row::App(i) => {
                                let t = Target::App(i);
                                if self.hovered == Some(t) {
                                    p.rrect(g.rx - 4.0, y + 1.0, rw + 4.0, LIST_ROW - 2.0, 5.0, Color::white(0.07 * e));
                                }
                                draw_icon(&p, icon.as_ref(), g.rx + 6.0, y + (LIST_ROW - 22.0) / 2.0, 22.0, e);
                                let name = &self.apps[i].name;
                                p.text(
                                    name,
                                    &f.body,
                                    g.rx + 36.0,
                                    y,
                                    rw - 40.0,
                                    LIST_ROW,
                                    Align::Left,
                                    Color::white(0.92 * e),
                                );
                                let (vy0, vy1) = (y.max(top), (y + LIST_ROW).min(list_bottom));
                                if vy1 > vy0 {
                                    self.hits.push((t, g.rx - 4.0, vy0, rw + 4.0, vy1 - vy0));
                                }
                            }
                        }
                    }
                    if self.apps.is_empty() {
                        p.text("Loading\u{2026}", &f.body, g.rx + 8.0, top, rw, 30.0, Align::Left, Color::white(0.5));
                    }
                    p.unclip();
                    draw_bar(self.rows.len() as f32 * LIST_ROW, g.w - 8.0);

                    // The go-to-letter grid, over the list.
                    let ja = self.jump.value.clamp(0.0, 1.0);
                    if ja > 0.01 {
                        self.hits.truncate(mark);
                        let (ox, oy, ow, oh) = (g.rx - 6.0, top - 4.0, rw + 10.0, list_bottom - top + 4.0);
                        // Same flat panel as the menu, fading in; no outline.
                        p.rrect(ox, oy, ow, oh, 8.0, Color(0.14, 0.14, 0.15, 0.97 * ja));
                        let slide = (1.0 - ja) * 6.0;
                        let pad = 10.0;
                        p.text(
                            "Jump to",
                            &f.label,
                            ox + pad + 2.0,
                            oy + pad + slide,
                            ow,
                            20.0,
                            Align::Left,
                            Color::white(0.55 * ja),
                        );
                        let (gx, gy) = (ox + pad, oy + pad + 28.0 + slide);
                        let (cw, ch) = ((ow - pad * 2.0) / 4.0, ((oh - pad * 2.0 - 28.0) / 7.0).min(56.0));
                        let mut cells = Vec::new();
                        // A big typographic index: no tiles, just the letters.
                        for (n, &l) in LETTERS.iter().enumerate() {
                            let has = self.rows.iter().any(|r| matches!(r, Row::Letter(x) if *x == l));
                            let (cx, cy) = (gx + (n % 4) as f32 * cw, gy + (n / 4) as f32 * ch);
                            let hot = has && self.hovered == Some(Target::Jump(l));
                            if hot {
                                p.rrect(cx + 3.0, cy + 3.0, cw - 6.0, ch - 6.0, 10.0, Color::white(0.06 * ja));
                            }
                            let col = match (has, hot) {
                                (true, true) => theme::accent().alpha(ja),
                                (true, false) => Color::white(0.92 * ja),
                                (false, _) => Color::white(0.13 * ja),
                            };
                            p.text(&l.to_string(), &f.big, cx, cy, cw, ch, Align::Center, col);
                            if has && self.jump_open {
                                cells.push((Target::Jump(l), cx + 3.0, cy + 3.0, cw - 6.0, ch - 6.0));
                            }
                        }
                        self.hits.extend(cells);
                        if self.jump_open {
                            self.hits.push((Target::JumpBg, ox, oy, ow, oh));
                        }
                    }
                }
            }

            // Sidebar, drawn last so it can open over the menu. Its hit areas
            // go first in the list so they win over what's underneath.
            let mut side_hits: Vec<(Target, f32, f32, f32, f32)> = Vec::new();
            let mut power_pos = (g.mx, g.h - PAD - 36.0);
            if g.show_side {
                let ea = if g.compact { self.side_anim.value.clamp(0.0, 1.0) } else { 1.0 };
                let sw = if g.compact { RAIL + (SIDE - RAIL) * ea } else { SIDE };
                // Labels fade in once the panel is mostly open.
                let la = if g.compact { ((ea - 0.4) / 0.6).clamp(0.0, 1.0) } else { 1.0 };
                let iw = sw - 20.0;
                let ih = SIDE_ROW - 4.0;
                if g.compact && ea > 0.01 {
                    p.clip(0.0, 0.0, sw, g.h);
                    p.rrect(0.0, 0.0, sw + r * 2.0, g.h, r, Color(0.085, 0.085, 0.095, 0.97 * (ea * 2.0).min(1.0)));
                    p.unclip();
                    p.line(sw - 0.5, 14.0, sw - 0.5, g.h - 14.0, Color::white(0.06 * ea), 1.0);
                }
                p.clip(0.0, 0.0, sw, g.h);
                let user = std::env::var("USERNAME").unwrap_or_default();
                let mut py = 14.0;
                if g.compact {
                    py = 12.0;
                    if self.hovered == Some(Target::Burger) {
                        p.rrect(10.0, py, iw, ih, 5.0, Color::white(0.07));
                    }
                    draw_glyph(&p, Glyph::Menu, 26.0, py + ih / 2.0, Color::white(0.88));
                    side_hits.push((Target::Burger, 10.0, py, iw, ih));
                    py += SIDE_ROW;
                }
                let mut top = py;
                if g.show_profile {
                    let ph = if g.compact { 40.0 } else { 44.0 };
                    if self.hovered == Some(Target::Profile) {
                        p.rrect(10.0, py, iw, ph, 6.0, Color::white(0.07));
                    }
                    match self.avatar.as_ref().and_then(|(_, px)| p.bitmap(AVATAR_PX, AVATAR_PX, px)) {
                        Some(bmp) => p.image(&bmp, 12.0, py + ph / 2.0 - 14.0, 28.0, 28.0, 1.0),
                        None => {
                            p.circle(26.0, py + ph / 2.0, 14.0, theme::accent());
                            let initial: String =
                                user.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
                            p.text(
                                &initial,
                                &f.label,
                                12.0,
                                py + ph / 2.0 - 15.0,
                                28.0,
                                30.0,
                                Align::Center,
                                Color::white(1.0),
                            );
                        }
                    }
                    if la > 0.02 {
                        p.text(&user, &f.title, 48.0, py, sw - 60.0, ph, Align::Left, Color::white(0.95 * la));
                    }
                    side_hits.push((Target::Profile, 10.0, py, iw, ph));
                    top = if g.compact { py + ph + 6.0 } else { TOP };
                }

                let side_item = |hits: &mut Vec<_>, t: Target, label: &str, glyph: Glyph, y: f32| {
                    if self.hovered == Some(t) {
                        p.rrect(10.0, y, iw, ih, 5.0, Color::white(0.07));
                    }
                    draw_glyph(&p, glyph, 26.0, y + ih / 2.0, Color::white(0.88));
                    if la > 0.02 {
                        p.text(label, &f.body, 48.0, y, sw - 58.0, ih, Align::Left, Color::white(0.9 * la));
                    }
                    hits.push((t, 10.0, y, iw, ih));
                };
                let shown = PLACES.iter().enumerate().filter(|(i, _)| g.places[*i]);
                for (slot, (i, (label, _, glyph))) in shown.enumerate() {
                    side_item(&mut side_hits, Target::Place(i), label, *glyph, top + slot as f32 * SIDE_ROW);
                }
                let extra = g.show_cascade as usize + g.show_clips as usize;
                let rule_y = g.h - PAD - SIDE_ROW * (extra + 1) as f32 - 6.0;
                p.line(18.0, rule_y, sw - 18.0, rule_y, Color::white(0.08), 1.0);
                let mut row = extra + 1;
                if g.show_clips {
                    side_item(&mut side_hits, Target::Clips, "Clips", Glyph::Clips, g.h - PAD - SIDE_ROW * row as f32);
                    row -= 1;
                }
                if g.show_cascade {
                    side_item(&mut side_hits, Target::Settings, "Cascade", Glyph::Gear, g.h - PAD - SIDE_ROW * row as f32);
                }
                side_item(&mut side_hits, Target::Power, "Power", Glyph::Power, g.h - PAD - SIDE_ROW);
                p.unclip();
                if g.compact && ea > 0.01 {
                    side_hits.push((Target::SideBg, 0.0, 0.0, sw, g.h));
                }
                power_pos = (10.0, g.h - PAD - SIDE_ROW - 4.0);
            } else {
                // No sidebar: just Cascade settings and power, bottom left.
                let buttons = [(Target::Clips, Glyph::Clips), (Target::Settings, Glyph::Gear), (Target::Power, Glyph::Power)];
                let shown = buttons.iter().filter(|(t, _)| match t {
                    Target::Settings => g.show_cascade,
                    Target::Clips => g.show_clips,
                    _ => true,
                });
                for (n, &(t, glyph)) in shown.enumerate() {
                    let cx = g.mx + 14.0 + n as f32 * 40.0;
                    let cy = g.h - PAD - 16.0;
                    if self.hovered == Some(t) {
                        p.circle(cx, cy, 16.0, Color::white(0.10));
                    }
                    draw_glyph(&p, glyph, cx, cy, Color::white(0.88));
                    side_hits.push((t, cx - 16.0, cy - 16.0, 32.0, 32.0));
                }
            }
            self.hits.splice(0..0, side_hits);

            // The power menu, drawn by Cascade instead of a Windows popup.
            let pa = self.power_anim.value.clamp(0.0, 1.0);
            if pa > 0.01 {
                let mut pop: Vec<(Target, f32, f32, f32, f32)> = Vec::new();
                let h = POWER_ITEMS.len() as f32 * POWER_ROW + 8.0 + 12.0;
                let (x0, y1) = power_pos;
                let y0 = y1 - h + (1.0 - pa) * 10.0;
                p.rrect(x0 - 1.0, y0 - 1.0, POWER_W + 2.0, h + 2.0, 11.0, Color(0.0, 0.0, 0.0, 0.25 * pa));
                p.rrect(x0, y0, POWER_W, h, 10.0, Color(0.13, 0.13, 0.14, 0.98 * pa));
                p.stroke_rrect(x0 + 0.5, y0 + 0.5, POWER_W - 1.0, h - 1.0, 10.0, Color::white(0.12 * pa), 1.0);
                let mut y = y0 + 6.0;
                for (i, (label, _)) in POWER_ITEMS.iter().enumerate() {
                    if i == 3 {
                        p.line(x0 + 12.0, y + 4.0, x0 + POWER_W - 12.0, y + 4.0, Color::white(0.10 * pa), 1.0);
                        y += 8.0;
                    }
                    let t = Target::PowerItem(i);
                    if self.hovered == Some(t) {
                        p.rrect(x0 + 6.0, y, POWER_W - 12.0, POWER_ROW - 2.0, 6.0, Color::white(0.10 * pa));
                    }
                    p.text(
                        label,
                        &f.body,
                        x0 + 18.0,
                        y,
                        POWER_W - 30.0,
                        POWER_ROW - 2.0,
                        Align::Left,
                        Color::white(0.93 * pa),
                    );
                    if self.power_open {
                        pop.push((t, x0 + 6.0, y, POWER_W - 12.0, POWER_ROW - 2.0));
                    }
                    y += POWER_ROW;
                }
                if self.power_open {
                    pop.push((Target::PowerBg, 0.0, 0.0, g.w, g.h));
                }
                self.hits.splice(0..0, pop);
            }
        }
        let alpha = (self.reveal.value.clamp(0.0, 1.0) * 255.0) as u8;
        let shown = gfx.present(&self.layer, self.hwnd, pos, pw, ph, alpha);
        if !glass {
            self.backdrop.hold(screen);
        } else if self.backdrop.track(screen, None, self.hwnd) {
            self.dirty = true;
        }
        shown
    }
}

impl Launcher {
    /// How tall the left column's Pinned, Recent and Tools sections are
    /// (0 for one that's off): Pinned fits its rows, Recent and Tools share
    /// what's left, Recent taking no more than its files need.
    fn column_heights(&self) -> (f32, f32, f32) {
        let g = self.geo;
        // Keep clear of the bottom-left buttons when there's no sidebar.
        let bottom = g.h - PAD - if g.show_side { 0.0 } else { 40.0 };
        let pin_rows = self.pinned.len().div_ceil(g.cols.max(1)).clamp(1, g.prows.max(1)) as f32;
        let pinned_h = if g.show_pinned { 28.0 + pin_rows * CELL_H + 10.0 } else { 0.0 };
        let flex = (bottom - TOP - pinned_h).max(0.0);
        let cards: f32 = self.card_heights().iter().sum();
        let cards = if g.show_recent || g.tools_col { cards.min(flex * 0.6) } else { cards.min(flex) };
        let flex = flex - cards;
        let (recent_h, tools_h) = match (g.show_recent, g.tools_col) {
            (true, true) => {
                let need = 28.0 + self.recent.len().max(1) as f32 * RECENT_ROW + 10.0;
                let r = need.min((flex * 0.5).max(28.0 + 2.0 * RECENT_ROW + 10.0)).min(flex);
                (r, flex - r)
            }
            (true, false) => (flex, 0.0),
            (false, true) => (0.0, flex),
            (false, false) => (0.0, 0.0),
        };
        (pinned_h, recent_h, tools_h)
    }

    /// How tall each package card in the left column is (0 for one that
    /// hasn't said anything yet): its title and up to `CARD_ROWS` rows.
    fn card_heights(&self) -> Vec<f32> {
        if !self.geo.mid {
            return vec![0.0; self.cards.len()];
        }
        self.cards
            .iter()
            .map(|c| match c {
                None => 0.0,
                Some(c) if c.is_blank() => 0.0,
                Some(c) => {
                    let lines = if !c.error.is_empty() { 1 } else { c.rows.len().clamp(1, CARD_ROWS) };
                    28.0 + lines as f32 * CARD_ROW + 10.0
                }
            })
            .collect()
    }

    /// The package cards under the left column's sections, from `y` down to
    /// `bottom`: each one's title (its link), and its rows (a page, or its
    /// action told to the package), squeezed to what fits.
    fn draw_cards(&mut self, p: &Painter, f: &crate::gfx::Fonts, mut y: f32, bottom: f32) {
        let g = self.geo;
        let w = g.cols as f32 * CELL_W;
        let heights = self.card_heights();
        for (n, h) in heights.into_iter().enumerate() {
            if h <= 0.0 || y + 28.0 + CARD_ROW > bottom + 1.0 {
                continue;
            }
            let Some(c) = self.cards[n].clone() else { continue };
            let glyph = self.card_slots[n].2;
            let title = if c.title.is_empty() { self.card_slots[n].1.clone() } else { c.title.clone() };
            let head = Target::CardHead(n);
            let lit = self.hovered == Some(head);
            if lit {
                p.rrect(g.mx, y - 2.0, w, 26.0, 6.0, Color::white(0.05));
            }
            p.glyph_at(glyph, g.mx + 12.0, y + 11.0, 14.0, Color::white(0.75));
            p.text(&title, &f.label, g.mx + 26.0, y, w - 90.0, 22.0, Align::Left, Color::white(0.9));
            if !c.badge.is_empty() {
                p.text(&c.badge, &f.small, g.mx + w - 80.0, y, 72.0, 22.0, Align::Right, Color::white(0.55));
            }
            if !c.link.is_empty() || (c.setup && !c.error.is_empty()) {
                self.hits.push((head, g.mx, y - 2.0, w, 26.0));
            }
            let mut ry = y + 28.0;
            if !c.error.is_empty() {
                let msg = if c.setup { format!("{} Click the title to set it up.", c.error) } else { c.error.clone() };
                p.text_wrap(&msg, &f.small, g.mx + 8.0, ry + 2.0, w - 16.0, CARD_ROW - 4.0, Color::white(0.7));
            } else if c.rows.is_empty() {
                let msg = if !c.value.is_empty() { format!("{}  {}", c.value, c.sub) } else { c.empty.clone() };
                p.text(&msg, &f.small, g.mx + 8.0, ry, w - 16.0, CARD_ROW - 4.0, Align::Left, Color::white(0.55));
            } else {
                let fits = (((bottom - ry) / CARD_ROW).max(0.0) as usize).min(CARD_ROWS);
                for (i, r) in c.rows.iter().take(fits).enumerate() {
                    let t = Target::CardRow(n, i);
                    let click = !r.url.is_empty() || !r.action.is_empty();
                    if click && self.hovered == Some(t) {
                        p.rrect(g.mx, ry, w, CARD_ROW - 4.0, 6.0, Color::white(0.07));
                    }
                    let icon = if r.icon.is_empty() { 0 } else { crate::packages::glyph(&r.icon) };
                    let tx = if icon != 0 {
                        p.glyph_at(icon, g.mx + 20.0, ry + (CARD_ROW - 4.0) / 2.0, 15.0, Color::white(0.8));
                        g.mx + 40.0
                    } else {
                        g.mx + 10.0
                    };
                    let vw = if r.value.is_empty() { 0.0 } else { (p.measure(&r.value, &f.small) + 6.0).min(w * 0.35) };
                    let tw = (g.mx + w - 10.0 - vw - tx).max(10.0);
                    if r.sub.is_empty() {
                        p.text(&r.text, &f.body, tx, ry, tw, CARD_ROW - 4.0, Align::Left, Color::white(0.92));
                    } else {
                        p.text(&r.text, &f.body, tx, ry + 2.0, tw, 20.0, Align::Left, Color::white(0.92));
                        p.text(&r.sub, &f.small, tx, ry + 19.0, tw, 16.0, Align::Left, Color::white(0.5));
                    }
                    if vw > 0.0 {
                        let col = match r.tone.as_str() {
                            "good" => Color(0.40, 0.85, 0.50, 1.0),
                            "bad" => Color(1.0, 0.42, 0.42, 1.0),
                            "warn" => Color(1.0, 0.65, 0.30, 1.0),
                            _ => Color::white(0.6),
                        };
                        p.text(&r.value, &f.small, g.mx + w - 10.0 - vw, ry, vw, CARD_ROW - 4.0, Align::Right, col);
                    }
                    if click {
                        self.hits.push((t, g.mx, ry, w, CARD_ROW - 4.0));
                    }
                    ry += CARD_ROW;
                }
            }
            y += h;
        }
    }

    /// The left column's Tools section at `y`, `h` tall: its heading, a
    /// button to the full Tools page (search and categories), and every
    /// tool as a tile, a category at a time, scrolling on its own.
    fn draw_col_tools(&mut self, p: &Painter, f: &crate::gfx::Fonts, y: f32, h: f32) {
        let g = self.geo;
        let ripple = self.list_anim.value;
        let ease = |n: usize| {
            let t = (ripple * 1.9 - n.min(10) as f32 * 0.09).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        };
        let w = g.cols as f32 * CELL_W;
        p.text("Tools", &f.label, g.mx + 4.0, y, 200.0, 22.0, Align::Left, Color::white(0.9));
        let bw = 56.0;
        let bx = g.mx + w - bw;
        let t = Target::ToolsButton;
        let hot = self.hovered == Some(t);
        p.rrect(bx, y - 2.0, bw, 26.0, 13.0, Color::white(if hot { 0.13 } else { 0.07 }));
        p.stroke_rrect(bx + 0.5, y - 1.5, bw - 1.0, 25.0, 12.5, Color::white(0.08), 1.0);
        p.text("All", &f.small, bx + 12.0, y - 2.0, bw - 28.0, 26.0, Align::Left, Color::white(0.92));
        let (cx, cy) = (bx + bw - 13.0, y + 11.0);
        p.line(cx - 2.0, cy - 4.0, cx + 2.0, cy, Color::white(0.7), 1.3);
        p.line(cx + 2.0, cy, cx - 2.0, cy + 4.0, Color::white(0.7), 1.3);
        self.hits.push((t, bx, y - 2.0, bw, 26.0));

        let top = y + 28.0;
        let bottom = (y + h - 6.0).max(top);
        let view = bottom - top;
        if view < COL_TILE_H * 0.5 {
            return;
        }
        let (cats, total) = self.col_layout();
        let max = (total - view).max(0.0);
        self.col_scroll_target = self.col_scroll_target.clamp(0.0, max);
        self.col_scroll = self.col_scroll.clamp(0.0, max);
        self.col_area = Some((g.mx - 6.0, top, w + 12.0, view));
        let cols = g.cols.max(1);
        p.clip(g.mx - 6.0, top, w + 12.0, view);
        let mut shown = 0;
        for (c, cy0) in &cats {
            let y0 = top + cy0 - self.col_scroll;
            if y0 + COL_CAT > top && y0 < bottom {
                p.text(c.name(), &f.small, g.mx + 4.0, y0, w, COL_CAT - 4.0, Align::Left, Color::white(0.55));
            }
            for (k, (i, tool)) in tools::all().iter().enumerate().filter(|(_, t)| t.cat == *c).enumerate() {
                let (col, row) = (k % cols, k / cols);
                let (tx, ty) = (g.mx + col as f32 * CELL_W, y0 + COL_CAT + row as f32 * COL_TILE_H);
                if ty + COL_TILE_H < top || ty > bottom {
                    continue;
                }
                let e = ease(shown);
                shown += 1;
                let t = Target::Tool(i);
                if self.hovered == Some(t) {
                    p.rrect(tx + 2.0, ty, CELL_W - 4.0, COL_TILE_H - 4.0, 8.0, Color::white(0.07));
                }
                let lift = (1.0 - e) * 6.0;
                let (cx, cy) = (tx + CELL_W / 2.0, ty + 24.0 + lift);
                p.rrect(cx - 17.0, cy - 17.0, 34.0, 34.0, 10.0, cat_colour(tool.cat).alpha(0.24 * e));
                if let (Some(font), Some(ch)) = (self.glyphs.as_ref(), char::from_u32(tool.icon)) {
                    p.text(
                        &ch.to_string(),
                        font,
                        cx - 17.0,
                        cy - 17.0,
                        34.0,
                        34.0,
                        Align::Center,
                        Color::white(0.95 * e),
                    );
                }
                // The name, on two lines if it needs them.
                let ink = Color::white(0.9 * e);
                let room = CELL_W - 8.0;
                let ny = ty + 46.0 + lift;
                if p.measure(tool.name, &f.small) <= room {
                    p.text(tool.name, &f.small, tx + 4.0, ny, room, 16.0, Align::Center, ink);
                } else {
                    let mid = tool.name.len() / 2;
                    let cut = tool
                        .name
                        .match_indices(' ')
                        .map(|(i, _)| i)
                        .min_by_key(|i| (*i as i64 - mid as i64).abs())
                        .unwrap_or(mid);
                    let (a, b) = tool.name.split_at(cut);
                    p.text(a.trim(), &f.small, tx + 4.0, ny - 1.0, room, 15.0, Align::Center, ink);
                    p.text(b.trim(), &f.small, tx + 4.0, ny + 13.0, room, 15.0, Align::Center, ink);
                }
                let (vy0, vy1) = (ty.max(top), (ty + COL_TILE_H - 4.0).min(bottom));
                if vy1 > vy0 {
                    self.hits.push((t, tx + 2.0, vy0, CELL_W - 4.0, vy1 - vy0));
                }
            }
        }
        p.unclip();
        // A faint bar while there's more to scroll to.
        if total > view {
            let bh = (view * view / total).max(20.0);
            let by = top + self.col_scroll / (total - view) * (view - bh);
            p.rrect(g.mx + w + 3.0, by, 3.0, bh, 1.5, Color::white(0.14));
        }
    }

    /// The Tools page (categories and tiles, or the tools that match the
    /// search), or the tool that's open: its answers, and its QR code.
    fn draw_tools(&mut self, p: &Painter, f: &crate::gfx::Fonts, top: f32, bottom: f32) {
        let g = self.geo;
        let ripple = self.list_anim.value;
        let ease = |n: usize| {
            let t = (ripple * 1.9 - n.min(10) as f32 * 0.09).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        };
        let accent = theme::accent();
        let cw = g.w - PAD - g.mx;
        let glyph = |p: &Painter, font: Option<&IDWriteTextFormat>, code: u32, cx: f32, cy: f32, s: f32, c: Color| {
            if let (Some(font), Some(ch)) = (font, char::from_u32(code)) {
                p.text(&ch.to_string(), font, cx - s, cy - s, s * 2.0, s * 2.0, Align::Center, c);
            }
        };

        // Back, and where you are.
        let back = Target::ToolBack;
        if self.hovered == Some(back) {
            p.circle(g.mx + 9.0, TOP + 11.0, 13.0, Color::white(0.1));
        }
        p.line(g.mx + 11.0, TOP + 5.0, g.mx + 5.0, TOP + 11.0, Color::white(0.85), 1.5);
        p.line(g.mx + 5.0, TOP + 11.0, g.mx + 11.0, TOP + 17.0, Color::white(0.85), 1.5);
        self.hits.push((back, g.mx - 4.0, TOP - 2.0, 26.0, 26.0));
        let title = self.tool.map_or("Tools", |t| t.name);
        p.text(title, &f.label, g.mx + 28.0, TOP, 260.0, 22.0, Align::Left, Color::white(0.92));
        if let Some(t) = self.tool {
            p.text(t.blurb, &f.small, g.mx + 200.0, TOP, cw - 200.0, 22.0, Align::Right, Color::white(0.5));
        }

        // A row of the open tool, or of the tools found.
        let row_at = |n: usize, e: f32| top + n as f32 * RESULT_ROW - self.scroll + (1.0 - e) * 14.0;
        let bar = |p: &Painter, total: f32| {
            let view = bottom - top;
            let a = (self.bar * 2.0).min(1.0) * 0.3;
            if a > 0.01 && total > view {
                let bh = (view * view / total).max(24.0);
                let by = top + self.scroll / (total - view) * (view - bh);
                p.rrect(g.w - 8.0, by, 3.0, bh, 1.5, Color::white(a));
            }
        };

        if let Some(tool) = self.tool {
            let mut x0 = g.mx - 6.0;
            if let Some((n, dark)) = &self.tool_qr {
                // The QR code, black on white with its quiet border, left of the rows.
                let size = (bottom - top - 8.0).min(232.0).min(cw * 0.45);
                let (qx, qy) = (g.mx, top + 4.0);
                let e = ease(0);
                p.rrect(qx, qy, size, size, 10.0, Color(1.0, 1.0, 1.0, e));
                let m = size / (*n as f32 + 8.0);
                let ink = Color(0.0, 0.0, 0.0, e);
                for y in 0..*n {
                    let mut x = 0;
                    while x < *n {
                        if dark[y * n + x] {
                            let start = x;
                            while x < *n && dark[y * n + x] {
                                x += 1;
                            }
                            let px = qx + (start as f32 + 4.0) * m;
                            p.rrect(px, qy + (y as f32 + 4.0) * m, (x - start) as f32 * m + 0.3, m + 0.3, 0.0, ink);
                        } else {
                            x += 1;
                        }
                    }
                }
                x0 = g.mx + size + 14.0;
            }
            let w = g.w - PAD - x0 + 6.0;
            p.clip(x0, top, w, bottom - top);
            for (i, row) in self.tool_rows.iter().enumerate() {
                let e = ease(i);
                let y = row_at(i, e);
                if y + RESULT_ROW < top || y > bottom {
                    continue;
                }
                let t = Target::ToolRow(i);
                let pickable = row.run != ttext::Do::Info;
                let selected = pickable && i == self.selected;
                if pickable && (self.hovered == Some(t) || selected) {
                    p.rrect(
                        x0,
                        y + 2.0,
                        w,
                        RESULT_ROW - 4.0,
                        6.0,
                        Color::white(if selected { 0.10 } else { 0.06 } * e),
                    );
                }
                if selected {
                    p.rrect(x0, y + 14.0, 3.0, RESULT_ROW - 28.0, 1.5, accent.alpha(e));
                }
                let (cx, cy) = (x0 + 29.0, y + RESULT_ROW / 2.0);
                match row.swatch {
                    Some([r, gg, b]) => {
                        let c = Color(r as f32 / 255.0, gg as f32 / 255.0, b as f32 / 255.0, e);
                        p.rrect(cx - 13.0, cy - 13.0, 26.0, 26.0, 7.0, c);
                        p.stroke_rrect(cx - 12.5, cy - 12.5, 25.0, 25.0, 6.5, Color::white(0.2 * e), 1.0);
                    }
                    None => {
                        let code = match row.run {
                            ttext::Do::Copy(_) => 0xE8C8,
                            ttext::Do::Open(_) => 0xE8A7,
                            ttext::Do::Act(_) => tool.icon,
                            ttext::Do::Info => 0xE946,
                        };
                        glyph(
                            p,
                            f.icons.as_ref(),
                            code,
                            cx,
                            cy,
                            8.0,
                            Color::white(if pickable { 0.85 } else { 0.5 } * e),
                        );
                    }
                }
                let lw = (w * 0.3).min(170.0);
                let font = if row.show.chars().count() < 28 && pickable { &f.title } else { &f.body };
                let ink = Color::white(if pickable { 0.95 } else { 0.6 } * e);
                p.text(&row.show, font, x0 + 56.0, y, w - 56.0 - lw - 12.0, RESULT_ROW, Align::Left, ink);
                p.text(
                    &row.label,
                    &f.small,
                    x0 + w - lw - 10.0,
                    y,
                    lw,
                    RESULT_ROW,
                    Align::Right,
                    Color::white(0.5 * e),
                );
                if pickable {
                    let (vy0, vy1) = (y.max(top), (y + RESULT_ROW).min(bottom));
                    if vy1 > vy0 {
                        self.hits.push((t, x0, vy0, w, vy1 - vy0));
                    }
                }
            }
            p.unclip();
            bar(p, self.tool_rows.len() as f32 * RESULT_ROW);
            return;
        }

        if self.searching() {
            let w = cw + 6.0;
            p.clip(g.mx - 6.0, top, w, bottom - top);
            for (n, &i) in self.tool_hits.iter().enumerate() {
                let Some(tool) = tools::all().get(i) else { continue };
                let e = ease(n);
                let y = row_at(n, e);
                if y + RESULT_ROW < top || y > bottom {
                    continue;
                }
                let t = Target::Tool(i);
                let selected = n == self.selected;
                if self.hovered == Some(t) || selected {
                    p.rrect(
                        g.mx - 6.0,
                        y + 2.0,
                        w,
                        RESULT_ROW - 4.0,
                        6.0,
                        Color::white(if selected { 0.10 } else { 0.06 } * e),
                    );
                }
                if selected {
                    p.rrect(g.mx - 6.0, y + 14.0, 3.0, RESULT_ROW - 28.0, 1.5, accent.alpha(e));
                }
                p.rrect(g.mx + 9.0, y + 9.0, 28.0, 28.0, 7.0, cat_colour(tool.cat).alpha(0.25 * e));
                glyph(p, f.icons.as_ref(), tool.icon, g.mx + 23.0, y + RESULT_ROW / 2.0, 8.0, Color::white(0.95 * e));
                p.text(tool.name, &f.body, g.mx + 50.0, y, cw * 0.45, RESULT_ROW, Align::Left, Color::white(0.95 * e));
                let detail = format!("{}  \u{b7}  {}", tool.blurb, tool.cat.name());
                p.text(
                    &detail,
                    &f.small,
                    g.mx + 50.0 + cw * 0.45,
                    y,
                    cw * 0.55 - 56.0,
                    RESULT_ROW,
                    Align::Right,
                    Color::white(0.5 * e),
                );
                let (vy0, vy1) = (y.max(top), (y + RESULT_ROW).min(bottom));
                if vy1 > vy0 {
                    self.hits.push((t, g.mx - 6.0, vy0, w, vy1 - vy0));
                }
            }
            if self.tool_hits.is_empty() {
                p.text("No tools found", &f.body, g.mx, top + 10.0, cw, 30.0, Align::Left, Color::white(0.5 * ease(0)));
            }
            p.unclip();
            bar(p, self.tool_hits.len() as f32 * RESULT_ROW);
            return;
        }

        // The categories, as chips that jump to them.
        let (cats, total, cols) = self.tools_layout();
        let current = cats.iter().rposition(|(_, y)| *y <= self.scroll_target + 1.0).unwrap_or(0);
        let mut x = g.mx;
        let chip_y = TOP + 30.0;
        for (ci, (c, _)) in cats.iter().enumerate() {
            let label = c.name();
            let w = p.measure(label, &f.small) + 22.0;
            if x + w > g.w - PAD {
                break;
            }
            let t = Target::ToolChip(ci);
            let on = ci == current;
            let fill =
                if on { accent.alpha(0.85) } else { Color::white(if self.hovered == Some(t) { 0.13 } else { 0.06 }) };
            p.rrect(x, chip_y, w, 24.0, 12.0, fill);
            p.text(label, &f.small, x, chip_y, w, 24.0, Align::Center, Color::white(0.95));
            self.hits.push((t, x, chip_y, w, 24.0));
            x += w + 6.0;
        }

        // The tiles, a category at a time.
        let tw = cw / cols as f32;
        p.clip(g.mx - 6.0, top, cw + 12.0, bottom - top);
        let mut shown = 0;
        for (c, cy0) in &cats {
            let y0 = top + cy0 - self.scroll;
            if y0 + CAT_ROW > top && y0 < bottom {
                p.text(c.name(), &f.label, g.mx + 4.0, y0, 200.0, CAT_ROW - 6.0, Align::Left, Color::white(0.9));
            }
            for (k, (i, tool)) in tools::all().iter().enumerate().filter(|(_, t)| t.cat == *c).enumerate() {
                let (col, row) = (k % cols, k / cols);
                let (tx, ty) = (g.mx + col as f32 * tw, y0 + CAT_ROW + row as f32 * TILE_H);
                if ty + TILE_H < top || ty > bottom {
                    continue;
                }
                let e = ease(shown);
                shown += 1;
                let t = Target::Tool(i);
                if self.hovered == Some(t) {
                    p.rrect(tx + 2.0, ty, tw - 4.0, TILE_H - 4.0, 8.0, Color::white(0.07));
                }
                let lift = (1.0 - e) * 8.0;
                let (cx, cy) = (tx + tw / 2.0, ty + 28.0 + lift);
                p.rrect(cx - 20.0, cy - 20.0, 40.0, 40.0, 11.0, cat_colour(tool.cat).alpha(0.24 * e));
                glyph(p, self.glyphs.as_ref(), tool.icon, cx, cy, 20.0, Color::white(0.95 * e));
                // The name, on two lines if it needs them.
                let ink = Color::white(0.9 * e);
                let room = tw - 8.0;
                let ny = ty + 52.0 + lift;
                if p.measure(tool.name, &f.small) <= room {
                    p.text(tool.name, &f.small, tx + 4.0, ny, room, 16.0, Align::Center, ink);
                } else {
                    let mid = tool.name.len() / 2;
                    let cut = tool
                        .name
                        .match_indices(' ')
                        .map(|(i, _)| i)
                        .min_by_key(|i| (*i as i64 - mid as i64).abs())
                        .unwrap_or(mid);
                    let (a, b) = tool.name.split_at(cut);
                    p.text(a.trim(), &f.small, tx + 4.0, ny - 1.0, room, 15.0, Align::Center, ink);
                    p.text(b.trim(), &f.small, tx + 4.0, ny + 13.0, room, 15.0, Align::Center, ink);
                }
                let (vy0, vy1) = (ty.max(top), (ty + TILE_H - 4.0).min(bottom));
                if vy1 > vy0 {
                    self.hits.push((t, tx + 2.0, vy0, tw - 4.0, vy1 - vy0));
                }
            }
        }
        p.unclip();
        bar(p, total);
    }
}

/// The little picture beside a search answer, centred on (cx, cy).
fn answer_glyph(p: &Painter, kind: smart::Kind, cx: f32, cy: f32, c: Color) {
    match kind {
        smart::Kind::Sum => {
            // A calculator: its screen and keys.
            p.stroke_rrect(cx - 8.0, cy - 10.0, 16.0, 20.0, 3.0, c, 1.4);
            p.rrect(cx - 5.0, cy - 7.0, 10.0, 4.0, 1.0, c);
            for (dx, dy) in [(-4.0, 1.0), (0.0, 1.0), (4.0, 1.0), (-4.0, 5.0), (0.0, 5.0), (4.0, 5.0)] {
                p.circle(cx + dx, cy + dy, 1.2, c);
            }
        }
        smart::Kind::Unit => {
            // A ruler.
            p.stroke_rrect(cx - 11.0, cy - 4.0, 22.0, 8.0, 1.5, c, 1.4);
            for i in 0..5 {
                let x = cx - 7.0 + i as f32 * 3.5;
                p.line(x, cy - 4.0, x, cy - if i % 2 == 0 { 0.5 } else { 2.0 }, c, 1.2);
            }
        }
        smart::Kind::Command => {
            // A prompt: > and a line.
            p.line(cx - 8.0, cy - 5.0, cx - 3.0, cy, c, 1.6);
            p.line(cx - 3.0, cy, cx - 8.0, cy + 5.0, c, 1.6);
            p.line(cx, cy + 5.0, cx + 8.0, cy + 5.0, c, 1.6);
        }
        smart::Kind::File => {
            // A page with its corner turned.
            p.line(cx - 6.0, cy - 9.0, cx + 2.0, cy - 9.0, c, 1.4);
            p.line(cx + 2.0, cy - 9.0, cx + 7.0, cy - 4.0, c, 1.4);
            p.line(cx + 7.0, cy - 4.0, cx + 7.0, cy + 9.0, c, 1.4);
            p.line(cx + 7.0, cy + 9.0, cx - 6.0, cy + 9.0, c, 1.4);
            p.line(cx - 6.0, cy + 9.0, cx - 6.0, cy - 9.0, c, 1.4);
            p.line(cx + 2.0, cy - 9.0, cx + 2.0, cy - 4.0, c, 1.2);
            p.line(cx + 2.0, cy - 4.0, cx + 7.0, cy - 4.0, c, 1.2);
        }
        smart::Kind::Setting | smart::Kind::Tool => {
            draw_glyph(p, Glyph::Gear, cx, cy, c);
        }
        smart::Kind::Clock => {
            // A clock face at ten past ten.
            p.stroke_circle(cx, cy, 9.0, c, 1.4);
            p.line(cx, cy, cx - 3.5, cy - 4.5, c, 1.6);
            p.line(cx, cy, cx + 5.0, cy - 2.5, c, 1.4);
        }
        smart::Kind::Web => {
            // A globe.
            p.stroke_circle(cx, cy, 9.0, c, 1.4);
            p.line(cx - 9.0, cy, cx + 9.0, cy, c, 1.2);
            p.line(cx, cy - 9.0, cx, cy + 9.0, c, 1.2);
            // Its meridians, as two curves either side of the middle one.
            p.arc(cx + 9.0, cy, 12.6, 2.5, 3.78, c, 1.2);
            p.arc(cx - 9.0, cy, 12.6, -0.64, 0.64, c, 1.2);
        }
    }
}

fn draw_icon(p: &Painter, icon: Option<&ID2D1Bitmap>, x: f32, y: f32, s: f32, a: f32) {
    match icon {
        Some(b) => p.icon(b, x + s / 2.0, y + s / 2.0, a),
        None => p.rrect(x + s * 0.1, y + s * 0.1, s * 0.8, s * 0.8, s * 0.2, Color::white(0.12 * a)),
    }
}

/// Small line icons for the sidebar, drawn around (cx, cy), about 16 units.
fn draw_glyph(p: &Painter, g: Glyph, cx: f32, cy: f32, c: Color) {
    let w = 1.3;
    match g {
        Glyph::Gear => {
            p.stroke_circle(cx, cy, 3.0, c, w);
            p.stroke_circle(cx, cy, 6.0, c, w);
            for j in 0..8 {
                let a = j as f32 * std::f32::consts::FRAC_PI_4;
                p.line(cx + a.cos() * 6.0, cy + a.sin() * 6.0, cx + a.cos() * 8.0, cy + a.sin() * 8.0, c, 2.0);
            }
        }
        Glyph::Folder => {
            p.stroke_rrect(cx - 8.0, cy - 5.0, 16.0, 11.0, 1.5, c, w);
            p.line(cx - 8.0, cy - 5.0, cx - 7.0, cy - 7.0, c, w);
            p.line(cx - 7.0, cy - 7.0, cx - 2.5, cy - 7.0, c, w);
            p.line(cx - 2.5, cy - 7.0, cx - 1.0, cy - 5.0, c, w);
        }
        Glyph::Download => {
            p.line(cx, cy - 7.0, cx, cy + 3.0, c, w);
            p.line(cx - 4.0, cy - 1.0, cx, cy + 3.0, c, w);
            p.line(cx + 4.0, cy - 1.0, cx, cy + 3.0, c, w);
            p.line(cx - 7.0, cy + 7.0, cx + 7.0, cy + 7.0, c, w);
        }
        Glyph::Document => {
            p.stroke_rrect(cx - 6.0, cy - 8.0, 12.0, 16.0, 1.5, c, w);
            for dy in [-3.0, 0.0, 3.0] {
                p.line(cx - 3.0, cy + dy, cx + 3.0, cy + dy, c, w);
            }
        }
        Glyph::Picture => {
            p.stroke_rrect(cx - 8.0, cy - 6.0, 16.0, 12.0, 1.5, c, w);
            p.circle(cx + 3.5, cy - 2.0, 1.5, c);
            p.line(cx - 6.0, cy + 4.0, cx - 2.0, cy - 1.0, c, w);
            p.line(cx - 2.0, cy - 1.0, cx + 2.0, cy + 4.0, c, w);
        }
        Glyph::Music => {
            p.circle(cx - 3.5, cy + 5.0, 2.5, c);
            p.line(cx - 1.2, cy + 5.0, cx - 1.2, cy - 7.0, c, w);
            p.line(cx - 1.2, cy - 7.0, cx + 6.0, cy - 4.5, c, w);
        }
        Glyph::Video => {
            p.stroke_rrect(cx - 8.0, cy - 5.0, 11.0, 10.0, 1.5, c, w);
            p.polygon(&[(cx + 4.0, cy - 1.0), (cx + 8.0, cy - 4.0), (cx + 8.0, cy + 4.0), (cx + 4.0, cy + 1.0)], c);
        }
        Glyph::Globe => {
            p.stroke_circle(cx, cy, 7.5, c, w);
            p.line(cx - 7.5, cy, cx + 7.5, cy, c, w);
            p.stroke_rrect(cx - 3.5, cy - 7.5, 7.0, 15.0, 3.5, c, w);
        }
        Glyph::Menu => {
            for dy in [-5.0, 0.0, 5.0] {
                p.line(cx - 7.0, cy + dy, cx + 7.0, cy + dy, c, w + 0.2);
            }
        }
        Glyph::Clips => {
            // A clapperboard-less film frame with a record dot.
            p.stroke_rrect(cx - 8.0, cy - 6.0, 16.0, 12.0, 2.5, c, w);
            p.circle(cx, cy, 2.8, c);
        }
        Glyph::Power => {
            p.arc(cx, cy + 0.5, 7.0, -1.05, 4.19, c, w + 0.3);
            p.line(cx, cy - 8.0, cx, cy - 1.0, c, w + 0.3);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{expand_path, letter_of, parse_order, path_like, score, Part};

    #[test]
    fn left_column_order_reads_every_part_once() {
        assert_eq!(parse_order("pinned,recent,tools"), [Part::Pinned, Part::Recent, Part::Tools]);
        assert_eq!(parse_order("tools"), [Part::Tools, Part::Pinned, Part::Recent]);
        assert_eq!(parse_order("recent,recent,x"), [Part::Recent, Part::Pinned, Part::Tools]);
    }

    #[test]
    fn reads_typed_paths() {
        for q in ["C:\\Users", "d:/games", "\\\\nas\\share", "~", "~\\Downloads", "%USERPROFILE%\\x", "\"C:\\a b\""] {
            assert!(path_like(q), "{q}");
        }
        for q in ["c:", "chrome", "50%", "2/3", "paint", "a:b"] {
            assert!(!path_like(q), "{q}");
        }
        assert_eq!(expand_path("c:/a/b"), "c:\\a\\b");
    }

    #[test]
    fn ranks_matches() {
        assert_eq!(score("Visual Studio Code", "vis"), Some(0));
        assert_eq!(score("Visual Studio Code", "code"), Some(1));
        assert_eq!(score("Notepad", "pad"), Some(2));
        assert_eq!(score("Visual Studio Code", "vsc"), Some(3));
        assert_eq!(score("Notepad", "xyz"), None);
    }

    #[test]
    fn groups_by_letter() {
        assert_eq!(letter_of("notepad"), 'N');
        assert_eq!(letter_of("7-Zip"), '#');
        assert_eq!(letter_of(""), '#');
    }
}

/// Where Ctrl+Left lands: the start of the word before `at`.
fn word_before(s: &str, at: usize) -> usize {
    let head = s[..at].trim_end_matches(|c: char| !c.is_alphanumeric());
    head.trim_end_matches(|c: char| c.is_alphanumeric()).len()
}

/// Where Ctrl+Right lands: the end of the next word after `at`.
fn word_after(s: &str, at: usize) -> usize {
    let tail = &s[at..];
    let rest = tail.trim_start_matches(|c: char| !c.is_alphanumeric());
    let rest = rest.trim_start_matches(|c: char| c.is_alphanumeric());
    s.len() - rest.len()
}
