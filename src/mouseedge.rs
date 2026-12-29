//! Keeps the pointer's height true when it crosses between screens of
//! different sizes or sharpness (what LittleBigMouse does).
//!
//! Windows lines screens up by pixels, so on a 27" screen next to a 24"
//! one the pointer comes out at a different real-world height after the
//! jump. Here, the real size of each screen is read from the screen itself
//! (or typed in as inches), and as the pointer crosses an edge it is moved to
//! where it would be if the screens were lined up the way they really sit.
//!
//! No hook sees every mouse movement (that would wake Cascade thousands of
//! times a second with a fast mouse). Instead, a thin invisible strip sits
//! along each shared edge. It lets every click through, and Windows only asks
//! it a question when the pointer is inside it, so it costs nothing anywhere
//! else.
//!
//! The same picture of how the screens really sit is used while a window is
//! dragged between them (`layout`, see `dragmatch`), and for one wallpaper
//! across them all (`wallpaper_layout`, see `wallpaper`).

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::{w, BOOL};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_RAW_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetMouseMovePointsEx, GMMP_USE_DISPLAY_POINTS, MOUSEMOVEPOINT};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::config::Config;

/// How deep the strip reaches into a screen, in pixels.
const STRIP: i32 = 24;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Screen {
    pub rect: RECT,
    /// Pixels per millimetre.
    pub ppm_x: f32,
    pub ppm_y: f32,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Align {
    Auto,
    Start,
    Middle,
    End,
}

struct Strip {
    hwnd: HWND,
    src: usize,
    dst: usize,
    /// The pointer crosses a vertical edge (screens side by side), so its
    /// height is what gets corrected. Otherwise its x is.
    side_by_side: bool,
    /// The edge it came through is the destination's left / top one.
    near_start: bool,
    /// Where the strip's depth is measured from (the destination's edge).
    edge: i32,
    align: Align,
}

#[derive(Default)]
struct State {
    screens: Vec<Screen>,
    strips: Vec<Strip>,
    last: Option<(isize, Instant)>,
    paused: bool,
    info: String,
}

thread_local! {
    static EDGE: RefCell<State> = RefCell::new(State::default());
}

unsafe extern "system" fn proc(hwnd: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_NCHITTEST => {
            let x = (lp.0 & 0xFFFF) as i16 as i32;
            let y = ((lp.0 >> 16) & 0xFFFF) as i16 as i32;
            EDGE.with(|e| {
                if let Ok(mut e) = e.try_borrow_mut() {
                    e.hit(hwnd, x, y);
                }
            });
            // HTTRANSPARENT: the click goes to whatever is underneath.
            LRESULT(-1)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        _ => DefWindowProcW(hwnd, m, wp, lp),
    }
}

/// Registers the strips' window class (once, from the UI thread).
pub fn register(instance: HINSTANCE) {
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc),
            hInstance: instance,
            lpszClassName: w!("CascadeEdge"),
            ..Default::default()
        };
        RegisterClassExW(&wc);
    }
}

unsafe extern "system" fn collect(h: HMONITOR, _: HDC, _: *mut RECT, out: LPARAM) -> BOOL {
    (*(out.0 as *mut Vec<HMONITOR>)).push(h);
    true.into()
}

/// Screens left to right, with their real-world density.
fn read_screens(inches: &[f32]) -> Vec<Screen> {
    let mut mons: Vec<HMONITOR> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(collect), LPARAM(&mut mons as *mut _ as isize));
    }
    let mut out: Vec<Screen> = mons
        .into_iter()
        .filter_map(|m| unsafe {
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            if !GetMonitorInfoW(m, &mut mi).as_bool() {
                return None;
            }
            let (mut dx, mut dy) = (96u32, 96u32);
            // The raw density comes from the screen's own size information.
            let known = GetDpiForMonitor(m, MDT_RAW_DPI, &mut dx, &mut dy).is_ok();
            let sane = |v: u32| (40..=600).contains(&v);
            let (dx, dy) = if known && sane(dx) && sane(dy) { (dx as f32, dy as f32) } else { (96.0, 96.0) };
            Some(Screen { rect: mi.rcMonitor, ppm_x: dx / 25.4, ppm_y: dy / 25.4 })
        })
        .collect();
    out.sort_by_key(|s| (s.rect.left, s.rect.top));
    // Typed-in sizes win over what the screens report.
    for (s, &d) in out.iter_mut().zip(inches) {
        let (w, h) = ((s.rect.right - s.rect.left) as f32, (s.rect.bottom - s.rect.top) as f32);
        if d > 4.0 && d < 120.0 && w > 0.0 && h > 0.0 {
            let ppm = w.hypot(h) / d / 25.4;
            s.ppm_x = ppm;
            s.ppm_y = ppm;
        }
    }
    out
}

