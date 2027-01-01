//! The Desk dashboard package's tiles, for Personalisation > Widgets (see
//! `widgetboard`): read from its layout.json, and changed by asking the copy
//! that runs to take a new layout (so the phone shows it straight away), or,
//! when it isn't running, by writing the file it reads when it starts.
//!
//! Everything the dashboard's own editor (on the phone, or in a browser) can
//! change is changed here too: which tiles, their sizes and settings
//! (`options`), and the dashboard's orientation, theme and clock (`look`).

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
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

/// Changes on their way to the package (or the file): until they're there,
/// what's in the file is older than what's known.
static SAVING: AtomicUsize = AtomicUsize::new(0);

fn stamp_now() -> Option<SystemTime> {
    std::fs::metadata(file()).and_then(|m| m.modified()).ok()
}

fn layout() -> Value {
    let stamp = stamp_now();
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(k) = cache.as_ref() {
        // The file hasn't changed since: what's known stands (one just
        // saved too, until the package has had time to write it).
        if SAVING.load(Ordering::SeqCst) > 0 || k.stamp == stamp && k.held.is_none_or(|until| Instant::now() < until) {
            return k.layout.clone();
        }
    }
    let read = std::fs::read_to_string(file())
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .filter(Value::is_object);
    let l = match (read, cache.as_ref()) {
        (Some(l), _) => l,
        // There, but not whole: it's being written this moment. What was
        // known stands, and it's read again next time (taking it for empty
        // would put the default tiles in place of yours at the next change).
        (None, Some(k)) if stamp.is_some() => return k.layout.clone(),
        (None, _) => default_layout(),
    };
    *cache = Some(Known { stamp, layout: l.clone(), held: None });
    l
}

/// How the dashboard is set as a whole.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Look {
    /// The phone stands upright (two columns, rows going down).
    pub portrait: bool,
    /// Its colours: an index into `THEMES`.
    pub theme: u8,
    pub clock24: bool,
}

/// The dashboard's themes, as its layout names them.
pub const THEMES: [&str; 3] = ["dark", "black", "light"];

pub fn look() -> Look {
    look_in(&layout())
}

fn look_in(l: &Value) -> Look {
    Look {
        portrait: l["orientation"] == "portrait",
        theme: THEMES.iter().position(|t| l["theme"] == *t).unwrap_or(0) as u8,
        clock24: l["clock24"].as_bool().unwrap_or(false),
    }
}

/// Changes how the dashboard is set as a whole.
pub fn set_look(look: Look) {
    save_layout(with_look(layout(), look));
}

fn with_look(mut l: Value, look: Look) -> Value {
    if let Some(o) = l.as_object_mut() {
        o.insert("orientation".into(), if look.portrait { "portrait" } else { "landscape" }.into());
        o.insert("theme".into(), THEMES[look.theme as usize % THEMES.len()].into());
        o.insert("clock24".into(), look.clock24.into());
    }
    l
}

/// The biggest a tile can be, in cells: the screen is 4 by 2, or 2 by 4 upright.
pub fn max_size(portrait: bool) -> (u8, u8) {
    if portrait {
        (2, 4)
    } else {
        (4, 2)
    }
}

/// What a tile's setting can be.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// On or off, and which it is when it was never set (None: on for a
    /// tile bigger than one cell).
    Switch(Option<bool>),
    /// One of a few, by number, and which it is when it was never set.
    Pick(&'static [(i64, &'static str)], i64),
    /// Which graphics card, by its place.
    Gpu,
}

/// A tile's own setting (in its `opts`): its key, name and what it can be.
pub type Opt = (&'static str, &'static str, Kind);

