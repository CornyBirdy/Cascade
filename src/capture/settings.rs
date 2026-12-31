//! Game clips' settings: the `clips` and `clips_*` lines of the config file.
//! They're kept together here so the feature can move out into a package of
//! its own later without touching the rest of `config`.

#[derive(Clone, PartialEq, Debug)]
pub struct Settings {
    /// `clips`: the Clips package's own switch (Settings > Cascade >
    /// Packages). Off, it's as good as uninstalled: nothing of it runs.
    pub on: bool,
    /// `clips_capture`: clipping, a feature inside the package (on by
    /// default). Off, nothing records (no helper, no clip keys) but Clips,
    /// the clips already saved and the screenshot key stay.
    pub capture: bool,
    /// `clips_mode`: background (the last `seconds` always kept, ready to
    /// save) or manual (only what `record_key` records).
    pub mode: String,
    /// `clips_key`: saves the last `seconds` as a clip ("Alt+F10").
    pub key: String,
    /// `clips_record_key`: starts a recording, and stops it when pressed again.
    pub record_key: String,
    /// `clips_mark_key`: adds a bookmark to the timeline (shown in Clips).
    pub mark_key: String,
    /// `clips_this_key`: records the window in front from now on, game or
    /// not, and adds it to `games` so it's found next time.
    pub this_key: String,
    /// `clips_shot_key`: saves a screenshot of the game (or, with nothing
    /// recording, of the window in front) in the clips folder's Screenshots.
    pub shot_key: String,
    /// `clips_two_games`: with a second game open, front (record the one in
    /// front) or first (stay on the one already recording).
    pub two_games: String,
    /// `clips_shot_copy`: each screenshot also goes on the clipboard.
    pub shot_copy: bool,
    /// `clips_export_mb`: the size limit Clips' Share > Export last used, in
    /// MB (0: none). Remembered there, not set in Clips' settings.
    pub export_mb: u32,
    /// `clips_show`: what Clips' gallery shows: both, clips or screenshots.
    /// Remembered there, not set in Clips' settings.
    pub show: String,
    /// `clips_group`: what they're grouped by there: none, game or time.
    pub group: String,
    /// `clips_sort`: their order there: newest, oldest, name or largest.
    pub sort: String,
    /// `clips_eye`: the eye shown of a VR screenshot that has both: right or left.
    pub eye: String,
    /// `clips_highlights_shown`: highlights are shown on the timeline (the
    /// button beside the bookmarks). Remembered there, not set in Clips' settings.
    pub highlights_shown: bool,
    /// `clips_size`: how big the gallery's cards are: small, medium, large or huge.
    pub size: String,
    /// `clips_export_copy`: an export goes on the clipboard once it's made.
    pub export_copy: bool,
    /// `clips_target`: what's recorded: games (the ones found and `games`),
    /// fullscreen (those, and any app filling its screen) or everything (the
    /// whole main screen, all the time, the desktop included).
    pub target: String,
    /// `clips_seconds`: how much the replay buffer keeps.
    pub seconds: u32,
    /// `clips_timeline`: in the background, the whole session is also kept
    /// on disk (as Steam's background recording), to go back to in Clips.
    pub timeline: bool,
    /// `clips_timeline_seconds`: how far back the timeline goes. It's kept
    /// whatever it takes on disk (only a nearly full drive cuts it short);
    /// an old config's `clips_timeline_gb` is no longer read.
    pub timeline_seconds: u32,
    /// `clips_highlights`: what the game says happened (kills, rounds won) is
    /// marked on the timeline, for games that tell (see `capture::highlights`).
    pub highlights: bool,
    /// `clips_ram_mb`: the most memory the buffer may hold (video and sound),
    /// when `limits` is manual.
    pub ram_mb: u32,
    /// `clips_limits`: auto (the memory sized from the clip length and the
    /// quality, see `ram_cap_mb`) or manual (`ram_mb` as set).
    pub limits: String,
    /// `clips_preset`: low, balanced, high or ultra set the picture by
    /// themselves; custom uses `quality`, `fps` and `resolution` (Advanced).
    pub preset: String,
    /// `clips_quality`: small, balanced, high or ultra (the bitrate).
    pub quality: String,
    /// `clips_codec`: hevc, h264 or av1 (the next one down if the card has no encoder for it).
    pub codec: String,
    /// `clips_fps`: 30, 60 or 120.
    pub fps: u32,
    /// `clips_resolution`: game (its own size), 1440, 1080 or 720 (lines, at most).
    pub resolution: String,
    /// `clips_audio`: all (every app its own track), game_mic, or picked (only `include`).
    pub audio: String,
    /// `clips_audio_include` / `clips_audio_exclude`: app names or exe names, comma-separated.
    pub include: String,
    pub exclude: String,
    /// `clips_mic`: the microphone as a track of its own.
    pub mic: bool,
    /// `clips_mic_device`: which microphone, by its Windows endpoint id
    /// (empty: whichever is the default; one that's gone falls back to it).
    pub mic_device: String,
    /// `clips_mic_gain`: the microphone's loudness in the clip, in percent (100: as it is).
    pub mic_gain: u32,
    /// `clips_cues`: short sounds for what clips do (saved, recording
    /// started or stopped, bookmark, problem). Played by Cascade, not recorded.
    pub cues: bool,
    /// `clips_cue_volume`: how loud they are, 0 to 100.
    pub cue_volume: u32,
    /// `clips_launchers`: games installed by Steam, Epic and the like count as games.
    pub launchers: bool,
    /// `clips_games`: more programs to treat as games (exe names, comma-separated).
    pub games: String,
    /// `clips_blocked`: programs never to record.
    pub blocked: String,
    /// `clips_folder`: where clips go (empty: Videos\Cascade Clips).
    pub folder: String,
    /// `clips_popups`: all, clips (clips and problems only) or none.
    pub popups: String,
    /// `clips_cursor`: draw the pointer into the video.
    pub cursor: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            on: false,
            capture: true,
            mode: "background".into(),
            key: "Alt+F10".into(),
            record_key: "Alt+F9".into(),
            mark_key: "Alt+F11".into(),
            this_key: "Alt+F12".into(),
            shot_key: "Alt+F8".into(),
            shot_copy: true,
            export_mb: 10,
            show: "both".into(),
            group: "none".into(),
            sort: "newest".into(),
            eye: "right".into(),
            highlights_shown: true,
            size: "medium".into(),
            export_copy: true,
            target: "games".into(),
            two_games: "front".into(),
            seconds: 60,
            timeline: true,
            timeline_seconds: 3600,
            highlights: false,
            ram_mb: 1024,
            limits: "auto".into(),
            preset: "balanced".into(),
            quality: "balanced".into(),
            codec: "hevc".into(),
            fps: 60,
            resolution: "game".into(),
            audio: "all".into(),
            include: String::new(),
            exclude: String::new(),
            mic: false,
            mic_device: String::new(),
            mic_gain: 100,
            cues: true,
            cue_volume: 60,
            launchers: true,
            games: String::new(),
            blocked: String::new(),
            folder: String::new(),
            popups: "all".into(),
            cursor: false,
        }
    }
}