fn describe(screens: &[Screen]) -> String {
    if screens.len() < 2 {
        return "Only one screen found.".to_string();
    }
    screens
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let (w, h) = ((s.rect.right - s.rect.left) as f32, (s.rect.bottom - s.rect.top) as f32);
            let inches = (w / s.ppm_x).hypot(h / s.ppm_y) / 25.4;
            format!("{}: {}x{}, {:.1} in", i + 1, w as i32, h as i32, inches)
        })
        .collect::<Vec<_>>()
        .join("   ")
}

fn parse_inches(text: &str) -> Vec<f32> {
    text.split(',').map(|t| t.trim().parse::<f32>().unwrap_or(0.0)).collect()
}

impl State {
    fn clear_strips(&mut self) {
        for s in self.strips.drain(..) {
            unsafe {
                let _ = DestroyWindow(s.hwnd);
            }
        }
        self.last = None;
    }

    fn make_strip(
        &mut self,
        rect: RECT,
        src: usize,
        dst: usize,
        side_by_side: bool,
        near_start: bool,
        edge: i32,
        align: Align,
    ) {
        unsafe {
            let Ok(instance) = GetModuleHandleW(None) else { return };
            let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            let Ok(hwnd) = CreateWindowExW(
                ex,
                w!("CascadeEdge"),
                w!(""),
                WS_POPUP,
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                None,
                None,
                Some(instance.into()),
                None,
            ) else {
                return;
            };
            // Almost see-through, but not fully: a fully transparent window
            // isn't asked about the pointer at all.
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 1, LWA_ALPHA);
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            self.strips.push(Strip { hwnd, src, dst, side_by_side, near_start, edge, align });
        }
    }

    fn rebuild(&mut self, cfg: &Config) {
        self.clear_strips();
        self.screens = read_screens(&parse_inches(&cfg.screen_inches));
        self.info = describe(&self.screens);
        let forced = match cfg.mouse_align.as_str() {
            "top" => Align::Start,
            "middle" => Align::Middle,
            "bottom" => Align::End,
            _ => Align::Auto,
        };
        let before = wallpaper_layout();
        if let Ok(mut l) = LAYOUT.lock() {
            *l = (self.screens.len() > 1).then(|| Layout { screens: self.screens.clone(), align: forced });
        }
        DRAGS.store(cfg.drag_match, Ordering::Release);
        WALLPAPER.store(cfg.wallpaper_match, Ordering::Release);
        if wallpaper_layout() != before {
            crate::shellmode::reload_wallpaper();
        }
        if !cfg.mouse_match || self.screens.len() < 2 {
            return;
        }
        let screens = self.screens.clone();
        for (s, a) in screens.iter().enumerate() {
            for (d, b) in screens.iter().enumerate() {
                if s == d {
                    continue;
                }
                let (ar, br) = (a.rect, b.rect);
                let near = |p: i32, q: i32| (p - q).abs() <= 1;
                // Side by side: the pointer leaves `a` through its right edge
                // into `b`'s left one (or the other way round).
                let (top, bottom) = (ar.top.max(br.top), ar.bottom.min(br.bottom));
                if bottom - top > 8 {
                    if near(ar.right, br.left) {
                        let rect = RECT { left: br.left, top, right: br.left + STRIP, bottom };
                        self.make_strip(rect, s, d, true, true, br.left, forced);
                    } else if near(ar.left, br.right) {
                        let rect = RECT { left: br.right - STRIP, top, right: br.right, bottom };
                        self.make_strip(rect, s, d, true, false, br.right - 1, forced);
                    }
                }
                // Stacked.
                let (left, right) = (ar.left.max(br.left), ar.right.min(br.right));
                if right - left > 8 {
                    if near(ar.bottom, br.top) {
                        let rect = RECT { left, top: br.top, right, bottom: br.top + STRIP };
                        self.make_strip(rect, s, d, false, true, br.top, forced);
                    } else if near(ar.top, br.bottom) {
                        let rect = RECT { left, top: br.bottom - STRIP, right, bottom: br.bottom };
                        self.make_strip(rect, s, d, false, false, br.bottom - 1, forced);
                    }
                }
            }
        }
        if self.paused {
            self.show_strips(false);
        }
    }

    fn show_strips(&self, show: bool) {
        for s in &self.strips {
            unsafe {
                let _ = ShowWindow(s.hwnd, if show { SW_SHOWNOACTIVATE } else { SW_HIDE });
            }
        }
    }

    /// The pointer is over one of the strips at (x, y).
    fn hit(&mut self, hwnd: HWND, x: i32, y: i32) {
        let Some(strip) = self.strips.iter().find(|s| s.hwnd == hwnd) else { return };
        let now = Instant::now();
        // The first look after a gap is the pointer arriving from the other
        // screen; later ones are it moving about inside the strip.
        let fresh =
            self.last.is_none_or(|(h, t)| h != hwnd.0 as isize || now.duration_since(t) > Duration::from_millis(120));
        self.last = Some((hwnd.0 as isize, now));
        if !fresh || self.paused {
            return;
        }
        let along = if strip.side_by_side { x } else { y };
        let depth = if strip.near_start { along - strip.edge } else { strip.edge - along };
        // Only a pointer that has just come through the edge, not one that
        // wandered in from the inside of this screen.
        if depth > STRIP / 2 {
            return;
        }
        let (a, b) = (self.screens[strip.src], self.screens[strip.dst]);
        let mut current = if strip.side_by_side { y } else { x };
        match came_from(&recent_moves(x, y), a.rect, b.rect) {
            Came::Inside => return,
            Came::From(p) => {
                // Beyond the end of this screen's edge, Windows brings the
                // pointer in at that end however far beyond it was, so where
                // it was before the jump is what counts.
                let (was, lo, hi) = if strip.side_by_side {
                    (p.y, b.rect.top, b.rect.bottom)
                } else {
                    (p.x, b.rect.left, b.rect.right)
                };
                if was < lo || was >= hi {
                    current = was;
                }
            }
            Came::Unknown => {}
        }
        let target = remap(&a, &b, current, strip.side_by_side, strip.align);
        if (target - current).abs() < 2 {
            return;
        }
        unsafe {
            let _ = if strip.side_by_side { SetCursorPos(x, target) } else { SetCursorPos(target, y) };
        }
    }
}

