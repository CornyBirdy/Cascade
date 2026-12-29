//! Clock's alarms, timers, stopwatch and places, kept in `clock.json` and
//! shared by the two processes that use them: Cascade itself, which is
//! always running and rings them (see `clockhost`), and the Clock app
//! (`--clock`), which shows and edits them. So an alarm rings, a timer runs
//! out and the stopwatch keeps counting with Clock closed.
//!
//! Every change is read-modify-write under a named mutex (`update`), so the
//! two never undo each other's edits. Times that run (a timer's end, a
//! snooze, the stopwatch) are Unix milliseconds, the same in both processes
//! and across a restart; an alarm's time is the wall clock's.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Alarm days: bit 0 Monday ... bit 6 Sunday; none rings once.
pub const WEEKDAYS: u8 = 0b001_1111;
pub const WEEKEND: u8 = 0b110_0000;
pub const EVERY_DAY: u8 = 0b111_1111;

/// Windows' own alarm and ring sounds (C:\Windows\Media), by file stem.
pub const SOUNDS: [(&str, &str); 12] = [
    ("Alarm01", "Chimes"),
    ("Alarm02", "Xylophone"),
    ("Alarm03", "Chords"),
    ("Alarm04", "Tap"),
    ("Alarm05", "Jingle"),
    ("Alarm06", "Transition"),
    ("Alarm07", "Descending"),
    ("Alarm08", "Bounce"),
    ("Alarm09", "Echo"),
    ("Alarm10", "Ascending"),
    ("Ring01", "Ring"),
    ("Ring05", "Bell"),
];

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Alarm {
    pub id: u64,
    pub hour: u8,
    pub minute: u8,
    pub label: String,
    /// See `WEEKDAYS`; 0 rings once and then switches itself off.
    pub days: u8,
    pub on: bool,
    /// Minutes Snooze puts it off by.
    pub snooze: u8,
    /// A sound of `SOUNDS` or a file's path; empty for Settings' alarm sound.
    pub sound: String,
    /// Snoozed: rings again at this Unix ms.
    pub snoozed_until: Option<i64>,
    /// The local minute (`minute_key`) it last rang for, so it rings once.
    pub rang: i64,
}

