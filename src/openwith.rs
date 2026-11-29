//! Windows' "Open with" box ("How do you want to open this file?"), in shell
//! mode.
//!
//! The box is OpenWith.exe's, not Cascade's. With Explorer as the shell it
//! comes up in the middle of the screen; without Explorer it comes up at the
//! screen's top-left corner, almost all of it above and left of the screen,
//! so only the corner with "Just once" shows. Giving it an owner window when
//! opening the file doesn't change that (Windows doesn't place it from the
//! window that asked), and it is opened from places Cascade doesn't control
//! too (an app's own "Open with", a file with nothing set to open it).
//!
//! So shell mode watches for it instead: when one of OpenWith.exe's windows
//! shows, comes to the front, or moves (it can grow, with "More apps"), and
//! what you see of it isn't on a screen, it's put in the middle of the screen
//! you were working on. Once you move it yourself it's left alone.
//!
//! All of it runs on one thread of its own that only wakes for those events.

use std::cell::RefCell;
use std::ffi::c_void;

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::config;

const EVENT_SYSTEM_FOREGROUND: u32 = 0x0003;
const EVENT_SYSTEM_MOVESIZESTART: u32 = 0x000A;
const EVENT_SYSTEM_MOVESIZEEND: u32 = 0x000B;
const EVENT_OBJECT_SHOW: u32 = 0x8002;
const EVENT_OBJECT_LOCATIONCHANGE: u32 = 0x800B;
const EVENT_OBJECT_UNCLOAKED: u32 = 0x8018;

/// How many times one box is put back on the screen, at most.
const MAX_MOVES: u32 = 12;

