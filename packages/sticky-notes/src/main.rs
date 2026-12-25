//! Sticky notes for Cascade: small windows that stay on top of the
//! desktop, kept in `%APPDATA%\Cascade\sticky-notes\notes.json`, with a
//! card listing them in the widgets panel and Start ("notes") and one
//! showing the last one changed ("latest").
//!
//! Cascade runs it as a host package (lines on stdin and stdout, see
//! `kit`). Start's "New sticky note" runs a second copy with `--new`,
//! which hands the job to the running one and goes.

#![windows_subsystem = "windows"]

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::Mutex;

use kit::{Card, Row, Said};
use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::{ShowScrollBar, EM_GETLINECOUNT, EM_SETMARGINS, EM_SETSEL};
use windows_sys::Win32::UI::HiDpi::{
    GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, SetFocus, VK_CONTROL};
use windows_sys::Win32::UI::Shell::{SHQueryUserNotificationState, QUERY_USER_NOTIFICATION_STATE};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

// ------------------------------------------------------------------ notes --

/// The colours a note can be: (name, paper, strip).
const COLOURS: [(&str, u32, u32); 6] = [
    ("Yellow", 0xFFF7B1, 0xF5E66E),
    ("Green", 0xCDF2C6, 0xA6E39B),
    ("Pink", 0xFFD1E6, 0xF7A8CC),
    ("Purple", 0xE6D4FF, 0xCDB0FA),
    ("Blue", 0xCFE8FF, 0xA6D2FA),
    ("Grey", 0xE4E4E4, 0xCACACA),
];

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
struct Note {
    id: u64,
    #[serde(default)]
    text: String,
    /// Where it sits on screen, in pixels: x, y, width, height.
    #[serde(default)]
    rect: [i32; 4],
    #[serde(default)]
    colour: usize,
    /// It's out (false: closed, kept in the list).
    #[serde(default = "yes")]
    shown: bool,
    /// When it was last changed (seconds since 1970).
    #[serde(default)]
    changed: u64,
}

fn yes() -> bool {
    true
}

fn file() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("Cascade").join("sticky-notes").join("notes.json")
}

fn load() -> Vec<Note> {
    let mut read = std::fs::read(file());
    // Busy for a moment (a backup or a sync), say: try again before giving up.
    for _ in 0..5 {
        match &read {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                std::thread::sleep(std::time::Duration::from_millis(200));
                read = std::fs::read(file());
            }
            _ => break,
        }
    }
    match read {
        Ok(b) => serde_json::from_slice(&b).unwrap_or_else(|_| {
            // Unreadable: kept aside, so starting afresh never loses it.
            let _ = std::fs::copy(file(), file().with_extension("json.bad"));
            Vec::new()
        }),
        // Still can't read it: leave it be (nothing is saved over it this run).
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            UNREADABLE.store(true, std::sync::atomic::Ordering::Relaxed);
            Vec::new()
        }
        // The first time: bring in what the widgets panel's old Notes card
        // kept (its files stay where they are).
        Err(_) => {
            let dir = file().parent().and_then(|d| d.parent()).map(PathBuf::from).unwrap_or_default();
            let todos = std::fs::read_to_string(dir.join("todos.txt")).unwrap_or_default();
            let note = std::fs::read_to_string(dir.join("note.txt")).unwrap_or_default();
            let notes = from_old_card(&todos, &note, now());
            if !notes.is_empty() {
                save(&notes);
            }
            notes
        }
    }
}

/// The old Notes card's to-dos ("[ ] thing", "[x] thing" a line) and note
/// as sticky notes: one for the to-dos (ticked ones marked done), one for the note.
fn from_old_card(todos: &str, note: &str, at: u64) -> Vec<Note> {
    let mut out = Vec::new();
    let list: Vec<String> = todos
        .lines()
        .filter_map(|l| {
            let l = l.trim();
            let (done, rest) = match l.get(..3) {
                Some("[x]" | "[X]") => (true, &l[3..]),
                Some("[ ]") => (false, &l[3..]),
                _ => (false, l),
            };
            let rest = rest.trim();
            (!rest.is_empty()).then(|| format!("{} {rest}", if done { "\u{2611}" } else { "\u{2610}" }))
        })
        .collect();
    if !list.is_empty() {
        let text = format!("To-dos\r\n{}", list.join("\r\n"));
        out.push(Note { id: at * 1000 + 1, text, shown: true, changed: at, ..Default::default() });
    }
    if !note.trim().is_empty() {
        let text = note.trim_end().replace("\r\n", "\n").replace('\n', "\r\n");
        out.push(Note { id: at * 1000 + 2, text, colour: 1, shown: true, changed: at, ..Default::default() });
    }
    out
}