fn parse_bool(v: &str) -> Option<bool> {
    match v.to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" | "1" => Some(true),
        "false" | "no" | "off" | "0" => Some(false),
        _ => None,
    }
}

impl Settings {
    /// Reads one config line's value.
    pub fn set(&mut self, key: &str, v: &str) {
        let n = v.parse::<f32>().ok();
        let num = |lo: f32, hi: f32| n.map(|n| n.clamp(lo, hi) as u32);
        let one_of = |opts: &[&str]| opts.contains(&v).then(|| v.to_string());
        match key {
            "clips" => self.on = parse_bool(v).unwrap_or(self.on),
            "clips_capture" => self.capture = parse_bool(v).unwrap_or(self.capture),
            "clips_mode" => self.mode = one_of(&["background", "manual"]).unwrap_or(self.mode.clone()),
            "clips_key" => self.key = v.to_string(),
            "clips_record_key" => self.record_key = v.to_string(),
            "clips_mark_key" => self.mark_key = v.to_string(),
            "clips_this_key" => self.this_key = v.to_string(),
            "clips_shot_key" => self.shot_key = v.to_string(),
            "clips_shot_copy" => self.shot_copy = parse_bool(v).unwrap_or(self.shot_copy),
            "clips_export_mb" => {
                self.export_mb = n.map(|n| if n < 1.0 { 0 } else { (n as u32).clamp(MIN_EXPORT_MB, MAX_EXPORT_MB) }).unwrap_or(self.export_mb)
            }
            "clips_group" => self.group = one_of(&["none", "game", "time"]).unwrap_or(self.group.clone()),
            "clips_sort" => self.sort = one_of(&["newest", "oldest", "name", "largest"]).unwrap_or(self.sort.clone()),
            "clips_eye" => self.eye = one_of(&["right", "left"]).unwrap_or(self.eye.clone()),
            "clips_size" => self.size = one_of(&["small", "medium", "large", "huge"]).unwrap_or(self.size.clone()),
            "clips_show" => self.show = one_of(&["both", "clips", "screenshots"]).unwrap_or(self.show.clone()),
            "clips_highlights_shown" => self.highlights_shown = parse_bool(v).unwrap_or(self.highlights_shown),
            "clips_export_copy" => self.export_copy = parse_bool(v).unwrap_or(self.export_copy),
            "clips_target" => {
                self.target = one_of(&["games", "fullscreen", "everything"]).unwrap_or(self.target.clone())
            }
            "clips_two_games" => self.two_games = one_of(&["front", "first"]).unwrap_or(self.two_games.clone()),
            "clips_seconds" => self.seconds = num(MIN_SECONDS as f32, MAX_SECONDS as f32).unwrap_or(self.seconds),
            "clips_ram_mb" => self.ram_mb = num(128.0, MAX_RAM_MB as f32).unwrap_or(self.ram_mb),
            "clips_limits" => self.limits = one_of(&["auto", "manual"]).unwrap_or(self.limits.clone()),
            "clips_timeline" => self.timeline = parse_bool(v).unwrap_or(self.timeline),
            "clips_timeline_seconds" => {
                self.timeline_seconds =
                    num(MIN_TIMELINE as f32, MAX_TIMELINE as f32).unwrap_or(self.timeline_seconds)
            }
            "clips_highlights" => self.highlights = parse_bool(v).unwrap_or(self.highlights),
            "clips_preset" => {
                self.preset = one_of(&["low", "balanced", "high", "ultra", "custom"]).unwrap_or(self.preset.clone())
            }
            "clips_quality" => {
                self.quality = one_of(&["small", "balanced", "high", "ultra"]).unwrap_or(self.quality.clone())
            }
            "clips_codec" => self.codec = one_of(&["hevc", "h264", "av1"]).unwrap_or(self.codec.clone()),
            "clips_fps" => self.fps = num(24.0, 144.0).unwrap_or(self.fps),
            "clips_resolution" => {
                self.resolution = one_of(&["game", "1440", "1080", "720"]).unwrap_or(self.resolution.clone())
            }
            "clips_audio" => self.audio = one_of(&["all", "game_mic", "picked"]).unwrap_or(self.audio.clone()),
            "clips_audio_include" => self.include = v.to_string(),
            "clips_audio_exclude" => self.exclude = v.to_string(),
            "clips_mic" => self.mic = parse_bool(v).unwrap_or(self.mic),
            "clips_mic_device" => self.mic_device = v.to_string(),
            "clips_mic_gain" => self.mic_gain = num(MIN_GAIN as f32, MAX_GAIN as f32).unwrap_or(self.mic_gain),
            "clips_cues" => self.cues = parse_bool(v).unwrap_or(self.cues),
            "clips_cue_volume" => self.cue_volume = num(0.0, 100.0).unwrap_or(self.cue_volume),
            "clips_launchers" => self.launchers = parse_bool(v).unwrap_or(self.launchers),
            "clips_games" => self.games = v.to_string(),
            "clips_blocked" => self.blocked = v.to_string(),
            "clips_folder" => self.folder = v.to_string(),
            "clips_popups" => self.popups = one_of(&["all", "clips", "none"]).unwrap_or(self.popups.clone()),
            "clips_cursor" => self.cursor = parse_bool(v).unwrap_or(self.cursor),
            _ => {}
        }
    }