impl Default for Alarm {
    fn default() -> Self {
        Self {
            id: 0,
            hour: 7,
            minute: 0,
            label: String::new(),
            days: 0,
            on: true,
            snooze: 10,
            sound: String::new(),
            snoozed_until: None,
            rang: 0,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Timer {
    pub id: u64,
    pub name: String,
    /// Its whole length.
    pub total_ms: u64,
    /// Running: when it runs out (Unix ms).
    pub ends_at: Option<i64>,
    /// Stopped: what's left.
    pub left_ms: u64,
    /// It ran out, at this Unix ms (and is ringing or counting past zero
    /// until it's dismissed or restarted).
    pub done_at: Option<i64>,
    /// Started from a quick length (Start search, the panel's Timer card, a
    /// chip): goes away once it's dismissed rather than staying as a card.
    pub quick: bool,
}

impl Default for Timer {
    fn default() -> Self {
        Self {
            id: 0,
            name: String::new(),
            total_ms: 5 * 60_000,
            ends_at: None,
            left_ms: 5 * 60_000,
            done_at: None,
            quick: false,
        }
    }
}

impl Timer {
    pub fn new(name: &str, total_ms: u64) -> Self {
        Self { id: new_id(), name: name.into(), total_ms, left_ms: total_ms, ..Default::default() }
    }

    pub fn running(&self) -> bool {
        self.ends_at.is_some()
    }

    /// What's left at `now` (0 once it's run out).
    pub fn left(&self, now: i64) -> u64 {
        match self.ends_at {
            Some(end) => (end - now).max(0) as u64,
            None => self.left_ms,
        }
    }

    /// How long past zero it is (it ran out and nobody's dismissed it).
    pub fn over(&self, now: i64) -> Option<u64> {
        self.done_at.map(|d| (now - d).max(0) as u64)
    }

    /// 0 at the start, 1 when it's run out.
    pub fn progress(&self, now: i64) -> f32 {
        1.0 - self.left(now) as f32 / self.total_ms.max(1) as f32
    }

    pub fn start(&mut self, now: i64) {
        if self.done_at.is_some() || self.left_ms == 0 {
            self.left_ms = self.total_ms;
            self.done_at = None;
        }
        self.ends_at = Some(now + self.left_ms as i64);
    }

    pub fn pause(&mut self, now: i64) {
        if let Some(end) = self.ends_at.take() {
            self.left_ms = (end - now).max(0) as u64;
        }
    }

    pub fn toggle(&mut self, now: i64) {
        if self.running() {
            self.pause(now);
        } else {
            self.start(now);
        }
    }

    /// Back to its whole length, stopped.
    pub fn reset(&mut self) {
        self.ends_at = None;
        self.done_at = None;
        self.left_ms = self.total_ms;
    }

    /// A minute more, to what's left and the whole (a run-out timer starts
    /// again with that minute).
    pub fn add_minute(&mut self, now: i64) {
        if self.done_at.take().is_some() {
            self.total_ms = 60_000;
            self.left_ms = 60_000;
            self.ends_at = Some(now + 60_000);
            return;
        }
        self.total_ms += 60_000;
        match &mut self.ends_at {
            Some(end) => *end += 60_000,
            None => self.left_ms += 60_000,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Watch {
    /// Running since (Unix ms), with `acc_ms` counted before that.
    pub since: Option<i64>,
    pub acc_ms: u64,
    /// Each lap's total at the moment it was taken.
    pub laps: Vec<u64>,
}

impl Watch {
    pub fn now(&self, now: i64) -> u64 {
        self.acc_ms + self.since.map_or(0, |s| (now - s).max(0) as u64)
    }

    pub fn toggle(&mut self, now: i64) {
        match self.since.take() {
            Some(s) => self.acc_ms += (now - s).max(0) as u64,
            None => self.since = Some(now),
        }
    }

    pub fn lap(&mut self, now: i64) {
        if self.since.is_some() {
            self.laps.push(self.now(now));
        }
    }

    pub fn reset(&mut self) {
        *self = Watch::default();
    }

    /// Each lap's own length.
    pub fn splits(&self) -> Vec<u64> {
        let mut prev = 0;
        self.laps
            .iter()
            .map(|&t| {
                let s = t.saturating_sub(prev);
                prev = t;
                s
            })
            .collect()
    }
}

/// One alarm or timer ringing now.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Ring {
    pub alarm: bool,
    pub id: u64,
    /// When it started ringing (Unix ms).
    pub since: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// None: as Windows' own clock is set; else 24-hour (true) or 12-hour.
    pub clock24: Option<bool>,
    pub alarm_sound: String,
    pub timer_sound: String,
    /// Minutes a ring lasts before it's counted as missed.
    pub ring_minutes: u8,
    /// Alarms and timers ring during Quiet hours (otherwise they wait silently).
    pub ring_in_quiet: bool,
    /// Wake the PC from sleep for an alarm.
    pub wake: bool,
    /// Running timers and an alarm in the next hour show in the resting notch.
    pub notch: bool,
    /// A run-out timer counts on past zero until it's dismissed.
    pub overtime: bool,
    /// World clock faces as analogue clocks.
    pub analog: bool,
    /// Minutes of focus a day to aim for (0: no goal).
    pub focus_goal: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            clock24: None,
            alarm_sound: "Alarm01".into(),
            timer_sound: "Alarm02".into(),
            ring_minutes: 10,
            ring_in_quiet: true,
            wake: true,
            notch: true,
            overtime: true,
            analog: false,
            focus_goal: 120,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Data {
    pub alarms: Vec<Alarm>,
    pub timers: Vec<Timer>,
    pub watch: Watch,
    /// World clock places: a city ("Tokyo") or "Name=Windows time zone".
    pub places: Vec<String>,
    pub ringing: Vec<Ring>,
    pub settings: Settings,
}

impl Default for Data {
    fn default() -> Self {
        Self {
            alarms: Vec::new(),
            timers: vec![Timer::new("Tea", 4 * 60_000), Timer::new("Pasta", 10 * 60_000)],
            watch: Watch::default(),
            places: ["London", "New York", "Tokyo"].iter().map(|s| s.to_string()).collect(),
            ringing: Vec::new(),
            settings: Settings::default(),
        }
    }
}

impl Data {
    pub fn alarm(&self, id: u64) -> Option<&Alarm> {
        self.alarms.iter().find(|a| a.id == id)
    }

    pub fn timer(&self, id: u64) -> Option<&Timer> {
        self.timers.iter().find(|t| t.id == id)
    }

    pub fn timer_mut(&mut self, id: u64) -> Option<&mut Timer> {
        self.timers.iter_mut().find(|t| t.id == id)
    }

    pub fn alarm_mut(&mut self, id: u64) -> Option<&mut Alarm> {
        self.alarms.iter_mut().find(|a| a.id == id)
    }

    /// What a ring says ("Alarm · 7:00 · Gym", "Tea is done").
    pub fn ring_title(&self, r: &Ring, h24: bool) -> String {
        if r.alarm {
            match self.alarm(r.id) {
                Some(a) if !a.label.is_empty() => format!("{} \u{b7} {}", a.label, time_text(a.hour, a.minute, h24)),
                Some(a) => format!("Alarm \u{b7} {}", time_text(a.hour, a.minute, h24)),
                None => "Alarm".into(),
            }
        } else {
            match self.timer(r.id) {
                Some(t) if !t.name.is_empty() => format!("{} is done", t.name),
                Some(t) => format!("{} timer is done", duration_words(t.total_ms)),
                None => "Timer is done".into(),
            }
        }
    }

    /// The sound a ring plays.
    pub fn ring_sound(&self, r: &Ring) -> String {
        let s = &self.settings;
        if r.alarm {
            self.alarm(r.id).map(|a| a.sound.clone()).filter(|x| !x.is_empty()).unwrap_or_else(|| s.alarm_sound.clone())
        } else {
            s.timer_sound.clone()
        }
    }

    /// Stops a ring: an alarm stays as it is (a one-off is already off), a
    /// timer goes back to its whole length (a quick one goes away).
    pub fn dismiss(&mut self, alarm: bool, id: u64) {
        self.ringing.retain(|r| !(r.alarm == alarm && r.id == id));
        if alarm {
            if let Some(a) = self.alarm_mut(id) {
                a.snoozed_until = None;
            }
        } else {
            self.finish_timer(id);
        }
    }

    /// A run-out timer, dismissed: reset, or gone if it was a quick one.
    pub fn finish_timer(&mut self, id: u64) {
        self.ringing.retain(|r| r.alarm || r.id != id);
        let quick = self.timer(id).is_some_and(|t| t.quick);
        if quick {
            self.timers.retain(|t| t.id != id);
        } else if let Some(t) = self.timer_mut(id) {
            t.reset();
        }
    }

    /// Snooze (an alarm: again in its snooze minutes) or Restart (a timer:
    /// its whole length again, running).
    pub fn snooze(&mut self, alarm: bool, id: u64, now: i64) {
        self.ringing.retain(|r| !(r.alarm == alarm && r.id == id));
        if alarm {
            if let Some(a) = self.alarm_mut(id) {
                a.snoozed_until = Some(now + a.snooze.max(1) as i64 * 60_000);
            }
        } else if let Some(t) = self.timer_mut(id) {
            t.reset();
            t.start(now);
        }
    }

    /// What's due at `now` (Unix ms; `local` the wall clock then): alarms
    /// whose minute has come (or a snooze that's up) and timers that ran
    /// out. They're marked as rung and added to `ringing`; returns them.
    pub fn due(&mut self, now: i64, local: Local) -> Vec<Ring> {
        let mut out = Vec::new();
        let key = local.key();
        for a in &mut self.alarms {
            if let Some(s) = a.snoozed_until {
                if now >= s {
                    a.snoozed_until = None;
                    out.push(Ring { alarm: true, id: a.id, since: now });
                }
                continue;
            }
            if !a.on {
                continue;
            }
            // Today's time for it, rung within the last ten minutes (late:
            // the PC was asleep or busy) and not rung for yet.
            let at = local.day_key() + a.hour as i64 * 60 + a.minute as i64;
            let day_ok = a.days == 0 || a.days & (1 << local.weekday) != 0;
            if day_ok && key >= at && key - at <= 10 && a.rang < at {
                a.rang = at;
                if a.days == 0 {
                    a.on = false;
                }
                out.push(Ring { alarm: true, id: a.id, since: now });
            }
        }
        for t in &mut self.timers {
            if let Some(end) = t.ends_at.filter(|&e| now >= e) {
                t.ends_at = None;
                t.left_ms = 0;
                t.done_at = Some(end);
                out.push(Ring { alarm: false, id: t.id, since: now });
            }
        }
        for r in &out {
            self.ringing.retain(|x| !(x.alarm == r.alarm && x.id == r.id));
            self.ringing.push(r.clone());
        }
        out
    }

    /// Rings that have gone on longer than Settings' ring length: taken off
    /// `ringing` (timers counting past zero stay so, unless overtime is off).
    pub fn expire(&mut self, now: i64) -> Vec<Ring> {
        let limit = self.settings.ring_minutes.max(1) as i64 * 60_000;
        let (old, keep): (Vec<Ring>, Vec<Ring>) = self.ringing.drain(..).partition(|r| now - r.since >= limit);
        self.ringing = keep;
        if !self.settings.overtime {
            for r in old.iter().filter(|r| !r.alarm) {
                if let Some(t) = self.timer_mut(r.id) {
                    if t.quick {
                        continue;
                    }
                    t.reset();
                }
            }
            let gone: Vec<u64> = old.iter().filter(|r| !r.alarm).map(|r| r.id).collect();
            self.timers.retain(|t| !(t.quick && gone.contains(&t.id)));
        }
        old
    }

    /// The next alarm to ring after `local`: (minutes from now, alarm).
    pub fn next_alarm(&self, local: Local, now: i64) -> Option<(i64, &Alarm)> {
        self.alarms
            .iter()
            .filter_map(|a| {
                if let Some(s) = a.snoozed_until {
                    return Some((((s - now).max(0) + 59_999) / 60_000, a));
                }
                a.on.then(|| (minutes_until(a, local), a))
            })
            .min_by_key(|(m, _)| *m)
    }

    /// The timer the panel's Timer card and the notch show: the one that
    /// runs out first, else one that's paused part way.
    pub fn front_timer(&self, now: i64) -> Option<&Timer> {
        self.timers
            .iter()
            .filter(|t| t.running())
            .min_by_key(|t| t.left(now))
            .or_else(|| self.timers.iter().find(|t| t.done_at.is_some()))
            .or_else(|| self.timers.iter().find(|t| !t.running() && t.left_ms > 0 && t.left_ms < t.total_ms))
    }

    /// Whether anything needs watching each second (a timer running, an
    /// alarm on or snoozed, something ringing, the stopwatch going).
    pub fn active(&self) -> bool {
        !self.ringing.is_empty()
            || self.timers.iter().any(|t| t.running())
            || self.alarms.iter().any(|a| a.on || a.snoozed_until.is_some())
    }
}

/// The wall clock at a moment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Local {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    /// 0 Monday ... 6 Sunday.
    pub weekday: u32,
}

impl Local {
    pub fn now() -> Self {
        let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        Self {
            year: t.wYear as i32,
            month: t.wMonth as u32,
            day: t.wDay as u32,
            hour: t.wHour as u32,
            minute: t.wMinute as u32,
            second: t.wSecond as u32,
            weekday: (t.wDayOfWeek as u32 + 6) % 7,
        }
    }

    /// Minutes since 1970-01-01 00:00 on the wall clock.
    pub fn key(&self) -> i64 {
        self.day_key() + self.hour as i64 * 60 + self.minute as i64
    }

    /// `key` at midnight.
    pub fn day_key(&self) -> i64 {
        crate::ics::days_from_civil(self.year, self.month, self.day) * 1440
    }

    /// "2026-12-25", for the focus log.
    pub fn date(&self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

/// Minutes from `local` until `a` next rings (whatever its switch says).
pub fn minutes_until(a: &Alarm, local: Local) -> i64 {
    let now = local.hour as i64 * 60 + local.minute as i64;
    let at = a.hour as i64 * 60 + a.minute as i64;
    for d in 0..8i64 {
        let wd = (local.weekday as i64 + d) % 7;
        let day_ok = a.days == 0 || a.days & (1 << wd) != 0;
        let m = d * 1440 + at - now;
        if day_ok && m > 0 {
            return m;
        }
    }
    7 * 1440
}

/// "Weekdays", "Every day", "Once", "Mon, Wed".
pub fn days_text(days: u8) -> String {
    match days {
        0 => "Once".into(),
        EVERY_DAY => "Every day".into(),
        WEEKDAYS => "Weekdays".into(),
        WEEKEND => "Weekends".into(),
        _ => ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]
            .iter()
            .enumerate()
            .filter(|(i, _)| days & (1 << i) != 0)
            .map(|(_, d)| *d)
            .collect::<Vec<_>>()
            .join(", "),
    }
}

/// "in 7 h 32 min", "in 5 min", "in 2 days".
pub fn until_text(mins: i64) -> String {
    let mins = mins.max(1);
    if mins < 60 {
        format!("in {mins} min")
    } else if mins < 24 * 60 {
        let (h, m) = (mins / 60, mins % 60);
        if m == 0 {
            format!("in {h} h")
        } else {
            format!("in {h} h {m} min")
        }
    } else {
        let d = (mins + 12 * 60) / (24 * 60);
        format!("in {d} day{}", if d == 1 { "" } else { "s" })
    }
}

/// "7:05" / "19:05" or "7:05 AM" / "7:05 PM".
pub fn time_text(hour: u8, minute: u8, h24: bool) -> String {
    if h24 {
        format!("{hour:02}:{minute:02}")
    } else {
        let (h, ampm) = h12(hour);
        format!("{h}:{minute:02} {ampm}")
    }
}

/// An hour on a 12-hour clock, and AM or PM.
pub fn h12(hour: u8) -> (u8, &'static str) {
    let h = match hour % 12 {
        0 => 12,
        h => h,
    };
    (h, if hour < 12 { "AM" } else { "PM" })
}

/// "1:05:09", "05:09" (with ".42" hundredths when asked).
pub fn hms(ms: u64, hundredths: bool) -> String {
    let s = ms / 1000;
    let (h, m, sec) = (s / 3600, (s / 60) % 60, s % 60);
    let mut out = if h > 0 { format!("{h}:{m:02}:{sec:02}") } else { format!("{m:02}:{sec:02}") };
    if hundredths {
        out.push_str(&format!(".{:02}", (ms % 1000) / 10));
    }
    out
}

/// A countdown, rounded up so a timer reads its whole length when it starts.
pub fn countdown(ms: u64) -> String {
    hms(ms.div_ceil(1000) * 1000, false)
}

/// "5 min", "1 h 30 min", "45 s".
pub fn duration_words(ms: u64) -> String {
    let s = ms / 1000;
    let (h, m, sec) = (s / 3600, (s / 60) % 60, s % 60);
    match (h, m, sec) {
        (0, 0, s) => format!("{s} s"),
        (0, m, 0) => format!("{m} min"),
        (0, m, s) => format!("{m} min {s} s"),
        (h, 0, _) => format!("{h} h"),
        (h, m, _) => format!("{h} h {m} min"),
    }
}

/// Whether Windows' clock is set to 24-hour time.
pub fn windows_24h() -> bool {
    use windows::Win32::Globalization::{GetLocaleInfoEx, LOCALE_SSHORTTIME};
    let mut buf = [0u16; 80];
    let n = unsafe { GetLocaleInfoEx(windows::core::PCWSTR::null(), LOCALE_SSHORTTIME, Some(&mut buf)) } as usize;
    String::from_utf16_lossy(&buf[..n.saturating_sub(1)]).contains('H')
}

/// 24-hour time, as Clock's setting (or Windows) says.
pub fn h24(s: &Settings) -> bool {
    s.clock24.unwrap_or_else(windows_24h)
}

/// Unix time in milliseconds.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// A new id: the time, made unique within the process.
pub fn new_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static LAST: AtomicU64 = AtomicU64::new(0);
    let t = now_ms() as u64;
    let mut last = LAST.load(Ordering::Relaxed);
    loop {
        let next = t.max(last + 1);
        match LAST.compare_exchange(last, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return next,
            Err(l) => last = l,
        }
    }
}

// ------------------------------------------------------------- storage --

pub fn path() -> PathBuf {
    crate::config::dir().join("clock.json")
}

/// When the file last changed (to see another process's edit).
pub fn stamp() -> Option<std::time::SystemTime> {
    std::fs::metadata(path()).and_then(|m| m.modified()).ok()
}

/// The data as saved; the first time, the old Clock's alarms (alarms.txt)
/// come across.
pub fn load() -> Data {
    match std::fs::read_to_string(path()) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
            crate::config::log(&format!("clock: clock.json didn't read ({e}), starting afresh"));
            Data::default()
        }),
        Err(_) => Data { alarms: old_alarms(), ..Default::default() },
    }
}

fn old_alarms() -> Vec<Alarm> {
    std::fs::read_to_string(crate::config::dir().join("alarms.txt"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let mut p = l.split(',');
            Some(Alarm {
                id: new_id(),
                hour: p.next()?.trim().parse().ok()?,
                minute: p.next()?.trim().parse().ok()?,
                on: p.next()?.trim() == "1",
                days: EVERY_DAY,
                ..Default::default()
            })
        })
        .collect()
}

fn save(d: &Data) {
    let Ok(text) = serde_json::to_string_pretty(d) else { return };
    let _ = std::fs::create_dir_all(crate::config::dir());
    // Written whole, then put in place, so a reader never sees half of it.
    let tmp = path().with_extension("json.tmp");
    if std::fs::write(&tmp, text).is_ok() && std::fs::rename(&tmp, path()).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// Holds the named mutex both processes take round a change.
struct Lock(windows::Win32::Foundation::HANDLE);

impl Lock {
    fn take() -> Option<Self> {
        use windows::Win32::System::Threading::{CreateMutexW, WaitForSingleObject};
        unsafe {
            let h = CreateMutexW(None, false, windows::core::w!("Local\\Cascade.Clock")).ok()?;
            // Abandoned (a process died holding it) counts as ours too.
            let r = WaitForSingleObject(h, 2000);
            if r.0 == 0x102 {
                let _ = windows::Win32::Foundation::CloseHandle(h);
                return None;
            }
            Some(Self(h))
        }
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::System::Threading::ReleaseMutex(self.0);
            let _ = windows::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

/// Reads the data afresh, changes it with `f` and saves it, while no one
/// else can; returns what it is now, and what `f` gave back.
pub fn update<R>(f: impl FnOnce(&mut Data) -> R) -> (Data, R) {
    let _lock = Lock::take();
    let mut d = load();
    let r = f(&mut d);
    save(&d);
    (d, r)
}

/// Tells Cascade (the main window, from another process) to read the data
/// again now, rather than at its next look.
pub fn poke() {
    if let Some(h) = crate::helper::main_window() {
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                Some(h),
                crate::msg::CLOCK,
                windows::Win32::Foundation::WPARAM(POKE_RELOAD),
                windows::Win32::Foundation::LPARAM(0),
            );
        }
    }
}

/// `msg::CLOCK`'s wParam: read clock.json again; the focus timer's play /
/// pause, reset and skip (from Clock's Focus page).
pub const POKE_RELOAD: usize = 1;
pub const POKE_FOCUS_TOGGLE: usize = 2;
pub const POKE_FOCUS_RESET: usize = 3;
pub const POKE_FOCUS_SKIP: usize = 4;

/// Asks Cascade to do something with its focus timer (one of `POKE_FOCUS_*`).
pub fn focus(what: usize) -> bool {
    match crate::helper::main_window() {
        Some(h) => unsafe {
            windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                Some(h),
                crate::msg::CLOCK,
                windows::Win32::Foundation::WPARAM(what),
                windows::Win32::Foundation::LPARAM(0),
            )
            .is_ok()
        },
        None => false,
    }
}

// -------------------------------------------------------- focus timer --

/// The focus timer as Cascade last wrote it (`focus.json`), for Clock's
/// Focus page.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Focus {
    pub focus: bool,
    /// Running: when the phase ends (Unix ms).
    pub ends_at: Option<i64>,
    pub left_ms: u64,
    pub focus_ms: u64,
    pub break_ms: u64,
}

impl Focus {
    pub fn left(&self, now: i64) -> u64 {
        self.ends_at.map_or(self.left_ms, |e| (e - now).max(0) as u64)
    }

