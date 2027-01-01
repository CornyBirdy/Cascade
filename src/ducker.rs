//! The auto ducker (`ducker`): while a chosen app is making sound (Discord, with
//! your friends talking), the apps you chose (or everything else) are turned
//! down, and brought back a moment after it goes quiet.
//!
//! A thread of its own looks at Windows' audio sessions a few times a second,
//! keeping them open in between (`Sessions`), and less often while the chosen
//! app has nothing playing.
//! An app counts as speaking when its session is active and its meter is above
//! the threshold (`ducker_threshold`) for most of a window as long as
//! `ducker_attack` (a second by default), and well above its own background
//! level (`Detector`): short sounds (a click, a laugh, one word on an open
//! mic) don't count, stray blips don't count, and
//! neither does a steady hiss or hum that sits over the threshold (a friend's
//! open mic in a quiet call). Nor does sound that is only a copy of another
//! app's (`echo_of`): Discord playing your own music back, as when you watch
//! your own stream with its sound on, follows that app's level a moment
//! later, and is let go while it does. Others fade down to `level` of what they were
//! and back up again. Which app a session belongs to is read from the session
//! itself (its exe path), not looked up by process id, since Windows hands a
//! closed process's id to the next one. Volumes you change by hand while
//! they're down are taken as the new "normal". Everything is put back when the ducker is turned off or
//! Cascade closes.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::core::{Interface, Result, PWSTR};
use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;

/// How often the sessions are looked at.
const TICK: Duration = Duration::from_millis(80);
/// How often the sessions on the default output are listed again. Between
/// those, a look only reads the ones already open: listing them all takes
/// dozens of calls into Windows' audio service.
const REFRESH: Duration = Duration::from_secs(1);
/// How often to look while the trigger has nothing playing at all (Discord
/// outside a call), which it has to be for `BACKGROUND` looks first.
const IDLE: Duration = Duration::from_millis(400);
/// The trigger counts as making sound when it was loud on two thirds of the
/// looks in a window half as long again as `Params::attack` (so for at least
/// `attack` in all): talking stays up across it, gaps between words and all,
/// while a click, a laugh or a word on an open mic is over too soon. The most
/// looks a window can hold.
const MAX_WINDOW: u32 = 64;
/// A look is loud only when it's this many dB over the trigger's background
/// level: the quietest reading of the last `BACKGROUND` looks (about 3 s).
/// Talking dips between words and phrases, so its background stays low and
/// the words stand well above it; a steady hiss or hum is its own background
/// and never does, however loud it is.
const ABOVE_BACKGROUND: f32 = 10.0;
const BACKGROUND: usize = 38;
/// What a session with nothing playing (or none at all) reads as, in dB.
const SILENT: f32 = -100.0;
/// How many recent looks (about 2 s) are compared to tell an echo of another
/// app, how far behind the other app it may run (about 300 ms), and how
/// closely its level has to follow (Pearson's r on the dB readings).
const ECHO_LOOKS: usize = 25;
const ECHO_LAG: usize = 4;
const ECHO_R: f32 = 0.75;
/// Readings are floored here for that comparison, so silence doesn't weigh more than sound.
const ECHO_FLOOR: f32 = -60.0;
/// "Ducking for..." goes in the log at most this often.
const LOG_EVERY: Duration = Duration::from_secs(30);
/// How long a full fade down or up takes.
const FADE: Duration = Duration::from_millis(280);
/// A volume this far from what the ducker set was changed by someone else.
const MOVED: f32 = 0.03;

/// What the ducker is set to (see `Config`).
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Params {
    /// Apps that duck the others when they make sound.
    pub trigger: Vec<String>,
    /// Apps that are turned down; none listed means every other app.
    pub targets: Vec<String>,
    /// What the turned-down apps are left at, 0 to 1 of their own volume.
    pub level: f32,
    /// How long after the trigger goes quiet the others come back.
    pub release: Duration,
    /// How long the trigger has to make sound before the others go down
    /// (`ducker_attack`): shorter sounds are let go.
    pub attack: Duration,
    /// A meter reading above this is sound (`ducker_threshold`, in dB, as a
    /// share of full scale: -34 dB is 0.02).
    pub loud: f32,
}

/// "Discord, Spotify.exe" as lower-case process names: ["discord", "spotify"].
pub fn parse_list(text: &str) -> Vec<String> {
    text.split([',', ';'])
        .map(|s| s.trim().trim_matches('"').to_lowercase())
        .map(|s| s.strip_suffix(".exe").map(str::to_string).unwrap_or(s))
        .filter(|s| !s.is_empty())
        .collect()
}

