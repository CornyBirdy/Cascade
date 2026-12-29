//! Clock (`cascade.exe --clock`): Focus (the notch's focus timer, with a
//! daily goal), timers, alarms, a stopwatch with laps and the World clock
//! (a day and night map, Compare, any city Windows knows), laid out as
//! Windows 11's Clock with a side bar of pages, cards that reflow to the
//! window, pages that scroll, and sheets for adding and editing.
//!
//! What it shows lives in clock.json (see `clockdata`), which Cascade itself
//! watches and rings (see `clockhost`): alarms and timers ring, and the
//! stopwatch runs on, with Clock closed. Only when Cascade isn't running
//! does Clock ring them itself.
//!
//! A timer or the stopwatch can go into a small window that stays on top
//! (the mini window) or fill the screen (F11).

mod hero;
mod pages;
mod sheet;

use std::time::{Duration, Instant, SystemTime};

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::DirectWrite::IDWriteTextFormat;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, VK_DOWN, VK_ESCAPE, VK_F11, VK_SHIFT,
    VK_SPACE, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use super::{style, App, Ctx, Kit, Look, Mouse, FRAME};
use crate::clockdata::{self, Data, Focus};
use crate::gfx::{Align, Color, Fonts, Painter};
use crate::spring::Spring;
use crate::theme::Depth;

use sheet::Sheet;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Page {
    Focus,
    Timer,
    Alarm,
    Stopwatch,
    World,
    Settings,
}

/// The side bar's pages: (page, name, Fluent glyph).
const PAGES: [(Page, &str, u32); 5] = [
    (Page::Focus, "Focus", 0xE82F),
    (Page::Timer, "Timer", 0xE121),
    (Page::Alarm, "Alarm", 0xEA8F),
    (Page::Stopwatch, "Stopwatch", 0xE916),
    (Page::World, "World clock", 0xE909),
];

fn page_index(p: Page) -> usize {
    PAGES.iter().position(|(x, ..)| *x == p).unwrap_or(PAGES.len())
}

/// What the mini window and full screen show.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Hero {
    Timer(u64),
    Stopwatch,
    Focus,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    Normal,
    /// The small window on top.
    Mini(Hero),
    /// The whole screen.
    Full(Hero),
}

/// Fonts Clock draws at sizes the shared set hasn't got.
struct Type {
    /// A page's title.
    title: IDWriteTextFormat,
    /// A card's big time (an alarm, a place).
    time: IDWriteTextFormat,
    /// A timer's countdown, the Focus ring's time.
    count: IDWriteTextFormat,
    /// The stopwatch (and full screen's time).
    huge: IDWriteTextFormat,
    /// Headings in a page.
    head: IDWriteTextFormat,
}

// Button ids.
const NAV: u32 = 100;
const NAV_SETTINGS: u32 = 120;
const ADD: u32 = 200;
const MINI: u32 = 201;
const FULL: u32 = 202;
const COPY: u32 = 203;
const RESTORE: u32 = 204;
const W_TOGGLE: u32 = 300;
const W_LAP: u32 = 301;
const W_RESET: u32 = 302;
const NOW: u32 = 400;
const F_TOGGLE: u32 = 500;
const F_RESET: u32 = 501;
const F_SKIP: u32 = 502;
const F_GOAL: u32 = 510;
const S_FORMAT: u32 = 600;
const S_RING: u32 = 610;
const S_QUIET: u32 = 620;
const S_WAKE: u32 = 621;
const S_NOTCH: u32 = 622;
const S_OVER: u32 = 623;
const S_FACE: u32 = 630;
const S_ALARM_SOUND: u32 = 640;
const S_TIMER_SOUND: u32 = 641;
const R_SNOOZE: u32 = 900;
const R_DISMISS: u32 = 901;
/// A whole card (to edit it) or the add tile.
const BLOCK: u32 = 990;
const T_PLAY: u32 = 1000;
const T_RESET: u32 = 2000;
const T_DEL: u32 = 3000;
const T_EDIT: u32 = 4000;
const T_MORE: u32 = 5000;
const T_MINI: u32 = 6000;
const QUICK: u32 = 7000;
const A_CARD: u32 = 8000;
const A_SWITCH: u32 = 9000;
const P_DEL: u32 = 10000;
const P_UP: u32 = 11000;
const P_DOWN: u32 = 12000;
/// Sheet controls (see `sheet`).
const SH: u32 = 20000;

/// The quick timer chips (minutes).
const QUICK_MINUTES: [u32; 6] = [1, 3, 5, 10, 15, 30];

