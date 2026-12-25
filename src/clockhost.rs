//! Cascade's side of Clock (see `clockdata`): it watches the alarms and
//! timers, rings them (a looping sound, and the notch says so with Snooze
//! and Dismiss), wakes the PC from sleep for the next alarm, and keeps the
//! screen on while something rings. The Clock app does the same only when
//! Cascade isn't running.

use std::time::SystemTime;

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_FILENAME, SND_LOOP, SND_NODEFAULT, SND_PURGE};
use windows::Win32::Media::Multimedia::mciSendStringW;
use windows::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED};
use windows::Win32::System::Threading::{CancelWaitableTimer, CreateWaitableTimerW, SetWaitableTimer};

use crate::clockdata::{self, Data, Local, Ring};

/// Where a sound named in `clockdata::SOUNDS` lives, or the file itself.
pub fn sound_file(name: &str) -> Option<std::path::PathBuf> {
    if name.is_empty() || name == "none" {
        return None;
    }
    if clockdata::SOUNDS.iter().any(|(stem, _)| *stem == name) {
        let win = std::env::var_os("WINDIR").map(std::path::PathBuf::from).unwrap_or_else(|| "C:\\Windows".into());
        return Some(win.join("Media").join(format!("{name}.wav")));
    }
    Some(std::path::PathBuf::from(name))
}

/// A sound playing (over and over, or once), until `stop`.
#[derive(Default)]
pub struct Sound {
    /// Played with MCI (any file Windows can play), not PlaySound (WAV only).
    mci: bool,
    on: bool,
}

impl Sound {
    /// Plays `name` (see `sound_file`), looping or once. A file that won't
    /// play falls back to Windows' first alarm sound.
    pub fn play(&mut self, name: &str, looping: bool) {
        self.stop();
        let Some(file) = sound_file(name) else { return };
        let wav = file.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav"));
        unsafe {
            if wav && file.exists() {
                let flags = SND_FILENAME | SND_ASYNC | SND_NODEFAULT | if looping { SND_LOOP } else { Default::default() };
                if PlaySoundW(&HSTRING::from(file.as_os_str()), None, flags).as_bool() {
                    self.on = true;
                    return;
                }
            } else if file.exists() {
                let open = format!("open \"{}\" type mpegvideo alias cascadering", file.display());
                if mciSendStringW(&HSTRING::from(open), None, None) == 0 {
                    let play = if looping { "play cascadering repeat" } else { "play cascadering" };
                    if mciSendStringW(&HSTRING::from(play), None, None) == 0 {
                        self.mci = true;
                        self.on = true;
                        return;
                    }
                    let _ = mciSendStringW(&HSTRING::from("close cascadering"), None, None);
                }
            }
        }
        crate::config::log(&format!("clock: {} wouldn't play, ringing Windows' alarm instead", file.display()));
        if name != "Alarm01" {
            self.play("Alarm01", looping);
        }
    }

    pub fn stop(&mut self) {
        if !self.on {
            return;
        }
        unsafe {
            if self.mci {
                let _ = mciSendStringW(&HSTRING::from("stop cascadering"), None, None);
                let _ = mciSendStringW(&HSTRING::from("close cascadering"), None, None);
            } else {
                let _ = PlaySoundW(PCWSTR::null(), None, SND_PURGE);
            }
        }
        self.on = false;
        self.mci = false;
    }

    pub fn playing(&self) -> bool {
        self.on
    }
}

impl Drop for Sound {
    fn drop(&mut self) {
        self.stop();
    }
}

/// What a look at the clock found.
pub enum Event {
    /// Started ringing (what it says).
    Ring { title: String },
    /// Nothing rings any more (dismissed here or in Clock).
    Quiet,
    /// Rang its full length with nobody there.
    Missed(String),
}

