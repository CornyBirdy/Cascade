//! Cascade's own Run box (Win+R, and Run in the Win+X menu), in place of
//! Windows': type a program, a folder, a document or a website, with or
//! without arguments, and it opens. Folders go to Cascade's Files (unless
//! File Explorer is picked as the file manager), never Explorer, and Store
//! apps' stand-ins (Calculator, Notepad, Paint) are Cascade's own in shell
//! mode, as from Start.
//!
//! The box is its own process (`cascade.exe --run`), like Cascade's other
//! apps, drawn in the apps' look. What's typed is checked there (so a name
//! nothing answers to gets its message in the box rather than a Windows
//! error), then handed to the main Cascade window (WM_COPYDATA), which opens
//! it the way Start does, knowing whether Cascade is the shell. Without a
//! main window, the box opens it itself.
//!
//! The history is Windows' own (RunMRU), so what you ran in Windows' Run is
//! there too, and the other way round. Ctrl+Shift+Enter runs as
//! administrator, as in Windows' box.

use std::path::Path;

use windows::core::{w, BOOL, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::FileSystem::SearchPathW;
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::Registry::HKEY_CURRENT_USER;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetDoubleClickTime, GetFocus, GetKeyState, SetFocus, VK_CONTROL, VK_SHIFT,
};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::apps::{App, Ctx, Kit, Look};
use crate::gfx::{Align, Color, Fonts, Painter};

const CLASS: PCWSTR = w!("CascadeRun");
pub const AUMID: &str = "Cascade.Run";

/// WM_COPYDATA kinds the main window takes from Cascade's boxes: run this
/// (as administrator), and pin this to Start (see `startlinks`).
pub const COPY_RUN: usize = 0x4352_554E;
pub const COPY_RUN_ADMIN: usize = 0x4352_5541;
pub const COPY_PIN: usize = 0x4350_494E;

// ---------------------------------------------------------------- opening --

/// Shows the Run box (from the main process): the open one to the front,
/// or a new one.
pub fn open() {
    unsafe {
        if let Ok(h) = FindWindowW(CLASS, PCWSTR::null()) {
            if IsIconic(h).as_bool() {
                let _ = ShowWindow(h, SW_RESTORE);
            }
            let _ = SetForegroundWindow(h);
            return;
        }
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
    crate::appwin::launch(&["--run"]);
}

/// What's typed in the box comes to: what to do with it.
#[derive(Debug, Clone, PartialEq)]
pub enum Plan {
    Nothing,
    /// A folder (or a shell: place), for Files; empty for Files' start page.
    Folder(String),
    /// Something to open as Start would: a document, a web address, a
    /// protocol link (ms-settings:, mailto:...).
    Open(String),
    /// A program, and what to start it with.
    Launch(String, String),
}

/// File types that are programs (started with arguments, in your user
/// folder), not documents.
const PROGRAMS: [&str; 8] = ["exe", "com", "bat", "cmd", "msc", "cpl", "scr", "pif"];

fn ext(path: &str) -> String {
    let name = path.rsplit(['\\', '/']).next().unwrap_or(path);
    name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default()
}

fn unquote(t: &str) -> &str {
    let inner = t.strip_prefix('"').and_then(|t| t.strip_suffix('"'));
    match inner {
        Some(i) if !i.contains('"') => i,
        _ => t,
    }
}

/// `t`'s scheme (`https`, `ms-settings`, `shell`...), if it starts with one:
/// two letters at least, so a drive (`C:`) isn't one.
fn scheme(t: &str) -> Option<&str> {
    let (s, _) = t.split_once(':')?;
    let ok = s.len() >= 2
        && s.starts_with(|c: char| c.is_ascii_alphabetic())
        && s.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c));
    ok.then_some(s)
}

fn is_explorer(file: &str) -> bool {
    let f = unquote(file).to_ascii_lowercase();
    let name = f.rsplit(['\\', '/']).next().unwrap_or(&f);
    name == "explorer" || name == "explorer.exe"
}

/// The program and its arguments: a quoted program, else the first run of
/// words that's a file there (`C:\Program Files\x\app.exe -a`), else the
/// first word.
fn split_command<'a>(t: &'a str, is_file: &dyn Fn(&str) -> bool) -> (&'a str, &'a str) {
    if let Some(rest) = t.strip_prefix('"') {
        return match rest.split_once('"') {
            Some((file, args)) => (file, args.trim()),
            None => (rest, ""),
        };
    }
    let spaces: Vec<usize> = t.match_indices(' ').map(|(i, _)| i).collect();
    if t.contains(['\\', '/']) {
        for &i in &spaces {
            let head = &t[..i];
            if is_file(head) || (ext(head).is_empty() && is_file(&format!("{head}.exe"))) {
                return (head, t[i..].trim());
            }
        }
    }
    match spaces.first() {
        Some(&i) => (&t[..i], t[i..].trim()),
        None => (t, ""),
    }
}