    /// One setting's value as text (what Settings shows).
    pub fn get(&self, key: &str) -> String {
        match key {
            "clips" => self.on.to_string(),
            "clips_capture" => self.capture.to_string(),
            "clips_mode" => self.mode.clone(),
            "clips_key" => self.key.clone(),
            "clips_record_key" => self.record_key.clone(),
            "clips_mark_key" => self.mark_key.clone(),
            "clips_this_key" => self.this_key.clone(),
            "clips_shot_key" => self.shot_key.clone(),
            "clips_shot_copy" => self.shot_copy.to_string(),
            "clips_export_mb" => self.export_mb.to_string(),
            "clips_group" => self.group.clone(),
            "clips_sort" => self.sort.clone(),
            "clips_eye" => self.eye.clone(),
            "clips_highlights_shown" => self.highlights_shown.to_string(),
            "clips_show" => self.show.clone(),
            "clips_size" => self.size.clone(),
            "clips_export_copy" => self.export_copy.to_string(),
            "clips_target" => self.target.clone(),
            "clips_two_games" => self.two_games.clone(),
            "clips_seconds" => self.seconds.to_string(),
            "clips_ram_mb" => self.ram_mb.to_string(),
            "clips_limits" => self.limits.clone(),
            "clips_timeline" => self.timeline.to_string(),
            "clips_timeline_seconds" => self.timeline_seconds.to_string(),
            "clips_highlights" => self.highlights.to_string(),
            "clips_preset" => self.preset.clone(),
            "clips_quality" => self.quality.clone(),
            "clips_codec" => self.codec.clone(),
            "clips_fps" => self.fps.to_string(),
            "clips_resolution" => self.resolution.clone(),
            "clips_audio" => self.audio.clone(),
            "clips_audio_include" => self.include.clone(),
            "clips_audio_exclude" => self.exclude.clone(),
            "clips_mic" => self.mic.to_string(),
            "clips_mic_device" => self.mic_device.clone(),
            "clips_mic_gain" => self.mic_gain.to_string(),
            "clips_cues" => self.cues.to_string(),
            "clips_cue_volume" => self.cue_volume.to_string(),
            "clips_launchers" => self.launchers.to_string(),
            "clips_games" => self.games.clone(),
            "clips_blocked" => self.blocked.clone(),
            "clips_folder" => self.folder.clone(),
            "clips_popups" => self.popups.clone(),
            "clips_cursor" => self.cursor.to_string(),
            _ => String::new(),
        }
    }