/// The pointer's latest moves, newest first (where it was, and when in ms),
/// from the one that brought it to (x, y). Windows keeps the last 64.
/// Empty if it can't say.
fn recent_moves(x: i32, y: i32) -> Vec<(POINT, u32)> {
    let mut buf = [MOUSEMOVEPOINT::default(); 64];
    let mut now = POINT::default();
    let _ = unsafe { GetCursorPos(&mut now) };
    // The pointer may have moved on since Windows asked about (x, y).
    for (x, y) in [(x, y), (now.x, now.y)] {
        // Coordinates are 16 bits, left of or above the main screen too.
        let from = MOUSEMOVEPOINT { x: x & 0xFFFF, y: y & 0xFFFF, ..Default::default() };
        let size = std::mem::size_of::<MOUSEMOVEPOINT>() as u32;
        let n = unsafe { GetMouseMovePointsEx(size, &from, &mut buf, GMMP_USE_DISPLAY_POINTS) };
        if n > 0 {
            let signed = |v: i32| v as u16 as i16 as i32;
            return buf[..n as usize].iter().map(|m| (POINT { x: signed(m.x), y: signed(m.y) }, m.time)).collect();
        }
    }
    Vec::new()
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Came {
    /// Over the edge just now; this is the last place it was on the other screen.
    From(POINT),
    /// It was on this screen already (it had only been resting by the edge).
    Inside,
    Unknown,
}

/// How the pointer got onto screen `b` from `a`, from its latest moves
/// (newest first).
fn came_from(moves: &[(POINT, u32)], a: RECT, b: RECT) -> Came {
    let Some(&(_, now)) = moves.first() else { return Came::Unknown };
    match moves.iter().position(|(p, _)| !inside(b, *p)) {
        // The newest isn't on this screen at all: not these moves.
        Some(0) => Came::Unknown,
        Some(i) if inside(a, moves[i].0) => {
            // When it landed here: a while ago means it has been here since.
            if now.wrapping_sub(moves[i - 1].1) > 200 {
                Came::Inside
            } else {
                Came::From(moves[i].0)
            }
        }
        Some(_) => Came::Unknown,
        // Only this screen for as far back as Windows remembers, unless
        // that's no time at all (a very fast mouse).
        None if now.wrapping_sub(moves[moves.len() - 1].1) > 200 => Came::Inside,
        None => Came::Unknown,
    }
}

fn inside(r: RECT, p: POINT) -> bool {
    p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom
}

/// Where `pos` (on screen `a`, along the edge) lands on screen `b`.
fn remap(a: &Screen, b: &Screen, pos: i32, side_by_side: bool, align: Align) -> i32 {
    let (lo, hi) = if side_by_side { (b.rect.top, b.rect.bottom) } else { (b.rect.left, b.rect.right) };
    let out = along(a, b, pos as f32, side_by_side, align);
    (out.round() as i32).clamp(lo, (hi - 1).max(lo))
}

/// `remap`, not kept to the screen: past its ends, where the screen would go on.
fn along(a: &Screen, b: &Screen, pos: f32, side_by_side: bool, align: Align) -> f32 {
    // Along the edge: heights for side-by-side screens, widths for stacked ones.
    let span = |s: &Screen| {
        if side_by_side {
            (s.rect.top, s.rect.bottom, s.ppm_y)
        } else {
            (s.rect.left, s.rect.right, s.ppm_x)
        }
    };
    let (a_lo, a_hi, a_ppm) = span(a);
    let (b_lo, b_hi, b_ppm) = span(b);
    let align = match align {
        Align::Auto => {
            // Read it from how the screens are lined up in Windows' arrangement.
            let tol = 3;
            if (a_lo - b_lo).abs() <= tol {
                Align::Start
            } else if (a_hi - b_hi).abs() <= tol {
                Align::End
            } else {
                Align::Middle
            }
        }
        other => other,
    };
    // Millimetres from the line the screens are lined up on.
    let reference = |lo: i32, hi: i32, ppm: f32| match align {
        Align::Start | Align::Auto => 0.0,
        Align::Middle => (hi - lo) as f32 / ppm / 2.0,
        Align::End => (hi - lo) as f32 / ppm,
    };
    let mm = (pos - a_lo as f32) / a_ppm - reference(a_lo, a_hi, a_ppm);
    b_lo as f32 + (mm + reference(b_lo, b_hi, b_ppm)) * b_ppm
}

/// How the screens really sit, while there's more than one.
static LAYOUT: Mutex<Option<Layout>> = Mutex::new(None);
/// Whether it's used for windows dragged between them (`drag_match`), and
/// for the wallpaper (`wallpaper_match`).
static DRAGS: AtomicBool = AtomicBool::new(false);
static WALLPAPER: AtomicBool = AtomicBool::new(false);

/// How the screens sit, for a window being dragged. None unless that's on.
pub(crate) fn layout() -> Option<Layout> {
    if !DRAGS.load(Ordering::Acquire) {
        return None;
    }
    LAYOUT.lock().ok().and_then(|l| l.clone())
}

/// How the screens sit, for the wallpaper. None unless that's on.
pub(crate) fn wallpaper_layout() -> Option<Layout> {
    if !WALLPAPER.load(Ordering::Acquire) {
        return None;
    }
    LAYOUT.lock().ok().and_then(|l| l.clone())
}

#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Layout {
    pub screens: Vec<Screen>,
    pub align: Align,
}