/// What `text` (with %variables% already filled in) asks for. `home` is
/// your user folder, where `.`, `~` and `..` start from, as in Windows' box.
pub fn plan(text: &str, home: &str, is_dir: &dyn Fn(&str) -> bool, is_file: &dyn Fn(&str) -> bool) -> Plan {
    let t = text.trim();
    if t.is_empty() {
        return Plan::Nothing;
    }
    let home = home.trim_end_matches('\\');
    match t {
        "." | "~" => return Plan::Folder(home.to_string()),
        ".." => return Plan::Folder(home.rsplit_once('\\').map_or(home, |(p, _)| p).to_string()),
        "\\" | "/" => return Plan::Folder(format!("{}\\", home.get(..2).unwrap_or("C:"))),
        _ => {}
    }
    if let Some(rest) = t.strip_prefix("~\\").or_else(|| t.strip_prefix("~/")) {
        let p = format!("{home}\\{}", rest.replace('/', "\\"));
        if is_dir(&p) {
            return Plan::Folder(p);
        }
        if is_file(&p) {
            return Plan::Open(p);
        }
    }
    // Web addresses and links of every kind (ms-settings:, mailto:, steam:,
    // shell:startup...).
    if t.len() > 4 && t[..4].eq_ignore_ascii_case("www.") && !t.contains(' ') {
        return Plan::Open(format!("https://{t}"));
    }
    if let Some(s) = scheme(t) {
        return if s.eq_ignore_ascii_case("shell") { Plan::Folder(t.to_string()) } else { Plan::Open(t.to_string()) };
    }
    let whole = unquote(t);
    if is_dir(whole) {
        return Plan::Folder(whole.to_string());
    }
    if is_file(whole) {
        return if PROGRAMS.contains(&ext(whole).as_str()) {
            Plan::Launch(whole.to_string(), String::new())
        } else {
            Plan::Open(whole.to_string())
        };
    }
    if whole.starts_with("::{") {
        return Plan::Folder(whole.to_string());
    }
    let (file, args) = split_command(t, is_file);
    if is_explorer(file) {
        // `explorer`, `explorer C:\x`, `explorer /e,"C:\x"`, `explorer /select,file`: Files.
        if args.is_empty() {
            return Plan::Folder(String::new());
        }
        let select = args.to_ascii_lowercase().contains("/select");
        let last = args.rsplit(',').next().unwrap_or(args).trim();
        let target = unquote(last).trim();
        if target.starts_with('/') {
            return Plan::Folder(String::new());
        }
        if select {
            if let Some((dir, _)) = target.rsplit_once('\\') {
                let dir = if dir.len() == 2 { format!("{dir}\\") } else { dir.to_string() };
                return Plan::Folder(dir);
            }
        }
        if is_dir(target) || target.to_ascii_lowercase().starts_with("shell:") || target.starts_with("::{") {
            return Plan::Folder(target.to_string());
        }
        if is_file(target) {
            return Plan::Open(target.to_string());
        }
    }
    Plan::Launch(file.to_string(), args.to_string())
}

/// Fills in %variables%, as Windows' box does (an unknown one stays as typed).
pub fn expand(text: &str) -> String {
    expand_with(text, &|name| std::env::var(name).ok())
}

fn expand_with(text: &str, var: &dyn Fn(&str) -> Option<String>) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) if end > 0 && !after[..end].contains(' ') => match var(&after[..end]) {
                Some(v) => {
                    out.push_str(&v);
                    rest = &after[end + 1..];
                }
                None => {
                    out.push('%');
                    rest = after;
                }
            },
            _ => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn home() -> String {
    std::env::var("USERPROFILE").unwrap_or_else(|_| "C:\\".into())
}

/// `text` worked out with this PC's files.
pub fn plan_here(text: &str) -> Plan {
    let text = expand(text);
    plan(&text, &home(), &|p| Path::new(p).is_dir(), &|p| Path::new(p).is_file())
}

/// Whether a program by this name is there to start: a path to it, or a
/// name Windows finds (on the PATH, with any of PATHEXT's endings, in App
/// Paths, or a Store app's command).
pub fn findable(file: &str) -> bool {
    let file = unquote(file.trim());
    if file.is_empty() {
        return false;
    }
    let exts: Vec<String> = std::env::var("PATHEXT")
        .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into())
        .split(';')
        .filter(|e| !e.is_empty())
        .map(str::to_string)
        .chain([".MSC".into(), ".CPL".into()])
        .collect();
    let with_exts = |base: &str| -> bool {
        let p = Path::new(base);
        p.exists() || (ext(base).is_empty() && exts.iter().any(|e| Path::new(&format!("{base}{e}")).exists()))
    };
    if file.contains(['\\', '/', ':']) {
        return with_exts(file);
    }
    // On the PATH (System32 and the like), any ending.
    let mut buf = vec![0u16; 1024];
    let name = HSTRING::from(file);
    for e in std::iter::once(String::new()).chain(exts.iter().cloned()) {
        let found = unsafe {
            if e.is_empty() {
                SearchPathW(PCWSTR::null(), &name, PCWSTR::null(), Some(&mut buf), None)
            } else {
                SearchPathW(PCWSTR::null(), &name, &HSTRING::from(e.as_str()), Some(&mut buf), None)
            }
        };
        if found > 0 {
            return true;
        }
    }
    // Registered under App Paths (Chrome, Word, Firefox...).
    let lower = file.to_ascii_lowercase();
    let exe = if lower.ends_with(".exe") { file.to_string() } else { format!("{file}.exe") };
    for root in [HKEY_CURRENT_USER, windows::Win32::System::Registry::HKEY_LOCAL_MACHINE] {
        let key = format!("Software\\Microsoft\\Windows\\CurrentVersion\\App Paths\\{exe}");
        if crate::winset::reg_text(root, &key, "").is_some() {
            return true;
        }
    }
    // A Store app's command (wt, winget, python...).
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        if Path::new(&format!("{local}\\Microsoft\\WindowsApps\\{exe}")).exists() {
            return true;
        }
    }
    false
}

/// Why `plan` can't be opened, said for the box; None if it can.
pub fn problem(plan: &Plan, typed: &str) -> Option<String> {
    let missing = match plan {
        Plan::Launch(file, _) => !findable(file),
        _ => false,
    };
    missing.then(|| {
        let name = match plan {
            Plan::Launch(f, _) => f.as_str(),
            _ => typed,
        };
        format!("Cascade can't find \u{201C}{name}\u{201D}. Check the name, then try again.")
    })
}