/// Whether process name `name` is one of `list`: the same, or one that
/// contains it ("discord" for "discordptb").
fn listed(name: &str, list: &[String]) -> bool {
    list.iter().any(|w| name == w || name.contains(w.as_str()))
}

/// The settings the thread goes by (None: off) and the thread itself.
static PARAMS: Mutex<Option<Params>> = Mutex::new(None);
static THREAD: Mutex<Option<(Arc<AtomicBool>, JoinHandle<()>)>> = Mutex::new(None);

/// Turns the ducker on with `params`, changes its settings, or (None) turns it off.
pub fn configure(params: Option<Params>) {
    let mut thread = THREAD.lock().unwrap_or_else(|e| e.into_inner());
    match params.filter(|p| !p.trigger.is_empty()) {
        Some(p) => {
            *PARAMS.lock().unwrap_or_else(|e| e.into_inner()) = Some(p);
            if thread.is_none() {
                let stop = Arc::new(AtomicBool::new(false));
                let flag = stop.clone();
                match std::thread::Builder::new().name("auto ducker".into()).spawn(move || run(flag)) {
                    Ok(handle) => *thread = Some((stop, handle)),
                    Err(e) => crate::config::log(&format!("couldn't start the auto ducker thread: {e}")),
                }
            }
        }
        None => {
            if let Some((stop, handle)) = thread.take() {
                stop.store(true, Ordering::Relaxed);
                // It may be in the middle of a long wait (`IDLE`).
                handle.thread().unpark();
                let _ = handle.join();
            }
            *PARAMS.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
    }
}

/// One audio session, as read this tick.
struct Sess {
    /// Stable for the session's life (an app can have several).
    id: String,
    pid: u32,
    name: String,
    active: bool,
    peak: f32,
    volume: ISimpleAudioVolume,
}

/// A turned-down app: its volume before, and what was last set.
struct Saved {
    volume: ISimpleAudioVolume,
    normal: f32,
    set: f32,
}

#[derive(Default)]
struct State {
    /// 0 (not ducked) to 1 (fully ducked).
    amount: f32,
    /// Whether the others should be down: set once the trigger has been loud
    /// for most of a window (`Detector`), cleared once it's been quiet for `release`.
    on: bool,
    sound: Detector,
    last_loud: Option<Instant>,
    saved: HashMap<String, Saved>,
    /// When "ducking for..." was last logged, and how many ducks since.
    logged: Option<Instant>,
    unlogged: u32,
    /// Each session's recent readings, to tell an echo.
    echoes: Echoes,
    /// When an echo was last logged.
    echo_logged: Option<Instant>,
    /// How many looks in a row the trigger has had nothing playing.
    quiet: usize,
}

/// Whether the trigger is really making sound, from one reading (its loudest
/// session's peak, in dB) per look.
#[derive(Default, Clone)]
struct Detector {
    /// The last looks, loud or not, as bits (newest lowest).
    recent: u64,
    /// The last `BACKGROUND` readings, oldest first.
    levels: std::collections::VecDeque<f32>,
}

impl Detector {
    /// Takes this look's reading `db` and says whether the trigger is making
    /// sound with the threshold at `threshold` dB, counting only sound that
    /// lasts `attack`.
    /// An `echo` (sound that's a copy of another app's) is never loud.
    fn feed(&mut self, db: f32, threshold: f32, attack: Duration, echo: bool) -> bool {
        let loud = !echo && db > threshold && db >= self.background(db) + ABOVE_BACKGROUND;
        self.levels.push_back(db);
        while self.levels.len() > BACKGROUND {
            self.levels.pop_front();
        }
        let (needed, window) = looks(attack);
        self.recent = (self.recent << 1) | loud as u64;
        (self.recent & ((1u64 << window) - 1)).count_ones() >= needed
    }

    /// The quietest of the recent readings and `now`.
    fn background(&self, now: f32) -> f32 {
        self.levels.iter().copied().fold(now, f32::min)
    }

    fn clear(&mut self) {
        self.recent = 0;
        self.levels.clear();
    }
}

/// How closely `a` follows `b` (Pearson's r, -1 to 1) with `a` running `lag`
/// looks behind; both newest last. None when either is flat or too short.
fn follows(a: &[f32], b: &[f32], lag: usize) -> Option<f32> {
    let n = a.len().min(b.len().saturating_sub(lag));
    if n < ECHO_LOOKS / 2 {
        return None;
    }
    let a = &a[a.len() - n..];
    let b = &b[b.len() - lag - n..b.len() - lag];
    let floor = |v: f32| v.max(ECHO_FLOOR);
    let ma = a.iter().map(|&v| floor(v)).sum::<f32>() / n as f32;
    let mb = b.iter().map(|&v| floor(v)).sum::<f32>() / n as f32;
    let (mut sab, mut saa, mut sbb) = (0.0, 0.0, 0.0);
    for (&x, &y) in a.iter().zip(b) {
        let (dx, dy) = (floor(x) - ma, floor(y) - mb);
        sab += dx * dy;
        saa += dx * dx;
        sbb += dy * dy;
    }
    // Under about a dB of movement either way is too flat to compare.
    (saa > n as f32 && sbb > n as f32).then(|| sab / (saa * sbb).sqrt())
}

/// Whether readings `trigger` are only a copy of one of `others` (another
/// app's sound played back a moment later): which one and how closely.
fn echo_of<'a>(trigger: &[f32], others: impl Iterator<Item = (&'a str, &'a [f32])>) -> Option<(&'a str, f32)> {
    others
        .filter_map(|(name, b)| (0..=ECHO_LAG).filter_map(|lag| follows(trigger, b, lag)).reduce(f32::max).map(|r| (name, r)))
        .filter(|&(_, r)| r >= ECHO_R)
        .max_by(|a, b| a.1.total_cmp(&b.1))
}