struct Clock {
    hwnd: HWND,
    page: Page,
    mode: Mode,
    data: Data,
    stamp: Option<SystemTime>,
    looked: Instant,
    focus: Option<Focus>,
    focus_stamp: Option<SystemTime>,
    focus_days: Vec<(String, u32)>,
    /// World clock places, with Windows' time zones looked up (rebuilt when
    /// the list changes).
    places: Vec<crate::worldclock::Clock>,
    places_for: Vec<String>,
    fonts: Option<Type>,
    last: Instant,
    /// The page coming in (0 to 1).
    enter: Spring,
    /// The side bar's accent bar (its top, in pixels).
    nav: Spring,
    /// Each page's scroll, and how far it can go (from the last frame).
    scroll: [Spring; 6],
    scroll_max: f32,
    /// The scroll bar shows a moment after a scroll.
    bar: Spring,
    /// The page's body: where it's drawn (buttons outside take no clicks).
    body: (f32, f32),
    /// A sheet (add or edit) over the page, and how far it's come in.
    sheet: Option<Sheet>,
    sheet_k: Spring,
    /// Alarm switches, sliding (by alarm id).
    switches: Vec<(u64, Spring)>,
    /// Compare: how far from now (ms) the World clock shows, and the slider
    /// being dragged (its track: x, width).
    compare: i64,
    slide: Option<(f32, f32)>,
    slider: (f32, f32, f32),
    mouse: (f32, f32),
    /// Where a sheet's time parts were drawn, for the wheel.
    segs: Vec<(f32, f32, f32, f32, usize)>,
    caret: Instant,
    /// Laps were just copied (for a moment's "Copied").
    copied: Option<Instant>,
    /// Ringing ourselves, Cascade not running.
    alone: bool,
    alone_checked: Instant,
    sound: crate::clockhost::Sound,
    sounding: Option<(bool, u64)>,
    /// A sound being tried in a sheet.
    preview: crate::clockhost::Sound,
    previewing: Option<String>,
    /// The window as it was before the mini window or full screen.
    placement: WINDOWPLACEMENT,
    style_before: u32,
}