/// Starts a program as Windows' box does: in your user folder, as
/// administrator when asked (Windows asks first). Waits for it to be
/// started, so it can run on a thread that ends straight after.
fn start(file: &str, args: &str, admin: bool) {
    let (file, args, dir) = (HSTRING::from(file), HSTRING::from(args), HSTRING::from(home()));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC,
        lpVerb: if admin { w!("runas") } else { w!("open") },
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(args.as_ptr()),
        lpDirectory: PCWSTR(dir.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    let r = unsafe { ShellExecuteExW(&mut info) };
    crate::config::log(&format!("run: started {file} {args} (admin {admin}): {}", r.is_ok()));
}

/// Cascade's own app for a Windows one whose usual version is a Store app,
/// which can't run without Explorer: (flag, what to open in it).
fn own_stand_in(file: &str, args: &str) -> Option<(&'static str, String)> {
    let f = unquote(file).to_ascii_lowercase();
    let name = f.rsplit(['\\', '/']).next().unwrap_or(&f).trim_end_matches(".exe");
    let flag = match name {
        "calc" => "--calc",
        "notepad" => "--notepad",
        "mspaint" | "pbrush" => "--paint",
        _ => return None,
    };
    Some((flag, unquote(args.trim()).to_string()))
}

/// Opens what was typed (the main process, from the box's hand-over).
pub fn execute(text: &str, admin: bool) {
    let plan = plan_here(text);
    crate::config::log(&format!("run: {text:?} -> {plan:?}"));
    match plan {
        Plan::Nothing => {}
        Plan::Folder(p) if p.is_empty() => crate::shellmode::open_files(),
        Plan::Folder(p) => crate::shell::open(&p),
        Plan::Open(t) if admin => crate::shell::open_as_admin(&t),
        Plan::Open(t) => crate::shell::open(&t),
        Plan::Launch(f, a) => {
            if crate::shellmode::active() && !admin {
                if let Some((flag, arg)) = own_stand_in(&f, &a) {
                    crate::appwin::launch(&[flag, &arg]);
                    return;
                }
            }
            // Windows' permission prompt, and starting a program, can wait: not on the window thread.
            std::thread::spawn(move || unsafe {
                let _ = windows::Win32::System::Com::CoInitializeEx(
                    None,
                    windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
                );
                start(&f, &a, admin);
            });
        }
    }
}

/// Opens it from the box itself, when there's no main window to hand it to.
fn execute_here(text: &str, admin: bool) {
    match plan_here(text) {
        Plan::Nothing => {}
        Plan::Folder(p) => {
            if crate::config::Config::load().file_manager == "explorer" {
                start("explorer.exe", &p, false);
            } else if p.is_empty() {
                crate::appwin::launch(&["--files"]);
            } else {
                crate::appwin::launch(&["--files", &p]);
            }
        }
        Plan::Open(t) => start(&t, "", admin),
        Plan::Launch(f, a) => start(&f, &a, admin),
    }
}

/// The main window's answer to a box's WM_COPYDATA, if it's one of Run's.
/// It's taken at once and opened just after (`RUN_NOW`): the box waits for
/// the answer, and opening can take a while. (Pins are the main window's
/// own to do: see `ui`.)
pub fn on_copydata(cds: &COPYDATASTRUCT) -> Option<LRESULT> {
    if cds.dwData != COPY_RUN && cds.dwData != COPY_RUN_ADMIN {
        return None;
    }
    let ptr = Box::into_raw(Box::new(copied_text(cds)));
    let admin = (cds.dwData == COPY_RUN_ADMIN) as usize;
    if !crate::msg::post(run_now(), admin, ptr as isize) {
        drop(unsafe { Box::from_raw(ptr) });
        return Some(LRESULT(0));
    }
    Some(LRESULT(1))
}

/// The message `on_copydata` posts to itself (wParam 1 for administrator,
/// lParam a boxed String), registered so it can't clash with Cascade's others.
pub fn run_now() -> u32 {
    static ID: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *ID.get_or_init(|| unsafe { RegisterWindowMessageW(w!("Cascade.RunNow")) })
}

/// `run_now`'s message arrived: opens what it carries.
pub fn on_run_now(wp: WPARAM, lp: LPARAM) {
    if lp.0 == 0 {
        return;
    }
    let text = unsafe { Box::from_raw(lp.0 as *mut String) };
    execute(&text, wp.0 == 1);
}

/// The text a WM_COPYDATA carries (UTF-16, as `hand_over` sends it).
pub fn copied_text(cds: &COPYDATASTRUCT) -> String {
    if cds.lpData.is_null() || cds.cbData < 2 {
        return String::new();
    }
    let s = unsafe { std::slice::from_raw_parts(cds.lpData as *const u16, cds.cbData as usize / 2) };
    String::from_utf16_lossy(s)
}

/// Sends `text` to the main Cascade window as `kind`; false if there's no
/// main window or it didn't take it. `from` is the box's window.
pub fn hand_over(from: HWND, kind: usize, text: &str) -> bool {
    let Some(main) = crate::helper::main_window() else { return false };
    let wide: Vec<u16> = text.encode_utf16().collect();
    let cds = COPYDATASTRUCT { dwData: kind, cbData: (wide.len() * 2) as u32, lpData: wide.as_ptr() as *mut _ };
    let mut result = 0usize;
    unsafe {
        // What it opens may come to the front.
        let mut pid = 0u32;
        GetWindowThreadProcessId(main, Some(&mut pid));
        let _ = AllowSetForegroundWindow(pid);
        let ok = SendMessageTimeoutW(
            main,
            WM_COPYDATA,
            WPARAM(from.0 as usize),
            LPARAM(&cds as *const _ as isize),
            SMTO_ABORTIFHUNG | SMTO_NORMAL,
            4000,
            Some(&mut result),
        );
        ok.0 != 0 && result == 1
    }
}

// ---------------------------------------------------------------- history --

const MRU: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\RunMRU";

/// Windows' Run history, newest first.
pub fn history() -> Vec<String> {
    let list = crate::winset::reg_text(HKEY_CURRENT_USER, MRU, "MRUList").unwrap_or_default();
    list.chars()
        .filter_map(|c| crate::winset::reg_text(HKEY_CURRENT_USER, MRU, &c.to_string()))
        .map(|v| strip_mru(&v).to_string())
        .filter(|v| !v.trim().is_empty())
        .collect()
}

/// An entry without the `\1` Windows ends each with.
fn strip_mru(v: &str) -> &str {
    v.strip_suffix("\\1").unwrap_or(v)
}

/// Where `cmd` goes in a RunMRU list (`list` its letters, newest first, and
/// `entry` what each letter holds): the new list, and the letter to write
/// `cmd` to (None if it's already there: only the order changes). At most
/// 26 entries; the oldest letter is reused once they're all taken.
fn mru_push(list: &str, entry: &dyn Fn(char) -> Option<String>, cmd: &str) -> (String, Option<char>) {
    let letters: Vec<char> = list.chars().filter(|c| c.is_ascii_lowercase()).collect();
    if let Some(&c) = letters.iter().find(|&&c| entry(c).is_some_and(|e| strip_mru(&e).eq_ignore_ascii_case(cmd))) {
        let rest: String = letters.iter().filter(|&&l| l != c).collect();
        return (format!("{c}{rest}"), None);
    }
    let free = ('a'..='z').find(|c| !letters.contains(c));
    let c = free.or_else(|| letters.last().copied()).unwrap_or('a');
    let rest: String = letters.iter().filter(|&&l| l != c).collect();
    (format!("{c}{rest}"), Some(c))
}

/// Puts `cmd` at the top of the history.
pub fn remember(cmd: &str) {
    let cmd = cmd.trim();
    if cmd.is_empty() {
        return;
    }
    let list = crate::winset::reg_text(HKEY_CURRENT_USER, MRU, "MRUList").unwrap_or_default();
    let entry = |c: char| crate::winset::reg_text(HKEY_CURRENT_USER, MRU, &c.to_string());
    let (list, slot) = mru_push(&list, &entry, cmd);
    if let Some(c) = slot {
        crate::winset::set_reg_text(HKEY_CURRENT_USER, MRU, &c.to_string(), &format!("{cmd}\\1"));
    }
    crate::winset::set_reg_text(HKEY_CURRENT_USER, MRU, "MRUList", &list);
}

// -------------------------------------------------------- the text boxes --
//
// Shared with the Add to Start box (`startlinks`): a native one-line text
// box in the apps' look, its Enter, Escape and arrows handed to the window.

/// Messages the text boxes' keys come as, to their window.
pub const KEY_ENTER: u32 = WM_APP + 1;
pub const KEY_ESCAPE: u32 = WM_APP + 2;
pub const KEY_UP: u32 = WM_APP + 3;
pub const KEY_DOWN: u32 = WM_APP + 4;

/// A one-line text box, child `id` of `parent`, in the apps' look. `paths`:
/// suggest files, folders and web addresses as you type, as Windows does.
pub fn make_edit(parent: HWND, id: u16, paths: bool) -> HWND {
    unsafe {
        let edit = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("EDIT"),
            w!(""),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(0x0080), // ES_AUTOHSCROLL
            0,
            0,
            10,
            10,
            Some(parent),
            Some(HMENU(id as usize as *mut _)),
            Some(crate::appwin::instance()),
            None,
        )
        .unwrap_or_default();
        theme_edit(edit);
        if paths {
            let _ = SHAutoComplete(edit, SHACF_FILESYSTEM | SHACF_URLALL);
        }
        edit
    }
}

