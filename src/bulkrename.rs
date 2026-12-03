//! Bulk rename (`cascade.exe --rename <list>`), Cascade's own PowerRename:
//! rename many files and folders at once with a pattern, and see every new
//! name before anything changes. Open it from the right-click menu of
//! selected items ("Rename in bulk"), from Files' More menu or with Shift+F2.
//!
//! Type what to *search for* and what to *replace it with* (plain text, or a
//! regular expression with `$1`, `$&`), pick whether the name, the extension
//! or both are worked on, and the preview shows each item's new name, in red
//! with the reason when it can't be used (a name taken, two items alike, a
//! character Windows doesn't allow). Untick an item to leave it out. The
//! replacement can hold a counter and the item's date (see `renamer`).
//!
//! **Rename** does it, and **Undo** takes it back straight after. What was
//! renamed is handed back to the Files window that started it, so Ctrl+Z
//! there takes it back too.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::apps::{self, App, Ctx, Kit, Look};
use crate::gfx::{Align, Color, Fonts, Painter};
use crate::menu::{self, Entry, Place};
use crate::renamer::{self, Format, Input, Options, Part, Plan, Stamp};

/// The menu id of "Rename in bulk" in an item's right-click menu.
pub const MENU_ID: usize = 0x7FFF_FFE0;

/// Posted to the window that opened Bulk rename when it closes having
/// renamed something (see `take_finished`).
pub const DONE: u32 = WM_APP + 190;

// ------------------------------------------------------ starting it up --

/// Puts "Rename in bulk" after Rename in a shell menu's entries (if it has one).
pub fn add_to_menu(entries: &mut Vec<Entry>) {
    let at = entries.iter().position(|e| matches!(e, Entry::Item(i) if i.text.eq_ignore_ascii_case("rename")));
    let Some(at) = at else { return };
    entries.insert(
        at + 1,
        Entry::Item(menu::Item {
            id: MENU_ID,
            text: "Rename in bulk".into(),
            hint: "Shift+F2".into(),
            icon: 0xE8AC,
            enabled: true,
            ..Default::default()
        }),
    );
}

/// What finished Bulk rename windows renamed, oldest first: each a list of
/// (from, to). Read after `DONE`.
static FINISHED: Mutex<Vec<Vec<(String, String)>>> = Mutex::new(Vec::new());

pub fn take_finished() -> Vec<Vec<(String, String)>> {
    std::mem::take(&mut *FINISHED.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Opens Bulk rename on `paths`, and when it closes tells `owner` (`DONE`)
/// what it renamed.
pub fn start(owner: HWND, paths: &[String]) {
    if paths.is_empty() {
        return;
    }
    let list = std::env::temp_dir().join(format!("cascade-rename-{}-{}.txt", std::process::id(), stamp_ms()));
    if std::fs::write(&list, paths.join("\n")).is_err() {
        return;
    }
    let Ok(exe) = std::env::current_exe() else { return };
    let Ok(mut child) = std::process::Command::new(exe).arg("--rename").arg(&list).spawn() else {
        let _ = std::fs::remove_file(&list);
        return;
    };
    let owner = owner.0 as isize;
    std::thread::spawn(move || {
        let _ = child.wait();
        let done = std::fs::read_to_string(done_file(&list)).unwrap_or_default();
        let _ = std::fs::remove_file(done_file(&list));
        let _ = std::fs::remove_file(&list);
        let pairs: Vec<(String, String)> =
            done.lines().filter_map(|l| l.split_once('\t')).map(|(a, b)| (a.to_string(), b.to_string())).collect();
        // The desktop's icons read again whatever was renamed.
        crate::msg::post(crate::msg::DESK_ICONS, 0, 0);
        if !pairs.is_empty() {
            let mut finished = FINISHED.lock().unwrap_or_else(|e| e.into_inner());
            finished.push(pairs);
            // A window that doesn't listen for `DONE` (the desktop) leaves them: keep few.
            if finished.len() > 20 {
                finished.remove(0);
            }
            drop(finished);
            unsafe {
                let _ = PostMessageW(Some(HWND(owner as *mut _)), DONE, WPARAM(0), LPARAM(0));
            }
        }
    });
}

fn stamp_ms() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis())
}

/// Where the window writes what it renamed (a line each: from, a tab, to).
fn done_file(list: &Path) -> PathBuf {
    let mut p = list.as_os_str().to_owned();
    p.push(".done");
    PathBuf::from(p)
}

// ------------------------------------------------------------- the window --

const PAD: f32 = 20.0;
const FIELD_H: f32 = 36.0;
const FOOT: f32 = 68.0;
const ROW_H: f32 = 32.0;
const HEAD_H: f32 = 32.0;

