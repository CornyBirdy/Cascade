//! The thread that looks at what the scenes ask about, every couple of
//! seconds, and hands Cascade what it saw when that changed (`Facts`).
//! It starts with the first scene that comes on by itself, reads only what
//! those scenes ask about, and sleeps while there are none.
//!
//! What Cascade already hears about (the music, the lock, the calendar, the
//! focus timer) it's told, with `tell`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use windows::core::{BOOL, HSTRING};
use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HWND, LPARAM};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_QWORD};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::WindowsAndMessaging::*;

use super::model::{Scene, When};
use super::{lock, Facts};
use crate::capture::games::{stem, Games};
use crate::msg;

/// How often it looks.
const EVERY: Duration = Duration::from_secs(2);
/// Cascade starting: the music, Bluetooth and the like take a moment to be known.
const FIRST: Duration = Duration::from_secs(6);
/// A moment (an unlock) nobody looked at in this long has gone by.
const STALE: Duration = Duration::from_secs(20);

/// What Cascade tells it.
#[derive(Default)]
pub struct Told {
    pub playing: bool,
    pub locked: bool,
    pub focus: bool,
    /// The calendar's events, from when to when (local seconds since 1970).
    pub events: Vec<(i64, i64)>,
    pub unlocked: Option<Instant>,
    pub started: Option<Instant>,
}

#[derive(Default)]
struct State {
    told: Told,
    /// The scenes that come on by themselves.
    scenes: Arc<Vec<Scene>>,
    running: bool,
    /// The earliest look Cascade was too busy to take (see `missed`): when
    /// the one before it was.
    missed: Option<i64>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static WAKE: Condvar = Condvar::new();
/// Look again and say so even if nothing changed (a scene is about to end).
static AGAIN: AtomicBool = AtomicBool::new(false);

/// Tells the watcher something Cascade heard about.
pub fn tell(f: impl FnOnce(&mut Told)) {
    let mut s = lock(&STATE);
    f(&mut s.get_or_insert_default().told);
    WAKE.notify_all();
}

/// Tells it whether something's playing (often, so it only looks when that changes).
pub fn playing(on: bool) {
    if lock(&STATE).get_or_insert_default().told.playing != on {
        tell(|t| t.playing = on);
    }
}

/// Asks for one more look, whatever it sees.
pub fn again() {
    AGAIN.store(true, Ordering::Release);
}

/// Cascade couldn't take `f` (it was in the middle of something): the next
/// look says it all again, with the moments that were in it.
pub fn missed(f: &Facts) {
    let mut s = lock(&STATE);
    let st = s.get_or_insert_default();
    st.missed = Some(st.missed.map_or(f.before, |b| b.min(f.before)));
    if f.unlocked {
        st.told.unlocked = Some(Instant::now());
    }
    if f.started {
        st.told.started = Some(Instant::now());
    }
    again();
}

/// Watches for `all`'s automatic scenes from now on.
pub fn follow(all: &[Scene]) {
    let mut s = lock(&STATE);
    let st = s.get_or_insert_default();
    st.scenes = Arc::new(all.iter().filter(|s| s.auto && !s.when.is_empty()).cloned().collect());
    if !st.running && !st.scenes.is_empty() {
        st.running = true;
        crate::named("scenes", run);
    }
    AGAIN.store(true, Ordering::Release);
    WAKE.notify_all();
}

fn run() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    std::thread::sleep(FIRST);
    let mut eyes = Eyes::default();
    let mut last: Option<Facts> = None;
    let mut before = crate::clockdata::Local::now().key();
    loop {
        // What to look for, and what Cascade said.
        let (scenes, mut f) = {
            let mut s = lock(&STATE);
            while s.as_ref().is_none_or(|s| s.scenes.is_empty()) {
                s = WAKE.wait(s).unwrap_or_else(|e| e.into_inner());
                last = None;
                before = crate::clockdata::Local::now().key();
            }
            let Some(st) = s.as_mut() else { continue };
            if let Some(b) = st.missed.take() {
                before = before.min(b);
            }
            let t = &mut st.told;
            let recent = |at: Option<Instant>| at.is_some_and(|t| t.elapsed() < STALE);
            let local = crate::clockdata::Local::now();
            let secs = local.key() * 60 + local.second as i64;
            let f = Facts {
                now: local.key(),
                weekday: local.weekday,
                playing: t.playing,
                locked: t.locked,
                focus: t.focus,
                event: t.events.iter().any(|&(a, b)| a <= secs && secs < b),
                unlocked: recent(t.unlocked.take()),
                started: recent(t.started.take()),
                ..Default::default()
            };
            (st.scenes.clone(), f)
        };
        eyes.look(&scenes, &mut f);
        // (`before` changes with every look, so it's left out of this.)
        if AGAIN.swap(false, Ordering::AcqRel) || last.as_ref() != Some(&f) {
            last = Some(f.clone());
            f.before = std::mem::replace(&mut before, f.now);
            let p = Box::into_raw(Box::new(f));
            if !msg::post(msg::SCENES, super::FACTS, p as isize) {
                drop(unsafe { Box::from_raw(p) });
            }
        }
        let s = lock(&STATE);
        drop(WAKE.wait_timeout(s, EVERY));
    }
}

