//! The capture helper: `cascade.exe --capture <pid> <window> <name>`, a
//! process of its own that Cascade starts when a game comes to the front and
//! that ends when the game does (or when Cascade closes its input). It keeps
//! the last `clips_seconds` of the game in memory, the picture already
//! encoded on the graphics card and every app's sound as plain samples, and
//! writes them to an MP4 when told `clip`.
//!
//! It talks to Cascade over its standard input and output, one line each way:
//! in, `clip`, `record` (start, or stop the recording running), `mark`,
//! `app <name>` (recording the whole screen: the app in front now), `hold`
//! and `go` (another game is in front: stop taking the picture and sound but
//! keep what's kept, then carry on), `cap <MB>` (the memory it may keep),
//! `shot` or `shot copy` (a screenshot of the game, on the clipboard too)
//! and `quit`; out, `started <codec> <w>x<h> <fps>`, `saved <secs> <path>`,
//! `recording`, `recorded <secs> <path>`, `marked`, `shot copied|saved
//! <path>` and `error <text>`.

mod audio;
pub(crate) mod clip;
mod encode;
mod record;
mod timeline;
mod video;

pub(crate) use video::out_size;

use std::collections::VecDeque;
use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HWND, WAIT_OBJECT_0};
use windows::Win32::Media::MediaFoundation::{MFShutdown, MFStartup, MFSTARTUP_FULL, MF_VERSION};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};

use super::settings::Settings;
use crate::config;

/// 100 ns units a second (Media Foundation's clock).
pub(crate) const SECOND: i64 = 10_000_000;
/// How long a game in the background is kept on hold (its clip still there
/// if it comes back to the front) before its helper ends.
const HOLD_MAX: Duration = Duration::from_secs(10 * 60);
/// Sound is kept as 48 kHz 16-bit stereo.
pub(crate) const RATE: u32 = 48_000;

/// Says a line to Cascade.
pub(crate) fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

/// The clock everything is timed on: QPC, in 100 ns units.
pub(crate) fn now() -> i64 {
    crate::recorder::hns(crate::recorder::qpc())
}

/// An encoded piece of the picture.
#[derive(Clone)]
pub(crate) struct Packet {
    pub time: i64,
    pub dur: i64,
    pub key: bool,
    pub data: Arc<[u8]>,
}

/// What the picture is, for writing it to a file.
#[derive(Clone, Default)]
pub(crate) struct Format {
    /// "h264", "hevc" or "av1".
    pub codec: String,
    pub w: u32,
    pub h: u32,
    pub fps: u32,
    pub bitrate: u32,
    /// The codec's parameter sets (MF_MT_MPEG_SEQUENCE_HEADER).
    pub header: Vec<u8>,
}

/// A few milliseconds of one source's sound.
#[derive(Clone)]
pub(crate) struct Chunk {
    pub time: i64,
    /// Interleaved stereo samples at `RATE`.
    pub pcm: Arc<[i16]>,
}

pub(crate) struct Track {
    /// "Game", "Microphone", or the app's name.
    pub name: String,
    pub chunks: VecDeque<Chunk>,
    pub bytes: usize,
}

#[derive(Default)]
pub(crate) struct VideoRing {
    pub format: Option<Format>,
    pub packets: VecDeque<Packet>,
    pub bytes: usize,
}

pub(crate) struct Shared {
    pub video: Mutex<VideoRing>,
    pub tracks: Mutex<Vec<Track>>,
    pub stop: AtomicBool,
    /// Bookmarks (times, on `now`'s clock) set this session.
    pub marks: Mutex<Vec<i64>>,
    /// What the game said happened, and when (on `clock`; see `capture::highlights`).
    pub highlights: Mutex<Vec<(i64, crate::highlight::Highlight)>>,
    pub settings: Settings,
    /// How long the ring keeps, with a little over for the keyframe before it.
    pub keep: i64,
    /// The memory the ring may keep (`cap <MB>` changes it: two games kept share it).
    pub cap: AtomicUsize,
    /// Whether the memory limit's been logged as what's shortening the ring.
    pub cap_noted: AtomicBool,
    /// On hold: the time spent on hold so far, and when this hold began (see `clock`).
    pub hold: Mutex<(i64, Option<i64>)>,
    /// The game's process, or 0 for the whole screen.
    pub game_pid: u32,
    pub game_name: String,
    /// Recording the whole screen: the app in front now, which clips are named for.
    pub app: Mutex<String>,
    /// A screenshot asked for (`shot`): Some(put it on the clipboard too).
    /// The picture's thread takes it from the next frame it has.
    pub shot: Mutex<Option<bool>>,
}

