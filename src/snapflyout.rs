//! Snap layouts on the maximise button, in shell mode: rest the pointer on a
//! window's maximise button and the layouts drop down under it (halves,
//! thirds, two thirds and one, a wide middle, a half and two quarters,
//! quarters). Click a part of one and the window takes that part of its
//! screen, then Snap Assist offers other windows for the rest.
//!
//! Explorer shows this flyout when it's the shell; with Cascade as the shell
//! nothing does, so Cascade shows its own, following Windows' "Show snap
//! layouts when I hover over a window's maximise button" (and its "Snap
//! windows" switch).
//!
//! No hook watches the mouse. A thread looks at where the pointer is ten
//! times a second (slower once it has rested a while), and only once it has
//! come to rest does it ask the window under it what's there
//! (WM_NCHITTEST): a maximise button says HTMAXBUTTON, as Windows' own
//! flyout needs it to. Programs that draw their own title bar say so too if
//! they support snap layouts (browsers, Cascade's Files), so it works on
//! those as well. Admin windows can't be asked, and are left alone.
//!
//! The layouts pop up as the notch's pop-ups do (see `notchpop`): out of the
//! bottom of the button, in the notch's black or the lip's glass, growing on
//! the notch's springs from the button's width, and shrinking back into it
//! as they go. The watching thread only tells the main window; the flyout is
//! drawn there, where the glass lives.

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::{w, Result};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::backdrop::Backdrop;
use crate::gfx::{Color, Edge, Gfx};
use crate::notchpop::{Anchor, Pop};
use crate::shellmode::{portrait, visible_rect};
use crate::snapdrag::{cell_target, cells, hit_test, part, scale_of, thumb, LAYOUTS};

static RUNNING: AtomicBool = AtomicBool::new(false);
/// Cascade's main window, told when the layouts should come up.
static MAIN: AtomicIsize = AtomicIsize::new(0);
/// The window whose layouts are up (0 for none).
static OPEN_FOR: AtomicIsize = AtomicIsize::new(0);
/// What the watching thread found for the main window to show: the window,
/// and its maximise button (screen pixels). Asking a window where its button
/// ends takes a few round trips to it, so that's done on the watching thread.
static PENDING: Mutex<Option<(isize, RECT)>> = Mutex::new(None);

/// What a maximise button says it is (WM_NCHITTEST).
const HTMAXBUTTON: i32 = 9;
/// How long the pointer rests on the button before the layouts come.
const HOVER: Duration = Duration::from_millis(350);
/// The layouts' pictures: three to a row, at this share of the drag strip's size.
const COLS: usize = 3;
const SHRINK: f32 = 0.8;
const PAD: f32 = 10.0;
/// While it's up: looks at the pointer, the keys and the window.
pub const TIMER_POLL: usize = 1;
/// How often Windows' switch for the flyout is read again (and, while it's
/// off, how long the watcher sleeps between looks).
const RECHECK: Duration = Duration::from_secs(3);

/// Windows' "Show snap layouts when I hover over a window's maximise button".
fn flyout_on() -> bool {
    crate::snapdrag::snapping_on() && crate::snapdrag::advanced_dword("EnableSnapAssistFlyout").is_none_or(|v| v != 0)
}

/// Told to the main window when the layouts should come up (see `take`).
pub fn show_msg() -> u32 {
    static ID: OnceLock<u32> = OnceLock::new();
    *ID.get_or_init(|| unsafe { RegisterWindowMessageW(w!("Cascade.SnapFlyout")) })
}

/// Starts watching for the pointer resting on a maximise button (once, in
/// shell mode), telling `main` when it does.
pub fn start(main: HWND) {
    MAIN.store(main.0 as isize, Ordering::Release);
    if RUNNING.swap(true, Ordering::AcqRel) {
        return;
    }
    crate::named("snap flyout", watch);
}

fn down(vk: i32) -> bool {
    unsafe { GetAsyncKeyState(vk) as u16 & 0x8000 != 0 }
}

