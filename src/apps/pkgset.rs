//! A package's settings, drawn by Cascade from its manifest's `options`
//! (`cascade.exe --package-setup <id>`): a sign-in token, the things it
//! follows, a switch or two. So a package that only shows widgets needs no
//! window of its own, and every package's settings look alike.
//!
//! Values are kept by Cascade (see `packages::options`): secrets encrypted
//! to your Windows account and never shown again, only replaced or
//! removed. Each change is saved at once and the running package is handed
//! its options again (`packages::options_changed`).

use windows::core::{w, HSTRING};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::{style, App, Ctx, Kit, Look};
use crate::gfx::{Align, Color, Fonts, Painter};
use crate::packages::{self, options, Opt, Package};
use crate::theme::Depth;

const TOP: f32 = 86.0;
const PAD: f32 = 24.0;
const GAP: f32 = 8.0;
const FIELD_H: f32 = 34.0;
const FOOT: f32 = 64.0;
const EDIT_ID: usize = 2000;
const EN_KILLFOCUS: u16 = 0x0200;
const EM_SETCUEBANNER: u32 = 0x1501;

/// Button ids: a row's parts (its link, its switch, a choice from 1, a
/// secret's Remove), and Done.
const ROW_ID: u32 = 100;
const PARTS: u32 = 32;
const LINK: u32 = 0;
const SWITCH: u32 = 1;
const FORGET: u32 = 30;
const DONE: u32 = 1;

struct Edit {
    hwnd: HWND,
    row: usize,
    loaded: String,
    at: Option<RECT>,
}

struct Setup {
    hwnd: HWND,
    pkg: Package,
    /// The plain options' values (secrets are never read back).
    vals: Vec<String>,
    edits: Vec<Edit>,
    /// Where each text row's field was drawn this frame.
    fields: Vec<(usize, (f32, f32, f32, f32))>,
    font: HFONT,
    brush: HBRUSH,
    /// What last went wrong saving.
    problem: Option<String>,
    /// How far the options are scrolled (more of them than the window holds),
    /// and the most they can be.
    scroll: f32,
    scroll_max: f32,
}

fn text_of(h: HWND) -> String {
    unsafe {
        let n = GetWindowTextLengthW(h).max(0) as usize;
        let mut buf = vec![0u16; n + 1];
        let got = GetWindowTextW(h, &mut buf).max(0) as usize;
        String::from_utf16_lossy(&buf[..got.min(n)])
    }
}

fn is_text(o: &Opt) -> bool {
    !matches!(o.kind.as_str(), "toggle" | "choice")
}

/// A row's height: its label and line, then a field or the choices under them.
fn row_h(p: Option<&Painter>, f: Option<&Fonts>, o: &Opt, w: f32) -> f32 {
    let desc = match (p, f) {
        (Some(p), Some(f)) if !o.description.is_empty() => {
            p.wrap_height(&o.description, &f.small, w - 2.0 * 18.0 - 140.0)
        }
        // Before anything is drawn (the window's size): about 55 characters a line.
        _ if !o.description.is_empty() => (o.description.chars().count() as f32 / 55.0).ceil() * 16.0,
        _ => 0.0,
    };
    let head = 16.0 + 20.0 + desc + 12.0;
    match o.kind.as_str() {
        "toggle" => head.max(64.0),
        _ => head + FIELD_H + 16.0,
    }
}

impl Setup {
    fn set(&mut self, i: usize, value: &str) {
        let o = self.pkg.m.options[i].clone();
        match options::set(&self.pkg.m.id, &o, value) {
            Ok(()) => {
                self.problem = None;
                if !o.secret() {
                    self.vals[i] = value.to_string();
                }
                packages::options_changed();
            }
            Err(e) => self.problem = Some(format!("Couldn't save {}: {e}", o.label)),
        }
    }