    /// What the recording uses: a preset's picture filled in over the
    /// Advanced settings (which `custom` keeps as they are).
    pub fn effective(&self) -> Settings {
        let mut s = self.clone();
        let (quality, fps, resolution) = match self.preset.as_str() {
            "low" => ("small", 30, "720"),
            "balanced" => ("balanced", 60, "1080"),
            "high" => ("high", 60, "game"),
            "ultra" => ("ultra", 120, "game"),
            _ => return s,
        };
        s.quality = quality.into();
        s.fps = fps;
        s.resolution = resolution.into();
        s
    }

    /// Whether the replay buffer is kept (background), or only manual recordings.
    /// Games are recorded: the package is on and clipping, inside it, too.
    pub fn clipping(&self) -> bool {
        self.on && self.capture
    }

    pub fn background(&self) -> bool {
        self.mode != "manual"
    }

    /// The shortcuts as (what it does, text), in order.
    pub fn keys(&self) -> [(Action, &str); 5] {
        [
            (Action::Clip, &self.key),
            (Action::Record, &self.record_key),
            (Action::Mark, &self.mark_key),
            (Action::This, &self.this_key),
            (Action::Shot, &self.shot_key),
        ]
    }

    /// Where clips are saved, made if it isn't there.
    pub fn folder(&self) -> std::path::PathBuf {
        let dir = self.folder_path();
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    /// The same, without going to the disk (which may have to spin up first).
    pub fn folder_path(&self) -> std::path::PathBuf {
        if self.folder.trim().is_empty() {
            videos().join("Cascade Clips")
        } else {
            std::path::PathBuf::from(self.folder.trim())
        }
    }

    /// The video bitrate for a picture this size, in bits a second.
    pub fn bitrate(&self, w: u32, h: u32, codec: &str) -> u32 {
        let per_pixel = match self.quality.as_str() {
            "small" => 0.10,
            "high" => 0.40,
            "ultra" => 0.60,
            _ => 0.24,
        };
        // HEVC and AV1 look as good with less.
        let codec_k = if codec == "h264" { 1.0 } else { 0.7 };
        let bps = w as f64 * h as f64 * self.fps as f64 * per_pixel * codec_k;
        bps.clamp(4_000_000.0, 150_000_000.0) as u32
    }
}

/// What the memory buffer takes a second for each sound track: 48 kHz, 16-bit stereo.
const PCM_BYTES: f64 = 48_000.0 * 4.0;
/// What a second of the timeline's sound takes on disk (AAC at 192 kbit/s).
const AAC_BYTES: f64 = 24_000.0;

impl Settings {
    /// The picture as it'll be recorded from a `sw`×`sh` screen: (width,
    /// height, fps, bytes a second of video), for the quality set now.
    pub fn picture(&self, sw: u32, sh: u32) -> (u32, u32, u32, f64) {
        let e = self.effective();
        let (w, h) = crate::capture::helper::out_size(sw, sh, &e.resolution);
        (w, h, e.fps.clamp(24, 144), e.bitrate(w, h, &e.codec) as f64 / 8.0)
    }