/// The text box's suggestion list light or dark, as the look is.
pub fn theme_edit(edit: HWND) {
    let theme = if crate::apps::style().dark { w!("DarkMode_Explorer") } else { w!("Explorer") };
    unsafe {
        let _ = windows::Win32::UI::Controls::SetWindowTheme(edit, theme, PCWSTR::null());
    }
}

/// The text boxes' font, for the window's scale `k`.
pub fn edit_font(k: f32) -> HFONT {
    unsafe {
        CreateFontW(
            -((14.0 * k).round() as i32),
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            0,
            w!("Segoe UI"),
        )
    }
}

pub fn edit_text(edit: HWND) -> String {
    unsafe {
        let n = GetWindowTextLengthW(edit) as usize;
        let mut buf = vec![0u16; n + 1];
        let got = GetWindowTextW(edit, &mut buf) as usize;
        String::from_utf16_lossy(&buf[..got])
    }
}

/// Puts `text` in the box, the caret at its end.
pub fn set_edit_text(edit: HWND, text: &str) {
    unsafe {
        let _ = SetWindowTextW(edit, &HSTRING::from(text));
        let n = text.encode_utf16().count();
        SendMessageW(edit, 0x00B1, Some(WPARAM(n)), Some(LPARAM(n as isize))); // EM_SETSEL
    }
}

/// A text box's field, drawn under it (x, y, w, h): the field's colour,
/// the theme's edge, and the accent line along the bottom while it has the
/// focus, as Windows 11's text boxes.
pub fn draw_field(p: &Painter, x: f32, y: f32, w: f32, h: f32, focused: bool) {
    let s = crate::apps::style();
    let r = s.r(h, 4.0).max(if s.radius > 0.0 { 4.0 } else { 0.0 });
    let (_, back) = crate::apps::edit_colours();
    let solid = Color(
        (back & 0xFF) as f32 / 255.0,
        ((back >> 8) & 0xFF) as f32 / 255.0,
        ((back >> 16) & 0xFF) as f32 / 255.0,
        1.0,
    );
    p.rrect(x, y, w, h, r, solid);
    p.stroke_rrect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, r, s.line(), 1.0);
    if focused {
        p.clip(x, y, w, h);
        p.rrect(x, y + h - 2.0, w, 2.0, 0.0, s.accent);
        p.unclip();
    } else {
        p.line(x + r, y + h - 0.5, x + w - r, y + h - 0.5, s.ink(0.35), 1.0);
    }
}