    fn make_edits(&mut self) {
        for (i, o) in self.pkg.m.options.iter().enumerate() {
            if !is_text(o) {
                continue;
            }
            let loaded = if o.secret() { String::new() } else { self.vals[i].clone() };
            let mut style = WS_CHILD | WS_TABSTOP | WINDOW_STYLE(0x80); // ES_AUTOHSCROLL
            if o.secret() {
                style |= WINDOW_STYLE(0x20); // ES_PASSWORD
            }
            let Ok(h) = (unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("EDIT"),
                    &HSTRING::from(loaded.as_str()),
                    style,
                    0,
                    0,
                    0,
                    0,
                    Some(self.hwnd),
                    Some(HMENU((EDIT_ID + i) as *mut _)),
                    Some(crate::appwin::instance()),
                    None,
                )
            }) else {
                continue;
            };
            unsafe {
                SendMessageW(h, WM_SETFONT, Some(WPARAM(self.font.0 as usize)), Some(LPARAM(1)));
            }
            crate::editbox::adopt(h);
            self.edits.push(Edit { hwnd: h, row: i, loaded, at: None });
            self.cue(i);
        }
    }

    /// A secret's box says whether one is saved (it's never shown).
    fn cue(&self, i: usize) {
        let o = &self.pkg.m.options[i];
        let Some(e) = self.edits.iter().find(|e| e.row == i) else { return };
        let cue = if o.secret() && options::is_set(&self.pkg.m.id, o) {
            "Saved. Type a new one to replace it."
        } else if o.secret() {
            "Paste it here"
        } else {
            ""
        };
        let wide: Vec<u16> = cue.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            SendMessageW(e.hwnd, EM_SETCUEBANNER, Some(WPARAM(1)), Some(LPARAM(wide.as_ptr() as isize)));
        }
    }

    /// Puts each box inside the field its row drew.
    fn place_edits(&mut self) {
        let k = crate::appwin::scale(self.hwnd);
        for e in &mut self.edits {
            let want = self.fields.iter().find(|(r, _)| *r == e.row).map(|&(_, (x, y, w, h))| {
                let inner = (20.0 * k).round() as i32;
                let top = ((y + h / 2.0) * k).round() as i32 - inner / 2;
                RECT {
                    left: ((x + 10.0) * k).round() as i32,
                    top,
                    right: ((x + w - 10.0) * k).round() as i32,
                    bottom: top + inner,
                }
            });
            if want == e.at {
                continue;
            }
            unsafe {
                match want {
                    Some(r) => {
                        let _ = SetWindowPos(
                            e.hwnd,
                            None,
                            r.left,
                            r.top,
                            r.right - r.left,
                            r.bottom - r.top,
                            SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                        );
                    }
                    None => {
                        let _ = ShowWindow(e.hwnd, SW_HIDE);
                    }
                }
            }
            e.at = want;
        }
    }

    fn commit(&mut self, h: HWND) {
        let Some(e) = self.edits.iter().find(|e| e.hwnd == h) else { return };
        let (row, loaded) = (e.row, e.loaded.clone());
        let text = text_of(h).trim().to_string();
        let secret = self.pkg.m.options[row].secret();
        // An empty secret box keeps what's saved (Remove takes it away).
        if text == loaded.trim() || (secret && text.is_empty()) {
            return;
        }
        self.set(row, &text);
        if secret {
            unsafe {
                let _ = SetWindowTextW(h, &HSTRING::new());
            }
            self.cue(row);
        } else if let Some(e) = self.edits.iter_mut().find(|e| e.hwnd == h) {
            e.loaded = text;
        }
    }

    fn commit_all(&mut self) {
        let boxes: Vec<HWND> = self.edits.iter().map(|e| e.hwnd).collect();
        for h in boxes {
            self.commit(h);
        }
    }
}