fn any_button_down() -> bool {
    [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON].into_iter().any(|vk| down(vk.0 as i32))
}

fn watch() {
    let mut last = POINT { x: i32::MIN, y: i32::MIN };
    let mut since = Instant::now();
    let mut asked = false;
    let mut over: Option<HWND> = None;
    // Windows' switch, read again every few seconds (a registry read each
    // time would be wasted on a pointer that only moves).
    let mut enabled = flyout_on();
    let mut checked = Instant::now();
    loop {
        if checked.elapsed() >= RECHECK {
            enabled = flyout_on();
            checked = Instant::now();
        }
        if !enabled || !crate::shellmode::active() {
            // Switched off: don't watch the pointer or ask other apps' windows
            // anything, only look again now and then whether it came back on.
            (last, asked, over) = (POINT { x: i32::MIN, y: i32::MIN }, false, None);
            std::thread::sleep(RECHECK);
            continue;
        }
        // Ten times a second while the pointer moves; four once it has rested a while.
        let idle = since.elapsed() > Duration::from_secs(5);
        std::thread::sleep(Duration::from_millis(if idle { 250 } else { 100 }));
        let mut p = POINT::default();
        if unsafe { GetCursorPos(&mut p) }.is_err() {
            continue;
        }
        if (p.x - last.x).abs() > 2 || (p.y - last.y).abs() > 2 {
            (last, since, asked, over) = (p, Instant::now(), false, None);
            continue;
        }
        // A click or a drag under way: not a rest.
        if any_button_down() || crate::snapdrag::dragging() {
            (asked, over) = (true, None);
            continue;
        }
        if !asked && since.elapsed() >= Duration::from_millis(150) {
            asked = true;
            over = max_button_at(p);
        }
        if let Some(w) = over.filter(|_| since.elapsed() >= HOVER) {
            over = None;
            let main = MAIN.load(Ordering::Acquire);
            let up = OPEN_FOR.load(Ordering::Acquire) == w.0 as isize;
            if flyout_on() && crate::shellmode::active() && main != 0 && !up {
                let button = button_rect(w, p, scale_of(monitor_of(w)));
                if let Ok(mut g) = PENDING.lock() {
                    *g = Some((w.0 as isize, button));
                }
                unsafe {
                    let _ = PostMessageW(Some(HWND(main as *mut _)), show_msg(), WPARAM(0), LPARAM(0));
                }
                // Not again until the pointer has moved off and come back.
                let _ = unsafe { GetCursorPos(&mut last) };
                since = Instant::now();
            }
        }
    }
}

/// The window and its maximise button to show the layouts under, once
/// `show_msg` has come.
pub fn take() -> Option<(HWND, RECT)> {
    PENDING.lock().ok()?.take().map(|(w, r)| (HWND(w as *mut _), r))
}

/// The screen window `w` is on.
fn monitor_of(w: HWND) -> RECT {
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    let _ = unsafe { GetMonitorInfoW(MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST), &mut mi) };
    mi.rcMonitor
}

/// The window whose maximise button is at `p`, if it's one that can be snapped.
fn max_button_at(p: POINT) -> Option<HWND> {
    unsafe {
        let under = WindowFromPoint(p);
        if under.is_invalid() {
            return None;
        }
        let root = GetAncestor(under, GA_ROOT);
        if root.is_invalid() || !crate::dock::is_app_window(root, GetCurrentProcessId()) {
            return None;
        }
        let style = GetWindowLongW(root, GWL_STYLE) as u32;
        if style & WS_THICKFRAME.0 == 0 || style & WS_MAXIMIZEBOX.0 == 0 || IsHungAppWindow(root).as_bool() {
            return None;
        }
        // The window under the pointer answers first (a title bar of its own
        // may be a child window), then the top-level one.
        let says = |h: HWND| hit_test(h, p) == Some(HTMAXBUTTON);
        (says(under) || (under != root && says(root))).then_some(root)
    }
}