/// Where a text box sits in its field (x, y, w, h, logical): `k` the
/// window's scale. The box is the font's height, centred, in from the sides.
pub fn place_edit(edit: HWND, k: f32, x: f32, y: f32, w: f32, h: f32) {
    let line = 20.0;
    let (l, t) = (((x + 10.0) * k).round() as i32, ((y + (h - line) / 2.0) * k).round() as i32);
    let (ww, hh) = (((w - 20.0) * k).round() as i32, (line * k).round() as i32);
    unsafe {
        let _ = MoveWindow(edit, l, t, ww.max(1), hh.max(1), true);
    }
}

/// Whether Windows' suggestion list under a text box is showing.
fn suggestions_up() -> bool {
    unsafe extern "system" fn each(h: HWND, found: LPARAM) -> BOOL {
        let mut name = [0u16; 32];
        let n = GetClassNameW(h, &mut name) as usize;
        if IsWindowVisible(h).as_bool() && String::from_utf16_lossy(&name[..n]) == "Auto-Suggest Dropdown" {
            *(found.0 as *mut bool) = true;
            return false.into();
        }
        true.into()
    }
    let mut found = false;
    unsafe {
        let _ = EnumThreadWindows(
            windows::Win32::System::Threading::GetCurrentThreadId(),
            Some(each),
            LPARAM(&mut found as *mut bool as isize),
        );
    }
    found
}

/// Enter, Escape and the arrows typed in a text box go to its window
/// (`KEY_ENTER`...; Enter's wParam is 1 with Ctrl+Shift held). While
/// Windows' suggestion list is up, Escape and the arrows are its own.
unsafe extern "system" fn key_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let m = &mut *(lp.0 as *mut MSG);
    if code >= 0 && wp.0 == 1 && (m.message == WM_KEYDOWN || m.message == WM_CHAR) {
        let mut class = [0u16; 8];
        let n = GetClassNameW(m.hwnd, &mut class) as usize;
        if String::from_utf16_lossy(&class[..n]).eq_ignore_ascii_case("edit") {
            let root = GetAncestor(m.hwnd, GA_ROOT);
            if m.message == WM_CHAR {
                // The Enter and Escape characters would only beep.
                if m.wParam.0 == 13 || m.wParam.0 == 27 {
                    m.message = WM_NULL;
                }
            } else {
                let held = |vk: u16| GetKeyState(vk as i32) < 0;
                let up = suggestions_up();
                let send = match m.wParam.0 as u16 {
                    0x0D => Some((KEY_ENTER, (held(VK_CONTROL.0) && held(VK_SHIFT.0)) as usize)),
                    0x1B if !up => Some((KEY_ESCAPE, 0)),
                    0x26 if !up => Some((KEY_UP, 0)),
                    0x28 if !up => Some((KEY_DOWN, 0)),
                    _ => None,
                };
                if let Some((msg, w)) = send {
                    let _ = PostMessageW(Some(root), msg, WPARAM(w), LPARAM(0));
                    m.message = WM_NULL;
                }
            }
        }
    }
    CallNextHookEx(None, code, wp, lp)
}

/// Hands the text boxes' keys to their windows (see `key_hook`), for this thread.
pub fn hook_keys() {
    unsafe {
        let tid = windows::Win32::System::Threading::GetCurrentThreadId();
        let _ = SetWindowsHookExW(WH_GETMESSAGE, Some(key_hook), None, tid);
    }
}

/// Takes the resize edge and the maximise and minimise buttons away: a
/// box, not an app window.
pub fn make_box(hwnd: HWND) {
    unsafe {
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        let style = style & !(WS_THICKFRAME.0 | WS_MAXIMIZEBOX.0 | WS_MINIMIZEBOX.0);
        SetWindowLongW(hwnd, GWL_STYLE, style as i32);
        let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER);
    }
}

/// Puts the window at the bottom left of the screen's work area, as
/// Windows puts its Run box (just above Start, on a taskbar along the bottom).
fn to_corner(hwnd: HWND) {
    unsafe {
        let mut r = RECT::default();
        let _ = GetWindowRect(hwnd, &mut r);
        let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut mi);
        let gap = (12.0 * crate::appwin::scale(hwnd)) as i32;
        let (x, y) = (mi.rcWork.left + gap, mi.rcWork.bottom - (r.bottom - r.top) - gap);
        let _ = SetWindowPos(hwnd, None, x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER);
    }
}

/// The app's icon, drawn `size` square at (x, y).
pub fn draw_icon(p: &Painter, aumid: &str, x: f32, y: f32, size: f32) {
    let px = (size / p.px(1.0)).round().max(16.0) as u32;
    if let Some(pixels) = crate::appicons::pixels(aumid, px) {
        if let Some(bmp) = p.bitmap(px, px, &pixels) {
            p.image(&bmp, x, y, size, size, 1.0);
        }
    }
}

/// A tick box (drawn; `id` its button): its square, ticked or not, and the label.
#[allow(clippy::too_many_arguments)]
pub fn draw_check(p: &Painter, f: &Fonts, kit: &mut Kit, x: f32, y: f32, label: &str, on: bool, id: u32) {
    let s = crate::apps::style();
    let (hot, _) = kit.lit(id);
    let w = 28.0 + p.measure(label, &f.body);
    kit.hit(x, y, w, 24.0, id);
    let (bx, by) = (x, y + 2.0);
    if on {
        p.rrect(bx, by, 20.0, 20.0, 4.0, if hot { s.accent.alpha(0.9) } else { s.accent });
        if let (Some(font), Some(c)) = (&f.icons, char::from_u32(0xE73E)) {
            p.text(&c.to_string(), font, bx, by, 20.0, 20.0, Align::Center, s.on_accent);
        }
    } else {
        p.rrect(bx, by, 20.0, 20.0, 4.0, s.ink(if hot { 0.08 } else { 0.03 }));
        p.stroke_rrect(bx + 0.5, by + 0.5, 19.0, 19.0, 4.0, s.ink(0.55), 1.0);
    }
    p.text(label, &f.body, x + 28.0, y, w, 24.0, Align::Left, s.ink(0.9));
}

