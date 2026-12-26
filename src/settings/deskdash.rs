//! The Desk dashboard package's tiles, for Personalisation > Widgets (see
//! `widgetboard`): read from its layout.json, and changed by asking the copy
//! that runs to take a new layout (so the phone shows it straight away), or,
//! when it isn't running, by writing the file it reads when it starts.
//!
//! Only the tiles are Cascade's to change here; the layout's other parts
//! (orientation, theme, the 24-hour clock) are kept as they are, and set in
//! the package's own editor.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use serde_json::{json, Value};

/// The package's id.
pub const ID: &str = "desk-dashboard";
/// Where it serves when nothing says otherwise.
const DEFAULT_PORT: u16 = 8777;

/// A tile: the board's widget id ("music", "system", "<pkg>.<widget>"...),
/// its size in the dashboard's cells, and whatever else the dashboard keeps
/// on it (its own settings, `opts`), passed back untouched.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Tile {
    pub id: String,
    pub w: u8,
    pub h: u8,
    pub extra: Option<Value>,
}

/// A tile's fields that aren't the board's (kind, card, w, h): kept as they were.
fn extra_of(t: &Value) -> Option<Value> {
    let map = t.as_object()?;
    let rest: serde_json::Map<String, Value> = map
        .iter()
        .filter(|(k, _)| !matches!(k.as_str(), "kind" | "card" | "w" | "h"))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    (!rest.is_empty()).then_some(Value::Object(rest))
}

/// Whether the package is there to drop widgets on: installed, on and runnable.
pub fn present() -> bool {
    crate::packages::get(ID).is_some_and(|p| !p.bundled() && p.on() && p.usable())
}

fn home() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("Cascade").join(ID)
}

fn file() -> PathBuf {
    home().join("layout.json")
}

/// The layout as the package starts with it when there's no file yet.
fn default_layout() -> Value {
    json!({
        "orientation": "landscape",
        "theme": "dark",
        "clock24": false,
        "tiles": [
            {"kind": "media", "w": 2, "h": 2},
            {"kind": "clock", "w": 2, "h": 1},
            {"kind": "stats", "w": 1, "h": 1},
            {"kind": "weather", "w": 1, "h": 1}
        ]
    })
}

/// The layout as Settings knows it.
struct Known {
    /// The file's time when this was read (or, for one just saved, the time
    /// it had then).
    stamp: Option<SystemTime>,
    layout: Value,
    /// Just saved, not in the file yet: kept until the file changes (the
    /// package saved it, or Settings did when the package wasn't running),
    /// or until this time, whichever comes first.
    held: Option<Instant>,
}

/// The layout read last. Read again when the file changes, as the phone's
/// editor saves it too.
static CACHE: Mutex<Option<Known>> = Mutex::new(None);

/// How long a layout just saved wins over the file, waiting for the package
/// to write it.
const HOLD: Duration = Duration::from_secs(5);

fn stamp_now() -> Option<SystemTime> {
    std::fs::metadata(file()).and_then(|m| m.modified()).ok()
}

fn layout() -> Value {
    let stamp = stamp_now();
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(k) = cache.as_ref() {
        // The file hasn't changed since: what's known stands (one just
        // saved too, until the package has had time to write it).
        if k.stamp == stamp && k.held.is_none_or(|until| Instant::now() < until) {
            return k.layout.clone();
        }
    }
    let l = std::fs::read_to_string(file())
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .filter(Value::is_object)
        .unwrap_or_else(default_layout);
    *cache = Some(Known { stamp, layout: l.clone(), held: None });
    l
}

/// Whether the phone stands upright (two columns, rows going down).
pub fn portrait() -> bool {
    layout()["orientation"] == "portrait"
}

/// A dashboard tile kind as the board's widget id.
fn id_of(t: &Value) -> Option<String> {
    Some(match t["kind"].as_str()? {
        "media" => "music".into(),
        "stats" => "system".into(),
        "card" => t["card"].as_str().filter(|c| c.contains('.'))?.to_string(),
        k => k.to_string(),
    })
}

/// The board's widget id as a dashboard tile: (kind, card).
fn kind_of(id: &str) -> (&str, Option<&str>) {
    match id {
        "music" => ("media", None),
        "system" => ("stats", None),
        c if c.contains('.') => ("card", Some(c)),
        k => (k, None),
    }
}

/// The tiles on the dashboard, in order.
pub fn tiles() -> Vec<Tile> {
    tiles_in(&layout())
}

fn tiles_in(l: &Value) -> Vec<Tile> {
    l["tiles"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| {
            let n = |k: &str| t[k].as_u64().unwrap_or(1).clamp(1, 4) as u8;
            Some(Tile { id: id_of(t)?, w: n("w"), h: n("h"), extra: extra_of(t) })
        })
        .collect()
}

