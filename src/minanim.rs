//! Windows going into their taskbar button when minimised, and coming back
//! out of it when restored, in the style picked for each (`min_style`,
//! `restore_style`): Windows' shrink-and-fade, or the Mac's genie (the
//! shapes are in `minmath`).
//!
//! The Windows style flies the window's own live picture (a DWM thumbnail,
//! which Windows keeps even for a minimised window) between its place and
//! its button on a see-through window over everything. The genie draws a
//! still of the window, taken at its own size as it goes in (`capture`),
//! bent on the graphics card (`mingpu`, or a pixel line at a time on the
//! processor, `minpaint`, where the card can't), each frame put on the
//! screen whole; the still is kept for when the window comes back out. Each
//! runs on a thread of its own.
//!
//! Windows hides a window the moment it's minimised, so a thread that does
//! nothing else keeps a picture of the window in front ready (`prepare`),
//! puts it up where the window was the moment it goes (`hold`), and the
//! animation takes over from that picture: the window never blinks out.
//!
//! While it's on, Cascade switches Windows' own minimise animation off for
//! the session (it would play first, as a fade where the window is, or
//! towards Explorer's hidden taskbar), and puts it back as it was when it's
//! turned off or Cascade closes. Only the running session's setting is
//! changed, never the saved one, so a crash can't leave it off for good.

use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU8, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::{w, BOOL};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, GetDC,
    GetMonitorInfoW, GetStockObject, MonitorFromRect, MonitorFromWindow, ReleaseDC, SelectObject, UnionRect,
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLACK_BRUSH, BLENDFUNCTION, CAPTUREBLT,
    DIB_RGB_COLORS, HBITMAP, HBRUSH, HDC, HGDIOBJ, MONITORINFO, MONITOR_DEFAULTTONEAREST, SRCCOPY,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
use windows::Win32::System::Threading::{
    GetCurrentThread, GetCurrentThreadId, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::mingpu;
use crate::minmath::{self, Edge, GenieLines, Style};
use crate::minpaint::{self, Bounds, Frame, Picture};

static ON: AtomicBool = AtomicBool::new(true);
/// The styles: 0 Windows, 1 Mac.
static MIN_STYLE: AtomicU8 = AtomicU8::new(0);
static RESTORE_STYLE: AtomicU8 = AtomicU8::new(0);
/// Cascade switched Windows' own minimise animation off, and owes it back.
static TOOK_OVER: AtomicBool = AtomicBool::new(false);

fn style(into: bool) -> Style {
    let v = if into { &MIN_STYLE } else { &RESTORE_STYLE };
    if v.load(Ordering::Relaxed) == 1 {
        Style::Mac
    } else {
        Style::Windows
    }
}

/// Whether Cascade animates minimising and restoring (`min_animation`), and
/// how (`min_style`, `restore_style`: `windows` or `mac`).
pub fn configure(on: bool, min_style: &str, restore_style: &str) {
    ON.store(on, Ordering::Relaxed);
    let code = |s: &str| u8::from(Style::parse(s) == Style::Mac);
    MIN_STYLE.store(code(min_style), Ordering::Relaxed);
    RESTORE_STYLE.store(code(restore_style), Ordering::Relaxed);
    take_over(on);
    if on {
        watch();
        if MIN_STYLE.load(Ordering::Relaxed) == 1 || RESTORE_STYLE.load(Ordering::Relaxed) == 1 {
            mingpu::warm();
        }
    }
    if !on {
        // Windows minimised from now on aren't caught on their way in.
        if let Ok(mut shots) = SHOTS.lock() {
            shots.clear();
        }
    }
}

/// Gives Windows its own minimise animation back (Cascade closing).
pub fn release() {
    take_over(false);
}

fn animation_info() -> Option<bool> {
    let mut info = ANIMATIONINFO { cbSize: std::mem::size_of::<ANIMATIONINFO>() as u32, iMinAnimate: 0 };
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETANIMATION,
            info.cbSize,
            Some(&mut info as *mut _ as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
    };
    ok.then_some(info.iMinAnimate != 0)
}

fn set_animation(on: bool) {
    let mut info = ANIMATIONINFO { cbSize: std::mem::size_of::<ANIMATIONINFO>() as u32, iMinAnimate: i32::from(on) };
    unsafe {
        // The running session only (no SPIF_UPDATEINIFILE): signing out or
        // restarting brings back what's saved whatever happens to Cascade.
        let _ =
            SystemParametersInfoW(SPI_SETANIMATION, info.cbSize, Some(&mut info as *mut _ as *mut _), SPIF_SENDCHANGE);
    }
}

/// Whether the saved setting ("Animate windows when minimising and
/// maximising") is on: what to put back, even if a Cascade that crashed
/// left the session's copy off.
fn saved_animation() -> bool {
    let mut buf = [0u16; 8];
    let mut size = std::mem::size_of_val(&buf) as u32;
    let ok = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Control Panel\\Desktop\\WindowMetrics"),
            w!("MinAnimate"),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut _),
            Some(&mut size),
        ) == ERROR_SUCCESS
    };
    // Missing means Windows' default, which is on.
    !ok || buf[0] != u16::from(b'0')
}

/// Switches Windows' own animation off while Cascade plays its own (`on`),
/// or back to how it was.
fn take_over(on: bool) {
    if on == TOOK_OVER.load(Ordering::Relaxed) {
        return;
    }
    if on {
        let now = animation_info().unwrap_or(false);
        if now || saved_animation() {
            set_animation(false);
            TOOK_OVER.store(true, Ordering::Relaxed);
        }
    } else {
        set_animation(true);
        TOOK_OVER.store(false, Ordering::Relaxed);
    }
}

/// Whether Windows animates minimising itself (its animation setting on,
/// and Cascade the shell, so it asks Cascade where the button is). Off
/// while Cascade plays its own.
pub fn windows_animates() -> bool {
    animation_info().unwrap_or(false) && crate::shellmode::active()
}

/// Windows Cascade is restoring itself (`restore_from`), and when: the
/// restore event that follows mustn't play a second animation of its own.
static RESTORING: Mutex<Vec<(isize, Instant)>> = Mutex::new(Vec::new());

/// Notes that `window` is being restored; false if it already is.
fn mark_restoring(window: HWND) -> bool {
    let Ok(mut r) = RESTORING.lock() else {
        return true;
    };
    r.retain(|p| p.1.elapsed() < Duration::from_secs(2));
    if r.iter().any(|p| p.0 == window.0 as isize) {
        return false;
    }
    r.push((window.0 as isize, Instant::now()));
    true
}

/// Whether `window` was restored by `restore_from` a moment ago (forgets it).
fn take_restoring(window: HWND) -> bool {
    let Ok(mut r) = RESTORING.lock() else {
        return false;
    };
    let Some(at) = r.iter().position(|p| p.0 == window.0 as isize) else {
        return false;
    };
    r.remove(at).1.elapsed() < Duration::from_secs(2)
}

/// Restores a minimised `window` out of its taskbar `button`: its picture (the
/// DWM thumbnail Windows keeps of a minimised window) grows out of the button
/// first, and the window itself is restored only once the picture has landed
/// where it belongs, so it's never on the screen anywhere else, and only ever
/// once. A window that comes back maximised lands maximised. `restore` brings
/// it back and to the front (on the animation's thread). False, and nothing
/// done, when there's no animation to play: restore it straight away instead.
///
/// (Restoring it first and hiding it off the screen while the picture flies
/// doesn't work: Windows puts a window it's asked to restore entirely off the
/// screen back on it, in the top left corner, where it showed as a second copy.)
pub fn restore_from(window: HWND, button: RECT, restore: fn(HWND)) -> bool {
    if !ON.load(Ordering::Relaxed) || !unsafe { IsIconic(window).as_bool() } {
        return false;
    }
    let Some(place) = normal_rect(window) else {
        return false;
    };
    // Already on its way out (a second click while it flies).
    if !mark_restoring(window) {
        return true;
    }
    let w = window.0 as isize;
    std::thread::spawn(move || {
        let window = HWND(w as *mut _);
        let landed = || unsafe {
            restore(window);
            // It's under a still of itself (see `fly`) until it's back.
            for _ in 0..75 {
                if !IsIconic(window).as_bool() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(4));
            }
        };
        if !fly(window, place, button, false, style(false), landed) {
            // No picture to fly: it comes back anyway.
            landed();
        }
    });
    true
}

