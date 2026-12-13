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

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::gfx::{Color, Gfx, Layer};
use crate::shellmode::{portrait, visible_rect};
use crate::snapdrag::{cell_target, cells, hit_test, part, scale_of, thumb, LAYOUTS};

static RUNNING: AtomicBool = AtomicBool::new(false);

/// What a maximise button says it is (WM_NCHITTEST).
const HTMAXBUTTON: i32 = 9;
/// How long the pointer rests on the button before the layouts come.
const HOVER: Duration = Duration::from_millis(350);
/// The layouts' pictures: three to a row, at this share of the drag strip's size.
const COLS: usize = 3;
const SHRINK: f32 = 0.8;
const PAD: f32 = 10.0;
const TIMER: usize = 1;
/// How often Windows' switch for the flyout is read again (and, while it's
/// off, how long the watcher sleeps between looks).
const RECHECK: Duration = Duration::from_secs(3);

/// Windows' "Show snap layouts when I hover over a window's maximise button".
fn flyout_on() -> bool {
    crate::snapdrag::snapping_on() && crate::snapdrag::advanced_dword("EnableSnapAssistFlyout").is_none_or(|v| v != 0)
}

/// Starts watching for the pointer resting on a maximise button (once, in shell mode).
pub fn start() {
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
            if flyout_on() {
                show(w, p);
                // Not again until the pointer has moved off and come back.
                let _ = unsafe { GetCursorPos(&mut last) };
                since = Instant::now();
            }
        }
    }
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

/// The flyout while it's up.
struct Flyout {
    hwnd: HWND,
    gfx: Gfx,
    layer: Layer,
    /// Where it is (screen pixels), its scaling and whether the screen's tall.
    rect: RECT,
    k: f32,
    tall: bool,
    lit: Option<(usize, usize)>,
    pressed: Option<(usize, usize)>,
    picked: Option<(usize, usize)>,
    glow: Vec<f32>,
    /// How far it has faded in (0 to 1), and whether it's going.
    vis: f32,
    closing: bool,
    done: bool,
}