    /// How many sound tracks are likely kept at once (the game, the
    /// microphone, and the other apps heard; a guess to size the memory by).
    fn tracks(&self) -> f64 {
        1.0 + if self.mic { 1.0 } else { 0.0 } + if self.audio == "all" { 1.0 } else { 0.0 }
    }

    /// Whether the memory limit follows the clip length by itself.
    pub fn auto_limits(&self) -> bool {
        self.limits != "manual"
    }

    /// About how many bytes `secs` of kept moments take in memory (the picture and the sound).
    pub fn memory_for(&self, secs: f64, sw: u32, sh: u32) -> f64 {
        (self.picture(sw, sh).3 + self.tracks() * PCM_BYTES) * secs
    }

    /// The memory the kept moments may take, in MB: as set, or (automatic)
    /// what the clip length needs at this quality with room to spare (a busy
    /// scene takes more than the average, and every app heard is a track).
    pub fn ram_cap_mb(&self) -> u32 {
        if !self.auto_limits() {
            return self.ram_mb;
        }
        let (sw, sh) = main_screen();
        let mb = self.memory_for(self.seconds as f64, sw, sh) * 1.5 / 1_048_576.0 + 128.0;
        (mb.ceil() as u32).clamp(256, MAX_RAM_MB)
    }

    /// About how many seconds the memory limit keeps (the picture and the sound).
    pub fn memory_holds(&self, sw: u32, sh: u32) -> f64 {
        let per_s = self.picture(sw, sh).3 + self.tracks() * PCM_BYTES;
        self.ram_cap_mb() as f64 * 1024.0 * 1024.0 / per_s
    }

    /// About how many bytes `secs` of timeline take on disk.
    pub fn disk_for(&self, secs: f64, sw: u32, sh: u32) -> f64 {
        (self.picture(sw, sh).3 + AAC_BYTES) * secs
    }
}

/// The main screen's size (what a recording of "the game's own" size is taken as).
pub fn main_screen() -> (u32, u32) {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
    let (w, h) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    if w > 0 && h > 0 {
        (w as u32, h as u32)
    } else {
        (1920, 1080)
    }
}

/// An amount of memory or disk for an estimate: "180 MB", "1.4 GB", "34 GB".
pub fn about_size(bytes: f64) -> String {
    let mb = bytes.max(0.0) / 1_048_576.0;
    if mb < 1000.0 {
        return format!("{} MB", ((mb / 10.0).round() as u32 * 10).max(10));
    }
    let gb = mb / 1024.0;
    if gb < 10.0 {
        format!("{gb:.1} GB")
    } else {
        format!("{} GB", gb.round() as u32)
    }
}

/// A length for an estimate: "45 s", "13 min", "2 h 5 min", "3 days".
pub fn about_len(secs: f64) -> String {
    let secs = secs.max(0.0);
    if secs < 120.0 {
        return format!("{} s", ((secs / 5.0).round() as u32 * 5).max(5));
    }
    if secs < 3600.0 {
        return format!("{} min", (secs / 60.0).round() as u32);
    }
    if secs < 2.0 * 86_400.0 {
        let m = (secs / 300.0).round() as u32 * 5;
        return match (m / 60, m % 60) {
            (h, 0) => format!("{h} h"),
            (h, m) => format!("{h} h {m} min"),
        };
    }
    format!("{} days", (secs / 86_400.0).round() as u32)
}

/// Shortest and longest `clips_seconds` (the replay buffer is kept in
/// memory, so long ones also need `clips_ram_mb`).
pub const MIN_SECONDS: u32 = 5;
pub const MAX_SECONDS: u32 = 1800;
/// The most memory the kept moments may take (`clips_ram_mb`, and automatic limits).
pub const MAX_RAM_MB: u32 = 16384;
/// Quietest and loudest `clips_mic_gain`, in percent.
pub const MIN_GAIN: u32 = 25;
pub const MAX_GAIN: u32 = 400;
/// The smallest and biggest export size limit (`clips_export_mb`), in MB.
pub const MIN_EXPORT_MB: u32 = crate::clipexport::MIN_MB;
pub const MAX_EXPORT_MB: u32 = crate::clipexport::MAX_MB;
/// Shortest and longest `clips_timeline_seconds` (5 minutes to a day).
pub const MIN_TIMELINE: u32 = 300;
pub const MAX_TIMELINE: u32 = 86_400;

/// What a capture shortcut does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    /// Save the last `seconds` as a clip.
    Clip,
    /// Start a recording, or stop the one running.
    Record,
    /// Add a bookmark where the game is now.
    Mark,
    /// Record the window in front, game or not.
    This,
    /// Save a screenshot.
    Shot,
}