/// For sound that lasts `attack`: how many loud looks it takes, out of how
/// many recent ones (two thirds of a window half as long again).
fn looks(attack: Duration) -> (u32, u32) {
    let needed = ((attack.as_secs_f32() / TICK.as_secs_f32()).round() as u32).clamp(2, MAX_WINDOW * 2 / 3);
    (needed, (needed * 3 / 2).min(MAX_WINDOW))
}

/// A meter reading (0 to 1) in dB.
fn db(peak: f32) -> f32 {
    if peak > 0.0 {
        (20.0 * peak.log10()).max(SILENT)
    } else {
        SILENT
    }
}

impl State {
    /// Whether nothing is turned down and the trigger has been stopped for so
    /// long that looking less often misses nothing: the detector has only
    /// silence left in it, as it would after any longer wait.
    fn idle(&self) -> bool {
        self.quiet >= BACKGROUND && !self.on && self.amount <= 0.0 && self.saved.is_empty()
    }

    /// Puts every turned-down app back.
    fn restore(&mut self) {
        for (_, s) in self.saved.drain() {
            unsafe {
                let _ = s.volume.SetMasterVolume(s.normal, std::ptr::null());
            }
        }
        self.amount = 0.0;
        self.on = false;
        self.sound.clear();
    }
}

unsafe fn take(p: PWSTR) -> String {
    let s = p.to_string().unwrap_or_default();
    CoTaskMemFree(Some(p.0 as *const _));
    s
}

/// `C:\...\Discord.exe` as "discord": lower case, without its folder and ".exe".
fn exe_name(path: &str) -> String {
    let path = path.to_lowercase();
    let file = path.rsplit(['\\', '/']).next().unwrap_or("").to_string();
    file.strip_suffix(".exe").map(str::to_string).unwrap_or(file)
}

/// The exe a session belongs to, from its instance identifier, which Windows
/// writes as `{device}|\Device\HarddiskVolume3\...\Discord.exe%b{guid}|1%b1234`.
/// None when it isn't in that shape (Windows' own sounds have "#" there).
fn name_in_id(id: &str) -> Option<String> {
    let path = id.split('|').nth(1)?;
    let path = path.split("%b").next()?;
    if !path.to_lowercase().ends_with(".exe") {
        return None;
    }
    Some(exe_name(path)).filter(|n| !n.is_empty())
}

/// The app ("discord") session `id` of process `pid` belongs to. It's kept
/// with the session (`Open`), never by process id: Windows reuses a closed
/// process's id, so going by that could call another app's session "discord"
/// (one of Discord's helper processes closes, a game gets its id) and that
/// app's sound ducked the others.
fn session_name(id: &str, pid: u32) -> String {
    name_in_id(id).unwrap_or_else(|| exe_name(&crate::dock::process_path(pid).unwrap_or_default()))
}

/// A session kept open between looks, with what never changes about it.
struct Open {
    id: String,
    pid: u32,
    name: String,
    control: IAudioSessionControl,
    meter: Option<IAudioMeterInformation>,
    volume: ISimpleAudioVolume,
}

/// The sessions playing through the default output, listed again every
/// `REFRESH` and only read in between.
#[derive(Default)]
struct Sessions {
    enumerator: Option<IMMDeviceEnumerator>,
    open: Vec<Open>,
    listed_at: Option<Instant>,
}