/// Which edge of one screen another sits against.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Side {
    Left,
    Top,
    Right,
    Bottom,
}

impl Layout {
    /// The screen the pointer at `p` is on.
    pub fn at(&self, p: POINT) -> Option<usize> {
        self.screens.iter().position(|s| inside(s.rect, p))
    }

    /// The edge of screen `a` that screen `b` sits against, if it does.
    fn side(&self, a: usize, b: usize) -> Option<Side> {
        if a == b {
            return None;
        }
        let (a, b) = (self.screens[a].rect, self.screens[b].rect);
        let near = |p: i32, q: i32| (p - q).abs() <= 1;
        let beside = a.bottom.min(b.bottom) - a.top.max(b.top) > 8;
        let stacked = a.right.min(b.right) - a.left.max(b.left) > 8;
        match () {
            _ if beside && near(a.right, b.left) => Some(Side::Right),
            _ if beside && near(a.left, b.right) => Some(Side::Left),
            _ if stacked && near(a.bottom, b.top) => Some(Side::Bottom),
            _ if stacked && near(a.top, b.bottom) => Some(Side::Top),
            _ => None,
        }
    }

    /// Where `r`, in screen `a`'s pixels, would be in screen `b`'s if it ran
    /// on across the edge between them at the same real size. None if the
    /// two don't touch.
    pub fn carry(&self, a: usize, b: usize, r: RECT) -> Option<RECT> {
        let side = self.side(a, b)?;
        let (sa, sb) = (&self.screens[a], &self.screens[b]);
        let x_on = |x: i32| match side {
            Side::Right => sb.rect.left as f32 + (x - sa.rect.right) as f32 * sb.ppm_x / sa.ppm_x,
            Side::Left => sb.rect.right as f32 + (x - sa.rect.left) as f32 * sb.ppm_x / sa.ppm_x,
            _ => along(sa, sb, x as f32, false, self.align),
        };
        let y_on = |y: i32| match side {
            Side::Bottom => sb.rect.top as f32 + (y - sa.rect.bottom) as f32 * sb.ppm_y / sa.ppm_y,
            Side::Top => sb.rect.bottom as f32 + (y - sa.rect.top) as f32 * sb.ppm_y / sa.ppm_y,
            _ => along(sa, sb, y as f32, true, self.align),
        };
        let px = |v: f32| v.round() as i32;
        Some(RECT {
            left: px(x_on(r.left)),
            top: px(y_on(r.top)),
            right: px(x_on(r.right)),
            bottom: px(y_on(r.bottom)),
        })
    }

