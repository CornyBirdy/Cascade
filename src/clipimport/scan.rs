//! Finding clips other apps saved (see `clipimport`): Steam's game recording
//! and Medal, or any folder of videos. Plain Rust over files (no Windows
//! calls), so it's tested on its own.
//!
//! Steam keeps each clip as a folder, `gamerecordings\clips\clip_<app>_<date>_<time>`
//! (UTC), holding `clip.pb` (a small protobuf: its title, length, the
//! recording it came from), `thumbnail.jpg`, `timelines\*.json` (markers:
//! screenshots, achievements, the user's own) and `video\bg_<app>_<date>_<time>\`
//! with the DASH pieces (see `fmp4`), hard links to the background
//! recording's. The background recording itself is `gamerecordings\video\bg_...`.
//!
//! Medal keeps ordinary MP4s, by default under `C:\Medal\Clips\<Game>\`.
//!
//! Screenshots are ordinary pictures: Steam's under
//! `userdata\<account>\760\remote\<app>\screenshots`, Game Bar's in
//! `Videos\Captures`, and any folder's.

use std::path::{Path, PathBuf};

/// Where a clip was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    Steam,
    Medal,
    /// Windows' Game Bar (its screenshots).
    GameBar,
    /// A folder the user added.
    Folder,
}

impl Source {
    pub const ALL: [Source; 4] = [Source::Steam, Source::Medal, Source::GameBar, Source::Folder];

    pub fn name(self) -> &'static str {
        match self {
            Source::Steam => "Steam",
            Source::Medal => "Medal",
            Source::GameBar => "Game Bar",
            Source::Folder => "Folders",
        }
    }
}

/// How a found clip becomes one of Cascade's.
#[derive(Clone, Debug, PartialEq)]
pub enum How {
    /// An ordinary video or picture: copied as it is.
    Copy(PathBuf),
    /// Steam's DASH folders, joined (see `fmp4::join`): each folder and the
    /// part of it to keep (seconds of its own clock), and markers on the
    /// first folder's clock.
    Steam { parts: Vec<(PathBuf, Option<(f64, f64)>)>, marks: Vec<f64> },
}

/// A clip another app saved.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub source: Source,
    /// A whole background recording rather than a clip.
    pub recording: bool,
    /// A screenshot rather than a video.
    pub shot: bool,
    /// The game, as far as the files say (`appid` fills it in later for Steam).
    pub game: String,
    pub appid: Option<u32>,
    /// The name it had in its app, if it had one of its own.
    pub title: Option<String>,
    /// When it was made (Unix seconds).
    pub when: i64,
    /// `when` is the wall clock's (read off its name), not yet UTC.
    pub local: bool,
    pub secs: Option<f64>,
    pub bytes: u64,
    pub how: How,
    /// Names it among everything found, to remember it was imported.
    pub key: String,
    pub thumb: Option<PathBuf>,
}

// ------------------------------------------------------------- dates --

/// Days since 1970-01-01 for a date (proleptic Gregorian).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// "20260518" and "110020" (UTC) as Unix seconds.
pub fn utc_stamp(date: &str, time: &str) -> Option<i64> {
    if date.len() != 8 || time.len() != 6 || !date.bytes().chain(time.bytes()).all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n = |s: &str| s.parse::<i64>().ok();
    let (y, mo, d) = (n(&date[..4])?, n(&date[4..6])?, n(&date[6..])?);
    let (h, mi, s) = (n(&time[..2])?, n(&time[2..4])?, n(&time[4..])?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || s > 60 {
        return None;
    }
    Some(days_from_civil(y, mo, d) * 86400 + h * 3600 + mi * 60 + s)
}

/// A Steam folder's name, "<prefix>_<appid>_<YYYYMMDD>_<HHMMSS>": its app and when.
pub fn steam_folder(name: &str) -> Option<(u32, i64)> {
    let mut p = name.rsplitn(3, '_');
    let time = p.next()?;
    let date = p.next()?;
    let app = p.next()?.rsplit('_').next()?.parse().ok()?;
    Some((app, utc_stamp(date, time)?))
}

/// A timeline file's name, "timeline_<appid><YYYYMMDD>_<HHMMSS>.json" (the
/// app's id runs into the date): when it started, if it's `app`'s.
pub fn timeline_start(name: &str, app: u32) -> Option<i64> {
    let rest = name.strip_prefix("timeline_")?.strip_suffix(".json")?;
    let rest = rest.strip_prefix(&app.to_string())?;
    let (date, time) = rest.split_once('_')?;
    utc_stamp(date, time)
}

// ---------------------------------------------------------- clip.pb --

/// What a Steam clip's `clip.pb` says.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClipInfo {
    pub title: Option<String>,
    pub appid: Option<u32>,
    /// When it was saved (Unix seconds).
    pub created: Option<i64>,
    pub length_ms: Option<u64>,
    /// The recording it came from, and where that starts on its timeline (ms).
    pub recordings: Vec<(String, u64)>,
}