const ID_FIND: u16 = 10;
const ID_REPLACE: u16 = 11;
const EN_CHANGE: u16 = 0x0300;
/// An edit box's keys, posted to the window by `edit_proc`: Enter, Tab.
const KEY_ENTER: u32 = WM_APP + 1;
const KEY_TAB: u32 = WM_APP + 2;

const B_REGEX: u32 = 10;
const B_CASE: u32 = 11;
const B_ALL: u32 = 12;
const B_FILES: u32 = 13;
const B_FOLDERS: u32 = 14;
const B_PART: u32 = 20;
const B_FORMAT: u32 = 30;
const B_INSERT: u32 = 40;
const B_TICK_ALL: u32 = 50;
const B_RENAME: u32 = 60;
const B_CANCEL: u32 = 61;
const B_UNDO: u32 = 62;
const B_CLOSE: u32 = 63;
const B_ROW: u32 = 1000;

const FORMATS: [(&str, Format); 5] = [
    ("Unchanged", Format::Keep),
    ("lowercase", Format::Lower),
    ("UPPERCASE", Format::Upper),
    ("Title Case", Format::Title),
    ("Sentence case", Format::Sentence),
];
const PARTS: [(&str, Part); 3] = [("Name", Part::Name), ("Extension", Part::Extension), ("Both", Part::Both)];

enum Screen {
    Editing,
    /// Renamed: how many, what didn't go, and whether it has been undone.
    Done {
        count: usize,
        failed: Vec<String>,
        undone: bool,
    },
}

struct Bulk {
    hwnd: HWND,
    find: HWND,
    replace: HWND,
    font: HFONT,
    brush: HBRUSH,
    inputs: Vec<Input>,
    ticked: Vec<bool>,
    o: Options,
    plan: Plan,
    scroll: f32,
    /// Set by `draw`: how far the list scrolls and how tall it shows.
    max_scroll: f32,
    view_h: f32,
    screen: Screen,
    /// A rename that went wrong, to say in the footer until something changes.
    notice: Option<String>,
    /// What's renamed now and not undone (written out when the window closes).
    applied: Vec<(String, String)>,
    result: Option<PathBuf>,
    /// Which text box had the focus when last drawn (to redraw when it moves).
    focus_seen: u8,
    /// The text box that last had the focus: it gets it back after a click on a button.
    last: HWND,
}

fn stamp_of(path: &str) -> Option<Stamp> {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    let t = std::fs::metadata(path).ok()?.modified().ok()?;
    let secs = t.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    // Windows counts 100 ns from 1601.
    let ticks = (secs + 11_644_473_600) * 10_000_000;
    let ft = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        FileTimeToSystemTime(&ft, &mut utc).ok()?;
        SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).ok()?;
    }
    Some(Stamp {
        year: local.wYear as i32,
        month: local.wMonth as u32,
        day: local.wDay as u32,
        hour: local.wHour as u32,
        minute: local.wMinute as u32,
        second: local.wSecond as u32,
    })
}

fn red(dark: bool) -> Color {
    if dark {
        Color(0.98, 0.5, 0.47, 1.0)
    } else {
        Color(0.78, 0.16, 0.13, 1.0)
    }
}

impl Bulk {
    fn text(edit: HWND) -> String {
        unsafe {
            let n = GetWindowTextLengthW(edit).max(0) as usize;
            let mut buf = vec![0u16; n + 1];
            let got = GetWindowTextW(edit, &mut buf).max(0) as usize;
            String::from_utf16_lossy(&buf[..got.min(n)])
        }
    }

    /// Works the new names out again from what's typed and picked.
    fn refresh(&mut self) {
        self.o.search = Self::text(self.find);
        self.o.replace = Self::text(self.replace);
        self.plan = renamer::plan(&self.inputs, &self.ticked, &self.o, &|p| Path::new(p).exists());
        self.notice = None;
        self.scroll = self.scroll.min(self.max_scroll);
    }