/// Where `window` sits when not minimised (screen pixels).
pub fn normal_rect(window: HWND) -> Option<RECT> {
    unsafe {
        let mut wp = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        GetWindowPlacement(window, &mut wp).ok()?;
        let mut r = wp.rcNormalPosition;
        // Workspace coordinates: from the main screen's work area.
        let mut work = RECT::default();
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut work as *mut _ as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        let (dx, dy) = (work.left, work.top);
        r.left += dx;
        r.right += dx;
        r.top += dy;
        r.bottom += dy;
        let minimised = wp.showCmd == SW_SHOWMINIMIZED.0 as u32 || IsIconic(window).as_bool();
        let comes_back_maximised = minimised && wp.flags.0 & WPF_RESTORETOMAXIMIZED.0 != 0;
        if wp.showCmd == SW_SHOWMAXIMIZED.0 as u32 || IsZoomed(window).as_bool() || comes_back_maximised {
            // Maximised (or to come back maximised): the work area of the
            // screen it's on. A minimised window is off every screen: the
            // one its normal place is on.
            let mon = if minimised {
                MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST)
            } else {
                MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST)
            };
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            if GetMonitorInfoW(mon, &mut mi).as_bool() {
                r = mi.rcWork;
            }
        }
        (r.right - r.left > 20 && r.bottom - r.top > 20).then_some(r)
    }
}

unsafe extern "system" fn proc(hwnd: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    DefWindowProcW(hwnd, m, wp, lp)
}

/// Plays it: `window` from `place` into `button` (`into`), or out of it
/// (a window restored some other way than `restore_from`).
pub fn play(window: HWND, place: RECT, button: RECT, into: bool) {
    if !ON.load(Ordering::Relaxed) {
        return;
    }
    // Restored by `restore_from`, which has already shown it coming out.
    if !into && take_restoring(window) {
        return;
    }
    let w = window.0 as isize;
    std::thread::spawn(move || unsafe {
        let window = HWND(w as *mut _);
        // Coming out: wait for the window to be restored, then keep it off the
        // screen while its picture grows out of the button (a DWM thumbnail
        // still shows a window off the screen), and put it back at the end:
        // it's there the moment the picture lands, not before.
        let mut place = place;
        let mut hidden_at: Option<RECT> = None;
        if !into {
            for _ in 0..25 {
                if !IsIconic(window).as_bool() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(4));
            }
            let mut r = RECT::default();
            if !IsIconic(window).as_bool() && GetWindowRect(window, &mut r).is_ok() && r.left > -10000 {
                place = r;
                let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER;
                if SetWindowPos(window, None, -32000, -32000, 0, 0, flags).is_ok() {
                    hidden_at = Some(r);
                }
            }
        }
        let put_back = || {
            if let Some(r) = hidden_at {
                let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER;
                let _ = SetWindowPos(window, None, r.left, r.top, 0, 0, flags);
            }
        };
        if !fly(window, place, button, into, style(into), put_back) {
            put_back();
        }
    });
}

fn to_rect(r: RECT) -> minmath::Rect {
    minmath::Rect::new(r.left as f32, r.top as f32, r.right as f32, r.bottom as f32)
}

/// Which side of the screen `button`'s taskbar is on.
fn edge_of(button: RECT) -> Edge {
    unsafe {
        let mon = MonitorFromRect(&button, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return Edge::Bottom;
        }
        Edge::of(to_rect(button), to_rect(mi.rcMonitor))
    }
}

/// The thumbnails a picture is drawn with: one, or the genie's slices, all of
/// the same window.
struct Thumbs(Vec<isize>);

impl Thumbs {
    fn register(over: HWND, window: HWND, n: usize) -> Option<Thumbs> {
        let mut t = Thumbs(Vec::with_capacity(n));
        for _ in 0..n {
            t.0.push(unsafe { DwmRegisterThumbnail(over, window) }.ok()?);
        }
        Some(t)
    }

    fn hide(&self, from: usize) {
        let props = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_OPACITY | DWM_TNP_VISIBLE,
            rcDestination: RECT { left: 0, top: 0, right: 1, bottom: 1 },
            opacity: 0,
            fVisible: BOOL(0),
            ..Default::default()
        };
        for &t in &self.0[from.min(self.0.len())..] {
            let _ = unsafe { DwmUpdateThumbnailProperties(t, &props) };
        }
    }

    fn show(&self, i: usize, dst: RECT, src: Option<RECT>, opacity: f32) {
        let mut flags = DWM_TNP_RECTDESTINATION | DWM_TNP_OPACITY | DWM_TNP_VISIBLE | DWM_TNP_SOURCECLIENTAREAONLY;
        if src.is_some() {
            flags |= DWM_TNP_RECTSOURCE;
        }
        let props = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: flags,
            rcDestination: dst,
            rcSource: src.unwrap_or_default(),
            opacity: (opacity * 255.0).clamp(0.0, 255.0) as u8,
            fVisible: BOOL(1),
            fSourceClientAreaOnly: BOOL(0),
        };
        let _ = unsafe { DwmUpdateThumbnailProperties(self.0[i], &props) };
    }
}

impl Drop for Thumbs {
    fn drop(&mut self) {
        for &t in &self.0 {
            let _ = unsafe { DwmUnregisterThumbnail(t) };
        }
    }
}

/// The most slices the genie is cut into when it has to be drawn with
/// thumbnails (a window restored with no still of it kept): each slice is
/// an update of its own to DWM, so few enough to fit in a frame.
const MOST_STRIPS: usize = 40;

/// Flies `window`'s picture from `place` into `button` (`into`), or out of it,
/// on a see-through window over everything, in `style`. Coming out, it then
/// leaves a still of the picture where it landed, calls `at_end` (which puts
/// the window there) under it, and fades the still away once the window has
/// had time to draw itself: an app that comes back blank for a moment (most
/// browsers and Electron apps do) is never seen blank. Blocks while it plays.
/// False (and `at_end` not called) when there's no picture to fly.
fn fly(window: HWND, place: RECT, button: RECT, into: bool, style: Style, at_end: impl FnOnce()) -> bool {
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else {
            return false;
        };
        let instance: HINSTANCE = module.into();
        register_class(instance);
        let (b, edge) = (to_rect(button), edge_of(button));
        // Going in, the window's picture has (nearly always) been held where
        // it was since the moment it went (see `hold`): it stays up until the
        // first frame is over it, so the window never blinks out first.
        let mut held = if into { take_held(window) } else { None };
        // The genie, drawn from a still: taken now going in, the one kept
        // from then coming out. Going in in the Windows style, a still is
        // taken anyway when it'll come back out as a genie.
        let mut cover = None;
        if into && (style == Style::Mac || self::style(false) == Style::Mac) {
            if let Some((pic, at, c)) = capture(window, place, instance, held.take()) {
                if style == Style::Mac && minmath::genie_fits(to_rect(at), b, edge) {
                    draw_genie(&pic, at, button, edge, true, Some(c), instance, at_end);
                    keep(window, place, at, pic);
                    return true;
                }
                keep(window, place, at, pic);
                cover = Some(c);
            }
        } else if !into {
            // Whatever the style, the still's of no more use once it's out.
            let shot = kept(window, place).filter(|_| style == Style::Mac);
            if let Some((pic, at)) = shot {
                if minmath::genie_fits(to_rect(at), b, edge) {
                    draw_genie(&pic, at, button, edge, false, None, instance, at_end);
                    return true;
                }
            }
        }
        if cover.is_none() {
            cover = held.take();
        }
        // The Windows style going in flies the held picture itself.
        if into && style == Style::Windows {
            match cover.take() {
                Some(c) if c.reaches(button) => {
                    c.fly_in(b);
                    at_end();
                    return true;
                }
                c => cover = c,
            }
        }
        let mut area = RECT::default();
        let _ = UnionRect(&mut area, &place, &button);
        let Some(over) = overlay(area, instance) else {
            return false;
        };

        let p = to_rect(place);
        // The genie, if it fits and the window's picture is the size it should be.
        let mut style = style;
        let mut thumbs = None;
        let mut source = SIZE::default();
        if style == Style::Mac && minmath::genie_fits(p, b, edge) {
            let along = if edge.rows() { p.h() } else { p.w() };
            let n = minmath::strips_for(along, MOST_STRIPS);
            if let Some(t) = Thumbs::register(over, window, n) {
                source = DwmQueryThumbnailSourceSize(t.0[0]).unwrap_or_default();
                if source.cx > 40 && source.cy > 40 {
                    thumbs = Some(t);
                }
            }
        }
        if thumbs.is_none() {
            style = Style::Windows;
            thumbs = Thumbs::register(over, window, 1);
        }
        let Some(thumbs) = thumbs else {
            let _ = DestroyWindow(over);
            return false;
        };
        // The Windows style flies the window's visible part (not its
        // see-through resize borders), from just where it was.
        let mut whole = Fit { src: None, dst: place, sure: false };
        if style == Style::Windows {
            let size = DwmQueryThumbnailSourceSize(thumbs.0[0]).unwrap_or_default();
            whole = fit(window, place, size);
        }
        let pw = to_rect(whole.dst);
        // Nothing drawn until the first frame is placed: a thumbnail not told
        // where to go shows the window at its own size in the overlay's corner.
        thumbs.hide(0);
        let under = if style == Style::Windows { above(window) } else { HWND_TOPMOST };
        let _ = SetWindowPos(over, Some(under), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
        let local = |r: minmath::Rect| RECT {
            left: r.l.round() as i32 - area.left,
            top: r.t.round() as i32 - area.top,
            right: r.r.round() as i32 - area.left,
            bottom: r.b.round() as i32 - area.top,
        };
        // A slice's share of the window, in the picture's own pixels.
        let slice = |from: f32, to: f32| {
            let (a, z) = if edge.far_first() { (from, to) } else { (1.0 - to, 1.0 - from) };
            if edge.rows() {
                let h = source.cy as f32;
                RECT { left: 0, top: (a * h).round() as i32, right: source.cx, bottom: (z * h).round() as i32 }
            } else {
                let w = source.cx as f32;
                RECT { left: (a * w).round() as i32, top: 0, right: (z * w).round() as i32, bottom: source.cy }
            }
        };
        let dur = style.secs(into);
        let began = Instant::now();
        loop {
            let t = (began.elapsed().as_secs_f32() / dur).min(1.0);
            match style {
                Style::Windows => {
                    let (r, o) = minmath::windows(pw, b, into, t);
                    thumbs.show(0, local(r), whole.src, o);
                }
                Style::Mac => {
                    // The genie's time runs from the window to the button.
                    let k = if into { t } else { 1.0 - t };
                    let (strips, o) = minmath::genie(p, b, edge, k, thumbs.0.len());
                    for (i, s) in strips.iter().enumerate() {
                        thumbs.show(i, local(s.dst), Some(slice(s.from, s.to)), o);
                    }
                    thumbs.hide(strips.len());
                }
            }
            let _ = DwmFlush();
            // The still's cover (the window as it was) is under the first frame now.
            drop(cover.take());
            if t >= 1.0 {
                break;
            }
            // Messages for the overlay (there are none to speak of).
            let mut m = MSG::default();
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&m);
            }
        }
        if into {
            at_end();
            drop(thumbs);
            let _ = DestroyWindow(over);
            return true;
        }
        // Landed: a still of it over the spot, the live picture gone, then
        // the window itself under the still.
        let still = Still::take(place, instance);
        drop(thumbs);
        let _ = DestroyWindow(over);
        at_end();
        if let Some(s) = still {
            s.fade();
        }
        true
    }
}