/// The notes file was there but couldn't be read: never written over.
static UNREADABLE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn save(notes: &[Note]) {
    if UNREADABLE.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let path = file();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // Written beside it first, so a crash halfway never loses the notes.
    let tmp = path.with_extension("json.tmp");
    if let Ok(text) = serde_json::to_vec_pretty(notes) {
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

/// A note's first line (its name in the lists) and the next one.
fn lines(text: &str) -> (String, String) {
    let mut it = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let first = it.next().unwrap_or("").chars().take(80).collect::<String>();
    let second = it.next().unwrap_or("").chars().take(80).collect::<String>();
    (first, second)
}

/// The panel's and Start's list: a new note, then the notes, newest first.
fn list_card(notes: &[Note]) -> Card {
    let mut sorted: Vec<&Note> = notes.iter().collect();
    sorted.sort_by_key(|n| std::cmp::Reverse(n.changed));
    let mut rows = vec![Row::new("New note").icon("E710").action("new")];
    rows.extend(sorted.iter().take(10).map(|n| {
        let (first, second) = lines(&n.text);
        let mut r = Row::new(if first.is_empty() { "Empty note".to_string() } else { first })
            .icon("E70B")
            .action(format!("show {}", n.id));
        r = r.under(if second.is_empty() { kit::fmt::ago(n.changed) } else { second });
        if !n.shown {
            r = r.value("Closed");
        }
        r
    }));
    if notes.iter().any(|n| !n.shown) && notes.len() > 1 {
        rows.push(Row::new("Show all notes").icon("E8A7").action("all"));
    }
    Card {
        title: "Sticky notes".into(),
        badge: if notes.is_empty() { String::new() } else { notes.len().to_string() },
        rows,
        ..Default::default()
    }
}

/// The note changed last, a row a line.
fn latest_card(notes: &[Note]) -> Card {
    let Some(n) = notes.iter().max_by_key(|n| n.changed) else {
        return Card {
            title: "Latest note".into(),
            rows: vec![Row::new("New note").icon("E710").action("new")],
            ..Default::default()
        };
    };
    let rows: Vec<Row> = n
        .text
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty())
        .take(12)
        .map(|l| Row::new(l.chars().take(120).collect::<String>()).action(format!("show {}", n.id)))
        .collect();
    Card {
        title: "Latest note".into(),
        sub: if rows.is_empty() { String::new() } else { kit::fmt::ago(n.changed) },
        rows,
        empty: "This note is empty".into(),
        ..Default::default()
    }
}

// ---------------------------------------------------------------- windows --

const HOST_CLASS: &str = "CascadeStickyHost";
const NOTE_CLASS: &str = "CascadeStickyNote";
/// Cascade said something (see `QUEUE`).
const WM_SAID: u32 = WM_APP + 1;
/// Start's "New sticky note" (from a `--new` copy).
const WM_NEW: u32 = WM_APP + 2;
/// Another copy took over: go.
const WM_GO: u32 = WM_APP + 3;
const SAVE_TIMER: usize = 1;
const GAME_TIMER: usize = 2;
const EDIT_ID: usize = 100;

/// The strip along a note's top (drag it to move the note), and its buttons.
const STRIP: i32 = 30;
const BUTTON: i32 = 30;
/// How far in from the edges a note can be resized.
const GRIP: i32 = 6;

static HOST: AtomicIsize = AtomicIsize::new(0);
static QUEUE: Mutex<VecDeque<Said>> = Mutex::new(VecDeque::new());

/// A Win32 struct with every field zero (they don't implement Default).
fn zero<T>() -> T {
    // SAFETY: only used for plain C structs, for which all-zero is valid.
    unsafe { std::mem::zeroed() }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

struct Open {
    id: u64,
    hwnd: HWND,
    edit: HWND,
}

#[derive(Default)]
struct App {
    notes: Vec<Note>,
    open: Vec<Open>,
    /// Run by Cascade (cards go to it); false for a copy run on its own.
    hosted: bool,
    on_top: bool,
    game_hide: bool,
    /// Notes are put away for a full-screen app.
    tucked: bool,
    font: HFONT,
    icons: HFONT,
    dpi: u32,
    brushes: Vec<(HBRUSH, HBRUSH)>,
    /// Cascade has asked for these cards (or they're in Start).
    unsent: bool,
}

thread_local! {
    static APP: RefCell<App> = RefCell::new(App::default());
}

/// A short look at the app state: never call anything that sends a window
/// message from inside (that would come back here while it's borrowed).
fn with<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| a.try_borrow_mut().ok().map(|mut a| f(&mut a)))
}

