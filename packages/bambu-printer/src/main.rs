//! 3D printer: a Bambu Lab printer on your own network (a P2S, say) in
//! Cascade (see package.json and docs/packages.md):
//!
//! - its progress, time left and temperatures on a widgets panel card,
//! - a row in the open notch while it prints,
//! - and its camera, for the Desk dashboard's 3D printer tile.
//!
//! `printer` reads it the way Bambu Studio does in LAN mode (MQTT over TLS on
//! port 8883); `camera` turns its camera into pictures with FFmpeg, only
//! while someone watches. A small server on 127.0.0.1 gives the Desk
//! dashboard `/status` and `/cam`; its port and a key are in
//! `%APPDATA%\Cascade\bambu-printer\link.json`, and every ask needs the key.

#![windows_subsystem = "windows"]

mod camera;
mod printer;

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use kit::{Card, Ctx, Row};
use serde_json::{json, Value};

use camera::Camera;
use printer::{Printer, Want};

/// The card's id (package.json's `widgets`).
const CARD: &str = "print";

/// What the printer thread and the little server share.
#[derive(Default)]
struct Shared {
    /// The latest from the printer (`printer::summary`, or why not).
    latest: Mutex<Value>,
    /// When the Desk dashboard last asked: it's watching a printer tile.
    asked: Mutex<Option<Instant>>,
    /// No FFmpeg to be found (the camera can't run).
    no_ffmpeg: AtomicBool,
    camera: Arc<Camera>,
}

impl Shared {
    /// The latest, with the camera's word: null (fine), "ffmpeg" (none
    /// found), "off" (not set up) or why there's no picture.
    fn status(&self) -> Value {
        let mut v = self.latest.lock().unwrap().clone();
        if v.is_null() {
            v = json!({"online": false, "problem": "Connecting"});
        }
        let cam = if self.camera.ready() {
            json!(self.camera.problem.lock().unwrap().clone())
        } else if self.no_ffmpeg.load(Ordering::Relaxed) {
            json!("ffmpeg")
        } else {
            json!("off")
        };
        if let Some(o) = v.as_object_mut() {
            o.insert("camera".into(), cam);
        }
        v
    }

    /// The Desk dashboard asked in the last 15 seconds.
    fn watched(&self) -> bool {
        self.asked.lock().unwrap().is_some_and(|t| t.elapsed() < Duration::from_secs(15))
    }
}

struct App {
    shared: Arc<Shared>,
    printer: Sender<Want>,
    /// What the printer thread was last told: which printer, and to connect.
    told: (Option<Printer>, bool),
    fresh: Receiver<Value>,
    prints: kit::Jobs,
    /// The card last sent, so an unchanged one isn't sent again.
    sent: Option<Card>,
}

fn main() {
    let shared = Arc::new(Shared::default());
    let (ptx, prx) = mpsc::channel();
    let (ftx, fresh) = mpsc::channel();
    let to_shared = shared.clone();
    printer::run(prx, 8883, move |v| {
        *to_shared.latest.lock().unwrap() = v.clone();
        let _ = ftx.send(v);
    });
    serve(shared.clone());
    kit::run(App { shared, printer: ptx, told: (None, false), fresh, prints: kit::Jobs::default(), sent: None });
}

impl App {
    fn prints_in_notch(ctx: &Ctx) -> bool {
        ctx.opt("prints") != "false"
    }
}

impl kit::Service for App {
    fn read(&mut self, _widget: &str, _ctx: &Ctx) -> Card {
        let c = card_of(&self.shared.status());
        self.sent = Some(c.clone());
        c
    }

    fn tick(&mut self, ctx: &Ctx) -> Vec<(String, Card)> {
        let mut changed = false;
        while let Ok(v) = self.fresh.try_recv() {
            changed = true;
            let print = printer::job_of(&v).filter(|_| Self::prints_in_notch(ctx));
            self.prints.show(print.map(|j| ("print".to_string(), j)).into_iter().collect());
        }
        // Connected while anything shows it: the card on an open panel, a
        // dashboard tile, or the notch (all the time it's set up).
        let on = Self::prints_in_notch(ctx) || (ctx.open && ctx.on(CARD)) || self.shared.watched();
        if on != self.told.1 {
            self.told.1 = on;
            let _ = self.printer.send(Want::Shown(on));
        }
        if !changed || !ctx.on(CARD) {
            return Vec::new();
        }
        let c = card_of(&self.shared.status());
        if self.sent.as_ref().is_some_and(|s| *s == c) {
            return Vec::new();
        }
        self.sent = Some(c.clone());
        vec![(CARD.to_string(), c)]
    }