/// Seconds as Settings shows them in its box ("45 s", "2 min", "1 min 30 s", "2 h").
pub fn show_secs(secs: u32) -> String {
    if secs >= 3600 && secs.is_multiple_of(60) {
        return match (secs / 3600, (secs / 60) % 60) {
            (h, 0) => format!("{h} h"),
            (h, m) => format!("{h} h {m} min"),
        };
    }
    match (secs / 60, secs % 60) {
        (0, s) => format!("{s} s"),
        (m, 0) => format!("{m} min"),
        (m, s) => format!("{m} min {s} s"),
    }
}

/// What was typed in the clip length box, in seconds: "90", "90 s",
/// "2 min", "2m", "1:30", "1 min 30 s", "1.5 min". A bare number is seconds.
pub fn read_secs(text: &str) -> Option<u32> {
    let t = text.trim().to_ascii_lowercase();
    if t.is_empty() {
        return None;
    }
    if let Some((m, s)) = t.split_once(':') {
        let (m, s) = (m.trim().parse::<f64>().ok()?, s.trim().parse::<f64>().ok()?);
        return Some((m * 60.0 + s).round().max(0.0) as u32);
    }
    // Numbers each followed by its unit (none: seconds).
    let mut total = 0.0f64;
    let mut num = String::new();
    let mut unit = String::new();
    let mut any = false;
    let mut flush = |num: &mut String, unit: &mut String| -> Option<()> {
        if num.is_empty() {
            return if unit.is_empty() { Some(()) } else { None };
        }
        let n = num.parse::<f64>().ok()?;
        let k = match unit.as_str() {
            "" | "s" | "sec" | "secs" | "second" | "seconds" => 1.0,
            "m" | "min" | "mins" | "minute" | "minutes" => 60.0,
            "h" | "hr" | "hour" | "hours" => 3600.0,
            _ => return None,
        };
        total += n * k;
        any = true;
        num.clear();
        unit.clear();
        Some(())
    };
    for c in t.chars() {
        if c.is_ascii_digit() || c == '.' || c == ',' {
            if !unit.is_empty() {
                flush(&mut num, &mut unit)?;
            }
            num.push(if c == ',' { '.' } else { c });
        } else if c.is_ascii_alphabetic() {
            unit.push(c);
        } else if !c.is_whitespace() {
            return None;
        }
    }
    flush(&mut num, &mut unit)?;
    any.then(|| total.round().max(0.0) as u32)
}

/// The user's Videos folder.
pub fn videos() -> std::path::PathBuf {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_Videos, SHGetKnownFolderPath, KF_FLAG_DEFAULT};
    unsafe {
        SHGetKnownFolderPath(&FOLDERID_Videos, KF_FLAG_DEFAULT, None).ok().and_then(|p| {
            let s = p.to_string().ok();
            CoTaskMemFree(Some(p.0 as *const _));
            s
        })
    }
    .map(std::path::PathBuf::from)
    .or_else(|| std::env::var_os("USERPROFILE").map(|u| std::path::PathBuf::from(u).join("Videos")))
    .unwrap_or_else(|| std::path::PathBuf::from("."))
}