/// A still of a window, taken as it went into its button, for the genie
/// that brings it back out: `at` is where it was (its visible part), and
/// `place` the window's place it was taken at.
struct Shot {
    window: isize,
    place: RECT,
    at: RECT,
    pic: Picture,
}

static SHOTS: Mutex<Vec<Shot>> = Mutex::new(Vec::new());

/// The most memory the kept stills take; the oldest go first.
const SHOTS_BYTES: usize = 128 << 20;

fn keep(window: HWND, place: RECT, at: RECT, pic: Picture) {
    let Ok(mut shots) = SHOTS.lock() else { return };
    let w = window.0 as isize;
    shots.retain(|s| s.window != w && unsafe { IsWindow(Some(HWND(s.window as *mut _))).as_bool() });
    shots.push(Shot { window: w, place, at, pic });
    while shots.len() > 1 && shots.iter().map(|s| s.pic.px.len() * 4).sum::<usize>() > SHOTS_BYTES {
        shots.remove(0);
    }
}

/// The still kept of `window` and where it goes now its place is `place`
/// (forgotten: the window's about to change). None if there's none, or the
/// window's changed size since.
fn kept(window: HWND, place: RECT) -> Option<(Picture, RECT)> {
    let mut shots = SHOTS.lock().ok()?;
    let i = shots.iter().position(|s| s.window == window.0 as isize)?;
    let s = shots.remove(i);
    let size = |r: RECT| (r.right - r.left, r.bottom - r.top);
    if size(s.place) != size(place) {
        return None;
    }
    let (dx, dy) = (place.left - s.place.left, place.top - s.place.top);
    let at = RECT { left: s.at.left + dx, top: s.at.top + dy, right: s.at.right + dx, bottom: s.at.bottom + dy };
    Some((s.pic, at))
}

/// A 32-bit top-down bitmap `w` × `h` and its pixels.
unsafe fn dib(dc: HDC, w: i32, h: i32) -> Option<(HBITMAP, *mut u32)> {
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits = std::ptr::null_mut();
    let bitmap = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
    if bits.is_null() {
        let _ = DeleteObject(bitmap.into());
        return None;
    }
    Some((bitmap, bits as *mut u32))
}

/// What's on the screen in `r`, every window drawn there included (Cascade's
/// own see-through ones too), row after row.
unsafe fn grab(r: RECT) -> Option<Vec<u32>> {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if w <= 0 || h <= 0 {
        return None;
    }
    let screen = GetDC(None);
    let mem = CreateCompatibleDC(Some(screen));
    let got = dib(screen, w, h).map(|(bitmap, bits)| {
        let old = SelectObject(mem, bitmap.into());
        let ok = BitBlt(mem, 0, 0, w, h, Some(screen), r.left, r.top, SRCCOPY | CAPTUREBLT).is_ok();
        let _ = GdiFlush();
        let px = ok.then(|| std::slice::from_raw_parts(bits, (w * h) as usize).to_vec());
        SelectObject(mem, old);
        let _ = DeleteObject(bitmap.into());
        px
    });
    let _ = DeleteDC(mem);
    ReleaseDC(None, screen);
    got.flatten()
}

/// The class of the see-through windows a window's thumbnail is shown on:
/// their own black is see-through (a colour key), so only the picture shows.
fn register_class(instance: HINSTANCE) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc),
            hInstance: instance,
            hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
            lpszClassName: w!("CascadeMinAnim"),
            ..Default::default()
        };
        RegisterClassExW(&wc);
    });
}

/// A see-through window over everything covering `r`, not shown yet, for
/// thumbnails to be shown on.
unsafe fn overlay(r: RECT, instance: HINSTANCE) -> Option<HWND> {
    register_class(instance);
    let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
    let over = CreateWindowExW(
        ex,
        w!("CascadeMinAnim"),
        w!(""),
        WS_POPUP,
        r.left,
        r.top,
        r.right - r.left,
        r.bottom - r.top,
        None,
        None,
        Some(instance),
        None,
    )
    .ok()?;
    let _ = SetLayeredWindowAttributes(over, COLORREF(0), 0, LWA_COLORKEY);
    Some(over)
}

// ------------------------------------------------- the visible part --

/// How far in from each side of a window's rect (left, top, right, bottom)
/// its visible frame is: Windows 10 and 11 give most windows see-through
/// resize borders, which its thumbnail includes. Noted while the window is
/// out (a minimised window's can't be asked for): when it comes to the
/// front, after a drag, and for every window open when Cascade starts.
static INSETS: Mutex<Vec<(isize, Borders)>> = Mutex::new(Vec::new());

#[derive(Clone, Copy)]
struct Borders {
    insets: [i32; 4],
    /// Noted while it was maximised (they're not the same then).
    maximised: bool,
}

pub(crate) fn note_insets(window: HWND) {
    unsafe {
        if window.is_invalid()
            || IsIconic(window).as_bool()
            || !IsWindowVisible(window).as_bool()
            || GetAncestor(window, GA_ROOT) != window
        {
            return;
        }
        let (mut wr, mut fr) = (RECT::default(), RECT::default());
        if GetWindowRect(window, &mut wr).is_err() {
            return;
        }
        let got = DwmGetWindowAttribute(
            window,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut fr as *mut RECT as *mut c_void,
            std::mem::size_of::<RECT>() as u32,
        );
        if got.is_err() {
            return;
        }
        let ins = [fr.left - wr.left, fr.top - wr.top, wr.right - fr.right, wr.bottom - fr.bottom];
        if ins.iter().any(|v| !(0..=64).contains(v)) {
            return;
        }
        let ins = Borders { insets: ins, maximised: IsZoomed(window).as_bool() };
        let Ok(mut all) = INSETS.lock() else { return };
        let w = window.0 as isize;
        if let Some(e) = all.iter_mut().find(|e| e.0 == w) {
            e.1 = ins;
            return;
        }
        if all.len() >= 512 {
            all.retain(|e| IsWindow(Some(HWND(e.0 as *mut _))).as_bool());
            if all.len() >= 512 {
                all.remove(0);
            }
        }
        all.push((w, ins));
    }
}

fn borders(window: HWND) -> Option<Borders> {
    let all = INSETS.lock().ok()?;
    all.iter().find(|e| e.0 == window.0 as isize).map(|e| e.1)
}