    pub fn phase_ms(&self) -> u64 {
        if self.focus {
            self.focus_ms
        } else {
            self.break_ms
        }
    }
}

pub fn focus_path() -> PathBuf {
    crate::config::dir().join("focus.json")
}

pub fn write_focus(f: &Focus) {
    if let Ok(text) = serde_json::to_string(f) {
        let _ = std::fs::write(focus_path(), text);
    }
}

pub fn read_focus() -> Option<Focus> {
    serde_json::from_str(&std::fs::read_to_string(focus_path()).ok()?).ok()
}

fn focus_log_path() -> PathBuf {
    crate::config::dir().join("focus_log.txt")
}

/// Adds `minutes` of focus to today's line of the focus log.
pub fn log_focus(minutes: u32) {
    let today = Local::now().date();
    let mut days = focus_days();
    match days.iter_mut().find(|(d, _)| *d == today) {
        Some((_, m)) => *m += minutes,
        None => days.push((today, minutes)),
    }
    // A year of days is plenty.
    let skip = days.len().saturating_sub(366);
    let text: String = days[skip..].iter().map(|(d, m)| format!("{d},{m}\n")).collect();
    let _ = std::fs::write(focus_log_path(), text);
}

/// The focus log: ("2026-12-25", minutes), oldest first.
pub fn focus_days() -> Vec<(String, u32)> {
    std::fs::read_to_string(focus_log_path())
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let (d, m) = l.split_once(',')?;
            Some((d.trim().to_string(), m.trim().parse().ok()?))
        })
        .collect()
}