/// The size of a layout's picture in the flyout (layout units).
fn small(tall: bool) -> (f32, f32) {
    let (w, h) = thumb(tall);
    (w * SHRINK, h * SHRINK)
}

/// The flyout's size (layout units).
fn panel(tall: bool) -> (f32, f32) {
    let (tw, th) = small(tall);
    let rows = LAYOUTS.len().div_ceil(COLS);
    (PAD + COLS as f32 * (tw + PAD), PAD + rows as f32 * (th + PAD))
}

/// Part `cell` of layout `l`'s picture in the flyout (layout units).
fn cell_box(l: usize, cell: usize, tall: bool) -> (f32, f32, f32, f32) {
    let (tw, th) = small(tall);
    let (x0, y0) = (PAD + (l % COLS) as f32 * (tw + PAD), PAD + (l / COLS) as f32 * (th + PAD));
    let (cx, cy, cw, ch) = part(l, cell, tall);
    let g = 2.0;
    (x0 + cx * tw + g / 2.0, y0 + cy * th + g / 2.0, cw * tw - g, ch * th - g)
}

/// The layout part at `x`, `y` (layout units in the flyout).
fn cell_at(x: f32, y: f32, tall: bool) -> Option<(usize, usize)> {
    cells().find(|&(l, c)| {
        let (cx, cy, cw, ch) = cell_box(l, c, tall);
        x >= cx - 1.0 && x < cx + cw + 1.0 && y >= cy - 1.0 && y < cy + ch + 1.0
    })
}

/// How far window `w`'s maximise button (the pointer's at `p` on it) goes
/// each way, asking the window: (left, top, right, bottom), screen pixels,
/// each the first pixel off it.
fn button_rect(w: HWND, p: POINT, k: f32) -> RECT {
    let step = (2.0 * k).round().max(1.0) as i32;
    let reach = |dx: i32, dy: i32| {
        let mut q = p;
        for _ in 0..40 {
            q = POINT { x: q.x + dx * step, y: q.y + dy * step };
            if hit_test(w, q) != Some(HTMAXBUTTON) {
                break;
            }
        }
        q
    };
    RECT { left: reach(-1, 0).x, top: reach(0, -1).y, right: reach(1, 0).x, bottom: reach(0, 1).y }
}

/// The snap layouts flyout, on the main window's thread.
pub struct Flyout {
    pub pop: Pop,
    /// The window whose button it's under, where that window was, and its
    /// screen's free area.
    target: HWND,
    was: RECT,
    work: RECT,
    tall: bool,
    /// The maximise button: the pointer may cross from it to the flyout.
    button: RECT,
    k: f32,
    lit: Option<(usize, usize)>,
    pressed: Option<(usize, usize)>,
    glow: Vec<f32>,
    away: Option<Instant>,
    was_down: bool,
}