/// How big the thumbnail of `window` is by all that's known of it, without
/// asking (which waits for the compositor's next frame): its visible part.
fn known_size(window: HWND, place: RECT) -> Option<SIZE> {
    let (w, h) = (place.right - place.left, place.bottom - place.top);
    let b = borders(window)?;
    if unsafe { comes_back_maximised(window) } {
        return Some(SIZE { cx: w, cy: h });
    }
    let [l, t, r, b] = (!b.maximised).then_some(b.insets)?;
    Some(SIZE { cx: w - l - r, cy: h - t - b })
}

/// Whether a minimised `window` comes back maximised.
unsafe fn comes_back_maximised(window: HWND) -> bool {
    let mut wp = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
    GetWindowPlacement(window, &mut wp).is_ok() && wp.flags.0 & WPF_RESTORETOMAXIMIZED.0 != 0
}

unsafe extern "system" fn note_each(window: HWND, _: LPARAM) -> BOOL {
    note_insets(window);
    BOOL(1)
}

/// Where a window's picture goes on the screen (`dst`) and which part of
/// its thumbnail shows there (`src`, all of it if None). `sure`: that's the
/// window's visible part exactly, no see-through border in it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Fit {
    pub src: Option<RECT>,
    pub dst: RECT,
    pub sure: bool,
}

/// The fit of a window whose place is `place` and whose thumbnail is
/// `source` big.
pub(crate) fn fit(window: HWND, place: RECT, source: SIZE) -> Fit {
    fit_with(place, source, borders(window).map(|b| b.insets))
}

/// A window's thumbnail is its visible part, without the see-through
/// borders: shown 1:1 where that was. For a maximised window that's its
/// whole place (the screen's work area, past which its borders hang), for
/// any other its place less the borders. (Measured: a 600 x 400 window's
/// thumbnail is 586 x 393. Asking for a part of it (`rcSource`) counts from
/// the corner of the window's rect, borders and all, though: cutting the
/// borders off a maximised window's put it 8 pixels down and right of
/// itself.) One that's the window's rect with its borders is cut to them.
fn fit_with(place: RECT, source: SIZE, insets: Option<[i32; 4]>) -> Fit {
    let (w, h) = (place.right - place.left, place.bottom - place.top);
    let (sx, sy) = (source.cx, source.cy);
    let near = |a: i32, b: i32| (a - b).abs() <= 2;
    let whole = |left: i32, top: i32| Fit {
        src: None,
        dst: RECT { left, top, right: left + sx, bottom: top + sy },
        sure: true,
    };
    if sx <= 40 || sy <= 40 {
        return Fit { src: None, dst: place, sure: false };
    }
    if near(sx, w) && near(sy, h) {
        return whole(place.left, place.top);
    }
    if let Some([il, it, ir, ib]) = insets {
        if near(sx, w - il - ir) && near(sy, h - it - ib) {
            return whole(place.left + il, place.top + it);
        }
        if near(sx, w + il + ir) && near(sy, h + it + ib) {
            let src = RECT { left: il, top: it, right: sx - ir, bottom: sy - ib };
            return Fit { src: Some(src), dst: place, sure: true };
        }
    }
    centred(place, source)
}

/// The fit of a window whose borders aren't known: 1:1, centred across and
/// from the top, when the thumbnail is the window's size or a little less
/// (the usual borders); stretched over its place when it's something else.
fn centred(place: RECT, src: SIZE) -> Fit {
    let (w, h) = (place.right - place.left, place.bottom - place.top);
    let one_to_one = src.cx > 40 && src.cy > 40 && src.cx <= w && src.cy <= h && w - src.cx <= 64 && h - src.cy <= 64;
    let dst = if one_to_one {
        let l = place.left + (w - src.cx) / 2;
        RECT { left: l, top: place.top, right: l + src.cx, bottom: place.top + src.cy }
    } else {
        place
    };
    Fit { src: None, dst, sure: false }
}

fn fit_centred(_: HWND, place: RECT, src: SIZE) -> Fit {
    centred(place, src)
}

/// The window a picture of `window` goes right under to be where it was: the
/// lowest of the ones always on top (Cascade's taskbars and notch among
/// them), so nothing that was over the window goes under its picture. On
/// top of them all for a window that's always on top itself, and for the
/// genie, whose still is copied off the screen (`capture`).
unsafe fn above(window: HWND) -> HWND {
    let topmost = |h: HWND| GetWindowLongPtrW(h, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0;
    if topmost(window) || style(true) == Style::Mac || style(false) == Style::Mac {
        return HWND_TOPMOST;
    }
    let mut lowest = HWND_TOPMOST;
    let mut next = GetTopWindow(None);
    // Bounded: windows can move while they're gone through.
    for _ in 0..2000 {
        let Ok(h) = next else { break };
        if topmost(h) {
            lowest = h;
        } else if IsWindowVisible(h).as_bool() {
            // The rest are under the apps (hidden ones always on top can be, too).
            break;
        }
        next = GetWindow(h, GW_HWNDNEXT);
    }
    lowest
}

// ------------------------------------------------- holding it there --

/// The window's picture (one DWM thumbnail) shown where the window was, on
/// a see-through window of its own (over `area` of the screen): what's on
/// the screen while a still is taken of it and until the first frame of its
/// way in is up in its place.
struct Cover {
    over: HWND,
    thumb: isize,
    /// Where the window sits that it's set for, and how it goes there.
    place: RECT,
    fit: Fit,
    area: RECT,
}

impl Cover {
    /// One of `window`, neither placed (`set`) nor shown (`up`) yet.
    unsafe fn ready(window: HWND, instance: HINSTANCE) -> Option<Cover> {
        let none = RECT { left: 0, top: 0, right: 1, bottom: 1 };
        let over = overlay(none, instance)?;
        let Ok(thumb) = DwmRegisterThumbnail(over, window) else {
            let _ = DestroyWindow(over);
            return None;
        };
        Some(Cover { over, thumb, place: none, fit: Fit { src: None, dst: none, sure: false }, area: none })
    }

    /// Shows `window`'s picture, placed by `fitter`, where it sits (`place`).
    unsafe fn show(
        window: HWND,
        place: RECT,
        instance: HINSTANCE,
        fitter: fn(HWND, RECT, SIZE) -> Fit,
    ) -> Option<Cover> {
        if place.right - place.left <= 40 || place.bottom - place.top <= 40 {
            return None;
        }
        let mut cover = Cover::ready(window, instance)?;
        (cover.set(window, place, place, None, fitter) && cover.up(window)).then_some(cover)
    }

    /// Sets it to go up over `place`, on a window over `area`. `size` is the
    /// thumbnail's, if it's known.
    unsafe fn set(
        &mut self,
        window: HWND,
        place: RECT,
        area: RECT,
        size: Option<SIZE>,
        fitter: fn(HWND, RECT, SIZE) -> Fit,
    ) -> bool {
        let size = size.unwrap_or_else(|| DwmQueryThumbnailSourceSize(self.thumb).unwrap_or_default());
        self.fit = fitter(window, place, size);
        if self.area != area {
            self.area = area;
            let (w, h) = (area.right - area.left, area.bottom - area.top);
            let _ = SetWindowPos(self.over, None, area.left, area.top, w, h, SWP_NOACTIVATE | SWP_NOZORDER);
        }
        self.place = place;
        self.draw(to_rect(self.fit.dst), 1.0)
    }

    /// Shows it.
    unsafe fn up(&self, window: HWND) -> bool {
        let flags = SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW;
        SetWindowPos(self.over, Some(above(window)), 0, 0, 0, 0, flags).is_ok()
    }

    /// Whether `button` is within what the picture's window covers.
    fn reaches(&self, button: RECT) -> bool {
        let a = self.area;
        button.left >= a.left && button.top >= a.top && button.right <= a.right && button.bottom <= a.bottom
    }

    /// The picture at `r` (screen pixels), `opacity` solid.
    unsafe fn draw(&self, r: minmath::Rect, opacity: f32) -> bool {
        let mut flags = DWM_TNP_RECTDESTINATION | DWM_TNP_OPACITY | DWM_TNP_VISIBLE | DWM_TNP_SOURCECLIENTAREAONLY;
        if self.fit.src.is_some() {
            flags |= DWM_TNP_RECTSOURCE;
        }
        let props = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: flags,
            rcDestination: RECT {
                left: r.l.round() as i32 - self.area.left,
                top: r.t.round() as i32 - self.area.top,
                right: r.r.round() as i32 - self.area.left,
                bottom: r.b.round() as i32 - self.area.top,
            },
            rcSource: self.fit.src.unwrap_or_default(),
            opacity: (opacity * 255.0).clamp(0.0, 255.0) as u8,
            fVisible: BOOL(1),
            fSourceClientAreaOnly: BOOL(0),
        };
        DwmUpdateThumbnailProperties(self.thumb, &props).is_ok()
    }

    /// Flies the picture into `button` in the Windows style, then it goes.
    /// The very picture that's been up since the window went: there's no
    /// second one to wait for, or to swap it with. Blocks while it plays.
    unsafe fn fly_in(self, button: minmath::Rect) {
        let from = to_rect(self.fit.dst);
        let dur = Style::Windows.secs(true);
        let began = Instant::now();
        loop {
            let t = (began.elapsed().as_secs_f32() / dur).min(1.0);
            let (r, o) = minmath::windows(from, button, true, t);
            self.draw(r, o);
            let _ = DwmFlush();
            if t >= 1.0 {
                break;
            }
        }
    }
}

