//! Task View's zoom (`task_view_animation`): as Task View opens, each
//! window's live picture flies out of the window, where it is on the screen,
//! into its card, while the screen behind the panel dims. Picking a window,
//! or leaving with Esc or Win+Tab, flies them all back to their windows, the
//! one you picked on top, and the dim lifts.
//!
//! The pictures are DWM thumbnails (nothing is copied) on a see-through
//! window over every screen, so a window on another screen flies across to
//! Task View's. Each card's own picture in the panel is hidden while its
//! window's picture is on its way, and shown in the same frame as the flying
//! one goes, so the hand-over can't be seen.
//!
//! Off with `task_view_animation` (or every animation), and whenever
//! Windows' Animation effects are off: Task View then just fades in, as
//! before, with no dim behind it.

use std::sync::Once;

use windows::core::{w, BOOL};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::CreateSolidBrush;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

/// How long the windows take to fly into their cards, and back out.
const OPEN_SECS: f32 = 0.30;
const CLOSE_SECS: f32 = 0.24;
/// How dark the screen gets behind Task View (0 to 1).
pub const DIM: f32 = 0.32;

static CLASS: Once = Once::new();

unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    DefWindowProcW(h, m, wp, lp)
}

fn class() -> Option<HINSTANCE> {
    let instance: HINSTANCE = unsafe { GetModuleHandleW(None) }.ok()?.into();
    CLASS.call_once(|| unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc),
            hInstance: instance,
            // Black: see-through on the flying window (its colour key), the
            // dim's colour on the other.
            hbrBackground: CreateSolidBrush(COLORREF(0)),
            lpszClassName: w!("CascadeViewZoom"),
            ..Default::default()
        };
        RegisterClassExW(&wc);
    });
    Some(instance)
}

