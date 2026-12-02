//! Snapped windows glide into place instead of jumping there: by dragging
//! (`snapdrag`), with Win+arrows and Win+Shift+arrows (`shellmode`).
//!
//! The window's picture (taken once, as wobbly windows take theirs) is drawn
//! on a see-through window over it, and the real window is hidden (an empty
//! window region, as `wobble` does) and moved straight to its new place
//! underneath. The picture then glides and stretches from where the window
//! was to where it is now, easing out, for a fifth of a second; the real
//! window comes back under it and the picture fades off it. A key held down
//! (or pressed again) while it glides turns it towards the next place from
//! wherever it is, rather than starting over.
//!
//! Off with `snap_animation`, or with Windows' own "Animation effects" off
//! (Settings > Accessibility > Visual effects), and for windows it can't
//! hide safely (shaped ones, admin ones, very big ones, wobbling ones).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use windows::core::{w, BOOL};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::gfx::{Gfx, Layer};
use crate::shellmode::{place, visible_rect, window_rect};

static ON: AtomicBool = AtomicBool::new(true);

/// Whether snapping animates (`snap_animation`).
pub fn configure(on: bool) {
    ON.store(on, Ordering::Relaxed);
}

/// Windows' "Animation effects" (reduce motion when off).
pub(crate) fn windows_animates() -> bool {
    let mut on = BOOL(1);
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some(&mut on as *mut BOOL as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    on.as_bool()
}

/// Whether snapping (the glide, the preview and the layouts) animates.
pub fn enabled() -> bool {
    ON.load(Ordering::Relaxed) && windows_animates()
}

/// How long the glide takes, and the fade off the real window after it.
const GLIDE: Duration = Duration::from_millis(200);
const FADE: Duration = Duration::from_millis(90);

/// Fast at first, settling gently (cubic ease-out).
pub(crate) fn ease(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u
}

pub(crate) fn lerp_rect(a: RECT, b: RECT, t: f32) -> RECT {
    let l = |x: i32, y: i32| x + ((y - x) as f32 * t).round() as i32;
    RECT { left: l(a.left, b.left), top: l(a.top, b.top), right: l(a.right, b.right), bottom: l(a.bottom, b.bottom) }
}

/// The glide under way (one at a time).
struct Anim {
    id: u64,
    window: isize,
    /// Window rects: where the picture set off from, and where it's going.
    from: RECT,
    to: RECT,
    began: Instant,
    cancel: bool,
    /// The invisible border round the window (left, top, right, bottom), as
    /// it was before it was hidden: DWM's frame bounds aren't to be trusted
    /// while its region is empty.
    insets: (i32, i32, i32, i32),
}

impl Anim {
    fn now(&self) -> (RECT, f32) {
        let t = self.began.elapsed().as_secs_f32() / GLIDE.as_secs_f32();
        (lerp_rect(self.from, self.to, ease(t)), t)
    }
}

static ACTIVE: Mutex<Option<Anim>> = Mutex::new(None);
static NEXT: AtomicU64 = AtomicU64::new(1);

fn active() -> MutexGuard<'static, Option<Anim>> {
    ACTIVE.lock().unwrap_or_else(|e| e.into_inner())
}

/// While `h` is hidden under its gliding picture: the invisible border round
/// it (see `Anim::insets`), for `visible_rect`.
pub(crate) fn insets(h: HWND) -> Option<(i32, i32, i32, i32)> {
    active().as_ref().filter(|a| a.window == h.0 as isize).map(|a| a.insets)
}

fn insets_of(h: HWND) -> (i32, i32, i32, i32) {
    let (win, vis) = (window_rect(h), visible_rect(h));
    (vis.left - win.left, vis.top - win.top, win.right - vis.right, win.bottom - vis.bottom)
}

/// Whether `h` can be hidden under its picture safely.
fn can_animate(h: HWND) -> bool {
    unsafe {
        if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() || IsZoomed(h).as_bool() || crate::wobble::busy() {
            return false;
        }
        // A window that shapes itself (its own region) would lose its shape.
        let probe = CreateRectRgn(0, 0, 0, 0);
        let shaped = GetWindowRgn(h, probe) != GDI_REGION_TYPE(0);
        let _ = DeleteObject(probe.into());
        if shaped || crate::helper::window_above_us(h) {
            return false;
        }
    }
    let r = window_rect(h);
    let (w, ht) = (r.right - r.left, r.bottom - r.top);
    // Up to about a 2560x1600 window: bigger ones cost too much to redraw each frame.
    w >= 80 && ht >= 60 && (w as i64 * ht as i64) <= 5_200_000
}

/// Moves `h` so that what you see of it fills `to` (as `shellmode::place`),
/// gliding there.
pub fn glide(h: HWND, to: RECT) {
    let (l, t, r, b) = insets_of(h);
    let to_win = RECT { left: to.left - l, top: to.top - t, right: to.right + r, bottom: to.bottom + b };
    glide_to(h, to_win, || place(h, to));
}