    fn options_changed(&mut self, ctx: &Ctx) {
        let p = Printer::from(ctx.opt("printer_ip"), ctx.opt("printer_serial"), ctx.opt("printer_code"));
        let ff = camera::find_ffmpeg(ctx.opt("ffmpeg"));
        self.shared.no_ffmpeg.store(ff.is_none(), Ordering::Relaxed);
        self.shared.camera.set_source(p.as_ref().zip(ff).map(|(p, f)| (p.camera_url(), f)));
        if p != self.told.0 {
            self.told.0 = p.clone();
            let _ = self.printer.send(Want::Printer(p));
        }
        if !Self::prints_in_notch(ctx) {
            self.prints.show(Vec::new());
        }
    }
}

const STATES: &[(&str, &str)] = &[
    ("IDLE", "Ready"),
    ("PREPARE", "Getting ready"),
    ("SLICING", "Slicing"),
    ("RUNNING", "Printing"),
    ("PAUSE", "Paused"),
    ("FINISH", "Done"),
    ("FAILED", "Failed"),
];

/// The panel's card for a status.
fn card_of(s: &Value) -> Card {
    if s["online"] != true {
        let why = s["problem"].as_str().unwrap_or("Not connected");
        if why == "Connecting" {
            return Card { empty: "Connecting to the printer\u{2026}".into(), ..Default::default() };
        }
        if why == "Not set up" {
            return Card::problem("Add the printer's IP address, serial number and access code in Set up", true);
        }
        return Card::problem(why, false);
    }
    let state = s["state"].as_str().unwrap_or("");
    let word = STATES.iter().find(|(k, _)| *k == state).map_or("Connected", |(_, w)| w);
    let busy = matches!(state, "RUNNING" | "PAUSE" | "PREPARE" | "SLICING");
    let name = s["name"].as_str().unwrap_or("").trim().trim_end_matches(".3mf").trim_end_matches(".gcode");
    let mut c = Card {
        title: if !name.is_empty() && (busy || state == "FINISH" || state == "FAILED") { name.to_string() } else { String::new() },
        ..Default::default()
    };
    let percent = s["percent"].as_f64();
    if busy || state == "FINISH" {
        c.value = format!("{:.0}%", percent.unwrap_or(if state == "FINISH" { 100.0 } else { 0.0 }));
        c.badge = word.to_string();
    } else {
        c.value = word.to_string();
    }
    c.tone = match state {
        "FAILED" => "bad",
        "PAUSE" => "warn",
        "FINISH" => "good",
        _ => "",
    }
    .into();
    let mut sub = Vec::new();
    if busy {
        if let Some(m) = s["left"].as_f64() {
            sub.push(format!("{} left", minutes(m)));
        }
        if let Some(n) = s["layers"].as_f64().filter(|&n| n > 0.0) {
            sub.push(format!("Layer {} of {n}", s["layer"].as_f64().unwrap_or(0.0)));
        }
    }
    c.sub = sub.join(" \u{b7} ");
    if let Some(e) = s["error"].as_f64() {
        let x = format!("{:08X}", e as u64);
        c.error = format!("The printer needs you: error {}-{}", &x[..4], &x[4..]);
    }
    let temp = |label: &str, now: &str, to: &str| {
        let v = s[now].as_f64()?;
        let mut r = Row::new(label).value(format!("{v:.0}\u{b0}"));
        if let Some(t) = s[to].as_f64().filter(|&t| t > 0.0) {
            r = r.under(format!("Heading for {t:.0}\u{b0}"));
        }
        Some(r)
    };
    c.rows = [temp("Nozzle", "nozzle", "nozzle_to"), temp("Bed", "bed", "bed_to"), temp("Chamber", "chamber", "")]
        .into_iter()
        .flatten()
        .collect();
    c
}

