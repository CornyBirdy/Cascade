//! Game clips: while a game is in front, the last minute or so of it is kept
//! in memory, and a key (or the notch) saves it as a clip. Meant to become a
//! package of its own; until then it lives here, and does nothing at all
//! while it's off: no process, no thread, no hook, no timer.
//!
//! Cascade's side is small: `Watch` checks the window in front against the
//! game list when the foreground changes (an event Cascade already gets),
//! starts the capture helper (`cascade.exe --capture`, see `helper`) for a
//! game, registers the clip key while it runs, and turns the helper's lines
//! into notch pop-ups. The helper does the heavy work in its own process, so
//! a driver problem there can't take the taskbar down with it.
//!
//! Two games open at once: the one in front records. When another game comes
//! to the front, the one that was recording is put on hold (its helper stops
//! taking the picture and sound but keeps its last minute) and a helper starts
//! for the new one; switching back lets the held one carry on, so its clip
//! still has what came before. The two share the memory limit, only one is
//! ever held (a third game ends the oldest), and a held one ends by itself
//! after a while. The clip key always saves the game being recorded.
//!
//! Or the recording stays put (`clips_two_games = first`, or Switch back
//! pressed on the pop-up): another game coming to the front only gets a
//! pop-up offering to switch to it.

pub mod cue;
pub mod games;
pub mod helper;
pub mod highlights;
pub mod keys;
pub mod settings;
pub mod shot;

use std::io::{BufRead, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS};
use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, GetWindowThreadProcessId, IsWindowVisible};

use crate::{config, msg};
use games::Games;
use settings::Settings;

/// The shortcuts' ids for RegisterHotKey (WM_HOTKEY's wParam): save a
/// clip, start or stop a recording, add a bookmark.
pub const HOTKEY_ID: i32 = 0x5D01;
pub const RECORD_ID: i32 = 0x5D02;
pub const MARK_ID: i32 = 0x5D03;
pub const THIS_ID: i32 = 0x5D04;
pub const SHOT_ID: i32 = 0x5D05;

use settings::Action;

fn hotkey_id(a: Action) -> i32 {
    match a {
        Action::Clip => HOTKEY_ID,
        Action::Record => RECORD_ID,
        Action::Mark => MARK_ID,
        Action::This => THIS_ID,
        Action::Shot => SHOT_ID,
    }
}

/// The id of a shortcut pressed with `mods` held, more than it's made of (see `Watch::sync_held`).
fn held_id(id: i32, mods: u32) -> i32 {
    id + ((mods as i32) << 8)
}

/// What a WM_HOTKEY id is, if it's one of these, and whether it came with
/// more modifiers held than the shortcut has.
pub fn action_of(id: i32) -> Option<(Action, bool)> {
    [Action::Clip, Action::Record, Action::Mark, Action::This, Action::Shot]
        .into_iter()
        .find_map(|a| (0..8).find(|&m| held_id(hotkey_id(a), m) == id).map(|m| (a, m != 0)))
}

/// What the helper said.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Recording: the codec, size and frame rate.
    Started { codec: String, w: u32, h: u32, fps: u32 },
    /// A clip was saved.
    Saved { secs: u32, path: std::path::PathBuf },
    /// A recording started (the record key).
    Recording,
    /// A recording was stopped and saved.
    Recorded { secs: u32, path: std::path::PathBuf },
    /// A bookmark was added.
    Marked,
    /// A screenshot was saved (and put on the clipboard, if `copied`).
    Shot { path: std::path::PathBuf, copied: bool },
    /// Something went wrong (said as a sentence).
    Problem(String),
    /// Cascade's own word on why nothing happened (said like a problem, but
    /// not one of the helper's: it doesn't count against the run).
    Notice(String),
    /// The helper (`Running::id`) ended.
    Stopped(u32),
    /// The game on hold came back to the front and carries on; the one put on hold instead.
    Back { held: Option<String> },
    /// Cascade's own: another game came to the front and the recording stayed
    /// where it was (the pop-up's game); `Watch::switch` moves it.
    Other,
    /// Cascade's own: the game list has been read, so the window in front
    /// can be looked at (a game already playing when Cascade started, such
    /// as after an update, records straight away instead of at the next alt-tab).
    Listed,
}

/// One line of the helper's output.
pub fn parse(line: &str) -> Option<Event> {
    let (word, rest) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
    match word {
        "started" => {
            let mut it = rest.split_whitespace();
            let codec = it.next()?.to_string();
            let (w, h) = it.next()?.split_once('x')?;
            let fps = it.next()?.parse().ok()?;
            Some(Event::Started { codec, w: w.parse().ok()?, h: h.parse().ok()?, fps })
        }
        "saved" => {
            let (secs, path) = rest.split_once(' ')?;
            Some(Event::Saved { secs: secs.parse().ok()?, path: path.into() })
        }
        "recording" => Some(Event::Recording),
        "recorded" => {
            let (secs, path) = rest.split_once(' ')?;
            Some(Event::Recorded { secs: secs.parse().ok()?, path: path.into() })
        }
        "marked" => Some(Event::Marked),
        // "shot copied <path>" or "shot saved <path>".
        "shot" => {
            let (how, path) = rest.split_once(' ')?;
            Some(Event::Shot { path: path.into(), copied: how == "copied" })
        }
        "error" => Some(Event::Problem(rest.to_string())),
        // A word from the helper that isn't a failure (the drive nearly full).
        "notice" => Some(Event::Notice(rest.to_string())),
        _ => None,
    }
}