/// Moves `h` with `apply`, which puts its window rect at `to`, with its
/// picture gliding there from where it is.
pub fn glide_to(h: HWND, to: RECT, apply: impl FnOnce()) {
    if !enabled() {
        apply();
        return;
    }
    let key = h.0 as isize;
    {
        let mut a = active();
        // Already gliding: it turns towards the new place from where its picture is.
        if let Some(an) = a.as_mut().filter(|an| an.window == key && !an.cancel) {
            (an.from, an.to, an.began) = (an.now().0, to, Instant::now());
            drop(a);
            apply();
            return;
        }
        // Another window gliding: it's put down where it's going.
        if let Some(an) = a.as_mut() {
            an.cancel = true;
        }
    }
    let waited = Instant::now();
    while active().is_some() && waited.elapsed() < Duration::from_millis(150) {
        std::thread::sleep(Duration::from_millis(4));
    }
    if active().is_some() || !can_animate(h) {
        apply();
        return;
    }
    let from = window_rect(h);
    let (w, ht) = (from.right - from.left, from.bottom - from.top);
    let Some(px) = crate::wobble::snapshot(h, w, ht) else {
        apply();
        return;
    };
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let insets = insets_of(h);
    *active() = Some(Anim { id, window: key, from, to, began: Instant::now(), cancel: false, insets });
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || run(id, key, px, (w, ht), tx));
    // Once its picture's up over it and it's hidden, it moves underneath.
    let _ = rx.recv_timeout(Duration::from_millis(150));
    apply();
}

unsafe extern "system" fn proc(hwnd: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if m == WM_NCHITTEST {
        return LRESULT(-1); // HTTRANSPARENT
    }
    DefWindowProcW(hwnd, m, wp, lp)
}

/// The picture's see-through window and what draws it.
struct Picture {
    over: HWND,
    gfx: Gfx,
    layer: Layer,
    px: Vec<u8>,
    size: (i32, i32),
    bmp: Option<windows::Win32::Graphics::Direct2D::ID2D1Bitmap>,
    gen: u32,
}

impl Picture {
    /// The picture stretched over window rect `r`, at `alpha`.
    fn frame(&mut self, r: RECT, alpha: u8) {
        let (w, h) = ((r.right - r.left).max(1), (r.bottom - r.top).max(1));
        if self.gfx.begin(&mut self.layer, w, h, 1.0).is_err() {
            return;
        }
        if self.bmp.is_none() || self.gfx.generation != self.gen {
            self.bmp = self.gfx.bitmap(self.size.0 as u32, self.size.1 as u32, &self.px).ok();
            self.gen = self.gfx.generation;
        }
        if let Some(b) = &self.bmp {
            self.gfx.painter().image(b, 0.0, 0.0, w as f32, h as f32, 1.0);
        }
        let _ = self.gfx.present(&self.layer, self.over, POINT { x: r.left, y: r.top }, w, h, alpha);
    }
}

fn pump() {
    unsafe {
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            DispatchMessageW(&msg);
        }
    }
}

fn run(id: u64, key: isize, px: Vec<u8>, size: (i32, i32), ready: mpsc::Sender<()>) {
    let window = HWND(key as *mut _);
    // Ends the glide: no longer under way and the real window back (together,
    // so a new glide can't hide it in between).
    let finish = || {
        let mut a = active();
        if a.as_ref().is_some_and(|a| a.id == id) {
            *a = None;
            crate::wobble::hide(window, false);
        }
    };
    let over = unsafe {
        GetModuleHandleW(None).ok().and_then(|m| {
            let instance: HINSTANCE = m.into();
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(proc),
                hInstance: instance,
                lpszClassName: w!("CascadeSnapGlide"),
                ..Default::default()
            };
            RegisterClassExW(&wc);
            let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            CreateWindowExW(ex, w!("CascadeSnapGlide"), w!(""), WS_POPUP, 0, 0, 1, 1, None, None, Some(instance), None)
                .ok()
        })
    };
    let (Some(over), Ok(gfx)) = (over, Gfx::new()) else {
        if let Some(o) = over {
            unsafe {
                let _ = DestroyWindow(o);
            }
        }
        // Nothing to glide with: it just moves.
        let mut a = active();
        if a.as_ref().is_some_and(|a| a.id == id) {
            *a = None;
        }
        drop(a);
        let _ = ready.send(());
        return;
    };
    let mut pic = Picture { over, gfx, layer: Layer::default(), px, size, bmp: None, gen: u32::MAX };
    let start = active().as_ref().map(|a| a.from);
    if let Some(from) = start {
        pic.frame(from, 255);
        unsafe {
            let _ = ShowWindow(over, SW_SHOWNOACTIVATE);
        }
        let mut a = active();
        if let Some(an) = a.as_mut().filter(|an| an.id == id && !an.cancel) {
            crate::wobble::hide(window, true);
            an.began = Instant::now();
        }
    }
    let _ = ready.send(());
    let began = Instant::now();
    let mut cancelled = true;
    let mut last = RECT::default();
    loop {
        let now = active().as_ref().filter(|a| a.id == id && !a.cancel).map(|a| (a.now(), a.to));
        let Some(((r, t), to)) = now else { break };
        if r != last {
            pic.frame(r, 255);
            last = r;
        }
        pump();
        if t >= 1.0 || began.elapsed() > Duration::from_secs(2) {
            last = to;
            cancelled = false;
            break;
        }
        std::thread::sleep(Duration::from_millis(6));
    }
    finish();
    if !cancelled {
        // The real window's back under it: a moment for it to draw, then the
        // picture fades off it.
        pic.frame(last, 255);
        std::thread::sleep(Duration::from_millis(16));
        let fade = Instant::now();
        loop {
            let t = fade.elapsed().as_secs_f32() / FADE.as_secs_f32();
            if t >= 1.0 {
                break;
            }
            pic.frame(last, (255.0 * (1.0 - t)) as u8);
            pump();
            std::thread::sleep(Duration::from_millis(8));
        }
    }
    unsafe {
        let _ = DestroyWindow(over);
    }
}
