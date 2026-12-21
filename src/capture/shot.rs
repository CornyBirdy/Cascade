//! Screenshots: the screenshot key (`clips_shot_key`). While a game is being
//! recorded, the capture helper takes the picture itself, the game's own as
//! it was last drawn (so a fullscreen game comes out whole, see `helper`);
//! with nothing recording, Cascade takes the window in front (or the screen,
//! with only the desktop in front) from what's on the screen here. Either
//! way it's saved as a PNG in the clips folder's Screenshots, in a folder for
//! the game, put on the clipboard if `clips_shot_copy` says so, and the notch
//! says so.

use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::settings::Settings;
use super::{post, Event};
use crate::config;

/// Saves a picture (BGRA, `w`×`h`) as a screenshot of `game`, made opaque
/// (a game's picture can have nothing in its alpha), and copies it too if
/// `copy`. Returns where it went and whether it's on the clipboard. COM
/// must be started on this thread.
pub fn save(root: &Path, game: &str, px: &mut [u32], w: u32, h: u32, copy: bool) -> Result<(PathBuf, bool), String> {
    if w == 0 || h == 0 || px.len() < w as usize * h as usize {
        return Err("no picture".into());
    }
    for p in px.iter_mut() {
        *p |= 0xFF00_0000;
    }
    let path = crate::clips::shot_path(root, game);
    if !unsafe { crate::snip::save_image(&path, px, w as i32, h as i32) } {
        let _ = std::fs::remove_file(&path);
        return Err("it couldn't be written".into());
    }
    let copied = copy && unsafe { crate::snip::copy_image(None, px, w as i32, h as i32) };
    Ok((path, copied))
}

/// The window in front's rectangle on the screen and its app's name, or
/// (the desktop, Cascade or nothing in front) the screen under the pointer.
unsafe fn what_to_take() -> (RECT, String) {
    let fg = GetForegroundWindow();
    let mut pid = 0u32;
    if !fg.0.is_null() {
        GetWindowThreadProcessId(fg, Some(&mut pid));
    }
    let app = !fg.0.is_null()
        && pid != 0
        && pid != std::process::id()
        && !super::is_shell(fg)
        && !IsIconic(fg).as_bool()
        && IsWindowVisible(fg).as_bool();
    if app {
        let mut r = RECT::default();
        let size = std::mem::size_of::<RECT>() as u32;
        // The window as it's seen (without the invisible resize border).
        if DwmGetWindowAttribute(fg, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut RECT as *mut _, size).is_err() {
            let _ = GetWindowRect(fg, &mut r);
        }
        let name = crate::dock::process_path(pid).map(|p| super::app_name(&p)).unwrap_or_else(|| "Screenshot".into());
        if r.right - r.left > 8 && r.bottom - r.top > 8 {
            return (r, name);
        }
    }
    let mut at = POINT::default();
    let _ = GetCursorPos(&mut at);
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    let _ = GetMonitorInfoW(MonitorFromPoint(at, MONITOR_DEFAULTTOPRIMARY), &mut mi);
    (mi.rcMonitor, "Desktop".into())
}

/// `r` of the screen as it is now: BGRA pixels, or None.
unsafe fn grab(r: RECT) -> Option<(Vec<u32>, u32, u32)> {
    // Only what's on some screen (a window half off one has the rest cut off).
    let (vx, vy) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
    let (vw, vh) = (GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN));
    let (x0, y0) = (r.left.max(vx), r.top.max(vy));
    let (x1, y1) = (r.right.min(vx + vw), r.bottom.min(vy + vh));
    let (w, h) = (x1 - x0, y1 - y0);
    if w <= 0 || h <= 0 {
        return None;
    }
    let (bitmap, pixels) = crate::snip::dib(w, h)?;
    let screen = GetDC(None);
    let mem = CreateCompatibleDC(Some(screen));
    let old = SelectObject(mem, bitmap.into());
    let ok = BitBlt(mem, 0, 0, w, h, Some(screen), x0, y0, SRCCOPY | CAPTUREBLT).is_ok();
    SelectObject(mem, old);
    let _ = DeleteDC(mem);
    ReleaseDC(None, screen);
    let _ = GdiFlush();
    let out = ok.then(|| pixels.to_vec());
    let _ = DeleteObject(bitmap.into());
    Some((out?, w as u32, h as u32))
}

/// The screenshot key with nothing recording: the window in front, taken
/// now, saved on a thread; the notch is told either way.
pub fn front(s: &Settings) {
    let (r, name) = unsafe { what_to_take() };
    let Some((mut px, w, h)) = (unsafe { grab(r) }) else {
        post(Event::Notice("No screenshot: nothing could be taken from the screen".into()), "");
        return;
    };
    let (root, copy) = (s.folder(), s.shot_copy);
    crate::named("clips shot", move || {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
        match save(&root, &name, &mut px, w, h, copy) {
            Ok((path, copied)) => {
                config::log(&format!("capture: screenshot {}", path.display()));
                post(Event::Shot { path, copied }, &name);
            }
            Err(e) => {
                config::log(&format!("capture: screenshot failed ({e})"));
                post(Event::Notice(format!("The screenshot couldn't be saved ({e})")), &name);
            }
        }
    });
}