    /// Every screen's place on one flat surface, as they really sit, in the
    /// first screen's pixels. None if one of them touches none of the others.
    pub fn flat(&self) -> Option<Vec<RECT>> {
        let n = self.screens.len();
        let mut at: Vec<Option<RECT>> = vec![None; n];
        *at.first_mut()? = Some(self.screens[0].rect);
        // From each screen placed to the ones against it, till no more join.
        for _ in 1..n {
            for b in 0..n {
                if at[b].is_some() {
                    continue;
                }
                at[b] = (0..n).find_map(|a| {
                    let there = at[a]?;
                    // Its place in `a`'s pixels, then in the first one's.
                    let r = self.carry(b, a, self.screens[b].rect)?;
                    let (s, first) = (&self.screens[a], &self.screens[0]);
                    let x = |x: i32| there.left + ((x - s.rect.left) as f32 * first.ppm_x / s.ppm_x).round() as i32;
                    let y = |y: i32| there.top + ((y - s.rect.top) as f32 * first.ppm_y / s.ppm_y).round() as i32;
                    Some(RECT { left: x(r.left), top: y(r.top), right: x(r.right), bottom: y(r.bottom) })
                });
            }
        }
        at.into_iter().collect()
    }

    /// Where a pointer at `from` headed for `to` comes out on the next
    /// screen, at the same real height. None if it isn't leaving its screen
    /// for another one.
    pub fn cross(&self, from: POINT, to: POINT) -> Option<POINT> {
        let a = self.at(from)?;
        if inside(self.screens[a].rect, to) {
            return None;
        }
        let r = self.screens[a].rect;
        (0..self.screens.len()).find_map(|b| {
            let out = match self.side(a, b)? {
                Side::Right => to.x >= r.right,
                Side::Left => to.x < r.left,
                Side::Bottom => to.y >= r.bottom,
                Side::Top => to.y < r.top,
            };
            let on = self.carry(a, b, RECT { left: to.x, top: to.y, right: to.x, bottom: to.y })?;
            let p = POINT { x: on.left, y: on.top };
            // Straight over the edge lands on its first pixel at least.
            let s = self.screens[b].rect;
            let p = match self.side(a, b)? {
                Side::Right | Side::Left => POINT { x: p.x.clamp(s.left, s.right - 1), y: p.y },
                Side::Bottom | Side::Top => POINT { x: p.x, y: p.y.clamp(s.top, s.bottom - 1) },
            };
            (out && inside(s, p)).then_some(p)
        })
    }
}

/// Re-reads the screens and rebuilds the edge strips for the settings.
pub fn configure(cfg: &Config) {
    EDGE.with(|e| e.borrow_mut().rebuild(cfg));
}