const ROWS: Opt = ("rows", "Rows shown", Kind::Pick(&[(0, "All"), (3, "3"), (5, "5"), (8, "8")], 0));
const BUTTONS: Opt = ("buttons", "Buttons", Kind::Switch(Some(true)));
const GRAPH: Opt = ("graph", "Graph", Kind::Switch(Some(true)));
const GPU: Opt = ("gpu", "Graphics card", Kind::Gpu);
/// What a deck button does (`b1`…`b12`), as the page numbers them (`DECK`
/// in dash.html and deck.rs too). The ones from Open on need more than the
/// pick (`deck_ask`). A game (9) is picked under Open a game or app, which
/// stands for both (`deck_shown_as`).
const DECK: &[(i64, &str)] = &[
    (0, "Off"),
    (1, "Save clip"),
    (2, "Screenshot"),
    (3, "Record"),
    (4, "Bookmark"),
    (5, "Mute mic"),
    (6, "Play/pause"),
    (7, "Next"),
    (8, "Previous"),
    (13, "Volume up"),
    (14, "Volume down"),
    (15, "Mute sound"),
    (10, "Open a game or app"),
    (11, "Website"),
    (12, "Shortcut"),
    (16, "Switch layout"),
    (17, "Run a command"),
    (18, "Run a macro"),
];

/// What a deck button's action needs besides being picked.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DeckAsk {
    /// One of the games the package found (`g<n>`, as 9), or an app from
    /// Start, a file or a folder (`p<n>`, as 10).
    App,
    /// Words typed (`p<n>`): what they are, and an example.
    Text(&'static str, &'static str),
    /// One of the dashboard's layouts (`p<n>`).
    Layout,
    /// One of the Macros package's macros, by name (`p<n>`).
    Macro,
}

/// What deck action `code` needs (as the page's `ask`, and its layout and
/// macro picks).
pub fn deck_ask(code: i64) -> Option<DeckAsk> {
    Some(match code {
        9 | 10 => DeckAsk::App,
        11 => DeckAsk::Text("Address", "https://\u{2026}"),
        12 => DeckAsk::Text("Keys", "Ctrl+Shift+M"),
        16 => DeckAsk::Layout,
        17 => DeckAsk::Text("Command", "notepad C:\\notes.txt"),
        18 => DeckAsk::Macro,
        _ => return None,
    })
}

/// A deck button's other settings by its number (1 to 12): what it works
/// on (`p`), its game (`g`) and its own name (`l`).
pub const DECK_B: [&str; 12] = ["b1", "b2", "b3", "b4", "b5", "b6", "b7", "b8", "b9", "b10", "b11", "b12"];
pub const DECK_P: [&str; 12] = ["p1", "p2", "p3", "p4", "p5", "p6", "p7", "p8", "p9", "p10", "p11", "p12"];
pub const DECK_G: [&str; 12] = ["g1", "g2", "g3", "g4", "g5", "g6", "g7", "g8", "g9", "g10", "g11", "g12"];
pub const DECK_L: [&str; 12] = ["l1", "l2", "l3", "l4", "l5", "l6", "l7", "l8", "l9", "l10", "l11", "l12"];

/// The action deck code `is` shows as in Settings' list: a game is one of
/// Open a game or app's.
pub fn deck_shown_as(is: i64) -> i64 {
    if is == 9 {
        10
    } else {
        is
    }
}

/// The deck actions to offer in the drop-down, with `is` picked now: Run a
/// macro only while the Macros package is on (or it's the one picked).
pub fn deck_choices(is: i64) -> Vec<(i64, &'static str)> {
    let macros = crate::packages::get("macros").is_some_and(|p| p.on() && p.usable());
    DECK.iter().copied().filter(|&(v, _)| v != 18 || macros || is == 18).collect()
}

/// The games the package found on this PC (key, name), as it last wrote
/// them (games.json, written whenever it looks).
pub fn games() -> Vec<(String, String)> {
    let text = std::fs::read_to_string(home().join("games.json")).unwrap_or_default();
    games_in(&serde_json::from_str(&text).unwrap_or(Value::Null))
}

fn games_in(v: &Value) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = v
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|g| Some((g["key"].as_str()?.to_string(), g["name"].as_str()?.to_string())))
        .collect();
    out.sort_by_key(|(_, n)| n.to_lowercase());
    out
}

/// The dashboard's layouts by name: the main one first (as "main").
pub fn layout_names() -> Vec<String> {
    names_in(&layout())
}

fn names_in(l: &Value) -> Vec<String> {
    let more = l["layouts"].as_array().into_iter().flatten().filter_map(|x| x["name"].as_str());
    std::iter::once("main").chain(more).map(str::to_string).collect()
}

/// The Macros package's macros by name (its macros.json).
pub fn macro_names() -> Vec<String> {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let text = std::fs::read_to_string(base.join("Cascade").join("macros").join("macros.json")).unwrap_or_default();
    let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    v["macros"].as_array().into_iter().flatten().filter_map(|m| m["name"].as_str()).map(str::to_string).collect()
}

