//! Snapping by dragging, in shell mode: drag a window by its title bar to a
//! screen's left or right edge for that half, to a corner for that quarter,
//! or to the top to maximise it; a preview shows where it will go before you
//! let go. Explorer does this when it's the shell. If Windows has snapped the
//! window itself by the time it's let go, it's left as Windows put it.
//!
//! A screen standing on its end (portrait) is split the other way, as Windows
//! does there: the upper part of a side edge gives the top half, the lower
//! part the bottom half, and the bottom edge gives the bottom half too. The
//! corners still give quarters and the top still maximises.
//!
//! An edge another screen sits against (a portrait screen beside a wide one,
//! say) catches the pointer a little further in, since the pointer runs on
//! to the next screen instead of stopping there, and only once the pointer
//! has stayed there a moment: one dragged slowly across to the next screen
//! goes straight through (Windows would hold it at that edge; `Unsnag` lets
//! it on). Cascade's own windows (Settings, Files, the apps) snap the same
//! way as everyone else's.
//!
//! Dragged up to the top of the screen, Windows 11's snap layouts drop down
//! from there: halves, thirds, two thirds and one, a wide middle, a half and
//! two quarters, quarters. Let go over one of a layout's parts and the window
//! takes that part; let go at the very top (not over the layouts) and it's
//! maximised. On a portrait screen the layouts are stacked instead (top and
//! bottom halves, thirds one above another, ...) and drawn tall.
//!
//! The preview grows out of the window and glides from zone to zone, the
//! layouts drop down and fade in (their parts light up gently), and the
//! window glides into its place when let go (`snapanim`), unless snap
//! animation or Windows' Animation effects are off.
//!
//! While a window is being moved, a thread of its own follows the pointer
//! (and stops the moment the button is let go); nothing runs otherwise.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::Mutex;