// ------------------------------------------------------ Start search --

/// What Start's search box can ask Clock for.
#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    /// A timer of this many seconds.
    Timer(u64),
    /// An alarm at (hour, minute), once.
    Alarm(u8, u8),
}

/// Reads "timer 10 min", "10 minute timer", "timer 1h30", "timer 90s",
/// "alarm 7am", "alarm 6:30 pm", "alarm 19:45", "wake me at 7".
pub fn parse_ask(q: &str) -> Option<Ask> {
    let q = q.trim().to_ascii_lowercase();
    let words: Vec<&str> = q.split_whitespace().collect();
    if words.is_empty() {
        return None;
    }
    let timer = words.iter().any(|w| matches!(*w, "timer" | "countdown"));
    let alarm = words.iter().any(|w| matches!(*w, "alarm" | "wake"));
    if timer == alarm {
        return None;
    }
    let rest: String = words
        .iter()
        .filter(|w| !matches!(**w, "timer" | "countdown" | "alarm" | "wake" | "me" | "at" | "for" | "set" | "a" | "an" | "up"))
        .copied()
        .collect::<Vec<_>>()
        .join(" ");
    if timer {
        parse_length(&rest).filter(|&s| s > 0 && s <= 99 * 3600).map(Ask::Timer)
    } else {
        parse_clock(&rest).map(|(h, m)| Ask::Alarm(h, m))
    }
}

