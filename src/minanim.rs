//! Windows going into their taskbar button when minimised, and coming back
//! out of it when restored, in the style picked for each (`min_style`,
//! `restore_style`): Windows' shrink-and-fade, or the Mac's genie (the
//! shapes are in `minmath`).
//!
//! The window's own live picture (a DWM thumbnail, which Windows keeps even
//! for a minimised window) flies between its place and its button on a
//! see-through window over everything: one thumbnail for the Windows style,
//! a stack of thin slices of it for the genie. Each runs on a thread of its
//! own and costs only DWM's composition while it does.
//!
//! While it's on, Cascade switches Windows' own minimise animation off for
//! the session (it would play first, as a fade where the window is, or
//! towards Explorer's hidden taskbar), and puts it back as it was when it's
//! turned off or Cascade closes. Only the running session's setting is
//! changed, never the saved one, so a crash can't leave it off for good.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::{w, BOOL};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateSolidBrush, DeleteDC, DeleteObject, GetDC,
    GetMonitorInfoW, MonitorFromRect, MonitorFromWindow, ReleaseDC, SelectObject, UnionRect, AC_SRC_OVER,
    BLENDFUNCTION, CAPTUREBLT, HBITMAP, HDC, HGDIOBJ, MONITORINFO, MONITOR_DEFAULTTONEAREST, SRCCOPY,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::minmath::{self, Edge, Style};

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
    let Ok(mut r) = RESTORING.lock() else { return true };
    r.retain(|p| p.1.elapsed() < Duration::from_secs(2));
    if r.iter().any(|p| p.0 == window.0 as isize) {
        return false;
    }
    r.push((window.0 as isize, Instant::now()));
    true
}

/// Whether `window` was restored by `restore_from` a moment ago (forgets it).
fn take_restoring(window: HWND) -> bool {
    let Ok(mut r) = RESTORING.lock() else { return false };
    let Some(at) = r.iter().position(|p| p.0 == window.0 as isize) else { return false };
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
    let Some(place) = normal_rect(window) else { return false };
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

/// The most slices the genie is cut into.
const MOST_STRIPS: usize = 120;

/// Flies `window`'s picture from `place` into `button` (`into`), or out of it,
/// on a see-through window over everything, in `style`. Coming out, it then
/// leaves a still of the picture where it landed, calls `at_end` (which puts
/// the window there) under it, and fades the still away once the window has
/// had time to draw itself: an app that comes back blank for a moment (most
/// browsers and Electron apps do) is never seen blank. Blocks while it plays.
/// False (and `at_end` not called) when there's no picture to fly.
fn fly(window: HWND, place: RECT, button: RECT, into: bool, style: Style, at_end: impl FnOnce()) -> bool {
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else { return false };
        let instance: HINSTANCE = module.into();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc),
            hInstance: instance,
            hbrBackground: CreateSolidBrush(COLORREF(0)),
            lpszClassName: w!("CascadeMinAnim"),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let mut area = RECT::default();
        let _ = UnionRect(&mut area, &place, &button);
        let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let made = CreateWindowExW(
            ex,
            w!("CascadeMinAnim"),
            w!(""),
            WS_POPUP,
            area.left,
            area.top,
            area.right - area.left,
            area.bottom - area.top,
            None,
            None,
            Some(instance),
            None,
        );
        let Ok(over) = made else { return false };
        // Its own black is see-through: only the window's picture shows.
        let _ = SetLayeredWindowAttributes(over, COLORREF(0), 0, LWA_COLORKEY);

        let (p, b) = (to_rect(place), to_rect(button));
        let edge = edge_of(button);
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
        // Nothing drawn until the first frame is placed: a thumbnail not told
        // where to go shows the window at its own size in the overlay's corner.
        thumbs.hide(0);
        let _ = ShowWindow(over, SW_SHOWNOACTIVATE);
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
                    let (r, o) = minmath::windows(p, b, into, t);
                    thumbs.show(0, local(r), None, o);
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