/// A protobuf field: its number, and a number or bytes.
type Field<'a> = (u32, Result<u64, &'a [u8]>);

/// Protobuf fields at the top of `b`.
fn fields(b: &[u8]) -> Option<Vec<Field<'_>>> {
    fn varint(b: &[u8], at: &mut usize) -> Option<u64> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let c = *b.get(*at)?;
            *at += 1;
            v |= ((c & 0x7F) as u64) << shift;
            if c < 0x80 {
                return Some(v);
            }
        }
        None
    }
    let mut out = Vec::new();
    let mut at = 0;
    while at < b.len() {
        let key = varint(b, &mut at)?;
        let (field, wire) = ((key >> 3) as u32, key & 7);
        match wire {
            0 => out.push((field, Ok(varint(b, &mut at)?))),
            1 => {
                let v = u64::from_le_bytes(b.get(at..at + 8)?.try_into().ok()?);
                at += 8;
                out.push((field, Ok(v)));
            }
            2 => {
                let len = varint(b, &mut at)? as usize;
                out.push((field, Err(b.get(at..at + len)?)));
                at += len;
            }
            5 => {
                let v = u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?);
                at += 4;
                out.push((field, Ok(v as u64)));
            }
            _ => return None,
        }
    }
    Some(out)
}

/// Reads a `clip.pb` (fields seen in Steam's own files, December 2026).
pub fn clip_info(b: &[u8]) -> ClipInfo {
    let mut c = ClipInfo::default();
    let Some(top) = fields(b) else { return c };
    for (f, v) in top {
        match (f, v) {
            (1, Err(inner)) => {
                for (f, v) in fields(inner).unwrap_or_default() {
                    match (f, v) {
                        (4, Ok(ms)) => c.length_ms = Some(ms),
                        (5, Err(rec)) => {
                            let r = fields(rec).unwrap_or_default();
                            let name = r.iter().find_map(|(f, v)| match (f, v) {
                                (1, Err(s)) => std::str::from_utf8(s).ok().map(str::to_string),
                                _ => None,
                            });
                            let at = r.iter().find_map(|(f, v)| if *f == 10 { v.ok() } else { None }).unwrap_or(0);
                            if let Some(n) = name {
                                c.recordings.push((n, at));
                            }
                        }
                        _ => {}
                    }
                }
            }
            (3, Ok(t)) => c.created = Some(t as i64),
            (4, Ok(a)) => c.appid = u32::try_from(a).ok(),
            (7, Err(s)) => c.title = std::str::from_utf8(s).ok().map(str::to_string).filter(|s| !s.is_empty()),
            _ => {}
        }
    }
    c
}

/// A Steam clip title, "Apex Legends - 2026-05-18 8:30:18 PM": the game, if
/// it's in that form (a name the user typed isn't).
pub fn game_of_title(title: &str) -> Option<String> {
    let (game, date) = title.rsplit_once(" - ")?;
    let looks_dated = date.chars().next().is_some_and(|c| c.is_ascii_digit()) && date.contains(':');
    (looks_dated && !game.trim().is_empty()).then(|| game.trim().to_string())
}