impl Flyout {
    pub fn new(hwnd: HWND, backdrop: Backdrop) -> Self {
        Self {
            pop: Pop::new(hwnd, backdrop),
            target: HWND::default(),
            was: RECT::default(),
            work: RECT::default(),
            tall: false,
            button: RECT::default(),
            k: 1.0,
            lit: None,
            pressed: None,
            glow: vec![0.0; cells().count()],
            away: None,
            was_down: false,
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.pop.hwnd
    }

    /// Shows the layouts under window `w`'s maximise button, `button`.
    pub fn show(&mut self, w: HWND, button: RECT) {
        if !flyout_on() || !crate::shellmode::active() || unsafe { !IsWindow(Some(w)).as_bool() } {
            return;
        }
        if self.pop.is_open() && self.target == w {
            return;
        }
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !unsafe { GetMonitorInfoW(MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST), &mut mi) }.as_bool() {
            return;
        }
        let m = mi.rcMonitor;
        let k = scale_of(m);
        let tall = portrait(m);
        let size = panel(tall);
        let ph = (size.1 * k).round() as i32;
        let gap = (4.0 * k) as i32;
        // Out of the bottom of the button, centred on it; out of its top if
        // there's no room below.
        let centre = (button.left + button.right) / 2;
        let span = (m.left + gap, m.right - gap);
        let anchor = if button.bottom + ph <= m.bottom - gap {
            Anchor { edge: Edge::Top, centre, line: button.bottom, span, flush: false }
        } else {
            Anchor { edge: Edge::Bottom, centre, line: button.top.max(m.top + ph), span, flush: false }
        };
        let from_w = (button.right - button.left) as f32 / k;
        self.target = w;
        self.was = visible_rect(w);
        self.work = mi.rcWork;
        self.tall = tall;
        self.button = button;
        self.k = k;
        self.lit = None;
        self.pressed = None;
        self.glow.iter_mut().for_each(|g| *g = 0.0);
        self.away = None;
        self.was_down = down(crate::snapdrag::drag_button());
        self.pop.open(anchor, k, size, from_w);
        OPEN_FOR.store(w.0 as isize, Ordering::Release);
        unsafe {
            SetTimer(Some(self.pop.hwnd), TIMER_POLL, 30, None);
        }
    }

    fn close(&mut self) {
        OPEN_FOR.store(0, Ordering::Release);
        self.pressed = None;
        self.pop.close();
        unsafe {
            let _ = KillTimer(Some(self.pop.hwnd), TIMER_POLL);
        }
    }

    fn part_at(&self, p: POINT) -> Option<(usize, usize)> {
        self.pop.to_content(p).and_then(|(x, y)| cell_at(x, y, self.tall))
    }

    /// While it's up: lights the part under the pointer, and puts it away
    /// once the pointer has left it and the button for a moment, on Esc, on
    /// a click elsewhere, or if the window went or moved.
    pub fn on_poll(&mut self) {
        if !self.pop.is_open() {
            unsafe {
                let _ = KillTimer(Some(self.pop.hwnd), TIMER_POLL);
            }
            return;
        }
        let mut p = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut p);
        }
        let k = self.k;
        let inside =
            |r: RECT, by: i32| p.x >= r.left - by && p.x < r.right + by && p.y >= r.top - by && p.y < r.bottom + by;
        let full = self.pop.full_rect();
        // Between the button and the flyout counts as near too.
        let bridge = RECT {
            left: self.button.left.min(full.left),
            top: self.button.top.min(full.top),
            right: self.button.right.max(full.right),
            bottom: self.button.bottom.max(full.bottom),
        };
        let near = inside(full, (8.0 * k) as i32) || inside(self.button, (6.0 * k) as i32) || inside(bridge, 0);
        self.away = if near { None } else { self.away.or(Some(Instant::now())) };
        let mut close = self.away.is_some_and(|t| t.elapsed() > Duration::from_millis(150)) || down(VK_ESCAPE.0 as i32);
        let now_down = down(crate::snapdrag::drag_button());
        close |= now_down && !self.was_down && !inside(full, 0);
        self.was_down = now_down;
        let w = self.target;
        unsafe {
            close |= !IsWindow(Some(w)).as_bool() || IsIconic(w).as_bool() || visible_rect(w) != self.was;
        }
        if close {
            self.close();
            return;
        }
        let lit = self.part_at(p);
        if lit != self.lit {
            self.lit = lit;
            self.pop.dirty = true;
        }
    }

    pub fn on_down(&mut self, x: i32, y: i32) {
        self.pressed = self.pop.client_to_content(x, y).and_then(|(x, y)| cell_at(x, y, self.tall));
    }

    /// A click let go: on the part it was pressed on, the window goes there.
    pub fn on_up(&mut self, x: i32, y: i32) {
        let at = self.pop.client_to_content(x, y).and_then(|(x, y)| cell_at(x, y, self.tall));
        let picked = at.filter(|&c| self.pressed == Some(c) && self.pop.is_open());
        self.pressed = None;
        if let Some((l, c)) = picked {
            let (w, work, tall) = (self.target.0 as isize, self.work, self.tall);
            self.close();
            // The glide and Snap Assist after it wait on their own thread, as
            // they did when the flyout ran there.
            std::thread::spawn(move || snap_into(HWND(w as *mut _), l, c, work, tall));
        }
    }

    fn glowing(&self) -> bool {
        cells().enumerate().any(|(i, cell)| (self.glow[i] - if self.lit == Some(cell) { 1.0 } else { 0.0 }).abs() > 0.0)
    }

    pub fn wants_frame(&self) -> bool {
        self.pop.wants_frame() || (self.pop.visible() && self.glowing())
    }

    /// A step on (`dt` seconds): the pop-up, and the lit part's glow.
    pub fn step(&mut self, dt: f32) -> bool {
        let moving = self.pop.step(dt);
        let follow = if crate::notchpop::animates() { 1.0 - (-dt * 28.0).exp() } else { 1.0 };
        for (i, cell) in cells().enumerate() {
            let want = if self.lit == Some(cell) { 1.0 } else { 0.0 };
            let g = &mut self.glow[i];
            *g += (want - *g) * follow;
            if (want - *g).abs() < 0.01 {
                *g = want;
            }
        }
        moving || self.glowing()
    }

    pub fn render(&mut self, gfx: &mut Gfx) -> Result<()> {
        let tall = self.tall;
        let glow = &self.glow;
        let pressed = self.pressed;
        self.pop.render(gfx, |p, _, alpha| {
            let accent = crate::theme::accent();
            let idle = Color::white(0.16);
            let mix = |g: f32| {
                Color(
                    idle.0 + (accent.0 - idle.0) * g,
                    idle.1 + (accent.1 - idle.1) * g,
                    idle.2 + (accent.2 - idle.2) * g,
                    idle.3 + (accent.3 - idle.3) * g,
                )
            };
            for (i, (l, c)) in cells().enumerate() {
                let (x, y, cw, ch) = cell_box(l, c, tall);
                let col = mix(glow[i]);
                // Pressed, it dims a little, as a button does.
                let col = if pressed == Some((l, c)) { col.alpha(0.75) } else { col };
                p.rrect(x, y, cw, ch, 3.0, col.alpha(alpha));
            }
        })
    }
}