    fn make_edit(&self, id: u16, hint: &str) -> HWND {
        unsafe {
            let edit = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("EDIT"),
                w!(""),
                WS_CHILD | WS_VISIBLE | WINDOW_STYLE(0x0080), // ES_AUTOHSCROLL
                0,
                0,
                10,
                10,
                Some(self.hwnd),
                Some(HMENU(id as usize as *mut _)),
                Some(crate::appwin::instance()),
                None,
            )
            .unwrap_or_default();
            SendMessageW(edit, WM_SETFONT, Some(WPARAM(self.font.0 as usize)), Some(LPARAM(1)));
            // EM_SETCUEBANNER: the grey words in an empty box.
            SendMessageW(edit, 0x1501, Some(WPARAM(1)), Some(LPARAM(HSTRING::from(hint).as_ptr() as isize)));
            let _ = SetWindowSubclass(edit, Some(edit_proc), id as usize, 0);
            edit
        }
    }

    /// The two text boxes, inside their fields (see `fields`).
    fn place(&self) {
        let k = crate::appwin::scale(self.hwnd);
        let (w, _) = crate::appwin::client(self.hwnd);
        let (f1, f2) = fields(w);
        let eh = 22.0;
        let mv = |edit: HWND, f: (f32, f32, f32, f32)| unsafe {
            let _ = MoveWindow(
                edit,
                ((f.0 + 12.0) * k) as i32,
                ((f.1 + (FIELD_H - eh) / 2.0) * k) as i32,
                ((f.2 - 24.0) * k).max(10.0) as i32,
                (eh * k) as i32,
                true,
            );
        };
        mv(self.find, f1);
        mv(self.replace, f2);
    }

    fn set_font(&mut self) {
        unsafe {
            let k = crate::appwin::scale(self.hwnd);
            self.font = CreateFontW(
                -((15.0 * k) as i32),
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
                w!("Segoe UI Variable Text"),
            );
        }
    }

    fn focused(&mut self) -> u8 {
        let f = unsafe { GetFocus() };
        if f == self.find {
            self.last = f;
            1
        } else if f == self.replace {
            self.last = f;
            2
        } else {
            0
        }
    }

    /// Back to the text box that had the focus, so typing carries on after a click.
    fn refocus(&self) {
        if matches!(self.screen, Screen::Editing) && !self.last.is_invalid() {
            unsafe {
                let _ = SetFocus(Some(self.last));
            }
        }
    }

    fn rename_now(&mut self) {
        if !matches!(self.screen, Screen::Editing) || self.plan.count() == 0 || self.plan.problems() > 0 {
            return;
        }
        if self.plan.error.is_some() {
            return;
        }
        let pairs = self.plan.pairs(&self.inputs);
        let r = renamer::apply(&pairs);
        if r.done.is_empty() {
            self.notice = Some(format!("Couldn't rename: {}", r.failed.first().cloned().unwrap_or_default()));
            return;
        }
        self.applied = r.done.clone();
        self.screen = Screen::Done { count: r.done.len(), failed: r.failed, undone: false };
        unsafe {
            let _ = ShowWindow(self.find, SW_HIDE);
            let _ = ShowWindow(self.replace, SW_HIDE);
        }
    }

    fn undo(&mut self) {
        if let Screen::Done { count, failed, undone } = &mut self.screen {
            if *undone {
                return;
            }
            let back = renamer::apply(&renamer::reversed(&self.applied));
            // What went back is no longer renamed.
            self.applied.retain(|(a, b)| !back.done.iter().any(|(f, t)| f == b && t == a));
            *count = back.done.len();
            *failed = back.failed;
            *undone = true;
        }
    }

    /// Writes what stays renamed for the window that started this.
    fn write_result(&self) {
        let Some(path) = &self.result else { return };
        let text: String = self.applied.iter().map(|(a, b)| format!("{a}\t{b}\n")).collect();
        let _ = std::fs::write(path, text);
    }

    fn toggle_all(&mut self) {
        let eligible: Vec<usize> = (0..self.plan.rows.len()).filter(|&i| self.plan.rows[i].eligible).collect();
        let all_on = eligible.iter().all(|&i| self.ticked[i]);
        for i in eligible {
            self.ticked[i] = !all_on;
        }
        self.refresh();
    }

    fn insert(&mut self) {
        let mut entries = vec![
            menu::item(1, "Counter, 1 2 3\u{2026}"),
            menu::item(2, "Counter with zeros, 001 002\u{2026}"),
            Entry::Separator,
            menu::item(3, "Date, 2026-12-03"),
            menu::item(4, "Year"),
            menu::item(5, "Month"),
            menu::item(6, "Day"),
            menu::item(7, "Time, 09.05.07"),
        ];
        if self.o.regex {
            entries.push(Entry::Separator);
            entries.push(menu::item(8, "What was found, $&"));
            entries.push(menu::item(9, "First group, $1"));
            entries.push(menu::item(10, "Second group, $2"));
        }
        let text = match menu::show(self.hwnd, entries, Place::Cursor) {
            1 => "${start=1,increment=1}",
            2 => "${start=1,increment=1,padding=3}",
            3 => "$YYYY-$MM-$DD",
            4 => "$YYYY",
            5 => "$MM",
            6 => "$DD",
            7 => "$hh.$mm.$ss",
            8 => "$&",
            9 => "$1",
            10 => "$2",
            _ => return,
        };
        unsafe {
            // EM_REPLACESEL, so it goes where the cursor is and can be undone.
            SendMessageW(self.replace, 0x00C2, Some(WPARAM(1)), Some(LPARAM(HSTRING::from(text).as_ptr() as isize)));
            let _ = SetFocus(Some(self.replace));
        }
        self.refresh();
    }

    fn scroll_by(&mut self, d: f32) {
        self.scroll = (self.scroll + d).clamp(0.0, self.max_scroll);
    }
}