// ------------------------------------------------------------ Steam --

/// The markers (`time`, ms from the timeline's start) of a Steam timeline file.
pub fn timeline_marks(json: &str) -> Vec<f64> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else { return Vec::new() };
    let num = |x: &serde_json::Value| x.as_str().and_then(|s| s.parse::<f64>().ok()).or_else(|| x.as_f64());
    v.get("entries")
        .and_then(|e| e.as_array())
        .map(|a| a.iter().filter_map(|e| e.get("time").and_then(num)).map(|ms| ms / 1000.0).collect())
        .unwrap_or_default()
}

fn mpd_of(dir: &Path) -> Option<crate::fmp4::Mpd> {
    Some(crate::fmp4::parse_mpd(&std::fs::read_to_string(dir.join("session.mpd")).ok()?))
}

fn folder_bytes(dir: &Path) -> u64 {
    std::fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum()
}

fn subdirs(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> =
        std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    v.sort();
    v
}

fn name_of(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Every clip and background recording in a Steam `gamerecordings` folder.
pub fn steam(rec: &Path) -> Vec<Found> {
    let mut out = Vec::new();
    for dir in subdirs(&rec.join("clips")) {
        let name = name_of(&dir);
        let info = std::fs::read(dir.join("clip.pb")).map(|b| clip_info(&b)).unwrap_or_default();
        let from_name = steam_folder(&name);
        let parts: Vec<PathBuf> =
            subdirs(&dir.join("video")).into_iter().filter(|p| p.join("session.mpd").exists()).collect();
        if parts.is_empty() {
            continue;
        }
        let mut ranged = Vec::new();
        let mut secs = 0.0;
        for p in &parts {
            let mpd = mpd_of(p).unwrap_or_default();
            let len = mpd.length.or(info.length_ms.map(|ms| ms as f64 / 1000.0));
            secs += len.unwrap_or(0.0);
            ranged.push((p.clone(), len.map(|l| (mpd.start, mpd.start + l))));
        }
        // Markers on the first recording's clock (it starts that far into the timeline).
        let first = name_of(&parts[0]);
        let offset = info.recordings.iter().find(|r| r.0 == first).map_or(0.0, |r| r.1 as f64 / 1000.0);
        let mut marks: Vec<f64> = std::fs::read_dir(dir.join("timelines"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("json")))
            .filter_map(|p| std::fs::read_to_string(p).ok())
            .flat_map(|j| timeline_marks(&j))
            .map(|t| t - offset)
            .filter(|t| ranged[0].1.is_none_or(|(a, b)| *t >= a - 3.5 && *t <= b))
            .collect();
        marks.sort_by(|a, b| a.total_cmp(b));
        marks.dedup_by(|a, b| (*a - *b).abs() < 0.5);
        let appid = info.appid.or(from_name.map(|f| f.0));
        let title = info.title.clone();
        let game = title.as_deref().and_then(game_of_title).unwrap_or_default();
        out.push(Found {
            source: Source::Steam,
            recording: false,
            shot: false,
            local: false,
            title: title.filter(|t| game_of_title(t).is_none()),
            game,
            appid,
            when: info.created.or(from_name.map(|f| f.1)).unwrap_or(0),
            secs: (secs > 0.0).then_some(secs),
            bytes: parts.iter().map(|p| folder_bytes(p)).sum(),
            how: How::Steam { parts: ranged, marks },
            key: format!("steam:{name}"),
            thumb: Some(dir.join("thumbnail.jpg")).filter(|t| t.exists()),
        });
    }
    // Background recordings, with the markers of the timeline they were on.
    let timelines: Vec<String> = std::fs::read_dir(rec.join("timelines"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    for dir in subdirs(&rec.join("video")) {
        if !dir.join("session.mpd").exists() {
            continue;
        }
        let name = name_of(&dir);
        let mpd = mpd_of(&dir).unwrap_or_default();
        let parsed = steam_folder(&name);
        let mut marks = Vec::new();
        if let Some((app, started)) = parsed {
            let tl = timelines
                .iter()
                .filter_map(|t| timeline_start(t, app).map(|s| (s, t)))
                .filter(|(s, _)| *s <= started)
                .max_by_key(|(s, _)| *s);
            if let Some((tl_start, file)) = tl {
                let offset = (started - tl_start) as f64;
                let text = std::fs::read_to_string(rec.join("timelines").join(file)).unwrap_or_default();
                let (a, b) = (mpd.start, mpd.start + mpd.length.unwrap_or(f64::MAX / 4.0));
                marks = timeline_marks(&text).into_iter().map(|t| t - offset).filter(|t| *t >= a && *t <= b).collect();
                marks.sort_by(|a, b| a.total_cmp(b));
            }
        }
        out.push(Found {
            source: Source::Steam,
            recording: true,
            shot: false,
            local: false,
            game: String::new(),
            appid: parsed.map(|p| p.0),
            title: None,
            when: parsed.map_or(0, |p| p.1),
            secs: mpd.length,
            bytes: folder_bytes(&dir),
            how: How::Steam { parts: vec![(dir.clone(), None)], marks },
            key: format!("steam:{name}"),
            thumb: None,
        });
    }
    out
}

/// A game's name in a Steam `appmanifest_<id>.acf`.
pub fn acf_name(text: &str) -> Option<String> {
    vdf_value(text, "name")
}

/// The first `"key" "value"` of a text VDF file (Steam's escapes undone).
pub fn vdf_value(text: &str, key: &str) -> Option<String> {
    vdf_values(text, key).into_iter().next()
}

/// Every `"key" "value"` of a text VDF file, in order (Steam's escapes undone).
pub fn vdf_values(text: &str, key: &str) -> Vec<String> {
    let want = format!("\"{}\"", key.to_ascii_lowercase());
    let mut out = Vec::new();
    for line in text.lines() {
        let l = line.trim();
        if !l.to_ascii_lowercase().starts_with(&want) {
            continue;
        }
        let rest = l[want.len()..].trim_start();
        let Some(rest) = rest.strip_prefix('"') else { continue };
        let mut v = String::new();
        let mut chars = rest.chars();
        while let Some(c) = chars.next() {
            match c {
                '\\' => match chars.next() {
                    Some('n') => v.push('\n'),
                    Some('t') => v.push('\t'),
                    Some(o) => v.push(o),
                    None => break,
                },
                '"' => break,
                c => v.push(c),
            }
        }
        out.push(v);
    }
    out
}

// ------------------------------------------------------- Medal, folders --

/// Medal's folders that aren't clips (its own docs name them).
const NOT_CLIPS: [&str; 6] = ["editor", "edits", "projects", "screenshots", "thumbnails", "cache"];

fn is_picture(p: &Path) -> bool {
    // (The ones the gallery shows, see `clips::Shot`.)
    p.extension().is_some_and(|e| ["png", "jpg", "jpeg"].iter().any(|x| e.eq_ignore_ascii_case(x)))
}

fn is_video(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("mp4") || e.eq_ignore_ascii_case("mov"))
}

/// A game from a Medal file name ("MedalTVApexLegends20230512123456"): its
/// words, the date taken off. None if there's nothing but the date.
pub fn medal_game_from_name(stem: &str) -> Option<String> {
    let s = stem.strip_prefix("MedalTV").unwrap_or(stem);
    let s = s.trim_end_matches(|c: char| c.is_ascii_digit() || c == '_' || c == '-' || c == ' ');
    if s.is_empty() || !stem.starts_with("MedalTV") {
        return None;
    }
    // Words where a capital follows a small letter.
    let mut out = String::new();
    let mut prev: Option<char> = None;
    for c in s.chars() {
        if c.is_uppercase() && prev.is_some_and(|p| p.is_lowercase() || p.is_ascii_digit()) {
            out.push(' ');
        }
        out.push(c);
        prev = Some(c);
    }
    Some(out)
}

/// Every video in `root` and its games' folders (one level down, and in a
/// `Clips` folder there if it has one).
pub fn videos(root: &Path, source: Source) -> Vec<Found> {
    let mut out = Vec::new();
    let mut add = |p: PathBuf, game: Option<String>| {
        let Ok(m) = std::fs::metadata(&p) else { return };
        let stem = p.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let when = m
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs() as i64);
        let game = game.or_else(|| medal_game_from_name(&stem)).unwrap_or_default();
        out.push(Found {
            source,
            recording: false,
            shot: false,
            local: false,
            game,
            appid: None,
            title: Some(stem),
            when,
            secs: None,
            bytes: m.len(),
            key: format!("file:{}", p.to_string_lossy().to_lowercase()),
            how: How::Copy(p),
            thumb: None,
        });
    };
    let mut tops = vec![root.to_path_buf()];
    let clips = root.join("Clips");
    if clips.is_dir() {
        tops.push(clips);
    }
    for top in tops {
        for e in std::fs::read_dir(&top).into_iter().flatten().flatten() {
            let p = e.path();
            let n = name_of(&p);
            if n.starts_with('.') {
                continue;
            }
            if p.is_dir() {
                if n.eq_ignore_ascii_case("clips") || NOT_CLIPS.iter().any(|x| n.eq_ignore_ascii_case(x)) {
                    continue;
                }
                for f in std::fs::read_dir(&p).into_iter().flatten().flatten() {
                    if is_video(&f.path()) {
                        add(f.path(), Some(n.clone()));
                    }
                }
            } else if is_video(&p) {
                add(p, None);
            }
        }
    }
    out
}

/// Folders a Medal settings file names (keys about clips, captures or
/// folders whose values are folders that exist).
pub fn medal_folders(json: &str) -> Vec<PathBuf> {
    fn walk(v: &serde_json::Value, key: &str, out: &mut Vec<PathBuf>) {
        match v {
            serde_json::Value::Object(m) => m.iter().for_each(|(k, v)| walk(v, k, out)),
            serde_json::Value::Array(a) => a.iter().for_each(|v| walk(v, key, out)),
            serde_json::Value::String(s) => {
                let k = key.to_ascii_lowercase();
                let about =
                    ["clip", "capture", "folder", "directory", "savepath", "storage"].iter().any(|w| k.contains(w));
                let p = Path::new(s);
                if about && s.len() > 3 && p.is_absolute() && p.is_dir() && !out.iter().any(|o| o == p) {
                    out.push(p.to_path_buf());
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(json) {
        walk(&v, "", &mut out);
    }
    out
}

// ------------------------------------------------------- screenshots --

/// A Steam screenshot's name, "20221005164632_1", or its copy's outside
/// Steam, "1139280_20221005164632_1": the app, if it's there, and when (the
/// wall clock's). A VR one with both eyes' views has "_vr" after it.
pub fn steam_shot(stem: &str) -> Option<(Option<u32>, i64)> {
    let stem = stem.strip_suffix(crate::clips::BOTH_EYES).unwrap_or(stem);
    let mut p = stem.rsplitn(3, '_');
    let n = p.next()?;
    let at = p.next()?;
    let app = match p.next() {
        Some(a) => Some(a.parse().ok()?),
        None => None,
    };
    if n.is_empty() || n.len() > 4 || !n.bytes().all(|b| b.is_ascii_digit()) || at.len() != 14 || !at.is_ascii() {
        return None;
    }
    Some((app, utc_stamp(&at[..8], &at[8..])?))
}

/// What a capture's name says besides when it was taken ("cs2 Screenshot
/// 2024.01.02 - 12.34.56.78" and "cs2 2_01_2024 12_34_56 PM" are cs2's):
/// the game, if there's one, and whether there was a date at all.
pub fn capture_name(stem: &str) -> (Option<String>, bool) {
    let mut words: Vec<&str> = stem.split_whitespace().collect();
    let mut dated = false;
    while let Some(w) = words.last() {
        let digits = w.bytes().filter(|b| b.is_ascii_digit()).count();
        let only = w.chars().all(|c| c.is_ascii_digit() || "_-.:()".contains(c));
        // (A game's own number, "Cooking Simulator 2", isn't a date, nor is
        // the "(2)" of a second copy.)
        let date = only && (digits >= 6 || (digits >= 3 && digits < w.len()));
        let between = only && (digits == 0 || w.starts_with('('));
        if !(date || between || w.eq_ignore_ascii_case("am") || w.eq_ignore_ascii_case("pm")) {
            break;
        }
        dated |= date;
        words.pop();
    }
    if words.last().is_some_and(|w| w.eq_ignore_ascii_case("screenshot")) {
        words.pop();
    }
    (Some(words.join(" ")).filter(|s| dated && !s.is_empty()), dated)
}

/// The picture `p` as something to import (of `game`, if its folder says).
fn picture(p: PathBuf, source: Source, game: Option<String>) -> Option<Found> {
    let m = std::fs::metadata(&p).ok()?;
    let stem = p.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let changed =
        m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs() as i64);
    let steam = steam_shot(&stem);
    let (named, dated) = capture_name(&stem);
    Some(Found {
        source,
        recording: false,
        shot: true,
        game: game.or(named).unwrap_or_default(),
        appid: steam.and_then(|s| s.0),
        // A name that's only a date is no name of its own.
        title: (steam.is_none() && !dated).then_some(stem),
        when: steam.map_or(changed, |s| s.1),
        local: steam.is_some(),
        secs: None,
        bytes: m.len(),
        key: format!("file:{}", p.to_string_lossy().to_lowercase()),
        how: How::Copy(p),
        thumb: None,
    })
}

/// Leaves out the one-eye file of each VR screenshot whose file with both
/// eyes' views is there too: they're the same picture.
fn once(mut all: Vec<Found>) -> Vec<Found> {
    let path = |f: &Found| match &f.how {
        How::Copy(p) => Some(p.clone()),
        _ => None,
    };
    let there: std::collections::HashSet<PathBuf> = all.iter().filter_map(path).collect();
    let twins: std::collections::HashSet<PathBuf> =
        there.iter().filter_map(|p| crate::clips::twin(p, |f| there.get(f).cloned())).collect();
    all.retain(|f| path(f).is_none_or(|p| !twins.contains(&p)));
    all
}

/// Every picture in `root` and its folders (one level down, each a game's).
pub fn pictures(root: &Path, source: Source) -> Vec<Found> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let p = e.path();
        let n = name_of(&p);
        if n.starts_with('.') || n.eq_ignore_ascii_case("thumbnails") {
            continue;
        }
        if p.is_dir() {
            // (A folder called Screenshots says nothing about the game.)
            let game = Some(n).filter(|n| !n.eq_ignore_ascii_case("screenshots"));
            for f in std::fs::read_dir(&p).into_iter().flatten().flatten().map(|f| f.path()).filter(|f| is_picture(f)) {
                out.extend(picture(f, source, game.clone()));
            }
        } else if is_picture(&p) {
            out.extend(picture(p, source, None));
        }
    }
    once(out)
}

/// The names Steam keeps for games that aren't its own, by the folder their
/// screenshots are in (`760\screenshots.vdf`, "shortcutnames").
pub fn shortcut_names(vdf: &str) -> std::collections::HashMap<String, String> {
    let mut out = std::collections::HashMap::new();
    let mut lines = vdf.lines().map(str::trim).skip_while(|l| !l.eq_ignore_ascii_case("\"shortcutnames\""));
    lines.next();
    for l in lines {
        if l.starts_with('}') {
            break;
        }
        let id = l.split('"').nth(1).unwrap_or("");
        if let (false, Some(name)) = (id.is_empty(), vdf_value(l, id)) {
            out.insert(id.to_string(), name);
        }
    }
    out
}

/// Every screenshot of a Steam account (its folder in `userdata`).
pub fn steam_shots(user: &Path) -> Vec<Found> {
    let shots = user.join("760");
    let names = shortcut_names(&std::fs::read_to_string(shots.join("screenshots.vdf")).unwrap_or_default());
    let mut out = Vec::new();
    for dir in subdirs(&shots.join("remote")) {
        let id = name_of(&dir);
        let Ok(n) = id.parse::<u64>() else { continue };
        // A game that isn't Steam's own has a longer number, its app's in the top half.
        let app = u32::try_from(n).unwrap_or((n >> 32) as u32);
        for e in std::fs::read_dir(dir.join("screenshots")).into_iter().flatten().flatten() {
            let p = e.path();
            if let Some(mut f) = Some(p).filter(|p| is_picture(p)).and_then(|p| picture(p, Source::Steam, None)) {
                f.game = names.get(&id).cloned().unwrap_or_default();
                f.appid = Some(app);
                out.push(f);
            }
        }
    }
    once(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_screenshot_names() {
        let at = utc_stamp("20221005", "164632").unwrap();
        assert_eq!(steam_shot("20221005164632_1"), Some((None, at)));
        assert_eq!(steam_shot("1139280_20221005164632_12"), Some((Some(1139280), at)));
        assert_eq!(steam_shot("20221005164632_1_vr"), Some((None, at)));
        assert_eq!(steam_shot("20221005164632"), None);
        assert_eq!(steam_shot("my_20221005164632_1"), None);
        assert_eq!(steam_shot("holiday_1"), None);

        let of = |s: &str| capture_name(s);
        let game = |s: &str| (Some(s.to_string()), true);
        assert_eq!(of("cs2 Screenshot 2024.01.02 - 12.34.56.78"), game("cs2"));
        assert_eq!(of("Cooking Simulator 2 29_12_2026 1_50_07 PM"), game("Cooking Simulator 2"));
        assert_eq!(of("Lethal Company 2026-12-29 13-50-07"), game("Lethal Company"));
        assert_eq!(of("Lethal Company 2026-12-29 13-50-07 (2)"), game("Lethal Company"));
        assert_eq!(of("Screenshot 2026-12-29 135007"), (None, true));
        assert_eq!(of("my base"), (None, false));
        assert_eq!(of("my base (2)"), (None, false));
        assert_eq!(of("Battlefield 1942 Screenshot 2024.01.02 - 12.34.56.78"), game("Battlefield 1942"));
        assert_eq!(of("Cooking Simulator 2"), (None, false));
    }

    #[test]
    fn finds_steams_screenshots() {
        let user = std::env::temp_dir().join(format!("cascade-steam-shots-{}", std::process::id()));
        let shots = |id: &str| user.join("760").join("remote").join(id).join("screenshots");
        // 2789567361 is the number a game added by hand gets; its folder's is that in the top half.
        let own = (2789567361u64 << 32 | 0x0200_0000).to_string();
        for id in ["730", own.as_str()] {
            std::fs::create_dir_all(shots(id).join("thumbnails")).unwrap();
            for d in [shots(id), shots(id).join("thumbnails")] {
                std::fs::write(d.join("20221005164632_1.jpg"), b"x").unwrap();
            }
        }
        // A VR one is two files there, and one to import.
        for f in ["20230101000000_1.jpg", "20230101000000_1_vr.jpg"] {
            std::fs::write(shots("730").join(f), b"x").unwrap();
        }
        let vdf = format!("\"screenshots\"\n{{\n\t\"shortcutnames\"\n\t{{\n\t\t\"{own}\"\t\t\"The Long Drive\"\n\t}}\n}}\n");
        std::fs::write(user.join("760").join("screenshots.vdf"), vdf).unwrap();
        let mut found = steam_shots(&user);
        let _ = std::fs::remove_dir_all(&user);
        found.sort_by_key(|f| (f.appid, f.when));
        let vr = found.remove(1);
        assert!(vr.key.ends_with("20230101000000_1_vr.jpg") && vr.title.is_none() && vr.local, "{}", vr.key);
        let said: Vec<_> = found.iter().map(|f| (f.appid, f.game.as_str(), f.shot, f.local)).collect();
        assert_eq!(said, [(Some(730), "", true, true), (Some(2789567361), "The Long Drive", true, true)]);
    }

    #[test]
    fn reads_steam_names() {
        // 2026-05-18 11:00:20 UTC.
        assert_eq!(steam_folder("clip_1172470_20260518_110020"), Some((1172470, 1779102020)));
        assert_eq!(steam_folder("bg_359550_20260524_101838").map(|f| f.0), Some(359550));
        assert_eq!(steam_folder("clip_x_1_2"), None);
        assert_eq!(timeline_start("timeline_35955020260524_101711.json", 359550), utc_stamp("20260524", "101711"));
        assert_eq!(timeline_start("timeline_35955020260524_101711.json", 1172470), None);
    }

    #[test]
    fn reads_a_clip_pb() {
        // A real clip.pb from Steam (Rainbow Six Siege, 10 s).
        let hex = "0a550a1e74696d656c696e655f33353935353032303236303532345f31303137313110fef81518a7a0cbd00620904e2a260a1962675f3335393535305f32303236303532345f313031383338100018904e20045091ab0510e9ae910118f4b2cbd00620fef81530b8f8f80a400060800f68b808";
        let b: Vec<u8> = hex
            .split_whitespace()
            .collect::<String>()
            .as_bytes()
            .chunks(2)
            .map(|c| u8::from_str_radix(std::str::from_utf8(c).unwrap(), 16).unwrap())
            .collect();
        let c = clip_info(&b);
        assert_eq!(c.appid, Some(359550));
        assert_eq!(c.length_ms, Some(10000));
        assert_eq!(c.created, Some(1779620212));
        assert_eq!(c.recordings, vec![("bg_359550_20260524_101838".to_string(), 87441)]);
        assert_eq!(c.title, None);
    }

    #[test]
    fn games_from_titles_and_names() {
        assert_eq!(game_of_title("Apex Legends - 2026-05-18 8:30:18 PM").as_deref(), Some("Apex Legends"));
        assert_eq!(game_of_title("Call of Duty® - 2024-11-07 8:44:36 PM").as_deref(), Some("Call of Duty®"));
        assert_eq!(game_of_title("my sick clip"), None);
        assert_eq!(medal_game_from_name("MedalTVApexLegends20230512123456").as_deref(), Some("Apex Legends"));
        assert_eq!(medal_game_from_name("MedalTVCounterStrike220240101101010").as_deref(), Some("Counter Strike"));
        assert_eq!(medal_game_from_name("clip 1"), None);
    }

    #[test]
    fn reads_vdf_and_timelines() {
        let acf = "\"AppState\"\n{\n\t\"appid\"\t\t\"359550\"\n\t\"name\"\t\t\"Tom Clancy's Rainbow Six\\\" Siege\"\n}";
        assert_eq!(acf_name(acf).as_deref(), Some("Tom Clancy's Rainbow Six\" Siege"));
        let lib = "\"libraryfolders\"\n{\n\"0\"\n{\n\t\t\"path\"\t\t\"C:\\\\Program Files (x86)\\\\Steam\"\n}\n\"1\"\n{\n\"path\"\t\"D:\\\\SteamLibrary\"\n}\n}";
        assert_eq!(vdf_values(lib, "path"), vec!["C:\\Program Files (x86)\\Steam", "D:\\SteamLibrary"]);
        let tl = r#"{ "daterecorded": "1779617831", "starttime": "0", "entries": [ { "id": "22", "time": "2251905", "type": "screenshot" } ], "endtime": "2867824" }"#;
        assert_eq!(timeline_marks(tl), vec![2251.905]);
        assert!(timeline_marks(r#"{"starttime":"0"}"#).is_empty());
    }
}
