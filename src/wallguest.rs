//! Wallpaper apps' windows (Wallpaper Engine's, Lively's) on shell mode's
//! desktop: they put a window of their own inside Cascade's (see
//! `shellmode::create_desktop`).
//!
//! Windows destroys a window's children with it, whoever made them. So each
//! time Cascade restarted (every update), closing its desktop took the
//! wallpaper app's window down too, behind the app's back. Wallpaper Engine
//! can carry on without one, still "playing", and never make another. So
//! before a restart the windows are taken out of the desktop and parked
//! where nothing shows and nothing closes them (`park`), and the next
//! Cascade puts them in its own desktop (`adopt`). The app keeps the window
//! it had all along.

use std::sync::mpsc::{channel, RecvTimeoutError};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::config;

/// Marks a parked window, for the next Cascade to know it by.
const PARKED: PCWSTR = w!("CascadeParkedWallpaper");
/// How long a restart waits for the wallpaper apps to let go of the desktop.
/// Moving a window waits on the program that owns it, which may be stuck.
const PATIENCE: Duration = Duration::from_secs(2);

fn pid_of(h: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    pid
}

fn class_of(h: HWND) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(h, &mut buf) }.max(0) as usize;
    String::from_utf16_lossy(&buf[..n])
}

/// The windows right inside `parent` that aren't Cascade's, front first.
fn guests_in(parent: HWND, own: u32) -> Vec<HWND> {
    let mut out = Vec::new();
    unsafe {
        let mut next = GetWindow(parent, GW_CHILD).ok();
        // (Bounded, in case the order changes under the walk.)
        while let Some(h) = next.filter(|h| !h.is_invalid() && out.len() < 256) {
            if pid_of(h) != own {
                out.push(h);
            }
            next = GetWindow(h, GW_HWNDNEXT).ok();
        }
    }
    out
}

/// Runs `job` on a thread of its own and waits for it up to `limit`, still
/// answering what other programs' windows send this thread meanwhile (moving
/// a window into or out of one of ours can need that). None: it's still at it.
fn within<T: Send + 'static>(limit: Duration, job: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let _ = tx.send(job());
    });
    let until = Instant::now() + limit;
    loop {
        match rx.recv_timeout(Duration::from_millis(10)) {
            Ok(v) => return Some(v),
            Err(RecvTimeoutError::Disconnected) => return None,
            Err(RecvTimeoutError::Timeout) if Instant::now() >= until => return None,
            Err(RecvTimeoutError::Timeout) => unsafe {
                // Looks without taking anything: enough for Windows to hand over what was sent.
                let mut m = MSG::default();
                let _ = PeekMessageW(&mut m, None, 0, 0, PM_NOREMOVE);
            },
        }
    }
}

/// Takes the wallpaper apps' windows out of `wall` and parks them, marked,
/// for the next Cascade. A message-only parent: they're in no one's way on
/// the screen, and no window of Cascade's takes them down as it closes.
/// Returns how many went.
fn park_from(wall: HWND, own: u32) -> usize {
    let list: Vec<isize> = guests_in(wall, own).into_iter().map(|h| h.0 as isize).collect();
    if list.is_empty() {
        return 0;
    }
    let all = list.len();
    let gone = within(PATIENCE, move || {
        // Back first: each lands in front of the one before, so the order holds.
        list.into_iter()
            .rev()
            .map(|h| HWND(h as *mut _))
            .filter(|&h| unsafe {
                !IsHungAppWindow(h).as_bool()
                    && SetPropW(h, PARKED, Some(HANDLE(1 as _))).is_ok()
                    && SetParent(h, Some(HWND_MESSAGE)).is_ok()
            })
            .count()
    });
    config::log(&match gone {
        Some(n) => format!("desktop: kept {n} of {all} wallpaper app window(s) for the next Cascade"),
        None => "desktop: a wallpaper app didn't let go of the desktop in time".to_string(),
    });
    gone.unwrap_or(0)
}

/// Another copy of Cascade is about to take over: `wall`'s guests are kept for it.
pub fn park(wall: HWND) {
    park_from(wall, unsafe { GetCurrentProcessId() });
}

/// The parked windows, front first.
fn parked() -> Vec<HWND> {
    let mut out = Vec::new();
    unsafe {
        let mut after = None;
        while let Ok(h) = FindWindowExW(Some(HWND_MESSAGE), after, PCWSTR::null(), PCWSTR::null()) {
            if !GetPropW(h, PARKED).is_invalid() {
                out.push(h);
            }
            after = Some(h);
        }
    }
    out
}

/// Puts the windows the last Cascade parked into this one's desktop.
fn adopt_into(wall: HWND) -> usize {
    let mut n = 0;
    for h in parked().into_iter().rev() {
        unsafe {
            if SetParent(h, Some(wall)).is_ok() {
                let _ = RemovePropW(h, PARKED);
                n += 1;
            }
        }
    }
    n
}

/// `adopt_into`, off the main thread (a stuck wallpaper app can't hold up the start).
pub fn adopt(wall: HWND) {
    let wall = wall.0 as isize;
    std::thread::spawn(move || {
        if !parked().is_empty() {
            let n = adopt_into(HWND(wall as *mut _));
            config::log(&format!("desktop: {n} wallpaper app window(s) back on it after the restart"));
        }
    });
}