/// Cascade's watch over Clock's alarms and timers.
pub struct ClockHost {
    pub data: Data,
    stamp: Option<SystemTime>,
    sound: Sound,
    /// The ring the sound is for.
    sounding: Option<(bool, u64)>,
    /// The waitable timer that wakes the PC for the next alarm.
    wake: Option<HANDLE>,
    wake_at: Option<i64>,
    /// The screen is being kept on (something rings).
    awake: bool,
    /// Rings go silent (Quiet hours, unless Settings say ring anyway).
    pub hushed: bool,
}

impl Default for ClockHost {
    fn default() -> Self {
        Self::new()
    }
}

impl ClockHost {
    pub fn new() -> Self {
        let mut h = Self {
            data: clockdata::load(),
            stamp: clockdata::stamp(),
            sound: Sound::default(),
            sounding: None,
            wake: None,
            wake_at: None,
            awake: false,
            hushed: false,
        };
        // Rings from before a restart are over.
        if !h.data.ringing.is_empty() {
            clockdata::update(|d| d.ringing.clear());
            h.data.ringing.clear();
        }
        h.arm_wake();
        h
    }

    /// Reads clock.json again if another process changed it.
    pub fn reload(&mut self) -> bool {
        let s = clockdata::stamp();
        if s == self.stamp {
            return false;
        }
        self.stamp = s;
        self.data = clockdata::load();
        self.arm_wake();
        true
    }

    /// After a change of our own.
    fn adopt(&mut self, d: Data) {
        self.data = d;
        self.stamp = clockdata::stamp();
        self.arm_wake();
    }

    /// A look, about once a second: what's due rings, a ring that's been
    /// dismissed (in Clock) stops, one that's gone on too long is missed.
    pub fn poll(&mut self, hushed: bool) -> Vec<Event> {
        let mut out = Vec::new();
        self.hushed = hushed && !self.data.settings.ring_in_quiet;
        self.reload();
        let now = clockdata::now_ms();
        let local = Local::now();
        let wants = {
            let mut probe = self.data.clone();
            !probe.due(now, local).is_empty() || !probe.expire(now).is_empty()
        };
        if wants {
            let (d, (rang, missed)) = clockdata::update(|d| (d.due(now, local), d.expire(now)));
            let h24 = clockdata::h24(&d.settings);
            for r in &rang {
                out.push(Event::Ring { title: d.ring_title(r, h24) });
            }
            for r in &missed {
                out.push(Event::Missed(d.ring_title(r, h24)));
            }
            self.adopt(d);
        }
        self.sync_sound(&mut out);
        out
    }

    /// Plays the newest ring's sound, or stops when nothing rings.
    fn sync_sound(&mut self, out: &mut Vec<Event>) {
        let newest = self.data.ringing.last().cloned();
        match newest {
            Some(r) if !self.hushed => {
                if self.sounding != Some((r.alarm, r.id)) {
                    let name = self.data.ring_sound(&r);
                    self.sound.play(&name, true);
                    self.sounding = Some((r.alarm, r.id));
                }
                self.keep_awake(true);
            }
            Some(_) => {
                self.sound.stop();
                self.sounding = None;
                self.keep_awake(false);
            }
            None => {
                if self.sounding.take().is_some() || self.sound.playing() {
                    self.sound.stop();
                    out.push(Event::Quiet);
                }
                self.keep_awake(false);
            }
        }
    }

    /// The ring the notch shows (the newest).
    pub fn ring(&self) -> Option<&Ring> {
        self.data.ringing.last()
    }

    /// Dismiss (the notch's button).
    pub fn dismiss(&mut self) {
        let Some(r) = self.ring().cloned() else { return };
        let (d, _) = clockdata::update(|d| d.dismiss(r.alarm, r.id));
        self.adopt(d);
        let mut out = Vec::new();
        self.sync_sound(&mut out);
    }