/// The colour of a message about something gone wrong.
pub fn error_ink() -> Color {
    if crate::apps::style().dark {
        Color(1.0, 0.6, 0.55, 1.0)
    } else {
        Color(0.77, 0.16, 0.11, 1.0)
    }
}

// ------------------------------------------------------------------ the box --

const ID_EDIT: u16 = 10;
const EN_SETFOCUS: u16 = 0x0100;
const EN_KILLFOCUS: u16 = 0x0200;
const EN_CHANGE: u16 = 0x0300;

const OK: u32 = 1;
const CANCEL: u32 = 2;
const BROWSE: u32 = 3;
const ADMIN: u32 = 4;
/// A recent command (plus its place in `recent`).
const RECENT: u32 = 100;
/// How many recent commands the box lists.
const SHOWN: usize = 5;

const PAD: f32 = 20.0;
const FIELD_Y: f32 = 82.0;
const FIELD_H: f32 = 34.0;
const RECENT_Y: f32 = 150.0;
const RECENT_H: f32 = 30.0;
const FOOT: f32 = 64.0;

/// The box's height (logical, its content) with `n` recent commands listed.
fn content_h(n: usize) -> f32 {
    let list = if n == 0 { 0.0 } else { 26.0 + n as f32 * RECENT_H + 6.0 };
    RECENT_Y + list + FOOT - if n == 0 { 14.0 } else { 0.0 }
}

struct RunBox {
    hwnd: HWND,
    edit: HWND,
    font: HFONT,
    brush: HBRUSH,
    history: Vec<String>,
    /// Where the arrows are in the history (None: what was typed).
    at: Option<usize>,
    /// What was typed before the arrows went into the history.
    typed: String,
    admin: bool,
    error: Option<String>,
    /// The last recent command clicked, and when (a second click runs it).
    clicked: Option<(usize, std::time::Instant)>,
}

impl RunBox {
    fn k(&self) -> f32 {
        crate::appwin::scale(self.hwnd)
    }

    fn place(&mut self) {
        let k = self.k();
        let (w, _) = crate::appwin::client(self.hwnd);
        let x = PAD + 52.0;
        place_edit(self.edit, k, x, FIELD_Y, w - x - PAD, FIELD_H);
        unsafe {
            let old = std::mem::replace(&mut self.font, edit_font(k));
            SendMessageW(self.edit, WM_SETFONT, Some(WPARAM(self.font.0 as usize)), Some(LPARAM(1)));
            if !old.is_invalid() {
                let _ = DeleteObject(old.into());
            }
        }
    }

    fn go(&mut self, admin: bool) {
        let typed = edit_text(self.edit);
        let text = typed.trim().to_string();
        if text.is_empty() {
            return;
        }
        let plan = plan_here(&text);
        if let Some(why) = problem(&plan, &text) {
            self.error = Some(why);
            unsafe {
                let _ = SetFocus(Some(self.edit));
                SendMessageW(self.edit, 0x00B1, Some(WPARAM(0)), Some(LPARAM(-1)));
                // EM_SETSEL: all
            }
            appwin_redraw(self.hwnd);
            return;
        }
        remember(&text);
        let kind = if admin { COPY_RUN_ADMIN } else { COPY_RUN };
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        if !hand_over(self.hwnd, kind, &text) {
            execute_here(&text, admin);
        }
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }

    /// The arrows walk the history (up older, down newer, back to what was typed).
    fn step(&mut self, older: bool) {
        if self.history.is_empty() {
            return;
        }
        let next = match (self.at, older) {
            (None, true) => {
                self.typed = edit_text(self.edit);
                Some(0)
            }
            (None, false) => return,
            (Some(i), true) => Some((i + 1).min(self.history.len() - 1)),
            (Some(0), false) => None,
            (Some(i), false) => Some(i - 1),
        };
        self.at = next;
        let text = match next {
            Some(i) => self.history[i].clone(),
            None => self.typed.clone(),
        };
        set_edit_text(self.edit, &text);
        appwin_redraw(self.hwnd);
    }

    fn browse(&mut self) {
        let filters = [("Programs", "*.exe;*.com;*.bat;*.cmd;*.msc;*.cpl;*.lnk"), ("All files", "*.*")];
        if let Some(p) = crate::apps::pick_file("Browse", &filters) {
            let p = p.to_string_lossy().into_owned();
            let text = if p.contains(' ') { format!("\"{p}\"") } else { p };
            set_edit_text(self.edit, &text);
        }
        unsafe {
            let _ = SetFocus(Some(self.edit));
        }
    }
}

fn appwin_redraw(hwnd: HWND) {
    crate::appwin::redraw(hwnd);
}