impl Sessions {
    /// Lists the sessions again if it's time to. When that fails (no output
    /// to list), there are none until the next try.
    fn refresh(&mut self) -> Result<()> {
        if self.listed_at.is_some_and(|t| t.elapsed() < REFRESH) {
            return Ok(());
        }
        self.listed_at = Some(Instant::now());
        let old = std::mem::take(&mut self.open);
        self.open = self.list(old)?;
        Ok(())
    }

    /// The default output's sessions now, keeping the ones already in `old`.
    fn list(&mut self, mut old: Vec<Open>) -> Result<Vec<Open>> {
        unsafe {
            let enumerator = match &self.enumerator {
                Some(e) => e.clone(),
                None => self.enumerator.insert(CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?).clone(),
            };
            let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?;
            let manager: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None)?;
            let list = manager.GetSessionEnumerator()?;
            let mut out = Vec::new();
            for i in 0..list.GetCount()? {
                let Ok(control) = list.GetSession(i) else { continue };
                let Ok(control2) = control.cast::<IAudioSessionControl2>() else { continue };
                if control.GetState().is_ok_and(|s| s == AudioSessionStateExpired) {
                    continue;
                }
                let id = control2.GetSessionInstanceIdentifier().map(|p| take(p)).unwrap_or_default();
                if let Some(k) = old.iter().position(|o| !id.is_empty() && o.id == id) {
                    out.push(old.swap_remove(k));
                    continue;
                }
                // Windows' own sounds (process 0) are left alone.
                let pid = control2.GetProcessId().unwrap_or(0);
                if pid == 0 {
                    continue;
                }
                let Ok(volume) = control.cast::<ISimpleAudioVolume>() else { continue };
                let name = session_name(&id, pid);
                out.push(Open { id, pid, name, meter: control.cast().ok(), control, volume });
            }
            Ok(out)
        }
    }

    /// Reads the sessions of the apps `want` picks by name.
    fn read(&mut self, want: impl Fn(&str) -> bool) -> Result<Vec<Sess>> {
        self.refresh()?;
        let mut out = Vec::new();
        for o in self.open.iter().filter(|o| want(&o.name)) {
            let state = unsafe { o.control.GetState() }.unwrap_or(AudioSessionStateInactive);
            if state == AudioSessionStateExpired {
                continue;
            }
            let active = state == AudioSessionStateActive;
            // Only a playing session has a level.
            let meter = o.meter.as_ref().filter(|_| active);
            let peak = meter.and_then(|m| unsafe { m.GetPeakValue() }.ok()).unwrap_or(0.0);
            out.push(Sess { id: o.id.clone(), pid: o.pid, name: o.name.clone(), active, peak, volume: o.volume.clone() });
        }
        Ok(out)
    }

    /// Whether one of the `trigger` apps has something playing, silence included.
    fn playing(&mut self, trigger: &[String]) -> Result<bool> {
        self.refresh()?;
        let mut mine = self.open.iter().filter(|o| listed(&o.name, trigger));
        Ok(mine.any(|o| unsafe { o.control.GetState() }.is_ok_and(|s| s == AudioSessionStateActive)))
    }
}

/// Every session's recent levels (newest last), to tell whether the trigger's
/// sound is only another app's played back (`echo_of`). The ducker and
/// Settings' live meter each keep one.
#[derive(Default)]
struct Echoes {
    history: HashMap<String, std::collections::VecDeque<f32>>,
}

impl Echoes {
    /// Takes one look's readings of every session.
    fn look(&mut self, list: &[Sess]) {
        for s in list {
            let h = self.history.entry(s.id.clone()).or_default();
            h.push_back(if s.active { db(s.peak) } else { SILENT });
            while h.len() > ECHO_LOOKS + ECHO_LAG {
                h.pop_front();
            }
        }
        self.history.retain(|id, _| list.iter().any(|s| s.id == *id));
    }

    /// Which other app trigger session `t`'s recent sound only copies, and how closely.
    fn of(&self, t: &Sess, list: &[Sess], trigger: &[String]) -> Option<(String, f32)> {
        let recent = |id: &str| self.history.get(id).map(|h| h.iter().copied().collect::<Vec<f32>>());
        let mine = recent(&t.id)?;
        // Cascade's own sessions (Clips recording an app) copy whatever
        // they record, the trigger included, so they're never compared.
        let others: Vec<(&str, Vec<f32>)> = list
            .iter()
            .filter(|s| s.active && !listed(&s.name, trigger) && s.name != "cascade")
            .filter_map(|s| Some((s.name.as_str(), recent(&s.id)?)))
            .collect();
        echo_of(&mine, others.iter().map(|(n, h)| (*n, h.as_slice()))).map(|(name, r)| (name.to_string(), r))
    }

