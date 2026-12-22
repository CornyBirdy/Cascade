//! Press-to-set for shortcut boxes: once a box is clicked, the next keys
//! pressed are its shortcut, with nothing typed.
//!
//! A box's window can't simply read WM_KEYDOWN for it: Windows and Cascade
//! take many combinations before any window sees them (Win+ anything, Alt+Tab,
//! Alt+F4 closing the window, F10 and Alt lighting up a menu, Cascade's own
//! hotkeys such as the Clips keys, whose RegisterHotKey eats the press). So
//! while a box waits, a low-level keyboard hook of its own, on a thread of
//! its own (Windows waits on a keyboard hook before every key reaches any
//! app), sees every key first and keeps it from everything else. It lets go
//! as soon as the keys are let go of, Esc is pressed, another window comes in
//! front, or nothing is pressed for a while.
//!
//! The box's window is told of each change with `message()` posted to it,
//! and reads what happened with `take()`.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::*;

pub const SHIFT: u16 = 0x10;
pub const CTRL: u16 = 0x11;
pub const ALT: u16 = 0x12;
pub const WIN: u16 = 0x5B;
pub const ESC: u16 = 0x1B;
pub const BACKSPACE: u16 = 0x08;

/// Nothing pressed for this long: the box stops waiting.
const IDLE: Duration = Duration::from_secs(20);

/// What a box waiting for keys hears.
#[derive(Clone, Debug, PartialEq)]
pub enum Grab {
    /// Held so far: the modifiers (Ctrl, Shift, Alt, Win, in that order),
    /// then the key, if one's been pressed.
    Held(Vec<u16>),
    /// Everything was let go of: the keys pressed.
    Done(Vec<u16>),
    /// Esc, another window came in front, or nothing was pressed in time.
    Cancelled,
}

/// Left and right modifiers as one.
pub fn normal(vk: u16) -> u16 {
    match vk {
        0xA0 | 0xA1 => SHIFT,
        0xA2 | 0xA3 => CTRL,
        0xA4 | 0xA5 => ALT,
        0x5C => WIN,
        v => v,
    }
}

pub fn is_mod(vk: u16) -> bool {
    matches!(normal(vk), SHIFT | CTRL | ALT | WIN)
}

/// The keys as pressed so far, worked out from the presses and releases.
#[derive(Default, Debug)]
pub struct Tracker {
    down: Vec<u16>,
    combo: Vec<u16>,
}

impl Tracker {
    /// A key went down or up: whether the event was the box's (a release of
    /// a key held before the box started waiting isn't), and what changed.
    pub fn key(&mut self, vk: u16, down: bool) -> (bool, Option<Grab>) {
        let vk = normal(vk);
        if !down {
            if !self.down.contains(&vk) {
                return (false, None);
            }
            self.down.retain(|k| *k != vk);
            if self.down.is_empty() && !self.combo.is_empty() {
                return (true, Some(Grab::Done(std::mem::take(&mut self.combo))));
            }
            return (true, None);
        }
        if self.down.contains(&vk) {
            // Held, repeating.
            return (true, None);
        }
        if vk == ESC && self.down.is_empty() && self.combo.is_empty() {
            return (true, Some(Grab::Cancelled));
        }
        self.down.push(vk);
        let mut combo: Vec<u16> = [CTRL, SHIFT, ALT, WIN].into_iter().filter(|m| self.down.contains(m)).collect();
        if is_mod(vk) {
            // A modifier added after the key: the key's still part of it.
            if let Some(&k) = self.combo.last().filter(|k| !is_mod(**k) && self.down.contains(k)) {
                combo.push(k);
            }
        } else {
            combo.push(vk);
        }
        self.combo = combo.clone();
        (true, Some(Grab::Held(combo)))
    }

    fn idle(&self) -> bool {
        self.down.is_empty() && self.combo.is_empty()
    }
}

struct Run {
    owner: isize,
    thread: u32,
    tracker: Tracker,
    since: Instant,
    news: Option<Grab>,
}

static ACTIVE: AtomicBool = AtomicBool::new(false);
static THREAD: AtomicU32 = AtomicU32::new(0);
static RUN: Mutex<Option<Run>> = Mutex::new(None);
static MESSAGE: OnceLock<u32> = OnceLock::new();

/// The message posted to the box's window when something changed.
pub fn message() -> u32 {
    *MESSAGE.get_or_init(|| unsafe { RegisterWindowMessageW(w!("CascadeKeyGrab")) })
}

/// Whether keys are being read for a box now.
pub fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// What happened since last asked (the latest only: a box shows what's held now).
pub fn take() -> Option<Grab> {
    RUN.lock().unwrap_or_else(|e| e.into_inner()).as_mut().and_then(|r| r.news.take())
}

