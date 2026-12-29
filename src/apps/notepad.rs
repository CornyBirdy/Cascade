//! Notepad (`cascade.exe --notepad [file]`), as Windows' own: a plain text
//! editor with New, Open, Save and Save as (UTF-8, reading UTF-8, UTF-16 and
//! ANSI files), word wrap, zoom, Ctrl+N/O/S, and the line and column it's at.
//! Closing with changes asks to save them. What isn't saved is kept as a
//! draft all the same, and offered back by the next window (see `drafts`,
//! `recover`), which opens blank as ever.

use std::path::PathBuf;

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, SetFocus, VK_CONTROL, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::*;

use super::recover::{Act, Recover};
use super::{App, Ctx, Kit, Look};
use crate::drafts::{self, Body, Keeper};
use crate::gfx::{Align, Color, Fonts, Painter};

const BAR: f32 = 50.0;
const FOOT: f32 = 30.0;
/// Space round the page, and inside it round the text.
const GUTTER: f32 = 10.0;
const PAD: f32 = 16.0;

/// The page the text sits on: (x, y, w, h) in a window `w`×`h`, with `strip`
/// left under it for the recovery strip.
fn page(w: f32, h: f32, strip: f32) -> (f32, f32, f32, f32) {
    let width = (w - 2.0 * GUTTER).max(40.0);
    (GUTTER, BAR, width, (h - BAR - FOOT - strip).max(40.0))
}

/// A note's first words, to know it by.
fn first_words(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    let short: String = line.chars().take(80).collect();
    if short.len() < line.len() {
        format!("{}\u{2026}", short.trim_end())
    } else {
        short
    }
}
const ID_EDIT: u16 = 10;
const EN_CHANGE: u16 = 0x0300;

struct Notepad {
    edit: HWND,
    font: HFONT,
    brush: HBRUSH,
    path: Option<PathBuf>,
    /// The file's `drafts::stamp` when it was opened or saved.
    base: u64,
    /// What to call it until it has a file: a recovered note's old name.
    named: Option<String>,
    dirty: bool,
    wrap: bool,
    zoom: i32,
    hwnd: HWND,
    /// The draft of what isn't saved, and the ones other windows left behind.
    draft: Keeper,
    rec: Recover,
}

fn read_text(path: &PathBuf) -> String {
    let bytes = std::fs::read(path).unwrap_or_default();
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let w: Vec<u16> = bytes[2..].chunks(2).map(|c| u16::from_le_bytes([c[0], *c.get(1).unwrap_or(&0)])).collect();
        return String::from_utf16_lossy(&w);
    }
    let b = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
    match std::str::from_utf8(b) {
        Ok(s) => s.to_string(),
        // ANSI: Windows-1252 as near enough (Latin-1 for the rest).
        Err(_) => b.iter().map(|&c| c as char).collect(),
    }
}