use windows::core::{w, BOOL};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Registry::HKEY_CURRENT_USER;
use windows::Win32::System::Threading::{
    GetCurrentThread, GetCurrentThreadId, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::config;
use crate::shellmode::{portrait, side, snapped, window_rect};

static ON: AtomicBool = AtomicBool::new(true);
static FOLLOWING: AtomicBool = AtomicBool::new(false);
static PREVIEW: AtomicIsize = AtomicIsize::new(0);

/// Windows' own snapping by moving ("docking") is switched off for the
/// session while Cascade's runs (see `take_over_docking`).
static TOOK_DOCKING: AtomicBool = AtomicBool::new(false);

pub fn configure(on: bool) {
    ON.store(on, Ordering::Relaxed);
    take_over_docking(on && crate::shellmode::active());
}

/// Puts Windows' own snapping by moving back as it was (Cascade is closing).
pub fn release() {
    take_over_docking(false);
}

/// Windows' own snapping by moving (`SPI_GETDOCKMOVING`): None if it can't
/// be read.
fn docking() -> Option<bool> {
    let mut on = BOOL(0);
    unsafe {
        SystemParametersInfoW(
            SPI_GETDOCKMOVING,
            0,
            Some(&mut on as *mut BOOL as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    }
    .is_ok()
    .then_some(on.as_bool())
}

fn set_docking(on: bool) {
    unsafe {
        // The value goes in both places (the documentation and Windows
        // itself disagree on which it reads), and for the running session
        // only (no SPIF_UPDATEINIFILE): signing out or restarting brings back
        // what's saved whatever happens to Cascade.
        let _ = SystemParametersInfoW(SPI_SETDOCKMOVING, on as u32, Some(on as usize as *mut c_void), SPIF_SENDCHANGE);
    }
}

/// Whether the saved setting is on: what to put back, even if a Cascade that
/// crashed left the session's copy off. Missing means Windows' default (on).
fn saved_docking() -> bool {
    crate::winset::reg_text(HKEY_CURRENT_USER, "Control Panel\\Desktop", "DockMoving").is_none_or(|v| v.trim() != "0")
}

/// While a window is dragged slowly towards an edge another screen sits
/// against, Windows holds the pointer at that edge so its own snapping can
/// catch it there: only a quick flick gets through to the next screen.
/// Cascade snaps windows itself in shell mode (with a wider catch at such
/// edges), so Windows' snapping by moving is switched off while it does
/// (`on`). That alone didn't free the pointer (`Unsnag` does, during each
/// drag), but Windows' snapping mustn't fight Cascade's. Off again: back as
/// saved.
fn take_over_docking(on: bool) {
    if on == TOOK_DOCKING.load(Ordering::Relaxed) {
        return;
    }
    if on {
        if docking().unwrap_or(false) || saved_docking() {
            set_docking(false);
            TOOK_DOCKING.store(true, Ordering::Relaxed);
            config::log(&format!(
                "snap: Windows' own snapping by moving off while Cascade's runs (now {:?}); it held the pointer at edges between screens",
                docking()
            ));
        }
    } else {
        set_docking(saved_docking());
        TOOK_DOCKING.store(false, Ordering::Relaxed);
        config::log(&format!("snap: Windows' own snapping by moving back as saved (now {:?})", docking()));
    }
}

/// Pointer moves let through to the next screen during this drag (`Unsnag`).
static LET_THROUGH: AtomicU32 = AtomicU32::new(0);

/// While a window is dragged slowly over an edge another screen sits
/// against, Windows still holds the pointer there (its snapping by moving
/// being off isn't enough: the hold belongs to its window arranging, which
/// also pulls maximised windows out when they're dragged), and only a quick
/// flick gets through. For the length of a drag only, a low-level mouse hook
/// watches where each move is headed: a move that would take the pointer onto
/// another screen puts it there (`SetCursorPos`, which Windows doesn't hold)
/// instead of leaving Windows to stop it at the edge. Moves within a screen,
/// moves into a gap between screens and moves made by other programs are left
/// alone. The hook has a thread of its own that does nothing but wait for
/// moves, so the pointer is never held up waiting on it.
struct Unsnag {
    thread: u32,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Unsnag {
    fn start() -> Option<Unsnag> {
        LET_THROUGH.store(0, Ordering::Relaxed);
        let (tx, rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || unsafe {
            // Every move waits on it: it goes first.
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
            let mut m = MSG::default();
            // Makes its message queue, so it can be told to stop.
            let _ = PeekMessageW(&mut m, None, 0, 0, PM_NOREMOVE);
            let hook = SetWindowsHookExW(WH_MOUSE_LL, Some(unsnag_proc), None, 0).ok();
            let _ = tx.send(hook.is_some().then(|| GetCurrentThreadId()));
            let Some(hook) = hook else { return };
            // The hook is called from in here, as the mouse moves.
            while GetMessageW(&mut m, None, 0, 0).0 > 0 {
                DispatchMessageW(&m);
            }
            let _ = UnhookWindowsHookEx(hook);
        });
        match rx.recv() {
            Ok(Some(thread)) => Some(Unsnag { thread, handle: Some(handle) }),
            _ => {
                let _ = handle.join();
                config::log("snap: the mouse hook that lets the pointer across screens could not be installed");
                None
            }
        }
    }
}

impl Drop for Unsnag {
    fn drop(&mut self) {
        unsafe {
            let _ = PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// Where the pointer at `from` should be put for a move headed to `to`: there,
/// if it's on another screen; None to leave the move to Windows.
fn across(from: POINT, to: POINT) -> Option<POINT> {
    let (a, b) =
        unsafe { (MonitorFromPoint(from, MONITOR_DEFAULTTONULL), MonitorFromPoint(to, MONITOR_DEFAULTTONULL)) };
    (!b.is_invalid() && a != b).then_some(to)
}

unsafe extern "system" fn unsnag_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && wp.0 == WM_MOUSEMOVE as usize && lp.0 != 0 {
        let info = &*(lp.0 as *const MSLLHOOKSTRUCT);
        // `pt` is where the move is headed, before Windows holds it at an edge.
        let injected = info.flags & LLMHF_INJECTED != 0;
        let mut now = POINT::default();
        if !injected && GetCursorPos(&mut now).is_ok() {
            // With window sizes matched across screens, at the same real
            // height (`dragmatch`); else straight across in pixels.
            let matched = crate::mouseedge::layout().and_then(|l| l.cross(now, info.pt));
            if let Some(to) = matched.or_else(|| across(now, info.pt)) {
                if SetCursorPos(to.x, to.y).is_ok() {
                    LET_THROUGH.fetch_add(1, Ordering::Relaxed);
                    // This move is done: Windows mustn't stop it at the edge.
                    return LRESULT(1);
                }
            }
        }
    }
    CallNextHookEx(None, code, wp, lp)
}

/// How long the pointer must stay at an edge another screen sits against
/// before it counts as at it: a pointer crossing slowly to the next screen
/// passes through the wider catch there, and mustn't light up a snap on its
/// way (or be dropped into one if the button's let go on the way through).
const SHARED_DWELL: std::time::Duration = std::time::Duration::from_millis(250);

/// Where a window dropped at the pointer goes.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Zone {
    Left,
    Right,
    Top,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    /// The top or bottom half of a portrait screen.
    TopHalf,
    BottomHalf,
    /// Part `.1` of snap layout `.0`.
    Layout(usize, usize),
}

/// The snap layouts: each a set of parts (x, y, w, h as shares of the screen),
/// as they are on a wide screen. A portrait screen has them turned on their
/// side (`part`).
pub(crate) const LAYOUTS: [&[(f32, f32, f32, f32)]; 6] = [
    &[(0.0, 0.0, 0.5, 1.0), (0.5, 0.0, 0.5, 1.0)],
    &[(0.0, 0.0, 2.0 / 3.0, 1.0), (2.0 / 3.0, 0.0, 1.0 / 3.0, 1.0)],
    &[(0.0, 0.0, 1.0 / 3.0, 1.0), (1.0 / 3.0, 0.0, 1.0 / 3.0, 1.0), (2.0 / 3.0, 0.0, 1.0 / 3.0, 1.0)],
    &[(0.0, 0.0, 0.25, 1.0), (0.25, 0.0, 0.5, 1.0), (0.75, 0.0, 0.25, 1.0)],
    &[(0.0, 0.0, 0.5, 1.0), (0.5, 0.0, 0.5, 0.5), (0.5, 0.5, 0.5, 0.5)],
    &[(0.0, 0.0, 0.5, 0.5), (0.5, 0.0, 0.5, 0.5), (0.0, 0.5, 0.5, 0.5), (0.5, 0.5, 0.5, 0.5)],
];
/// One layout's picture in the strip (wide, as on a wide screen) and the gap
/// round them (layout units).
const THUMB: (f32, f32) = (76.0, 48.0);
const PAD: f32 = 12.0;

/// Part `cell` of layout `l` on a screen that's `tall` or not: on a portrait
/// screen the layout is turned on its side, so side-by-side parts stack.
pub(crate) fn part(l: usize, cell: usize, tall: bool) -> (f32, f32, f32, f32) {
    let (x, y, w, h) = LAYOUTS[l][cell];
    if tall { (y, x, h, w) } else { (x, y, w, h) }
}

/// A layout's picture: wide, or tall on a portrait screen.
pub(crate) fn thumb(tall: bool) -> (f32, f32) {
    if tall {
        (THUMB.1, THUMB.0)
    } else {
        THUMB
    }
}

/// Where the strip of layouts would be on a screen `m` at scale `k` (screen
/// pixels), hanging from the middle of its top, until the main window says
/// where it put it (out of the notch, see `strip_at`).
fn strip_rect(m: RECT, k: f32) -> RECT {
    let (tw, th) = thumb(portrait(m));
    let w = ((PAD + LAYOUTS.len() as f32 * (tw + PAD)) * k) as i32;
    let h = ((th + 2.0 * PAD) * k) as i32;
    let x = m.left + (m.right - m.left - w) / 2;
    let y = m.top;
    RECT { left: x, top: y, right: x + w, bottom: y + h }
}

/// Part `cell` of layout `l`'s picture, in the strip (layout units from its corner).
fn cell_rect(l: usize, cell: usize, tall: bool) -> (f32, f32, f32, f32) {
    let (cx, cy, cw, ch) = part(l, cell, tall);
    let (tw, th) = thumb(tall);
    let (x0, y0) = (PAD + l as f32 * (tw + PAD), PAD);
    let g = 2.0;
    (x0 + cx * tw + g / 2.0, y0 + cy * th + g / 2.0, cw * tw - g, ch * th - g)
}

/// The layout part under the pointer at `p` (screen px) in the strip at `strip`.
fn cell_at(p: POINT, strip: RECT, k: f32, tall: bool) -> Option<(usize, usize)> {
    let (x, y) = ((p.x - strip.left) as f32 / k, (p.y - strip.top) as f32 / k);
    (0..LAYOUTS.len()).find_map(|l| {
        (0..LAYOUTS[l].len()).find_map(|c| {
            let (cx, cy, cw, ch) = cell_rect(l, c, tall);
            (x >= cx - 1.0 && x < cx + cw + 1.0 && y >= cy - 1.0 && y < cy + ch + 1.0).then_some((l, c))
        })
    })
}

/// Where part `cell` of layout `l` is on a screen whose free area is `work`.
pub(crate) fn cell_target(l: usize, cell: usize, work: RECT, tall: bool) -> RECT {
    let (x, y, w, h) = part(l, cell, tall);
    let (ww, wh) = ((work.right - work.left) as f32, (work.bottom - work.top) as f32);
    let r = |v: f32| v.round() as i32;
    RECT {
        left: work.left + r(x * ww),
        top: work.top + r(y * wh),
        right: work.left + r((x + w) * ww),
        bottom: work.top + r((y + h) * wh),
    }
}

/// What the dragging thread wants the strip of layouts to show: the screen
/// it's on (all of it), that screen's free area and scaling, and the part
/// under the pointer.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Want {
    pub m: RECT,
    pub work: RECT,
    pub k: f32,
    pub lit: Option<(usize, usize)>,
}

/// The strip wanted now (None: put away), set on the dragging thread.
static WANT: Mutex<Option<Want>> = Mutex::new(None);
/// Where the strip's layouts are once it's fully out (screen pixels), and the
/// screen they're on, as the main window placed them: the dragging thread
/// finds the part under the pointer there.
static AT: Mutex<Option<(RECT, RECT)>> = Mutex::new(None);
/// Cascade's main window, which draws the strip (where the glass lives).
static MAIN: AtomicIsize = AtomicIsize::new(0);

/// Told to the main window when the strip should change (see `wanted`).
pub fn strip_msg() -> u32 {
    static ID: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *ID.get_or_init(|| unsafe { RegisterWindowMessageW(w!("Cascade.SnapStrip")) })
}

/// What the strip should show now (the main window, on `strip_msg`).
pub(crate) fn wanted() -> Option<Want> {
    WANT.lock().ok().and_then(|g| *g)
}

/// Asks the main window for the strip `w` (or for it to go), if that's a change.
fn want(w: Option<Want>) {
    let changed = match WANT.lock() {
        Ok(mut g) if *g != w => {
            *g = w;
            true
        }
        _ => false,
    };
    let main = MAIN.load(Ordering::Acquire);
    if changed && main != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(main as *mut _)), strip_msg(), WPARAM(0), LPARAM(0));
        }
    }
}