impl Drop for Cover {
    fn drop(&mut self) {
        unsafe {
            // The picture's gone from the screen at the next frame either way.
            let _ = DwmUnregisterThumbnail(self.thumb);
            if GetWindowThreadProcessId(self.over, None) == GetCurrentThreadId() {
                let _ = DestroyWindow(self.over);
            } else {
                // Held by the watching thread (see `hold`): only it can destroy its window.
                let _ = PostMessageW(Some(self.over), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }
}

/// Windows' pictures held where they were the moment they went into their
/// buttons (see `hold`), and the windows whose animation has already begun
/// without one (`claimed`: a picture held for them now would be left behind).
struct Holding {
    held: Vec<(isize, Cover, Instant)>,
    claimed: Vec<(isize, Instant)>,
    /// The windows that have gone into their buttons and aren't back out, and
    /// whether each one's way in has begun (see `begin`): Windows tells of
    /// a window going more than once.
    gone: Vec<(isize, bool)>,
}

impl Holding {
    /// `window` has gone into its button.
    fn went(&mut self, window: isize) {
        if self.gone.len() >= 512 {
            self.gone.retain(|g| unsafe { IsWindow(Some(HWND(g.0 as *mut _))) }.as_bool());
        }
        if !self.gone.iter().any(|g| g.0 == window) {
            self.gone.push((window, false));
        }
    }

    /// `window` is out again.
    fn back(&mut self, window: isize) {
        self.gone.retain(|g| g.0 != window);
    }
}

// SAFETY: a Cover is two handles; it's destroyed through its own thread (see its Drop).
unsafe impl Send for Holding {}

static HOLDING: Mutex<Holding> = Mutex::new(Holding { held: Vec::new(), claimed: Vec::new(), gone: Vec::new() });
/// The watching thread's window (see `watch`).
static WATCHER: AtomicIsize = AtomicIsize::new(0);
const WM_HOLD: u32 = WM_APP + 1;
const WM_PREPARE: u32 = WM_APP + 2;
const TIMER_EXPIRE: usize = 1;
const TIMER_SETTLED: usize = 2;
const EVENT_SYSTEM_FOREGROUND: u32 = 0x0003;
const EVENT_SYSTEM_MOVESIZEEND: u32 = 0x000B;
const EVENT_SYSTEM_MINIMIZESTART: u32 = 0x0016;
const EVENT_SYSTEM_MINIMIZEEND: u32 = 0x0017;
const EVENT_OBJECT_REORDER: u32 = 0x8004;
const EVENT_OBJECT_LOCATIONCHANGE: u32 = 0x800B;

/// Whether Cascade's taskbars are there to take minimised windows in
/// (set by the taskbar's owner): a window going with no button to go into
/// isn't held.
static DOCKED: AtomicBool = AtomicBool::new(false);

pub fn set_docked(on: bool) {
    DOCKED.store(on, Ordering::Relaxed);
    look_again();
}

/// Something may now fill a screen, or no longer does: the picture kept
/// ready of the window in front (`prepare`) goes, or is made.
pub fn look_again() {
    let watcher = WATCHER.load(Ordering::Relaxed);
    if watcher != 0 {
        let _ = unsafe { PostMessageW(Some(HWND(watcher as *mut _)), WM_PREPARE, WPARAM(0), LPARAM(0)) };
    }
}

/// Starts the thread that holds a minimising window's picture where it was
/// the moment it goes (see `hold`), and notes windows' borders (`note_insets`).
///
/// Windows hides a window the moment it's minimised (its own animation is
/// off while Cascade's runs), then has the app hear of its new size, and only
/// once the app is done with that says it was minimised
/// (`EVENT_SYSTEM_MINIMIZESTART`): with an app that takes a while (Unreal
/// Editor: a tenth of a second), the window was long gone before Cascade put
/// its picture back up. What Windows says as it hides it, before the app
/// hears anything, is that the windows' order changed
/// (`EVENT_OBJECT_REORDER`: a minimised window goes under the others), so
/// that's what this thread goes by. Making a picture takes a frame or two
/// too, so the front window's is made beforehand (`prepare`): put up at once,
/// it's there in the same frame the window goes.
fn watch() {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, Ordering::Relaxed) {
        return;
    }
    std::thread::spawn(|| unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        let Ok(module) = GetModuleHandleW(None) else {
            return;
        };
        let instance: HINSTANCE = module.into();
        register_class(instance);
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(watch_proc),
            hInstance: instance,
            lpszClassName: w!("CascadeMinWatch"),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let made = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("CascadeMinWatch"),
            w!(""),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(instance),
            None,
        );
        let Ok(hwnd) = made else { return };
        WATCHER.store(hwnd.0 as isize, Ordering::Relaxed);
        let ranges = [
            (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
            (EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZEEND),
            (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
            (EVENT_OBJECT_REORDER, EVENT_OBJECT_REORDER),
        ];
        for (lo, hi) in ranges {
            // Cascade's own windows too (Settings, Files): they go in like any other.
            let _ = SetWinEventHook(lo, hi, None, Some(watch_event), 0, 0, WINEVENT_OUTOFCONTEXT);
        }
        let _ = EnumWindows(Some(note_each), LPARAM(0));
        prepare(GetForegroundWindow());
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            DispatchMessageW(&m);
        }
    });
}

unsafe extern "system" fn watch_event(
    _: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    object: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    // OBJID_WINDOW / CHILDID_SELF: the window itself.
    if object != 0 || child != 0 {
        return;
    }
    match event {
        EVENT_OBJECT_REORDER => {
            // One seen out before (its borders are known) and now gone. (One
            // that's been in its button all along can be reordered too.)
            if IsIconic(hwnd).as_bool() && borders(hwnd).is_some() && hold(hwnd) {
                crate::msg::post(crate::msg::MINIMISING, hwnd.0 as usize, 0);
            }
        }
        EVENT_OBJECT_LOCATIONCHANGE => {
            // Its picture's set again once it has stopped moving.
            if READY.with(|r| r.try_borrow().is_ok_and(|r| r.as_ref().is_some_and(|r| r.0 == hwnd.0 as isize))) {
                let watcher = HWND(WATCHER.load(Ordering::Relaxed) as *mut _);
                let _ = SetTimer(Some(watcher), TIMER_SETTLED, 100, None);
            }
        }
        EVENT_SYSTEM_MINIMIZESTART => {
            if !hold(hwnd) {
                // Not one to show, or not now: it's gone all the same.
                if let Ok(mut h) = HOLDING.lock() {
                    h.went(hwnd.0 as isize);
                }
            }
        }
        EVENT_SYSTEM_FOREGROUND | EVENT_SYSTEM_MOVESIZEEND | EVENT_SYSTEM_MINIMIZEEND => {
            if event == EVENT_SYSTEM_MINIMIZEEND || !IsIconic(hwnd).as_bool() {
                if let Ok(mut h) = HOLDING.lock() {
                    h.back(hwnd.0 as isize);
                }
            }
            note_insets(hwnd);
            prepare(GetForegroundWindow());
        }
        _ => {}
    }
}

unsafe extern "system" fn watch_proc(hwnd: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_HOLD => {
            hold(HWND(wp.0 as *mut _));
            LRESULT(1)
        }
        WM_PREPARE => {
            prepare(GetForegroundWindow());
            LRESULT(0)
        }
        WM_TIMER if wp.0 == TIMER_SETTLED => {
            let _ = KillTimer(Some(hwnd), TIMER_SETTLED);
            note_insets(GetForegroundWindow());
            prepare(GetForegroundWindow());
            LRESULT(0)
        }
        WM_TIMER if wp.0 == TIMER_EXPIRE => {
            // Pictures nobody came for (a window that turned out to have no
            // button, or wasn't minimised after all) go.
            let gone = HOLDING.lock().map(|mut h| {
                h.held.retain(|e| e.2.elapsed() < Duration::from_millis(600));
                h.claimed.retain(|e| e.1.elapsed() < Duration::from_millis(250));
                h.held.is_empty() && h.claimed.is_empty()
            });
            if gone.unwrap_or(true) {
                let _ = KillTimer(Some(hwnd), TIMER_EXPIRE);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, m, wp, lp),
    }
}

/// Whether `window` going into its button is Cascade's to show.
unsafe fn ours_to_show(window: HWND) -> bool {
    if !ON.load(Ordering::Relaxed)
        || !DOCKED.load(Ordering::Relaxed)
        || window.is_invalid()
        || GetAncestor(window, GA_ROOT) != window
    {
        return false;
    }
    let ex = GetWindowLongPtrW(window, GWL_EXSTYLE) as u32;
    // A tool window has no taskbar button to go into.
    (ex & WS_EX_TOOLWINDOW.0 == 0 || ex & WS_EX_APPWINDOW.0 != 0) && !windows_animates()
}

/// Whether `window` covers its whole screen, taskbar and all (a maximised
/// one with its frame on doesn't count: with the taskbar hidden away that's
/// just the room it has).
unsafe fn fills_screen(window: HWND) -> bool {
    let style = GetWindowLongPtrW(window, GWL_STYLE) as u32;
    if IsZoomed(window).as_bool() && style & (WS_CAPTION.0 | WS_THICKFRAME.0) != 0 {
        return false;
    }
    let mut r = RECT::default();
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    if GetWindowRect(window, &mut r).is_err()
        || !GetMonitorInfoW(MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool()
    {
        return false;
    }
    let m = mi.rcMonitor;
    r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom
}

/// `place` and the whole screen it's on: a picture on a window over all of it
/// can fly to its button there (`Cover::fly_in`).
unsafe fn screen_around(place: RECT) -> RECT {
    let mut area = place;
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    if GetMonitorInfoW(MonitorFromRect(&place, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() {
        let _ = UnionRect(&mut area, &place, &mi.rcMonitor);
    }
    area
}

thread_local! {
    /// The picture of the window in front, made and not shown (see `prepare`).
    static READY: RefCell<Option<(isize, Cover, Moves)>> = const { RefCell::new(None) };
}

/// Hears when the window a picture's ready for moves (being maximised, or
/// snapped, says nothing else), while it's kept.
struct Moves(HWINEVENTHOOK);

impl Moves {
    unsafe fn of(window: HWND) -> Moves {
        let mut pid = 0u32;
        let thread = GetWindowThreadProcessId(window, Some(&mut pid));
        let e = EVENT_OBJECT_LOCATIONCHANGE;
        Moves(SetWinEventHook(e, e, None, Some(watch_event), pid, thread, WINEVENT_OUTOFCONTEXT))
    }
}

impl Drop for Moves {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            let _ = unsafe { UnhookWinEvent(self.0) };
        }
    }
}

/// Has a picture of `window`, now in front, ready to go up the moment it's
/// minimised (see `hold`): made, and set to go where the window is now. All
/// of that waits on the compositor, a frame or so each, which is a blink once
/// the window's gone. None of one that fills its screen: a game, whose frames
/// Windows may be putting straight on the screen, is best left well alone. On
/// the watching thread.
unsafe fn prepare(window: HWND) {
    READY.with(|ready| {
        // (Taken already: called again from within, by a message sent meanwhile.)
        let Ok(mut ready) = ready.try_borrow_mut() else {
            return;
        };
        if !ON.load(Ordering::Relaxed) || !DOCKED.load(Ordering::Relaxed) || fills_screen(window) {
            *ready = None;
            return;
        }
        let w = window.0 as isize;
        // The taskbar, a menu, a pop-up: the window before is still the one.
        if !ours_to_show(window) || !IsWindowVisible(window).as_bool() || IsIconic(window).as_bool() {
            return;
        }
        let Some(place) = normal_rect(window) else {
            return;
        };
        if !ready.as_ref().is_some_and(|r| r.0 == w) {
            *ready = None;
            let Ok(module) = GetModuleHandleW(None) else {
                return;
            };
            *ready = Cover::ready(window, module.into()).map(|c| (w, c, Moves::of(window)));
        }
        if let Some((_, c, _)) = ready.as_mut().filter(|r| r.1.place != place) {
            c.set(window, place, screen_around(place), None, fit);
        }
    });
}

/// Puts `window`'s picture back up where it was as it's minimised, until its
/// animation takes it (`take_held`) or a moment has passed. Once each time it
/// goes; whether it did. On the watching thread.
unsafe fn hold(window: HWND) -> bool {
    if !ours_to_show(window) {
        return false;
    }
    let w = window.0 as isize;
    // Locked while it's made, so the animation finds it once it's there.
    let Ok(mut h) = HOLDING.lock() else {
        return false;
    };
    h.claimed.retain(|e| e.1.elapsed() < Duration::from_millis(250));
    if h.gone.iter().any(|g| g.0 == w) || h.held.iter().any(|e| e.0 == w) || h.claimed.iter().any(|e| e.0 == w) {
        return false;
    }
    let Some(place) = normal_rect(window) else {
        return false;
    };
    let Ok(module) = GetModuleHandleW(None) else {
        return false;
    };
    let ready = READY.with(|r| r.try_borrow_mut().ok()?.take_if(|r| r.0 == w)).map(|r| r.1);
    let cover = match ready {
        // It may have been moved or maximised since it was set.
        Some(mut c) => {
            let set = c.place == place || c.set(window, place, screen_around(place), known_size(window, place), fit);
            (set && c.up(window)).then_some(c)
        }
        None => Cover::show(window, place, module.into(), fit),
    };
    let Some(cover) = cover else { return false };
    h.went(w);
    h.held.push((w, cover, Instant::now()));
    drop(h);
    let watcher = HWND(WATCHER.load(Ordering::Relaxed) as *mut _);
    let _ = SetTimer(Some(watcher), TIMER_EXPIRE, 100, None);
    true
}

/// `window` is going into its button: whether its way in is still to begin
/// (Windows tells of it more than once: see `watch`).
pub fn begin(window: HWND) -> bool {
    let Ok(mut h) = HOLDING.lock() else {
        return true;
    };
    let w = window.0 as isize;
    match h.gone.iter_mut().find(|g| g.0 == w) {
        Some(g) => !std::mem::replace(&mut g.1, true),
        // Not held. Without the watching thread nothing would forget it again.
        None => {
            if WATCHER.load(Ordering::Relaxed) != 0 {
                h.gone.push((w, true));
            }
            true
        }
    }
}

/// Holds `window`'s picture before it's minimised: Windows asks the shell
/// where its button is (`HSHELL_GETMINRECT`) while the window is still on
/// the screen, and waits for the answer.
pub fn hold_now(window: HWND) {
    let watcher = WATCHER.load(Ordering::Relaxed);
    if watcher == 0 || !ON.load(Ordering::Relaxed) || unsafe { IsIconic(window).as_bool() } {
        return;
    }
    unsafe {
        let mut r = 0usize;
        let _ = SendMessageTimeoutW(
            HWND(watcher as *mut _),
            WM_HOLD,
            WPARAM(window.0 as usize),
            LPARAM(0),
            SMTO_NORMAL | SMTO_ABORTIFHUNG,
            60,
            Some(&mut r),
        );
    }
}

/// The picture held of `window` as it went, if there is one; either way, no
/// picture is held for it from now on (its animation has begun).
fn take_held(window: HWND) -> Option<Cover> {
    let mut h = HOLDING.lock().ok()?;
    let w = window.0 as isize;
    h.claimed.push((w, Instant::now()));
    let watcher = HWND(WATCHER.load(Ordering::Relaxed) as *mut _);
    if !watcher.is_invalid() {
        let _ = unsafe { SetTimer(Some(watcher), TIMER_EXPIRE, 100, None) };
    }
    let i = h.held.iter().position(|e| e.0 == w)?;
    Some(h.held.remove(i).1)
}

/// `window` was minimised but won't be animated (it has no button): its
/// held picture goes.
pub fn let_go(window: HWND) {
    drop(take_held(window));
}

/// How round the corners of a still of `window` are: Windows 11 rounds a
/// window's, not a maximised one's.
unsafe fn corner_radius(window: HWND) -> f32 {
    let dpi = GetDpiForWindow(window).max(96) as f32;
    if comes_back_maximised(window) {
        0.0
    } else {
        8.0 * dpi / 96.0
    }
}

/// Takes a still of a minimised `window` whose place is `place`, at its own
/// size: the screen where its picture is held (`held`, or shown now). The
/// still, where on the screen it is, and the picture still showing it there.
unsafe fn capture(
    window: HWND,
    place: RECT,
    instance: HINSTANCE,
    held: Option<Cover>,
) -> Option<(Picture, RECT, Cover)> {
    let cover = match held {
        Some(c) => c,
        None => {
            let c = Cover::show(window, place, instance, fit)?;
            let _ = DwmFlush();
            c
        }
    };
    if !cover.fit.sure {
        // Its borders aren't known: told apart from what's behind instead.
        drop(cover);
        return capture_by_difference(window, place, instance);
    }
    let _ = DwmFlush();
    let at = cover.fit.dst;
    let (w, h) = ((at.right - at.left) as usize, (at.bottom - at.top) as usize);
    let with = grab(at)?;
    let pic = minpaint::cut(&with, w, Bounds { l: 0, t: 0, r: w, b: h }, corner_radius(window));
    Some((pic, at, cover))
}

/// A still of a window whose borders aren't known: its picture is shown
/// 1:1 where it was, and the screen copied there, with and without it, to
/// tell the window from its see-through edges.
unsafe fn capture_by_difference(window: HWND, place: RECT, instance: HINSTANCE) -> Option<(Picture, RECT, Cover)> {
    let (w, h) = (place.right - place.left, place.bottom - place.top);
    if w <= 40 || h <= 40 {
        return None;
    }
    // What's there without it (the window's already gone from the screen
    // by the next frame).
    let _ = DwmFlush();
    let without = grab(place)?;
    let cover = Cover::show(window, place, instance, fit_centred)?;
    let _ = DwmFlush();
    let _ = DwmFlush();
    let with = grab(place)?;
    let d = cover.fit.dst;
    let within = Bounds {
        l: (d.left - place.left) as usize,
        t: (d.top - place.top) as usize,
        r: (d.right - place.left) as usize,
        b: (d.bottom - place.top) as usize,
    };
    let dpi = GetDpiForWindow(window).max(96) as f32;
    let found = minpaint::trim(&with, &without, w as usize, within, (24.0 * dpi / 96.0) as usize);
    let pic = minpaint::cut(&with, w as usize, found, corner_radius(window));
    let at = RECT {
        left: place.left + found.l as i32,
        top: place.top + found.t as i32,
        right: place.left + found.r as i32,
        bottom: place.top + found.b as i32,
    };
    Some((pic, at, cover))
}

/// A see-through window over everything that shows a picture drawn into its
/// own pixels, each frame handed to Windows whole (no part of one shown with
/// part of another).
struct Canvas {
    hwnd: HWND,
    mem: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
    at: POINT,
    size: SIZE,
}

impl Canvas {
    unsafe fn new(r: RECT, instance: HINSTANCE) -> Option<Canvas> {
        let size = SIZE { cx: r.right - r.left, cy: r.bottom - r.top };
        if size.cx <= 0 || size.cy <= 0 {
            return None;
        }
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc),
            hInstance: instance,
            lpszClassName: w!("CascadeMinCanvas"),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let screen = GetDC(None);
        let made = dib(screen, size.cx, size.cy);
        let mem = CreateCompatibleDC(Some(screen));
        ReleaseDC(None, screen);
        let Some((bitmap, bits)) = made else {
            let _ = DeleteDC(mem);
            return None;
        };
        let old = SelectObject(mem, bitmap.into());
        let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let hwnd = CreateWindowExW(
            ex,
            w!("CascadeMinCanvas"),
            w!(""),
            WS_POPUP,
            r.left,
            r.top,
            size.cx,
            size.cy,
            None,
            None,
            Some(instance),
            None,
        )
        .unwrap_or_default();
        let canvas = Canvas { hwnd, mem, bitmap, old, bits, at: POINT { x: r.left, y: r.top }, size };
        (!hwnd.is_invalid()).then_some(canvas)
    }

    fn frame(&mut self) -> Frame<'_> {
        let (w, h) = (self.size.cx as usize, self.size.cy as usize);
        // The bitmap's own pixels, ours alone while it lives.
        let px = unsafe { std::slice::from_raw_parts_mut(self.bits, w * h) };
        Frame { px, w, h, x: self.at.x, y: self.at.y }
    }

