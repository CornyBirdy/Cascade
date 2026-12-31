//! What Cascade shares with host packages that ask for it in `host.events`:
//! what's playing, the PC's stats, the weather, the PC's power (sleep, wake,
//! shutdown, lock, the screens going off) and other packages' cards. A
//! package that shows Cascade somewhere else (Desk dashboard, on a phone
//! beside the PC) is made from these.
//!
//! Each is one line to the package (see `host`), its JSON written here so
//! the lines are tested without Windows:
//!
//! - `media <json>`: what's playing (`{}` when nothing is), on each change.
//! - `art <key>\t<w>\t<h>\t<base64>`: the album art named by the next
//!   `media` line's `art`, as straight (not premultiplied) RGBA. Sent once
//!   per picture.
//! - `stats <json>`: CPU, memory, GPUs, disk, network, each second while
//!   the package says it's `showing`.
//! - `weather <json>`: each new reading (every 30 minutes).
//! - `power <what>`: `sleep`, `wake`, `shutdown`, `lock`, `unlock`,
//!   `display-off`, `display-on`. Answer `power done` once you've acted on
//!   `sleep` or `shutdown`: Cascade waits up to 2 seconds for it.
//! - `cards-list <json>`: every other package's widget (id `<pkg>.<widget>`,
//!   name, icon, package name), at the start and when packages change.
//! - `card-of <pkg>.<widget>\t<json>`: a card it `watch`es, as its package
//!   last sent it, and again on each change.
//!
//! And from the package:
//!
//! - `showing on` / `showing off`: its screen is on show now. While it is,
//!   stats are read and the cards it watches are read as if the widgets
//!   panel were open (Cascade's promise holds: nothing is read for a screen
//!   nobody can see).
//! - `watch <pkg>.<widget>,…`: the other packages' cards it shows.
//! - `press <pkg>.<widget>\t<action>`: a row's button on one of them, as if
//!   it were clicked in the panel (only actions that card offers).
//! - `media <play-pause|next|previous|source>`: the media keys.
//! - `power done`.
//! - `do <clip|shot|record|mark|mic|mic-state>` (`"controls"`): as if the
//!   game clips keys were pressed (save a clip, a screenshot, start or stop
//!   a recording, a bookmark), or the microphone muted or unmuted. `mic`
//!   and `mic-state` are answered with `mic muted` or `mic on`. Cascade
//!   also says `clips on` or `clips off` (whether clips, recording and
//!   bookmarks can be done: Clips is on, and clipping in it) as the package
//!   starts and when it changes.

use serde::Serialize;

use crate::media::MediaInfo;
use crate::sysmon::Readings;
use crate::weather::Weather;

/// Events a host package can ask for, and the lines each lets it send.
pub const POWER: &str = "power";
pub const MEDIA: &str = "media";
pub const STATS: &str = "stats";
pub const WEATHER: &str = "weather";
pub const CARDS: &str = "cards";
pub const CONTROLS: &str = "controls";

#[derive(Serialize)]
struct Media<'a> {
    title: &'a str,
    artist: &'a str,
    playing: bool,
    /// Seconds.
    position: f64,
    duration: f64,
    /// The app playing it (its AppUserModelID).
    source: &'a str,
    phone: bool,
    sources: usize,
    /// The album art's key (an `art` line), or "" for none.
    art: String,
}

/// The `media` line's JSON (`{}` for nothing playing), and the art's key.
pub fn media_json(m: Option<&MediaInfo>) -> (String, String) {
    let Some(m) = m.filter(|m| !m.title.is_empty() || m.playing) else {
        return ("{}".into(), String::new());
    };
    let art = m.art.as_ref().map(|a| art_key(&a.pixels)).unwrap_or_default();
    let j = Media {
        title: &m.title,
        artist: &m.artist,
        playing: m.playing,
        position: m.position_now().as_secs_f64(),
        duration: m.duration.as_secs_f64(),
        source: &m.source,
        phone: m.phone,
        sources: m.sources,
        art: art.clone(),
    };
    (serde_json::to_string(&j).unwrap_or_else(|_| "{}".into()), art)
}