/// "10 min", "10m", "1h30", "1 h 30 m", "90 s", "1:30" (minutes:seconds), "5".
fn parse_length(s: &str) -> Option<u64> {
    let s = s.replace(' ', "");
    if s.is_empty() {
        return None;
    }
    if let Some((m, sec)) = s.split_once(':') {
        return Some(m.parse::<u64>().ok()? * 60 + sec.parse::<u64>().ok()?);
    }
    let mut total = 0u64;
    let mut num = String::new();
    let mut unit = String::new();
    let mut any = false;
    let flush = |num: &mut String, unit: &mut String, total: &mut u64, any: &mut bool| -> Option<()> {
        if num.is_empty() {
            return if unit.is_empty() { Some(()) } else { None };
        }
        let n: f64 = num.parse().ok()?;
        let k = match unit.as_str() {
            "" | "m" | "min" | "mins" | "minute" | "minutes" => 60.0,
            "h" | "hr" | "hrs" | "hour" | "hours" => 3600.0,
            "s" | "sec" | "secs" | "second" | "seconds" => 1.0,
            _ => return None,
        };
        *total += (n * k).round() as u64;
        *any = true;
        num.clear();
        unit.clear();
        Some(())
    };
    let mut prev_unit = String::new();
    for c in s.chars() {
        if c.is_ascii_digit() || c == '.' {
            if !unit.is_empty() {
                prev_unit = unit.clone();
                flush(&mut num, &mut unit, &mut total, &mut any)?;
            }
            num.push(c);
        } else if c.is_ascii_alphabetic() {
            unit.push(c);
        } else {
            return None;
        }
    }
    // "1h30": a bare number after hours is minutes.
    if unit.is_empty() && !num.is_empty() && matches!(prev_unit.as_str(), "h" | "hr" | "hrs" | "hour" | "hours") {
        unit = "m".into();
    }
    flush(&mut num, &mut unit, &mut total, &mut any)?;
    any.then_some(total)
}

