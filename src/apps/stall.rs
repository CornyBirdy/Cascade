//! What an app's window was at when it stopped answering, for the log: a
//! freeze can't be asked afterwards, and the player's calls into Windows are
//! where one can come from (its own threads and the graphics driver's).

use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::*;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::*;

/// How often it's looked at, and how long without an answer is a freeze.
const LOOK: Duration = Duration::from_secs(3);
const FROZEN: u32 = 3000;

/// What each thread is in the middle of, the innermost last.
static AT: Mutex<Vec<(u32, &'static str)>> = Mutex::new(Vec::new());

/// This thread is at `what` until the value returned goes.
pub fn at(what: &'static str) -> At {
    let me = unsafe { GetCurrentThreadId() };
    AT.lock().unwrap_or_else(|e| e.into_inner()).push((me, what));
    At(me)
}

pub struct At(u32);

impl Drop for At {
    fn drop(&mut self) {
        let mut all = AT.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = all.iter().rposition(|a| a.0 == self.0) {
            all.remove(i);
        }
    }
}

/// What `thread` is in the middle of, in words ("a message, moving the picture").
fn doing(thread: u32) -> Option<String> {
    let all = AT.lock().unwrap_or_else(|e| e.into_inner());
    let mine: Vec<&str> = all.iter().filter(|a| a.0 == thread).map(|a| a.1).collect();
    (!mine.is_empty()).then(|| mine.join(", "))
}

/// Writes to the log when `hwnd` stops answering, what it was at, and for
/// how long. At rest (nothing it's in the middle of) it isn't disturbed.
pub fn watch(hwnd: HWND, title: &str) {
    let (hwnd, title) = (hwnd.0 as isize, title.to_string());
    let _ = std::thread::Builder::new().name("app stalls".into()).spawn(move || unsafe {
        let hwnd = HWND(hwnd as _);
        let thread = GetWindowThreadProcessId(hwnd, None);
        let answers = |ms| SendMessageTimeoutW(hwnd, WM_NULL, WPARAM(0), LPARAM(0), SMTO_NORMAL, ms, None).0 != 0;
        loop {
            std::thread::sleep(LOOK);
            if !IsWindow(Some(hwnd)).as_bool() {
                return;
            }
            // (A menu or a box running its own loop still answers.)
            if doing(thread).is_none() || answers(FROZEN) {
                continue;
            }
            let Some(what) = doing(thread) else { continue };
            let since = Instant::now();
            crate::config::log(&format!("apps: {title} stopped answering, at: {what}"));
            while IsWindow(Some(hwnd)).as_bool() && !answers(FROZEN) {
                std::thread::sleep(Duration::from_millis(500));
            }
            let secs = since.elapsed().as_secs_f32() + FROZEN as f32 / 1000.0;
            crate::config::log(&format!("apps: {title} answers again, after {secs:.0} s"));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_what_a_thread_is_at_innermost_last() {
        let me = unsafe { GetCurrentThreadId() };
        assert_eq!(doing(me), None);
        let a = at("a message");
        {
            let _b = at("moving the picture");
            std::thread::spawn(|| drop(at("something else"))).join().unwrap();
            assert_eq!(doing(me).unwrap(), "a message, moving the picture");
        }
        assert_eq!(doing(me).unwrap(), "a message");
        drop(a);
        assert_eq!(doing(me), None);
    }
}