/// A short name for a picture, so it's sent once (FNV-1a of its pixels).
pub fn art_key(px: &[u8]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in px.iter().step_by(7) {
        h ^= b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    format!("{h:016x}")
}

/// The `art` line: premultiplied BGRA (as `media::Art` keeps it) to
/// straight RGBA, base64.
pub fn art_line(key: &str, w: u32, h: u32, bgra: &[u8]) -> String {
    let mut rgba = Vec::with_capacity(bgra.len());
    for p in bgra.as_chunks::<4>().0 {
        let a = p[3];
        let un = |c: u8| if a == 0 { 0 } else { ((c as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8 };
        rgba.extend_from_slice(&[un(p[2]), un(p[1]), un(p[0]), a]);
    }
    format!("art {key}\t{w}\t{h}\t{}", base64(&rgba))
}

pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

#[derive(Serialize)]
struct Gpu<'a> {
    name: &'a str,
    load: Option<f32>,
    temp: Option<f32>,
    mem_used: Option<f32>,
    mem_total: Option<f32>,
    power: Option<f32>,
    fan: Option<u32>,
}

#[derive(Serialize)]
struct Stats<'a> {
    /// Percent.
    cpu: f32,
    ram: f32,
    /// Gigabytes.
    ram_used: f32,
    ram_total: f32,
    gpu: Option<f32>,
    disk: Option<f32>,
    /// Bytes a second.
    down: f64,
    up: f64,
    gpus: Vec<Gpu<'a>>,
}

/// The `stats` line's JSON.
pub fn stats_json(r: &Readings) -> String {
    let round = |v: f32| (v * 10.0).round() / 10.0;
    let s = &r.stats;
    let j = Stats {
        cpu: round(s.cpu),
        ram: round(s.ram),
        ram_used: round(s.ram_used),
        ram_total: round(s.ram_total),
        gpu: s.gpu.map(round),
        disk: s.disk.map(round),
        down: s.down.round(),
        up: s.up.round(),
        gpus: r
            .gpus
            .iter()
            .map(|g| Gpu {
                name: &g.name,
                load: g.load.map(round),
                temp: g.temp.map(round),
                mem_used: g.vram_used.map(round),
                mem_total: g.vram_total.map(round),
                power: g.power.map(round),
                fan: g.fan,
            })
            .collect(),
    };
    serde_json::to_string(&j).unwrap_or_else(|_| "{}".into())
}

#[derive(Serialize)]
struct Day {
    /// 0 for Monday to 6 for Sunday.
    weekday: u32,
    high: f32,
    low: f32,
    code: u32,
}

#[derive(Serialize)]
struct WeatherJ<'a> {
    temp: f32,
    high: f32,
    low: f32,
    /// Open-Meteo's weather code.
    code: u32,
    describe: &'a str,
    day: bool,
    place: &'a str,
    /// "C" or "F": what the numbers are in.
    unit: &'a str,
    days: Vec<Day>,
}

/// The `weather` line's JSON.
pub fn weather_json(w: &Weather) -> String {
    let j = WeatherJ {
        temp: w.temp,
        high: w.high,
        low: w.low,
        code: w.code,
        describe: w.describe(),
        day: w.day,
        place: &w.place,
        unit: if w.fahrenheit { "F" } else { "C" },
        days: w.days.iter().map(|d| Day { weekday: d.weekday, high: d.high, low: d.low, code: d.code }).collect(),
    };
    serde_json::to_string(&j).unwrap_or_else(|_| "{}".into())
}

#[derive(Serialize)]
struct Listed<'a> {
    id: String,
    name: &'a str,
    icon: &'a str,
    description: &'a str,
    package: &'a str,
}

/// The `cards-list` line's JSON: the widgets of the packages that are on,
/// but `except`'s own.
pub fn cards_list(except: &str) -> String {
    let all = super::all();
    let list: Vec<Listed> = all
        .iter()
        .filter(|p| p.m.id != except && !p.bundled() && p.m.host.is_some() && p.usable() && p.on())
        .flat_map(|p| {
            p.m.widgets.iter().map(move |w| Listed {
                id: format!("{}.{}", p.m.id, w.id),
                name: &w.name,
                icon: &w.icon,
                description: &w.description,
                package: &p.m.name,
            })
        })
        .collect();
    serde_json::to_string(&list).unwrap_or_else(|_| "[]".into())
}

/// What of Cascade's a package with these `host.events` can see, for its
/// row on the Features page ("what's playing, stats"), or "".
pub fn sees(events: &[String]) -> String {
    let names = [
        (MEDIA, "what's playing"),
        (STATS, "PC stats"),
        (WEATHER, "the weather"),
        (CARDS, "other packages' cards"),
        (POWER, "sleep and shutdown"),
        (CONTROLS, "clips, screenshots and the microphone"),
    ];
    let list: Vec<&str> = names.iter().filter(|(e, _)| events.iter().any(|x| x == e)).map(|(_, n)| *n).collect();
    list.join(", ")
}

/// What a package asked Cascade for (one of its lines; see the top).
#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    Showing(bool),
    Watch(Vec<String>),
    /// A row's action on another package's card: the package, the widget, the action.
    Press(String, String, String),
    Media(MediaKey),
    PowerDone,
    Do(Control),
}