/// A box's place: x, y, width, height.
type Rect4 = (f32, f32, f32, f32);

/// Where the two text boxes' fields are, in a window `w` wide.
fn fields(w: f32) -> (Rect4, Rect4) {
    let col = ((w - 3.0 * PAD) / 2.0).max(100.0);
    ((PAD, 36.0, col, FIELD_H), (2.0 * PAD + col, 36.0, col, FIELD_H))
}

/// Lays buttons out left to right, on to the next row when one won't fit.
struct Flow {
    x: f32,
    y: f32,
    right: f32,
}

impl Flow {
    fn at(&mut self, w: f32) -> (f32, f32) {
        if self.x + w > self.right && self.x > PAD {
            self.x = PAD;
            self.y += 40.0;
        }
        let at = (self.x, self.y);
        self.x += w + 6.0;
        at
    }

    fn gap(&mut self, g: f32) {
        self.x += g;
    }

    fn newline(&mut self) {
        self.x = PAD;
        self.y += 40.0;
    }
}

impl Bulk {
    /// A tick box that's a button: a checked or empty box before its words.
    fn check(&self, p: &Painter, f: &Fonts, kit: &mut Kit, flow: &mut Flow, id: u32, label: &str, on: bool) {
        let bw = p.measure(label, &f.body) + 50.0;
        let (x, y) = flow.at(bw);
        let look = if on { Look::Chosen } else { Look::Soft };
        kit.button(p, f, x, y, bw, 32.0, label, Some(if on { 0xE73A } else { 0xE739 }), look, id);
    }

    /// One of a set: the picked one marked.
    fn pick(&self, p: &Painter, f: &Fonts, kit: &mut Kit, flow: &mut Flow, id: u32, label: &str, on: bool) {
        let bw = p.measure(label, &f.body) + 28.0;
        let (x, y) = flow.at(bw);
        kit.button(p, f, x, y, bw, 32.0, label, None, if on { Look::Chosen } else { Look::Soft }, id);
    }
}