impl Clock {
    fn new(hwnd: HWND) -> Self {
        let data = clockdata::load();
        let mut c = Self {
            hwnd,
            page: Page::Timer,
            mode: Mode::Normal,
            data,
            stamp: clockdata::stamp(),
            looked: Instant::now(),
            focus: clockdata::read_focus(),
            focus_stamp: std::fs::metadata(clockdata::focus_path()).and_then(|m| m.modified()).ok(),
            focus_days: clockdata::focus_days(),
            places: Vec::new(),
            places_for: Vec::new(),
            fonts: None,
            last: Instant::now(),
            enter: Spring::new(1.0, 260.0, 30.0),
            nav: Spring::new(0.0, 520.0, 40.0).pixels(),
            scroll: [Spring::new(0.0, 420.0, 40.0).pixels(); 6],
            scroll_max: 0.0,
            bar: Spring::new(0.0, 120.0, 22.0),
            body: (0.0, 0.0),
            sheet: None,
            sheet_k: Spring::new(0.0, 520.0, 42.0),
            switches: Vec::new(),
            compare: 0,
            slide: None,
            slider: (0.0, 0.0, 0.0),
            mouse: (0.0, 0.0),
            segs: Vec::new(),
            caret: Instant::now(),
            copied: None,
            alone: false,
            alone_checked: Instant::now() - Duration::from_secs(60),
            sound: Default::default(),
            sounding: None,
            preview: Default::default(),
            previewing: None,
            placement: WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() },
            style_before: 0,
        };
        // Something ringing: straight to it.
        if let Some(r) = c.data.ringing.last() {
            c.page = if r.alarm { Page::Alarm } else { Page::Timer };
        }
        c.nav.snap(Self::nav_y(page_index(c.page)));
        c.sync_places();
        c
    }

    fn h24(&self) -> bool {
        clockdata::h24(&self.data.settings)
    }

    fn fonts(&mut self, p: &Painter) {
        if self.fonts.is_some() {
            return;
        }
        let f = |size: f32, bold: bool| p.font(size, bold);
        if let (Some(title), Some(time), Some(count), Some(huge), Some(head)) =
            (f(28.0, true), f(30.0, true), f(34.0, true), f(64.0, true), f(17.0, true))
        {
            self.fonts = Some(Type { title, time, count, huge, head });
        }
    }

    /// Changes clock.json (read afresh first, so another process's edit
    /// isn't lost) and tells Cascade.
    fn change<R>(&mut self, f: impl FnOnce(&mut Data) -> R) -> R {
        let (d, r) = clockdata::update(f);
        self.data = d;
        self.stamp = clockdata::stamp();
        self.sync_places();
        clockdata::poke();
        r
    }

    /// Picks up another process's edit (Cascade ringing, the panel's timer).
    fn reload(&mut self) -> bool {
        let s = clockdata::stamp();
        let mut changed = false;
        if s != self.stamp {
            self.stamp = s;
            self.data = clockdata::load();
            self.sync_places();
            changed = true;
        }
        if self.page == Page::Focus || matches!(self.mode, Mode::Mini(Hero::Focus) | Mode::Full(Hero::Focus)) {
            let fs = std::fs::metadata(clockdata::focus_path()).and_then(|m| m.modified()).ok();
            if fs != self.focus_stamp {
                self.focus_stamp = fs;
                self.focus = clockdata::read_focus();
                self.focus_days = clockdata::focus_days();
                changed = true;
            }
        }
        changed
    }

    fn sync_places(&mut self) {
        if self.places_for != self.data.places {
            self.places_for = self.data.places.clone();
            self.places = crate::worldclock::clocks(&self.data.places.join(","), 64);
        }
    }

    fn go(&mut self, page: Page) {
        if page == self.page {
            return;
        }
        self.page = page;
        self.enter.snap(0.0);
        self.enter.set(1.0);
        self.nav.set(Self::nav_y(page_index(page)));
        if page == Page::Focus {
            self.focus = clockdata::read_focus();
            self.focus_days = clockdata::focus_days();
        }
    }

    /// The top of side bar item `i` (the Settings item below the rest).
    fn nav_y(i: usize) -> f32 {
        12.0 + i as f32 * 44.0
    }

    fn scroll_by(&mut self, dy: f32) {
        let s = &mut self.scroll[self.page as usize];
        let t = (s.target + dy).clamp(0.0, self.scroll_max.max(0.0));
        s.set(t);
        self.bar.snap(1.0);
        self.bar.set(0.0);
    }

    fn scrolled(&self) -> f32 {
        self.scroll[self.page as usize].value
    }

    /// Whether something moves (a spring, the stopwatch on show, a slider).
    fn moving(&self) -> bool {
        let springs = !self.enter.settled()
            || !self.nav.settled()
            || !self.scroll[self.page as usize].settled()
            || !self.sheet_k.settled()
            || self.bar.value > 0.01
            || self.switches.iter().any(|(_, s)| !s.settled());
        let watch = self.data.watch.since.is_some()
            && match self.mode {
                Mode::Normal => self.page == Page::Stopwatch && self.sheet.is_none(),
                Mode::Mini(h) | Mode::Full(h) => h == Hero::Stopwatch,
            };
        springs || watch || self.slide.is_some()
    }

    fn step(&mut self, dt: f32) {
        self.enter.step(dt);
        self.nav.step(dt);
        for s in &mut self.scroll {
            s.step(dt);
        }
        self.bar.step(dt);
        self.sheet_k.step(dt);
        for (_, s) in &mut self.switches {
            s.step(dt);
        }
        // A sheet that's gone out of sight goes.
        if self.sheet_k.target == 0.0 && self.sheet_k.value < 0.02 && self.sheet.as_ref().is_some_and(|s| s.closing) {
            self.sheet = None;
        }
    }

    fn switch_pos(&mut self, id: u64, on: bool) -> f32 {
        let want = if on { 1.0 } else { 0.0 };
        match self.switches.iter_mut().find(|(i, _)| *i == id) {
            Some((_, s)) => {
                s.set(want);
                s.value
            }
            None => {
                self.switches.push((id, Spring::new(want, 500.0, 36.0)));
                want
            }
        }
    }

    // ------------------------------------------------- ringing alone --

    /// Cascade isn't running: Clock watches and rings while it's open.
    fn ring_alone(&mut self) {
        if self.alone_checked.elapsed() >= Duration::from_secs(5) {
            self.alone_checked = Instant::now();
            let was = self.alone;
            self.alone = crate::helper::main_window().is_none();
            if was && !self.alone {
                self.sound.stop();
                self.sounding = None;
            }
        }
        if !self.alone {
            return;
        }
        let now = clockdata::now_ms();
        let local = clockdata::Local::now();
        let mut probe = self.data.clone();
        if !probe.due(now, local).is_empty() || !probe.expire(now).is_empty() {
            let (d, rang) = clockdata::update(|d| {
                d.expire(now);
                d.due(now, local)
            });
            self.data = d;
            self.stamp = clockdata::stamp();
            if let Some(r) = rang.last() {
                self.go(if r.alarm { Page::Alarm } else { Page::Timer });
                unsafe {
                    let _ = windows::Win32::UI::WindowsAndMessaging::FlashWindow(self.hwnd, true);
                }
            }
        }
        let newest = self.data.ringing.last().cloned();
        match newest {
            Some(r) if self.sounding != Some((r.alarm, r.id)) => {
                let name = self.data.ring_sound(&r);
                self.sound.play(&name, true);
                self.sounding = Some((r.alarm, r.id));
            }
            None if self.sounding.is_some() => {
                self.sound.stop();
                self.sounding = None;
            }
            _ => {}
        }
    }

    // ------------------------------------------------------ actions --

    fn now() -> i64 {
        clockdata::now_ms()
    }

    fn timer_id(&self, i: usize) -> Option<u64> {
        self.data.timers.get(i).map(|t| t.id)
    }

    fn act_timer(&mut self, i: usize, f: impl FnOnce(&mut Data, u64, i64)) {
        let Some(id) = self.timer_id(i) else { return };
        let now = Self::now();
        self.change(|d| f(d, id, now));
    }

    fn copy_laps(&mut self) {
        let w = &self.data.watch;
        if w.laps.is_empty() {
            return;
        }
        let mut text = String::from("Lap\tLap time\tTotal\r\n");
        for (i, (split, total)) in w.splits().iter().zip(&w.laps).enumerate() {
            text.push_str(&format!(
                "{}\t{}\t{}\r\n",
                i + 1,
                clockdata::hms(*split, true),
                clockdata::hms(*total, true)
            ));
        }
        crate::shell::copy_text(&text);
        self.copied = Some(Instant::now());
    }

    /// Into the mini window (small, on top) or full screen, or back.
    fn set_mode(&mut self, mode: Mode) {
        use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
        if mode == self.mode {
            return;
        }
        let hwnd = self.hwnd;
        unsafe {
            if self.mode == Mode::Normal {
                let _ = GetWindowPlacement(hwnd, &mut self.placement);
                self.style_before = GetWindowLongW(hwnd, GWL_STYLE) as u32;
            }
            let k = crate::appwin::scale(hwnd);
            match mode {
                Mode::Normal => {
                    SetWindowLongW(hwnd, GWL_STYLE, self.style_before as i32);
                    let _ = SetWindowPlacement(hwnd, &self.placement);
                    let _ = SetWindowPos(
                        hwnd,
                        Some(HWND_NOTOPMOST),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_FRAMECHANGED,
                    );
                }
                Mode::Mini(_) => {
                    let mut r = windows::Win32::Foundation::RECT::default();
                    let _ = GetWindowRect(hwnd, &mut r);
                    let (w, h) = ((340.0 * k) as i32, (200.0 * k) as i32);
                    let style = (self.style_before & !WS_OVERLAPPEDWINDOW.0) | WS_POPUP.0 | WS_THICKFRAME.0;
                    SetWindowLongW(hwnd, GWL_STYLE, style as i32);
                    // Rounded as Windows 11's own small windows are.
                    let round = windows::Win32::Graphics::Dwm::DWMWCP_ROUND;
                    let _ = windows::Win32::Graphics::Dwm::DwmSetWindowAttribute(
                        hwnd,
                        windows::Win32::Graphics::Dwm::DWMWA_WINDOW_CORNER_PREFERENCE,
                        &round as *const _ as *const _,
                        4,
                    );
                    let _ = SetWindowPos(
                        hwnd,
                        Some(HWND_TOPMOST),
                        r.right - w,
                        r.top,
                        w,
                        h,
                        SWP_FRAMECHANGED | SWP_SHOWWINDOW,
                    );
                }
                Mode::Full(_) => {
                    let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
                    let _ = GetMonitorInfoW(mon, &mut mi);
                    let style = self.style_before & !WS_OVERLAPPEDWINDOW.0;
                    SetWindowLongW(hwnd, GWL_STYLE, style as i32);
                    let r = mi.rcMonitor;
                    let _ = SetWindowPos(
                        hwnd,
                        Some(HWND_TOP),
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        SWP_FRAMECHANGED,
                    );
                }
            }
        }
        self.mode = mode;
        crate::appwin::redraw(hwnd);
    }

    /// What full screen (F11) shows from the page you're on.
    fn hero_here(&self) -> Option<Hero> {
        match self.page {
            Page::Stopwatch => Some(Hero::Stopwatch),
            Page::Focus => Some(Hero::Focus),
            Page::Timer => {
                let now = Self::now();
                self.data.front_timer(now).or(self.data.timers.first()).map(|t| Hero::Timer(t.id))
            }
            _ => None,
        }
    }

    /// Space: start or stop what's in front.
    fn space(&mut self) {
        let hero = match self.mode {
            Mode::Mini(h) | Mode::Full(h) => Some(h),
            Mode::Normal => self.hero_here(),
        };
        let now = Self::now();
        match hero {
            Some(Hero::Stopwatch) => {
                self.change(|d| d.watch.toggle(now));
            }
            Some(Hero::Timer(id)) => {
                self.change(|d| {
                    if d.timer(id).is_some_and(|t| t.done_at.is_some()) {
                        d.snooze(false, id, now);
                    } else if let Some(t) = d.timer_mut(id) {
                        t.toggle(now);
                    }
                });
            }
            Some(Hero::Focus) => {
                clockdata::focus(clockdata::POKE_FOCUS_TOGGLE);
            }
            None => {}
        }
    }

    // ------------------------------------------------------ drawing --

    fn draw_rail(&self, p: &Painter, f: &Fonts, h: f32, rail: f32, kit: &mut Kit) {
        let st = style();
        p.rrect(0.0, 0.0, rail, h, 0.0, st.sunken);
        let slim = rail < 100.0;
        let item = |p: &Painter, kit: &mut Kit, y: f32, name: &str, glyph: u32, on: bool, id: u32| {
            let r = st.r(40.0, 6.0);
            let (hot, down) = kit.lit(id);
            let wash = if on {
                0.07
            } else if down {
                0.04
            } else if hot {
                0.05
            } else {
                0.0
            };
            if wash > 0.0 {
                p.rrect(6.0, y, rail - 12.0, 40.0, r, st.wash(wash));
            }
            let c = if on { st.accent } else { st.ink(0.86) };
            let gx = if slim { rail / 2.0 } else { 30.0 };
            p.glyph_at(glyph, gx, y + 20.0, 16.0, c);
            if !slim {
                p.text(name, &f.body, 54.0, y, rail - 62.0, 40.0, Align::Left, st.ink(if on { 0.97 } else { 0.8 }));
            }
            kit.hit(6.0, y, rail - 12.0, 40.0, id);
        };
        for (i, (pg, name, glyph)) in PAGES.iter().enumerate() {
            item(p, kit, Self::nav_y(i), name, *glyph, self.page == *pg, NAV + i as u32);
        }
        let sy = h - 52.0;
        item(p, kit, sy, "Settings", 0xE713, self.page == Page::Settings, NAV_SETTINGS);
        // The accent bar slides to the page.
        let by = if self.page == Page::Settings && self.nav.settled() { sy } else { self.nav.value };
        p.rrect(6.0, by + 12.0, 3.0, 16.0, 1.5, st.accent);
    }

    /// A page's title and the buttons beside it.
    fn draw_header(&self, p: &Painter, f: &Fonts, x: f32, w: f32, title: &str, kit: &mut Kit) {
        let st = style();
        let Some(t) = &self.fonts else { return };
        p.text(title, &t.title, x, 18.0, w * 0.6, 44.0, Align::Left, st.ink(0.97));
        let mut bx = x + w;
        let mut button = |kit: &mut Kit, label: &str, icon: u32, look: Look, id: u32| {
            let bw = if label.is_empty() { 36.0 } else { p.measure(label, &f.body) + 50.0 };
            bx -= bw;
            kit.button(p, f, bx, 22.0, bw, 36.0, label, Some(icon), look, id);
            bx -= 8.0;
        };
        match self.page {
            Page::Timer => {
                button(kit, "Add timer", 0xE710, Look::Accent, ADD);
                if self.hero_here().is_some() {
                    button(kit, "", 0xE740, Look::Plain, FULL);
                }
            }
            Page::Alarm => button(kit, "Add alarm", 0xE710, Look::Accent, ADD),
            Page::World => button(kit, "Add a place", 0xE710, Look::Accent, ADD),
            Page::Stopwatch => {
                button(kit, "", 0xE740, Look::Plain, FULL);
                button(kit, "", 0xE8A7, Look::Plain, MINI);
                if !self.data.watch.laps.is_empty() {
                    let copied = self.copied.is_some_and(|t| t.elapsed() < Duration::from_secs(2));
                    button(kit, if copied { "Copied" } else { "Copy laps" }, 0xE8C8, Look::Plain, COPY);
                }
            }
            Page::Focus => {
                button(kit, "", 0xE740, Look::Plain, FULL);
                button(kit, "", 0xE8A7, Look::Plain, MINI);
            }
            Page::Settings => {}
        }
    }

    /// What's ringing, over the bottom of the page: Snooze (or Restart) and Dismiss.
    fn draw_ring_bar(&self, p: &Painter, f: &Fonts, x: f32, w: f32, h: f32, kit: &mut Kit) {
        let Some(r) = self.data.ringing.last() else { return };
        let st = style();
        let (bw, bh) = ((w - 48.0).min(560.0), 64.0);
        let (bx, by) = (x + (w - bw) / 2.0, h - bh - 20.0);
        st.surface(p, bx, by, bw, bh, st.r(bh, 14.0), Depth::Overlay);
        p.rrect(bx, by, bw, bh, st.r(bh, 14.0), st.accent.alpha(0.12));
        let t = (clockdata::now_ms() - r.since).max(0) as f32 / 1000.0;
        let pulse = 0.6 + 0.4 * (t * std::f32::consts::TAU * 0.8).cos().abs();
        p.glyph_at(if r.alarm { 0xEA8F } else { 0xE121 }, bx + 30.0, by + bh / 2.0, 20.0, st.accent.alpha(pulse));
        let title = self.data.ring_title(r, self.h24());
        p.text(&title, &f.title, bx + 54.0, by, bw - 54.0 - 210.0, bh, Align::Left, st.ink(0.96));
        let first = if r.alarm { "Snooze" } else { "Restart" };
        kit.button(p, f, bx + bw - 204.0, by + 14.0, 92.0, 36.0, first, None, Look::Soft, R_SNOOZE);
        kit.button(p, f, bx + bw - 104.0, by + 14.0, 90.0, 36.0, "Dismiss", None, Look::Accent, R_DISMISS);
        if self.alone {
            p.text(
                "Cascade isn't running, so Clock rings while it's open",
                &f.small,
                bx,
                by - 22.0,
                bw,
                18.0,
                Align::Center,
                st.ink(0.5),
            );
        }
    }

    fn draw_scrollbar(&self, p: &Painter, x: f32, top: f32, h: f32) {
        if self.scroll_max <= 1.0 {
            return;
        }
        let a = self.bar.value.max(if self.scroll[self.page as usize].settled() { 0.0 } else { 1.0 });
        if a < 0.02 {
            return;
        }
        let view = h - top;
        let len = (view * view / (view + self.scroll_max)).max(28.0);
        let y = top + (view - len) * (self.scrolled() / self.scroll_max).clamp(0.0, 1.0);
        p.rrect(x - 6.0, y + 4.0, 3.0, len - 8.0, 1.5, style().ink(0.35 * a));
    }
}