/// A see-through, click-through window over everything at `r`.
fn overlay(r: RECT) -> Option<HWND> {
    let instance = class()?;
    let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
    unsafe {
        CreateWindowExW(
            ex,
            w!("CascadeViewZoom"),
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
        .ok()
    }
}

/// Fast at first, settling gently (cubic ease-out).
fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

fn lerp(a: RECT, b: RECT, t: f32) -> RECT {
    let l = |a: i32, b: i32| (a as f32 + (b - a) as f32 * t).round() as i32;
    RECT { left: l(a.left, b.left), top: l(a.top, b.top), right: l(a.right, b.right), bottom: l(a.bottom, b.bottom) }
}

/// One window's picture on its way.
struct Flyer {
    /// The card it belongs to (an index into Task View's items).
    item: usize,
    thumb: isize,
    /// The window on the screen (the whole window, as its thumbnail is).
    window: RECT,
}

/// The windows' pictures flying between their windows and their cards.
pub struct Zoom {
    over: HWND,
    /// The flying window's top-left corner on the screen.
    origin: POINT,
    flyers: Vec<Flyer>,
    /// 0 to 1 through the flight.
    t: f32,
    /// Into the cards (Task View opening), or back out to the windows.
    opening: bool,
}

impl Zoom {
    /// Starts the flight for `windows` (each with its card's index), drawn in
    /// order: the one to end up on top goes last. None if none can fly.
    pub fn new(windows: &[(usize, HWND)], opening: bool) -> Option<Zoom> {
        if windows.is_empty() {
            return None;
        }
        let screen = unsafe {
            RECT {
                left: GetSystemMetrics(SM_XVIRTUALSCREEN),
                top: GetSystemMetrics(SM_YVIRTUALSCREEN),
                right: GetSystemMetrics(SM_XVIRTUALSCREEN) + GetSystemMetrics(SM_CXVIRTUALSCREEN),
                bottom: GetSystemMetrics(SM_YVIRTUALSCREEN) + GetSystemMetrics(SM_CYVIRTUALSCREEN),
            }
        };
        let over = overlay(screen)?;
        unsafe {
            // Its own black is see-through: only the pictures show.
            let _ = SetLayeredWindowAttributes(over, COLORREF(0), 0, LWA_COLORKEY);
            // Kept out of screen captures, so the Liquid Glass behind the
            // panel doesn't pick the flying pictures up.
            let _ = SetWindowDisplayAffinity(over, WDA_EXCLUDEFROMCAPTURE);
        }
        let mut flyers = Vec::with_capacity(windows.len());
        for &(item, window) in windows {
            let mut r = RECT::default();
            if unsafe { GetWindowRect(window, &mut r) }.is_err() || r.right <= r.left || r.bottom <= r.top {
                continue;
            }
            let Ok(thumb) = (unsafe { DwmRegisterThumbnail(over, window) }) else { continue };
            flyers.push(Flyer { item, thumb, window: r });
        }
        let zoom = Zoom { over, origin: POINT { x: screen.left, y: screen.top }, flyers, t: 0.0, opening };
        if zoom.flyers.is_empty() {
            return None;
        }
        // Nothing shows until each picture is told where to go (a thumbnail
        // left alone shows the window at its own size in the corner).
        for f in &zoom.flyers {
            zoom.show(f.thumb, RECT::default(), false);
        }
        unsafe {
            let _ = SetWindowPos(over, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            let _ = ShowWindow(over, SW_SHOWNOACTIVATE);
        }
        Some(zoom)
    }

    /// Whether card `item`'s window is flying (its card's own picture stays hidden).
    pub fn has(&self, item: usize) -> bool {
        self.flyers.iter().any(|f| f.item == item)
    }

    /// The cards whose windows are flying.
    pub fn items(&self) -> impl Iterator<Item = usize> + '_ {
        self.flyers.iter().map(|f| f.item)
    }

    /// Moves the flight on by `dt` seconds.
    pub fn step(&mut self, dt: f32) {
        let secs = if self.opening { OPEN_SECS } else { CLOSE_SECS };
        self.t = (self.t + dt / secs).min(1.0);
    }

    /// Landed: the flying pictures can go.
    pub fn done(&self) -> bool {
        self.t >= 1.0
    }

    /// Puts each picture where it is now, between its window and its card
    /// (`card` gives a card's picture's place on the screen, as it is drawn
    /// this frame).
    pub fn place(&self, card: impl Fn(usize) -> Option<RECT>) {
        let e = ease(self.t);
        for f in &self.flyers {
            let Some(c) = card(f.item) else {
                self.show(f.thumb, RECT::default(), false);
                continue;
            };
            let r = if self.opening { lerp(f.window, c, e) } else { lerp(c, f.window, e) };
            let local = RECT {
                left: r.left - self.origin.x,
                top: r.top - self.origin.y,
                right: r.right - self.origin.x,
                bottom: r.bottom - self.origin.y,
            };
            self.show(f.thumb, local, true);
        }
    }

    fn show(&self, thumb: isize, dst: RECT, visible: bool) {
        let props = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY | DWM_TNP_SOURCECLIENTAREAONLY,
            rcDestination: dst,
            opacity: if visible { 255 } else { 0 },
            fVisible: BOOL::from(visible),
            fSourceClientAreaOnly: BOOL(0),
            ..Default::default()
        };
        unsafe {
            let _ = DwmUpdateThumbnailProperties(thumb, &props);
        }
    }
}

impl Drop for Zoom {
    fn drop(&mut self) {
        unsafe {
            for f in &self.flyers {
                let _ = DwmUnregisterThumbnail(f.thumb);
            }
            let _ = DestroyWindow(self.over);
        }
    }
}

/// The dim behind Task View, over its screen (and the apps on it), under
/// the panel.
pub struct Scrim {
    hwnd: HWND,
    alpha: u8,
}

impl Scrim {
    /// Made before the panel is shown, so the panel comes up over it.
    pub fn new(monitor: RECT) -> Option<Scrim> {
        let hwnd = overlay(monitor)?;
        unsafe {
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA);
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        Some(Scrim { hwnd, alpha: 0 })
    }

    /// How dark it is, 0 to 1 of `DIM`.
    pub fn set(&mut self, k: f32) {
        let alpha = (k.clamp(0.0, 1.0) * DIM * 255.0).round() as u8;
        if alpha != self.alpha {
            self.alpha = alpha;
            unsafe {
                let _ = SetLayeredWindowAttributes(self.hwnd, COLORREF(0), alpha, LWA_ALPHA);
            }
        }
    }
}

impl Drop for Scrim {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flight_runs_from_the_window_to_the_card() {
        let a = RECT { left: 0, top: 0, right: 1000, bottom: 800 };
        let b = RECT { left: 400, top: 300, right: 600, bottom: 460 };
        assert_eq!(lerp(a, b, 0.0), a);
        assert_eq!(lerp(a, b, 1.0), b);
        assert_eq!(ease(0.0), 0.0);
        assert_eq!(ease(1.0), 1.0);
        // Most of the way there by half time.
        assert!(ease(0.5) > 0.8);
    }
}