fn colour(c: u32) -> COLORREF {
    // 0xRRGGBB -> COLORREF (0x00BBGGRR).
    ((c & 0xFF) << 16) | (c & 0xFF00) | ((c >> 16) & 0xFF)
}

fn scale(v: i32, dpi: u32) -> i32 {
    v * dpi as i32 / 96
}

fn now() -> u64 {
    kit::time::now()
}

fn make_fonts(dpi: u32) -> (HFONT, HFONT) {
    unsafe {
        let face = wide("Segoe UI");
        let body = CreateFontW(-scale(15, dpi), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
        let icons = wide("Segoe Fluent Icons");
        let mut glyphs = CreateFontW(-scale(12, dpi), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, icons.as_ptr());
        if glyphs.is_null() {
            let mdl = wide("Segoe MDL2 Assets");
            glyphs = CreateFontW(-scale(12, dpi), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, mdl.as_ptr());
        }
        (body, glyphs)
    }
}

/// Sends the cards to Cascade.
fn send_cards() {
    let cards = with(|a| a.hosted.then(|| (list_card(&a.notes), latest_card(&a.notes)))).flatten();
    if let Some((list, latest)) = cards {
        kit::send("notes", &list);
        kit::send("latest", &latest);
    }
}

/// Reads each open note's text and size into the list, and saves it.
fn commit() {
    let open: Vec<(u64, HWND, HWND)> =
        with(|a| a.open.iter().map(|o| (o.id, o.hwnd, o.edit)).collect()).unwrap_or_default();
    let mut read = Vec::new();
    for (id, hwnd, edit) in open {
        let text = unsafe {
            let n = GetWindowTextLengthW(edit);
            let mut buf = vec![0u16; n as usize + 1];
            let got = GetWindowTextW(edit, buf.as_mut_ptr(), buf.len() as i32);
            String::from_utf16_lossy(&buf[..got.max(0) as usize])
        };
        let mut r = zero::<RECT>();
        let placed = unsafe { IsIconic(hwnd) == 0 && GetWindowRect(hwnd, &mut r) != 0 };
        read.push((id, text, placed.then_some([r.left, r.top, r.right - r.left, r.bottom - r.top])));
    }
    let notes = with(|a| {
        for (id, text, rect) in read {
            if let Some(n) = a.notes.iter_mut().find(|n| n.id == id) {
                if n.text != text {
                    n.text = text;
                    n.changed = now();
                }
                if let Some(r) = rect {
                    n.rect = r;
                }
            }
        }
        a.notes.clone()
    });
    if let Some(notes) = notes {
        save(&notes);
    }
    send_cards();
}

/// Somewhere a new note can go: near the top right of the main screen,
/// stepping down from the last.
fn new_rect(dpi: u32, nth: usize) -> [i32; 4] {
    let mut work = zero::<RECT>();
    unsafe {
        SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut work as *mut RECT as *mut _, 0);
    }
    let (w, h) = (scale(260, dpi), scale(240, dpi));
    let step = scale(28, dpi) * (nth % 8) as i32;
    [work.right - w - scale(40, dpi) - step, work.top + scale(40, dpi) + step, w, h]
}

/// Puts a note's window on screen (making it first if need be) and, if
/// `focus`, puts the caret in it.
fn show_note(id: u64, focus: bool) {
    let made = with(|a| a.open.iter().find(|o| o.id == id).map(|o| (o.hwnd, o.edit))).flatten();
    let (hwnd, edit) = match made {
        Some(h) => h,
        None => match create_note(id) {
            Some(h) => h,
            None => return,
        },
    };
    let changed = with(|a| {
        let n = a.notes.iter_mut().find(|n| n.id == id)?;
        let was = n.shown;
        n.shown = true;
        Some((!was, a.tucked))
    })
    .flatten();
    let tucked = changed.is_some_and(|c| c.1);
    unsafe {
        if !tucked || focus {
            ShowWindow(hwnd, if focus { SW_SHOW } else { SW_SHOWNOACTIVATE });
        }
        if focus {
            SetForegroundWindow(hwnd);
            SetFocus(edit);
        }
    }
    if changed.is_some_and(|c| c.0) {
        commit();
    }
}