/// Where the strip's layouts are on screen `m` (screen pixels): where the
/// main window put them, or where they will be.
fn strip_at(m: RECT, k: f32) -> RECT {
    match AT.lock().ok().and_then(|g| *g) {
        Some((on, at)) if on == m => at,
        _ => strip_rect(m, k),
    }
}

/// The strip's content size (layout units).
fn strip_size(tall: bool) -> (f32, f32) {
    let (tw, th) = thumb(tall);
    (PAD + LAYOUTS.len() as f32 * (tw + PAD), th + 2.0 * PAD)
}

/// The strip of layouts, while a window is dragged near the top, drawn as
/// the notch's pop-ups are (see `notchpop`): out of the notch (or the top
/// of the screen), in its black or the lip's glass, on its springs. On the
/// main window's thread; the dragging thread only says what it wants.
pub struct Strip {
    pub pop: crate::notchpop::Pop,
    on: Option<RECT>,
    tall: bool,
    lit: Option<(usize, usize)>,
    glow: Vec<f32>,
}

/// Each layout part's place in `Strip::glow`.
pub(crate) fn cells() -> impl Iterator<Item = (usize, usize)> {
    LAYOUTS.iter().enumerate().flat_map(|(l, c)| (0..c.len()).map(move |c| (l, c)))
}

impl Strip {
    pub fn new(hwnd: HWND, backdrop: crate::backdrop::Backdrop) -> Self {
        Self {
            pop: crate::notchpop::Pop::new(hwnd, backdrop),
            on: None,
            tall: false,
            lit: None,
            glow: vec![0.0; cells().count()],
        }
    }

