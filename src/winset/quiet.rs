//! Quiet hours, Cascade's own: one switch (Do not disturb) that holds every
//! alert Cascade would pop up, the notch's and the toasts', and an optional
//! schedule that turns it on by itself. What was held is let out as one
//! summary when it ends (see `ui::release_quiet`). Notifications still go in
//! the widgets panel's list meanwhile.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

use windows::Win32::System::SystemInformation::GetLocalTime;

use crate::config;

/// The schedules offered: (from, to) in hours, or none.
pub const SCHEDULES: [Option<(u32, u32)>; 8] = [
    None,
    Some((20, 7)),
    Some((21, 7)),
    Some((22, 6)),
    Some((22, 7)),
    Some((22, 8)),
    Some((23, 8)),
    Some((9, 17)),
];

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Quiet {
    /// None: only the switch. Else the hours it comes on by itself.
    pub hours: Option<(u32, u32)>,
    /// Also quiet while an app is fullscreen (a game, a film).
    pub fullscreen: bool,
}

static SETTINGS: Mutex<Option<Quiet>> = Mutex::new(None);
static MANUAL: AtomicBool = AtomicBool::new(false);
/// Unix seconds: the switch was turned off during a scheduled period, so the
/// schedule stays off until then.
static OFF_UNTIL: AtomicU64 = AtomicU64::new(0);

fn path() -> std::path::PathBuf {
    config::dir().join("quiet")
}

fn parse(text: &str) -> Quiet {
    let mut q = Quiet::default();
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        match k.trim() {
            "hours" => {
                q.hours = v.trim().split_once('-').and_then(|(a, b)| {
                    let (a, b) = (a.parse::<u32>().ok()?, b.parse::<u32>().ok()?);
                    (a < 24 && b < 24 && a != b).then_some((a, b))
                })
            }
            "fullscreen" => q.fullscreen = v.trim() == "true",
            _ => {}
        }
    }
    q
}

pub fn settings() -> Quiet {
    *SETTINGS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(|| parse(&std::fs::read_to_string(path()).unwrap_or_default()))
}

pub fn update(f: impl FnOnce(&mut Quiet)) {
    let mut q = settings();
    f(&mut q);
    *SETTINGS.lock().unwrap_or_else(|e| e.into_inner()) = Some(q);
    let hours = q.hours.map(|(a, b)| format!("{a}-{b}")).unwrap_or_default();
    let _ = std::fs::write(path(), format!("hours={hours}\nfullscreen={}\n", q.fullscreen));
    super::changed();
}

/// Reads the saved switch back (Cascade is starting).
pub fn start() {
    let on = std::fs::read_to_string(config::dir().join("dnd")).is_ok_and(|t| t.trim() == "1");
    MANUAL.store(on, Ordering::Relaxed);
}

/// Whether hour `h` falls in `from`..`to` (which may run past midnight).
fn in_hours(h: u32, (from, to): (u32, u32)) -> bool {
    if from <= to {
        (from..to).contains(&h)
    } else {
        h >= from || h < to
    }
}

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Minutes from now (`h`:`m`) until the hour `to` next comes round.
fn minutes_until(h: u32, m: u32, to: u32) -> u64 {
    let d = (to * 60 + 1440 - (h * 60 + m)) % 1440;
    if d == 0 { 1440 } else { d as u64 }
}

fn clock() -> (u32, u32) {
    let t = unsafe { GetLocalTime() };
    (t.wHour as u32, t.wMinute as u32)
}

/// The schedule says quiet now (and the switch wasn't turned off for it).
pub fn scheduled_now() -> bool {
    let Some(hours) = settings().hours else { return false };
    in_hours(clock().0, hours) && unix_now() >= OFF_UNTIL.load(Ordering::Relaxed)
}

/// The switch's own state (what the toggle shows).
pub fn manual() -> bool {
    MANUAL.load(Ordering::Relaxed)
}

/// Whether the switch shows on: turned on, or the schedule's quiet now.
pub fn on() -> bool {
    manual() || scheduled_now()
}

/// Whether alerts are held now; `fullscreen` is whether an app is fullscreen.
pub fn active(fullscreen: bool) -> bool {
    on() || (fullscreen && settings().fullscreen)
}

/// The Do not disturb switch. Turning it off during the schedule turns that
/// period off too (it comes back with the next one).
pub fn set(on: bool) {
    MANUAL.store(on, Ordering::Relaxed);
    let _ = std::fs::write(config::dir().join("dnd"), if on { "1" } else { "0" });
    if on {
        OFF_UNTIL.store(0, Ordering::Relaxed);
    } else if let Some((_, to)) = settings().hours {
        let (h, m) = clock();
        if scheduled_now() {
            OFF_UNTIL.store(unix_now() + minutes_until(h, m, to) * 60, Ordering::Relaxed);
        }
    }
    super::changed();
}

fn text(h: Option<(u32, u32)>) -> String {
    match h {
        None => "Only when I turn it on".into(),
        Some((a, b)) => format!("{a}:00 to {b}:00 every day"),
    }
}

pub fn schedule_label() -> String {
    text(settings().hours)
}

pub fn pick_schedule(owner: windows::Win32::Foundation::HWND) {
    let names: Vec<String> = SCHEDULES.iter().map(|h| text(*h)).collect();
    let cur = SCHEDULES.iter().position(|h| *h == settings().hours);
    if let Some(i) = super::pick(owner, &names, cur) {
        update(|q| q.hours = SCHEDULES[i]);
    }
}

pub fn desc() -> String {
    let q = settings();
    match (q.hours, scheduled_now()) {
        (None, _) => "Holds the notch's alerts and notification pop-ups; they still go in the list.".into(),
        (Some((_, to)), true) => format!("Quiet until {to}:00."),
        (Some((from, _)), false) => format!("Holds the notch's alerts and pop-ups; comes on by itself at {from}:00."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn past_midnight() {
        assert!(in_hours(23, (22, 7)) && in_hours(3, (22, 7)) && !in_hours(12, (22, 7)));
        assert!(in_hours(10, (9, 17)) && !in_hours(17, (9, 17)));
    }

    #[test]
    fn waits_until_the_end() {
        assert_eq!(minutes_until(23, 30, 7), 450);
        assert_eq!(minutes_until(6, 59, 7), 1);
        assert_eq!(minutes_until(7, 0, 7), 1440);
    }

    #[test]
    fn reads_its_file() {
        assert_eq!(parse("hours=22-7\nfullscreen=true\n"), Quiet { hours: Some((22, 7)), fullscreen: true });
        assert_eq!(parse("hours=\n"), Quiet::default());
        assert_eq!(parse("hours=5-5\n").hours, None);
    }
}