    /// Puts what's drawn on the screen, `alpha` solid; only `dirty` (in the
    /// canvas's pixels) changed since the last time, if given.
    unsafe fn present(&self, alpha: f32, dirty: Option<Bounds>) {
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: (alpha * 255.0).clamp(0.0, 255.0) as u8,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let rect = dirty.map(|d| RECT { left: d.l as i32, top: d.t as i32, right: d.r as i32, bottom: d.b as i32 });
        let info = UPDATELAYEREDWINDOWINFO {
            cbSize: std::mem::size_of::<UPDATELAYEREDWINDOWINFO>() as u32,
            hdcDst: HDC::default(),
            pptDst: &self.at,
            psize: &self.size,
            hdcSrc: self.mem,
            pptSrc: &POINT { x: 0, y: 0 },
            crKey: COLORREF(0),
            pblend: &blend,
            dwFlags: ULW_ALPHA,
            prcDirty: rect.as_ref().map_or(std::ptr::null(), |r| r as *const RECT),
        };
        let _ = UpdateLayeredWindowIndirect(self.hwnd, &info);
    }

    unsafe fn show(&self) {
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW;
        let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, flags);
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
            SelectObject(self.mem, self.old);
            let _ = DeleteDC(self.mem);
            let _ = DeleteObject(self.bitmap.into());
        }
    }
}