    /// Brings it out of `anchor` (growing from `from_w` wide) for `want`, or
    /// puts it away (`None`).
    pub(crate) fn show(&mut self, want: Option<Want>, anchor: crate::notchpop::Anchor, from_w: f32) {
        let Some(w) = want else {
            self.lit = None;
            self.on = None;
            self.pop.close();
            if let Ok(mut g) = AT.lock() {
                *g = None;
            }
            return;
        };
        if self.lit != w.lit {
            self.lit = w.lit;
            self.pop.dirty = true;
        }
        if self.on != Some(w.m) || !self.pop.is_open() {
            // Onto another screen: it comes out there afresh.
            if self.on.is_some_and(|was| was != w.m) {
                self.pop.hide_now();
            }
            self.on = Some(w.m);
            self.tall = portrait(w.m);
            self.pop.open(anchor, w.k, strip_size(self.tall), from_w);
            if let Ok(mut g) = AT.lock() {
                *g = Some((w.m, self.pop.content_rect()));
            }
        }
    }

    fn glowing(&self) -> bool {
        cells().enumerate().any(|(i, cell)| self.glow[i] != if self.lit == Some(cell) { 1.0 } else { 0.0 })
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

    pub fn render(&mut self, gfx: &mut crate::gfx::Gfx) -> windows::core::Result<()> {
        let tall = self.tall;
        let glow = &self.glow;
        self.pop.render(gfx, |p, _, alpha| {
            for (i, (l, c)) in cells().enumerate() {
                let (x, y, cw, ch) = cell_rect(l, c, tall);
                p.rrect(x, y, cw, ch, 4.0, layout_cell_colour(glow[i]).alpha(alpha));
            }
        })
    }
}

/// A layout part's colour, `g` of the way from resting to lit (the accent):
/// the same in the strip and the flyout under a maximise button.
pub(crate) fn layout_cell_colour(g: f32) -> crate::gfx::Color {
    let accent = crate::theme::accent();
    let idle = crate::gfx::Color::white(0.16);
    crate::gfx::Color(
        idle.0 + (accent.0 - idle.0) * g,
        idle.1 + (accent.1 - idle.1) * g,
        idle.2 + (accent.2 - idle.2) * g,
        idle.3 + (accent.3 - idle.3) * g,
    )
}

/// A screen's scaling.
pub(crate) fn scale_of(m: RECT) -> f32 {
    let mut dpi = (96u32, 96u32);
    unsafe {
        let _ = windows::Win32::UI::HiDpi::GetDpiForMonitor(
            MonitorFromRect(&m, MONITOR_DEFAULTTONEAREST),
            windows::Win32::UI::HiDpi::MDT_EFFECTIVE_DPI,
            &mut dpi.0,
            &mut dpi.1,
        );
    }
    dpi.0.max(96) as f32 / 96.0
}

/// How near an edge (px) counts as at it, and how much of an edge's length at
/// either end counts as its corner.
const EDGE: i32 = 2;
const CORNER: f32 = 0.18;
/// How near an edge another screen sits against counts as at it (layout
/// units): the pointer doesn't stop there but runs on to the next screen,
/// so a strip a little wider catches it as it slows down at the edge.
const SHARED_EDGE: f32 = 10.0;

/// Which edges of screen `m` (left, top, right, bottom) another screen sits
/// against, beside the pointer at `p`.
fn shared_edges(p: POINT, m: RECT) -> [bool; 4] {
    let beyond = [
        POINT { x: m.left - 1, y: p.y },
        POINT { x: p.x, y: m.top - 1 },
        POINT { x: m.right, y: p.y },
        POINT { x: p.x, y: m.bottom },
    ];
    beyond.map(|q| !unsafe { MonitorFromPoint(q, MONITOR_DEFAULTTONULL) }.is_invalid())
}

/// How near each edge (left, top, right, bottom; px) counts as at it, at
/// scale `k`: a little wider where another screen sits against it (`shared`).
fn bands(shared: [bool; 4], k: f32) -> [i32; 4] {
    let wide = ((SHARED_EDGE * k).round() as i32).max(EDGE);
    shared.map(|s| if s { wide } else { EDGE })
}

/// `band` with the edges other screens sit against left out (never at them).
fn outer_bands(band: [i32; 4], shared: [bool; 4]) -> [i32; 4] {
    std::array::from_fn(|i| if shared[i] { -1 } else { band[i] })
}

/// The zone for the pointer at `p` on screen `m` (all of it), and whether it
/// comes only from an edge another screen sits against (it then counts only
/// once the pointer has stayed there, `SHARED_DWELL`).
fn edge_zone(p: POINT, m: RECT) -> Option<(Zone, bool)> {
    let shared = shared_edges(p, m);
    let band = bands(shared, scale_of(m));
    let zone = zone_at(p, m, band)?;
    Some((zone, zone_at(p, m, outer_bands(band, shared)) != Some(zone)))
}

/// The zone for the pointer at `p` on a screen `m` (all of it), with `band`
/// (left, top, right, bottom; px) at each edge counting as at it.
fn zone_at(p: POINT, m: RECT, band: [i32; 4]) -> Option<Zone> {
    let (w, h) = ((m.right - m.left) as f32, (m.bottom - m.top) as f32);
    let fy = (p.y - m.top) as f32 / h.max(1.0);
    let fx = (p.x - m.left) as f32 / w.max(1.0);
    let left = p.x <= m.left + band[0];
    let right = p.x >= m.right - 1 - band[2];
    let top = p.y <= m.top + band[1];
    if portrait(m) {
        // Standing on its end: the side edges give the top or bottom half
        // (whichever the pointer's nearer), and the bottom edge the bottom half.
        let bottom = p.y >= m.bottom - 1 - band[3];
        return match (left || right, top, bottom) {
            (true, _, _) if fy < CORNER => Some(if left { Zone::TopLeft } else { Zone::TopRight }),
            (true, _, _) if fy > 1.0 - CORNER => Some(if left { Zone::BottomLeft } else { Zone::BottomRight }),
            (true, _, _) => Some(if fy < 0.5 { Zone::TopHalf } else { Zone::BottomHalf }),
            (_, true, _) if fx < CORNER => Some(Zone::TopLeft),
            (_, true, _) if fx > 1.0 - CORNER => Some(Zone::TopRight),
            (_, true, _) => Some(Zone::Top),
            (_, _, true) if fx < CORNER => Some(Zone::BottomLeft),
            (_, _, true) if fx > 1.0 - CORNER => Some(Zone::BottomRight),
            (_, _, true) => Some(Zone::BottomHalf),
            _ => None,
        };
    }
    match (left, right, top) {
        (true, _, _) if fy < CORNER => Some(Zone::TopLeft),
        (true, _, _) if fy > 1.0 - CORNER => Some(Zone::BottomLeft),
        (true, _, _) => Some(Zone::Left),
        (_, true, _) if fy < CORNER => Some(Zone::TopRight),
        (_, true, _) if fy > 1.0 - CORNER => Some(Zone::BottomRight),
        (_, true, _) => Some(Zone::Right),
        (_, _, true) if fx < CORNER => Some(Zone::TopLeft),
        (_, _, true) if fx > 1.0 - CORNER => Some(Zone::TopRight),
        (_, _, true) => Some(Zone::Top),
        _ => None,
    }
}

/// Where a window in `zone` goes on a screen whose free area is `work`.
fn target(zone: Zone, work: RECT) -> RECT {
    let mx = work.left + (work.right - work.left) / 2;
    let my = work.top + (work.bottom - work.top) / 2;
    match zone {
        Zone::Top => work,
        Zone::Left => RECT { right: mx, ..work },
        Zone::Right => RECT { left: mx, ..work },
        Zone::TopLeft => RECT { right: mx, bottom: my, ..work },
        Zone::TopRight => RECT { left: mx, bottom: my, ..work },
        Zone::BottomLeft => RECT { right: mx, top: my, ..work },
        Zone::BottomRight => RECT { left: mx, top: my, ..work },
        Zone::TopHalf => side(work, true, true),
        Zone::BottomHalf => side(work, false, true),
        Zone::Layout(..) => work,
    }
}

/// The rest of the screen once a window has gone to `zone` there (whose free
/// area is `work`): the places Snap Assist offers to fill with other windows.
/// Nothing for a maximised window.
fn rest(zone: Zone, work: RECT, tall: bool) -> Vec<RECT> {
    let corners = [Zone::TopLeft, Zone::TopRight, Zone::BottomLeft, Zone::BottomRight];
    match zone {
        Zone::Top => Vec::new(),
        Zone::Left => vec![target(Zone::Right, work)],
        Zone::Right => vec![target(Zone::Left, work)],
        Zone::TopHalf => vec![target(Zone::BottomHalf, work)],
        Zone::BottomHalf => vec![target(Zone::TopHalf, work)],
        Zone::Layout(l, c) => {
            (0..LAYOUTS[l].len()).filter(|&i| i != c).map(|i| cell_target(l, i, work, tall)).collect()
        }
        corner => corners.into_iter().filter(|&z| z != corner).map(|z| target(z, work)).collect(),
    }
}

fn screen_at(p: POINT) -> Option<(RECT, RECT)> {
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe { GetMonitorInfoW(MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() }
        .then_some((mi.rcMonitor, mi.rcWork))
}

unsafe extern "system" fn preview_proc(hwnd: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if m == WM_NCHITTEST {
        return LRESULT(-1); // HTTRANSPARENT
    }
    DefWindowProcW(hwnd, m, wp, lp)
}

/// Makes the preview (a translucent, click-through pane in the accent colour). On the UI thread.
pub fn create(instance: HINSTANCE, main: HWND) {
    MAIN.store(main.0 as isize, Ordering::Release);
    if PREVIEW.load(Ordering::Acquire) != 0 {
        return;
    }
    unsafe {
        let c = crate::theme::accent();
        let rgb = ((c.2 * 255.0) as u32) << 16 | ((c.1 * 255.0) as u32) << 8 | (c.0 * 255.0) as u32;
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(preview_proc),
            hInstance: instance,
            hbrBackground: CreateSolidBrush(COLORREF(rgb)),
            lpszClassName: w!("CascadeSnapPreview"),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        if let Ok(h) = CreateWindowExW(
            ex,
            w!("CascadeSnapPreview"),
            w!(""),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance),
            None,
        ) {
            let _ = SetLayeredWindowAttributes(h, COLORREF(0), 70, LWA_ALPHA);
            PREVIEW.store(h.0 as isize, Ordering::Release);
        }
    }
}

/// How see-through the preview is at its fullest (of 255).
const PREVIEW_ALPHA: f32 = 70.0;

/// Shows the preview over `r` (inset a little) at `alpha` (0 to 1 of its
/// fullest), or hides it. From the dragging thread: it doesn't wait for the
/// window's own thread.
fn show_preview(r: Option<RECT>, alpha: f32) {
    let h = PREVIEW.load(Ordering::Acquire);
    if h == 0 {
        return;
    }
    let h = HWND(h as *mut c_void);
    unsafe {
        match r {
            Some(r) => {
                // A small gap round it, at the screen's scaling.
                let inset = (6.0 * scale_of(r)).round() as i32;
                let a = (PREVIEW_ALPHA * alpha.clamp(0.0, 1.0)) as u8;
                let _ = SetLayeredWindowAttributes(h, COLORREF(0), a, LWA_ALPHA);
                let flags = SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_ASYNCWINDOWPOS;
                let _ = SetWindowPos(
                    h,
                    Some(HWND_TOPMOST),
                    r.left + inset,
                    r.top + inset,
                    (r.right - r.left - 2 * inset).max(1),
                    (r.bottom - r.top - 2 * inset).max(1),
                    flags,
                );
            }
            None => {
                let _ = ShowWindow(h, SW_HIDE);
            }
        }
    }
}

/// The preview as it moves: it grows out of the window being dragged when a
/// zone is reached, glides on to the next zone, and fades where it is when
/// the pointer leaves them.
#[derive(Default)]
struct Preview {
    /// Where it is now (left, top, right, bottom) and how faded in.
    at: Option<[f32; 4]>,
    alpha: f32,
    shown: Option<(RECT, u8)>,
}

impl Preview {
    /// `dt` seconds on: heading for `goal` (or fading), growing out of `from`
    /// when it first appears.
    fn tick(&mut self, goal: Option<RECT>, from: RECT, dt: f32, animate: bool) {
        let f = |r: RECT| [r.left as f32, r.top as f32, r.right as f32, r.bottom as f32];
        let follow = if animate { 1.0 - (-dt * 20.0).exp() } else { 1.0 };
        match goal {
            Some(g) => {
                let g = f(g);
                let at = self.at.get_or_insert(if animate { f(from) } else { g });
                for i in 0..4 {
                    at[i] += (g[i] - at[i]) * follow;
                    if (g[i] - at[i]).abs() < 0.5 {
                        at[i] = g[i];
                    }
                }
                self.alpha = if animate { (self.alpha + dt / 0.12).min(1.0) } else { 1.0 };
            }
            None => {
                self.alpha = if animate { (self.alpha - dt / 0.12).max(0.0) } else { 0.0 };
            }
        }
        let now = self.at.filter(|_| self.alpha > 0.0).map(|a| RECT {
            left: a[0] as i32,
            top: a[1] as i32,
            right: a[2] as i32,
            bottom: a[3] as i32,
        });
        if self.alpha <= 0.0 {
            self.at = None;
        }
        let key = now.map(|r| (r, (self.alpha * 255.0) as u8));
        if key != self.shown {
            self.shown = key;
            show_preview(now, self.alpha);
        }
    }