/// The helper running for one game (or the whole screen: pid 0).
struct Running {
    child: Child,
    input: ChildStdin,
    pid: u32,
    since: Instant,
    /// Which run this is, so a late "ended" from the last one isn't taken for this one's.
    id: u32,
}

/// What the "record this window" key did (see `Watch::record_this`).
pub enum This {
    /// Started recording it: its name, and its exe name to add to the games list (if it isn't on it).
    Started { name: String, add: Option<String> },
    /// It's already being recorded.
    Already(String),
    /// Nothing that can be recorded is in front (the desktop, Cascade, or everything's recorded anyway).
    Nothing,
}

/// The name of the app at `path`: its description, or its file name.
fn app_name(path: &str) -> String {
    crate::icons::exe_description(path).unwrap_or_else(|| {
        let file = path.rsplit(['\\', '/']).next().unwrap_or(path);
        file.trim_end_matches(".exe").trim_end_matches(".EXE").to_string()
    })
}

/// Windows that are the desktop or the shell, not an app.
fn is_shell(hwnd: HWND) -> bool {
    let mut buf = [0u16; 64];
    let n = unsafe { windows::Win32::UI::WindowsAndMessaging::GetClassNameW(hwnd, &mut buf) } as usize;
    let class = String::from_utf16_lossy(&buf[..n.min(buf.len())]);
    matches!(class.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd")
}

/// The window covers its whole screen (fullscreen, exclusive or borderless).
fn is_fullscreen(hwnd: HWND) -> bool {
    unsafe {
        let mut r = RECT::default();
        if GetWindowRect(hwnd, &mut r).is_err() {
            return false;
        }
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() {
            return false;
        }
        let m = mi.rcMonitor;
        r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom
    }
}

pub struct Watch {
    main: HWND,
    settings: Settings,
    /// The game list, read on a thread when game clips turn on.
    games: Arc<Mutex<Option<Games>>>,
    running: Option<Running>,
    /// The shortcuts registered now.
    keys: Vec<i32>,
    /// A game that was recording before another came to the front: on hold,
    /// its last minute kept (see the top of this file).
    held: Option<Running>,
    /// The game names of `running` and `held`, for pop-ups.
    names: (String, String),
    /// A recording (the record key) is running.
    pub recording: bool,
    /// Switch back was pressed: the recording stays on this game until it ends.
    stay: bool,
    /// The game offered a switch to (`Event::Other`): pid, window, name.
    offer: Option<(u32, isize, String)>,
    /// The game that last failed to record, so a broken one isn't retried at every alt-tab.
    failed: Option<(u32, Instant)>,
    /// The "record this window" key is registered (whenever clips are on).
    this_key: bool,
    /// The screenshot key is registered (whenever clips are on).
    shot_key: bool,
    /// The shortcuts taken with more modifiers held, while a game is in front: (id, modifiers, key).
    held_keys: Vec<(i32, u32, u32)>,
    /// Runs started, for `Running::id`.
    runs: u32,
    /// The app in front last told to a whole-screen helper.
    told: String,
    /// The last problem the helper said, and the run that said it, so the
    /// clip key can say why nothing's recording (whole screen).
    problem: Option<(u32, String)>,
}

/// The window covers most of its screen (a game's own launcher or settings
/// box, a small window, doesn't start a recording).
fn is_big(hwnd: HWND) -> bool {
    unsafe {
        let mut r = RECT::default();
        if GetWindowRect(hwnd, &mut r).is_err() {
            return false;
        }
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() {
            return false;
        }
        let m = mi.rcMonitor;
        let area = |r: RECT| (r.right - r.left).max(0) as i64 * (r.bottom - r.top).max(0) as i64;
        area(r) * 2 >= area(m)
    }
}

impl Watch {
    pub fn new(main: HWND) -> Self {
        Self {
            main,
            settings: Settings::default(),
            games: Arc::new(Mutex::new(None)),
            running: None,
            held: None,
            names: (String::new(), String::new()),
            keys: Vec::new(),
            recording: false,
            stay: false,
            offer: None,
            failed: None,
            this_key: false,
            shot_key: false,
            held_keys: Vec::new(),
            runs: 0,
            told: String::new(),
            problem: None,
        }
    }

    /// The whole screen is recorded (`clips_target = everything`).
    fn everything(&self) -> bool {
        self.settings.clipping() && self.settings.target == "everything"
    }

    /// The settings changed (or were first read).
    pub fn configure(&mut self, s: &Settings) {
        let old = std::mem::replace(&mut self.settings, s.clone());
        // The games' files that ask them to say what happens (see `highlights`).
        let tell = highlights::wanted(s);
        if tell != highlights::wanted(&old) {
            crate::named("clips highlights", move || highlights::set_up(tell));
        }
        if !s.on {
            self.stop();
            self.set_this_key(false);
            self.set_shot_key(false);
            *self.games.lock().unwrap_or_else(|e| e.into_inner()) = None;
            return;
        }
        // The package is on but clipping, inside it, is off: nothing records
        // and no clip key is taken, but the screenshot key still works (it
        // takes the window in front without a helper).
        if !s.capture {
            self.stop();
            self.failed = None;
            self.problem = None;
            self.set_this_key(false);
            if old.shot_key != s.shot_key {
                self.set_shot_key(false);
            }
            self.set_shot_key(true);
            *self.games.lock().unwrap_or_else(|e| e.into_inner()) = None;
            return;
        }
        // The "record this window" key, while clips are on (it has nothing to do when everything's recorded).
        if old.this_key != s.this_key || old.target != s.target {
            self.set_this_key(false);
        }
        self.set_this_key(s.target != "everything");
        // The screenshot key, whenever clips are on (taken again if it changed).
        if old.shot_key != s.shot_key {
            self.set_shot_key(false);
        }
        self.set_shot_key(true);
        if old.two_games != s.two_games {
            (self.stay, self.offer) = (false, None);
        }
        let loaded = self.games.lock().is_ok_and(|g| g.is_some());
        if old == *s && loaded {
            return;
        }
        // Only the game lists changed (a game added with the key or from Settings):
        // read them again, but leave what's recording now as it is.
        // The sound cues are Cascade's, not the helper's: changing them leaves it alone too,
        // as do the screenshot key and what Clips (its gallery, its Share) remembers.
        let lists_only = Settings {
            games: s.games.clone(),
            blocked: s.blocked.clone(),
            cues: s.cues,
            cue_volume: s.cue_volume,
            shot_key: s.shot_key.clone(),
            shot_copy: s.shot_copy,
            export_mb: s.export_mb,
            show: s.show.clone(),
            group: s.group.clone(),
            sort: s.sort.clone(),
            eye: s.eye.clone(),
            highlights_shown: s.highlights_shown,
            size: s.size.clone(),
            export_copy: s.export_copy,
            two_games: s.two_games.clone(),
            // (A game only hears it's wanted as it starts, so the next one played
            // has them; the whole screen's helper starts again to listen.)
            highlights: if self.everything() { old.highlights } else { s.highlights },
            ..old.clone()
        } == *s;
        if !(lists_only && loaded) {
            // New settings take effect from the next game (or this one, the next
            // time it comes to the front).
            self.stop();
            self.failed = None;
            self.problem = None;
            if self.everything() {
                self.start(0, HWND::default(), "Desktop");
            }
        }
        // The whole screen: the keys are taken for as long as clips are on,
        // so one pressed while the helper isn't running says why, not nothing.
        if self.everything() {
            self.register_keys();
        }
        let (games, s) = (self.games.clone(), s.clone());
        crate::named("clips games", move || {
            let g = Games::load(&s);
            config::log(&format!("capture: game list read ({})", g.summary()));
            *games.lock().unwrap_or_else(|e| e.into_inner()) = Some(g);
            post(Event::Listed, "");
        });
    }

    /// What a restart now would cut short, as the name of the game (or app)
    /// being recorded: a recording made with the record key, or a game kept
    /// in the background (the clip key's last minute and the timeline), one
    /// on hold included. Recording the whole screen, only while a game or a
    /// fullscreen app is in front (the desktop starts again a moment later).
    /// None when nothing would be lost, and with recording by hand only.
    pub fn busy(&mut self) -> Option<String> {
        if !self.settings.clipping() {
            return None;
        }
        let live = |r: &mut Option<Running>| r.as_mut().is_some_and(|r| matches!(r.child.try_wait(), Ok(None)));
        let (running, held) = (live(&mut self.running), live(&mut self.held));
        if self.recording && running {
            return Some(self.names.0.clone());
        }
        if !self.settings.background() {
            return None;
        }
        if self.everything() {
            if !running {
                return None;
            }
            let fg = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
            let mut pid = 0u32;
            unsafe {
                GetWindowThreadProcessId(fg, Some(&mut pid));
            }
            if fg.0.is_null() || pid == 0 || pid == std::process::id() || is_shell(fg) {
                return None;
            }
            let path = crate::dock::process_path(pid)?;
            let is_game = self.games.lock().ok().and_then(|g| g.as_ref().map(|g| g.is_game(&path))).unwrap_or(false);
            return (is_game || is_fullscreen(fg)).then(|| app_name(&path));
        }
        match (running, held) {
            (true, _) => Some(self.names.0.clone()),
            (false, true) => Some(self.names.1.clone()),
            _ => None,
        }
    }

    /// A window came to the front.
    pub fn on_foreground(&mut self, hwnd: HWND) {
        if !self.settings.clipping() {
            return;
        }
        let mut pid = 0u32;
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
        }
        if pid == 0 || pid == std::process::id() {
            return;
        }
        if self.everything() {
            self.follow_front(hwnd, pid);
            return;
        }
        if self.running.as_mut().is_some_and(|r| !matches!(r.child.try_wait(), Ok(None))) {
            self.stop_running();
        }
        if self.held.as_mut().is_some_and(|r| !matches!(r.child.try_wait(), Ok(None))) {
            self.held = None;
        }
        if self.running.as_ref().is_some_and(|r| r.pid == pid) {
            return; // this game's recording already
        }
        // A recording by hand isn't cut off by another game coming to the front
        // (once it's stopped, the game in front then is looked at again).
        if self.recording {
            return;
        }
        // Staying on the game recording: another one is only offered.
        let stays = self.running.is_some() && self.stays();
        // The game on hold came back: it carries on, and the other goes on hold.
        if !stays && self.held.as_ref().is_some_and(|r| r.pid == pid) {
            self.swap();
            return;
        }
        if self.failed.is_some_and(|(p, t)| p == pid && t.elapsed().as_secs() < 300) {
            return;
        }
        let Some(path) = crate::dock::process_path(pid) else { return };
        let (is_game, blocked) = self
            .games
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|g| (g.is_game(&path), g.is_blocked(&path))))
            .unwrap_or((false, false));
        // Any fullscreen app, if asked for (not the desktop, and not one blocked).
        let fullscreen = self.settings.target == "fullscreen" && !blocked && !is_shell(hwnd) && is_fullscreen(hwnd);
        if !(is_game || fullscreen) || !unsafe { IsWindowVisible(hwnd) }.as_bool() || !is_big(hwnd) {
            return; // not a game: the one recording (if any) carries on
        }
        if stays {
            // Said once, not at every alt-tab.
            if self.offer.as_ref().is_none_or(|o| o.0 != pid) {
                let name = app_name(&path);
                self.offer = Some((pid, hwnd.0 as isize, name.clone()));
                post(Event::Other, &name);
            }
            return;
        }
        // Another game came to the front: the one recording goes on hold.
        self.hold_running();
        self.start(pid, hwnd, &app_name(&path));
    }

    /// The recording stays on its game when another comes to the front.
    pub fn stays(&self) -> bool {
        self.stay || self.settings.two_games == "first"
    }

    /// Switch back, on the pop-up: the game on hold records again, and stays
    /// recorded though the other is in front.
    pub fn switch_back(&mut self) {
        if self.recording || !self.held.as_mut().is_some_and(|r| matches!(r.child.try_wait(), Ok(None))) {
            return;
        }
        self.stay = true;
        // The one left isn't offered again straight away.
        self.offer = self.running.as_ref().map(|r| (r.pid, 0, String::new()));
        self.swap();
    }

    /// Switch, on the pop-up: the game offered is recorded instead.
    pub fn switch(&mut self) {
        let Some((pid, hwnd, name)) = self.offer.take() else { return };
        let hwnd = HWND(hwnd as *mut _);
        let mut now = 0u32;
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut now));
        }
        // (Gone since, or a recording by hand started: leave things be.)
        if !self.settings.clipping() || self.recording || now != pid {
            return;
        }
        self.stay = false;
        if self.held.as_mut().is_some_and(|r| r.pid == pid && matches!(r.child.try_wait(), Ok(None))) {
            self.swap();
        } else {
            self.hold_running();
            self.failed = None;
            self.start(pid, hwnd, &name);
        }
    }

    /// The game recording goes on hold (and the one held before it ends: only one is kept).
    fn hold_running(&mut self) {
        let Some(mut r) = self.running.take() else { return };
        if let Some(old) = self.held.take() {
            end(old);
        }
        let _ = writeln!(r.input, "hold");
        let _ = r.input.flush();
        self.held = Some(r);
        self.names.1 = std::mem::take(&mut self.names.0);
    }

    /// The game on hold carries on, and the one recording goes on hold. Says so on the notch.
    fn swap(&mut self) {
        std::mem::swap(&mut self.running, &mut self.held);
        std::mem::swap(&mut self.names.0, &mut self.names.1);
        for (r, line) in [(&mut self.held, "hold"), (&mut self.running, "go")] {
            if let Some(r) = r {
                let _ = writeln!(r.input, "{line}");
                let _ = r.input.flush();
            }
        }
        self.share_memory();
        self.register_keys();
        post(Event::Back { held: self.held.is_some().then(|| self.names.1.clone()) }, &self.names.0);
    }

    /// Two games kept share a memory limit set by hand (each gets half); one
    /// alone has it all. Automatic, each keeps its whole clip length.
    fn share_memory(&mut self) {
        let n = self.running.is_some() as u32 + self.held.is_some() as u32;
        let cap = self.settings.effective().ram_cap_mb();
        let mb = if self.settings.auto_limits() { cap } else { cap / n.max(1) };
        for r in [&mut self.running, &mut self.held].into_iter().flatten() {
            let _ = writeln!(r.input, "cap {mb}");
            let _ = r.input.flush();
        }
    }

    /// A helper is running: game clips is recording (the replay buffer, the
    /// whole screen, or a recording by hand), for the notch to show.
    pub fn active(&self) -> bool {
        self.settings.clipping() && self.running.is_some()
    }

    /// The record key's recording is going (not just the replay buffer).
    pub fn manual(&self) -> bool {
        self.recording && self.running.is_some()
    }

    /// The game being recorded.
    pub fn recording_game(&self) -> Option<&str> {
        self.running.as_ref().map(|_| self.names.0.as_str())
    }

    /// The game on hold, if one is (for pop-ups: which game a clip is of).
    pub fn held_game(&self) -> Option<&str> {
        self.held.as_ref().map(|_| self.names.1.as_str())
    }

    /// Recording the whole screen: tells the helper which app is in front, so
    /// clips are named and filed by it (the desktop's are "Desktop"). Starts
    /// the helper again if it stopped (not more than every 5 minutes after a problem).
    fn follow_front(&mut self, hwnd: HWND, pid: u32) {
        if self.running.as_mut().is_some_and(|r| !matches!(r.child.try_wait(), Ok(None))) {
            self.stop();
        }
        if self.running.is_none() {
            if self.failed.is_some_and(|(p, t)| p == 0 && t.elapsed().as_secs() < 300) {
                return;
            }
            self.start(0, HWND::default(), "Desktop");
        }
        let name = if is_shell(hwnd) {
            "Desktop".to_string()
        } else {
            crate::dock::process_path(pid).map(|p| app_name(&p)).unwrap_or_else(|| "Desktop".into())
        };
        if name != self.told {
            self.tell(&format!("app {name}"));
            self.told = name;
        }
    }

    /// The "record this window" key: records the window in front from now on,
    /// whatever it is, and says to add it to the games list so it's found next time.
    pub fn record_this(&mut self, hwnd: HWND) -> This {
        if !self.settings.clipping() || self.everything() {
            return This::Nothing;
        }
        let mut pid = 0u32;
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
        }
        if pid == 0 || pid == std::process::id() || is_shell(hwnd) {
            return This::Nothing;
        }
        let Some(path) = crate::dock::process_path(pid) else { return This::Nothing };
        let name = app_name(&path);
        if self.running.as_mut().is_some_and(|r| r.pid == pid && matches!(r.child.try_wait(), Ok(None))) {
            return This::Already(name);
        }
        (self.stay, self.offer) = (false, None);
        if self.held.as_ref().is_some_and(|r| r.pid == pid) && !self.recording {
            self.swap();
            return This::Started { name, add: None };
        }
        // A recording by hand is finished off; otherwise the game recording goes on hold.
        if self.recording {
            self.stop_running();
        } else {
            self.hold_running();
        }
        self.failed = None;
        self.start(pid, hwnd, &name);
        let known = self.games.lock().ok().and_then(|g| g.as_ref().map(|g| g.is_game(&path))).unwrap_or(false);
        let exe = games::stem(&path);
        let add = (!known && !settings::names(&self.settings.games).contains(&exe)).then_some(exe);
        This::Started { name, add }
    }

    fn start(&mut self, pid: u32, hwnd: HWND, name: &str) {
        // The Clips package's exe when one is installed (see `packages`), else Cascade's own.
        let exe = match crate::packages::role_package("clips").and_then(|p| p.exe()) {
            Some(e) => e,
            None => match std::env::current_exe() {
                Ok(e) => e,
                Err(_) => return,
            },
        };
        let mut cmd = Command::new(exe);
        cmd.env(crate::packages::GUARD, "clips");
        cmd.arg("--capture").arg(pid.to_string()).arg((hwnd.0 as isize).to_string()).arg(name);
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                config::log(&format!("capture: the helper couldn't start ({e})"));
                return;
            }
        };
        let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            return;
        };
        let game = name.to_string();
        self.runs = self.runs.wrapping_add(1);
        let id = self.runs;
        crate::named("clips reader", move || {
            for line in std::io::BufReader::new(output).lines() {
                let Ok(line) = line else { break };
                if let Some(e) = parse(&line) {
                    post(e, &game);
                }
            }
            post(Event::Stopped(id), &game);
        });
        self.running = Some(Running { child, input, pid, since: Instant::now(), id });
        self.names.0 = name.to_string();
        self.recording = false;
        self.told.clear();
        self.share_memory();
        self.register_keys();
    }

    fn tell(&mut self, line: &str) {
        if let Some(r) = &mut self.running {
            let _ = writeln!(r.input, "{line}");
            let _ = r.input.flush();
        }
    }

    /// A shortcut was pressed.
    pub fn on_hotkey(&mut self, a: Action) {
        // A screenshot: of the game, by the helper (it has the picture already,
        // fullscreen too); with nothing recording, of the window in front.
        if a == Action::Shot {
            if self.alive() {
                let how = if self.settings.shot_copy { "shot copy" } else { "shot" };
                self.tell(how);
            } else {
                shot::front(&self.settings);
            }
            return;
        }
        if a != Action::This && !self.alive() {
            // Taken while nothing records only for the whole screen; otherwise
            // the helper has just ended and the key is about to be let go of.
            if self.everything() {
                self.not_recording(a);
            }
            return;
        }
        match a {
            Action::Clip => self.tell("clip"),
            Action::Record => self.tell("record"),
            Action::Mark => self.tell("mark"),
            // Handled by `record_this` (it needs the window in front and a pop-up), and above.
            Action::This | Action::Shot => {}
        }
    }


    /// The helper is running now.
    fn alive(&mut self) -> bool {
        self.running.as_mut().is_some_and(|r| matches!(r.child.try_wait(), Ok(None)))
    }

    /// A clip, recording or bookmark key pressed with nothing recording (whole
    /// screen only: otherwise the keys are let go of when the helper ends).
    /// Says so in the notch, with why, and tries again unless it just failed.
    fn not_recording(&mut self, a: Action) {
        let what = match a {
            Action::Clip => "No clip saved",
            Action::Record => "Recording didn't start",
            _ => "No bookmark added",
        };
        let failed_lately = self.failed.is_some_and(|(p, t)| p == 0 && t.elapsed().as_secs() < 300);
        let why = self.problem.as_ref().map(|(_, p)| p.clone());
        let text = match (why, failed_lately) {
            (Some(why), true) => format!("{what}. {why}"),
            (None, true) => format!("{what}: your screen isn't being recorded"),
            (_, false) => format!("{what}: your screen wasn't being recorded. Starting again"),
        };
        config::log(&format!("capture: {a:?} key pressed with nothing recording"));
        post(Event::Notice(text), "");
        if !failed_lately {
            self.stop();
            self.start(0, HWND::default(), "Desktop");
            self.register_keys();
        }
    }

    /// The helper ended or said something.
    pub fn on_event(&mut self, e: &Event) {
        match e {
            // Only this run's end (a late one from the run before is old news).
            Event::Stopped(id) if self.running.as_ref().is_some_and(|r| r.id == *id) => {
                let mut ended = 0;
                if let Some(mut r) = self.running.take() {
                    let _ = r.child.wait();
                    ended = r.pid;
                }
                self.recording = false;
                if !self.everything() {
                    let stayed = self.stays();
                    (self.stay, self.offer) = (false, None);
                    // The game on hold, if it's the one in front now, carries on;
                    // so does one that was passed over while staying on this one
                    // (not this one again, if its recorder just died).
                    let mut front = 0u32;
                    unsafe {
                        GetWindowThreadProcessId(windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow(), Some(&mut front));
                    }
                    if self.held.is_some() || (stayed && front != ended) {
                        self.look_again();
                    }
                    if self.running.is_none() {
                        self.unregister_keys();
                    }
                    self.share_memory();
                    return;
                }
                // The whole screen is meant to record all the time: an end
                // nobody asked for (no problem said: it crashed) is told, and
                // it starts again, unless it's failing over and over.
                let said = self.problem.as_ref().is_some_and(|(run, _)| run == id);
                if !said {
                    config::log("capture: the whole-screen helper ended by itself");
                    self.problem = Some((*id, "the recorder stopped by itself".into()));
                    let again = !self.failed.is_some_and(|(p, t)| p == 0 && t.elapsed().as_secs() < 300);
                    if again {
                        self.failed = Some((0, Instant::now()));
                        self.start(0, HWND::default(), "Desktop");
                    } else {
                        post(Event::Notice("Clips stopped recording your screen".into()), "");
                    }
                }
            }
            // The held game closed (or was held too long).
            Event::Stopped(id) if self.held.as_ref().is_some_and(|r| r.id == *id) => {
                if let Some(mut r) = self.held.take() {
                    let _ = r.child.wait();
                }
                self.share_memory();
            }
            // A game already in front when the list was read (Cascade just
            // started) records now. Not one recording already, nor the whole
            // screen (it started with the settings).
            Event::Listed if !self.everything() && self.running.is_none() && !self.recording => {
                self.look_again();
            }
            Event::Recording => self.recording = true,
            Event::Recorded { .. } => {
                self.recording = false;
                // Another game may have come to the front while it recorded.
                if !self.everything() {
                    self.look_again();
                }
            }
            Event::Problem(text) => {
                if let Some(r) = &self.running {
                    // A game that can't be recorded at all isn't tried again for a while.
                    if r.since.elapsed().as_secs() < 15 {
                        self.failed = Some((r.pid, Instant::now()));
                    }
                    self.problem = Some((r.id, text.clone()));
                }
            }
            _ => {}
        }
    }

    /// The window in front is looked at again (as if it had just come to the front).
    fn look_again(&mut self) {
        let fg = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
        if !fg.0.is_null() {
            self.on_foreground(fg);
        }
    }

    /// Stops recording (turned off, or settings changed): the helpers are told, then ended.
    pub fn stop(&mut self) {
        (self.stay, self.offer) = (false, None);
        if let Some(r) = self.held.take() {
            end(r);
        }
        self.stop_running();
    }

    /// Ends the game recording now (not the one on hold).
    fn stop_running(&mut self) {
        if let Some(r) = self.running.take() {
            end(r);
        }
        self.recording = false;
        self.unregister_keys();
    }

    /// Takes a shortcut from every app: WM_HOTKEY with `id` when it's pressed.
    /// False if another app has it.
    fn take_key(&self, id: i32, mods: u32, vk: u32) -> bool {
        const NO_REPEAT: u32 = 0x4000;
        unsafe { RegisterHotKey(Some(self.main), id, HOT_KEY_MODIFIERS(mods | NO_REPEAT), vk) }.is_ok()
            || keys::reserved_f12(mods, vk).is_some_and(|shift| crate::keyhook::take_f12(shift, id))
    }

    /// Lets go of a shortcut taken with `take_key`.
    fn drop_key(&self, id: i32) {
        unsafe {
            let _ = UnregisterHotKey(Some(self.main), id);
        }
        crate::keyhook::drop_f12(id);
    }

    /// A game (or anything fullscreen) is in front.
    pub fn game_in_front(&self) -> bool {
        let fg = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
        let mut pid = 0u32;
        unsafe {
            GetWindowThreadProcessId(fg, Some(&mut pid));
        }
        if pid == 0 || pid == std::process::id() || is_shell(fg) {
            return false;
        }
        [&self.running, &self.held].into_iter().flatten().any(|r| r.pid == pid)
            || crate::shell::fullscreen_screen().is_some()
            || crate::dock::process_path(pid)
                .is_some_and(|p| self.games.lock().is_ok_and(|g| g.as_ref().is_some_and(|g| g.is_game(&p))))
    }

    /// While a game is in front, the shortcuts work with Shift, Ctrl or Alt
    /// held too (sprinting, crouching): Windows wants a shortcut's modifiers
    /// exactly, so each combination is taken as well (see `keys::with_held`).
    /// Only then: elsewhere Ctrl+F8 and the like belong to the app in front.
    /// Call when the window in front, the settings or what's recording change.
    pub fn sync_held(&mut self) {
        let mut want = Vec::new();
        if self.settings.on && self.game_in_front() {
            let mut ids = self.keys.clone();
            ids.extend(self.this_key.then_some(THIS_ID));
            ids.extend(self.shot_key.then_some(SHOT_ID));
            let taken: Vec<(i32, (u32, u32))> = self
                .settings
                .keys()
                .into_iter()
                .filter(|(a, _)| ids.contains(&hotkey_id(*a)))
                .filter_map(|(a, text)| Some((hotkey_id(a), keys::parse(text)?)))
                .collect();
            let combos: Vec<(u32, u32)> = taken.iter().map(|t| t.1).collect();
            want = keys::with_held(&combos).into_iter().map(|(i, m, vk)| (held_id(taken[i].0, m), m, vk)).collect();
        }
        if want == self.held_keys {
            return;
        }
        self.drop_held();
        // (One another app has is left to it.)
        for &(id, mods, vk) in &want {
            self.take_key(id, mods, vk);
        }
        self.held_keys = want;
    }

    /// Lets go of the ones `sync_held` took: before a shortcut is taken, which
    /// may be one of them (`sync_held` runs again after).
    fn drop_held(&mut self) {
        for (id, ..) in std::mem::take(&mut self.held_keys) {
            self.drop_key(id);
        }
    }

    /// The shortcuts, taken only while a game records (so they're free otherwise).
    fn register_keys(&mut self) {
        if !self.keys.is_empty() {
            return;
        }
        self.drop_held();
        let background = self.settings.background();
        for (a, text) in self.settings.keys() {
            // Recording by hand only: there's nothing kept to save as a clip.
            // The "record this window" key is taken separately, whenever clips are on.
            if (a == Action::Clip && !background) || a == Action::This || a == Action::Shot {
                continue;
            }
            let Some((mods, vk)) = keys::parse(text) else { continue };
            let id = hotkey_id(a);
            if self.take_key(id, mods, vk) {
                self.keys.push(id);
            } else {
                let what = match a {
                    Action::Clip => "save clips",
                    Action::Record => "start recordings",
                    Action::Mark => "add bookmarks",
                    Action::This => "record windows",
                    Action::Shot => "take screenshots",
                };
                msg::note(format!("{text} is taken by another app, so it can't {what}"));
            }
        }
    }

    /// Takes or lets go of the "record this window" key.
    fn set_this_key(&mut self, on: bool) {
        if on == self.this_key {
            return;
        }
        if !on {
            self.this_key = false;
            self.drop_key(THIS_ID);
            return;
        }
        self.drop_held();
        let text = self.settings.this_key.clone();
        let Some((mods, vk)) = keys::parse(&text) else { return };
        self.this_key = self.take_key(THIS_ID, mods, vk);
        if !self.this_key {
            msg::note(format!("{text} is taken by another app, so it can't start recording a window"));
        }
    }

    /// Takes or lets go of the screenshot key.
    fn set_shot_key(&mut self, on: bool) {
        if on == self.shot_key {
            return;
        }
        if !on {
            self.shot_key = false;
            self.drop_key(SHOT_ID);
            return;
        }
        self.drop_held();
        let text = self.settings.shot_key.clone();
        let Some((mods, vk)) = keys::parse(&text) else { return };
        self.shot_key = self.take_key(SHOT_ID, mods, vk);
        if !self.shot_key {
            msg::note(format!("{text} is taken by another app, so it can't take screenshots"));
        }
    }

    fn unregister_keys(&mut self) {
        for id in std::mem::take(&mut self.keys) {
            self.drop_key(id);
        }
    }
}