/// Changes settings of the deck on the dashboard (if there is one), as
/// Settings types them in (outside a click, so straight to the layout).
pub fn set_deck(sets: &[(&str, Value)]) {
    let mut tiles = tiles();
    let Some(t) = tiles.iter_mut().find(|t| t.id == "deck") else { return };
    if sets.iter().all(|(k, v)| opt(&t.extra, k) == Some(v)) {
        return;
    }
    for (k, v) in sets {
        t.extra = with_opt(&t.extra, k, v.clone());
    }
    save(&tiles);
}

/// What a deck button works on, shortly (as the page names a key): an
/// app's file name, a website's host.
pub fn deck_value_name(code: i64, p: &str) -> String {
    let p = p.trim();
    match code {
        10 => {
            let last = p.trim_end_matches(['"', '\\', '/']).rsplit(['\\', '/']).next().unwrap_or(p);
            let lower = last.to_ascii_lowercase();
            let cut = [".exe", ".lnk", ".bat", ".cmd"].iter().find(|e| lower.ends_with(*e)).map_or(0, |e| e.len());
            last[..last.len() - cut].to_string()
        }
        11 => {
            let host = p.split_once("://").map_or(p, |(_, r)| r);
            let host = host.split(['/', '?', '#']).next().unwrap_or(host);
            host.strip_prefix("www.").unwrap_or(host).to_string()
        }
        16 if p == "main" => "Main".into(),
        _ => p.to_string(),
    }
}

/// A deck shows its buttons in use and one more (six at least).
pub fn deck_shown(extra: &Option<Value>) -> usize {
    let used = (1..=12)
        .filter(|n| {
            let def = if *n <= 4 { [1, 2, 5, 6][*n - 1] } else { 0 };
            opt(extra, &format!("b{n}")).and_then(Value::as_i64).unwrap_or(def) != 0
        })
        .max()
        .unwrap_or(0);
    (used + 1).clamp(6, 12)
}

/// The settings the dashboard's page knows for widget `id` (the board's
/// name): the same as its own editor offers (`SETTINGS` in dash.html).
pub fn options(id: &str) -> &'static [Opt] {
    const ON: Kind = Kind::Switch(Some(true));
    match id {
        "clock" => &[("seconds", "Seconds", Kind::Switch(Some(false))), ("date", "Date", ON)],
        "music" => &[("cover", "Blurred cover behind", ON), ("progress", "Progress bar", ON)],
        "system" => &[
            ("graph", "Graphs", ON),
            ("cpu", "CPU", ON),
            ("gpu_row", "GPU", ON),
            ("ram", "Memory", ON),
            ("net", "Network", Kind::Switch(None)),
            ("temps", "Temperatures", ON),
            GPU,
        ],
        "cpu" | "ram" | "net" => &[GRAPH],
        "gpu" => &[
            GRAPH,
            ("details", "Details", Kind::Pick(&[(0, "None"), (1, "1"), (2, "2"), (3, "3"), (4, "All")], 3)),
            GPU,
        ],
        "weather" => {
            &[("forecast", "Days ahead", ON), ("days", "How many days", Kind::Pick(&[(2, "2"), (3, "3"), (5, "5")], 5))]
        }
        "focus" | "timer" | "recycle" => &[BUTTONS],
        "printer" => &[("camera", "Camera", ON), ("temps", "Temperatures", ON)],
        "deck" => &[
            ("b1", "Button 1", Kind::Pick(DECK, 1)),
            ("b2", "Button 2", Kind::Pick(DECK, 2)),
            ("b3", "Button 3", Kind::Pick(DECK, 5)),
            ("b4", "Button 4", Kind::Pick(DECK, 6)),
            ("b5", "Button 5", Kind::Pick(DECK, 0)),
            ("b6", "Button 6", Kind::Pick(DECK, 0)),
            ("b7", "Button 7", Kind::Pick(DECK, 0)),
            ("b8", "Button 8", Kind::Pick(DECK, 0)),
            ("b9", "Button 9", Kind::Pick(DECK, 0)),
            ("b10", "Button 10", Kind::Pick(DECK, 0)),
            ("b11", "Button 11", Kind::Pick(DECK, 0)),
            ("b12", "Button 12", Kind::Pick(DECK, 0)),
        ],
        "blank" => &[],
        _ => &[ROWS, BUTTONS],
    }
}