impl Notepad {
    fn make_edit(&mut self) {
        unsafe {
            let text = self.text();
            if !self.edit.is_invalid() {
                let _ = DestroyWindow(self.edit);
            }
            let mut style = WS_CHILD | WS_VISIBLE | WS_VSCROLL | WINDOW_STYLE(0x0004 | 0x0040 | 0x1000); // ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN
            if !self.wrap {
                style |= WS_HSCROLL | WINDOW_STYLE(0x0080); // ES_AUTOHSCROLL
            }
            self.edit = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("EDIT"),
                &HSTRING::from(text.replace('\n', "\r\n").replace("\r\r\n", "\r\n")),
                style,
                0,
                0,
                10,
                10,
                Some(self.hwnd),
                Some(HMENU(ID_EDIT as usize as *mut _)),
                Some(crate::appwin::instance()),
                None,
            )
            .unwrap_or_default();
            SendMessageW(self.edit, 0x00C5, Some(WPARAM(0)), Some(LPARAM(0))); // EM_LIMITTEXT: no limit
            crate::editbox::adopt(self.edit);
            self.theme_edit();
            self.set_font();
            self.place();
            let _ = SetFocus(Some(self.edit));
        }
    }

    fn set_font(&mut self) {
        unsafe {
            if !self.font.is_invalid() {
                let _ = DeleteObject(self.font.into());
            }
            let k = crate::appwin::scale(self.hwnd);
            let size = (15.0 * k * (1.0 + self.zoom as f32 * 0.1)) as i32;
            self.font = CreateFontW(
                -size,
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
                w!("Consolas"),
            );
            SendMessageW(self.edit, WM_SETFONT, Some(WPARAM(self.font.0 as usize)), Some(LPARAM(1)));
        }
    }

    /// The text box, inside the page (see `draw`): in from the page's edge
    /// by its padding, the scroll bar against its right side.
    fn place(&self) {
        let k = crate::appwin::scale(self.hwnd);
        let mut r = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut r);
            let (w, h) = (r.right as f32 / k, r.bottom as f32 / k);
            let (x, y, pw, ph) = page(w, h, self.rec.height());
            let (l, t) = (((x + PAD) * k) as i32, ((y + PAD * 0.75) * k) as i32);
            let (rr, b) = (((x + pw - 2.0) * k) as i32, ((y + ph - 3.0) * k) as i32);
            let _ = MoveWindow(self.edit, l, t, (rr - l).max(1), (b - t).max(1), true);
            // The list of unsaved notes takes the page's place.
            let _ = ShowWindow(self.edit, if self.rec.listing() { SW_HIDE } else { SW_SHOWNA });
        }
    }

    /// The text box's scroll bars light or dark, as the look is.
    fn theme_edit(&self) {
        let theme = if super::style().dark { w!("DarkMode_Explorer") } else { w!("Explorer") };
        unsafe {
            let _ = windows::Win32::UI::Controls::SetWindowTheme(self.edit, theme, PCWSTR::null());
        }
    }

    fn text(&self) -> String {
        if self.edit.is_invalid() {
            return String::new();
        }
        unsafe {
            let n = GetWindowTextLengthW(self.edit) as usize;
            let mut buf = vec![0u16; n + 1];
            let got = GetWindowTextW(self.edit, &mut buf) as usize;
            String::from_utf16_lossy(&buf[..got])
        }
    }

    /// The file's name (or what it was called), if it has one.
    fn name(&self) -> Option<String> {
        let file = self.path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned());
        file.or_else(|| self.named.clone())
    }

    fn title(&self) {
        let name = self.name().unwrap_or("Untitled".into());
        let t = format!("{}{name} \u{2014} Notepad", if self.dirty { "\u{2022} " } else { "" });
        unsafe {
            let _ = SetWindowTextW(self.hwnd, &HSTRING::from(t));
        }
    }

    fn open(&mut self, path: PathBuf) {
        self.base = drafts::stamp(&path);
        self.set_text(&read_text(&path));
        self.path = Some(path);
        self.named = None;
        self.dirty = false;
        self.title();
    }

    fn set_text(&self, text: &str) {
        unsafe {
            let _ = SetWindowTextW(self.edit, &HSTRING::from(text.replace("\r\n", "\n").replace('\n', "\r\n")));
        }
    }

    /// Whether there's anything here that would be lost.
    fn unsaved(&self) -> bool {
        self.dirty && (self.path.is_some() || !self.text().trim().is_empty())
    }

    /// Writes the draft if there are changes it doesn't have (or drops it, if
    /// there's nothing left to keep).
    fn keep_draft(&mut self) {
        if !self.draft.behind() {
            return;
        }
        if self.unsaved() {
            let text = self.text();
            // A note with only a name keeps that, with no file to match (stamp 0).
            let named = self.named.as_ref().map(PathBuf::from);
            let base = if self.path.is_some() { self.base } else { 0 };
            self.draft.keep(self.path.as_ref().or(named.as_ref()), base, first_words(&text), Body::Text(text));
        } else {
            self.draft.saved();
        }
    }

    /// Done with what's in the window: saved, or left unsaved on purpose (its
    /// draft stays behind).
    fn leave(&mut self) {
        if self.dirty {
            self.draft.let_go();
        } else {
            self.draft.saved();
        }
    }

    /// Brings a draft back: here, if this window hasn't been used, or in one
    /// of its own.
    fn recover(&mut self, id: &str) {
        if self.dirty || self.path.is_some() || !self.text().is_empty() {
            crate::appwin::launch(&["--notepad", "--recover", id]);
            return;
        }
        let Some(m) = self.draft.adopt(id) else { return };
        let Some(text) = drafts::text(drafts::NOTEPAD, &m) else {
            self.draft.put_back();
            return;
        };
        self.set_text(&text);
        self.path = m.target();
        self.named = m.name();
        self.base = m.stamp;
        self.dirty = true;
        // Kept again as it is now (a file that changed since isn't its own any more).
        self.draft.touch();
        self.title();
    }

    /// Saves (asking where if it's new, or `ask`). False if it wasn't.
    fn save(&mut self, ask: bool) -> bool {
        let path = match (&self.path, ask) {
            (Some(p), false) => p.clone(),
            _ => {
                let name = self.name().unwrap_or("Untitled.txt".into());
                match super::save_path(self.hwnd, &name, &[("Text files", "*.txt"), ("All files", "*.*")], "txt") {
                    Some(p) => p,
                    None => return false,
                }
            }
        };
        let ok = std::fs::write(&path, self.text().replace("\r\n", "\n").replace('\n', "\r\n")).is_ok();
        if ok {
            self.base = drafts::stamp(&path);
            self.path = Some(path);
            self.named = None;
            self.dirty = false;
            self.draft.saved();
            self.title();
        }
        ok
    }

    /// Changes not saved: save them? False to stay.
    fn keep_going(&mut self) -> bool {
        if !self.dirty {
            return true;
        }
        // Safe on the disk before the question: it can wait there for hours.
        self.keep_draft();
        self.draft.finish();
        let r = unsafe {
            MessageBoxW(Some(self.hwnd), w!("Save your changes?"), w!("Notepad"), MB_YESNOCANCEL | MB_ICONQUESTION)
        };
        match r {
            IDYES => self.save(false),
            IDNO => true,
            _ => false,
        }
    }

    fn caret(&self) -> (usize, usize) {
        unsafe {
            let mut start = 0u32;
            SendMessageW(self.edit, 0x00B0, Some(WPARAM(&mut start as *mut _ as usize)), Some(LPARAM(0))); // EM_GETSEL
            let line = SendMessageW(self.edit, 0x00C9, Some(WPARAM(start as usize)), Some(LPARAM(0))).0 as usize; // EM_LINEFROMCHAR
            let first = SendMessageW(self.edit, 0x00BB, Some(WPARAM(line)), Some(LPARAM(0))).0 as usize; // EM_LINEINDEX
            (line + 1, start as usize - first.min(start as usize) + 1)
        }
    }
}