    fn clear(&mut self) {
        self.history.clear();
    }
}

/// One look at the sessions: decides whether the others should be down, moves
/// them a step towards it and applies that.
fn tick(st: &mut State, p: &Params, dt: Duration, sessions: &mut Sessions) -> Result<()> {
    if st.idle() {
        if !sessions.playing(&p.trigger)? {
            return Ok(());
        }
        // The levels from before the wait say nothing about now.
        st.echoes.clear();
    }
    let list = sessions.read(|_| true)?;
    let now = Instant::now();
    let loudest = list.iter().filter(|s| s.active && listed(&s.name, &p.trigger)).max_by(|a, b| a.peak.total_cmp(&b.peak));
    let level = loudest.map_or(SILENT, |s| db(s.peak));
    st.quiet = if loudest.is_some() { 0 } else { st.quiet.saturating_add(1) };

    st.echoes.look(&list);
    let echo = loudest.filter(|_| level > db(p.loud)).and_then(|t| st.echoes.of(t, &list, &p.trigger));
    if let Some((app, r)) = &echo {
        if st.echo_logged.is_none_or(|t| now.duration_since(t) >= LOG_EVERY) {
            crate::config::log(&format!(
                "ducker: not counting {}'s sound, it follows {app}'s (r = {r:.2}): {app} played back through it",
                loudest.map_or("", |s| s.name.as_str())
            ));
            st.echo_logged = Some(now);
        }
    }

    if st.sound.feed(level, db(p.loud), p.attack, echo.is_some()) {
        // Only sound that lasts holds the others down: a stray blip during
        // the release doesn't start it over.
        st.last_loud = Some(now);
        if !st.on {
            st.on = true;
            st.unlogged += 1;
            if let Some(s) = loudest.filter(|_| st.logged.is_none_or(|t| now.duration_since(t) >= LOG_EVERY)) {
                let more = match st.unlogged - 1 {
                    0 => String::new(),
                    n => format!(", {n} more time(s) since the last note"),
                };
                crate::config::log(&format!(
                    "ducker: ducking for {} (process {}, {level:.0} dB, background {:.0} dB{more})",
                    s.name,
                    s.pid,
                    st.sound.background(level)
                ));
                st.logged = Some(now);
                st.unlogged = 0;
            }
        }
    } else if st.on && st.last_loud.is_none_or(|t| now.duration_since(t) >= p.release) {
        st.on = false;
    }
    let step = dt.as_secs_f32() / FADE.as_secs_f32();
    st.amount = if st.on { (st.amount + step).min(1.0) } else { (st.amount - step).max(0.0) };
    if st.amount <= 0.0 && st.saved.is_empty() {
        return Ok(());
    }

    // What a turned-down app plays at, as a share of its normal volume.
    let factor = 1.0 - st.amount * (1.0 - p.level.clamp(0.0, 1.0));
    let mut seen = HashSet::new();
    for s in &list {
        let target = !listed(&s.name, &p.trigger) && (p.targets.is_empty() || listed(&s.name, &p.targets));
        if !target || s.id.is_empty() {
            continue;
        }
        seen.insert(s.id.clone());
        let now_vol = unsafe { s.volume.GetMasterVolume() }.unwrap_or(1.0);
        match st.saved.get_mut(&s.id) {
            Some(saved) => {
                if (now_vol - saved.set).abs() > MOVED {
                    // Someone moved it: that's its normal now.
                    saved.normal = (now_vol / factor.max(0.05)).clamp(0.0, 1.0);
                }
                saved.set = (saved.normal * factor).clamp(0.0, 1.0);
                unsafe {
                    let _ = saved.volume.SetMasterVolume(saved.set, std::ptr::null());
                }
            }
            None if st.amount > 0.0 => {
                let set = (now_vol * factor).clamp(0.0, 1.0);
                unsafe {
                    let _ = s.volume.SetMasterVolume(set, std::ptr::null());
                }
                st.saved.insert(s.id.clone(), Saved { volume: s.volume.clone(), normal: now_vol, set });
            }
            None => {}
        }
    }
    // Apps that closed while down have nothing to put back.
    st.saved.retain(|id, _| seen.contains(id));
    if st.amount <= 0.0 {
        st.restore();
    }
    Ok(())
}