/// A tile's setting `key`, from what else is on it (`Tile::extra`).
pub fn opt<'a>(extra: &'a Option<Value>, key: &str) -> Option<&'a Value> {
    extra.as_ref()?.get("opts")?.get(key)
}

/// What else is on a tile, with its setting `key` changed.
pub fn with_opt(extra: &Option<Value>, key: &str, v: Value) -> Option<Value> {
    let mut e = extra.clone().filter(Value::is_object).unwrap_or_else(|| json!({}));
    if !e["opts"].is_object() {
        e["opts"] = json!({});
    }
    e["opts"][key] = v;
    Some(e)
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

/// Which layout's tiles are showing: the main ones (None), or the place in
/// `layouts` of the one `using` names (Cascade's routines switch it).
fn showing(l: &Value) -> Option<usize> {
    let using = l["using"].as_str().filter(|u| *u != "main")?;
    l["layouts"].as_array()?.iter().position(|x| x["name"] == using)
}

/// The tiles showing, as they're kept.
fn shown(l: &Value) -> &Value {
    match showing(l) {
        Some(i) => &l["layouts"][i]["tiles"],
        None => &l["tiles"],
    }
}

fn tiles_in(l: &Value) -> Vec<Tile> {
    shown(l)
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| {
            let n = |k: &str| t[k].as_u64().unwrap_or(1).clamp(1, 4) as u8;
            Some(Tile { id: id_of(t)?, w: n("w"), h: n("h"), extra: extra_of(t) })
        })
        .collect()
}

