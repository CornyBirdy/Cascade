//! Packages (`cascade.exe --packages [id]`): every package Cascade knows, as
//! cards to turn on or off, open, set up, update and remove, and a box at
//! the top to install one from a GitHub link or a zip on the PC. The work
//! (downloads, unpacking) runs on a thread; Cascade is told when it's done
//! (`packages::changed`), so Start, Files and background packages follow.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::{style, App, Ctx, Kit, Look};
use crate::gfx::{Align, Color, Fonts, Painter};
use crate::packages::{self, install, Package};
use crate::theme::Depth;

const INSTALL: u32 = 1;
const FROM_FILE: u32 = 2;
const FOLDER: u32 = 3;
/// A card's buttons: `CARD + i * 10 +` one of these.
const CARD: u32 = 100;
const SWITCH: u32 = 0;
const OPEN: u32 = 1;
const SETTINGS: u32 = 2;
const UPDATE: u32 = 3;
const REMOVE: u32 = 4;

const ID_LINK: u16 = 40;
const PAD: f32 = 24.0;
const TOP: f32 = 140.0;
const CARD_H: f32 = 112.0;
const GAP: f32 = 10.0;

/// What a job on the thread came back with.
enum Done {
    Installed(Box<Result<packages::Manifest, String>>),
    Removed(String, Result<(), String>),
    /// Newer versions found: (id, tag).
    Checked(Vec<(String, String)>),
}

struct Packages {
    hwnd: HWND,
    edit: HWND,
    font: HFONT,
    brush: HBRUSH,
    list: Vec<Package>,
    /// Which of `list` are on (read with it: a role's switch is in the config file).
    on: Vec<bool>,
    /// Updates found (id, tag).
    updates: Vec<(String, String)>,
    /// What's being done now ("Installing…"), and how far.
    busy: Option<String>,
    progress: Arc<Mutex<(u64, u64)>>,
    done: Arc<Mutex<Option<Done>>>,
    /// The last thing that happened: (text, went wrong).
    status: Option<(String, bool)>,
    /// Remove was pressed once on this card: press again (within 4 s) to remove.
    confirm: Option<(usize, Instant)>,
    /// The card asked for on the command line, lit for a moment.
    focus: Option<(String, Instant)>,
    scroll: f32,
    checking: bool,
}

impl Packages {
    fn refresh(&mut self) {
        packages::reload();
        self.list = packages::all();
        self.on = self.list.iter().map(|p| p.on()).collect();
    }

    fn run_job(&mut self, label: &str, job: impl FnOnce(&dyn Fn(u64, u64)) -> Done + Send + 'static) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(label.to_string());
        self.status = None;
        *self.progress.lock().unwrap_or_else(|e| e.into_inner()) = (0, 0);
        let (progress, done) = (self.progress.clone(), self.done.clone());
        std::thread::spawn(move || {
            let report = |a: u64, b: u64| *progress.lock().unwrap_or_else(|e| e.into_inner()) = (a, b);
            let r = job(&report);
            *done.lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
        });
    }

    fn check_updates(&mut self) {
        let with_source: Vec<Package> =
            self.list.iter().filter(|p| p.m.source.as_ref().is_some_and(|s| !s.github.is_empty())).cloned().collect();
        if with_source.is_empty() || self.checking {
            return;
        }
        self.checking = true;
        let done = self.done.clone();
        std::thread::spawn(move || {
            let found: Vec<(String, String)> = with_source
                .iter()
                .filter_map(|p| install::check(p).ok().flatten().map(|tag| (p.m.id.clone(), tag)))
                .collect();
            let mut d = done.lock().unwrap_or_else(|e| e.into_inner());
            if d.is_none() {
                *d = Some(Done::Checked(found));
            }
        });
    }

    fn link_text(&self) -> String {
        unsafe {
            let n = GetWindowTextLengthW(self.edit).max(0) as usize;
            let mut buf = vec![0u16; n + 1];
            let got = GetWindowTextW(self.edit, &mut buf) as usize;
            String::from_utf16_lossy(&buf[..got.min(n)])
        }
    }