/// Plays the genie with the still `pic` of the window, which sits at `at`
/// when it's out, into `button` past `edge` (`into`) or out of it. Going in,
/// `cover` (the window shown where it was) goes once the first frame is up
/// over it, and `at_end` is called at the end. Coming out, the last frame
/// (the still where the window goes) is held while `at_end` puts the window
/// under it and it draws itself, then faded away: an app that comes back
/// blank for a moment (most browsers and Electron apps do) is never seen
/// blank. Blocks while it plays.
#[allow(clippy::too_many_arguments)]
unsafe fn draw_genie(
    pic: &Picture,
    at: RECT,
    button: RECT,
    edge: Edge,
    into: bool,
    mut cover: Option<Cover>,
    instance: HINSTANCE,
    at_end: impl FnOnce(),
) {
    let mut area = RECT::default();
    let _ = UnionRect(&mut area, &at, &button);
    // On the graphics card when it can: a frame every refresh, however big
    // the window. The processor's canvas below is the fallback.
    if let Some(genie) = mingpu::Genie::new(pic, area) {
        gpu_genie(genie, at, button, edge, into, cover, at_end);
        return;
    }
    let Some(mut canvas) = Canvas::new(area, instance) else {
        drop(cover);
        at_end();
        return;
    };
    let (p, b) = (to_rect(at), to_rect(button));
    let dur = Style::Mac.secs(into);
    let began = Instant::now();
    let mut last: Option<Bounds> = None;
    let mut first = true;
    loop {
        let t = (began.elapsed().as_secs_f32() / dur).min(1.0);
        // The genie's time runs from the window to the button.
        let k = if into { t } else { 1.0 - t };
        let mut frame = canvas.frame();
        minpaint::clear(&mut frame, last);
        let drew = minpaint::genie(pic, p, b, edge, k, &mut frame);
        let dirty = if first { None } else { Bounds::union(last, drew) };
        canvas.present(minmath::GenieLines::opacity(k), dirty);
        last = drew;
        if first {
            canvas.show();
            first = false;
        }
        let _ = DwmFlush();
        // The window as it was is under the first frame now.
        drop(cover.take());
        if t >= 1.0 {
            break;
        }
        let mut m = MSG::default();
        while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
            DispatchMessageW(&m);
        }
    }
    at_end();
    if into {
        return;
    }
    // Landed: the window's under its still. Let it draw, then fade the still.
    for _ in 0..4 {
        let _ = DwmFlush();
    }
    let fade = 0.12;
    let began = Instant::now();
    loop {
        let t = (began.elapsed().as_secs_f32() / fade).min(1.0);
        canvas.present(1.0 - t, None);
        let _ = DwmFlush();
        if t >= 1.0 {
            break;
        }
    }
}