impl Shared {
    /// What a clip is named and filed by: the game, or (the whole screen) the app in front.
    pub fn name(&self) -> String {
        let app = self.app.lock().map(|a| a.clone()).unwrap_or_default();
        if app.is_empty() {
            self.game_name.clone()
        } else {
            app
        }
    }

    /// The clock the ring is timed on: `now`, less the time spent on hold, so
    /// it stands still on hold and a clip that spans one cuts straight from
    /// before it to after it (no minutes of a still picture).
    pub fn clock(&self) -> i64 {
        self.on_clock(now())
    }

    /// A time on `now`'s clock, on the ring's (see `clock`).
    pub fn on_clock(&self, t: i64) -> i64 {
        let (held, since) = *self.hold.lock().unwrap_or_else(|e| e.into_inner());
        match since {
            Some(s) => t.min(s) - held,
            None => t - held,
        }
    }

    /// Another game is in front: nothing new is taken until it's let go.
    pub fn held(&self) -> bool {
        self.hold.lock().is_ok_and(|h| h.1.is_some())
    }

    pub fn set_held(&self, on: bool) {
        let mut h = self.hold.lock().unwrap_or_else(|e| e.into_inner());
        match (on, h.1) {
            (true, None) => h.1 = Some(now()),
            (false, Some(s)) => *h = (h.0 + now() - s, None),
            _ => {}
        }
    }

    /// A new memory limit: what's over it goes now (it may be on hold, with nothing new to push).
    pub fn set_cap(&self, bytes: usize) {
        self.cap.store(bytes, Ordering::Release);
        let v = self.video.lock().unwrap_or_else(|e| e.into_inner());
        let newest = v.packets.back().map_or(0, |p| p.time);
        self.trim(v, newest);
    }

    /// Adds a packet and lets the oldest go: past `keep`, or over the memory limit.
    ///
    /// The limit counts the sound too. When it's what makes room, the sound
    /// older than the picture left is let go as well: it can't be saved
    /// without a picture, and it would only eat the room the picture needs.
    pub fn push_video(&self, p: Packet) {
        let mut v = self.video.lock().unwrap_or_else(|e| e.into_inner());
        v.bytes += p.data.len();
        let newest = p.time;
        v.packets.push_back(p);
        self.trim(v, newest);
    }

    fn trim(&self, mut v: std::sync::MutexGuard<'_, VideoRing>, newest: i64) {
        let audio = self.tracks.lock().map(|t| t.iter().map(|t| t.bytes).sum::<usize>()).unwrap_or(0);
        let cap = self.cap.load(Ordering::Acquire);
        let mut by_limit = false;
        loop {
            let too_old = v.packets.front().is_some_and(|f| newest - f.time > self.keep);
            let too_big = v.bytes + audio > cap && v.packets.len() > 1;
            if !(too_old || too_big) {
                break;
            }
            by_limit |= too_big;
            // Drop up to the next keyframe, so the ring always starts on one.
            let Some(first) = v.packets.pop_front() else { break };
            v.bytes -= first.data.len();
            while v.packets.front().is_some_and(|f| !f.key) {
                let f = v.packets.pop_front().unwrap();
                v.bytes -= f.data.len();
            }
        }
        if !by_limit {
            return;
        }
        let Some(oldest) = v.packets.front().map(|f| f.time) else { return };
        drop(v);
        if let Ok(mut tracks) = self.tracks.lock() {
            for track in tracks.iter_mut() {
                while track.chunks.front().is_some_and(|c| oldest - c.time > SECOND) {
                    let c = track.chunks.pop_front().unwrap();
                    track.bytes -= c.pcm.len() * 2;
                }
            }
        }
        // Said once: how much the limit really keeps, when that's less than asked for.
        let kept = (newest - oldest) / SECOND;
        if kept < self.keep / SECOND - 3 && !self.cap_noted.swap(true, Ordering::Relaxed) {
            config::log(&format!(
                "capture: the memory limit ({} MB) keeps only about {kept} s, less than the {} s asked for; the oldest goes first",
                cap / (1024 * 1024),
                self.keep / SECOND - 3
            ));
        }
    }