/// Says in the log when a wallpaper app's window comes to the desktop or goes
/// from it, with what was in front at the time. Asked every couple of seconds.
pub fn watch(wall: HWND) {
    static SEEN: Mutex<Vec<(isize, u32, String)>> = Mutex::new(Vec::new());
    let now: Vec<(isize, u32, String)> = guests_in(wall, unsafe { GetCurrentProcessId() })
        .into_iter()
        .map(|h| (h.0 as isize, pid_of(h), class_of(h)))
        .collect();
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if *seen == now {
        return;
    }
    let front = class_of(unsafe { GetForegroundWindow() });
    for (h, pid, class) in seen.iter().filter(|g| !now.contains(g)) {
        let left = unsafe { IsWindow(Some(HWND(*h as *mut _))) }.as_bool();
        let how = if left { "left the desktop" } else { "was closed" };
        config::log(&format!("desktop: wallpaper app window {class} (process {pid}) {how}; in front: {front}"));
    }
    for (_, pid, class) in now.iter().filter(|g| !seen.contains(g)) {
        config::log(&format!("desktop: wallpaper app window {class} (process {pid}) is on it; in front: {front}"));
    }
    *seen = now;
}

/// A desktop and a wallpaper app in processes of their own, as they are on a
/// PC (a window only dies with a parent of another process this way).
#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::process::{Child, ChildStdin, Command, Stdio};

    const ROLE: &str = "CASCADE_TEST_WALLGUEST";

    fn window(parent: Option<HWND>, x: i32, y: i32) -> HWND {
        let style = if parent.is_some() { WS_CHILD | WS_VISIBLE } else { WS_POPUP };
        // ("STATIC" is every process's: no class to register.)
        unsafe {
            CreateWindowExW(WS_EX_NOACTIVATE, w!("STATIC"), w!(""), style, x, y, 320, 200, parent, None, None, None)
        }
        .expect("a window")
    }

    fn pump(until: impl Fn() -> bool) {
        let mut m = MSG::default();
        while !until() {
            unsafe {
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&m);
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// What the other processes run: "host", or "guest <host's window>".
    /// Says its window, then does what it's told on stdin until that closes.
    #[test]
    #[ignore = "run by keeps_a_wallpaper_apps_window_over_a_restart"]
    fn other_process() {
        let Ok(role) = std::env::var(ROLE) else { return };
        let parent = role.strip_prefix("guest ").map(|h| HWND(h.parse::<isize>().unwrap() as *mut _));
        let h = window(parent, 7, 9);
        println!("\nWINDOW={}", h.0 as isize);
        let _ = std::io::stdout().flush();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().lines().map_while(std::result::Result::ok) {
                let _ = tx.send(line);
            }
        });
        let done = std::cell::Cell::new(false);
        pump(|| {
            match rx.try_recv() {
                Ok(line) if line == "park" => {
                    println!("\nPARKED={}", park_from(h, unsafe { GetCurrentProcessId() }));
                    let _ = std::io::stdout().flush();
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => done.set(true),
                _ => {}
            }
            done.get()
        });
    }

    struct Other {
        child: Child,
        stdin: Option<ChildStdin>,
        out: BufReader<std::process::ChildStdout>,
    }

    impl Other {
        fn start(role: &str) -> (Other, HWND) {
            let mut child = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "wallguest::tests::other_process", "--ignored", "--nocapture"])
                .env(ROLE, role)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut o = Other { stdin: child.stdin.take(), out: BufReader::new(child.stdout.take().unwrap()), child };
            let h = o.answer("WINDOW=");
            (o, HWND(h as *mut _))
        }

        fn answer(&mut self, name: &str) -> isize {
            let mut line = String::new();
            while self.out.read_line(&mut line).unwrap() > 0 {
                if let Some(v) = line.trim().strip_prefix(name) {
                    return v.parse().unwrap();
                }
                line.clear();
            }
            panic!("the other process ended without saying {name}");
        }

        fn end(&mut self) {
            self.stdin = None;
            let _ = self.child.wait();
        }
    }

    impl Drop for Other {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    fn there(h: HWND) -> bool {
        unsafe { IsWindow(Some(h)).as_bool() }
    }

    #[test]
    fn keeps_a_wallpaper_apps_window_over_a_restart() {
        // As it was: the desktop goes, and the wallpaper app's window with it.
        let (mut host, desk) = Other::start("host");
        let (_app, win) = Other::start(&format!("guest {}", desk.0 as isize));
        assert_eq!(guests_in(desk, pid_of(desk)), [win]);
        host.end();
        let until = Instant::now() + Duration::from_secs(5);
        while there(win) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!there(win), "a window outlived the desktop it was in: nothing to fix");

        // Parked first, two apps' windows live on and go into the next desktop.
        let (mut host, desk) = Other::start("host");
        let (_a, back) = Other::start(&format!("guest {}", desk.0 as isize));
        let (_b, front) = Other::start(&format!("guest {}", desk.0 as isize));
        unsafe { SetWindowPos(front, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) }.unwrap();
        writeln!(host.stdin.as_mut().unwrap(), "park").unwrap();
        assert_eq!(host.answer("PARKED="), 2);
        host.end();
        std::thread::sleep(Duration::from_millis(300));
        assert!(there(back) && there(front), "gone with the old desktop");
        assert_eq!(parked(), [front, back]);

        let next = window(None, 0, 0);
        assert_eq!(adopt_into(next), 2);
        assert_eq!(guests_in(next, pid_of(next)), [front, back]);
        assert!(parked().is_empty());
        for h in [front, back] {
            unsafe {
                assert_eq!(GetAncestor(h, GA_PARENT), next);
                assert!(GetPropW(h, PARKED).is_invalid());
                assert!(GetWindowLongW(h, GWL_STYLE) as u32 & WS_VISIBLE.0 != 0, "hidden by the move");
                // Where it was in the desktop.
                let (mut a, mut b) = (RECT::default(), RECT::default());
                GetWindowRect(next, &mut a).unwrap();
                GetWindowRect(h, &mut b).unwrap();
                assert_eq!((b.left - a.left, b.top - a.top, b.right - b.left, b.bottom - b.top), (7, 9, 320, 200));
            }
        }
    }
}
