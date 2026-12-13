//! Game clips' settings: the `clips` and `clips_*` lines of the config file.
//! They're kept together here so the feature can move out into a package of
//! its own later without touching the rest of `config`.

#[derive(Clone, PartialEq, Debug)]
pub struct Settings {
    /// `clips`: the feature itself. Off, nothing of it runs.
    pub on: bool,
    /// `clips_key`: saves the last `seconds` as a clip ("Alt+F10").
    pub key: String,
    /// `clips_seconds`: how much the replay buffer keeps.
    pub seconds: u32,
    /// `clips_ram_mb`: the most memory the buffer may hold (video and sound).
    pub ram_mb: u32,
    /// `clips_quality`: small, balanced or high.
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
            key: "Alt+F10".into(),
            seconds: 60,
            ram_mb: 1024,
            quality: "balanced".into(),
            codec: "hevc".into(),
            fps: 60,
            resolution: "game".into(),
            audio: "all".into(),
            include: String::new(),
            exclude: String::new(),
            mic: false,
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
            "clips_key" => self.key = v.to_string(),
            "clips_seconds" => self.seconds = num(15.0, 300.0).unwrap_or(self.seconds),
            "clips_ram_mb" => self.ram_mb = num(128.0, 8192.0).unwrap_or(self.ram_mb),
            "clips_quality" => self.quality = one_of(&["small", "balanced", "high"]).unwrap_or(self.quality.clone()),
            "clips_codec" => self.codec = one_of(&["hevc", "h264", "av1"]).unwrap_or(self.codec.clone()),
            "clips_fps" => self.fps = num(24.0, 144.0).unwrap_or(self.fps),
            "clips_resolution" => {
                self.resolution = one_of(&["game", "1440", "1080", "720"]).unwrap_or(self.resolution.clone())
            }
            "clips_audio" => self.audio = one_of(&["all", "game_mic", "picked"]).unwrap_or(self.audio.clone()),
            "clips_audio_include" => self.include = v.to_string(),
            "clips_audio_exclude" => self.exclude = v.to_string(),
            "clips_mic" => self.mic = parse_bool(v).unwrap_or(self.mic),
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
            "clips_key" => self.key.clone(),
            "clips_seconds" => self.seconds.to_string(),
            "clips_ram_mb" => self.ram_mb.to_string(),
            "clips_quality" => self.quality.clone(),
            "clips_codec" => self.codec.clone(),
            "clips_fps" => self.fps.to_string(),
            "clips_resolution" => self.resolution.clone(),
            "clips_audio" => self.audio.clone(),
            "clips_audio_include" => self.include.clone(),
            "clips_audio_exclude" => self.exclude.clone(),
            "clips_mic" => self.mic.to_string(),
            "clips_launchers" => self.launchers.to_string(),
            "clips_games" => self.games.clone(),
            "clips_blocked" => self.blocked.clone(),
            "clips_folder" => self.folder.clone(),
            "clips_popups" => self.popups.clone(),
            "clips_cursor" => self.cursor.to_string(),
            _ => String::new(),
        }
    }

    /// Where clips are saved, made if it isn't there.
    pub fn folder(&self) -> std::path::PathBuf {
        let dir = if self.folder.trim().is_empty() {
            videos().join("Cascade Clips")
        } else {
            std::path::PathBuf::from(self.folder.trim())
        };
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    /// The video bitrate for a picture this size, in bits a second.
    pub fn bitrate(&self, w: u32, h: u32, codec: &str) -> u32 {
        let per_pixel = match self.quality.as_str() {
            "small" => 0.10,
            "high" => 0.40,
            _ => 0.24,
        };
        // HEVC and AV1 look as good with less.
        let codec_k = if codec == "h264" { 1.0 } else { 0.7 };
        let bps = w as f64 * h as f64 * self.fps as f64 * per_pixel * codec_k;
        bps.clamp(4_000_000.0, 150_000_000.0) as u32
    }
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
}