impl App for Clock {
    fn draw(&mut self, p: &Painter, f: &Fonts, w: f32, h: f32, kit: &mut Kit) {
        self.fonts(p);
        let st = style();
        self.segs.clear();
        if let Mode::Mini(hero) | Mode::Full(hero) = self.mode {
            let mini = matches!(self.mode, Mode::Mini(_));
            self.draw_hero(p, f, w, h, hero, mini, kit);
            return;
        }
        let rail = if w < 720.0 { 64.0 } else { 220.0 };
        let sheet_open = self.sheet.is_some();
        kit.quiet(sheet_open);
        self.draw_rail(p, f, h, rail, kit);
        st.content(p, rail, 0.0, w - rail, h);
        let pad = if w - rail < 560.0 { 20.0 } else { 36.0 };
        let (x, cw) = (rail + pad, w - rail - 2.0 * pad);
        let title = match self.page {
            Page::Settings => "Settings",
            pg => PAGES[page_index(pg)].1,
        };
        let top = 76.0;
        self.body = (top, h);
        // The body: scrolled, clipped under the header, coming in.
        let k = self.enter.value.clamp(0.0, 1.0);
        let lift = (1.0 - k) * 18.0;
        let y0 = top + 4.0 - self.scrolled() + lift;
        p.clip(rail, top, w - rail, h - top);
        let mut content = 0.0;
        p.faded(k, rail, top, w - rail, h - top, || {
            content = match self.page {
                Page::Timer => self.draw_timers(p, f, x, y0, cw, kit),
                Page::Alarm => self.draw_alarms(p, f, x, y0, cw, kit),
                Page::Stopwatch => self.draw_stopwatch(p, f, x, y0, cw, h - top, kit),
                Page::World => self.draw_world(p, f, x, y0, cw, kit),
                Page::Focus => self.draw_focus(p, f, x, y0, cw, kit),
                Page::Settings => self.draw_settings(p, f, x, y0, cw, kit),
            };
        });
        p.unclip();
        kit.quiet(sheet_open);
        self.scroll_max = (content + 40.0 + if self.data.ringing.is_empty() { 0.0 } else { 90.0 } - (h - top)).max(0.0);
        let s = &mut self.scroll[self.page as usize];
        if s.target > self.scroll_max {
            s.set(self.scroll_max);
        }
        // The header sits over what scrolls under it.
        if self.scrolled() > 2.0 {
            p.line(rail, top, w, top, st.line(), p.px(1.0));
        }
        self.draw_header(p, f, x, cw, title, kit);
        self.draw_scrollbar(p, w, top, h);
        self.draw_ring_bar(p, f, rail, w - rail, h, kit);
        kit.quiet(false);
        if self.sheet.is_some() {
            self.draw_sheet(p, f, w, h, kit);
        }
    }

