//! Keep awake: stops the PC sleeping (and the screen going off) for a while.
//! A thread of its own holds Windows' "system required" state until the time
//! is up or it's turned off; nothing runs while it's off.

use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use windows::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED};

/// When it ends (Unix seconds), 0 for off, i64::MAX for until turned off.
static UNTIL: AtomicI64 = AtomicI64::new(0);
/// Bumped each time it's set, so an older thread knows to stop.
static GEN: AtomicU32 = AtomicU32::new(0);

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// Keeps the PC awake for `minutes` (0: until turned off).
pub fn start(minutes: u32) {
    let until = if minutes == 0 { i64::MAX } else { now() + minutes as i64 * 60 };
    UNTIL.store(until, Ordering::Release);
    let gen = GEN.fetch_add(1, Ordering::AcqRel) + 1;
    std::thread::spawn(move || unsafe {
        SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED);
        while GEN.load(Ordering::Acquire) == gen && now() < UNTIL.load(Ordering::Acquire) {
            std::thread::sleep(std::time::Duration::from_secs(5));
        }
        SetThreadExecutionState(ES_CONTINUOUS);
        if GEN.load(Ordering::Acquire) == gen {
            UNTIL.store(0, Ordering::Release);
        }
    });
}

pub fn stop() {
    UNTIL.store(0, Ordering::Release);
    GEN.fetch_add(1, Ordering::AcqRel);
}

/// What it's doing, for Start: None when off.
pub fn status() -> Option<String> {
    let until = UNTIL.load(Ordering::Acquire);
    if until == 0 {
        return None;
    }
    if until == i64::MAX {
        return Some("Keeping the PC awake until you turn it off".into());
    }
    let left = (until - now()).max(0);
    let (h, m) = (left / 3600, (left % 3600 + 59) / 60);
    Some(match (h, m) {
        (0, m) => format!("Keeping the PC awake for {m} more min"),
        (h, 0) => format!("Keeping the PC awake for {h} more h"),
        (h, m) => format!("Keeping the PC awake for {h} h {m} min more"),
    })
}