fn new_note() {
    let id = with(|a| {
        let id = a.notes.iter().map(|n| n.id).max().unwrap_or(0).max(now() * 1000) + 1;
        let rect = new_rect(a.dpi.max(96), a.notes.iter().filter(|n| n.shown).count());
        let colour = a.notes.iter().max_by_key(|n| n.changed).map_or(0, |n| n.colour);
        a.notes.push(Note { id, rect, colour, shown: true, changed: now(), ..Default::default() });
        id
    });
    if let Some(id) = id {
        show_note(id, true);
        commit();
    }
}

/// Closes a note's window (it stays in the list); an empty one goes.
fn close_note(id: u64) {
    commit();
    let (hwnd, empty) = with(|a| {
        let hwnd = a.open.iter().find(|o| o.id == id).map(|o| o.hwnd);
        let empty = a.notes.iter().find(|n| n.id == id).is_some_and(|n| n.text.trim().is_empty());
        if let Some(n) = a.notes.iter_mut().find(|n| n.id == id) {
            n.shown = false;
        }
        (hwnd, empty)
    })
    .unwrap_or((None, false));
    if empty {
        delete_note(id);
        return;
    }
    if let Some(h) = hwnd {
        unsafe { ShowWindow(h, SW_HIDE) };
    }
    commit();
    quit_if_alone();
}

fn delete_note(id: u64) {
    let hwnd = with(|a| {
        a.notes.retain(|n| n.id != id);
        let i = a.open.iter().position(|o| o.id == id)?;
        Some(a.open.remove(i).hwnd)
    })
    .flatten();
    if let Some(h) = hwnd {
        unsafe { DestroyWindow(h) };
    }
    if let Some(notes) = with(|a| a.notes.clone()) {
        save(&notes);
    }
    send_cards();
    quit_if_alone();
}

/// A copy run on its own (Cascade isn't running it) ends with its last note.
fn quit_if_alone() {
    let alone = with(|a| !a.hosted && !a.notes.iter().any(|n| n.shown)).unwrap_or(false);
    if alone {
        unsafe { PostQuitMessage(0) };
    }
}