/// "7", "7am", "7 am", "6:30pm", "19:45", "0730".
fn parse_clock(s: &str) -> Option<(u8, u8)> {
    let s = s.replace(' ', "").replace('.', ":");
    let (body, pm) = if let Some(b) = s.strip_suffix("pm").or_else(|| s.strip_suffix("p")) {
        (b.to_string(), Some(true))
    } else if let Some(b) = s.strip_suffix("am").or_else(|| s.strip_suffix("a")) {
        (b.to_string(), Some(false))
    } else {
        (s.clone(), None)
    };
    let (h, m): (u32, u32) = if let Some((h, m)) = body.split_once(':') {
        (h.parse().ok()?, m.parse().ok()?)
    } else if body.len() == 4 && body.chars().all(|c| c.is_ascii_digit()) {
        (body[..2].parse().ok()?, body[2..].parse().ok()?)
    } else {
        (body.parse().ok()?, 0)
    };
    if m > 59 {
        return None;
    }
    let h = match pm {
        Some(pm) if (1..=12).contains(&h) => h % 12 + if pm { 12 } else { 0 },
        Some(_) => return None,
        None if h <= 23 => h,
        None => return None,
    };
    Some((h as u8, m as u8))
}

/// Does what Start asked: starts the timer or sets the alarm. Returns the
/// line to say in the notch.
pub fn run_ask(ask: &Ask) -> String {
    let now = now_ms();
    match ask {
        Ask::Timer(secs) => {
            let ms = secs * 1000;
            update(|d| {
                let mut t = Timer::new("", ms);
                t.quick = true;
                t.start(now);
                d.timers.push(t);
            });
            format!("{} timer started", duration_words(ms))
        }
        &Ask::Alarm(hour, minute) => {
            let (d, mins) = update(|d| {
                let a = Alarm { id: new_id(), hour, minute, days: 0, ..Default::default() };
                let mins = minutes_until(&a, Local::now());
                d.alarms.push(a);
                mins
            });
            format!("Alarm set for {} \u{2014} {}", time_text(hour, minute, h24(&d.settings)), until_text(mins))
        }
    }
}