/// Starts reading keys for a box of window `owner` (one waiting before stops).
pub fn start(owner: HWND) {
    stop();
    let _ = message();
    let (tx, rx) = std::sync::mpsc::channel();
    let owner = owner.0 as isize;
    std::thread::spawn(move || unsafe {
        let mut m = MSG::default();
        // Makes its message queue, so it can be told to stop.
        let _ = PeekMessageW(&mut m, None, 0, 0, PM_NOREMOVE);
        let thread = GetCurrentThreadId();
        *RUN.lock().unwrap_or_else(|e| e.into_inner()) =
            Some(Run { owner, thread, tracker: Tracker::default(), since: Instant::now(), news: None });
        THREAD.store(thread, Ordering::Relaxed);
        ACTIVE.store(true, Ordering::Relaxed);
        let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(proc), None, 0).ok();
        let _ = tx.send(());
        let Some(hook) = hook else {
            ACTIVE.store(false, Ordering::Relaxed);
            crate::config::log("keys: a shortcut box couldn't read the keyboard");
            finish(Grab::Cancelled);
            return;
        };
        // Checks, a few times a second, that the box's window is still in front.
        let timer = SetTimer(None, 0, 250, None);
        while GetMessageW(&mut m, None, 0, 0).0 > 0 {
            if m.message == WM_TIMER && m.hwnd.is_invalid() {
                let mut run = RUN.lock().unwrap_or_else(|e| e.into_inner());
                let Some(r) = run.as_mut() else { break };
                if r.thread != thread {
                    break;
                }
                let gone = !in_front(r.owner) || (r.tracker.idle() && r.since.elapsed() > IDLE);
                drop(run);
                if gone {
                    finish(Grab::Cancelled);
                }
                continue;
            }
            DispatchMessageW(&m);
        }
        let _ = KillTimer(None, timer);
        let _ = UnhookWindowsHookEx(hook);
    });
    let _ = rx.recv_timeout(Duration::from_secs(2));
}

/// Stops reading keys (the box was left, or another one clicked).
pub fn stop() {
    ACTIVE.store(false, Ordering::Relaxed);
    let thread = THREAD.swap(0, Ordering::Relaxed);
    if thread != 0 {
        unsafe {
            let _ = PostThreadMessageW(thread, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
    *RUN.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Whether window `owner` (or the window it's in) is the one in front.
fn in_front(owner: isize) -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        let owner = HWND(owner as *mut _);
        fg == owner || GetAncestor(owner, GA_ROOT) == fg
    }
}

/// Tells the box's window: news, and (for the last news) the end of reading.
fn tell(grab: Grab) {
    let mut run = RUN.lock().unwrap_or_else(|e| e.into_inner());
    let Some(r) = run.as_mut() else { return };
    r.news = Some(grab);
    unsafe {
        let _ = PostMessageW(Some(HWND(r.owner as *mut _)), message(), WPARAM(0), LPARAM(0));
    }
}

/// The last news: reading stops (on the hook's own thread).
fn finish(grab: Grab) {
    ACTIVE.store(false, Ordering::Relaxed);
    THREAD.store(0, Ordering::Relaxed);
    tell(grab);
    unsafe { PostQuitMessage(0) };
}

unsafe extern "system" fn proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && ACTIVE.load(Ordering::Relaxed) {
        let k = &*(lp.0 as *const KBDLLHOOKSTRUCT);
        // Keys Cascade itself sends (a tablet button's shortcut, the Win
        // key's mask) pass by.
        let injected = k.flags.0 & LLKHF_INJECTED.0 != 0;
        let m = wp.0 as u32;
        let down = m == WM_KEYDOWN || m == WM_SYSKEYDOWN;
        let up = m == WM_KEYUP || m == WM_SYSKEYUP;
        if !injected && (down || up) {
            let (owner, (ours, news)) = {
                let mut run = RUN.lock().unwrap_or_else(|e| e.into_inner());
                let Some(r) = run.as_mut() else { return CallNextHookEx(None, code, wp, lp) };
                r.since = Instant::now();
                (r.owner, r.tracker.key(k.vkCode as u16, down))
            };
            if !in_front(owner) {
                finish(Grab::Cancelled);
                return CallNextHookEx(None, code, wp, lp);
            }
            match news {
                Some(g @ (Grab::Done(_) | Grab::Cancelled)) => finish(g),
                Some(g) => tell(g),
                None => {}
            }
            if ours {
                return LRESULT(1);
            }
        }
    }
    CallNextHookEx(None, code, wp, lp)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(events: &[(u16, bool)]) -> Vec<Grab> {
        let mut t = Tracker::default();
        events.iter().filter_map(|&(vk, down)| t.key(vk, down).1).collect()
    }

    #[test]
    fn a_combination_is_taken_once_let_go() {
        let got = run(&[(0xA2, true), (0x5A, true), (0x5A, true), (0x5A, false), (0xA2, false)]);
        assert_eq!(got.last(), Some(&Grab::Done(vec![CTRL, 0x5A])));
        assert!(got.contains(&Grab::Held(vec![CTRL])));
    }

    #[test]
    fn modifiers_come_first_whatever_the_order() {
        let got = run(&[(0x5A, true), (0xA0, true), (0xA2, true), (0x5A, false), (0xA0, false), (0xA2, false)]);
        assert_eq!(got.last(), Some(&Grab::Done(vec![CTRL, SHIFT, 0x5A])));
    }

    #[test]
    fn a_lone_modifier_is_a_shortcut_too() {
        assert_eq!(run(&[(0xA4, true), (0xA4, false)]).last(), Some(&Grab::Done(vec![ALT])));
        assert_eq!(run(&[(0x5C, true), (0x5C, false)]).last(), Some(&Grab::Done(vec![WIN])));
    }

    #[test]
    fn esc_alone_stops_but_with_a_modifier_is_taken() {
        assert_eq!(run(&[(ESC, true)]), vec![Grab::Cancelled]);
        assert_eq!(run(&[(0xA2, true), (ESC, true), (ESC, false), (0xA2, false)]).last(), Some(&Grab::Done(vec![CTRL, ESC])));
    }

    #[test]
    fn a_release_of_a_key_held_before_isnt_the_boxs() {
        let mut t = Tracker::default();
        assert_eq!(t.key(0xA0, false), (false, None));
        assert_eq!(t.key(0x77, true).1, Some(Grab::Held(vec![0x77])));
        assert_eq!(t.key(0x77, false).1, Some(Grab::Done(vec![0x77])));
    }
}