/// What it keeps between looks.
#[derive(Default)]
struct Eyes {
    games: Option<Games>,
    /// Programs with a window: their name, if they're a game.
    seen: HashMap<u32, Option<String>>,
    front: String,
    bluetooth: Option<Instant>,
}

impl Eyes {
    fn look(&mut self, scenes: &[Scene], f: &mut Facts) {
        let all = || scenes.iter().flat_map(|s| s.when.iter());
        let want = |m: fn(&When) -> bool| all().any(m);
        // Programs asked for by name.
        let named: Vec<&String> = all()
            .filter_map(|w| match w {
                When::App { app, .. } | When::Game { app, .. } if !app.is_empty() => Some(app),
                _ => None,
            })
            .collect();
        if !named.is_empty() {
            let running = processes();
            f.apps = named.iter().filter(|a| running.contains(**a)).map(|a| a.to_string()).collect();
            f.apps.sort();
            f.apps.dedup();
        }
        if want(|w| matches!(w, When::Game { app, .. } if app.is_empty())) {
            f.games = self.games();
        } else {
            self.games = None;
        }
        if want(|w| matches!(w, When::Front { .. })) {
            // Cascade's own windows (Start, this page) don't count as leaving the app.
            if let Some(name) = front() {
                self.front = name;
            }
            if all().any(|w| matches!(w, When::Front { app, .. } if *app == self.front)) {
                f.front = self.front.clone();
            }
        }
        if want(|w| matches!(w, When::Fullscreen)) {
            f.fullscreen = crate::shell::fullscreen_now();
        }
        if want(|w| matches!(w, When::Plugged { .. } | When::Battery { .. })) {
            let mut p = SYSTEM_POWER_STATUS::default();
            if unsafe { GetSystemPowerStatus(&mut p) }.is_ok() {
                f.plugged = p.ACLineStatus != 0;
                f.battery = (p.BatteryLifePercent <= 100).then_some(p.BatteryLifePercent);
            }
        }
        if want(|w| matches!(w, When::Wifi { .. })) {
            f.wifi = crate::winset::netcfg::wifi_name().unwrap_or_default();
        }
        if want(|w| matches!(w, When::Bluetooth { .. })) {
            if self.bluetooth.is_none_or(|t| t.elapsed() > Duration::from_secs(10)) {
                self.bluetooth = Some(Instant::now());
                crate::bt::start();
                crate::bt::refresh();
            }
            let on = crate::bt::report().devices;
            f.bluetooth = on.into_iter().filter(|d| d.connected).map(|d| d.name).collect();
        }
        if want(|w| matches!(w, When::Screens)) {
            f.screens = unsafe { GetSystemMetrics(SM_CMONITORS) }.max(0) as usize;
        }
        if want(|w| matches!(w, When::Output { .. })) {
            f.output = crate::winset::audio::output_id().unwrap_or_default();
        }
        if want(|w| matches!(w, When::Mic)) {
            f.mic = in_use("microphone");
        }
        if want(|w| matches!(w, When::Camera)) {
            f.camera = in_use("webcam");
        }
        if want(|w| matches!(w, When::Idle { .. })) {
            f.idle = idle_mins();
        }
        // Not asked about, so a change isn't news.
        if !want(|w| matches!(w, When::Playing)) {
            f.playing = false;
        }
        if !want(|w| matches!(w, When::Event)) {
            f.event = false;
        }
    }