impl App for Setup {
    fn draw(&mut self, p: &Painter, f: &Fonts, w: f32, h: f32, kit: &mut Kit) {
        let st = style();
        let m = self.pkg.m.clone();
        // The package: its glyph, name and what it does.
        p.glyph_at(self.pkg.glyph(), PAD + 16.0, 36.0, 24.0, st.ink(0.85));
        p.text(
            &format!("{} settings", m.name),
            &f.title,
            PAD + 44.0,
            18.0,
            w - PAD * 2.0 - 44.0,
            24.0,
            Align::Left,
            st.ink(0.95),
        );
        if !m.description.is_empty() {
            p.text(&m.description, &f.small, PAD + 44.0, 42.0, w - PAD * 2.0 - 44.0, 18.0, Align::Left, st.ink(0.6));
        }
        let cw = w - 2.0 * PAD;
        st.sheet(p, PAD - 8.0, TOP - 12.0, cw + 16.0, h - TOP - FOOT + 12.0);
        self.fields.clear();
        // The options scroll inside the sheet when there are more than fit,
        // clipped to it so none runs under the footer.
        let heights: Vec<f32> = m.options.iter().map(|o| row_h(Some(p), Some(f), o, cw)).collect();
        let content: f32 = heights.iter().map(|rh| rh + GAP).sum::<f32>() + 4.0;
        let (view_top, view_bottom) = (TOP - 12.0, h - FOOT);
        self.scroll_max = (content - (view_bottom - TOP)).max(0.0);
        self.scroll = self.scroll.clamp(0.0, self.scroll_max);
        p.clip(PAD - 8.0, view_top, cw + 16.0, view_bottom - view_top);
        let mut y = TOP - self.scroll;
        for (i, o) in m.options.iter().enumerate() {
            let rh = heights[i];
            if y + rh < view_top || y > view_bottom {
                y += rh + GAP;
                continue;
            }
            st.surface(p, PAD, y, cw, rh, st.r(rh, 8.0), Depth::Raised);
            let id = ROW_ID + i as u32 * PARTS;
            let (tx, tw) = (PAD + 18.0, cw - 36.0 - 140.0);
            p.text(&o.label, &f.body, tx, y + 14.0, tw, 20.0, Align::Left, st.ink(0.95));
            if !o.description.is_empty() {
                let dh = p.wrap_height(&o.description, &f.small, tw);
                p.text_wrap(&o.description, &f.small, tx, y + 36.0, tw, dh + 2.0, st.ink(0.6));
            }
            let right = PAD + cw - 18.0;
            match o.kind.as_str() {
                "toggle" => {
                    let on = self.vals[i] == "true";
                    let (sx, sy) = (right - 40.0, y + (rh - 20.0) / 2.0);
                    let ss = 40.0;
                    if on {
                        p.rrect(sx, sy, ss, 20.0, 10.0, st.accent);
                    } else {
                        p.stroke_rrect(sx + 0.5, sy + 0.5, ss - 1.0, 19.0, 10.0, st.ink(0.6), 1.0);
                    }
                    let kx = if on { sx + ss - 10.0 } else { sx + 10.0 };
                    p.circle(kx, sy + 10.0, if on { 6.0 } else { 5.0 }, if on { st.on_accent } else { st.ink(0.8) });
                    kit.hit(PAD, y, cw, rh, id + SWITCH);
                }
                "choice" => {
                    let n = o.choices.len().max(1) as f32;
                    let bw = ((cw - 36.0 - (n - 1.0) * 6.0) / n).min(160.0);
                    let by = y + rh - 16.0 - FIELD_H;
                    for (j, [value, label]) in o.choices.iter().enumerate() {
                        let picked = self.vals[i] == *value;
                        let look = if picked { Look::Chosen } else { Look::Soft };
                        let bx = tx + j as f32 * (bw + 6.0);
                        kit.button(p, f, bx, by, bw, FIELD_H, label, None, look, id + 1 + j as u32);
                    }
                }
                _ => {
                    let (fx, fy, fw) = (tx, y + rh - 16.0 - FIELD_H, cw - 36.0);
                    let has = o.secret() && options::is_set(&m.id, o);
                    // A saved secret can be taken away.
                    let fw = if has { fw - 96.0 } else { fw };
                    p.rrect(fx, fy, fw, FIELD_H, st.r(FIELD_H, 6.0), st.field());
                    p.stroke_rrect(fx + 0.5, fy + 0.5, fw - 1.0, FIELD_H - 1.0, st.r(FIELD_H, 6.0), st.line(), 1.0);
                    // Its text box only while the whole field shows (it's a
                    // window of its own, which the clip doesn't cut).
                    if fy >= view_top && fy + FIELD_H <= view_bottom {
                        self.fields.push((i, (fx, fy, fw, FIELD_H)));
                    }
                    if has {
                        kit.button(p, f, fx + fw + 8.0, fy, 88.0, FIELD_H, "Remove", None, Look::Soft, id + FORGET);
                    }
                }
            }
            // Where to get it (a token's page), opened in the browser.
            if !o.link.is_empty() && o.kind != "toggle" {
                kit.button(p, f, right - 132.0, y + 10.0, 132.0, 28.0, "Get one", Some(0xE8A7), Look::Plain, id + LINK);
            }
            y += rh + GAP;
        }
        p.unclip();
        if m.options.is_empty() {
            p.text("Nothing to set up", &f.body, PAD, TOP, cw, 40.0, Align::Center, st.ink(0.5));
        }
        // A row scrolled under the title or the footer takes no clicks there.
        kit.hit(0.0, 0.0, w, view_top, 0);
        kit.hit(0.0, view_bottom, w, h - view_bottom, 0);
        // How far down the list is, when it scrolls.
        if self.scroll_max > 0.0 {
            let track = view_bottom - view_top - 16.0;
            let thumb = (track * (view_bottom - TOP) / content).max(28.0);
            let ty = view_top + 8.0 + (track - thumb) * (self.scroll / self.scroll_max);
            p.rrect(PAD + cw + 2.0, ty, 3.0, thumb, 1.5, st.ink(0.3));
        }
        // What went wrong, and Done.
        let fy = h - FOOT + 14.0;
        if let Some(e) = &self.problem {
            p.text(e, &f.small, PAD, fy, cw - 140.0, 36.0, Align::Left, Color(1.0, 0.5, 0.45, 1.0));
        } else {
            let note = if m.options.iter().any(Opt::secret) {
                "Sign-ins are encrypted to your Windows account and only go to the service they're for."
            } else {
                "Saved as you go."
            };
            p.text(note, &f.small, PAD, fy, cw - 140.0, 36.0, Align::Left, st.ink(0.5));
        }
        kit.button(p, f, w - PAD - 120.0, fy, 120.0, 36.0, "Done", None, Look::Accent, DONE);
        self.place_edits();
    }