    fn place(&self) {
        let k = crate::appwin::scale(self.hwnd);
        let mut r = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut r);
            let w = r.right as f32 / k;
            let (x, y, bw, bh) = edit_rect(w);
            let _ = MoveWindow(
                self.edit,
                ((x + 10.0) * k) as i32,
                ((y + 8.0) * k) as i32,
                ((bw - 20.0) * k) as i32,
                ((bh - 16.0) * k) as i32,
                true,
            );
        }
    }

    fn set_font(&mut self) {
        let k = crate::appwin::scale(self.hwnd);
        let old = std::mem::replace(&mut self.font, crate::gfx::edit_font((14.0 * k).round() as i32, 400));
        unsafe {
            SendMessageW(self.edit, WM_SETFONT, Some(WPARAM(self.font.0 as usize)), Some(LPARAM(1)));
            if !old.is_invalid() {
                let _ = DeleteObject(old.into());
            }
        }
    }

    fn card_y(&self, i: usize) -> f32 {
        TOP + 44.0 + i as f32 * (CARD_H + GAP) - self.scroll
    }

    fn content_h(&self) -> f32 {
        44.0 + self.list.len() as f32 * (CARD_H + GAP) + PAD
    }

    fn state_line(&self, p: &Package) -> (String, bool) {
        if !p.fits() {
            return (format!("Needs Cascade build {} or later", p.m.min_cascade), true);
        }
        if !p.bundled() && !p.usable() {
            return (format!("{} is missing: install it again", p.m.entry), true);
        }
        let mut s = if p.bundled() {
            "Part of Cascade".to_string()
        } else if packages::role(&p.m.role).is_some() {
            format!("Installed {}, in place of Cascade's built-in copy", p.m.version)
        } else {
            format!("Installed {}", p.m.version)
        };
        if let Some((_, tag)) = self.updates.iter().find(|(id, _)| *id == p.m.id) {
            s += &format!(" \u{b7} {tag} is out");
        }
        if !p.m.publisher.is_empty() && !p.bundled() {
            s += &format!(" \u{b7} by {}", p.m.publisher);
        }
        (s, false)
    }
}

/// The link box's place: (x, y, w, h).
fn edit_rect(w: f32) -> (f32, f32, f32, f32) {
    (PAD, 78.0, (w - 2.0 * PAD - 260.0).max(160.0), 36.0)
}

/// A switch, as Windows' toggles: a pill, the knob at the end it's set to.
fn switch(p: &Painter, kit: &mut Kit, x: f32, y: f32, on: bool, id: u32) {
    let s = style();
    let (w, h) = (40.0, 20.0);
    let (hot, _) = kit.lit(id);
    if on {
        p.rrect(x, y, w, h, h / 2.0, if hot { crate::theme::lighten(s.accent, 0.08) } else { s.accent });
        p.circle(x + w - h / 2.0, y + h / 2.0, 6.0, s.on_accent);
    } else {
        p.stroke_rrect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, h / 2.0, s.ink(if hot { 0.8 } else { 0.6 }), 1.0);
        p.circle(x + h / 2.0, y + h / 2.0, 5.0, s.ink(0.75));
    }
    kit.hit(x - 4.0, y - 6.0, w + 8.0, h + 12.0, id);
}

fn glyph(p: &Painter, f: &Fonts, g: u32, cx: f32, cy: f32, size: f32, c: Color) {
    if let (Some(font), Some(ch)) = (&f.icons, char::from_u32(g)) {
        p.text(&ch.to_string(), font, cx - size / 2.0, cy - size / 2.0, size, size, Align::Center, c);
    }
}