fn set_on_top(on: bool) {
    let hwnds: Vec<HWND> = with(|a| {
        a.on_top = on;
        a.open.iter().map(|o| o.hwnd).collect()
    })
    .unwrap_or_default();
    for h in hwnds {
        unsafe {
            SetWindowPos(
                h,
                if on { HWND_TOPMOST } else { HWND_NOTOPMOST },
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
}

/// Is a game, a full-screen video or a presentation in front?
fn full_screen_app() -> bool {
    let mut state: QUERY_USER_NOTIFICATION_STATE = 0;
    unsafe { SHQueryUserNotificationState(&mut state) >= 0 && matches!(state, 2..=4) }
}

/// Puts the shown notes away while a full-screen app runs, and back after.
fn check_games() {
    let busy = full_screen_app();
    let change = with(|a| {
        let want = busy && a.game_hide;
        if want == a.tucked {
            return None;
        }
        a.tucked = want;
        Some((
            want,
            a.open
                .iter()
                .filter(|o| a.notes.iter().any(|n| n.id == o.id && n.shown))
                .map(|o| o.hwnd)
                .collect::<Vec<_>>(),
        ))
    })
    .flatten();
    if let Some((tuck, hwnds)) = change {
        for h in hwnds {
            unsafe { ShowWindow(h, if tuck { SW_HIDE } else { SW_SHOWNOACTIVATE }) };
        }
    }
}

fn create_note(id: u64) -> Option<(HWND, HWND)> {
    let (note, on_top, dpi) =
        with(|a| Some((a.notes.iter().find(|n| n.id == id)?.clone(), a.on_top, a.dpi))).flatten()?;
    let mut r = note.rect;
    if r[2] < 120 || r[3] < 80 {
        r = new_rect(dpi.max(96), 0);
    }
    // Back on screen if it was left on one that's gone.
    let rect = RECT { left: r[0], top: r[1], right: r[0] + r[2], bottom: r[1] + r[3] };
    if unsafe { MonitorFromRect(&rect, MONITOR_DEFAULTTONULL) }.is_null() {
        let fresh = new_rect(dpi.max(96), 0);
        r = [fresh[0], fresh[1], r[2], r[3]];
    }
    let class = wide(NOTE_CLASS);
    let title = wide("Sticky note");
    let ex = WS_EX_TOOLWINDOW | if on_top { WS_EX_TOPMOST } else { 0 };
    unsafe {
        let inst = GetModuleHandleW(std::ptr::null());
        let hwnd = CreateWindowExW(
            ex,
            class.as_ptr(),
            title.as_ptr(),
            WS_POPUP | WS_CLIPCHILDREN,
            r[0],
            r[1],
            r[2],
            r[3],
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            inst,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return None;
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, id as isize);
        // Windows 11's rounded corners.
        let round: u32 = 2;
        DwmSetWindowAttribute(hwnd, 33, &round as *const u32 as *const _, 4);
        let ecls = wide("EDIT");
        let text = wide(&note.text.replace("\r\n", "\n").replace('\n', "\r\n"));
        let style =
            WS_CHILD | WS_VISIBLE | WS_VSCROLL | (ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN | ES_NOHIDESEL) as u32;
        let edit = CreateWindowExW(
            0,
            ecls.as_ptr(),
            text.as_ptr(),
            style,
            0,
            0,
            10,
            10,
            hwnd,
            EDIT_ID as HMENU,
            inst,
            std::ptr::null(),
        );
        let dpi = GetDpiForWindow(hwnd).max(96);
        let font = with(|a| {
            if a.dpi != dpi || a.font.is_null() {
                let (f, i) = make_fonts(dpi);
                a.font = f;
                a.icons = i;
                a.dpi = dpi;
            }
            a.font
        })
        .unwrap_or(std::ptr::null_mut());
        SendMessageW(edit, WM_SETFONT, font as WPARAM, 1);
        let m = scale(8, dpi) as isize;
        SendMessageW(edit, EM_SETMARGINS, (EC_LEFTMARGIN | EC_RIGHTMARGIN) as WPARAM, (m | (m << 16)) as LPARAM);
        // Hide the scroll bar until there's more than fits.
        ShowScrollBar(edit, SB_VERT, 0);
        with(|a| a.open.push(Open { id, hwnd, edit }));
        layout(hwnd);
        Some((hwnd, edit))
    }
}

fn layout(hwnd: HWND) {
    let edit = with(|a| a.open.iter().find(|o| o.hwnd == hwnd).map(|o| o.edit)).flatten();
    let Some(edit) = edit else { return };
    unsafe {
        let dpi = GetDpiForWindow(hwnd).max(96);
        let mut rc = zero::<RECT>();
        GetClientRect(hwnd, &mut rc);
        let (strip, grip) = (scale(STRIP, dpi), scale(GRIP, dpi));
        MoveWindow(
            edit,
            grip,
            strip + scale(2, dpi),
            (rc.right - grip * 2).max(10),
            (rc.bottom - strip - grip - scale(2, dpi)).max(10),
            1,
        );
        // A scroll bar only when the text is longer than the note.
        let lines = SendMessageW(edit, EM_GETLINECOUNT, 0, 0) as i32;
        let line_h = scale(20, dpi);
        ShowScrollBar(edit, SB_VERT, (lines * line_h > rc.bottom - strip - grip) as i32);
    }
}

/// The strip's buttons, right to left: close, menu, then new on the left.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Button {
    New,
    Menu,
    Close,
}

fn button_at(x: i32, y: i32, width: i32, dpi: u32) -> Option<Button> {
    let (b, strip) = (scale(BUTTON, dpi), scale(STRIP, dpi));
    if y < 0 || y >= strip {
        return None;
    }
    if x >= width - b {
        Some(Button::Close)
    } else if x >= width - 2 * b {
        Some(Button::Menu)
    } else if x < b {
        Some(Button::New)
    } else {
        None
    }
}

fn paint(hwnd: HWND) {
    unsafe {
        let mut ps = zero::<PAINTSTRUCT>();
        let dc = BeginPaint(hwnd, &mut ps);
        let id = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as u64;
        let (paper, strip, icons) = with(|a| {
            let c = a.notes.iter().find(|n| n.id == id).map_or(0, |n| n.colour.min(COLOURS.len() - 1));
            let b = a.brushes.get(c).copied().unwrap_or((std::ptr::null_mut(), std::ptr::null_mut()));
            (b.0, b.1, a.icons)
        })
        .unwrap_or((std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()));
        let dpi = GetDpiForWindow(hwnd).max(96);
        let mut rc = zero::<RECT>();
        GetClientRect(hwnd, &mut rc);
        FillRect(dc, &rc, paper);
        let mut top = rc;
        top.bottom = scale(STRIP, dpi);
        FillRect(dc, &top, strip);
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, 0x303030);
        let old = SelectObject(dc, icons);
        let b = scale(BUTTON, dpi);
        for (glyph, left) in [('\u{E710}', 0), ('\u{E712}', rc.right - 2 * b), ('\u{E711}', rc.right - b)] {
            let mut r = RECT { left, top: 0, right: left + b, bottom: top.bottom };
            let s: Vec<u16> = glyph.to_string().encode_utf16().collect();
            DrawTextW(dc, s.as_ptr(), s.len() as i32, &mut r, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        }
        SelectObject(dc, old);
        EndPaint(hwnd, &ps);
    }
}

fn menu(hwnd: HWND, id: u64) {
    let current = with(|a| a.notes.iter().find(|n| n.id == id).map_or(0, |n| n.colour)).unwrap_or(0);
    unsafe {
        let m = CreatePopupMenu();
        for (i, (name, _, _)) in COLOURS.iter().enumerate() {
            let label = wide(name);
            AppendMenuW(m, MF_STRING | if i == current { MF_CHECKED } else { 0 }, i + 1, label.as_ptr());
        }
        AppendMenuW(m, MF_SEPARATOR, 0, std::ptr::null());
        let del = wide("Delete note");
        AppendMenuW(m, MF_STRING, 100, del.as_ptr());
        let mut pt = zero::<POINT>();
        GetCursorPos(&mut pt);
        let picked = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd, std::ptr::null()) as usize;
        DestroyMenu(m);
        match picked {
            1..=6 => {
                with(|a| {
                    if let Some(n) = a.notes.iter_mut().find(|n| n.id == id) {
                        n.colour = picked - 1;
                    }
                });
                InvalidateRect(hwnd, std::ptr::null(), 1);
                let edit = with(|a| a.open.iter().find(|o| o.id == id).map(|o| o.edit)).flatten();
                if let Some(e) = edit {
                    InvalidateRect(e, std::ptr::null(), 1);
                }
                commit();
            }
            100 => {
                let empty = with(|a| a.notes.iter().find(|n| n.id == id).is_none_or(|n| n.text.trim().is_empty()))
                    .unwrap_or(true);
                commit();
                let sure = empty || {
                    let text = wide("Delete this note? It can't be brought back.");
                    let cap = wide("Sticky notes");
                    MessageBoxW(hwnd, text.as_ptr(), cap.as_ptr(), MB_YESNO | MB_ICONQUESTION) == IDYES
                };
                if sure {
                    delete_note(id);
                }
            }
            _ => {}
        }
    }
}

unsafe extern "system" fn note_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let id = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as u64;
    match msg {
        WM_PAINT => {
            paint(hwnd);
            0
        }
        WM_ERASEBKGND => 1,
        WM_SIZE => {
            layout(hwnd);
            InvalidateRect(hwnd, std::ptr::null(), 0);
            0
        }
        WM_NCHITTEST => {
            let (sx, sy) = ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
            let mut r = zero::<RECT>();
            GetWindowRect(hwnd, &mut r);
            let (x, y, w, h) = (sx - r.left, sy - r.top, r.right - r.left, r.bottom - r.top);
            let dpi = GetDpiForWindow(hwnd).max(96);
            let g = scale(GRIP, dpi);
            let (l, rt, t, b) = (x < g, x >= w - g, y < g / 2 + 1, y >= h - g);
            let hit = match (l, rt, t, b) {
                (true, _, true, _) => HTTOPLEFT,
                (_, true, true, _) => HTTOPRIGHT,
                (true, _, _, true) => HTBOTTOMLEFT,
                (_, true, _, true) => HTBOTTOMRIGHT,
                (true, ..) => HTLEFT,
                (_, true, ..) => HTRIGHT,
                (_, _, true, _) => HTTOP,
                (.., true) => HTBOTTOM,
                _ if button_at(x, y, w, dpi).is_some() => HTCLIENT,
                _ if y < scale(STRIP, dpi) => HTCAPTION,
                _ => HTCLIENT,
            };
            hit as LRESULT
        }
        WM_GETMINMAXINFO => {
            let mm = &mut *(lp as *mut MINMAXINFO);
            let dpi = GetDpiForWindow(hwnd).max(96);
            mm.ptMinTrackSize = POINT { x: scale(160, dpi), y: scale(110, dpi) };
            0
        }
        WM_LBUTTONUP => {
            let (x, y) = ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
            let mut rc = zero::<RECT>();
            GetClientRect(hwnd, &mut rc);
            match button_at(x, y, rc.right, GetDpiForWindow(hwnd).max(96)) {
                Some(Button::New) => new_note(),
                Some(Button::Menu) => menu(hwnd, id),
                Some(Button::Close) => close_note(id),
                None => {}
            }
            0
        }
        WM_NCRBUTTONUP => {
            menu(hwnd, id);
            0
        }
        WM_CTLCOLOREDIT => {
            let dc = wp as HDC;
            let (paper, brush) = with(|a| {
                let c = a.notes.iter().find(|n| n.id == id).map_or(0, |n| n.colour.min(COLOURS.len() - 1));
                (COLOURS[c].1, a.brushes.get(c).map_or(std::ptr::null_mut(), |b| b.0))
            })
            .unwrap_or((COLOURS[0].1, std::ptr::null_mut()));
            SetTextColor(dc, 0x1E1E1E);
            SetBkColor(dc, colour(paper));
            brush as LRESULT
        }
        WM_COMMAND => {
            if (wp & 0xFFFF) == EDIT_ID && ((wp >> 16) & 0xFFFF) as u32 == EN_CHANGE {
                let host = HOST.load(Ordering::Relaxed) as HWND;
                SetTimer(host, SAVE_TIMER, 700, None);
                layout(hwnd);
            }
            0
        }
        WM_EXITSIZEMOVE => {
            commit();
            0
        }
        WM_DPICHANGED => {
            let r = &*(lp as *const RECT);
            let dpi = (wp & 0xFFFF) as u32;
            let font = with(|a| {
                let (f, i) = make_fonts(dpi);
                a.font = f;
                a.icons = i;
                a.dpi = dpi;
                (f, a.open.iter().map(|o| o.edit).collect::<Vec<_>>())
            });
            if let Some((f, edits)) = font {
                for e in edits {
                    SendMessageW(e, WM_SETFONT, f as WPARAM, 1);
                }
            }
            SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            0
        }
        WM_CLOSE => {
            close_note(id);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// Acts on a line from Cascade.
fn on_said(s: Said) {
    match s {
        Said::Quit => {
            commit();
            unsafe { PostQuitMessage(0) };
        }
        Said::Option(k, v) => {
            let on = v.trim() != "false";
            match k.as_str() {
                "on_top" => set_on_top(on),
                "game_hide" => {
                    with(|a| a.game_hide = on);
                    check_games();
                }
                _ => {}
            }
        }
        Said::Widgets(_) | Said::Panel(_) | Said::Refresh(_) => send_cards(),
        Said::Click(_, action) => match action.split_once(' ') {
            _ if action == "new" => new_note(),
            _ if action == "all" => {
                let ids: Vec<u64> = with(|a| a.notes.iter().map(|n| n.id).collect()).unwrap_or_default();
                for id in ids {
                    show_note(id, false);
                }
            }
            Some(("show", id)) => {
                if let Ok(id) = id.trim().parse() {
                    show_note(id, true);
                }
            }
            _ => {}
        },
        Said::Foreground(..) => {}
    }
}

unsafe extern "system" fn host_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_SAID => {
            loop {
                let next = QUEUE.lock().ok().and_then(|mut q| q.pop_front());
                let Some(s) = next else { break };
                on_said(s);
            }
            0
        }
        WM_NEW => {
            new_note();
            0
        }
        WM_GO => {
            commit();
            PostQuitMessage(0);
            0
        }
        WM_TIMER if wp == SAVE_TIMER => {
            KillTimer(hwnd, SAVE_TIMER);
            commit();
            0
        }
        WM_TIMER if wp == GAME_TIMER => {
            check_games();
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn register(name: &str, proc: WNDPROC) {
    let class = wide(name);
    unsafe {
        let wc = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: proc,
            hInstance: GetModuleHandleW(std::ptr::null()),
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            lpszClassName: class.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassW(&wc);
    }
}

fn find_running() -> HWND {
    let class = wide(HOST_CLASS);
    unsafe { FindWindowExW(HWND_MESSAGE, std::ptr::null_mut(), class.as_ptr(), std::ptr::null()) }
}

fn main() {
    let new = std::env::args().any(|a| a == "--new");
    let running = find_running();
    if new && !running.is_null() {
        unsafe { PostMessageW(running, WM_NEW, 0, 0) };
        return;
    }
    let hosted = !new;
    if hosted && !running.is_null() {
        // A copy run on its own is about; this one takes over.
        unsafe { PostMessageW(running, WM_GO, 0, 0) };
        std::thread::sleep(std::time::Duration::from_millis(400));
    }
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    register(HOST_CLASS, Some(host_proc));
    register(NOTE_CLASS, Some(note_proc));
    let host = unsafe {
        let class = wide(HOST_CLASS);
        CreateWindowExW(
            0,
            class.as_ptr(),
            std::ptr::null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            std::ptr::null_mut(),
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null(),
        )
    };
    HOST.store(host as isize, Ordering::Relaxed);
    with(|a| {
        a.hosted = hosted;
        a.on_top = true;
        a.game_hide = true;
        a.notes = load();
        a.dpi = 96;
        a.brushes =
            COLOURS.iter().map(|c| unsafe { (CreateSolidBrush(colour(c.1)), CreateSolidBrush(colour(c.2))) }).collect();
        a.unsent = true;
    });
    if hosted {
        let rx = kit::listen();
        std::thread::spawn(move || {
            for s in rx {
                let quit = s == Said::Quit;
                if let Ok(mut q) = QUEUE.lock() {
                    q.push_back(s);
                }
                unsafe { PostMessageW(HOST.load(Ordering::Relaxed) as HWND, WM_SAID, 0, 0) };
                if quit {
                    break;
                }
            }
        });
    }
    let shown: Vec<u64> = with(|a| a.notes.iter().filter(|n| n.shown).map(|n| n.id).collect()).unwrap_or_default();
    for id in shown {
        show_note(id, false);
    }
    if new {
        new_note();
    }
    send_cards();
    unsafe {
        SetTimer(host, GAME_TIMER, 2000, None);
        let mut msg = zero::<MSG>();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            // Ctrl+A selects all of a note, Ctrl+N starts a new one.
            if msg.message == WM_KEYDOWN && GetKeyState(VK_CONTROL as i32) < 0 {
                let is_note = with(|a| a.open.iter().any(|o| o.edit == msg.hwnd)).unwrap_or(false);
                if is_note && msg.wParam == 'A' as WPARAM {
                    SendMessageW(msg.hwnd, EM_SETSEL, 0, -1);
                    continue;
                }
                if is_note && msg.wParam == 'N' as WPARAM {
                    new_note();
                    continue;
                }
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    commit();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(id: u64, text: &str, changed: u64, shown: bool) -> Note {
        Note { id, text: text.into(), changed, shown, ..Default::default() }
    }

    #[test]
    fn the_list_starts_with_new() {
        let notes = [note(1, "Milk\r\nEggs\r\nBread", 10, true), note(2, "", 20, false)];
        let c = list_card(&notes);
        assert_eq!(c.rows[0].action, "new");
        assert_eq!(c.rows[1].text, "Empty note");
        assert_eq!(c.rows[1].value, "Closed");
        assert_eq!(c.rows[2].text, "Milk");
        assert_eq!(c.rows[2].sub, "Eggs");
        assert_eq!(c.rows[2].action, "show 1");
        assert_eq!(c.rows.last().unwrap().action, "all");
        assert_eq!(c.badge, "2");
    }

    #[test]
    fn the_latest_note_shows_its_lines() {
        let notes = [note(1, "Old", 10, true), note(2, "Call Sam\r\n\r\nBook flights", 20, true)];
        let c = latest_card(&notes);
        let texts: Vec<&str> = c.rows.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(texts, ["Call Sam", "Book flights"]);
        assert_eq!(c.rows[0].action, "show 2");
        assert_eq!(latest_card(&[]).rows[0].action, "new");
    }

    #[test]
    fn the_old_cards_notes_come_along() {
        let n = from_old_card("[ ] Milk\n[x] Eggs\n\n", "Call Sam\nTuesday", 5);
        assert_eq!(n.len(), 2);
        assert_eq!(n[0].text, "To-dos\r\n\u{2610} Milk\r\n\u{2611} Eggs");
        assert_eq!(n[1].text, "Call Sam\r\nTuesday");
        assert!(from_old_card("", "  ", 5).is_empty());
    }

    #[test]
    fn notes_read_without_new_fields() {
        let n: Note = serde_json::from_str(r#"{"id": 5, "text": "hi"}"#).unwrap();
        assert!(n.shown);
        assert_eq!(n.colour, 0);
        assert_eq!(colour(0x112233), 0x332211);
    }
}