impl App for Notepad {
    fn draw(&mut self, p: &Painter, f: &Fonts, w: f32, h: f32, kit: &mut Kit) {
        let s = super::style();
        // The command bar: file commands, then the view's, on the window's backdrop.
        let items: [(&str, u32, u32); 4] =
            [("New", 0xE710, 1), ("Open", 0xE8E5, 2), ("Save", 0xE74E, 3), ("Save as", 0xE792, 4)];
        let mut x = GUTTER;
        for (label, g, id) in items {
            let bw = p.measure(label, &f.body) + 44.0;
            kit.button(p, f, x, 9.0, bw, 32.0, label, Some(g), Look::Plain, id);
            x += bw + 2.0;
        }
        p.line(x + 6.0, 16.0, x + 6.0, 34.0, s.line(), 1.0);
        x += 14.0;
        let look = if self.wrap { Look::Soft } else { Look::Plain };
        let bw = p.measure("Word wrap", &f.body) + 44.0;
        kit.button(p, f, x, 9.0, bw, 32.0, "Word wrap", Some(0xE751), look, 5);
        // Zoom, at the right, with the zoom between its buttons.
        let zx = w - GUTTER - 34.0 * 2.0 - 52.0;
        kit.button(p, f, zx, 9.0, 34.0, 32.0, "", Some(0xE71F), Look::Plain, 6);
        p.text(&format!("{}%", 100 + self.zoom * 10), &f.small, zx + 34.0, 9.0, 52.0, 32.0, Align::Center, s.ink(0.7));
        kit.button(p, f, zx + 86.0, 9.0, 34.0, 32.0, "", Some(0xE8A3), Look::Plain, 7);
        // The page: a solid sheet (the text box's own colour), with the theme's edge.
        let (px, py, pw, ph) = page(w, h, self.rec.height());
        let r = s.r(ph, 8.0);
        s.surface(p, px, py, pw, ph, r, crate::theme::Depth::Raised);
        let (_, back) = super::edit_colours();
        let solid = Color(
            (back & 0xFF) as f32 / 255.0,
            ((back >> 8) & 0xFF) as f32 / 255.0,
            ((back >> 16) & 0xFF) as f32 / 255.0,
            1.0,
        );
        let line = p.px(1.0);
        p.rrect(px + line, py + line, pw - 2.0 * line, ph - 2.0 * line, (r - line).max(0.0), solid);
        let fy = h - FOOT;
        self.rec.draw_strip(p, f, px, pw, fy, kit);
        self.rec.draw_button(p, f, w - GUTTER, fy + 1.0, FOOT - 2.0, kit);
        self.rec.draw_list(p, f, px, py, pw, ph, kit);
        // The status line, quiet, under the page.
        let (ln, col) = self.caret();
        let chars = unsafe { GetWindowTextLengthW(self.edit) };
        let parts = [
            format!("Ln {ln}, Col {col}"),
            format!("{chars} characters"),
            "UTF-8".to_string(),
            "Windows (CRLF)".to_string(),
        ];
        let mut sx = GUTTER + 6.0;
        for (i, t) in parts.iter().enumerate() {
            if i > 0 {
                p.line(sx, fy + 9.0, sx, fy + FOOT - 9.0, s.line(), 1.0);
                sx += 12.0;
            }
            p.text(t, &f.small, sx, fy, 200.0, FOOT, Align::Left, s.ink(0.6));
            sx += p.measure(t, &f.small) + 12.0;
        }
    }