impl App for Packages {
    fn draw(&mut self, p: &Painter, f: &Fonts, w: f32, h: f32, kit: &mut Kit) {
        let st = style();
        p.text("Packages", &f.title, PAD, 14.0, w - 200.0, 32.0, Align::Left, st.ink(0.95));
        p.text(
            "Optional parts of Cascade, each with its own program. One that's off doesn't run at all.",
            &f.small,
            PAD,
            44.0,
            w - 2.0 * PAD,
            22.0,
            Align::Left,
            st.ink(0.6),
        );
        // The link box (the text box sits on it), Install, From a file, the folder.
        let (ex, ey, ew, eh) = edit_rect(w);
        st.surface(p, ex, ey, ew, eh, st.r(eh, 6.0), Depth::Raised);
        let bx = ex + ew + 8.0;
        let busy = self.busy.is_some();
        kit.button(p, f, bx, ey, 84.0, eh, "Install", None, if busy { Look::Soft } else { Look::Accent }, INSTALL);
        kit.button(p, f, bx + 92.0, ey, 120.0, eh, "From a file\u{2026}", Some(0xE8E5), Look::Soft, FROM_FILE);
        kit.button(p, f, bx + 220.0, ey, 40.0, eh, "", Some(0xE838), Look::Soft, FOLDER);
        // What's happening, or what last happened.
        let line_y = ey + eh + 6.0;
        if let Some(label) = &self.busy {
            let (a, b) = *self.progress.lock().unwrap_or_else(|e| e.into_inner());
            let text = if let Some(pct) = (a * 100).checked_div(b) {
                format!("{label} {pct}%")
            } else if a > 0 {
                format!("{label} {}", crate::appwin::size_text(a))
            } else {
                label.clone()
            };
            p.text(&text, &f.small, PAD, line_y, w - 2.0 * PAD, 20.0, Align::Left, st.accent);
        } else if let Some((text, bad)) = &self.status {
            let c = if *bad {
                if st.dark {
                    Color(1.0, 0.55, 0.5, 1.0)
                } else {
                    Color(0.75, 0.15, 0.1, 1.0)
                }
            } else {
                st.ink(0.7)
            };
            p.text(text, &f.small, PAD, line_y, w - 2.0 * PAD, 20.0, Align::Left, c);
        }
        // The cards.
        let max = (self.content_h() - (h - TOP)).max(0.0);
        self.scroll = self.scroll.clamp(0.0, max);
        p.clip(0.0, TOP, w, h - TOP);
        p.text("Your packages", &f.body, PAD, TOP + 10.0 - self.scroll, w - 2.0 * PAD, 24.0, Align::Left, st.ink(0.85));
        let lit = self.focus.as_ref().filter(|(_, t)| t.elapsed().as_secs_f32() < 2.5).map(|(id, _)| id.clone());
        let list = self.list.clone();
        for (i, pk) in list.iter().enumerate() {
            let y = self.card_y(i);
            if y > h || y + CARD_H < TOP {
                continue;
            }
            let (x, cw) = (PAD, w - 2.0 * PAD);
            st.surface(p, x, y, cw, CARD_H, st.r(CARD_H, 8.0), Depth::Raised);
            if lit.as_deref() == Some(pk.m.id.as_str()) {
                p.stroke_rrect(x + 1.0, y + 1.0, cw - 2.0, CARD_H - 2.0, st.r(CARD_H, 8.0), st.accent, 2.0);
            }
            let on = self.on.get(i).copied().unwrap_or(false);
            // Its glyph on a soft disc.
            p.circle(x + 40.0, y + 40.0, 22.0, st.wash(0.08));
            glyph(p, f, pk.glyph(), x + 40.0, y + 40.0, 22.0, if on { st.accent } else { st.ink(0.6) });
            let tx = x + 76.0;
            let tw = cw - 76.0 - 90.0;
            p.text(&pk.m.name, &f.body, tx, y + 14.0, tw, 22.0, Align::Left, st.ink(0.95));
            p.text(&pk.m.description, &f.small, tx, y + 36.0, tw, 20.0, Align::Left, st.ink(0.65));
            let (state, bad) = self.state_line(pk);
            p.text(
                &state,
                &f.small,
                tx,
                y + 56.0,
                tw,
                20.0,
                Align::Left,
                if bad { Color(0.95, 0.6, 0.2, 1.0) } else { st.ink(0.5) },
            );
            let base = CARD + i as u32 * 10;
            switch(p, kit, x + cw - 64.0, y + 18.0, on, base + SWITCH);
            // The buttons along the bottom right.
            let by = y + CARD_H - 38.0;
            let mut bx = x + cw - 14.0;
            let mut button = |kit: &mut Kit, label: &str, look: Look, id: u32| {
                let bw = p.measure(label, &f.body) + 28.0;
                bx -= bw;
                kit.button(p, f, bx, by, bw, 28.0, label, None, look, id);
                bx -= 6.0;
            };
            if !pk.bundled() {
                let sure = self.confirm.is_some_and(|(c, t)| c == i && t.elapsed().as_secs() < 4);
                button(
                    kit,
                    if sure { "Remove it?" } else { "Remove" },
                    if sure { Look::Danger } else { Look::Soft },
                    base + REMOVE,
                );
            }
            if self.updates.iter().any(|(id, _)| *id == pk.m.id) {
                button(kit, "Update", Look::Accent, base + UPDATE);
            }
            if !pk.m.settings.is_empty() && on {
                button(kit, "Settings", Look::Soft, base + SETTINGS);
            }
            if !pk.m.start.is_empty() && on && pk.usable() {
                button(kit, "Open", Look::Soft, base + OPEN);
            }
        }
        p.unclip();
    }