thread_local! {
    static FLYOUT: RefCell<Option<Flyout>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Flyout) -> R) -> Option<R> {
    FLYOUT.with(|s| s.try_borrow_mut().ok().and_then(|mut s| s.as_mut().map(f)))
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

impl Flyout {
    /// The part under screen point `p`.
    fn at(&self, p: POINT) -> Option<(usize, usize)> {
        let (x, y) = ((p.x - self.rect.left) as f32 / self.k, (p.y - self.rect.top) as f32 / self.k);
        cell_at(x, y, self.tall)
    }

    /// A step on (`dt` seconds): fading, the lit part's glow, and a frame.
    fn step(&mut self, dt: f32, animate: bool) {
        self.vis = match (self.closing, animate) {
            (false, true) => (self.vis + dt / 0.12).min(1.0),
            (true, true) => (self.vis - dt / 0.10).max(0.0),
            (false, false) => 1.0,
            (true, false) => 0.0,
        };
        if self.closing && self.vis <= 0.0 {
            self.done = true;
            return;
        }
        let follow = if animate { 1.0 - (-dt * 28.0).exp() } else { 1.0 };
        for (i, cell) in cells().enumerate() {
            let want = if self.lit == Some(cell) { 1.0 } else { 0.0 };
            let g = &mut self.glow[i];
            *g += (want - *g) * follow;
            if (want - *g).abs() < 0.01 {
                *g = want;
            }
        }
        self.draw();
    }

    fn draw(&mut self) {
        let (pw, ph) = (self.rect.right - self.rect.left, self.rect.bottom - self.rect.top);
        let (w, h) = (pw as f32 / self.k, ph as f32 / self.k);
        let e = crate::snapanim::ease(self.vis);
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
        if self.gfx.begin(&mut self.layer, pw, ph, self.k).is_ok() {
            {
                let p = self.gfx.painter();
                p.rrect(0.0, 0.0, w, h, 10.0, Color(0.13, 0.13, 0.14, 0.96));
                p.stroke_rrect(0.5, 0.5, w - 1.0, h - 1.0, 10.0, Color::white(0.10), 1.0);
                for (i, (l, c)) in cells().enumerate() {
                    let (x, y, cw, ch) = cell_box(l, c, self.tall);
                    p.rrect(x, y, cw, ch, 3.0, mix(self.glow[i]));
                }
            }
            // It drops a little as it fades in.
            let drop = (-(1.0 - e) * 6.0 * self.k).round() as i32;
            let at = POINT { x: self.rect.left, y: self.rect.top + drop };
            let _ = self.gfx.present(&self.layer, self.hwnd, at, pw, ph, (255.0 * e) as u8);
        }
    }
}

unsafe extern "system" fn proc(hwnd: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let at = || {
        let mut p = POINT { x: (lp.0 & 0xFFFF) as i16 as i32, y: ((lp.0 >> 16) & 0xFFFF) as i16 as i32 };
        let _ = ClientToScreen(hwnd, &mut p);
        p
    };
    match m {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_LBUTTONDOWN => {
            let p = at();
            with(|f| f.pressed = f.at(p));
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let p = at();
            with(|f| {
                if let Some(c) = f.at(p).filter(|&c| f.pressed == Some(c)) {
                    f.picked = Some(c);
                    f.done = true;
                }
                f.pressed = None;
            });
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, m, wp, lp)
}

/// How far down from `p` window `w`'s maximise button goes (screen y of the
/// first pixel below it), asking the window: the flyout goes under it,
/// never over the pointer.
fn button_bottom(w: HWND, p: POINT, k: f32) -> i32 {
    let step = (3.0 * k).round().max(1.0) as i32;
    let mut y = p.y;
    for _ in 0..30 {
        y += step;
        if hit_test(w, POINT { x: p.x, y }) != Some(HTMAXBUTTON) {
            break;
        }
    }
    y
}

/// Shows the layouts under window `w`'s maximise button (the pointer's at
/// `p`) until one's picked or the pointer leaves, then snaps it.
fn show(w: HWND, p: POINT) {
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    if !unsafe { GetMonitorInfoW(MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST), &mut mi) }.as_bool() {
        return;
    }
    let (m, work) = (mi.rcMonitor, mi.rcWork);
    let k = scale_of(m);
    let tall = portrait(m);
    let (lw, lh) = panel(tall);
    let (pw, ph) = ((lw * k).round() as i32, (lh * k).round() as i32);
    // Under the button, centred on the pointer, kept on the screen (over it
    // if there's no room below).
    let bottom = button_bottom(w, p, k);
    let gap = (4.0 * k) as i32;
    let x = (p.x - pw / 2).clamp(m.left + gap, (m.right - pw - gap).max(m.left));
    let mut y = bottom + gap;
    if y + ph > m.bottom - gap {
        y = (p.y - (16.0 * k) as i32 - gap - ph).max(m.top);
    }
    let rect = RECT { left: x, top: y, right: x + pw, bottom: y + ph };
    // The pointer may cross from the button to the flyout through here.
    let bridge = RECT {
        left: p.x - (30.0 * k) as i32,
        top: p.y.min(rect.bottom) - (20.0 * k) as i32,
        right: p.x + (30.0 * k) as i32,
        bottom: p.y.max(rect.top) + (20.0 * k) as i32,
    };
    let Some(hwnd) = (unsafe {
        let instance: HINSTANCE = GetModuleHandleW(None).map(Into::into).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: w!("CascadeSnapFlyout"),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        CreateWindowExW(ex, w!("CascadeSnapFlyout"), w!(""), WS_POPUP, x, y, pw, ph, None, None, Some(instance), None)
            .ok()
    }) else {
        return;
    };
    let Ok(gfx) = Gfx::new() else {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        return;
    };
    let animate = crate::snapanim::enabled();
    let mut f = Flyout {
        hwnd,
        gfx,
        layer: Default::default(),
        rect,
        k,
        tall,
        lit: None,
        pressed: None,
        picked: None,
        glow: vec![0.0; cells().count()],
        vis: 0.0,
        closing: false,
        done: false,
    };
    f.step(0.0, animate);
    FLYOUT.with(|s| *s.borrow_mut() = Some(f));
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        SetTimer(Some(hwnd), TIMER, if animate { 12 } else { 30 }, None);
    }
    let was = visible_rect(w);
    let button = crate::snapdrag::drag_button();
    let mut was_down = down(button);
    let mut away: Option<Instant> = None;
    let mut tick = Instant::now();
    let mut msg = MSG::default();
    loop {
        if with(|f| f.done) != Some(false) {
            break;
        }
        if unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 <= 0 {
            break;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if msg.message != WM_TIMER {
            continue;
        }
        let dt = tick.elapsed().as_secs_f32().min(0.05);
        tick = Instant::now();
        let mut p = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut p);
        }
        let inside =
            |r: RECT, by: i32| p.x >= r.left - by && p.x < r.right + by && p.y >= r.top - by && p.y < r.bottom + by;
        let near = inside(rect, (8.0 * k) as i32) || inside(bridge, 0);
        // Gone after a moment away from the button and the flyout.
        away = if near { None } else { away.or(Some(Instant::now())) };
        let mut close = away.is_some_and(|t| t.elapsed() > Duration::from_millis(150)) || down(VK_ESCAPE.0 as i32);
        let now_down = down(button);
        close |= now_down && !was_down && !inside(rect, 0);
        was_down = now_down;
        // The window went away, or moved (dragged by its title bar, say).
        unsafe {
            close |= !IsWindow(Some(w)).as_bool() || IsIconic(w).as_bool() || visible_rect(w) != was;
        }
        with(|f| {
            f.closing |= close;
            f.lit = if f.closing { f.lit } else { f.at(p) };
            f.step(dt, animate);
        });
    }
    let f = FLYOUT.with(|s| s.borrow_mut().take());
    unsafe {
        let _ = KillTimer(Some(hwnd), TIMER);
        let _ = DestroyWindow(hwnd);
    }
    if let Some((l, c)) = f.and_then(|f| f.picked) {
        snap_into(w, l, c, work, tall);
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