/// The names in a comma-separated list, lowercased, without ".exe".
pub fn names(list: &str) -> Vec<String> {
    list.split([',', ';'])
        .map(|s| s.trim().to_ascii_lowercase())
        .map(|s| s.strip_suffix(".exe").map(str::to_string).unwrap_or(s))
        .filter(|s| !s.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_line_reads_back() {
        let mut s = Settings::default();
        for line in crate::config::DEFAULT.lines().filter(|l| l.starts_with("clips")) {
            let (k, v) = line.split_once('=').unwrap();
            let (k, v) = (k.trim(), v.trim());
            s.set(k, v);
            assert_eq!(s.get(k), v, "{k}");
        }
        assert_eq!(s, Settings::default());
    }

    #[test]
    fn lists_and_bitrates() {
        assert_eq!(names("Valorant.exe, cs2 ;; "), vec!["valorant", "cs2"]);
        let s = Settings::default();
        // 1080p60 balanced HEVC: about 21 Mbps; H.264 about 30.
        assert_eq!(s.bitrate(1920, 1080, "h264") / 1_000_000, 29);
        assert!(s.bitrate(1920, 1080, "hevc") < s.bitrate(1920, 1080, "h264"));
    }

    #[test]
    fn spaces_hold_a_length() {
        let s = Settings { limits: "manual".into(), ..Default::default() };
        // Balanced 1080p60 HEVC: about 2.6 MB/s of video, so 1 GB of memory
        // (with two sound tracks at 0.19 MB/s each) holds about 6 minutes.
        let m = s.memory_holds(1920, 1080);
        assert!((300.0..420.0).contains(&m), "{m}");
        // An hour of timeline on disk at the same: about 9 GB.
        let d = s.disk_for(3600.0, 1920, 1080) / (1024.0 * 1024.0 * 1024.0);
        assert!((8.5..10.5).contains(&d), "{d}");
        // A better picture holds less; double the space holds twice as much.
        let hi = Settings { preset: "ultra".into(), limits: "manual".into(), ..Default::default() };
        assert!(hi.memory_holds(2560, 1440) < m);
        let big = Settings { ram_mb: 2048, limits: "manual".into(), ..Default::default() };
        assert!((big.memory_holds(1920, 1080) / m - 2.0).abs() < 0.01);
    }

    #[test]
    fn automatic_memory_fits_the_clip_length() {
        let s = Settings::default();
        let (sw, sh) = main_screen();
        // The memory keeps the whole clip length; set by hand, it's as set.
        assert!(s.memory_holds(sw, sh) >= s.seconds as f64);
        let m = Settings { limits: "manual".into(), ram_mb: 512, ..Default::default() };
        assert_eq!(m.ram_cap_mb(), 512);
        assert_eq!(about_size(180.0 * 1_048_576.0), "180 MB");
        assert_eq!(about_size(1.44 * 1_073_741_824.0), "1.4 GB");
        assert_eq!(about_size(34.2 * 1_073_741_824.0), "34 GB");
    }

    #[test]
    fn lengths_read_plainly() {
        assert_eq!(about_len(3.0), "5 s");
        assert_eq!(about_len(47.0), "45 s");
        assert_eq!(about_len(400.0), "7 min");
        assert_eq!(about_len(7600.0), "2 h 5 min");
        assert_eq!(about_len(7200.0), "2 h");
        assert_eq!(about_len(400_000.0), "5 days");
    }

    #[test]
    fn presets_fill_in_the_picture() {
        let mut s = Settings { preset: "low".into(), ..Default::default() };
        assert_eq!((s.effective().fps, s.effective().resolution.as_str()), (30, "720"));
        s.preset = "custom".into();
        s.fps = 144;
        assert_eq!(s.effective().fps, 144);
    }

    #[test]
    fn reads_typed_lengths() {
        assert_eq!(read_secs("90"), Some(90));
        assert_eq!(read_secs("90 s"), Some(90));
        assert_eq!(read_secs("2 min"), Some(120));
        assert_eq!(read_secs("2m"), Some(120));
        assert_eq!(read_secs("1:30"), Some(90));
        assert_eq!(read_secs("1 min 30 s"), Some(90));
        assert_eq!(read_secs("1.5 min"), Some(90));
        assert_eq!(read_secs("soon"), None);
        assert_eq!(read_secs(""), None);
        assert_eq!(show_secs(45), "45 s");
        assert_eq!(show_secs(120), "2 min");
        assert_eq!(show_secs(90), "1 min 30 s");
        assert_eq!(read_secs(&show_secs(90)), Some(90));
        assert_eq!(show_secs(7200), "2 h");
        assert_eq!(show_secs(5400), "1 h 30 min");
        assert_eq!(read_secs(&show_secs(5400)), Some(5400));
        assert_eq!(read_secs("2h"), Some(7200));
    }
}