    /// Snooze an alarm, restart a timer (the notch's other button).
    pub fn snooze(&mut self) {
        let Some(r) = self.ring().cloned() else { return };
        let now = clockdata::now_ms();
        let (d, _) = clockdata::update(|d| d.snooze(r.alarm, r.id, now));
        self.adopt(d);
        let mut out = Vec::new();
        self.sync_sound(&mut out);
    }

    /// Changes the data (the panel's Timer card, Start search) and saves it.
    pub fn change<R>(&mut self, f: impl FnOnce(&mut Data) -> R) -> R {
        let (d, r) = clockdata::update(f);
        self.adopt(d);
        r
    }

    /// Whether the notch should look each second (something runs or rings),
    /// or every few seconds for Clock's edits.
    pub fn busy(&self) -> bool {
        self.data.active()
    }

    /// What the resting notch shows: a running timer (its time left and how
    /// far it's gone, or how long past zero), else an alarm in the next hour.
    pub fn live(&self) -> Option<Live> {
        if !self.data.settings.notch {
            return None;
        }
        let now = clockdata::now_ms();
        if let Some(t) = self.data.timers.iter().filter(|t| t.running()).min_by_key(|t| t.left(now)) {
            return Some(Live {
                text: clockdata::countdown(t.left(now)),
                progress: t.progress(now),
                alarm: false,
                over: false,
            });
        }
        if let Some(t) = self.data.timers.iter().find(|t| t.done_at.is_some()).filter(|_| self.data.settings.overtime) {
            return Some(Live {
                text: format!("\u{2212}{}", clockdata::hms(t.over(now).unwrap_or(0), false)),
                progress: 1.0,
                alarm: false,
                over: true,
            });
        }
        let local = Local::now();
        let (mins, a) = self.data.next_alarm(local, now)?;
        (mins <= 60).then(|| Live {
            text: clockdata::time_text(a.hour, a.minute, clockdata::h24(&self.data.settings)),
            progress: 1.0 - mins as f32 / 60.0,
            alarm: true,
            over: false,
        })
    }

    /// Sets the waitable timer to wake the PC a little before the next alarm
    /// (Windows' "Allow wake timers" has to be on, as it is by default).
    fn arm_wake(&mut self) {
        let want = if self.data.settings.wake {
            let now = clockdata::now_ms();
            let local = Local::now();
            self.data.next_alarm(local, now).map(|(mins, _)| {
                // To the start of that minute, half a minute early.
                now - (local.second as i64 * 1000 + now.rem_euclid(1000)) + mins * 60_000 - 30_000
            })
        } else {
            None
        };
        if want == self.wake_at {
            return;
        }
        self.wake_at = want;
        unsafe {
            if self.wake.is_none() && want.is_some() {
                self.wake = CreateWaitableTimerW(None, true, PCWSTR::null()).ok();
            }
            let Some(h) = self.wake else { return };
            match want {
                Some(at) => {
                    // Absolute: 100 ns steps since 1601 (UTC).
                    let due = (at + 11_644_473_600_000) * 10_000;
                    if SetWaitableTimer(h, &due, 0, None, None, true).is_err() {
                        crate::config::log("clock: couldn't set the wake timer for the next alarm");
                    }
                }
                None => {
                    let _ = CancelWaitableTimer(h);
                }
            }
        }
    }

    /// Keeps the PC and its screen on while something rings.
    fn keep_awake(&mut self, on: bool) {
        if on == self.awake {
            return;
        }
        self.awake = on;
        unsafe {
            if on {
                SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED);
            } else {
                SetThreadExecutionState(ES_CONTINUOUS);
            }
        }
    }
}

impl Drop for ClockHost {
    fn drop(&mut self) {
        if let Some(h) = self.wake.take() {
            unsafe {
                let _ = CancelWaitableTimer(h);
                let _ = CloseHandle(h);
            }
        }
    }
}

/// The resting notch's line for Clock.
pub struct Live {
    pub text: String,
    pub progress: f32,
    /// An alarm coming up (else a timer).
    pub alarm: bool,
    /// A timer past zero.
    pub over: bool,
}