impl App for RunBox {
    fn draw(&mut self, p: &Painter, f: &Fonts, w: f32, h: f32, kit: &mut Kit) {
        let s = crate::apps::style();
        // The icon and what the box is for, as in Windows' Run.
        draw_icon(p, AUMID, PAD, 20.0, 40.0);
        let say = "Type the name of a program, folder, document or website, and Cascade will open it for you.";
        p.text_wrap(say, &f.body, PAD + 56.0, 20.0, w - PAD * 2.0 - 56.0, 48.0, s.ink(0.88));
        // Open: [the text box]
        p.text("Open", &f.body, PAD, FIELD_Y, 50.0, FIELD_H, Align::Left, s.ink(0.88));
        let focused = unsafe { GetFocus() } == self.edit;
        draw_field(p, PAD + 52.0, FIELD_Y, w - PAD * 2.0 - 52.0, FIELD_H, focused);
        // Under it: what went wrong, or the admin shortcut.
        let (msg, ink) = match &self.error {
            Some(e) => (e.as_str(), error_ink()),
            None => ("Ctrl+Shift+Enter runs it as administrator.", s.ink(0.55)),
        };
        p.text(msg, &f.small, PAD + 52.0, FIELD_Y + FIELD_H + 4.0, w - PAD * 2.0 - 52.0, 20.0, Align::Left, ink);
        // Recent commands, newest first: a click puts one in the box, a double click runs it.
        let n = self.history.len().min(SHOWN);
        if n > 0 {
            p.text("Recent", &f.small, PAD, RECENT_Y, 200.0, 22.0, Align::Left, s.ink(0.6));
            for (i, cmd) in self.history.iter().take(n).enumerate() {
                let y = RECENT_Y + 26.0 + i as f32 * RECENT_H;
                let id = RECENT + i as u32;
                let (hot, down) = kit.lit(id);
                let chosen = self.at == Some(i);
                if hot || chosen {
                    let a = if down {
                        0.05
                    } else if chosen {
                        0.09
                    } else {
                        0.07
                    };
                    p.rrect(PAD - 6.0, y, w - PAD * 2.0 + 12.0, RECENT_H - 2.0, s.r(RECENT_H, 4.0), s.ink(a));
                }
                kit.hit(PAD - 6.0, y, w - PAD * 2.0 + 12.0, RECENT_H - 2.0, id);
                if let (Some(font), Some(c)) = (&f.icons, char::from_u32(0xE81C)) {
                    p.text(&c.to_string(), font, PAD, y, 20.0, RECENT_H - 2.0, Align::Center, s.ink(0.55));
                }
                p.text(cmd, &f.body, PAD + 30.0, y, w - PAD * 2.0 - 34.0, RECENT_H - 2.0, Align::Left, s.ink(0.85));
            }
        }
        // The foot: as administrator on the left; OK, Cancel and Browse on the right.
        let fy = h - FOOT + 16.0;
        p.line(0.0, h - FOOT, w, h - FOOT, s.line(), 1.0);
        draw_check(p, f, kit, PAD, fy + 4.0, "As administrator", self.admin, ADMIN);
        let bw = 92.0;
        let mut x = w - PAD - bw;
        kit.button(p, f, x, fy, bw, 32.0, "Browse\u{2026}", None, Look::Key, BROWSE);
        x -= bw + 8.0;
        kit.button(p, f, x, fy, bw, 32.0, "Cancel", None, Look::Key, CANCEL);
        x -= bw + 8.0;
        kit.button(p, f, x, fy, bw, 32.0, "OK", None, Look::Accent, OK);
    }

    fn press(&mut self, id: u32, _: &Ctx) {
        match id {
            OK => self.go(self.admin),
            CANCEL => unsafe {
                let _ = DestroyWindow(self.hwnd);
            },
            BROWSE => self.browse(),
            ADMIN => {
                self.admin = !self.admin;
                unsafe {
                    let _ = SetFocus(Some(self.edit));
                }
            }
            i if i >= RECENT => {
                let n = (i - RECENT) as usize;
                let double = unsafe { GetDoubleClickTime() } as u128;
                let again = self.clicked.is_some_and(|(j, t)| j == n && t.elapsed().as_millis() <= double);
                self.clicked = Some((n, std::time::Instant::now()));
                if let Some(cmd) = self.history.get(n).cloned() {
                    set_edit_text(self.edit, &cmd);
                    self.at = Some(n);
                    self.error = None;
                    if again {
                        self.go(self.admin);
                        return;
                    }
                }
                unsafe {
                    let _ = SetFocus(Some(self.edit));
                }
            }
            _ => {}
        }
        appwin_redraw(self.hwnd);
    }

    fn mouse(&mut self, ev: crate::apps::Mouse, _: f32, _: f32, _: &Ctx) -> bool {
        // A click anywhere else keeps the typing in the box.
        if ev == crate::apps::Mouse::Down {
            unsafe {
                let _ = SetFocus(Some(self.edit));
            }
        }
        false
    }

    fn key(&mut self, vk: u16, _: &Ctx) -> bool {
        match vk {
            0x0D => self.go(self.admin),
            0x1B => unsafe {
                let _ = DestroyWindow(self.hwnd);
            },
            _ => return false,
        }
        true
    }

    fn command(&mut self, id: u16, code: u16, ctx: &Ctx) {
        if id != ID_EDIT {
            return;
        }
        match code {
            EN_CHANGE => {
                if self.error.take().is_some() {
                    ctx.redraw();
                }
            }
            EN_SETFOCUS | EN_KILLFOCUS => ctx.redraw(),
            _ => {}
        }
    }

    fn size(&mut self, _: &Ctx) {
        self.place();
    }

    fn message(&mut self, m: u32, wp: WPARAM, _: LPARAM, ctx: &Ctx) -> bool {
        match m {
            KEY_ENTER => self.go(self.admin || wp.0 == 1),
            KEY_ESCAPE => unsafe {
                let _ = DestroyWindow(self.hwnd);
            },
            KEY_UP => self.step(true),
            KEY_DOWN => self.step(false),
            _ => return false,
        }
        ctx.redraw();
        true
    }

    fn edit_brush(&self) -> Option<HBRUSH> {
        Some(self.brush)
    }

    fn restyled(&mut self, _: &Ctx) {
        unsafe {
            let old = std::mem::replace(&mut self.brush, CreateSolidBrush(COLORREF(crate::apps::edit_colours().1)));
            if !old.is_invalid() {
                let _ = DeleteObject(old.into());
            }
            theme_edit(self.edit);
            let _ = InvalidateRect(Some(self.edit), None, true);
        }
    }
}