    fn press(&mut self, id: u32, ctx: &Ctx) {
        if id >= SH {
            self.sheet_press(id - SH);
            ctx.redraw();
            return;
        }
        let now = Self::now();
        match id {
            x if (NAV..NAV + PAGES.len() as u32).contains(&x) => self.go(PAGES[(x - NAV) as usize].0),
            NAV_SETTINGS => {
                self.go(Page::Settings);
                self.nav.set(ctx.size().1 - 52.0);
            }
            ADD => self.add(),
            BLOCK => {}
            MINI => {
                if let Some(h) = self.hero_here() {
                    self.set_mode(Mode::Mini(h));
                }
            }
            FULL => match self.mode {
                Mode::Full(_) => self.set_mode(Mode::Normal),
                Mode::Mini(h) => self.set_mode(Mode::Full(h)),
                Mode::Normal => {
                    if let Some(h) = self.hero_here() {
                        self.set_mode(Mode::Full(h));
                    }
                }
            },
            RESTORE => self.set_mode(Mode::Normal),
            COPY => self.copy_laps(),
            W_TOGGLE => {
                self.change(|d| d.watch.toggle(now));
            }
            W_LAP => {
                self.change(|d| d.watch.lap(now));
            }
            W_RESET => {
                self.change(|d| d.watch.reset());
            }
            NOW => self.compare = 0,
            F_TOGGLE => {
                clockdata::focus(clockdata::POKE_FOCUS_TOGGLE);
            }
            F_RESET => {
                clockdata::focus(clockdata::POKE_FOCUS_RESET);
            }
            F_SKIP => {
                clockdata::focus(clockdata::POKE_FOCUS_SKIP);
            }
            x if (F_GOAL..F_GOAL + 6).contains(&x) => {
                let goal = [0, 30, 60, 120, 180, 240][(x - F_GOAL) as usize];
                self.change(|d| d.settings.focus_goal = goal);
            }
            x if (S_FORMAT..S_FORMAT + 3).contains(&x) => {
                let v = [None, Some(false), Some(true)][(x - S_FORMAT) as usize];
                self.change(|d| d.settings.clock24 = v);
            }
            x if (S_RING..S_RING + 5).contains(&x) => {
                let m = [1, 5, 10, 20, 30][(x - S_RING) as usize];
                self.change(|d| d.settings.ring_minutes = m);
            }
            S_QUIET => {
                self.change(|d| d.settings.ring_in_quiet = !d.settings.ring_in_quiet);
            }
            S_WAKE => {
                self.change(|d| d.settings.wake = !d.settings.wake);
            }
            S_NOTCH => {
                self.change(|d| d.settings.notch = !d.settings.notch);
            }
            S_OVER => {
                self.change(|d| d.settings.overtime = !d.settings.overtime);
            }
            x if (S_FACE..S_FACE + 2).contains(&x) => {
                let analog = x == S_FACE + 1;
                self.change(|d| d.settings.analog = analog);
            }
            S_ALARM_SOUND => self.open_sheet(Sheet::sounds(sheet::SoundFor::Alarms, &self.data.settings.alarm_sound)),
            S_TIMER_SOUND => self.open_sheet(Sheet::sounds(sheet::SoundFor::Timers, &self.data.settings.timer_sound)),
            R_SNOOZE | R_DISMISS => {
                if let Some(r) = self.data.ringing.last().cloned() {
                    self.change(|d| {
                        if id == R_SNOOZE {
                            d.snooze(r.alarm, r.id, now);
                        } else {
                            d.dismiss(r.alarm, r.id);
                        }
                    });
                }
            }
            x if (QUICK..QUICK + QUICK_MINUTES.len() as u32).contains(&x) => {
                let mins = QUICK_MINUTES[(x - QUICK) as usize];
                self.change(|d| {
                    let mut t = clockdata::Timer::new("", mins as u64 * 60_000);
                    t.quick = true;
                    t.start(now);
                    d.timers.push(t);
                });
            }
            x if (T_PLAY..T_PLAY + 1000).contains(&x) => self.act_timer((x - T_PLAY) as usize, |d, id, now| {
                if d.timer(id).is_some_and(|t| t.done_at.is_some()) {
                    d.snooze(false, id, now);
                } else if let Some(t) = d.timer_mut(id) {
                    t.toggle(now);
                }
            }),
            x if (T_RESET..T_RESET + 1000).contains(&x) => {
                self.act_timer((x - T_RESET) as usize, |d, id, _| {
                    d.ringing.retain(|r| r.alarm || r.id != id);
                    if let Some(t) = d.timer_mut(id) {
                        t.reset();
                    }
                })
            }
            x if (T_DEL..T_DEL + 1000).contains(&x) => self.act_timer((x - T_DEL) as usize, |d, id, _| {
                d.ringing.retain(|r| r.alarm || r.id != id);
                d.timers.retain(|t| t.id != id);
            }),
            x if (T_MORE..T_MORE + 1000).contains(&x) => self.act_timer((x - T_MORE) as usize, |d, id, now| {
                d.ringing.retain(|r| r.alarm || r.id != id);
                if let Some(t) = d.timer_mut(id) {
                    t.add_minute(now);
                }
            }),
            x if (T_EDIT..T_EDIT + 1000).contains(&x) => {
                if let Some(t) = self.data.timers.get((x - T_EDIT) as usize) {
                    self.open_sheet(Sheet::timer(Some(t)));
                }
            }
            x if (T_MINI..T_MINI + 1000).contains(&x) => {
                if let Some(id) = self.timer_id((x - T_MINI) as usize) {
                    self.set_mode(Mode::Mini(Hero::Timer(id)));
                }
            }
            x if (A_CARD..A_CARD + 1000).contains(&x) => {
                if let Some(a) = self.data.alarms.get((x - A_CARD) as usize) {
                    self.open_sheet(Sheet::alarm(Some(a)));
                }
            }
            x if (A_SWITCH..A_SWITCH + 1000).contains(&x) => {
                let i = (x - A_SWITCH) as usize;
                self.change(|d| {
                    if let Some(a) = d.alarms.get_mut(i) {
                        a.on = !a.on;
                        a.snoozed_until = None;
                    }
                });
            }
            x if (P_DEL..P_DEL + 1000).contains(&x) => {
                let i = (x - P_DEL) as usize;
                self.change(|d| {
                    if i < d.places.len() {
                        d.places.remove(i);
                    }
                });
            }
            x if (P_UP..P_UP + 1000).contains(&x) => {
                let i = (x - P_UP) as usize;
                self.change(|d| {
                    if i > 0 && i < d.places.len() {
                        d.places.swap(i, i - 1);
                    }
                });
            }
            x if (P_DOWN..P_DOWN + 1000).contains(&x) => {
                let i = (x - P_DOWN) as usize;
                self.change(|d| {
                    if i + 1 < d.places.len() {
                        d.places.swap(i, i + 1);
                    }
                });
            }
            _ => {}
        }
        ctx.redraw();
    }