/// How Start's search shows an ask: (title, line under it).
pub fn ask_text(ask: &Ask) -> (String, String) {
    match ask {
        Ask::Timer(secs) => (format!("Start a {} timer", duration_words(secs * 1000)), "Clock \u{b7} Enter to start".into()),
        &Ask::Alarm(h, m) => {
            let h24 = load().settings.clock24.unwrap_or_else(windows_24h);
            (format!("Set an alarm for {}", time_text(h, m, h24)), "Clock \u{b7} Enter to set it, once".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(weekday: u32, hour: u32, minute: u32) -> Local {
        Local { year: 2026, month: 12, day: 21 + weekday, hour, minute, second: 0, weekday }
    }

    #[test]
    fn asks() {
        assert_eq!(parse_ask("timer 10 min"), Some(Ask::Timer(600)));
        assert_eq!(parse_ask("10 minute timer"), Some(Ask::Timer(600)));
        assert_eq!(parse_ask("timer 1h30"), Some(Ask::Timer(5400)));
        assert_eq!(parse_ask("timer 90s"), Some(Ask::Timer(90)));
        assert_eq!(parse_ask("timer 5"), Some(Ask::Timer(300)));
        assert_eq!(parse_ask("timer 1:30"), Some(Ask::Timer(90)));
        assert_eq!(parse_ask("set a timer for 2 hours"), Some(Ask::Timer(7200)));
        assert_eq!(parse_ask("alarm 7am"), Some(Ask::Alarm(7, 0)));
        assert_eq!(parse_ask("alarm 6:30 pm"), Some(Ask::Alarm(18, 30)));
        assert_eq!(parse_ask("alarm 12am"), Some(Ask::Alarm(0, 0)));
        assert_eq!(parse_ask("alarm 19:45"), Some(Ask::Alarm(19, 45)));
        assert_eq!(parse_ask("wake me at 0730"), Some(Ask::Alarm(7, 30)));
        assert_eq!(parse_ask("timer"), None);
        assert_eq!(parse_ask("timer banana"), None);
        assert_eq!(parse_ask("alarm 25"), None);
        assert_eq!(parse_ask("chrome"), None);
    }

    #[test]
    fn alarms_ring_once_on_their_days() {
        let mut d = Data { timers: vec![], ..Default::default() };
        d.alarms.push(Alarm { id: 1, hour: 7, minute: 0, days: WEEKDAYS, ..Default::default() });
        // Monday 6:59: not yet; 7:00: rings; again at 7:00: not twice.
        assert!(d.due(0, at(0, 6, 59)).is_empty());
        assert_eq!(d.due(0, at(0, 7, 0)).len(), 1);
        assert!(d.due(0, at(0, 7, 0)).is_empty());
        // Saturday: not a weekday.
        assert!(d.due(0, at(5, 7, 0)).is_empty());
        // A late wake (7:06) still rings; 7:20 is too late.
        assert_eq!(d.due(0, at(1, 7, 6)).len(), 1);
        assert!(d.due(0, at(2, 7, 20)).is_empty());
        // Once: switches itself off.
        d.alarms[0].days = 0;
        assert_eq!(d.due(0, at(3, 7, 0)).len(), 1);
        assert!(!d.alarms[0].on);
    }

    #[test]
    fn snooze_and_timers() {
        let mut d = Data { timers: vec![], ..Default::default() };
        d.alarms.push(Alarm { id: 1, hour: 7, minute: 0, days: EVERY_DAY, snooze: 5, ..Default::default() });
        d.due(1000, at(0, 7, 0));
        d.snooze(true, 1, 1000);
        assert!(d.ringing.is_empty());
        assert!(d.due(1000 + 4 * 60_000, at(0, 7, 4)).is_empty());
        assert_eq!(d.due(1000 + 5 * 60_000, at(0, 7, 5)).len(), 1);

        let mut t = Timer::new("Tea", 60_000);
        t.start(0);
        d.timers.push(t);
        assert!(d.due(59_000, at(0, 8, 0)).is_empty());
        let r = d.due(61_000, at(0, 8, 1));
        assert_eq!(r.len(), 1);
        assert_eq!(d.timers[0].over(70_000), Some(10_000));
        d.dismiss(false, r[0].id);
        assert_eq!(d.timers[0].left_ms, 60_000);
        assert!(d.timers[0].done_at.is_none());
    }

    #[test]
    fn next_alarm_and_text() {
        let a = Alarm { hour: 7, minute: 0, days: WEEKDAYS, ..Default::default() };
        // Friday 8:00: next is Monday 7:00.
        assert_eq!(minutes_until(&a, at(4, 8, 0)), 2 * 1440 + 23 * 60);
        assert_eq!(until_text(90), "in 1 h 30 min");
        assert_eq!(days_text(WEEKDAYS), "Weekdays");
        assert_eq!(days_text(0b101), "Mon, Wed");
        assert_eq!(time_text(0, 5, false), "12:05 AM");
        assert_eq!(time_text(13, 5, false), "1:05 PM");
        assert_eq!(time_text(13, 5, true), "13:05");
        assert_eq!(countdown(299_001), "05:00");
        assert_eq!(duration_words(5_400_000), "1 h 30 min");
    }

    #[test]
    fn stopwatch_laps() {
        let mut w = Watch::default();
        w.toggle(0);
        w.lap(1000);
        w.lap(3500);
        w.toggle(4000);
        assert_eq!(w.now(9999), 4000);
        assert_eq!(w.splits(), vec![1000, 2500]);
    }
}