/// How big a widget is when it's first put on the dashboard.
pub fn first_size(id: &str) -> (u8, u8) {
    match id {
        "music" | "calendar" | "notifications" | "phone" | "clipboard" | "files" | "printer" => (2, 2),
        "deck" => (2, 1),
        "system" | "clock" | "focus" | "timer" | "clocks" | "storage" => (2, 1),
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
    // The layout showing is the one changed; the rest (other layouts, which
    // one is showing) stays as it is.
    match showing(&l) {
        Some(i) => l["layouts"][i]["tiles"] = Value::Array(list),
        None => {
            if let Some(o) = l.as_object_mut() {
                o.insert("tiles".into(), Value::Array(list));
            }
        }
    }
    l
}

/// Puts `tiles` on the dashboard: the running package is asked (it saves
/// the file and the phone redraws); when nothing answers, the file is
/// written for it to read when it starts.
pub fn save(tiles: &[Tile]) {
    save_layout(with_tiles(layout(), tiles));
}

fn save_layout(l: Value) {
    {
        // Shown at once and kept, before the package has saved it: the file
        // as it is now is older than this. Once the file changes, what's in
        // it is read (the package's copy is the one that counts).
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        SAVING.fetch_add(1, Ordering::SeqCst);
        *cache = Some(Known { stamp: stamp_now(), layout: l.clone(), held: Some(Instant::now() + HOLD) });
    }
    // One at a time, in order, so a quick second change isn't overtaken by
    // the first.
    static SENDING: Mutex<()> = Mutex::new(());
    std::thread::spawn(move || {
        let _one = SENDING.lock().unwrap_or_else(|e| e.into_inner());
        if !post(&l) {
            let _ = std::fs::create_dir_all(home());
            // Whole or not at all, for whoever reads it meanwhile.
            let part = home().join("layout.settings.tmp");
            if std::fs::write(&part, serde_json::to_string_pretty(&l).unwrap_or_default()).is_ok() {
                let _ = std::fs::rename(&part, file());
            }
        }
        SAVING.fetch_sub(1, Ordering::SeqCst);
    });
}

/// The port the running copy serves on (it writes it when it starts).
fn port() -> u16 {
    std::fs::read_to_string(home().join("port")).ok().and_then(|p| p.trim().parse().ok()).unwrap_or(DEFAULT_PORT)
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
    fn deck_values_are_named_shortly() {
        assert_eq!(deck_value_name(10, "C:\\Program Files\\Spotify\\Spotify.exe"), "Spotify");
        assert_eq!(deck_value_name(10, "D:\\Games\\"), "Games");
        assert_eq!(deck_value_name(11, "https://www.youtube.com/watch?v=1"), "youtube.com");
        assert_eq!(deck_value_name(16, "main"), "Main");
        assert_eq!(deck_value_name(17, " notepad "), "notepad");
        let games = games_in(&json!([{"key": "steam:570", "name": "Dota 2"}, {"key": "epic:x", "name": "alan wake"}, {"name": "no key"}]));
        assert_eq!(games, vec![("epic:x".into(), "alan wake".into()), ("steam:570".into(), "Dota 2".into())]);
        assert_eq!(names_in(&json!({"layouts": [{"name": "Gaming"}]})), vec!["main", "Gaming"]);
        assert!(deck_ask(1).is_none());
        assert_eq!((deck_ask(9), deck_shown_as(9), deck_shown_as(11)), (Some(DeckAsk::App), 10, 11));
        assert_eq!(deck_ask(11), Some(DeckAsk::Text("Address", "https://\u{2026}")));
    }

    #[test]
    fn layouts_for_routines_are_kept() {
        let l = json!({
            "tiles": [{"kind": "clock"}],
            "layouts": [{"name": "Gaming", "tiles": [{"kind": "deck", "w": 2, "h": 1, "opts": {"b1": 1}}]}],
            "using": "Gaming"
        });
        let t = tiles_in(&l);
        assert_eq!(t.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["deck"]);
        let back = with_tiles(l.clone(), &[t[0].clone(), Tile { id: "printer".into(), w: 2, h: 2, extra: None }]);
        assert_eq!(back["using"], "Gaming");
        assert_eq!(back["tiles"], json!([{"kind": "clock"}]));
        assert_eq!(back["layouts"][0]["tiles"][0]["opts"]["b1"], 1);
        assert_eq!(back["layouts"][0]["tiles"][1]["kind"], "printer");
        // Showing the main tiles: those change, the others don't.
        let main = json!({"tiles": [], "layouts": [{"name": "Gaming", "tiles": [{"kind": "deck"}]}], "using": "main"});
        let back = with_tiles(main, &[Tile { id: "clock".into(), w: 2, h: 1, extra: None }]);
        assert_eq!(back["tiles"][0]["kind"], "clock");
        assert_eq!(back["layouts"][0]["tiles"][0]["kind"], "deck");
    }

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
    fn the_look_goes_both_ways() {
        let l = json!({"orientation": "portrait", "theme": "light", "clock24": true, "tiles": [{"kind": "clock"}]});
        let look = look_in(&l);
        assert_eq!(look, Look { portrait: true, theme: 2, clock24: true });
        assert_eq!(with_look(l.clone(), look), l);
        let back = with_look(l, Look { theme: 1, ..Look::default() });
        assert_eq!((&back["orientation"], &back["theme"]), (&json!("landscape"), &json!("black")));
        // The tiles stay.
        assert_eq!(back["tiles"], json!([{"kind": "clock"}]));
        assert_eq!(look_in(&json!({})), Look::default());
    }

    #[test]
    fn a_tiles_settings_change_one_at_a_time() {
        let e = with_opt(&None, "graph", false.into());
        assert_eq!(e, Some(json!({"opts": {"graph": false}})));
        let e = with_opt(&e, "gpu", 1.into());
        assert_eq!(opt(&e, "graph"), Some(&json!(false)));
        assert_eq!(opt(&e, "gpu"), Some(&json!(1)));
        assert_eq!(opt(&e, "net"), None);
    }

    /// The page reads every setting offered here.
    #[test]
    fn the_page_knows_the_settings() {
        let page = include_str!("../../packages/desk-dashboard/src/dash.html");
        for id in ["clock", "music", "system", "cpu", "gpu", "ram", "net", "weather", "focus", "files", "a.b"] {
            for (key, ..) in options(id) {
                assert!(page.contains(&format!("opt(t, \"{key}\"")), "{id}: {key}");
            }
        }
    }

    #[test]
    fn new_tiles_have_room() {
        assert_eq!(first_size("music"), (2, 2));
        assert_eq!(first_size("steam.friends"), (2, 1));
        assert_eq!(first_size("cpu"), (1, 1));
    }
}