fn run(stop: Arc<AtomicBool>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let mut st = State::default();
    let mut sessions = Sessions::default();
    let mut last = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        // Not a sleep, so turning the ducker off doesn't have to wait for it.
        std::thread::park_timeout(if st.idle() { IDLE } else { TICK });
        let now = Instant::now();
        let dt = now.duration_since(last);
        last = now;
        let params = PARAMS.lock().unwrap_or_else(|e| e.into_inner()).clone();
        match params {
            Some(p) => {
                if tick(&mut st, &p, dt, &mut sessions).is_err() {
                    // The output went away (a device change): start over on the next one.
                    st.saved.clear();
                    st.amount = 0.0;
                    st.on = false;
                    st.sound.clear();
                }
            }
            None => st.restore(),
        }
    }
    st.restore();
    // Let go of the sessions before COM is.
    drop(sessions);
    unsafe {
        CoUninitialize();
    }
}

// ---------------------------------------------------------------- meter --

/// A look at how loud the trigger apps are, for Settings' live meter beside
/// "Counts as sound above". It reads the same session meters the ducker
/// does (`Sessions`), so the bar and the cutoff are on the same scale, and
/// like the ducker it leaves out sound that only copies another app's (your
/// music played back through Discord), so the bar shows what the ducker hears.
#[derive(Default)]
pub struct Meter {
    sessions: Sessions,
    echoes: Echoes,
}

impl Meter {
    /// The loudest peak (0 to 1, linear) among the active sessions of the
    /// `trigger` apps, as the ducker would count it; 0 when they're quiet,
    /// not playing or only echoing another app, None when no app is chosen
    /// or the output can't be read. Called on the UI thread, where COM is
    /// already set up.
    pub fn peak(&mut self, trigger: &[String]) -> Option<f32> {
        if trigger.is_empty() {
            return None;
        }
        let list = self.sessions.read(|_| true).ok()?;
        self.echoes.look(&list);
        let mine = list.iter().filter(|s| s.active && listed(&s.name, trigger));
        let loudest = mine.max_by(|a, b| a.peak.total_cmp(&b.peak));
        Some(match loudest {
            Some(t) if self.echoes.of(t, &list, trigger).is_none() => t.peak,
            _ => 0.0,
        })
    }
}

// -------------------------------------------------------------- picking --

/// The apps with an audio session now (playing, or ready to: Discord in a
/// call), as (process name, what to call it), by name.
pub fn audio_apps() -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    // Called on the UI thread, where COM is already set up.
    unsafe {
        let mut go = || -> Result<()> {
            let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let devices = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
            for d in 0..devices.GetCount()? {
                let Ok(device) = devices.Item(d) else { continue };
                let Ok(manager) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { continue };
                let Ok(sessions) = manager.GetSessionEnumerator() else { continue };
                for i in 0..sessions.GetCount()? {
                    let Ok(session) = sessions.GetSession(i) else { continue };
                    let Ok(s2) = session.cast::<IAudioSessionControl2>() else { continue };
                    let pid = s2.GetProcessId().unwrap_or(0);
                    if pid == 0 {
                        continue;
                    }
                    let Some(path) = crate::dock::process_path(pid) else { continue };
                    let file = path.rsplit(['\\', '/']).next().unwrap_or(&path).to_lowercase();
                    let name = file.strip_suffix(".exe").unwrap_or(&file).to_string();
                    if name.is_empty() || out.iter().any(|(n, _)| *n == name) {
                        continue;
                    }
                    let shown = crate::icons::exe_description(&path).unwrap_or_else(|| name.clone());
                    out.push((name, shown));
                }
            }
            Ok(())
        };
        let _ = go();
    }
    out.sort_by_key(|(_, shown)| shown.to_lowercase());
    out
}

/// The apps in a list setting (`ducker_trigger`, `ducker_targets`), joined back.
fn join(list: &[String]) -> String {
    list.join(", ")
}