impl App for Bulk {
    fn draw(&mut self, p: &Painter, f: &Fonts, w: f32, h: f32, kit: &mut Kit) {
        let s = apps::style();
        let ink = s.ink(0.95);
        let dim = s.ink(0.62);
        let bad = red(s.dark);
        self.focus_seen = self.focused();
        if let Screen::Done { count, failed, undone } = &self.screen {
            self.draw_done(p, f, w, h, kit, *count, failed, *undone);
            return;
        }

        // The two boxes.
        let (f1, f2) = fields(w);
        p.text("Search for", &f.small, f1.0 + 2.0, 12.0, f1.2, 20.0, Align::Left, dim);
        p.text("Replace with", &f.small, f2.0 + 2.0, 12.0, f2.2, 20.0, Align::Left, dim);
        let (_, back) = apps::edit_colours();
        let solid = Color(
            (back & 0xFF) as f32 / 255.0,
            ((back >> 8) & 0xFF) as f32 / 255.0,
            ((back >> 16) & 0xFF) as f32 / 255.0,
            1.0,
        );
        for (n, fr) in [f1, f2].into_iter().enumerate() {
            let r = s.r(fr.3, 6.0).max(4.0);
            p.rrect(fr.0, fr.1, fr.2, fr.3, r, solid);
            let line = p.px(1.0);
            let broken = n == 0 && self.plan.error.is_some();
            let edge = if broken { bad } else { s.line() };
            p.stroke_rrect(fr.0 + line / 2.0, fr.1 + line / 2.0, fr.2 - line, fr.3 - line, r, edge, line);
            if self.focus_seen as usize == n + 1 {
                p.rrect(
                    fr.0 + r * 0.6,
                    fr.1 + fr.3 - 2.0,
                    fr.2 - r * 1.2,
                    2.0,
                    1.0,
                    if broken { bad } else { s.accent },
                );
            }
        }

        // What's picked.
        let mut flow = Flow { x: PAD, y: 36.0 + FIELD_H + 12.0, right: w - PAD };
        self.check(p, f, kit, &mut flow, B_REGEX, "Regular expressions", self.o.regex);
        self.check(p, f, kit, &mut flow, B_CASE, "Match case", self.o.case);
        self.check(p, f, kit, &mut flow, B_ALL, "Every match", self.o.all);
        let (ix, iy) = flow.at(100.0);
        kit.button(p, f, ix, iy, 100.0, 32.0, "Insert", Some(0xE710), Look::Soft, B_INSERT);
        flow.newline();

        let label_w = 84.0;
        p.text("Change", &f.small, PAD, flow.y, label_w, 32.0, Align::Left, dim);
        flow.x = PAD + label_w;
        for (i, (name, part)) in PARTS.iter().enumerate() {
            self.pick(p, f, kit, &mut flow, B_PART + i as u32, name, self.o.part == *part);
        }
        flow.gap(18.0);
        self.check(p, f, kit, &mut flow, B_FILES, "Files", self.o.files);
        self.check(p, f, kit, &mut flow, B_FOLDERS, "Folders", self.o.folders);
        flow.newline();

        p.text("Capitals", &f.small, PAD, flow.y, label_w, 32.0, Align::Left, dim);
        flow.x = PAD + label_w;
        for (i, (name, fmt)) in FORMATS.iter().enumerate() {
            self.pick(p, f, kit, &mut flow, B_FORMAT + i as u32, name, self.o.format == *fmt);
        }
        flow.newline();

        // A line of help, or what's wrong with the pattern.
        let note_y = flow.y - 2.0;
        match (&self.plan.error, self.o.search.is_empty(), self.o.regex) {
            (Some(e), ..) => p.text(e, &f.small, PAD, note_y, w - 2.0 * PAD, 20.0, Align::Left, bad),
            (None, true, true) => p.text(
                "^ adds to the start of a name and $ to the end. $1 and $2 are the groups you put in ( ).",
                &f.small,
                PAD,
                note_y,
                w - 2.0 * PAD,
                20.0,
                Align::Left,
                dim,
            ),
            (None, true, false) => p.text(
                "Type what to find, then what to put there. Counters and dates go in the replacement (Insert).",
                &f.small,
                PAD,
                note_y,
                w - 2.0 * PAD,
                20.0,
                Align::Left,
                dim,
            ),
            _ => {}
        }
        let top = note_y + 26.0;

        // The preview: a heading, then a row for each item.
        let list_h = (h - FOOT - top - HEAD_H).max(ROW_H);
        self.view_h = list_h;
        self.max_scroll = (self.plan.rows.len() as f32 * ROW_H - list_h).max(0.0);
        self.scroll = self.scroll.min(self.max_scroll);
        let (cw, ow, nw) = columns(w);
        let ox = PAD + cw;
        let nx = ox + ow + 28.0;
        let eligible = self.plan.rows.iter().filter(|r| r.eligible).count();
        let all_on = eligible > 0 && (0..self.plan.rows.len()).all(|i| !self.plan.rows[i].eligible || self.ticked[i]);
        let r = s.r(HEAD_H, 8.0);
        s.surface(p, PAD, top, w - 2.0 * PAD, HEAD_H + list_h, r.max(4.0), crate::theme::Depth::Raised);
        kit.button(
            p,
            f,
            PAD + 4.0,
            top + 2.0,
            28.0,
            28.0,
            "",
            Some(if all_on { 0xE73A } else { 0xE739 }),
            Look::Plain,
            B_TICK_ALL,
        );
        p.text("Original name", &f.small, ox, top, ow, HEAD_H, Align::Left, dim);
        p.text("New name", &f.small, nx, top, nw, HEAD_H, Align::Left, dim);
        let total = self.plan.rows.len();
        p.text(
            &format!("{total} item{}", if total == 1 { "" } else { "s" }),
            &f.small,
            PAD,
            top,
            w - 2.0 * PAD - 14.0,
            HEAD_H,
            Align::Right,
            dim,
        );
        p.line(PAD, top + HEAD_H, w - PAD, top + HEAD_H, s.line(), 1.0);

        let ly = top + HEAD_H;
        p.clip(PAD, ly, w - 2.0 * PAD, list_h);
        let first = (self.scroll / ROW_H).floor() as usize;
        let shown = (list_h / ROW_H).ceil() as usize + 1;
        for i in first..(first + shown).min(total) {
            let row = &self.plan.rows[i];
            let y = ly + i as f32 * ROW_H - self.scroll;
            let id = B_ROW + i as u32;
            if row.eligible {
                let (hot, down) = kit.lit(id);
                if hot || down {
                    p.rrect(
                        PAD + 3.0,
                        y + 1.0,
                        w - 2.0 * PAD - 6.0,
                        ROW_H - 2.0,
                        5.0,
                        s.wash(if down { 0.04 } else { 0.07 }),
                    );
                }
                let (top_y, bottom_y) = (y.max(ly), (y + ROW_H).min(ly + list_h));
                kit.hit(PAD, top_y, w - 2.0 * PAD, (bottom_y - top_y).max(0.0), id);
                if let Some(icons) = &f.icons {
                    let g = if self.ticked[i] { 0xE73A } else { 0xE739 };
                    if let Some(c) = char::from_u32(g) {
                        let ink = if self.ticked[i] { s.accent } else { s.ink(0.7) };
                        p.text(&c.to_string(), icons, PAD + 4.0, y, 28.0, ROW_H, Align::Center, ink);
                    }
                }
            }
            let on = row.eligible && self.ticked[i];
            let name_ink = if on { ink } else { s.ink(0.42) };
            p.text(&row.old, &f.body, ox, y, ow, ROW_H, Align::Left, name_ink);
            if row.eligible && row.changed {
                if let Some(icons) = &f.icons {
                    if let Some(c) = char::from_u32(0xE72A) {
                        p.text(&c.to_string(), icons, ox + ow, y, 28.0, ROW_H, Align::Center, s.ink(0.5));
                    }
                }
                let colour = match (on, row.problem) {
                    (false, _) => s.ink(0.42),
                    (true, Some(_)) => bad,
                    (true, None) => s.accent,
                };
                let room = if on && row.problem.is_some() { nw * 0.55 } else { nw };
                p.text(&row.new, &f.body, nx, y, room, ROW_H, Align::Left, colour);
                if let (true, Some(why)) = (on, row.problem) {
                    p.text(why.text(), &f.small, nx + room + 6.0, y, nw - room - 6.0, ROW_H, Align::Left, bad);
                }
            } else if !row.eligible {
                p.text("Not included", &f.small, nx, y, nw, ROW_H, Align::Left, s.ink(0.4));
            }
        }
        p.unclip();
        // A thin bar to show where the list is.
        if self.max_scroll > 0.0 {
            let bar = (list_h * list_h / (list_h + self.max_scroll)).max(24.0);
            let by = ly + (list_h - bar) * (self.scroll / self.max_scroll);
            p.rrect(w - PAD - 6.0, by, 3.0, bar, 1.5, s.ink(0.25));
        }
        if self.plan.rows.is_empty() {
            p.text("Nothing to rename", &f.body, PAD, ly, w - 2.0 * PAD, list_h, Align::Center, dim);
        }

        // The foot: how many, then the buttons.
        let fy = h - FOOT + 14.0;
        let count = self.plan.count();
        let problems = self.plan.problems();
        let (line, colour) = match (&self.notice, count, problems) {
            (Some(n), ..) => (n.clone(), bad),
            (None, 0, _) => (
                if self.o.search.is_empty() && self.o.format == Format::Keep {
                    String::new()
                } else {
                    "No names change".to_string()
                },
                dim,
            ),
            (None, n, 0) => (format!("{n} of {total} will be renamed"), dim),
            (None, n, bad_n) => {
                (format!("{bad_n} of the {n} can't be renamed: untick them or change the pattern"), bad)
            }
        };
        p.text(&line, &f.body, PAD, fy, w - 2.0 * PAD - 300.0, 36.0, Align::Left, colour);
        let (rw, cw) = (150.0, 100.0);
        let rx = w - PAD - rw;
        let label = match count {
            0 => "Rename".to_string(),
            1 => "Rename 1 item".to_string(),
            n => format!("Rename {n} items"),
        };
        if count > 0 && problems == 0 && self.plan.error.is_none() {
            kit.button(p, f, rx, fy, rw, 36.0, &label, None, Look::Accent, B_RENAME);
        } else {
            p.rrect(rx, fy, rw, 36.0, s.r(36.0, 8.0).max(4.0), s.wash(0.04));
            p.text(&label, &f.body, rx, fy, rw, 36.0, Align::Center, s.ink(0.35));
        }
        kit.button(p, f, rx - 8.0 - cw, fy, cw, 36.0, "Cancel", None, Look::Key, B_CANCEL);
    }

