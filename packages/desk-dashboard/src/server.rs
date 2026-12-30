//! The dashboard's web server: the page the phone shows, and its live feed.
//!
//! It listens on 127.0.0.1 only (the phone reaches it through `adb
//! reverse`, nothing on the network can), and answers only requests whose
//! Host is localhost, so a web page can't reach it by a DNS trick. Commands
//! (POST /do) need the X-Desk-Dash header, which a page on another site
//! can't send without asking first, and nobody answers that ask.
//!
//! - `GET /`: the dashboard (`/?edit` to change it, from the PC).
//! - `GET /events`: Server-Sent Events: `state` first (everything), then
//!   `media`, `stats`, `weather`, `card`, `list`, `layout`, `phone` as they
//!   change. While at least one page listens, the dashboard is showing.
//! - `GET /art/<key>.png`: the album art.
//! - `GET /printer/cam`: the printer's camera, as MJPEG, from the 3D printer package (`bambu`).
//! - `POST /do`: `{"do": "media", "key": "next"}`, `{"do": "press", "card":
//!   "discord.voice", "action": "mute"}`, `{"do": "screen", "on": true}`,
//!   `{"do": "open"}`, `{"do": "layout", "layout": {…}}`, `{"do": "deck",
//!   "what": "clip"}` (a deck button: clip, shot, record, mark, mic,
//!   play-pause, next, previous, or game with `"game": "steam:570"`),
//!   `{"do": "use", "layout": "Gaming"}` (show one of the layouts; "main"
//!   is the first; Cascade's routines call this).

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};


const PAGE: &str = include_str!("dash.html");

/// What the page asked for.
#[derive(Debug, PartialEq)]
pub enum Cmd {
    Media(String),
    Press(String, String),
    Screen(bool),
    Open,
    Layout(Value),
    /// A deck button: what it does, and the game it starts.
    Deck(String, Option<String>),
    /// Show this layout ("main" or one of `layouts`).
    Use(String),
    /// Key `n` of the deck tile at this place among the tiles showing.
    Key(usize, usize),
    /// A tap on the phone's screen at this point (its pixels, as it's
    /// turned now): the page asks for one to go full screen by itself, as a
    /// browser only goes full screen after a touch.
    Tap(u32, u32),
}

/// What the server tells the rest of the package.
#[derive(Debug)]
pub enum Note {
    Cmd(Cmd),
    /// How many pages are listening now.
    Listening(usize),
}

/// Everything the page shows, as it is now.
#[derive(Default)]
pub struct State {
    pub media: Value,
    /// The album art's key and PNG.
    pub art: Option<(String, Vec<u8>)>,
    pub stats: Value,
    pub weather: Value,
    pub list: Value,
    pub cards: BTreeMap<String, Value>,
    pub layout: Value,
    pub phone: Value,
    pub printer: Value,
    /// The games a deck button can start: `[{key, name}]`.
    pub games: Value,
    /// The microphone: true muted, false on, null not known.
    pub mic: Value,
    /// Cascade's game clips can save clips, record and bookmark: null not known.
    pub clips: Value,
    /// The Macros package's macros by name: null when it isn't on.
    pub macros: Value,
}

impl State {
    fn everything(&self) -> Value {
        json!({
            "media": self.media, "stats": self.stats, "weather": self.weather, "list": self.list,
            "cards": self.cards, "layout": self.layout, "phone": self.phone,
            "printer": self.printer, "games": self.games, "mic": self.mic, "clips": self.clips, "macros": self.macros,
        })
    }
}

/// The server's shared parts: what's shown, and the pages listening.
pub struct Hub {
    pub state: Mutex<State>,
    clients: Mutex<Vec<Sender<String>>>,
    notes: Sender<Note>,
    port: u16,
}

impl Hub {
    pub fn new(notes: Sender<Note>, port: u16) -> Arc<Hub> {
        Arc::new(Hub { state: Mutex::default(), clients: Mutex::default(), notes, port })
    }

    /// Changes the state and tells every page (`event` with `data`).
    pub fn tell(&self, event: &str, data: &Value) {
        let msg = format!("event: {event}\ndata: {data}\n\n");
        let mut c = self.clients.lock().unwrap();
        let before = c.len();
        c.retain(|tx| tx.send(msg.clone()).is_ok());
        if c.len() != before {
            let _ = self.notes.send(Note::Listening(c.len()));
        }
    }
}

/// Starts serving on 127.0.0.1:`port` (a thread per connection).
pub fn start(hub: Arc<Hub>) -> std::io::Result<()> {
    let l = TcpListener::bind(("127.0.0.1", hub.port))?;
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let hub = hub.clone();
            std::thread::spawn(move || {
                let _ = serve(&hub, s);
            });
        }
    });
    Ok(())
}

/// A request's line and the headers that matter.
#[derive(Debug, Default, PartialEq)]
pub struct Req {
    pub method: String,
    pub path: String,
    pub host: String,
    pub length: usize,
    pub ours: bool,
}