/// Puts window `w` into part `c` of layout `l` on its screen (free area
/// `work`), then offers other windows for the layout's other parts.
fn snap_into(w: HWND, l: usize, c: usize, work: RECT, tall: bool) {
    let to = cell_target(l, c, work, tall);
    unsafe {
        let zoomed = IsZoomed(w).as_bool();
        if zoomed {
            let _ = ShowWindow(w, SW_RESTORE);
        }
        crate::shellmode::remember(w, to);
        // Out of maximised it has moved already: no glide from there.
        if zoomed {
            crate::shellmode::place(w, to);
        } else {
            crate::snapanim::glide(w, to);
        }
        let _ = SetForegroundWindow(w);
    }
    crate::config::log(&format!("snap: layout {l}, part {c} from the maximise button"));
    let rest = (0..LAYOUTS[l].len()).filter(|&i| i != c).map(|i| cell_target(l, i, work, tall)).collect();
    crate::snapassist::offer(w, to, rest);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts_in_the_flyout() {
        for tall in [false, true] {
            let (w, h) = panel(tall);
            // Every part sits inside the flyout and is found under its middle.
            for (l, c) in cells() {
                let (x, y, cw, ch) = cell_box(l, c, tall);
                assert!(x >= 0.0 && y >= 0.0 && x + cw <= w && y + ch <= h, "{l},{c}");
                assert_eq!(cell_at(x + cw / 2.0, y + ch / 2.0, tall), Some((l, c)));
            }
            // The padding between pictures isn't any part.
            assert_eq!(cell_at(PAD / 2.0, PAD / 2.0, tall), None);
        }
    }
}