    /// The games with a window open, as Clips tells them (`capture::games`).
    fn games(&mut self) -> Vec<String> {
        let games = self.games.get_or_insert_with(|| Games::load(&crate::config::Config::load().clips));
        let mut seen = HashMap::new();
        for (_, pid) in windows(false) {
            let known = self.seen.remove(&pid).unwrap_or_else(|| {
                crate::dock::process_path(pid).filter(|p| games.is_game(p)).map(|p| stem(&p))
            });
            seen.insert(pid, known);
        }
        self.seen = seen;
        let mut out: Vec<String> = self.seen.values().flatten().cloned().collect();
        out.sort();
        out.dedup();
        out
    }
}

/// Every program running: names, lowercase, without ".exe".
fn processes() -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snap, &mut e).is_ok();
        while more {
            let n = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(0);
            out.insert(stem(&String::from_utf16_lossy(&e.szExeFile[..n])));
            more = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    out
}

/// The app in front; None while that's Cascade itself or nothing.
fn front() -> Option<String> {
    let h = unsafe { GetForegroundWindow() };
    if h.is_invalid() {
        return None;
    }
    let pid = crate::dock::app_pid(h)?;
    (pid != std::process::id()).then(|| crate::dock::process_path(pid)).flatten().map(|p| stem(&p))
}

/// The windows apps have open, with whose they are: visible ones with a
/// title, not tool windows. `here`: only those on this desktop.
pub fn windows(here: bool) -> Vec<(HWND, u32)> {
    unsafe extern "system" fn each(h: HWND, lp: LPARAM) -> BOOL {
        let (out, here) = &mut *(lp.0 as *mut (Vec<(HWND, u32)>, bool));
        let tool = GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0;
        if IsWindowVisible(h).as_bool() && !tool && GetWindowTextLengthW(h) > 0 && !(*here && crate::dock::cloaked_by(h) != 0) {
            if let Some(pid) = crate::dock::app_pid(h) {
                if pid != std::process::id() {
                    out.push((h, pid));
                }
            }
        }
        true.into()
    }
    let mut out = (Vec::new(), here);
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut out as *mut _ as isize));
    }
    out.0
}

fn idle_mins() -> u16 {
    let mut i = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    unsafe {
        if !GetLastInputInfo(&mut i).as_bool() {
            return 0;
        }
        (GetTickCount().wrapping_sub(i.dwTime) / 60_000).min(u16::MAX as u32) as u16
    }
}

/// Whether an app is using the microphone or camera now, from Windows' own
/// record of it (what its "in use" icon shows): each app has when it last
/// started and stopped, and no stop yet means it's using it.
fn in_use(what: &str) -> bool {
    let root = format!("Software\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\{what}");
    let time = |key: &str, value: &str| -> Option<u64> {
        let (mut v, mut size) = (0u64, 8u32);
        let r = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                &HSTRING::from(key),
                &HSTRING::from(value),
                RRF_RT_REG_QWORD,
                None,
                Some(&mut v as *mut u64 as *mut _),
                Some(&mut size),
            )
        };
        (r == ERROR_SUCCESS).then_some(v)
    };
    let using = |parent: &str| {
        crate::winset::subkeys(HKEY_CURRENT_USER, parent, Default::default()).iter().any(|app| {
            // Cascade's own: Clips records the microphone all the time.
            let key = format!("{parent}\\{app}");
            !app.to_ascii_lowercase().contains("cascade")
                && time(&key, "LastUsedTimeStop") == Some(0)
                && time(&key, "LastUsedTimeStart").is_some_and(|t| t > 0)
        })
    };
    using(&root) || using(&format!("{root}\\NonPackaged"))
}