    fn press(&mut self, id: u32, ctx: &Ctx) {
        match id {
            B_REGEX => self.o.regex = !self.o.regex,
            B_CASE => self.o.case = !self.o.case,
            B_ALL => self.o.all = !self.o.all,
            B_FILES => self.o.files = !self.o.files,
            B_FOLDERS => self.o.folders = !self.o.folders,
            B_INSERT => {
                self.insert();
                return ctx.redraw();
            }
            B_TICK_ALL => {
                self.toggle_all();
                self.refocus();
                return ctx.redraw();
            }
            B_RENAME => {
                self.rename_now();
                return ctx.redraw();
            }
            B_UNDO => {
                self.undo();
                return ctx.redraw();
            }
            B_CANCEL | B_CLOSE => unsafe {
                let _ = PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                return;
            },
            i if (B_PART..B_PART + 3).contains(&i) => self.o.part = PARTS[(i - B_PART) as usize].1,
            i if (B_FORMAT..B_FORMAT + 5).contains(&i) => self.o.format = FORMATS[(i - B_FORMAT) as usize].1,
            i if i >= B_ROW => {
                let n = (i - B_ROW) as usize;
                if let Some(t) = self.ticked.get_mut(n) {
                    *t = !*t;
                }
            }
            _ => return,
        }
        self.refresh();
        self.refocus();
        ctx.redraw();
    }