pub fn read_head(r: &mut impl BufRead) -> Option<Req> {
    let mut line = String::new();
    r.read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace();
    let mut req = Req { method: parts.next()?.into(), path: parts.next()?.into(), ..Default::default() };
    loop {
        line.clear();
        if r.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let l = line.trim_end();
        if l.is_empty() {
            return Some(req);
        }
        let (k, v) = l.split_once(':')?;
        match k.trim().to_ascii_lowercase().as_str() {
            "host" => req.host = v.trim().to_ascii_lowercase(),
            "content-length" => req.length = v.trim().parse().ok()?,
            "x-desk-dash" => req.ours = true,
            _ => {}
        }
    }
}

/// Only this PC's own names (no DNS rebinding).
pub fn host_ok(host: &str, port: u16) -> bool {
    host == format!("localhost:{port}") || host == format!("127.0.0.1:{port}")
}

fn reply(s: &mut TcpStream, status: &str, kind: &str, body: &[u8]) -> std::io::Result<()> {
    write!(
        s,
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    s.write_all(body)
}

fn serve(hub: &Hub, mut s: TcpStream) -> std::io::Result<()> {
    s.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut r = BufReader::new(s.try_clone()?);
    let Some(req) = read_head(&mut r) else { return Ok(()) };
    if !host_ok(&req.host, hub.port) {
        return reply(&mut s, "403 Forbidden", "text/plain", b"Only from this PC");
    }
    let path = req.path.split('?').next().unwrap_or("");
    match (req.method.as_str(), path) {
        ("GET", "/") => reply(&mut s, "200 OK", "text/html; charset=utf-8", PAGE.as_bytes()),
        ("GET", "/manifest.json") => {
            let m = json!({
                "name": "Desk dashboard", "short_name": "Dashboard", "start_url": "/",
                "display": "fullscreen", "orientation": "landscape",
                "background_color": "#000000", "theme_color": "#000000",
                "icons": [{"src": "/icon.svg", "sizes": "any", "type": "image/svg+xml"}],
            });
            reply(&mut s, "200 OK", "application/manifest+json", m.to_string().as_bytes())
        }
        ("GET", "/icon.svg") => reply(&mut s, "200 OK", "image/svg+xml", ICON.as_bytes()),
        ("GET", "/events") => events(hub, s),
        ("GET", "/printer/cam") => crate::bambu::camera(s),
        ("GET", p) if p.starts_with("/art/") => {
            let key = p.trim_start_matches("/art/").trim_end_matches(".png");
            let png = hub.state.lock().unwrap().art.as_ref().filter(|(k, _)| k == key).map(|(_, png)| png.clone());
            match png {
                Some(png) => {
                    write!(
                        s,
                        "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nCache-Control: max-age=86400\r\nConnection: close\r\n\r\n",
                        png.len()
                    )?;
                    s.write_all(&png)
                }
                None => reply(&mut s, "404 Not Found", "text/plain", b"No such art"),
            }
        }
        ("POST", "/do") => {
            if !req.ours {
                return reply(&mut s, "403 Forbidden", "text/plain", b"Missing X-Desk-Dash");
            }
            if req.length > 256 * 1024 {
                return reply(&mut s, "413 Payload Too Large", "text/plain", b"Too big");
            }
            let mut body = vec![0u8; req.length];
            r.read_exact(&mut body)?;
            match serde_json::from_slice::<Value>(&body).ok().and_then(|v| parse_cmd(&v)) {
                Some(cmd) => {
                    let _ = hub.notes.send(Note::Cmd(cmd));
                    reply(&mut s, "200 OK", "application/json", b"{\"ok\":true}")
                }
                None => reply(&mut s, "400 Bad Request", "text/plain", b"Unknown command"),
            }
        }
        _ => reply(&mut s, "404 Not Found", "text/plain", b"Not here"),
    }
}

pub fn parse_cmd(v: &Value) -> Option<Cmd> {
    let str_of = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
    Some(match v.get("do")?.as_str()? {
        "media" => Cmd::Media(str_of("key")?),
        "press" => Cmd::Press(str_of("card")?, str_of("action")?),
        "screen" => Cmd::Screen(v.get("on")?.as_bool()?),
        "tap" => {
            let at = |k: &str| v.get(k)?.as_f64().filter(|n| (1.0..10000.0).contains(n)).map(|n| n as u32);
            Cmd::Tap(at("x")?, at("y")?)
        }
        "open" => Cmd::Open,
        "layout" => Cmd::Layout(v.get("layout")?.clone()).filter_layout()?,
        "deck" => {
            let what = str_of("what")?;
            const DOES: &[&str] = &["clip", "shot", "record", "mark", "mic", "play-pause", "next", "previous", "game"];
            if !DOES.contains(&what.as_str()) {
                return None;
            }
            let game = str_of("game").filter(|g| g.len() <= 80);
            if what == "game" && game.is_none() {
                return None;
            }
            Cmd::Deck(what, game)
        }
        "key" => {
            let num = |k: &str| v.get(k)?.as_u64().map(|n| n as usize);
            Cmd::Key(num("tile").filter(|&t| t < 64)?, num("n").filter(|n| (1..=12).contains(n))?)
        }
        "use" => Cmd::Use(str_of("layout").filter(|n| !n.trim().is_empty() && n.len() <= 32)?),
        _ => return None,
    })
}

impl Cmd {
    fn filter_layout(self) -> Option<Cmd> {
        match &self {
            Cmd::Layout(l) if !l.is_object() => None,
            _ => Some(self),
        }
    }
}

/// A page listening: everything first, then each change, and a ping every
/// 10 seconds so a page that went away (the phone's screen went off) is
/// noticed.
fn events(hub: &Hub, mut s: TcpStream) -> std::io::Result<()> {
    s.write_all(
        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\nConnection: keep-alive\r\n\r\nretry: 2000\n\n",
    )?;
    let (tx, rx) = mpsc::channel::<String>();
    {
        let first = hub.state.lock().unwrap().everything();
        s.write_all(format!("event: state\ndata: {first}\n\n").as_bytes())?;
        let mut c = hub.clients.lock().unwrap();
        c.push(tx);
        let _ = hub.notes.send(Note::Listening(c.len()));
    }
    let _ = s.set_nodelay(true);
    loop {
        let msg = match rx.recv_timeout(Duration::from_secs(10)) {
            Ok(m) => m,
            Err(RecvTimeoutError::Timeout) => ": ping\n\n".to_string(),
            Err(RecvTimeoutError::Disconnected) => break,
        };
        if s.write_all(msg.as_bytes()).and_then(|_| s.flush()).is_err() {
            break;
        }
    }
    // Gone: dropping `rx` makes the next `tell` (or this) count it out.
    drop(rx);
    hub.tell("ping", &Value::Null);
    Ok(())
}

const ICON: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 96 96"><rect width="96" height="96" rx="22" fill="#111"/><rect x="14" y="28" width="68" height="40" rx="8" fill="none" stroke="#fff" stroke-width="5"/><circle cx="34" cy="48" r="7" fill="#4cc2ff"/><rect x="48" y="42" width="22" height="5" rx="2.5" fill="#fff"/><rect x="48" y="51" width="14" height="5" rx="2.5" fill="#888"/></svg>"##;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_requests() {
        let mut r = std::io::Cursor::new(
            "POST /do HTTP/1.1\r\nHost: LOCALHOST:8777\r\nContent-Length: 12\r\nX-Desk-Dash: 1\r\n\r\n{\"do\":\"open\"}",
        );
        let req = read_head(&mut r).unwrap();
        assert_eq!(req.method, "POST");
        assert_eq!(req.path, "/do");
        assert_eq!(req.length, 12);
        assert!(req.ours);
        assert!(host_ok(&req.host, 8777));
        assert!(!host_ok("evil.example:8777", 8777));
        assert!(!host_ok("localhost:8778", 8777));
    }

    #[test]
    fn reads_commands() {
        assert_eq!(parse_cmd(&json!({"do": "media", "key": "next"})), Some(Cmd::Media("next".into())));
        assert_eq!(
            parse_cmd(&json!({"do": "press", "card": "discord.voice", "action": "mute"})),
            Some(Cmd::Press("discord.voice".into(), "mute".into()))
        );
        assert_eq!(parse_cmd(&json!({"do": "screen", "on": false})), Some(Cmd::Screen(false)));
        assert_eq!(parse_cmd(&json!({"do": "tap", "x": 800.4, "y": 360})), Some(Cmd::Tap(800, 360)));
        assert_eq!(parse_cmd(&json!({"do": "tap", "x": -5, "y": 360})), None);
        assert_eq!(parse_cmd(&json!({"do": "tap", "x": 800})), None);
        assert_eq!(parse_cmd(&json!({"do": "key", "tile": 2, "n": 12})), Some(Cmd::Key(2, 12)));
        assert_eq!(parse_cmd(&json!({"do": "key", "tile": 2, "n": 13})), None);
        assert_eq!(parse_cmd(&json!({"do": "layout", "layout": []})), None);
        assert_eq!(parse_cmd(&json!({"do": "format c:"})), None);
        assert_eq!(parse_cmd(&json!({"do": "deck", "what": "clip"})), Some(Cmd::Deck("clip".into(), None)));
        assert_eq!(
            parse_cmd(&json!({"do": "deck", "what": "game", "game": "steam:570"})),
            Some(Cmd::Deck("game".into(), Some("steam:570".into())))
        );
        assert_eq!(parse_cmd(&json!({"do": "deck", "what": "game"})), None);
        assert_eq!(parse_cmd(&json!({"do": "deck", "what": "calc.exe"})), None);
        assert_eq!(parse_cmd(&json!({"do": "use", "layout": "Gaming"})), Some(Cmd::Use("Gaming".into())));
        assert_eq!(parse_cmd(&json!({"do": "use", "layout": ""})), None);
    }
}