    fn hide(&mut self) {
        (self.at, self.alpha) = (None, 0.0);
        if self.shown.take().is_some() {
            show_preview(None, 0.0);
        }
    }
}

/// Windows' "Snap windows" switch (Settings > System > Multitasking): off,
/// nothing snaps, by dragging or otherwise.
pub(crate) fn snapping_on() -> bool {
    crate::winset::system::get("win_snap").is_none_or(|v| v == "true")
}

/// Windows' "Show snap layouts when I drag a window to the top of my screen".
fn snap_bar_on() -> bool {
    advanced_dword("EnableSnapBar").is_none_or(|v| v != 0)
}

/// A number from Explorer's Advanced settings (where Windows keeps its snap switches).
pub(crate) fn advanced_dword(value: &str) -> Option<u32> {
    let key = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced";
    crate::winset::reg_dword(windows::Win32::System::Registry::HKEY_CURRENT_USER, key, value)
}

/// The mouse button that drags windows: the left one, unless the buttons
/// are swapped for the left hand.
pub(crate) fn drag_button() -> i32 {
    if unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0 {
        VK_RBUTTON.0 as i32
    } else {
        VK_LBUTTON.0 as i32
    }
}

/// `p` as WM_NCHITTEST's LPARAM (screen coordinates, signed 16 bits each).
pub(crate) fn point_param(p: POINT) -> LPARAM {
    LPARAM(((p.x as u16 as u32) | ((p.y as u16 as u32) << 16)) as i32 as isize)
}

/// What window `w` says is under the pointer at `p` (WM_NCHITTEST), if it
/// answers within a moment.
pub(crate) fn hit_test(w: HWND, p: POINT) -> Option<i32> {
    let mut r = 0usize;
    let ok =
        unsafe { SendMessageTimeoutW(w, WM_NCHITTEST, WPARAM(0), point_param(p), SMTO_ABORTIFHUNG, 150, Some(&mut r)) };
    (ok.0 != 0).then_some(r as i16 as i32)
}

/// Whether the drag of `w` under way took hold of one of its edges (it's
/// being resized) rather than its title bar: the edge stays under the pointer
/// as it's dragged, so the window still says so. None if it doesn't answer.
fn grabbed_edge(w: HWND) -> Option<bool> {
    let mut p = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    // HTSIZE (4) and HTLEFT (10) to HTBOTTOMRIGHT (17).
    hit_test(w, p).map(|ht| matches!(ht, 4 | 10..=17))
}

/// A window began to move or be resized (EVENT_SYSTEM_MOVESIZESTART).
///
/// A maximised window dragged by its title bar comes out of maximised as it
/// moves: it's followed from then on, once the pointer has left the top of
/// the screen (where it started), so it can be snapped too. Whether it's being
/// moved or resized is asked of the window (what's under the pointer); a
/// window coming out of maximised or out of a snapped place changes size as
/// it's moved, so its size alone can't tell.
pub fn on_start(window: HWND) {
    // Any window on the move puts away suggestions for the last snap.
    crate::snapassist::dismiss();
    if !ON.load(Ordering::Relaxed) || !crate::shellmode::active() || FOLLOWING.swap(true, Ordering::AcqRel) {
        return;
    }
    let resizable = unsafe { GetWindowLongW(window, GWL_STYLE) as u32 & WS_THICKFRAME.0 != 0 };
    if !resizable || !snapping_on() {
        FOLLOWING.store(false, Ordering::Release);
        return;
    }
    let began_zoomed = unsafe { IsZoomed(window).as_bool() };
    let window = window.0 as isize;
    std::thread::spawn(move || {
        let w = HWND(window as *mut c_void);
        // Asked here, not on the UI thread: a slow window holds up only this.
        let edge = grabbed_edge(w);
        if edge == Some(true) {
            FOLLOWING.store(false, Ordering::Release);
            return;
        }
        let bar = snap_bar_on();
        let button = drag_button();
        let size = |r: RECT| (r.right - r.left, r.bottom - r.top);
        // Where it was as it began to move (out of maximised: as it came out).
        let mut start: Option<RECT> = None;
        let mut last = window_rect(w);
        let mut resized = 0;
        // Zones count once the pointer has been clear of them all (at once
        // for a window that wasn't maximised).
        let mut armed = !began_zoomed;
        let mut zone: Option<(Zone, RECT)> = None;
        // The zone at an edge another screen sits against, and since when.
        let mut at_shared: Option<(Zone, std::time::Instant)> = None;
        // The pointer runs on over edges between screens, at any speed.
        let unsnag = Unsnag::start();
        let mut strip_on = false;
        // The part on the other screen, at the same real size (`drag_match`).
        let mut matched = crate::dragmatch::Match::start(w);
        let mut preview = Preview::default();
        let animate = crate::snapanim::enabled();
        let mut tick = std::time::Instant::now();
        // Until the button is let go (moving or resizing ends with it).
        while unsafe { GetAsyncKeyState(button) } as u16 & 0x8000 != 0 {
            let pause = std::time::Duration::from_millis(if animate { 8 } else { 16 });
            // Still maximised: it hasn't been pulled out yet.
            if unsafe { IsZoomed(w).as_bool() } {
                std::thread::sleep(pause);
                tick = std::time::Instant::now();
                continue;
            }
            let from = *start.get_or_insert_with(|| window_rect(w));
            let was = last;
            last = window_rect(w);
            if size(last) != size(was) {
                resized += 1;
            }
            // Its size changing means it's being resized, not moved, and
            // there's nothing to snap: at once if the window didn't say what
            // was grabbed, else if it keeps changing (a window that sizes
            // itself from edges of its own). Coming out of a snapped place,
            // or onto a screen of another scaling, it changes once.
            if (edge.is_none() && size(last) != size(from)) || resized >= 3 {
                break;
            }
            let dt = tick.elapsed().as_secs_f32().min(0.05);
            tick = std::time::Instant::now();
            let mut p = POINT::default();
            unsafe {
                let _ = GetCursorPos(&mut p);
            }
            if let Some(m) = &mut matched {
                m.tick(p);
            }
            let found =
                screen_at(p).and_then(|(m, work)| edge_zone(p, m).map(|(z, shared)| (z, target(z, work), shared)));
            // At an edge another screen sits against, the zone counts once
            // the pointer has stayed: on its way across, it doesn't.
            let rested = match found {
                Some((z, _, true)) => {
                    let since = match at_shared {
                        Some((was, t)) if was == z => t,
                        _ => at_shared.insert((z, std::time::Instant::now())).1,
                    };
                    since.elapsed() >= SHARED_DWELL
                }
                _ => {
                    at_shared = None;
                    true
                }
            };
            let mut now = found.filter(|_| rested).map(|(z, r, _)| (z, r));
            // Near the top, away from the corners: the layouts drop down, and
            // stay while the pointer's over them.
            let mut near_top = false;
            if let Some((m, work)) = screen_at(p) {
                let k = scale_of(m);
                let sr = strip_at(m, k);
                let fx = (p.x - m.left) as f32 / (m.right - m.left).max(1) as f32;
                near_top = p.y <= m.top + (24.0 * k) as i32 && (0.2..0.8).contains(&fx);
                let over = p.x >= sr.left - 20 && p.x < sr.right + 20 && p.y < sr.bottom + (24.0 * k) as i32;
                strip_on = bar && armed && (near_top || (strip_on && over));
                if strip_on {
                    let tall = portrait(m);
                    let lit = cell_at(p, sr, k, tall);
                    if let Some((l, c)) = lit {
                        now = Some((Zone::Layout(l, c), cell_target(l, c, work, tall)));
                    }
                    want(Some(Want { m, work, k, lit }));
                } else {
                    want(None);
                }
            }
            if !armed {
                armed = found.is_none() && now.is_none() && !near_top;
                now = None;
            }
            zone = now;
            preview.tick(zone.map(|z| z.1), crate::shellmode::visible_rect(w), dt, animate);
            std::thread::sleep(pause);
        }
        drop(unsnag);
        drop(matched);
        let through = LET_THROUGH.swap(0, Ordering::Relaxed);
        if through > 0 {
            config::log(&format!("snap: let the pointer across to another screen {through} time(s) in that drag"));
        }
        want(None);
        preview.hide();
        if let (Some((z, to)), Some(from)) = (zone, start) {
            // Give Windows a moment: if it snapped the window itself, leave it so.
            std::thread::sleep(std::time::Duration::from_millis(60));
            let now = window_rect(w);
            let windows_did = unsafe { IsZoomed(w).as_bool() } || size(now) != size(last);
            if !windows_did {
                if z == Zone::Top {
                    unsafe {
                        let _ = ShowWindow(w, SW_MAXIMIZE);
                    }
                } else {
                    let mut list = snapped();
                    list.retain(|e| e.0 != window);
                    list.push((window, from, to));
                    drop(list);
                    crate::snapanim::glide(w, to);
                    // Snap Assist: other windows for the rest of the screen.
                    if let Some((m, work)) =
                        screen_at(POINT { x: (to.left + to.right) / 2, y: (to.top + to.bottom) / 2 })
                    {
                        crate::snapassist::offer(w, to, rest(z, work, portrait(m)));
                    }
                }
                config::log(&format!("snap: dragged to {z:?}"));
            }
        }
        FOLLOWING.store(false, Ordering::Release);
    });
}

/// Whether a window is being dragged right now (by its title bar).
pub(crate) fn dragging() -> bool {
    FOLLOWING.load(Ordering::Acquire)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zones_by_edge() {
        let m = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let at = |x, y| zone_at(POINT { x, y }, m, [EDGE; 4]);
        assert_eq!(at(0, 540), Some(Zone::Left));
        assert_eq!(at(1919, 540), Some(Zone::Right));
        assert_eq!(at(960, 0), Some(Zone::Top));
        assert_eq!(at(0, 50), Some(Zone::TopLeft));
        assert_eq!(at(1919, 1050), Some(Zone::BottomRight));
        assert_eq!(at(100, 0), Some(Zone::TopLeft));
        assert_eq!(at(960, 540), None);
        let work = RECT { left: 0, top: 0, right: 1920, bottom: 1032 };
        assert_eq!(target(Zone::Left, work), RECT { left: 0, top: 0, right: 960, bottom: 1032 });
        assert_eq!(target(Zone::BottomRight, work), RECT { left: 960, top: 516, right: 1920, bottom: 1032 });
        // The layouts: a third, and the strip's parts found under the pointer.
        assert_eq!(cell_target(2, 1, work, false), RECT { left: 640, top: 0, right: 1280, bottom: 1032 });
        let strip = strip_rect(m, 1.0);
        let (x, y, cw, ch) = cell_rect(5, 3, false);
        let p = POINT { x: strip.left + (x + cw / 2.0) as i32, y: strip.top + (y + ch / 2.0) as i32 };
        assert_eq!(cell_at(p, strip, 1.0, false), Some((5, 3)));
        assert_eq!(cell_at(POINT { x: strip.left + 2, y: strip.top + 2 }, strip, 1.0, false), None);
    }

    #[test]
    fn the_rest_of_the_screen() {
        let work = RECT { left: 0, top: 0, right: 1920, bottom: 1032 };
        assert_eq!(rest(Zone::Left, work, false), vec![RECT { left: 960, top: 0, right: 1920, bottom: 1032 }]);
        assert!(rest(Zone::Top, work, false).is_empty());
        let q = rest(Zone::TopLeft, work, false);
        assert_eq!(q.len(), 3);
        assert!(!q.contains(&target(Zone::TopLeft, work)));
        // Thirds: the middle one taken, the outer two left.
        let t = rest(Zone::Layout(2, 1), work, false);
        assert_eq!(t, vec![cell_target(2, 0, work, false), cell_target(2, 2, work, false)]);
    }

    #[test]
    fn zones_on_a_portrait_screen() {
        // A 1080x1920 screen standing on its end, to the right of a wide one.
        let m = RECT { left: 1920, top: -420, right: 3000, bottom: 1500 };
        let at = |x, y| zone_at(POINT { x, y }, m, [EDGE; 4]);
        assert_eq!(at(1920, 300), Some(Zone::TopHalf));
        assert_eq!(at(2999, 300), Some(Zone::TopHalf));
        assert_eq!(at(1920, 900), Some(Zone::BottomHalf));
        assert_eq!(at(2460, 1499), Some(Zone::BottomHalf));
        assert_eq!(at(2460, -420), Some(Zone::Top));
        assert_eq!(at(1920, -400), Some(Zone::TopLeft));
        assert_eq!(at(2999, 1480), Some(Zone::BottomRight));
        assert_eq!(at(1950, 1499), Some(Zone::BottomLeft));
        assert_eq!(at(2460, 540), None);
        // Against the wide screen on its left, the edge catches the pointer a
        // little further in (it would otherwise run on to the other screen).
        let shared = |x, y| zone_at(POINT { x, y }, m, [15, EDGE, EDGE, EDGE]);
        assert_eq!(shared(1932, 300), Some(Zone::TopHalf));
        assert_eq!(shared(1932, 900), Some(Zone::BottomHalf));
        assert_eq!(shared(1940, 1200), None);
        // Leaving out the shared edge: nothing there, the outer edges still count.
        let outer = outer_bands([15, EDGE, EDGE, EDGE], [true, false, false, false]);
        assert_eq!(zone_at(POINT { x: 1920, y: 300 }, m, outer), None);
        assert_eq!(zone_at(POINT { x: 1932, y: 900 }, m, outer), None);
        assert_eq!(zone_at(POINT { x: 2999, y: 300 }, m, outer), Some(Zone::TopHalf));
        assert_eq!(zone_at(POINT { x: 1920, y: -420 }, m, outer), Some(Zone::TopLeft));
        assert_eq!(bands([true, false, false, true], 1.5), [15, EDGE, EDGE, 15]);
        let work = RECT { left: 1920, top: -420, right: 3000, bottom: 1452 };
        assert_eq!(target(Zone::TopHalf, work), RECT { left: 1920, top: -420, right: 3000, bottom: 516 });
        assert_eq!(target(Zone::BottomHalf, work), RECT { left: 1920, top: 516, right: 3000, bottom: 1452 });
        // The layouts stand on their end too: thirds stack, and the strip fits.
        assert_eq!(cell_target(2, 1, work, true), RECT { left: 1920, top: 204, right: 3000, bottom: 828 });
        assert_eq!(cell_target(4, 0, work, true), RECT { left: 1920, top: -420, right: 3000, bottom: 516 });
        let strip = strip_rect(m, 1.5);
        assert!(strip.left >= m.left && strip.right <= m.right);
        let (x, y, cw, ch) = cell_rect(1, 1, true);
        let p = POINT { x: strip.left + ((x + cw / 2.0) * 1.5) as i32, y: strip.top + ((y + ch / 2.0) * 1.5) as i32 };
        assert_eq!(cell_at(p, strip, 1.5, true), Some((1, 1)));
    }
}
