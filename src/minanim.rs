//! Windows going into their taskbar button when minimised, and coming back
//! out of it when restored, in the style picked for each (`min_style`,
//! `restore_style`): Windows' shrink-and-fade, or the Mac's genie (the
//! shapes are in `minmath`).
//!
//! The Windows style flies the window's own live picture (a DWM thumbnail,
//! which Windows keeps even for a minimised window) between its place and
//! its button on a see-through window over everything. The genie draws a
//! still of the window, taken at its own size as it goes in (`capture`),
//! bent a pixel line at a time (`minpaint`), each frame put on the screen
//! whole; the still is kept for when the window comes back out. Each runs on
//! a thread of its own.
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
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection, CreateSolidBrush, DeleteDC, DeleteObject,
    GdiFlush, GetDC, GetMonitorInfoW, MonitorFromRect, MonitorFromWindow, ReleaseDC, SelectObject, UnionRect,
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, CAPTUREBLT, DIB_RGB_COLORS,
    HBITMAP, HDC, HGDIOBJ, MONITORINFO, MONITOR_DEFAULTTONEAREST, SRCCOPY,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::minmath::{self, Edge, Style};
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
        let (b, edge) = (to_rect(button), edge_of(button));
        // The genie, drawn from a still: taken now going in, the one kept
        // from then coming out. Going in in the Windows style, a still is
        // taken anyway when it'll come back out as a genie.
        let mut cover = None;
        if into && (style == Style::Mac || self::style(false) == Style::Mac) {
            if let Some((pic, at, c)) = capture(window, place, instance) {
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

/// The window's picture (one DWM thumbnail) shown where the window was, on
/// a see-through window of its own: what's on the screen while a still is
/// taken of it and until the genie's first frame is up in its place.
struct Cover {
    over: HWND,
    thumb: isize,
}

impl Drop for Cover {
    fn drop(&mut self) {
        unsafe {
            let _ = DwmUnregisterThumbnail(self.thumb);
            let _ = DestroyWindow(self.over);
        }
    }
}

/// Takes a still of a minimised `window` whose place is `place`, at its own
/// size: its picture is shown 1:1 where it was (Windows' thumbnail of it at
/// its own size), and the screen is copied there, with and without it, to
/// tell the window from its see-through edges (the invisible resize
/// borders a thumbnail may include). The still, where on the screen it is,
/// and the picture still showing it there (see `Cover`).
unsafe fn capture(window: HWND, place: RECT, instance: HINSTANCE) -> Option<(Picture, RECT, Cover)> {
    let (w, h) = (place.right - place.left, place.bottom - place.top);
    if w <= 40 || h <= 40 {
        return None;
    }
    let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
    let over = CreateWindowExW(
        ex,
        w!("CascadeMinAnim"),
        w!(""),
        WS_POPUP,
        place.left,
        place.top,
        w,
        h,
        None,
        None,
        Some(instance),
        None,
    )
    .ok()?;
    let _ = SetLayeredWindowAttributes(over, COLORREF(0), 0, LWA_COLORKEY);
    let Ok(thumb) = DwmRegisterThumbnail(over, window) else {
        let _ = DestroyWindow(over);
        return None;
    };
    let cover = Cover { over, thumb };
    let src = DwmQueryThumbnailSourceSize(thumb).unwrap_or_default();
    // 1:1, centred across and from the top, when it's the window's size or a
    // little less (without the resize borders, which are at the sides and
    // bottom); stretched over its place when it's something else.
    let one_to_one = src.cx > 40 && src.cy > 40 && src.cx <= w && src.cy <= h && w - src.cx <= 64 && h - src.cy <= 64;
    let dst = if one_to_one {
        let l = (w - src.cx) / 2;
        RECT { left: l, top: 0, right: l + src.cx, bottom: src.cy }
    } else {
        RECT { left: 0, top: 0, right: w, bottom: h }
    };
    // What's there without it (the window's already gone from the screen
    // by the next frame).
    let _ = DwmFlush();
    let without = grab(place)?;
    let props = DWM_THUMBNAIL_PROPERTIES {
        dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_OPACITY | DWM_TNP_VISIBLE | DWM_TNP_SOURCECLIENTAREAONLY,
        rcDestination: dst,
        opacity: 255,
        fVisible: BOOL(1),
        fSourceClientAreaOnly: BOOL(0),
        ..Default::default()
    };
    DwmUpdateThumbnailProperties(thumb, &props).ok()?;
    let _ = ShowWindow(over, SW_SHOWNOACTIVATE);
    let _ = DwmFlush();
    let _ = DwmFlush();
    let with = grab(place)?;
    let within = Bounds { l: dst.left as usize, t: dst.top as usize, r: dst.right as usize, b: dst.bottom as usize };
    let dpi = GetDpiForWindow(window).max(96) as f32;
    let found = minpaint::trim(&with, &without, w as usize, within, (24.0 * dpi / 96.0) as usize);
    // Windows 11 rounds a window's corners, but not a maximised one's.
    let mut wp = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
    let maximised = GetWindowPlacement(window, &mut wp).is_ok() && wp.flags.0 & WPF_RESTORETOMAXIMIZED.0 != 0;
    let radius = if maximised { 0.0 } else { 8.0 * dpi / 96.0 };
    let pic = minpaint::cut(&with, w as usize, found, radius);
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