/// `cascade.exe --run`: the Run box, until it's used or closed.
pub fn run_window() {
    let history = history();
    let n = history.len().min(SHOWN);
    // The window's size includes its title bar and edges.
    let h = content_h(n) as i32 + 40;
    crate::apps::run(CLASS, "Run", AUMID, 520, h, move |ctx| {
        make_box(ctx.hwnd);
        to_corner(ctx.hwnd);
        let edit = make_edit(ctx.hwnd, ID_EDIT, true);
        let mut b = RunBox {
            hwnd: ctx.hwnd,
            edit,
            font: HFONT::default(),
            brush: unsafe { CreateSolidBrush(COLORREF(crate::apps::edit_colours().1)) },
            history,
            at: None,
            typed: String::new(),
            admin: false,
            error: None,
            clicked: None,
        };
        b.place();
        // Windows' box starts with the last command in it, picked, to run again or type over.
        if let Some(last) = b.history.first() {
            set_edit_text(edit, last);
            unsafe {
                SendMessageW(edit, 0x00B1, Some(WPARAM(0)), Some(LPARAM(-1)));
            }
        }
        unsafe {
            let _ = SetFocus(Some(edit));
        }
        hook_keys();
        Box::new(b)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dirs(p: &str) -> bool {
        ["C:\\Users\\me", "C:\\Users\\me\\Downloads", "C:\\Users", "C:\\Program Files", "D:\\Games"]
            .iter()
            .any(|d| d.eq_ignore_ascii_case(p.trim_end_matches('\\')))
            || p.eq_ignore_ascii_case("C:\\")
    }

    fn files(p: &str) -> bool {
        ["C:\\Program Files\\App\\app.exe", "C:\\Users\\me\\notes.txt", "C:\\Tools\\run me.bat"]
            .iter()
            .any(|f| f.eq_ignore_ascii_case(p))
    }

    fn plan_of(t: &str) -> Plan {
        plan(t, "C:\\Users\\me", &dirs, &files)
    }

    #[test]
    fn folders_go_to_files() {
        assert_eq!(plan_of("C:\\Users\\me\\Downloads"), Plan::Folder("C:\\Users\\me\\Downloads".into()));
        assert_eq!(plan_of("\"D:\\Games\""), Plan::Folder("D:\\Games".into()));
        assert_eq!(plan_of("."), Plan::Folder("C:\\Users\\me".into()));
        assert_eq!(plan_of(".."), Plan::Folder("C:\\Users".into()));
        assert_eq!(plan_of("\\"), Plan::Folder("C:\\".into()));
        assert_eq!(plan_of("~\\Downloads"), Plan::Folder("C:\\Users\\me\\Downloads".into()));
        assert_eq!(plan_of("shell:startup"), Plan::Folder("shell:startup".into()));
        assert_eq!(
            plan_of("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"),
            Plan::Folder("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}".into())
        );
    }

    #[test]
    fn explorer_means_files() {
        assert_eq!(plan_of("explorer"), Plan::Folder(String::new()));
        assert_eq!(plan_of("explorer.exe D:\\Games"), Plan::Folder("D:\\Games".into()));
        assert_eq!(plan_of("explorer /e,\"D:\\Games\""), Plan::Folder("D:\\Games".into()));
        assert_eq!(plan_of("explorer /select,C:\\Users\\me\\notes.txt"), Plan::Folder("C:\\Users\\me".into()));
        assert_eq!(plan_of("explorer shell:downloads"), Plan::Folder("shell:downloads".into()));
    }

    #[test]
    fn links_and_documents_open() {
        assert_eq!(plan_of("https://example.com"), Plan::Open("https://example.com".into()));
        assert_eq!(plan_of("www.example.com"), Plan::Open("https://www.example.com".into()));
        assert_eq!(plan_of("ms-settings:display"), Plan::Open("ms-settings:display".into()));
        assert_eq!(plan_of("C:\\Users\\me\\notes.txt"), Plan::Open("C:\\Users\\me\\notes.txt".into()));
    }

    #[test]
    fn programs_start_with_their_arguments() {
        assert_eq!(plan_of("notepad"), Plan::Launch("notepad".into(), String::new()));
        assert_eq!(plan_of("cmd /k dir"), Plan::Launch("cmd".into(), "/k dir".into()));
        assert_eq!(
            plan_of("C:\\Program Files\\App\\app.exe --fast"),
            Plan::Launch("C:\\Program Files\\App\\app.exe".into(), "--fast".into())
        );
        assert_eq!(
            plan_of("\"C:\\Tools\\run me.bat\" one two"),
            Plan::Launch("C:\\Tools\\run me.bat".into(), "one two".into())
        );
        assert_eq!(
            plan_of("C:\\Program Files\\App\\app.exe"),
            Plan::Launch("C:\\Program Files\\App\\app.exe".into(), String::new())
        );
        assert_eq!(plan_of("   "), Plan::Nothing);
    }

    #[test]
    fn variables_fill_in() {
        let var = |n: &str| (n.eq_ignore_ascii_case("userprofile")).then(|| "C:\\Users\\me".to_string());
        assert_eq!(expand_with("%USERPROFILE%\\Downloads", &var), "C:\\Users\\me\\Downloads");
        assert_eq!(expand_with("%nope%\\x", &var), "%nope%\\x");
        assert_eq!(expand_with("50% off", &var), "50% off");
    }

    #[test]
    fn drives_are_not_schemes() {
        assert_eq!(scheme("C:\\x"), None);
        assert_eq!(scheme("ms-settings:"), Some("ms-settings"));
    }

    #[test]
    fn history_keeps_windows_order() {
        let stored = |c: char| match c {
            'a' => Some("cmd\\1".to_string()),
            'b' => Some("notepad\\1".to_string()),
            _ => None,
        };
        // Already there: only moves to the top.
        assert_eq!(mru_push("ab", &stored, "notepad"), ("ba".to_string(), None));
        assert_eq!(mru_push("ab", &stored, "CMD"), ("ab".to_string(), None));
        // New: the first free letter, at the top.
        assert_eq!(mru_push("ba", &stored, "calc"), ("cba".to_string(), Some('c')));
        // Full: the oldest letter is reused.
        let all: String = ('a'..='z').collect();
        let none = |_: char| Some("x".to_string());
        let (list, slot) = mru_push(&all, &none, "new");
        assert_eq!(slot, Some('z'));
        assert!(list.starts_with('z') && list.len() == 26);
    }
}