    fn key(&mut self, vk: u16, ctx: &Ctx) -> bool {
        let ctrl = unsafe { GetKeyState(0x11) } < 0;
        let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
        if self.sheet.as_ref().is_some_and(|s| !s.closing) {
            return self.sheet_key(vk, shift);
        }
        match vk {
            v if v == VK_F11.0 => {
                self.press(FULL, ctx);
                true
            }
            v if v == VK_ESCAPE.0 && self.mode != Mode::Normal => {
                self.set_mode(Mode::Normal);
                true
            }
            v if v == VK_SPACE.0 => {
                self.space();
                true
            }
            0x4C /* L */ if self.page == Page::Stopwatch || self.mode != Mode::Normal => {
                let now = Self::now();
                self.change(|d| d.watch.lap(now));
                true
            }
            0x52 /* R */ if self.page == Page::Stopwatch && !ctrl => {
                self.change(|d| d.watch.reset());
                true
            }
            0x43 /* C */ if ctrl && self.page == Page::Stopwatch => {
                self.copy_laps();
                true
            }
            0x4E /* N */ if ctrl => {
                self.add();
                true
            }
            v if ctrl && (0x31..=0x35).contains(&v) => {
                self.go(PAGES[(v - 0x31) as usize].0);
                true
            }
            v if v == VK_DOWN.0 => {
                self.scroll_by(60.0);
                true
            }
            v if v == VK_UP.0 => {
                self.scroll_by(-60.0);
                true
            }
            _ => false,
        }
    }