    fn key(&mut self, vk: u16, _: &Ctx) -> bool {
        match vk {
            0x1B => unsafe {
                let _ = PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                true
            },
            0x0D => {
                self.rename_now();
                true
            }
            0x21 => {
                self.scroll_by(-self.view_h);
                true
            }
            0x22 => {
                self.scroll_by(self.view_h);
                true
            }
            0x24 => {
                self.scroll = 0.0;
                true
            }
            0x23 => {
                self.scroll = self.max_scroll;
                true
            }
            _ => false,
        }
    }

    fn wheel(&mut self, delta: i32, _: &Ctx) -> bool {
        self.scroll_by(-(delta as f32) / 120.0 * ROW_H * 3.0);
        true
    }

    fn command(&mut self, id: u16, code: u16, ctx: &Ctx) {
        if (id == ID_FIND || id == ID_REPLACE) && code == EN_CHANGE {
            self.refresh();
            ctx.redraw();
        }
    }

    fn message(&mut self, m: u32, _: WPARAM, _: LPARAM, _: &Ctx) -> bool {
        match m {
            KEY_ENTER => self.rename_now(),
            KEY_TAB => unsafe {
                let to = if GetFocus() == self.find { self.replace } else { self.find };
                let _ = SetFocus(Some(to));
            },
            _ => return false,
        }
        true
    }

    fn size(&mut self, _: &Ctx) {
        self.place();
    }

    fn tick_ms(&self) -> u32 {
        // The focus line under the box that has it.
        200
    }

    fn tick(&mut self, _: &Ctx) -> bool {
        self.focused() != self.focus_seen
    }

    fn closing(&mut self, _: &Ctx) -> bool {
        self.write_result();
        true
    }

    fn edit_brush(&self) -> Option<HBRUSH> {
        Some(self.brush)
    }

    fn restyled(&mut self, _: &Ctx) {
        unsafe {
            let old = std::mem::replace(&mut self.brush, CreateSolidBrush(COLORREF(apps::edit_colours().1)));
            if !old.is_invalid() {
                let _ = DeleteObject(old.into());
            }
            let _ = InvalidateRect(Some(self.find), None, true);
            let _ = InvalidateRect(Some(self.replace), None, true);
        }
    }
}

/// The list's columns: the box before the names, the original names, the new ones.
fn columns(w: f32) -> (f32, f32, f32) {
    let inner = w - 2.0 * PAD;
    let check = 40.0;
    let ow = ((inner - check - 28.0 - 12.0) * 0.42).max(80.0);
    let nw = (inner - check - 28.0 - 12.0 - ow).max(80.0);
    (check, ow, nw)
}

impl Bulk {
    #[allow(clippy::too_many_arguments)]
    fn draw_done(
        &self,
        p: &Painter,
        f: &Fonts,
        w: f32,
        h: f32,
        kit: &mut Kit,
        count: usize,
        failed: &[String],
        undone: bool,
    ) {
        let s = apps::style();
        let cx = w / 2.0;
        let mut y = (h * 0.22).max(40.0);
        if let (Some(icons), Some(c)) = (&f.icons, char::from_u32(if undone { 0xE7A7 } else { 0xE930 })) {
            p.text(&c.to_string(), icons, cx - 24.0, y, 48.0, 48.0, Align::Center, s.accent);
        }
        y += 64.0;
        let said = match (undone, count) {
            (false, 1) => "Renamed 1 item".to_string(),
            (false, n) => format!("Renamed {n} items"),
            (true, 1) => "Put 1 item back".to_string(),
            (true, n) => format!("Put {n} items back"),
        };
        p.text(&said, &f.title, PAD, y, w - 2.0 * PAD, 34.0, Align::Center, s.ink(0.97));
        y += 44.0;
        for line in failed.iter().take(6) {
            p.text(line, &f.body, PAD, y, w - 2.0 * PAD, 24.0, Align::Center, red(s.dark));
            y += 24.0;
        }
        if failed.len() > 6 {
            p.text(
                &format!("and {} more", failed.len() - 6),
                &f.small,
                PAD,
                y,
                w - 2.0 * PAD,
                20.0,
                Align::Center,
                s.ink(0.6),
            );
        }
        let by = h - FOOT + 14.0;
        let (bw, gap) = (110.0, 8.0);
        if undone {
            kit.button(p, f, cx - bw / 2.0, by, bw, 36.0, "Close", None, Look::Accent, B_CLOSE);
        } else {
            kit.button(p, f, cx - bw - gap / 2.0, by, bw, 36.0, "Undo", Some(0xE7A7), Look::Key, B_UNDO);
            kit.button(p, f, cx + gap / 2.0, by, bw, 36.0, "Done", None, Look::Accent, B_CLOSE);
        }
    }
}

