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

pub mod games;
pub mod helper;
pub mod keys;
pub mod settings;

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

use settings::Action;

fn hotkey_id(a: Action) -> i32 {
    match a {
        Action::Clip => HOTKEY_ID,
        Action::Record => RECORD_ID,
        Action::Mark => MARK_ID,
    }
}

/// What a WM_HOTKEY id is, if it's one of these.
pub fn action_of(id: i32) -> Option<Action> {
    [Action::Clip, Action::Record, Action::Mark].into_iter().find(|&a| hotkey_id(a) == id)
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
    /// Something went wrong (said as a sentence).
    Problem(String),
    /// The helper ended.
    Stopped,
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
        "error" => Some(Event::Problem(rest.to_string())),
        _ => None,
    }
}

/// The helper running for one game.
struct Running {
    child: Child,
    input: ChildStdin,
    pid: u32,
    since: Instant,
}

pub struct Watch {
    main: HWND,
    settings: Settings,
    /// The game list, read on a thread when game clips turn on.
    games: Arc<Mutex<Option<Games>>>,
    running: Option<Running>,
    /// The shortcuts registered now.
    keys: Vec<i32>,
    /// A recording (the record key) is running.
    pub recording: bool,
    /// The game that last failed to record, so a broken one isn't retried at every alt-tab.
    failed: Option<(u32, Instant)>,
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
            keys: Vec::new(),
            recording: false,
            failed: None,
        }
    }

    /// The settings changed (or were first read).
    pub fn configure(&mut self, s: &Settings) {
        let old = std::mem::replace(&mut self.settings, s.clone());
        if !s.on {
            self.stop();
            *self.games.lock().unwrap_or_else(|e| e.into_inner()) = None;
            return;
        }
        if old == *s && self.games.lock().is_ok_and(|g| g.is_some()) {
            return;
        }
        // New settings take effect from the next game (or this one, the next
        // time it comes to the front).
        self.stop();
        let (games, s) = (self.games.clone(), s.clone());
        crate::named("clips games", move || {
            let g = Games::load(&s);
            config::log(&format!("capture: game list read ({})", g.summary()));
            *games.lock().unwrap_or_else(|e| e.into_inner()) = Some(g);
        });
    }

    /// A window came to the front.
    pub fn on_foreground(&mut self, hwnd: HWND) {
        if !self.settings.on {
            return;
        }
        let mut pid = 0u32;
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
        }
        if pid == 0 || pid == std::process::id() {
            return;
        }
        if let Some(r) = &mut self.running {
            match r.child.try_wait() {
                Ok(None) => return, // still recording (this game or the last one, for a moment)
                _ => self.stop(),
            }
        }
        if self.failed.is_some_and(|(p, t)| p == pid && t.elapsed().as_secs() < 300) {
            return;
        }
        let Some(path) = crate::dock::process_path(pid) else { return };
        let is_game = self.games.lock().ok().and_then(|g| g.as_ref().map(|g| g.is_game(&path))).unwrap_or(false);
        if !is_game || !unsafe { IsWindowVisible(hwnd) }.as_bool() || !is_big(hwnd) {
            return;
        }
        let name = crate::icons::exe_description(&path).unwrap_or_else(|| {
            let file = path.rsplit(['\\', '/']).next().unwrap_or(&path);
            file.trim_end_matches(".exe").trim_end_matches(".EXE").to_string()
        });
        self.start(pid, hwnd, &name);
    }

    fn start(&mut self, pid: u32, hwnd: HWND, name: &str) {
        let Ok(exe) = std::env::current_exe() else { return };
        let mut cmd = Command::new(exe);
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
        crate::named("clips reader", move || {
            for line in std::io::BufReader::new(output).lines() {
                let Ok(line) = line else { break };
                if let Some(e) = parse(&line) {
                    post(e, &game);
                }
            }
            post(Event::Stopped, &game);
        });
        self.running = Some(Running { child, input, pid, since: Instant::now() });
        self.recording = false;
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
        match a {
            Action::Clip => self.tell("clip"),
            Action::Record => self.tell("record"),
            Action::Mark => self.tell("mark"),
        }
    }


    /// The helper ended or said something.
    pub fn on_event(&mut self, e: &Event) {
        match e {
            Event::Stopped => {
                if let Some(mut r) = self.running.take() {
                    let _ = r.child.wait();
                }
                self.recording = false;
                self.unregister_keys();
            }
            Event::Recording => self.recording = true,
            Event::Recorded { .. } => self.recording = false,
            Event::Problem(_) => {
                if let Some(r) = &self.running {
                    // A game that can't be recorded at all isn't tried again for a while.
                    if r.since.elapsed().as_secs() < 15 {
                        self.failed = Some((r.pid, Instant::now()));
                    }
                }
            }
            _ => {}
        }
    }

    /// Stops recording (turned off, or settings changed): the helper is told, then ended.
    pub fn stop(&mut self) {
        if let Some(mut r) = self.running.take() {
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
        self.recording = false;
        self.unregister_keys();
    }

    /// The shortcuts, taken only while a game records (so they're free otherwise).
    fn register_keys(&mut self) {
        if !self.keys.is_empty() {
            return;
        }
        const NO_REPEAT: u32 = 0x4000;
        let background = self.settings.background();
        for (a, text) in self.settings.keys() {
            // Recording by hand only: there's nothing kept to save as a clip.
            if a == Action::Clip && !background {
                continue;
            }
            let Some((mods, vk)) = keys::parse(text) else { continue };
            let id = hotkey_id(a);
            if unsafe { RegisterHotKey(Some(self.main), id, HOT_KEY_MODIFIERS(mods | NO_REPEAT), vk) }.is_ok() {
                self.keys.push(id);
            } else {
                let what = match a {
                    Action::Clip => "save clips",
                    Action::Record => "start recordings",
                    Action::Mark => "add bookmarks",
                };
                msg::note(format!("{text} is taken by another app, so it can't {what}"));
            }
        }
    }

    fn unregister_keys(&mut self) {
        for id in std::mem::take(&mut self.keys) {
            unsafe {
                let _ = UnregisterHotKey(Some(self.main), id);
            }
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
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
            parse("recorded 125 C:\\Clips\\Game\\Game Recording.mp4"),
            Some(Event::Recorded { secs: 125, path: "C:\\Clips\\Game\\Game Recording.mp4".into() })
        );
        assert_eq!(action_of(RECORD_ID), Some(Action::Record));
        assert_eq!(action_of(1), None);
        assert_eq!(parse("hello"), None);
    }
}