/// `draw_genie` on the graphics card (see `mingpu`): each frame drawn for
/// the screen refresh it's shown at, the clock started once the first is up
/// (it's the window just as it was, or nothing coming out, so the hand-off
/// from `cover` can't be seen).
unsafe fn gpu_genie(
    mut genie: mingpu::Genie,
    at: RECT,
    button: RECT,
    edge: Edge,
    into: bool,
    mut cover: Option<Cover>,
    at_end: impl FnOnce(),
) {
    let (p, b) = (to_rect(at), to_rect(button));
    let dur = Style::Mac.secs(into);
    let mut began: Option<Instant> = None;
    let mut ok = true;
    loop {
        genie.wait();
        let t = began.map_or(0.0, |s| (s.elapsed().as_secs_f32() / dur).min(1.0));
        // The genie's time runs from the window to the button.
        let k = if into { t } else { 1.0 - t };
        if !genie.frame(p, b, edge, k, GenieLines::opacity(k)) {
            ok = false;
            break;
        }
        if began.is_none() {
            // On the screen by the compositor's next frame or the one after:
            // then the window as it was can go from under it.
            let _ = DwmFlush();
            let _ = DwmFlush();
            drop(cover.take());
            began = Some(Instant::now());
            continue;
        }
        if t >= 1.0 {
            break;
        }
        let mut m = MSG::default();
        while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
            DispatchMessageW(&m);
        }
    }
    drop(cover.take());
    at_end();
    if into || !ok {
        return;
    }
    // Landed: the window's under its still. Let it draw, then fade the still.
    for _ in 0..4 {
        let _ = DwmFlush();
    }
    let fade = 0.12;
    let began = Instant::now();
    loop {
        genie.wait();
        let t = (began.elapsed().as_secs_f32() / fade).min(1.0);
        if !genie.refade(1.0 - t) || t >= 1.0 {
            break;
        }
    }
    // The last, empty frame on the screen before the window goes.
    let _ = DwmFlush();
}

/// A copy of what's on the screen in a rect, shown over it in a window of
/// its own: what the restoring window's picture looked like as it landed,
/// held while the window itself comes back and draws under it.
struct Still {
    hwnd: HWND,
    mem: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    at: POINT,
    size: SIZE,
}

impl Still {
    unsafe fn take(r: RECT, instance: HINSTANCE) -> Option<Still> {
        let size = SIZE { cx: r.right - r.left, cy: r.bottom - r.top };
        if size.cx <= 0 || size.cy <= 0 {
            return None;
        }
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc),
            hInstance: instance,
            lpszClassName: w!("CascadeMinStill"),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let screen = GetDC(None);
        let bitmap = CreateCompatibleBitmap(screen, size.cx, size.cy);
        if bitmap.is_invalid() {
            ReleaseDC(None, screen);
            return None;
        }
        let mem = CreateCompatibleDC(Some(screen));
        let old = SelectObject(mem, bitmap.into());
        let _ = BitBlt(mem, 0, 0, size.cx, size.cy, Some(screen), r.left, r.top, SRCCOPY | CAPTUREBLT);
        ReleaseDC(None, screen);
        let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let made = CreateWindowExW(
            ex,
            w!("CascadeMinStill"),
            w!(""),
            WS_POPUP,
            r.left,
            r.top,
            size.cx,
            size.cy,
            None,
            None,
            Some(instance),
            None,
        );
        let at = POINT { x: r.left, y: r.top };
        let still = Still { hwnd: made.unwrap_or_default(), mem, bitmap, old, at, size };
        if still.hwnd.is_invalid() || !still.show(255) {
            return None; // dropped: cleans up
        }
        // Over the picture it copies (both are always on top: the one shown last wins).
        let _ = SetWindowPos(
            still.hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        let _ = DwmFlush();
        Some(still)
    }

    unsafe fn show(&self, alpha: u8) -> bool {
        let blend =
            BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: alpha, AlphaFormat: 0 };
        UpdateLayeredWindow(
            self.hwnd,
            None,
            Some(&self.at),
            Some(&self.size),
            Some(self.mem),
            Some(&POINT { x: 0, y: 0 }),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        )
        .is_ok()
    }

    /// Lets the window under it draw (a few frames), then fades it away.
    unsafe fn fade(self) {
        for _ in 0..4 {
            let _ = DwmFlush();
        }
        let dur = 0.12;
        let began = Instant::now();
        loop {
            let t = (began.elapsed().as_secs_f32() / dur).min(1.0);
            let _ = self.show((255.0 * (1.0 - t)) as u8);
            let _ = DwmFlush();
            if t >= 1.0 {
                break;
            }
        }
    }
}

impl Drop for Still {
    fn drop(&mut self) {
        unsafe {
            if !self.hwnd.is_invalid() {
                let _ = DestroyWindow(self.hwnd);
            }
            SelectObject(self.mem, self.old);
            let _ = DeleteDC(self.mem);
            let _ = DeleteObject(self.bitmap.into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLACE: RECT = RECT { left: 100, top: 50, right: 916, bottom: 657 };
    const BORDERS: [i32; 4] = [8, 0, 8, 8];

    #[test]
    fn goes_inside_the_borders() {
        // The thumbnail's the window without its see-through borders.
        let f = fit_with(PLACE, SIZE { cx: 800, cy: 599 }, Some(BORDERS));
        assert_eq!(f, Fit { src: None, dst: RECT { left: 108, top: 50, right: 908, bottom: 649 }, sure: true });
    }

    #[test]
    fn a_maximised_window_fills_its_work_area() {
        // Its place is the work area; its borders hang off the screen, and
        // aren't in its thumbnail. They may have been noted before it was
        // maximised, or never: it's all of its place whatever they are.
        let work = RECT { left: 0, top: 0, right: 1920, bottom: 1032 };
        for borders in [Some([8; 4]), Some(BORDERS), None] {
            let f = fit_with(work, SIZE { cx: 1920, cy: 1032 }, borders);
            assert_eq!(f, Fit { src: None, dst: work, sure: true });
        }
    }

    #[test]
    fn a_thumbnail_with_its_borders_is_cut_to_them() {
        let work = RECT { left: 0, top: 0, right: 1920, bottom: 1032 };
        let f = fit_with(work, SIZE { cx: 1936, cy: 1048 }, Some([8; 4]));
        let src = Some(RECT { left: 8, top: 8, right: 1928, bottom: 1040 });
        assert_eq!(f, Fit { src, dst: work, sure: true });
    }

    #[test]
    fn unknown_borders_are_guessed_or_stretched() {
        // Borders not known: the usual ones, for a thumbnail a little smaller.
        let f = fit_with(PLACE, SIZE { cx: 800, cy: 599 }, None);
        assert_eq!(f, Fit { src: None, dst: RECT { left: 108, top: 50, right: 908, bottom: 649 }, sure: false });
        // A thumbnail of some other size.
        let f = fit_with(PLACE, SIZE { cx: 400, cy: 300 }, Some(BORDERS));
        assert_eq!(f, Fit { src: None, dst: PLACE, sure: false });
        // A window with no borders at all: the thumbnail's all of it.
        let f = fit_with(PLACE, SIZE { cx: 816, cy: 607 }, Some([0; 4]));
        assert_eq!(f, Fit { src: None, dst: PLACE, sure: true });
    }

    /// A plain window of the test's own, on a thread of its own.
    fn test_window(name: windows::core::PCWSTR, r: RECT) -> HWND {
        let (tx, rx) = std::sync::mpsc::channel();
        let name = name.0 as usize;
        std::thread::spawn(move || unsafe {
            let name = windows::core::PCWSTR(name as *const u16);
            let instance: HINSTANCE = GetModuleHandleW(None).unwrap().into();
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(proc),
                hInstance: instance,
                lpszClassName: name,
                ..Default::default()
            };
            RegisterClassExW(&wc);
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            let style = WS_OVERLAPPEDWINDOW | WS_VISIBLE;
            let made = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                name,
                name,
                style,
                r.left,
                r.top,
                w,
                h,
                None,
                None,
                Some(instance),
                None,
            )
            .unwrap();
            tx.send(made.0 as isize).unwrap();
            let mut m = MSG::default();
            while GetMessageW(&mut m, None, 0, 0).as_bool() {
                DispatchMessageW(&m);
            }
        });
        HWND(rx.recv().unwrap() as *mut _)
    }

    /// Where a real window's picture is put is just where it was seen.
    #[test]
    fn a_picture_goes_where_the_window_was() {
        unsafe {
            let r = RECT { left: 60, top: 60, right: 660, bottom: 460 };
            let window = test_window(w!("CascadeTestFit"), r);
            for show in [SW_RESTORE, SW_MAXIMIZE] {
                let _ = ShowWindow(window, show);
                std::thread::sleep(Duration::from_millis(300));
                note_insets(window);
                let mut seen = RECT::default();
                let size = std::mem::size_of::<RECT>() as u32;
                DwmGetWindowAttribute(window, DWMWA_EXTENDED_FRAME_BOUNDS, &mut seen as *mut RECT as *mut c_void, size)
                    .unwrap();
                let _ = ShowWindow(window, SW_MINIMIZE);
                std::thread::sleep(Duration::from_millis(100));
                let instance: HINSTANCE = GetModuleHandleW(None).unwrap().into();
                let cover = Cover::show(window, normal_rect(window).unwrap(), instance, fit).unwrap();
                assert_eq!(cover.fit, Fit { src: None, dst: seen, sure: true }, "{show:?}");
            }
            let _ = PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}