    fn char(&mut self, c: char, _ctx: &Ctx) -> bool {
        match &mut self.sheet {
            Some(s) if !s.closing => s.typed(c),
            _ => false,
        }
    }

    fn tick_ms(&self) -> u32 {
        if self.moving() {
            return FRAME;
        }
        let on_show = |page: Page, hero: fn(&Hero) -> bool| match self.mode {
            Mode::Normal => self.page == page,
            Mode::Mini(h) | Mode::Full(h) => hero(&h),
        };
        let timers = self.data.timers.iter().any(|t| t.running() || t.done_at.is_some());
        let focus = self.focus.as_ref().is_some_and(|f| f.ends_at.is_some());
        if (timers && on_show(Page::Timer, |h| matches!(h, Hero::Timer(_))))
            || (focus && on_show(Page::Focus, |h| *h == Hero::Focus))
            || !self.data.ringing.is_empty()
        {
            100
        } else if self.sheet.is_some() {
            // The caret's blink.
            250
        } else {
            500
        }
    }

    fn tick(&mut self, _ctx: &Ctx) -> bool {
        let dt = self.last.elapsed().as_secs_f32().min(0.05);
        self.last = Instant::now();
        self.step(dt);
        if self.looked.elapsed() >= Duration::from_millis(200) {
            self.looked = Instant::now();
            self.reload();
            self.ring_alone();
        }
        true
    }