/// What a package can have Cascade do (`"controls"`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Control {
    Clip,
    Shot,
    Record,
    Mark,
    /// Mutes or unmutes the default microphone.
    Mic,
    /// Says whether it's muted.
    MicState,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MediaKey {
    PlayPause,
    Next,
    Previous,
    Source,
}

/// One of a package's lines, if it's an `Ask`.
pub fn parse(line: &str) -> Option<Ask> {
    let line = line.trim_end_matches(['\r', '\n']);
    if line == "power done" {
        return Some(Ask::PowerDone);
    }
    if let Some(r) = line.strip_prefix("showing ") {
        return Some(Ask::Showing(matches!(r.trim(), "on" | "1" | "true")));
    }
    if let Some(r) = line.strip_prefix("watch") {
        let list = r
            .trim()
            .split(',')
            .map(str::trim)
            .filter(|c| c.split_once('.').is_some_and(|(p, w)| super::valid_id(p) && super::valid_id(w)))
            .take(32)
            .map(String::from)
            .collect();
        return Some(Ask::Watch(list));
    }
    if let Some(r) = line.strip_prefix("press ") {
        let (card, action) = r.split_once('\t')?;
        let (p, w) = card.trim().split_once('.')?;
        if !super::valid_id(p) || !super::valid_id(w) || action.is_empty() {
            return None;
        }
        return Some(Ask::Press(p.into(), w.into(), action.into()));
    }
    if let Some(r) = line.strip_prefix("do ") {
        return Some(Ask::Do(match r.trim() {
            "clip" => Control::Clip,
            "shot" | "screenshot" => Control::Shot,
            "record" => Control::Record,
            "mark" | "bookmark" => Control::Mark,
            "mic" => Control::Mic,
            "mic-state" => Control::MicState,
            _ => return None,
        }));
    }
    if let Some(r) = line.strip_prefix("media ") {
        return Some(Ask::Media(match r.trim() {
            "play-pause" | "play" | "pause" => MediaKey::PlayPause,
            "next" => MediaKey::Next,
            "previous" | "prev" => MediaKey::Previous,
            "source" => MediaKey::Source,
            _ => return None,
        }));
    }
    None
}

/// Whether an `Ask` is one the package may make with the events it asked for.
pub fn allowed(ask: &Ask, events: &[String]) -> bool {
    let has = |e: &str| events.iter().any(|x| x == e);
    match ask {
        Ask::Showing(_) => has(STATS) || has(CARDS),
        Ask::Watch(_) | Ask::Press(..) => has(CARDS),
        Ask::Media(_) => has(MEDIA),
        Ask::PowerDone => has(POWER),
        Ask::Do(_) => has(CONTROLS),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_asks() {
        assert_eq!(parse("showing on"), Some(Ask::Showing(true)));
        assert_eq!(parse("showing off"), Some(Ask::Showing(false)));
        assert_eq!(
            parse("watch discord.voice, steam.friends,bad id,nodot"),
            Some(Ask::Watch(vec!["discord.voice".into(), "steam.friends".into()]))
        );
        assert_eq!(parse("watch"), Some(Ask::Watch(vec![])));
        assert_eq!(
            parse("press discord.voice\tmute"),
            Some(Ask::Press("discord".into(), "voice".into(), "mute".into()))
        );
        assert_eq!(parse("press discord.voice\t"), None);
        assert_eq!(parse("media next"), Some(Ask::Media(MediaKey::Next)));
        assert_eq!(parse("media louder"), None);
        assert_eq!(parse("power done"), Some(Ask::PowerDone));
        assert_eq!(parse("popup info\thi"), None);
        assert_eq!(parse("do clip"), Some(Ask::Do(Control::Clip)));
        assert_eq!(parse("do screenshot"), Some(Ask::Do(Control::Shot)));
        assert_eq!(parse("do mic-state"), Some(Ask::Do(Control::MicState)));
        assert_eq!(parse("do format c:"), None);
    }

    #[test]
    fn asks_need_their_event() {
        let ev = vec!["media".to_string()];
        assert!(allowed(&Ask::Media(MediaKey::Next), &ev));
        assert!(!allowed(&Ask::Watch(vec![]), &ev));
        assert!(!allowed(&Ask::PowerDone, &ev));
        assert!(!allowed(&Ask::Do(Control::Clip), &ev));
        assert!(allowed(&Ask::Do(Control::Mic), &["controls".to_string()]));
    }

    #[test]
    fn base64_matches() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn art_is_straight_rgba() {
        // Half-transparent red, premultiplied BGRA: (0, 0, 128, 128).
        let line = art_line("k", 1, 1, &[0, 0, 128, 128]);
        assert_eq!(line, format!("art k\t1\t1\t{}", base64(&[255, 0, 0, 128])));
    }
}