#[derive(Default)]
struct State {
    /// The last window in front that wasn't the box: the box goes on its screen.
    last_front: isize,
    /// The OpenWith.exe being followed as it moves, and those hooks.
    followed: Option<(u32, Vec<HWINEVENTHOOK>)>,
    /// Boxes put back on screen, and how many times (to log each once, and
    /// to give up on one that keeps putting itself back off the screen).
    placed: Vec<(isize, u32)>,
    /// Boxes you've moved yourself: left where you put them.
    moved_by_you: Vec<isize>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

/// Starts watching (shell mode, once at startup).
pub fn watch() {
    std::thread::spawn(|| unsafe {
        // The events come to this thread, as messages, for as long as it pumps them.
        let flags = WINEVENT_OUTOFCONTEXT;
        for (lo, hi) in [
            (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
            (EVENT_OBJECT_SHOW, EVENT_OBJECT_SHOW),
            (EVENT_OBJECT_UNCLOAKED, EVENT_OBJECT_UNCLOAKED),
        ] {
            if SetWinEventHook(lo, hi, None, Some(on_event), 0, 0, flags).is_invalid() {
                config::log(&format!("open with: couldn't watch for event {lo:#x}"));
            }
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    });
}

unsafe extern "system" fn on_event(_: HWINEVENTHOOK, event: u32, h: HWND, object: i32, child: i32, _: u32, _: u32) {
    // OBJID_WINDOW / CHILDID_SELF: the window itself, not a part of it.
    if object != 0 || child != 0 || h.is_invalid() || GetAncestor(h, GA_ROOT) != h {
        return;
    }
    let mut pid = 0u32;
    GetWindowThreadProcessId(h, Some(&mut pid));
    let ours = pid == GetCurrentProcessId();
    if ours || !is_open_with(pid) {
        if event == EVENT_SYSTEM_FOREGROUND && IsWindowVisible(h).as_bool() {
            STATE.with_borrow_mut(|s| s.last_front = h.0 as isize);
        }
        return;
    }
    match event {
        EVENT_SYSTEM_MOVESIZESTART | EVENT_SYSTEM_MOVESIZEEND => {
            STATE.with_borrow_mut(|s| {
                if !s.moved_by_you.contains(&(h.0 as isize)) {
                    s.moved_by_you.push(h.0 as isize);
                }
            });
        }
        _ => {
            follow(pid);
            keep_on_screen(h);
        }
    }
}

/// Whether process `pid` is Windows' OpenWith.exe.
fn is_open_with(pid: u32) -> bool {
    pid != 0 && crate::dock::process_path(pid).is_some_and(|p| p.to_ascii_lowercase().ends_with("\\openwith.exe"))
}

/// Hears that OpenWith.exe's windows move or are dragged (it re-places its
/// box as it grows), from now on. Only one is followed at a time: each file
/// opened this way starts a new one.
fn follow(pid: u32) {
    STATE.with_borrow_mut(|s| {
        if s.followed.as_ref().is_some_and(|(p, _)| *p == pid) {
            return;
        }
        if let Some((_, old)) = s.followed.take() {
            for h in old {
                unsafe {
                    let _ = UnhookWinEvent(h);
                }
            }
        }
        // Boxes of the last one are gone with it.
        let alive = |h: isize| unsafe { IsWindow(Some(HWND(h as *mut c_void))).as_bool() };
        s.placed.retain(|&(h, _)| alive(h));
        s.moved_by_you.retain(|&h| alive(h));
        // Its own moves (it re-places the box as it grows), and drags by you.
        let flags = WINEVENT_OUTOFCONTEXT;
        let mut hooks = Vec::new();
        for (lo, hi) in [
            (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE),
            (EVENT_SYSTEM_MOVESIZESTART, EVENT_SYSTEM_MOVESIZEEND),
        ] {
            let hook = unsafe { SetWinEventHook(lo, hi, None, Some(on_event), pid, 0, flags) };
            if !hook.is_invalid() {
                hooks.push(hook);
            }
        }
        s.followed = Some((pid, hooks));
    });
}

/// Puts box `h` in the middle of the screen you were working on, if what you
/// see of it isn't all on a screen now.
fn keep_on_screen(h: HWND) {
    unsafe {
        if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() || IsZoomed(h).as_bool() {
            return;
        }
    }
    let key = h.0 as isize;
    let (last_front, times, yours) = STATE.with_borrow(|s| {
        let times = s.placed.iter().find(|p| p.0 == key).map_or(0, |p| p.1);
        (s.last_front, times, s.moved_by_you.contains(&key))
    });
    // Moved by you, or it keeps going back off the screen (don't fight it).
    if yours || times >= MAX_MOVES {
        return;
    }
    let first = times == 0;
    let win = crate::shellmode::window_rect(h);
    let vis = crate::shellmode::visible_rect(h);
    let (w, ht) = (vis.right - vis.left, vis.bottom - vis.top);
    // Not a helper window of its (the box is hundreds of pixels each way).
    if w < 120 || ht < 80 {
        return;
    }
    // Where it is now: all of it on the screen it's mostly on? Then it's
    // where Windows (or you) meant it to be.
    if let Some(here) = work_area(unsafe { MonitorFromRect(&vis, MONITOR_DEFAULTTONEAREST) }) {
        let inside =
            vis.left >= here.left && vis.top >= here.top && vis.right <= here.right && vis.bottom <= here.bottom;
        if inside {
            return;
        }
    }
    let Some(to) = target_monitor(last_front).and_then(work_area) else { return };
    if w > to.right - to.left || ht > to.bottom - to.top {
        if first {
            config::log(&format!("open with: the box ({w}x{ht}) is bigger than the screen; left where it is"));
        }
        return;
    }
    let x = to.left + (to.right - to.left - w) / 2;
    let y = to.top + (to.bottom - to.top - ht) / 2;
    // The window rect includes an invisible resize border round what you see.
    let (nx, ny) = (x - (vis.left - win.left), y - (vis.top - win.top));
    let ok = unsafe { SetWindowPos(h, None, nx, ny, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE) }.is_ok();
    STATE.with_borrow_mut(|s| match s.placed.iter_mut().find(|p| p.0 == key) {
        Some(p) => p.1 += 1,
        None => s.placed.push((key, 1)),
    });
    if first {
        let mut class = [0u16; 128];
        let n = unsafe { GetClassNameW(h, &mut class) } as usize;
        config::log(&format!(
            "open with: \"{}\" box was at {},{} ({w}x{ht}), off the screen; moved to {x},{y}: {ok}",
            String::from_utf16_lossy(&class[..n]),
            vis.left,
            vis.top,
        ));
    }
}

/// The screen the box should go on: the one with the window you were
/// working in (Files, say), or else the one with the pointer.
fn target_monitor(last_front: isize) -> Option<HMONITOR> {
    unsafe {
        let front = HWND(last_front as *mut c_void);
        if last_front != 0 && IsWindow(Some(front)).as_bool() && !IsIconic(front).as_bool() {
            let r = crate::shellmode::visible_rect(front);
            // Not one parked off the screen.
            if r.left > -10000 {
                return Some(MonitorFromWindow(front, MONITOR_DEFAULTTONEAREST));
            }
        }
        let mut pt = POINT::default();
        GetCursorPos(&mut pt).ok()?;
        Some(MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST))
    }
}

/// A screen's work area: all of it but the taskbar.
fn work_area(mon: HMONITOR) -> Option<RECT> {
    if mon.is_invalid() {
        return None;
    }
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe { GetMonitorInfoW(mon, &mut mi) }.as_bool().then_some(mi.rcWork)
}