    /// Adds sound to track `i`, letting what's older than the ring go.
    pub fn push_sound(&self, i: usize, c: Chunk) {
        let mut t = self.tracks.lock().unwrap_or_else(|e| e.into_inner());
        let Some(track) = t.get_mut(i) else { return };
        let newest = c.time;
        track.bytes += c.pcm.len() * 2;
        track.chunks.push_back(c);
        while track.chunks.front().is_some_and(|f| newest - f.time > self.keep + SECOND) {
            let f = track.chunks.pop_front().unwrap();
            track.bytes -= f.pcm.len() * 2;
        }
    }

    /// Adds a track, returning its place (or the "Other apps" one when full).
    pub fn add_track(&self, name: &str) -> usize {
        const MOST: usize = 9; // Game, Microphone and up to 7 apps, or 8 apps.
        let mut t = self.tracks.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = t.iter().position(|t| t.name == name) {
            return i;
        }
        let name = if t.len() + 1 >= MOST { "Other apps" } else { name };
        if let Some(i) = t.iter().position(|t| t.name == name) {
            return i;
        }
        t.push(Track { name: name.to_string(), chunks: VecDeque::new(), bytes: 0 });
        t.len() - 1
    }
}

/// `--capture <pid> <window> <name>`.
pub fn run(args: &[String]) {
    let pid = args.first().and_then(|a| a.parse::<u32>().ok()).unwrap_or(0);
    let hwnd = HWND(args.get(1).and_then(|a| a.parse::<isize>().ok()).unwrap_or(0) as *mut _);
    let name = args.get(2).cloned().unwrap_or_else(|| "Game".into());
    // Process 0 and no window: the whole main screen.
    if (pid == 0) != hwnd.0.is_null() {
        say("error Nothing to record");
        return;
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        if MFStartup(MF_VERSION, MFSTARTUP_FULL).is_err() {
            say("error Windows' video encoder couldn't start");
            return;
        }
    }
    let settings = config::Config::load().clips.effective();
    // Recording by hand only: just enough kept for a recording to start on a keyframe.
    let kept = if settings.background() { settings.seconds as i64 } else { 4 };
    let shared = Arc::new(Shared {
        video: Mutex::new(VideoRing::default()),
        tracks: Mutex::new(Vec::new()),
        stop: AtomicBool::new(false),
        marks: Mutex::new(Vec::new()),
        highlights: Mutex::new(Vec::new()),
        keep: (kept + 3) * SECOND,
        cap: AtomicUsize::new(settings.ram_cap_mb() as usize * 1024 * 1024),
        cap_noted: AtomicBool::new(false),
        hold: Mutex::new((0, None)),
        settings,
        game_pid: pid,
        game_name: name,
        app: Mutex::new(String::new()),
        shot: Mutex::new(None),
    });
    config::log(&format!("capture: recording {} (process {pid})", shared.game_name));

    let v = shared.clone();
    let window = hwnd.0 as isize;
    let video = std::thread::spawn(move || video::run(&v, HWND(window as *mut _)));
    let a = shared.clone();
    let audio = std::thread::spawn(move || audio::run(&a));
    // The background timeline on disk, as Steam's (see `timeline`).
    let timeline = (shared.settings.background() && shared.settings.timeline).then(|| {
        let t = shared.clone();
        std::thread::spawn(move || timeline::run(&t))
    });

    super::highlights::listen(&shared);

    // Cascade's lines, read on a thread so the game can be watched here too.
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if tx.send(line.trim().to_string()).is_err() {
                return;
            }
        }
        let _ = tx.send("quit".into());
    });

    let game = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid).ok() };
    let mut gone: Option<Instant> = None;
    // On hold since (another game in front): after a while, what's kept is let go.
    let mut held_since: Option<Instant> = None;
    let mut writing: Option<std::thread::JoinHandle<()>> = None;
    // The recording running (the record key), and how to stop it.
    let mut recording: Option<(Arc<AtomicBool>, std::thread::JoinHandle<()>)> = None;
    loop {
        match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(cmd) if cmd == "quit" => break,
            Ok(cmd) if cmd == "clip" => {
                if writing.as_ref().is_some_and(|w| !w.is_finished()) {
                    continue; // one at a time
                }
                let s = shared.clone();
                writing = Some(std::thread::spawn(move || clip::save(&s)));
            }
            Ok(cmd) if cmd == "record" => match recording.take() {
                Some((stop, t)) if !t.is_finished() => {
                    stop.store(true, Ordering::Release);
                    let _ = t.join();
                }
                _ => {
                    let stop = Arc::new(AtomicBool::new(false));
                    let (s, st) = (shared.clone(), stop.clone());
                    recording = Some((stop, std::thread::spawn(move || record::run(&s, &st))));
                }
            },
            Ok(cmd) if cmd == "hold" => {
                if !shared.held() {
                    config::log(&format!("capture: {} on hold (another game in front)", shared.game_name));
                }
                shared.set_held(true);
                held_since.get_or_insert_with(Instant::now);
            }
            Ok(cmd) if cmd == "go" => {
                if shared.held() {
                    config::log(&format!("capture: {} carries on", shared.game_name));
                }
                shared.set_held(false);
                held_since = None;
            }
            Ok(cmd) if cmd.starts_with("cap ") => {
                if let Ok(mb) = cmd[4..].trim().parse::<usize>() {
                    shared.set_cap(mb.max(64) * 1024 * 1024);
                }
            }
            Ok(cmd) if cmd == "shot" || cmd == "shot copy" => {
                *shared.shot.lock().unwrap_or_else(|e| e.into_inner()) = Some(cmd == "shot copy");
            }
            Ok(cmd) if cmd.starts_with("app ") => {
                *shared.app.lock().unwrap_or_else(|e| e.into_inner()) = cmd[4..].trim().to_string();
            }
            Ok(cmd) if cmd == "mark" => {
                let mut m = shared.marks.lock().unwrap_or_else(|e| e.into_inner());
                // Not two for one press (a key held, or pressed twice by mistake).
                let t = shared.clock();
                if m.last().is_none_or(|&l| t - l > SECOND) {
                    m.push(t);
                    if m.len() > 1000 {
                        m.remove(0);
                    }
                    drop(m);
                    say("marked");
                }
            }
            Ok(_) | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(_) => break,
        }
        if shared.stop.load(Ordering::Acquire) {
            break;
        }
        // The game closed: stay a little, so a clip of how it ended can still be saved.
        let exited = game.is_some_and(|h| unsafe { WaitForSingleObject(h, 0) } == WAIT_OBJECT_0);
        if exited && gone.is_none() {
            gone = Some(Instant::now());
        }
        if gone.is_some_and(|t| t.elapsed() > Duration::from_secs(15)) {
            break;
        }
        if held_since.is_some_and(|t| t.elapsed() > HOLD_MAX) {
            config::log(&format!("capture: {} was on hold too long, stopped", shared.game_name));
            break;
        }
    }
    if let Some(w) = writing {
        let _ = w.join();
    }
    // A recording running is finished off (its file closed properly).
    if let Some((stop, t)) = recording {
        stop.store(true, Ordering::Release);
        let _ = t.join();
    }
    shared.stop.store(true, Ordering::Release);
    if let Some(t) = timeline {
        let _ = t.join();
    }
    let _ = video.join();
    let _ = audio.join();
    if let Some(h) = game {
        unsafe {
            let _ = CloseHandle(h);
        }
    }
    unsafe {
        let _ = MFShutdown();
    }
    config::log("capture: stopped");
}