/// Settings > General: picks the apps for `key` (`ducker_trigger` or
/// `ducker_targets`) from the ones with sound, a tick on each chosen one.
/// The list stays up so several can be ticked; Done or a click elsewhere
/// closes it.
pub fn pick_apps(owner: windows::Win32::Foundation::HWND, key: &str) {
    use crate::menu::{Entry, Item};
    let targets = key == "ducker_targets";
    let apps = audio_apps();
    let mut chosen = parse_list(&crate::config::Config::load().get(key));
    const DONE: usize = 1;
    const EVERY: usize = 2;
    loop {
        let mut entries = Vec::new();
        if targets {
            entries.push(crate::menu::check(EVERY, "Every other app", chosen.is_empty()));
            entries.push(Entry::Separator);
        }
        entries.push(Entry::Header("Apps with sound".into()));
        let mut names: Vec<(String, String)> = apps.clone();
        // Chosen apps that aren't making sound now stay on the list.
        for c in &chosen {
            if !names.iter().any(|(n, _)| n == c) {
                names.push((c.clone(), c.clone()));
            }
        }
        if names.is_empty() {
            entries.push(Entry::Item(Item { id: 0, text: "No app has sound right now".into(), ..Default::default() }));
        }
        for (i, (name, shown)) in names.iter().enumerate() {
            entries.push(Entry::Item(Item {
                id: 10 + i,
                text: shown.clone(),
                hint: if shown.to_lowercase() == *name { String::new() } else { name.clone() },
                checked: chosen.contains(name),
                enabled: true,
                ..Default::default()
            }));
        }
        entries.push(Entry::Separator);
        entries.push(crate::menu::check(DONE, "Done", false));
        let picked = crate::menu::show(owner, entries, crate::menu::Place::Cursor);
        match picked {
            0 | DONE => break,
            EVERY => {
                chosen.clear();
                crate::config::Config::set(key, "");
                break;
            }
            n => {
                let Some((name, _)) = names.get(n - 10) else { break };
                match chosen.iter().position(|c| c == name) {
                    Some(at) => {
                        chosen.remove(at);
                    }
                    None => chosen.push(name.clone()),
                }
                crate::config::Config::set(key, &join(&chosen));
            }
        }
    }
    crate::msg::post(crate::msg::RELOAD, 0, 0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_are_lower_case_names_without_exe() {
        assert_eq!(parse_list("Discord, Spotify.exe ; \"Chrome\" ,,"), vec!["discord", "spotify", "chrome"]);
        assert!(parse_list("  ").is_empty());
    }

    #[test]
    fn a_name_matches_whole_or_inside() {
        let list = parse_list("discord, game");
        assert!(listed("discord", &list) && listed("discordptb", &list) && listed("mygame", &list));
        assert!(!listed("spotify", &list));
    }

    #[test]
    fn the_app_is_read_from_the_session() {
        let id = r"{0.0.0.00000000}.{6a0e2b5c-1f3d-4c8e-9a1b-2c3d4e5f6a7b}|\Device\HarddiskVolume3\Users\me\AppData\Local\Discord\app-1.0.9175\Discord.exe%b{00000000-0000-0000-0000-000000000000}|1%b18244";
        assert_eq!(name_in_id(id).as_deref(), Some("discord"));
        let opera = r"{0.0.0.00000000}.{guid}|\Device\HarddiskVolume3\Program Files\Opera GX\opera.exe%b{00000000-0000-0000-0000-000000000000}|1%b912";
        assert_eq!(name_in_id(opera).as_deref(), Some("opera"));
        assert_eq!(name_in_id(r"{0.0.0.00000000}.{guid}|#%b{a45c254e-df1c-4efd-8020-67d146a850e0}|1%b#"), None);
        assert_eq!(name_in_id(""), None);
    }

    /// Readings for `d` with the threshold at -22 dB; what it said for each.
    fn hear(d: &mut Detector, levels: &[f32]) -> Vec<bool> {
        levels.iter().map(|&l| d.feed(l, -22.0, SHORT, false)).collect()
    }

    /// The shortest sound setting, so these tests look at loudness alone.
    const SHORT: Duration = Duration::from_millis(240);

    #[test]
    fn stray_blips_are_not_sound() {
        let mut d = Detector::default();
        // A spike now and then over silence never counts.
        let blips = [-15.0, SILENT, SILENT, -15.0, SILENT, SILENT, SILENT, -15.0, SILENT, SILENT, -15.0, SILENT];
        assert!(hear(&mut d, &blips).iter().all(|&h| !h));
        // Talking (loud most of the time, short gaps between words) does.
        let mut d = Detector::default();
        hear(&mut d, &[SILENT; 5]);
        let heard = hear(&mut d, &[-12.0, -10.0, -30.0, -9.0, -14.0, -45.0, -11.0]);
        assert_eq!(heard, [false, false, false, true, true, false, true]);
        // And it stops counting once it's mostly quiet again.
        assert!(!d.feed(SILENT, -22.0, SHORT, false));
    }

    #[test]
    fn a_steady_hiss_over_the_threshold_is_not_sound() {
        // As in the log of 2026-12-23: Discord sat at about -20 dB with the
        // threshold at -22, so the others went down every couple of seconds.
        let mut d = Detector::default();
        let hiss: Vec<f32> = (0..200).map(|i| -21.0 + [0.0, 3.0, -2.0, 6.0, 1.0, -3.0, 4.0][i % 7]).collect();
        assert!(hear(&mut d, &hiss).iter().all(|&h| !h));
        // Someone talking over it still counts.
        let talk: Vec<f32> = (0..20).map(|i| if i % 4 == 3 { -22.0 } else { -6.0 }).collect();
        assert!(hear(&mut d, &talk).iter().filter(|&&h| h).count() >= 15);
    }

    #[test]
    fn short_sounds_on_an_open_mic_are_let_go() {
        // From a measurement on 2026-12-26, in a call: an open mic's hiss at
        // about -33 dB with bursts up to -15 dB for under a second (a word, a
        // laugh, a click), threshold -22. With the default second, none count.
        let second = Duration::from_millis(1000);
        let hiss = [-33.0, -32.6, -31.6, -34.2, -30.5, -33.3, -32.5, -29.1, -33.1, -32.1];
        let burst = [-15.4, -14.8, -17.6, -17.7, -18.0, -22.6, -20.5, -19.4];
        let mut d = Detector::default();
        let mut heard = false;
        for _ in 0..3 {
            for l in hiss.iter().chain(&burst).chain(&hiss) {
                heard |= d.feed(*l, -22.0, second, false);
            }
        }
        assert!(!heard);
        // A friend talking for a couple of seconds (short dips between words) does.
        let talk: Vec<f32> = (0..30).map(|i| if i % 5 == 4 { -30.0 } else { -12.0 }).collect();
        assert!(talk.iter().any(|&l| d.feed(l, -22.0, second, false)));
    }

    #[test]
    fn it_only_rests_once_the_trigger_has_long_stopped() {
        let mut st = State { quiet: BACKGROUND - 1, ..State::default() };
        assert!(!st.idle());
        st.quiet = BACKGROUND;
        assert!(st.idle());
        // Never while something is down or still fading back up.
        st.amount = 0.2;
        assert!(!st.idle());
        st.amount = 0.0;
        st.on = true;
        assert!(!st.idle());
        // By then the detector holds only silence, so a longer wait between
        // looks changes nothing about what it hears next.
        let mut d = Detector::default();
        hear(&mut d, &[-12.0; 5]);
        hear(&mut d, &[SILENT; BACKGROUND]);
        assert!(d.levels.iter().all(|&l| l == SILENT));
        assert_eq!(d.recent & ((1 << looks(Duration::from_secs(1)).1) - 1), 0);
    }

    #[test]
    fn the_window_fits_the_setting() {
        assert_eq!(looks(Duration::from_millis(1000)), (13, 19));
        assert_eq!(looks(Duration::from_millis(100)), (2, 3));
        assert_eq!(looks(Duration::from_secs(60)), (42, 63));
    }

    /// Measured on 2026-12-26 with music in Opera: Discord's session played
    /// it back about 9 dB lower and a look later (watching one's own stream).
    const OPERA: [f32; 25] = [
        -32.5, -33.3, -28.0, -28.1, -30.6, -30.3, -31.8, -33.8, -34.2, -32.1, -33.6, -36.9, -30.7, -29.7, -29.2, -30.9, -32.9,
        -33.5, -32.7, -33.1, -34.7, -36.0, -33.6, -27.5, -27.8,
    ];
    const DISCORD: [f32; 25] = [
        -40.4, -41.9, -39.8, -37.0, -38.6, -40.4, -41.7, -41.2, -42.7, -41.0, -41.1, -44.8, -45.9, -38.4, -37.7, -40.5, -39.7,
        -40.9, -42.0, -41.5, -42.6, -44.4, -43.0, -39.7, -36.5,
    ];

    #[test]
    fn an_app_played_back_through_discord_is_an_echo() {
        let found = echo_of(&DISCORD, [("opera", &OPERA[..])].into_iter());
        assert_eq!(found.map(|(n, _)| n), Some("opera"));
    }

    #[test]
    fn a_friend_talking_over_music_is_not_an_echo() {
        // Speech: loud words with gaps, nothing like the music's shape.
        let talk: Vec<f32> = (0..25).map(|i| if i % 6 < 4 { -12.0 - (i % 3) as f32 * 2.0 } else { -50.0 }).collect();
        assert_eq!(echo_of(&talk, [("opera", &OPERA[..])].into_iter()), None);
        // Silence or a flat hum can't be compared, so it's never called an echo.
        assert_eq!(echo_of(&[-40.0; 25], [("opera", &OPERA[..])].into_iter()), None);
    }

    #[test]
    fn follows_finds_the_lag() {
        let b: Vec<f32> = (0..29).map(|i| ((i * 7) % 11) as f32 * -3.0).collect();
        let a: Vec<f32> = b[..27].iter().map(|v| v - 9.0).collect();
        // a is b two looks late.
        assert!(follows(&a, &b, 2).unwrap() > 0.99);
        assert!(follows(&a, &b, 0).unwrap() < 0.5);
    }
}