    fn moved(&self, w: f32, h: f32) -> Option<(f32, f32, f32, f32)> {
        // The stopwatch running on its own: only its time changes.
        let springs_still = self.enter.settled()
            && self.nav.settled()
            && self.scroll[self.page as usize].settled()
            && self.sheet_k.settled()
            && self.bar.value <= 0.01
            && self.slide.is_none()
            && self.sheet.is_none()
            && self.data.ringing.is_empty();
        if springs_still && self.mode == Mode::Normal && self.page == Page::Stopwatch && self.data.watch.since.is_some()
        {
            let rail = if w < 720.0 { 64.0 } else { 220.0 };
            return Some((rail, 76.0, w - rail, (h - 76.0).min(400.0)));
        }
        None
    }

    fn mouse(&mut self, ev: Mouse, x: f32, y: f32, ctx: &Ctx) -> bool {
        self.mouse = (x, y);
        match ev {
            Mouse::Down => {
                if matches!(self.mode, Mode::Mini(_)) {
                    // The mini window moves with a drag anywhere off its buttons.
                    unsafe {
                        let _ = ReleaseCapture();
                        let _ = SendMessageW(ctx.hwnd, WM_NCLBUTTONDOWN, Some(WPARAM(HTCAPTION as usize)), Some(LPARAM(0)));
                    }
                    return false;
                }
                let (sx, sy, sw) = self.slider;
                if self.page == Page::World && sw > 0.0 && x >= sx - 10.0 && x <= sx + sw + 10.0 && (y - sy).abs() < 16.0
                {
                    self.slide = Some((sx, sw));
                    self.slide_to(x);
                    return true;
                }
                false
            }
            Mouse::Move => {
                if self.slide.is_some() {
                    self.slide_to(x);
                    return true;
                }
                false
            }
            Mouse::Up => self.slide.take().is_some(),
            Mouse::RightDown => false,
        }
    }

    fn wheel(&mut self, delta: i32, _ctx: &Ctx) -> bool {
        if self.sheet.is_some() {
            let (mx, my) = self.mouse;
            if let Some(&(.., seg)) =
                self.segs.iter().find(|(x, y, w, h, _)| mx >= *x && mx < x + w && my >= *y && my < y + h)
            {
                if let Some(s) = &mut self.sheet {
                    s.nudge(seg, if delta > 0 { 1 } else { -1 });
                }
                return true;
            }
            return false;
        }
        if self.mode != Mode::Normal {
            return false;
        }
        self.scroll_by(-delta as f32 / 120.0 * 72.0);
        true
    }

    fn closing(&mut self, _ctx: &Ctx) -> bool {
        self.preview.stop();
        true
    }
}

impl Clock {
    /// Compare's slider, dragged to `x`: up to 12 hours either way, in
    /// quarter hours.
    fn slide_to(&mut self, x: f32) {
        let Some((sx, sw)) = self.slide else { return };
        let t = ((x - sx) / sw).clamp(0.0, 1.0) * 2.0 - 1.0;
        let mins = (t * 12.0 * 60.0 / 15.0).round() * 15.0;
        self.compare = mins as i64 * 60_000;
    }

    /// The page's add button (and Ctrl+N).
    fn add(&mut self) {
        match self.page {
            Page::Timer => self.open_sheet(Sheet::timer(None)),
            Page::Alarm => self.open_sheet(Sheet::alarm(None)),
            Page::World => self.open_sheet(Sheet::place()),
            _ => {}
        }
    }
}

/// `cascade.exe --clock`.
pub fn run() {
    super::run(w!("CascadeClock"), "Clock", "Cascade.Clock", 1040, 720, |ctx| Box::new(Clock::new(ctx.hwnd)));
}

/// A switch as Windows 11 draws one, `pos` 0 (off) to 1 (on), at (x, y).
fn switch(p: &Painter, x: f32, y: f32, pos: f32) {
    let st = style();
    let (w, h) = (40.0, 20.0);
    let on = pos > 0.5;
    let fill = Color(
        st.accent.0 * pos + (1.0 - pos) * st.wash(0.0).0,
        st.accent.1 * pos + (1.0 - pos) * st.wash(0.0).1,
        st.accent.2 * pos + (1.0 - pos) * st.wash(0.0).2,
        pos,
    );
    p.rrect(x, y, w, h, h / 2.0, fill);
    if pos < 0.99 {
        p.stroke_rrect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, h / 2.0 - 0.5, st.ink(0.6 * (1.0 - pos)), 1.0);
    }
    let kx = x + 10.0 + pos * 20.0;
    p.circle(kx, y + h / 2.0, if on { 7.0 } else { 6.0 }, if on { st.on_accent } else { st.ink(0.8) });
}

/// A short time of day as Clock shows it: ("7:05", "AM") on a 12-hour
/// clock, ("07:05", "") on a 24-hour one.
fn time_parts(hour: u8, minute: u8, h24: bool) -> (String, &'static str) {
    if h24 {
        (format!("{hour:02}:{minute:02}"), "")
    } else {
        let (h, ampm) = clockdata::h12(hour);
        (format!("{h}:{minute:02}"), ampm)
    }
}