    fn press(&mut self, id: u32, ctx: &Ctx) {
        if id == DONE {
            self.commit_all();
            unsafe {
                let _ = PostMessageW(Some(ctx.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            return;
        }
        if id < ROW_ID {
            return;
        }
        let (i, part) = (((id - ROW_ID) / PARTS) as usize, (id - ROW_ID) % PARTS);
        let Some(o) = self.pkg.m.options.get(i).cloned() else { return };
        match (o.kind.as_str(), part) {
            (_, LINK) if packages::cards::safe_link(&o.link) => crate::shell::open(&o.link),
            ("toggle", SWITCH) => {
                let on = self.vals[i] == "true";
                self.set(i, if on { "false" } else { "true" });
            }
            ("choice", n) if n >= 1 => {
                if let Some([value, _]) = o.choices.get(n as usize - 1) {
                    let value = value.clone();
                    self.set(i, &value);
                }
            }
            (_, FORGET) => {
                self.set(i, "");
                self.cue(i);
            }
            _ => {}
        }
        ctx.redraw();
    }

    fn command(&mut self, id: u16, code: u16, ctx: &Ctx) {
        if code == EN_KILLFOCUS && (id as usize) >= EDIT_ID {
            if let Some(h) = self.edits.iter().find(|e| e.row == id as usize - EDIT_ID).map(|e| e.hwnd) {
                self.commit(h);
                ctx.redraw();
            }
        }
    }

    fn wheel(&mut self, delta: i32, _: &Ctx) -> bool {
        if self.scroll_max <= 0.0 {
            return false;
        }
        let was = self.scroll;
        self.scroll = (self.scroll - delta as f32 / 120.0 * 56.0).clamp(0.0, self.scroll_max);
        self.scroll != was
    }

    fn key(&mut self, vk: u16, ctx: &Ctx) -> bool {
        // Enter in a box saves it.
        if vk == 0x0D {
            self.commit_all();
            ctx.redraw();
            return true;
        }
        false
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
            for e in &self.edits {
                let _ = InvalidateRect(Some(e.hwnd), None, true);
            }
        }
    }

    fn closing(&mut self, _: &Ctx) -> bool {
        self.commit_all();
        true
    }
}

/// `cascade.exe --package-setup <id>`.
pub fn run(id: &str) {
    let Some(pkg) = packages::get(id) else { return };
    // Off is as good as uninstalled: its settings are on the Packages page.
    if !pkg.on() {
        packages::open_page(id);
        return;
    }
    let vals = pkg.m.options.iter().map(|o| options::value(id, o)).collect();
    let need: f32 = pkg.m.options.iter().map(|o| row_h(None, None, o, 560.0) + GAP).sum();
    let h = (TOP + need + FOOT + 12.0).clamp(300.0, 820.0) as i32;
    let title = format!("{} settings", pkg.m.name);
    super::run(w!("CascadePackageSetup"), &title, "Cascade.PackageSetup", 620, h, |c| {
        let k = crate::appwin::scale(c.hwnd);
        let mut s = Setup {
            hwnd: c.hwnd,
            pkg,
            vals,
            edits: Vec::new(),
            fields: Vec::new(),
            font: crate::gfx::edit_font((14.0 * k).round() as i32, 400),
            brush: unsafe { CreateSolidBrush(COLORREF(super::edit_colours().1)) },
            problem: None,
            scroll: 0.0,
            scroll_max: 0.0,
        };
        s.make_edits();
        Box::new(s)
    });
}