/// How big a widget is when it's first put on the dashboard (its editor resizes it).
pub fn first_size(id: &str) -> (u8, u8) {
    match id {
        "music" | "calendar" | "notifications" | "phone" | "clipboard" | "files" => (2, 2),
        "clock" | "focus" | "timer" | "clocks" | "storage" => (2, 1),
        c if c.contains('.') => (2, 1),
        _ => (1, 1),
    }
}

/// The layout with `tiles` in place of its own.
fn with_tiles(mut l: Value, tiles: &[Tile]) -> Value {
    let list: Vec<Value> = tiles
        .iter()
        .take(24)
        .map(|t| {
            let (kind, card) = kind_of(&t.id);
            let mut o = json!({"kind": kind, "w": t.w.clamp(1, 4), "h": t.h.clamp(1, 4)});
            if let Some(c) = card {
                o["card"] = c.into();
            }
            if let (Some(Value::Object(rest)), Some(obj)) = (&t.extra, o.as_object_mut()) {
                for (k, v) in rest {
                    obj.entry(k.clone()).or_insert_with(|| v.clone());
                }
            }
            o
        })
        .collect();
    if let Some(o) = l.as_object_mut() {
        o.insert("tiles".into(), Value::Array(list));
    }
    l
}

/// Puts `tiles` on the dashboard: the running package is asked (it saves
/// the file and the phone redraws); when nothing answers, the file is
/// written for it to read when it starts.
pub fn save(tiles: &[Tile]) {
    let l = with_tiles(layout(), tiles);
    {
        // Shown at once and kept, before the package has saved it: the file
        // as it is now is older than this. Once the file changes, what's in
        // it is read (the package's copy is the one that counts).
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        *cache = Some(Known { stamp: stamp_now(), layout: l.clone(), held: Some(Instant::now() + HOLD) });
    }
    // One at a time, in order, so a quick second change isn't overtaken by
    // the first.
    static SENDING: Mutex<()> = Mutex::new(());
    std::thread::spawn(move || {
        let _one = SENDING.lock().unwrap_or_else(|e| e.into_inner());
        if !post(&l) {
            let _ = std::fs::create_dir_all(home());
            let _ = std::fs::write(file(), serde_json::to_string_pretty(&l).unwrap_or_default());
        }
    });
}

/// The port the running copy serves on (it writes it when it starts).
fn port() -> u16 {
    std::fs::read_to_string(home().join("port")).ok().and_then(|p| p.trim().parse().ok()).unwrap_or(DEFAULT_PORT)
}

/// The editor's address (sizes, orientation and theme are set there).
pub fn editor_url() -> String {
    format!("http://localhost:{}/?edit", port())
}

/// Sends the layout to the running package's `POST /do`; true when it took it.
fn post(layout: &Value) -> bool {
    let port = port();
    let body = json!({"do": "layout", "layout": layout}).to_string();
    let Ok(mut s) = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(400)) else {
        return false;
    };
    let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = s.set_write_timeout(Some(Duration::from_secs(2)));
    let req = format!(
        "POST /do HTTP/1.1\r\nHost: localhost:{port}\r\nContent-Type: application/json\r\nX-Desk-Dash: 1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    if s.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut head = [0u8; 16];
    let n = s.read(&mut head).unwrap_or(0);
    head[..n].starts_with(b"HTTP/1.1 200")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_go_both_ways() {
        let l = json!({"orientation": "portrait", "theme": "black", "tiles": [
            {"kind": "media", "w": 2, "h": 2},
            {"kind": "card", "card": "discord.call", "w": 2, "h": 1, "opts": {"compact": true}},
            {"kind": "stats", "w": 9, "h": 1},
            {"kind": "calendar", "w": 2, "h": 2, "opts": {"days": 3}},
            {"kind": "card", "w": 1, "h": 1},
            {"kind": "blank", "w": 1, "h": 1}
        ]});
        let t = tiles_in(&l);
        let ids: Vec<&str> = t.iter().map(|t| t.id.as_str()).collect();
        // A card with no card is dropped; sizes are kept to the dashboard's.
        assert_eq!(ids, ["music", "discord.call", "system", "calendar", "blank"]);
        assert_eq!((t[2].w, t[2].h), (4, 1));
        let back = with_tiles(l.clone(), &t);
        assert_eq!(back["orientation"], "portrait");
        assert_eq!(back["theme"], "black");
        assert_eq!(back["tiles"][0], json!({"kind": "media", "w": 2, "h": 2}));
        // A tile's own settings go back with it.
        assert_eq!(
            back["tiles"][1],
            json!({"kind": "card", "card": "discord.call", "w": 2, "h": 1, "opts": {"compact": true}})
        );
        assert_eq!(back["tiles"][3], json!({"kind": "calendar", "w": 2, "h": 2, "opts": {"days": 3}}));
        assert_eq!(back["tiles"][2]["kind"], "stats");
        assert_eq!(tiles_in(&back), t);
    }

    #[test]
    fn new_tiles_have_room() {
        assert_eq!(first_size("music"), (2, 2));
        assert_eq!(first_size("steam.friends"), (2, 1));
        assert_eq!(first_size("cpu"), (1, 1));
    }
}