fn minutes(m: f64) -> String {
    let m = m.max(0.0).round() as u64;
    match (m / 60, m % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

// ------------------------------------------------------------- the server --

/// Where the Desk dashboard finds this: `%APPDATA%\Cascade\bambu-printer`.
fn home() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("Cascade").join("bambu-printer")
}

/// A key nobody else can guess, for this run.
fn new_key() -> String {
    use std::hash::{BuildHasher, Hasher};
    let part = || {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
        h.write_u32(std::process::id());
        h.finish()
    };
    format!("{:016x}{:016x}", part(), part())
}

/// `/status` and `/cam` on 127.0.0.1 (a port Windows picks), each with the key.
fn serve(shared: Arc<Shared>) {
    let Ok(listener) = TcpListener::bind(("127.0.0.1", 0)) else {
        kit::log("couldn't start the camera's server");
        return;
    };
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
    let key = new_key();
    let _ = std::fs::create_dir_all(home());
    let _ = std::fs::write(home().join("link.json"), json!({"port": port, "key": key}).to_string());
    // The working folder too: a program started from here must not keep the
    // package's own folder busy (Cascade couldn't update it).
    let _ = std::env::set_current_dir(home());
    std::thread::spawn(move || {
        for s in listener.incoming().flatten() {
            let (shared, key) = (shared.clone(), key.clone());
            std::thread::spawn(move || {
                let _ = answer(s, &shared, &key);
            });
        }
    });
}

/// The request's path and query, if it's a GET with our key.
pub fn asked_for(head: &str, key: &str) -> Option<String> {
    let line = head.lines().next()?;
    let mut bits = line.split(' ');
    if bits.next()? != "GET" {
        return None;
    }
    let target = bits.next()?;
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let ok = query.split('&').any(|kv| kv.strip_prefix("k=") == Some(key));
    ok.then(|| path.to_string())
}

fn answer(mut s: TcpStream, shared: &Arc<Shared>, key: &str) -> std::io::Result<()> {
    let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
    let mut head = Vec::new();
    let mut b = [0u8; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") && head.len() < 8192 {
        let n = s.read(&mut b)?;
        if n == 0 {
            break;
        }
        head.extend_from_slice(&b[..n]);
    }
    let head = String::from_utf8_lossy(&head);
    match asked_for(&head, key).as_deref() {
        Some("/status") => {
            *shared.asked.lock().unwrap() = Some(Instant::now());
            let body = shared.status().to_string();
            write!(
                s,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
        }
        Some("/cam") => {
            *shared.asked.lock().unwrap() = Some(Instant::now());
            shared.camera.serve(s)
        }
        Some(_) => s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
        None => s.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn needs_the_key() {
        assert_eq!(asked_for("GET /status?k=abc HTTP/1.1\r\n", "abc").as_deref(), Some("/status"));
        assert_eq!(asked_for("GET /cam?x=1&k=abc HTTP/1.1\r\n", "abc").as_deref(), Some("/cam"));
        assert_eq!(asked_for("GET /status HTTP/1.1\r\n", "abc"), None);
        assert_eq!(asked_for("GET /status?k=abcd HTTP/1.1\r\n", "abc"), None);
        assert_eq!(asked_for("POST /status?k=abc HTTP/1.1\r\n", "abc"), None);
    }

    #[test]
    fn cards() {
        let c = card_of(&json!({"online": true, "state": "RUNNING", "percent": 42.0, "left": 83.0, "name": "Benchy.3mf",
            "layer": 34.0, "layers": 120.0, "nozzle": 219.6, "nozzle_to": 220.0, "bed": 55.0, "bed_to": 55.0}));
        assert_eq!(c.title, "Benchy");
        assert_eq!(c.value, "42%");
        assert_eq!(c.badge, "Printing");
        assert_eq!(c.sub, "1 h 23 min left \u{b7} Layer 34 of 120");
        assert_eq!(c.rows.len(), 2);
        assert_eq!(c.rows[0].value, "220\u{b0}");
        let idle = card_of(&json!({"online": true, "state": "IDLE", "nozzle": 30.0}));
        assert_eq!((idle.value.as_str(), idle.title.as_str()), ("Ready", ""));
        let unset = card_of(&json!({"online": false, "problem": "Not set up"}));
        assert!(unset.setup);
        let err = card_of(&json!({"online": true, "state": "PAUSE", "error": 50348044.0}));
        assert_eq!(err.error, "The printer needs you: error 0300-400C");
        assert_eq!(err.tone, "warn");
    }
}