/// Tells a helper to stop, and ends it if it doesn't.
fn end(mut r: Running) {
    let _ = writeln!(r.input, "quit");
    let _ = r.input.flush();
    drop(r.input);
    crate::named("clips stop", move || {
        // Up to 9 s: long enough for a recording running to be finished off.
        for _ in 0..90 {
            if matches!(r.child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let _ = r.child.kill();
        let _ = r.child.wait();
    });
}

impl Drop for Watch {
    fn drop(&mut self) {
        if let Some(mut r) = self.held.take() {
            let _ = writeln!(r.input, "quit");
            let _ = r.input.flush();
            let _ = r.child.kill();
        }
        if let Some(mut r) = self.running.take() {
            let _ = writeln!(r.input, "quit");
            let _ = r.input.flush();
            // A recording running gets a moment to close its file properly.
            if self.recording {
                for _ in 0..50 {
                    if matches!(r.child.try_wait(), Ok(Some(_))) {
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
            let _ = r.child.kill();
        }
    }
}

/// The apps with a window open now (not Cascade's or the shell's), to pick
/// one to add to the games list; its exe name, without ".exe".
pub fn pick_running(owner: HWND) -> Option<String> {
    use windows::Win32::Foundation::{LPARAM, TRUE};
    use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindow, GetWindowTextLengthW, GW_OWNER};
    unsafe extern "system" fn each(h: HWND, lp: LPARAM) -> windows::core::BOOL {
        let list = &mut *(lp.0 as *mut Vec<(u32, HWND)>);
        if IsWindowVisible(h).as_bool() && GetWindow(h, GW_OWNER).is_err() && GetWindowTextLengthW(h) > 0 && !is_shell(h) {
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, Some(&mut pid));
            if pid != 0 && pid != std::process::id() && !list.iter().any(|(p, _)| *p == pid) {
                list.push((pid, h));
            }
        }
        TRUE
    }
    let mut wins: Vec<(u32, HWND)> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut wins as *mut _ as isize));
    }
    let mut apps: Vec<(String, String)> = Vec::new();
    for (pid, _) in wins {
        let Some(path) = crate::dock::process_path(pid) else { continue };
        let exe = games::stem(&path);
        if exe == "explorer" || apps.iter().any(|(_, e)| *e == exe) {
            continue;
        }
        apps.push((app_name(&path), exe));
    }
    if apps.is_empty() {
        crate::winset::tell("No apps are open. Start the game, then pick it here.".into());
        return None;
    }
    apps.sort_by_key(|(n, _)| n.to_lowercase());
    let labels: Vec<String> = apps.iter().map(|(n, e)| format!("{n} ({e}.exe)")).collect();
    let i = crate::winset::pick(owner, &labels, None)?;
    apps.get(i).map(|(_, e)| e.clone())
}