    fn press(&mut self, id: u32, ctx: &Ctx) {
        match id {
            INSTALL => {
                let link = self.link_text();
                if link.trim().is_empty() {
                    self.status =
                        Some(("Paste a GitHub repo (owner/repo) or a link to a package's zip first.".into(), true));
                } else {
                    self.run_job("Installing\u{2026}", move |progress| {
                        Done::Installed(Box::new(install::from_link(&link, progress)))
                    });
                }
            }
            FROM_FILE => {
                if let Some(zip) = super::pick_file("Install a package", &[("Cascade packages (*.zip)", "*.zip")]) {
                    self.run_job("Installing\u{2026}", move |_| Done::Installed(Box::new(install::from_zip(&zip))));
                }
            }
            FOLDER => {
                let _ = std::fs::create_dir_all(packages::dir());
                crate::appwin::launch(&["--files", &packages::dir().to_string_lossy()]);
            }
            x if x >= CARD => {
                let (i, what) = (((x - CARD) / 10) as usize, (x - CARD) % 10);
                let Some(pk) = self.list.get(i).cloned() else { return };
                match what {
                    SWITCH => {
                        let on = self.on.get(i).copied().unwrap_or(false);
                        packages::set_on(&pk, !on);
                        packages::changed();
                        self.refresh();
                        self.status = Some((format!("{} is {}.", pk.m.name, if on { "off" } else { "on" }), false));
                    }
                    OPEN => packages::open_entry(&pk.m.id, 0),
                    SETTINGS => {
                        pk.run(&pk.m.settings);
                    }
                    UPDATE => {
                        let p2 = pk.clone();
                        self.run_job(&format!("Updating {}\u{2026}", pk.m.name), move |progress| {
                            Done::Installed(Box::new(install::update(&p2, progress)))
                        });
                    }
                    REMOVE => {
                        if self.confirm.is_some_and(|(c, t)| c == i && t.elapsed().as_secs() < 4) {
                            self.confirm = None;
                            let (p2, name) = (pk.clone(), pk.m.name.clone());
                            self.run_job(&format!("Removing {name}\u{2026}"), move |_| {
                                Done::Removed(name, install::remove(&p2))
                            });
                        } else {
                            self.confirm = Some((i, Instant::now()));
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        ctx.redraw();
    }

    fn tick_ms(&self) -> u32 {
        if self.busy.is_some() || self.checking {
            100
        } else if self.confirm.is_some() || self.focus.is_some() {
            500
        } else {
            0
        }
    }

    fn tick(&mut self, _: &Ctx) -> bool {
        if self.confirm.is_some_and(|(_, t)| t.elapsed().as_secs() >= 4) {
            self.confirm = None;
        }
        if self.focus.as_ref().is_some_and(|(_, t)| t.elapsed().as_secs_f32() >= 2.5) {
            self.focus = None;
        }
        let done = self.done.lock().unwrap_or_else(|e| e.into_inner()).take();
        match done {
            Some(Done::Installed(r)) => {
                self.busy = None;
                self.status = Some(match *r {
                    Ok(m) => {
                        self.updates.retain(|(id, _)| *id != m.id);
                        unsafe {
                            let _ = SetWindowTextW(self.edit, PCWSTR::null());
                        }
                        self.focus = Some((m.id.clone(), Instant::now()));
                        (format!("{} {} is installed.", m.name, m.version), false)
                    }
                    Err(e) => (e, true),
                });
                packages::changed();
                self.refresh();
            }
            Some(Done::Removed(name, r)) => {
                self.busy = None;
                self.status = Some(match r {
                    Ok(()) => (format!("{name} is removed."), false),
                    Err(e) => (e, true),
                });
                packages::changed();
                self.refresh();
            }
            Some(Done::Checked(found)) => {
                self.checking = false;
                self.updates = found;
            }
            None => {}
        }
        true
    }

    fn wheel(&mut self, delta: i32, _: &Ctx) -> bool {
        self.scroll = (self.scroll - delta as f32 / 120.0 * 60.0).max(0.0);
        true
    }

    fn size(&mut self, _: &Ctx) {
        self.place();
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
            let _ = InvalidateRect(Some(self.edit), None, true);
        }
    }

    fn closing(&mut self, _: &Ctx) -> bool {
        // A job still running finishes on its own; Cascade is told either way.
        true
    }
}

/// `cascade.exe --packages [id]`.
pub fn run(focus: Option<String>) {
    super::run(w!("CascadePackages"), "Packages", "Cascade.Packages", 820, 760, |ctx| {
        let edit = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("EDIT"),
                PCWSTR::null(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(0x0080), // ES_AUTOHSCROLL
                0,
                0,
                10,
                10,
                Some(ctx.hwnd),
                Some(HMENU(ID_LINK as usize as *mut _)),
                Some(crate::appwin::instance()),
                None,
            )
            .unwrap_or_default()
        };
        crate::editbox::adopt(edit);
        let cue = HSTRING::from("A GitHub repo (owner/repo) or a link to a package's zip");
        unsafe {
            // EM_SETCUEBANNER: the hint while it's empty.
            SendMessageW(edit, 0x1501, Some(WPARAM(1)), Some(LPARAM(cue.as_ptr() as isize)));
            let theme = if style().dark { w!("DarkMode_Explorer") } else { w!("Explorer") };
            let _ = windows::Win32::UI::Controls::SetWindowTheme(edit, theme, PCWSTR::null());
        }
        let list = packages::all();
        let mut app = Packages {
            hwnd: ctx.hwnd,
            edit,
            font: HFONT::default(),
            brush: unsafe { CreateSolidBrush(COLORREF(super::edit_colours().1)) },
            scroll: 0.0,
            focus: focus.filter(|f| list.iter().any(|p| p.m.id == *f)).map(|f| (f, Instant::now())),
            on: list.iter().map(|p| p.on()).collect(),
            list,
            updates: Vec::new(),
            busy: None,
            progress: Arc::new(Mutex::new((0, 0))),
            done: Arc::new(Mutex::new(None)),
            status: None,
            confirm: None,
            checking: false,
        };
        if let Some((id, _)) = &app.focus {
            if let Some(i) = app.list.iter().position(|p| p.m.id == *id) {
                app.scroll = (app.card_y(i) - TOP - 44.0).max(0.0);
            }
        }
        app.set_font();
        app.place();
        app.check_updates();
        Box::new(app)
    });
}