/// Puts the strips back above every other topmost window. The taskbar
/// raises itself when it appears; if it ends up over a strip, the pointer
/// crossing under it is never seen, and the strip's later first sighting
/// (the pointer rising out of the taskbar) is mistaken for a crossing and
/// teleports it.
pub fn raise() {
    EDGE.with(|e| {
        let Ok(e) = e.try_borrow() else { return };
        if e.paused {
            return;
        }
        for s in &e.strips {
            unsafe {
                let _ = SetWindowPos(s.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
    });
}

/// Hides the strips (and ignores the pointer) while something is fullscreen.
pub fn pause(on: bool) {
    EDGE.with(|e| {
        let mut e = e.borrow_mut();
        if e.paused != on {
            e.paused = on;
            e.show_strips(!on);
        }
    });
}

/// "1: 3440x1440, 34.0 in   2: 1920x1080, 24.0 in".
pub fn info() -> String {
    EDGE.with(|e| e.borrow().info.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(left: i32, top: i32, w: i32, h: i32, ppm: f32) -> Screen {
        Screen { rect: RECT { left, top, right: left + w, bottom: top + h }, ppm_x: ppm, ppm_y: ppm }
    }

    #[test]
    fn same_screens_change_nothing() {
        let a = screen(0, 0, 1920, 1080, 4.0);
        let b = screen(1920, 0, 1920, 1080, 4.0);
        assert_eq!(remap(&a, &b, 500, true, Align::Auto), 500);
    }

    #[test]
    fn denser_screen_scales_the_height() {
        // Both lined up at the top; the second is twice as sharp, so a point
        // 400 px down the first is 800 px down the second.
        let a = screen(0, 0, 1920, 1080, 4.0);
        let b = screen(1920, 0, 2560, 1440, 8.0);
        assert_eq!(remap(&a, &b, 400, true, Align::Start), 800);
    }

    #[test]
    fn middle_alignment_uses_the_centre() {
        // Centres line up: the middle of one is the middle of the other.
        let a = screen(0, 0, 1920, 1080, 4.0);
        let b = screen(1920, -180, 2560, 1440, 8.0);
        assert_eq!(remap(&a, &b, 540, true, Align::Middle), -180 + 720);
    }

    #[test]
    fn stays_on_the_screen() {
        let a = screen(0, 0, 1920, 1080, 4.0);
        let b = screen(1920, 0, 1280, 720, 4.0);
        assert_eq!(remap(&a, &b, 1000, true, Align::Start), 719);
    }

    /// A 27" 1920x1080 screen with a 21.5" one standing on its end to its
    /// right, lined up at the top (CornyBirdy's arrangement).
    fn pair() -> (Screen, Screen) {
        (screen(0, 0, 1920, 1080, 3.2), screen(1920, 0, 1080, 1920, 4.0))
    }

    fn at(x: i32, y: i32) -> POINT {
        POINT { x, y }
    }

    #[test]
    fn a_pointer_from_below_the_other_screens_end_keeps_its_height() {
        let (wide, tall) = pair();
        // At 1200 px down the tall screen, which is 960 px down the wide one.
        // Windows brings it in at the wide one's last row.
        let moves = [(at(1915, 1079), 1008), (at(1922, 1200), 1000), (at(1930, 1200), 992)];
        assert_eq!(came_from(&moves, tall.rect, wide.rect), Came::From(at(1922, 1200)));
        assert_eq!(remap(&tall, &wide, 1200, true, Align::Start), 960);
        // What it did before: 1079 taken as the height, so it popped up.
        assert_eq!(remap(&tall, &wide, 1079, true, Align::Start), 863);
    }

    #[test]
    fn resting_by_the_edge_is_not_a_crossing() {
        let (wide, tall) = pair();
        // Landed a second ago, and only now moves again.
        let moves = [(at(1910, 501), 2000), (at(1910, 500), 1000), (at(1922, 500), 992)];
        assert_eq!(came_from(&moves, tall.rect, wide.rect), Came::Inside);
        // Here as far back as Windows remembers.
        assert_eq!(came_from(&moves[..2], tall.rect, wide.rect), Came::Inside);
        // Nothing to go by.
        assert_eq!(came_from(&[], tall.rect, wide.rect), Came::Unknown);
        assert_eq!(came_from(&moves[..1], tall.rect, wide.rect), Came::Unknown);
        assert_eq!(came_from(&moves[2..], tall.rect, wide.rect), Came::Unknown);
    }

    /// Windows really does say where the pointer has just been.
    #[test]
    fn windows_remembers_the_last_moves() {
        use std::io::Write;
        use windows::Win32::UI::Input::KeyboardAndMouse::{mouse_event, MOUSEEVENTF_MOVE};
        let pointer = || {
            let mut p = POINT::default();
            let _ = unsafe { GetCursorPos(&mut p) };
            p
        };
        let step = || {
            unsafe { mouse_event(MOUSEEVENTF_MOVE, 9, 7, 0, 0) };
            std::thread::sleep(Duration::from_millis(40));
            pointer()
        };
        let _ = unsafe { SetCursorPos(200, 200) };
        let (first, second) = (step(), step());
        if first == second || pointer() != second {
            let _ = writeln!(std::io::stderr(), "pointer history: no pointer to move here, not checked");
            return;
        }
        let moves = recent_moves(second.x, second.y);
        let _ = writeln!(std::io::stderr(), "pointer history: {:?}", &moves[..moves.len().min(4)]);
        assert_eq!(moves[0].0, second);
        assert_eq!(moves[1].0, first);
    }

    #[test]
    fn a_window_runs_on_at_the_same_real_size() {
        let (wide, tall) = pair();
        let l = Layout { screens: vec![wide, tall], align: Align::Start };
        // 200 px over the edge of the wide screen: 250 on the sharper one.
        let r = RECT { left: 1520, top: 400, right: 2120, bottom: 800 };
        let on = l.carry(0, 1, r).unwrap();
        assert_eq!(on, RECT { left: 1420, top: 500, right: 2170, bottom: 1000 });
        // And back again.
        assert_eq!(l.carry(1, 0, on), Some(r));
        assert_eq!(l.carry(0, 0, r), None);
    }

    #[test]
    fn screens_on_one_flat_surface() {
        let (wide, tall) = pair();
        let l = Layout { screens: vec![wide, tall], align: Align::Start };
        // The tall one is 1080 x 1920 at 4 px/mm: 864 x 1536 in the wide one's 3.2.
        let flat = l.flat().unwrap();
        assert_eq!(flat, vec![wide.rect, RECT { left: 1920, top: 0, right: 2784, bottom: 1536 }]);
        // Through the one between: the third touches only the second.
        let third = screen(3000, 0, 1280, 1024, 6.4);
        let l = Layout { screens: vec![wide, tall, third], align: Align::Start };
        assert_eq!(l.flat().unwrap()[2], RECT { left: 2784, top: 0, right: 3424, bottom: 512 });
        // One off on its own can't be placed.
        let l = Layout { screens: vec![wide, screen(5000, 0, 800, 600, 4.0)], align: Align::Start };
        assert_eq!(l.flat(), None);
    }

    #[test]
    fn a_dragged_pointer_crosses_at_its_real_height() {
        let (wide, tall) = pair();
        let l = Layout { screens: vec![wide, tall], align: Align::Start };
        assert_eq!(l.cross(at(1919, 400), at(1924, 400)), Some(at(1925, 500)));
        // From below the wide screen's last row in pixels, but beside it in the room.
        assert_eq!(l.cross(at(1920, 1200), at(1916, 1200)), Some(at(1917, 960)));
        // Past its real end there's no screen to go to.
        assert_eq!(l.cross(at(1920, 1500), at(1916, 1500)), None);
        // Not leaving.
        assert_eq!(l.cross(at(500, 400), at(510, 400)), None);
        assert_eq!(l.cross(at(500, 1079), at(500, 1085)), None);
    }

    #[test]
    fn screens_above_each_other() {
        let l = Layout {
            screens: vec![screen(0, 0, 1920, 1080, 4.0), screen(0, -1440, 2560, 1440, 8.0)],
            align: Align::Start,
        };
        assert_eq!(l.cross(at(500, 0), at(500, -3)), Some(at(1000, -6)));
        let r = RECT { left: 100, top: -50, right: 300, bottom: 100 };
        assert_eq!(l.carry(0, 1, r), Some(RECT { left: 200, top: -100, right: 600, bottom: 200 }));
    }

    #[test]
    fn parses_inches() {
        assert_eq!(parse_inches("27, 24.5"), vec![27.0, 24.5]);
        assert_eq!(parse_inches(""), vec![0.0]);
    }
}