/// The text boxes' keys: Enter renames, Esc closes, Tab goes to the other
/// box, and Ctrl+A selects all.
unsafe extern "system" fn edit_proc(hwnd: HWND, m: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    let parent = GetParent(hwnd).unwrap_or_default();
    match m {
        WM_KEYDOWN if wp.0 == 0x0D || wp.0 == 0x09 => {
            let note = if wp.0 == 0x0D { KEY_ENTER } else { KEY_TAB };
            let _ = PostMessageW(Some(parent), note, WPARAM(0), LPARAM(0));
            return LRESULT(0);
        }
        WM_KEYDOWN if wp.0 == 0x1B => {
            let _ = PostMessageW(Some(parent), WM_CLOSE, WPARAM(0), LPARAM(0));
            return LRESULT(0);
        }
        WM_KEYDOWN if wp.0 == b'A' as usize && GetKeyState(VK_CONTROL.0 as i32) < 0 => {
            SendMessageW(hwnd, 0x00B1, Some(WPARAM(0)), Some(LPARAM(-1)));
            return LRESULT(0);
        }
        WM_CHAR if matches!(wp.0, 0x0D | 0x09 | 0x1B | 0x01) => return LRESULT(0),
        _ => {}
    }
    DefSubclassProc(hwnd, m, wp, lp)
}

/// `cascade.exe --rename <list>`: the paths to work on, a line each.
pub fn run(list: Option<String>) {
    let Some(list) = list.map(PathBuf::from) else { return };
    let text = std::fs::read_to_string(&list).unwrap_or_default();
    let inputs: Vec<Input> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .filter_map(|l| {
            let meta = std::fs::symlink_metadata(l).ok()?;
            Some(Input { path: l.to_string(), folder: meta.is_dir(), stamp: stamp_of(l) })
        })
        .collect();
    // A folder and something inside it (a search's results can hold both): only the
    // folder, as renaming it would move what's inside from under its name.
    let folders: Vec<String> =
        inputs.iter().filter(|i| i.folder).map(|i| format!("{}\\", i.path.trim_end_matches('\\'))).collect();
    let inputs: Vec<Input> = inputs
        .into_iter()
        .filter(|i| {
            !folders.iter().any(|f| {
                i.path.get(..f.len()).is_some_and(|head| i.path.len() > f.len() && head.eq_ignore_ascii_case(f))
            })
        })
        .collect();
    if inputs.is_empty() {
        return;
    }
    let result = Some(done_file(&list));
    apps::run(w!("CascadeBulkRename"), "Rename in bulk", "Cascade.Files", 960, 720, move |ctx| {
        let n = inputs.len();
        let mut b = Bulk {
            hwnd: ctx.hwnd,
            find: HWND::default(),
            replace: HWND::default(),
            font: HFONT::default(),
            brush: unsafe { CreateSolidBrush(COLORREF(apps::edit_colours().1)) },
            plan: Plan::default(),
            inputs,
            ticked: vec![true; n],
            o: Options::default(),
            scroll: 0.0,
            max_scroll: 0.0,
            view_h: 0.0,
            screen: Screen::Editing,
            notice: None,
            applied: Vec::new(),
            result,
            focus_seen: 0,
            last: HWND::default(),
        };
        b.set_font();
        b.find = b.make_edit(ID_FIND, "Text or pattern to find");
        b.replace = b.make_edit(ID_REPLACE, "What to put instead");
        b.place();
        b.refresh();
        unsafe {
            let _ = SetFocus(Some(b.find));
        }
        b.last = b.find;
        let _ = PCWSTR::null();
        Box::new(b)
    });
}