/// Hands an event (and the game's name) to Cascade's window.
fn post(e: Event, game: &str) {
    let ptr = Box::into_raw(Box::new((e, game.to_string())));
    if !msg::post(msg::CAPTURE, 0, ptr as isize) {
        drop(unsafe { Box::from_raw(ptr) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_helpers_lines() {
        assert_eq!(
            parse("started hevc 2560x1440 60"),
            Some(Event::Started { codec: "hevc".into(), w: 2560, h: 1440, fps: 60 })
        );
        assert_eq!(
            parse("saved 61 C:\\Users\\me\\Videos\\Cascade Clips\\Game\\Game 1.mp4"),
            Some(Event::Saved { secs: 61, path: "C:\\Users\\me\\Videos\\Cascade Clips\\Game\\Game 1.mp4".into() })
        );
        assert_eq!(parse("error No encoder"), Some(Event::Problem("No encoder".into())));
        assert_eq!(parse("recording"), Some(Event::Recording));
        assert_eq!(parse("marked"), Some(Event::Marked));
        assert_eq!(
            parse("shot copied C:\\Clips\\Screenshots\\Game\\Game 1.png"),
            Some(Event::Shot { path: "C:\\Clips\\Screenshots\\Game\\Game 1.png".into(), copied: true })
        );
        assert_eq!(action_of(SHOT_ID), Some((Action::Shot, false)));
        assert_eq!(action_of(held_id(SHOT_ID, keys::SHIFT)), Some((Action::Shot, true)));
        assert_eq!(action_of(held_id(HOTKEY_ID, 7)), Some((Action::Clip, true)));
        assert_eq!(action_of(0x5C05), None);
        assert_eq!(parse("notice Drive full"), Some(Event::Notice("Drive full".into())));
        assert_eq!(
            parse("recorded 125 C:\\Clips\\Game\\Game Recording.mp4"),
            Some(Event::Recorded { secs: 125, path: "C:\\Clips\\Game\\Game Recording.mp4".into() })
        );
        assert_eq!(action_of(RECORD_ID), Some((Action::Record, false)));
        assert_eq!(action_of(1), None);
        assert_eq!(parse("hello"), None);
    }
}