    fn press(&mut self, id: u32, ctx: &Ctx) {
        if Recover::owns(id) {
            if let Act::Take(m) = self.rec.press(id) {
                self.recover(&m.id);
            }
            self.place();
            unsafe {
                let _ = SetFocus(Some(if self.rec.listing() { self.hwnd } else { self.edit }));
            }
            ctx.redraw();
            return;
        }
        // Anything on the bar goes back to the page first.
        if self.rec.listing() {
            self.rec.close();
            self.place();
        }
        match id {
            1 if self.keep_going() => {
                self.leave();
                unsafe {
                    let _ = SetWindowTextW(self.edit, w!(""));
                }
                self.path = None;
                self.named = None;
                self.dirty = false;
                self.title();
            }
            2 if self.keep_going() => {
                if let Some(p) = super::pick_file(
                    "Open",
                    &[("Text files", "*.txt;*.log;*.md;*.ini;*.cfg;*.json;*.xml;*.csv"), ("All files", "*.*")],
                ) {
                    self.leave();
                    self.open(p);
                }
            }
            3 => {
                self.save(false);
            }
            4 => {
                self.save(true);
            }
            5 => {
                self.wrap = !self.wrap;
                self.make_edit();
            }
            6 => {
                self.zoom = (self.zoom - 1).max(-5);
                self.set_font();
            }
            7 => {
                self.zoom = (self.zoom + 1).min(20);
                self.set_font();
            }
            _ => {}
        }
        unsafe {
            let _ = SetFocus(Some(self.edit));
        }
        ctx.redraw();
    }

    fn command(&mut self, id: u16, code: u16, ctx: &Ctx) {
        if id == ID_EDIT && code == EN_CHANGE {
            self.draft.touch();
            if !self.dirty {
                self.dirty = true;
                self.title();
            }
            ctx.redraw();
        }
    }

    fn size(&mut self, _: &Ctx) {
        self.place();
    }

    fn tick_ms(&self) -> u32 {
        // The caret's place in the status line.
        300
    }

    fn tick(&mut self, _: &Ctx) -> bool {
        if self.draft.due() {
            self.keep_draft();
        }
        true
    }

    fn wheel(&mut self, delta: i32, _: &Ctx) -> bool {
        self.rec.listing() && self.rec.wheel(delta)
    }

    fn key(&mut self, vk: u16, ctx: &Ctx) -> bool {
        // Esc leaves the list of unsaved notes.
        if vk != VK_ESCAPE.0 || !self.rec.listing() {
            return false;
        }
        self.rec.close();
        self.place();
        unsafe {
            let _ = SetFocus(Some(self.edit));
        }
        ctx.redraw();
        true
    }

    fn message(&mut self, m: u32, _: WPARAM, _: LPARAM, ctx: &Ctx) -> bool {
        // Ctrl+N, O, S from the text box (see `hook`).
        match m {
            x if x == WM_APP + 1 => self.press(1, ctx),
            x if x == WM_APP + 2 => self.press(2, ctx),
            x if x == WM_APP + 3 => self.press(3, ctx),
            x if x == WM_APP + 4 => self.press(4, ctx),
            _ => return false,
        }
        true
    }

    fn closing(&mut self, _: &Ctx) -> bool {
        let go = self.keep_going();
        if go {
            self.leave();
        }
        go
    }

    fn ending(&mut self) {
        self.keep_draft();
        self.draft.finish();
    }

    fn edit_brush(&self) -> Option<HBRUSH> {
        Some(self.brush)
    }

    fn restyled(&mut self, _: &Ctx) {
        unsafe {
            let old = std::mem::replace(&mut self.brush, CreateSolidBrush(COLORREF(super::edit_colours().1)));
            if !old.is_invalid() {
                let _ = DeleteObject(old.into());
            }
            self.theme_edit();
            let _ = InvalidateRect(Some(self.edit), None, true);
        }
    }
}

/// Ctrl+N, O and S typed in the text box go to the window as its own messages.
unsafe extern "system" fn hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let msg = &*(lp.0 as *const MSG);
    if code >= 0 && msg.message == WM_KEYDOWN && GetKeyState(VK_CONTROL.0 as i32) < 0 {
        let shift = GetKeyState(0x10) < 0;
        let which = match (msg.wParam.0 as u8, shift) {
            (b'N', _) => Some(1),
            (b'O', _) => Some(2),
            (b'S', false) => Some(3),
            (b'S', true) => Some(4),
            _ => None,
        };
        if let Some(n) = which {
            let root = GetAncestor(msg.hwnd, GA_ROOT);
            let _ = PostMessageW(Some(root), WM_APP + n, WPARAM(0), LPARAM(0));
            // Swallowed: the text box doesn't type it.
            let m = lp.0 as *mut MSG;
            (*m).message = WM_NULL;
        }
    }
    CallNextHookEx(None, code, wp, lp)
}

/// `cascade.exe --notepad [file]`, or `--notepad --recover <draft>`.
pub fn run(file: Option<String>, recover: Option<String>) {
    super::run(w!("CascadeNotepad"), "Notepad", "Cascade.Notepad", 900, 680, |ctx| {
        let mut n = Notepad {
            edit: HWND::default(),
            font: HFONT::default(),
            brush: unsafe { CreateSolidBrush(COLORREF(super::edit_colours().1)) },
            path: None,
            base: 0,
            named: None,
            dirty: false,
            wrap: true,
            zoom: 0,
            hwnd: ctx.hwnd,
            draft: Keeper::new(drafts::NOTEPAD),
            rec: Recover::new(drafts::NOTEPAD, "note", "notes"),
        };
        n.make_edit();
        if let Some(f) = file.filter(|f| !f.is_empty()) {
            n.open(PathBuf::from(f));
        }
        if let Some(id) = recover {
            n.recover(&id);
            // That one's in hand now: the strip is for any others.
            n.rec = Recover::new(drafts::NOTEPAD, "note", "notes");
            n.place();
        }
        n.title();
        unsafe {
            let tid = windows::Win32::System::Threading::GetCurrentThreadId();
            let _ = SetWindowsHookExW(WH_GETMESSAGE, Some(hook), None, tid);
        }
        let _ = PCWSTR::null();
        Box::new(n)
    });
}

#[cfg(test)]
mod tests {
    use super::first_words;

    #[test]
    fn a_note_is_known_by_its_first_line() {
        assert_eq!(first_words("\r\n  \r\n  Shopping list \r\nmilk"), "Shopping list");
        assert_eq!(first_words(""), "");
        let long = first_words(&"\u{e9}a ".repeat(60));
        assert!(long.ends_with('\u{2026}') && long.chars().count() <= 81);
    }
}
