//! Desk dashboard: an Android phone plugged into the PC, as a dashboard
//! beside it (see package.json and docs/packages.md).
//!
//! It runs in Cascade's background (a host package) and:
//! - keeps adb's server going and hears phones come and go (`adb`),
//! - turns the phone's screen on and off with the PC (Cascade's `power`
//!   lines: sleep, wake, shutdown, the monitors, locking),
//! - serves the dashboard page on localhost and passes it to the phone over
//!   USB or Wi-Fi (`server`, `wifi_thread`), fed with what Cascade shares: what's playing, stats,
//!   the weather and other packages' cards,
//! - shows a card in the widgets panel to turn the screen on or off, open
//!   the dashboard on the phone or change its layout.
//!
//! - shows a Bambu Lab printer's progress and camera from the 3D printer
//!   package (`bambu`), and has deck buttons that save clips, take screenshots, mute the
//!   microphone (Cascade's `controls`) or start a game (`games`).
//!
//! Run with `--on`, `--off` or `--edit` (its Start entries), or `--layout
//! <name>` (show one of its layouts; `main` is the first), it asks the copy
//! running in the background to do that, through the same server.

#![windows_subsystem = "windows"]

mod adb;
mod bambu;
mod deck;
mod games;
mod macros;
mod png;
mod server;

use std::collections::HashMap;
use std::io::{BufRead, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use kit::{Card, Row, Said};
use serde_json::{json, Value};

use adb::Device;
use server::{Cmd, Hub, Note};

const DEFAULT_PORT: u16 = 8777;
/// The port the phone's adbd listens on over Wi-Fi once set up over USB.
const TCP_PORT: u16 = 5555;

/// Everything the main loop hears.
enum Ev {
    Cascade(Said),
    Server(Note),
    /// adb's devices now, or why adb isn't there.
    Devices(Vec<Device>),
    AdbProblem(String),
    /// The phone's screen: on, off, or couldn't tell.
    Screen(String, Option<bool>),
    CpuTemp(Option<f32>),
    /// The printer, as the 3D printer package says (or why not).
    Printer(Value),
    /// The games found (`games::scan`).
    Games(Vec<games::Game>),
    /// Cascade's word on the microphone (`mic muted` / `mic on`).
    Mic(bool),
    /// Whether Cascade's game clips can clip (`clips on` / `clips off`).
    Clips(bool),
    /// The Macros package's macros, by name (None: it isn't on).
    Macros(Option<Vec<String>>),
}

/// Jobs for the phone's thread (adb commands, one at a time).
enum Job {
    /// It just connected: keep it awake on USB, pass it the dashboard, and
    /// maybe wake it and open the page.
    Prepare {
        serial: String,
        port: u16,
        wake: bool,
        open: bool,
    },
    On(String),
    /// A touch at this point, for the page to go full screen.
    Tap(String, u32, u32),
    /// Off (a sleep or shutdown skips the line: `adb::sleep_now`).
    Off(String),
    Open(String, u16),
    Query(String),
}

/// Jobs for the Wi-Fi thread (slow ones: connecting can take seconds).
enum WifiJob {
    /// This phone is on USB: note its Wi-Fi address, have adbd listen there
    /// too (`adb tcpip`), and connect to it, so unplugging it changes nothing.
    Wired(String),
    /// No phone: look for it on Wi-Fi (its address, or mDNS). The wireless
    /// ones adb has gone offline on, to drop first.
    Look(Vec<String>),
    /// The pairing code typed in Settings (Wireless debugging, Android 11 and later).
    Pair(String),
    /// Wi-Fi was turned off: let go of it (and of adbd's port, when on USB).
    Forget(Option<String>),
}

fn main() {
    // Not the package's own folder: adb's server, started from here, stays
    // running and would keep that folder busy, and Cascade couldn't update it.
    let _ = std::fs::create_dir_all(adb::home());
    let _ = std::env::set_current_dir(adb::home());
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--on") => return ask_running(json!({"do": "screen", "on": true})),
        Some("--off") => return ask_running(json!({"do": "screen", "on": false})),
        Some("--layout") => {
            let name = args.get(1).map_or("main", String::as_str);
            return ask_running(json!({"do": "use", "layout": name}));
        }
        Some("--edit") => {
            if let Some(port) = running_port() {
                open_url(&format!("http://localhost:{port}/?edit"));
            }
            return;
        }
        _ => {}
    }
    App::run();
}

struct App {
    tx: Sender<Ev>,
    opts: HashMap<String, String>,
    hub: Arc<Hub>,
    port: u16,
    jobs: Sender<Job>,
    wifi_jobs: Sender<WifiJob>,
    /// A Look is under way, and when the last began.
    wifi_busy: Arc<AtomicBool>,
    wifi_at: Instant,
    /// The phone that went last, and when (back soon, as when it moves
    /// between USB and Wi-Fi, it isn't opened on the page again).
    lost: Option<(String, Instant)>,
    /// The PC is on and awake (so the phone's screen should be too).
    pc_on: bool,
    devices: Vec<Device>,
    adb_problem: Option<String>,
    /// The phone in use, once it's ready, and whether it's been prepared
    /// since it connected.
    phone: Option<Device>,
    prepared: bool,
    screen: Option<bool>,
    listening: usize,
    showing: bool,
    layout: Value,
    watching: Vec<String>,
    /// LibreHardwareMonitor's reading, when asked for.
    cpu_temp: Option<f32>,
    temp_busy: Arc<AtomicBool>,
    temp_at: Instant,
    /// adb's thread is running (it ends when adb couldn't be had: Try again starts it again).
    adb_alive: Arc<AtomicBool>,
    /// The panel's card as last sent (so it's only sent on a change).
    sent: String,
    /// A printer tile can be seen: the 3D printer package is asked how it's
    /// doing (`bambu::watch`).
    printer_on: Arc<AtomicBool>,
    /// The games found (looked for again when a page opens, at most once a minute).
    games: Vec<games::Game>,
    games_at: Option<Instant>,
    /// The last tap sent for the page to go full screen.
    tapped_at: Option<Instant>,
}

impl App {
    fn run() {
        let (tx, rx) = mpsc::channel::<Ev>();
        listen_cascade(tx.clone());
        // Cascade sends the options first: wait for them (the port among them).
        let mut opts = HashMap::new();
        let mut early = Vec::new();
        let until = Instant::now() + Duration::from_millis(600);
        while let Some(left) = until.checked_duration_since(Instant::now()) {
            match rx.recv_timeout(left) {
                Ok(Ev::Cascade(Said::Option(k, v))) => {
                    opts.insert(k, v);
                }
                Ok(Ev::Cascade(Said::Quit)) => return,
                Ok(other) => {
                    early.push(other);
                    break;
                }
                Err(_) => break,
            }
        }
        let port = port_of(&opts);
        let (ntx, nrx) = mpsc::channel::<Note>();
        let hub = Hub::new(ntx, port);
        let fwd = tx.clone();
        std::thread::spawn(move || {
            for n in nrx {
                if fwd.send(Ev::Server(n)).is_err() {
                    return;
                }
            }
        });
        let wifi_busy = Arc::new(AtomicBool::new(false));
        let printer_on = Arc::new(AtomicBool::new(false));
        let fwd = tx.clone();
        bambu::watch(printer_on.clone(), move |v| {
            let _ = fwd.send(Ev::Printer(v));
        });
        let mut app = App {
            tx: tx.clone(),
            jobs: phone_thread(tx.clone()),
            wifi_jobs: wifi_thread(wifi_busy.clone()),
            wifi_busy,
            wifi_at: Instant::now(),
            lost: None,
            opts,
            hub: hub.clone(),
            port,
            pc_on: true,
            devices: Vec::new(),
            adb_problem: None,
            phone: None,
            prepared: false,
            screen: None,
            listening: 0,
            showing: false,
            layout: load_layout(),
            watching: Vec::new(),
            cpu_temp: None,
            temp_busy: Arc::new(AtomicBool::new(false)),
            temp_at: Instant::now(),
            adb_alive: Arc::new(AtomicBool::new(false)),
            sent: String::new(),
            printer_on,
            games: Vec::new(),
            games_at: None,
            tapped_at: None,
        };
        if let Err(e) = server::start(hub) {
            kit::log(&format!("couldn't serve on port {port} ({e})"));
            kit::popup("problem", &format!("Desk dashboard: port {port} is in use. Pick another in its settings."));
        } else {
            remember_port(port);
        }
        app.hub.state.lock().unwrap().layout = app.layout.clone();
        app.watch_layout();
        app.show_printer();
        app.find_games();
        kit::say("do mic-state");
        app.start_adb();
        app.send_card();
        for ev in early {
            app.on(ev);
        }
        loop {
            match rx.recv_timeout(Duration::from_secs(1)) {
                Ok(Ev::Cascade(Said::Quit)) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(ev) => app.on(ev),
                Err(RecvTimeoutError::Timeout) => {}
            }
            app.tick();
        }
        app.hub.tell("bye", &Value::Null);
    }

    /// Starts adb's thread, unless it's running.
    fn start_adb(&mut self) {
        if !self.adb_alive.swap(true, Ordering::AcqRel) {
            adb_thread(self.tx.clone(), self.opt("adb").to_string(), self.adb_alive.clone());
        }
    }

    fn opt(&self, k: &str) -> &str {
        self.opts.get(k).map_or("", |v| v.trim())
    }

    fn toggle(&self, k: &str, default: bool) -> bool {
        match self.opt(k) {
            "" => default,
            v => v == "true",
        }
    }

    fn wifi(&self) -> bool {
        self.toggle("wifi", false)
    }

    fn on(&mut self, ev: Ev) {
        match ev {
            Ev::Cascade(s) => self.on_cascade(s),
            Ev::Server(Note::Listening(n)) => {
                if n > self.listening {
                    self.find_games();
                    // The deck's macros, for its settings (on a thread: it asks another package).
                    let tx = self.tx.clone();
                    std::thread::spawn(move || {
                        let _ = tx.send(Ev::Macros(macros::names()));
                    });
                }
                self.listening = n;
                let showing = n > 0;
                if showing != self.showing {
                    self.showing = showing;
                    kit::showing(showing);
                    if !showing {
                        self.cpu_temp = None;
                    }
                    self.show_printer();
                }
            }
            Ev::Server(Note::Cmd(c)) => self.on_cmd(c),
            Ev::Devices(list) => {
                self.adb_problem = None;
                self.devices = list;
                self.pick_phone();
            }
            Ev::AdbProblem(why) => {
                self.adb_problem = Some(why);
                self.devices.clear();
                self.pick_phone();
            }
            Ev::Screen(serial, on) => {
                if self.phone.as_ref().is_some_and(|p| p.serial == serial) {
                    self.screen = on;
                    self.tell_phone();
                }
            }
            Ev::CpuTemp(t) => self.cpu_temp = t,
            Ev::Printer(v) => {
                // Only a change goes to the page (it's asked every 2 seconds).
                let mut st = self.hub.state.lock().unwrap();
                if st.printer != v {
                    st.printer = v.clone();
                    drop(st);
                    self.hub.tell("printer", &v);
                }
            }
            Ev::Games(list) => {
                let v: Value = list.iter().map(games::Game::json).collect();
                self.games = list;
                self.hub.state.lock().unwrap().games = v.clone();
                self.hub.tell("games", &v);
                // For Cascade's Settings, which picks a deck button's game too.
                let (dir, text) = (adb::home(), v.to_string());
                let part = dir.join("games.json.tmp");
                if std::fs::create_dir_all(&dir).is_ok() && std::fs::write(&part, text).is_ok() {
                    let _ = std::fs::rename(&part, dir.join("games.json"));
                }
            }
            Ev::Mic(muted) => {
                self.hub.state.lock().unwrap().mic = json!(muted);
                self.hub.tell("mic", &json!(muted));
            }
            Ev::Macros(names) => {
                let v = json!(names);
                let mut st = self.hub.state.lock().unwrap();
                if st.macros != v {
                    st.macros = v.clone();
                    drop(st);
                    self.hub.tell("macros", &v);
                }
            }
            Ev::Clips(on) => {
                self.hub.state.lock().unwrap().clips = json!(on);
                self.hub.tell("clips", &json!(on));
            }
        }
    }

    fn on_cascade(&mut self, s: Said) {
        match s {
            Said::Option(k, v) => {
                let was = (self.opt("model").to_string(), self.port);
                let adb = k == "adb" && self.opt("adb") != v.trim();
                let wifi_was = self.wifi();
                let pair = (k == "pair" && !v.trim().is_empty()).then(|| v.trim().to_string());
                self.opts.insert(k, v);
                if let Some(code) = pair {
                    let _ = self.wifi_jobs.send(WifiJob::Pair(code));
                }
                if wifi_was != self.wifi() {
                    let wired = self.phone.as_ref().filter(|p| !p.wireless()).map(|p| p.serial.clone());
                    let _ = self.wifi_jobs.send(match (self.wifi(), wired) {
                        (true, Some(s)) => WifiJob::Wired(s),
                        (true, None) => WifiJob::Look(Vec::new()),
                        (false, wired) => WifiJob::Forget(wired),
                    });
                }
                // Another adb.exe: try again with it.
                if adb && !self.adb_alive.load(Ordering::Acquire) {
                    self.start_adb();
                }
                // A new model picks the phone again; a new port needs a restart.
                if was.0 != self.opt("model") {
                    self.pick_phone();
                }
                let port = port_of(&self.opts);
                if port != was.1 && !self.opts.is_empty() {
                    kit::popup("info", "Desk dashboard uses the new port after Cascade restarts.");
                }
            }
            Said::Widgets(_) | Said::Panel(_) | Said::Refresh(_) => {
                self.sent.clear();
                if let Some(p) = &self.phone {
                    let _ = self.jobs.send(Job::Query(p.serial.clone()));
                }
                self.send_card();
            }
            Said::Click(_, action) => match action.as_str() {
                "on" => self.screen_to(true),
                "off" => self.screen_to(false),
                "open" => self.open_on_phone(),
                "edit" => open_url(&format!("http://localhost:{}/?edit", self.port)),
                "retry" => self.start_adb(),
                _ => {}
            },
            Said::Power(what) => self.on_power(&what),
            Said::Media(j) => {
                let mut v: Value = serde_json::from_str(&j).unwrap_or(Value::Null);
                let art = v.get("art").and_then(Value::as_str).unwrap_or("").to_string();
                let has = self.hub.state.lock().unwrap().art.as_ref().is_some_and(|(k, _)| *k == art);
                if let Some(o) = v.as_object_mut() {
                    o.insert("art".into(), if has { format!("/art/{art}.png").into() } else { Value::Null });
                }
                self.hub.state.lock().unwrap().media = v.clone();
                self.hub.tell("media", &v);
            }
            Said::Art { key, w, h, rgba64 } => {
                if let Some(png) = png::unbase64(&rgba64).and_then(|px| png::encode(w, h, &px)) {
                    self.hub.state.lock().unwrap().art = Some((key, png));
                }
            }
            Said::Stats(j) => {
                let mut v: Value = serde_json::from_str(&j).unwrap_or(Value::Null);
                if let (Some(o), Some(t)) = (v.as_object_mut(), self.cpu_temp) {
                    o.insert("cpu_temp".into(), json!(t));
                }
                self.hub.state.lock().unwrap().stats = v.clone();
                self.hub.tell("stats", &v);
            }
            Said::Weather(j) => {
                let v: Value = serde_json::from_str(&j).unwrap_or(Value::Null);
                self.hub.state.lock().unwrap().weather = v.clone();
                self.hub.tell("weather", &v);
            }
            Said::CardsList(j) => {
                let v: Value = serde_json::from_str(&j).unwrap_or(json!([]));
                self.hub.state.lock().unwrap().list = v.clone();
                self.hub.tell("list", &v);
            }
            Said::CardOf(id, j) => {
                let card: Value = serde_json::from_str(&j).unwrap_or(Value::Null);
                self.hub.state.lock().unwrap().cards.insert(id.clone(), card.clone());
                self.hub.tell("card", &json!({"id": id, "card": card}));
            }
            Said::Foreground(..)
            | Said::JobStop(_)
            | Said::JobOpen(_)
            | Said::Noted(..)
            | Said::Off
            | Said::Quit => {}
        }
    }

    /// The PC's power (see Cascade's `packages::share`): the screen follows
    /// it as the options say.
    fn on_power(&mut self, what: &str) {
        let follow = self.toggle("follow", true);
        let to = match what {
            "sleep" | "shutdown" if follow => Some(false),
            "wake" if follow => Some(true),
            "display-off" if self.toggle("display", true) => Some(false),
            "display-on" if self.toggle("display", true) => Some(true),
            "lock" if self.toggle("lock", false) => Some(false),
            "unlock" if self.toggle("lock", false) => Some(true),
            _ => None,
        };
        if let Some(on) = to {
            self.pc_on = on;
            if matches!(what, "sleep" | "shutdown") {
                // Cascade waits for this (up to 2 seconds) before Windows
                // goes on, so it doesn't wait in line behind the phone's other
                // adb jobs: a connection of its own, now.
                if let Some(p) = &self.phone {
                    let (done, wait) = mpsc::channel();
                    let serial = p.serial.clone();
                    std::thread::spawn(move || {
                        if let Err(e) = adb::sleep_now(&serial) {
                            kit::log(&format!("adb: {e}"));
                        }
                        let _ = done.send(());
                    });
                    let _ = wait.recv_timeout(Duration::from_millis(1300));
                    self.screen = Some(false);
                    self.tell_phone();
                }
            } else {
                self.screen_to(on);
            }
        }
        if matches!(what, "sleep" | "shutdown") {
            kit::power_done();
        }
    }

    fn on_cmd(&mut self, c: Cmd) {
        match c {
            Cmd::Media(key) => {
                if ["play-pause", "next", "previous", "source"].contains(&key.as_str()) {
                    kit::media(&key);
                }
            }
            Cmd::Press(card, action) => {
                // Only cards on the dashboard (Cascade checks the action is the card's).
                if self.watching.contains(&card) {
                    kit::press(&card, &action);
                }
            }
            Cmd::Screen(on) => self.screen_to(on),
            Cmd::Tap(x, y) => {
                // At most one every 15 seconds: a browser that won't go full
                // screen mustn't be tapped on and on.
                if self.screen == Some(true) && !self.tapped_at.is_some_and(|t| t.elapsed() < Duration::from_secs(15)) {
                    if let Some(p) = &self.phone {
                        self.tapped_at = Some(Instant::now());
                        let _ = self.jobs.send(Job::Tap(p.serial.clone(), x, y));
                    }
                }
            }
            Cmd::Open => self.open_on_phone(),
            Cmd::Layout(l) => self.set_layout(clean_layout(&l)),
            Cmd::Key(tile, n) => {
                let tiles = shown_tiles(&self.layout);
                let press = tiles.get(tile).filter(|t| t["kind"] == "deck").and_then(|t| deck::press_of(t, n));
                match press {
                    Some(deck::Press::Cascade(what)) => kit::say(&format!("do {what}")),
                    Some(deck::Press::Media(key)) => kit::media(key),
                    Some(deck::Press::Game(key)) => {
                        // Only games found on this PC.
                        if let Some(g) = self.games.iter().find(|g| g.key == key) {
                            kit::log(&format!("starting {}", g.name));
                            games::launch(g);
                        }
                    }
                    Some(deck::Press::Open(path) | deck::Press::Web(path)) => games::shell::open(&path),
                    Some(deck::Press::Keys(vks)) => deck::send_keys(&vks),
                    Some(deck::Press::Layout(name)) => self.on_cmd(Cmd::Use(name)),
                    Some(deck::Press::Macro(name)) => {
                        std::thread::spawn(move || {
                            if !macros::run(&name) {
                                kit::log("couldn't run a macro: is Macros on?");
                            }
                        });
                    }
                    Some(deck::Press::Command(line)) => {
                        kit::log("running a deck key's command");
                        deck::run_command(&line);
                    }
                    None => {}
                }
            }
            Cmd::Use(name) => {
                // An unknown name changes nothing (a routine's old name, say).
                let known = name.eq_ignore_ascii_case("main")
                    || self.layout["layouts"].as_array().into_iter().flatten().any(|l| l["name"] == name.as_str());
                if known {
                    let mut l = self.layout.clone();
                    l["using"] = json!(if name.eq_ignore_ascii_case("main") { "main" } else { name.as_str() });
                    if l != self.layout {
                        kit::log(&format!("showing layout {name}"));
                        self.set_layout(l);
                    }
                }
            }
            Cmd::Deck(what, game) => match what.as_str() {
                "clip" | "shot" | "record" | "mark" | "mic" => kit::say(&format!("do {what}")),
                "play-pause" | "next" | "previous" => kit::media(&what),
                "game" => {
                    // Only games found on this PC: the page names one, it doesn't say what to run.
                    if let Some(g) = game.and_then(|k| self.games.iter().find(|g| g.key == k)) {
                        kit::log(&format!("starting {}", g.name));
                        games::launch(g);
                    }
                }
                _ => {}
            },
        }
    }

    /// A new layout: kept, shown, and its cards and printer looked after.
    fn set_layout(&mut self, l: Value) {
        save_layout(&l);
        self.layout = l.clone();
        self.hub.state.lock().unwrap().layout = l.clone();
        self.hub.tell("layout", &l);
        self.watch_layout();
        self.show_printer();
    }

    /// The 3D printer package is asked how the printer's doing while a
    /// printer tile can be seen (it keeps the printer connected meanwhile).
    fn show_printer(&mut self) {
        let tile = self.showing && shown_tiles(&self.layout).iter().any(|t| t["kind"] == "printer");
        self.printer_on.store(tile, Ordering::Relaxed);
    }

    /// Looks for games again (on a thread), unless it did a minute ago.
    fn find_games(&mut self) {
        if self.games_at.is_some_and(|t| t.elapsed() < Duration::from_secs(60)) {
            return;
        }
        self.games_at = Some(Instant::now());
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Ev::Games(games::scan()));
        });
    }

    /// Tells Cascade which other packages' cards the layout shows.
    fn watch_layout(&mut self) {
        let mut cards: Vec<String> = Vec::new();
        for t in shown_tiles(&self.layout) {
            // A package's card, or one of Cascade's own panel cards
            // (`cascade.<kind>`, which Cascade makes only while watched).
            let card = match t["kind"].as_str() {
                Some("card") => t["card"].as_str().map(str::to_string),
                Some(k) if BUILTIN.contains(&k) => Some(format!("cascade.{k}")),
                _ => None,
            };
            if let Some(c) = card.filter(|c| !cards.contains(c)) {
                cards.push(c);
            }
        }
        if cards != self.watching {
            self.watching = cards;
            kit::watch(&self.watching);
        }
    }

    /// Picks the phone to use from adb's list, and prepares a new one.
    fn pick_phone(&mut self) {
        let model = self.opt("model").to_string();
        // The phone in use stays while it's there (on USB or Wi-Fi), else
        // the first that fits, on USB before Wi-Fi.
        let ready: Vec<Device> = self.devices.iter().filter(|d| d.ready()).cloned().collect();
        let keep =
            self.phone.as_ref().and_then(|p| ready.iter().find(|d| d.serial == p.serial && adb::matches(d, &model)));
        let now = keep.or_else(|| adb::pick(&ready, &model)).cloned();
        let same = now.as_ref().map(|d| &d.serial) == self.phone.as_ref().map(|d| &d.serial);
        if !same {
            if let Some(old) = &self.phone {
                self.lost = Some((old.model.clone(), Instant::now()));
            }
            self.prepared = false;
            self.screen = None;
            self.phone = now;
            match &self.phone {
                Some(p) => {
                    let how = if p.wireless() { "Wi-Fi" } else { "USB" };
                    kit::log(&format!("phone connected over {how}: {} ({})", p.name(), p.serial));
                    if self.wifi() && !p.wireless() {
                        let _ = self.wifi_jobs.send(WifiJob::Wired(p.serial.clone()));
                    }
                }
                None => kit::log("no phone"),
            }
        }
        if let (Some(p), false) = (&self.phone, self.prepared) {
            self.prepared = true;
            let back =
                self.lost.as_ref().is_some_and(|(m, at)| *m == p.model && at.elapsed() < Duration::from_secs(30));
            let _ = self.jobs.send(Job::Prepare {
                serial: p.serial.clone(),
                port: self.port,
                wake: self.pc_on && self.toggle("follow", true),
                open: self.toggle("open", true) && !back,
            });
        }
        self.tell_phone();
    }

    fn screen_to(&mut self, on: bool) {
        if let Some(p) = &self.phone {
            let _ = self.jobs.send(if on { Job::On(p.serial.clone()) } else { Job::Off(p.serial.clone()) });
        }
    }

    fn open_on_phone(&mut self) {
        if let Some(p) = &self.phone {
            let _ = self.jobs.send(Job::On(p.serial.clone()));
            let _ = self.jobs.send(Job::Open(p.serial.clone(), self.port));
        }
    }

    /// The phone's state, to the page and the panel's card.
    fn tell_phone(&mut self) {
        let v = json!({
            "connected": self.phone.is_some(),
            "name": self.phone.as_ref().map(Device::name),
            "screen": self.screen,
            "problem": self.problem(),
        });
        self.hub.state.lock().unwrap().phone = v.clone();
        self.hub.tell("phone", &v);
        self.send_card();
    }

    /// What's keeping the phone from working, in words.
    fn problem(&self) -> Option<String> {
        if let Some(p) = &self.adb_problem {
            return Some(p.clone());
        }
        if self.phone.is_some() {
            return None;
        }
        if self.devices.iter().any(|d| d.state == "unauthorized") {
            return Some("Unlock the phone and allow debugging for this PC.".into());
        }
        if self.devices.iter().any(|d| d.state == "offline" && !d.wireless()) {
            return Some("The phone is offline to adb: unplug it and plug it in again.".into());
        }
        let model = self.opt("model");
        if self.devices.iter().any(|d| !d.wireless()) && !model.is_empty() {
            return Some(format!("No phone whose model starts with {model} (see Settings)."));
        }
        if self.wifi() {
            return Some(if wifi_memo()["ip"].as_str().is_some_and(|ip| !ip.is_empty()) {
                "Looking for the phone on Wi-Fi. If it restarted, plug it in once (or turn Wireless debugging on)."
                    .into()
            } else {
                "Plug the phone in once to set up Wi-Fi, or pair it in Settings.".into()
            });
        }
        Some("Plug the phone in with USB debugging on.".into())
    }

    /// The panel's card: the phone's screen, and buttons for it.
    fn send_card(&mut self) {
        let mut card = Card { title: "Desk dashboard".into(), ..Default::default() };
        match (&self.phone, self.problem()) {
            (Some(p), _) => {
                card.value = match self.screen {
                    Some(true) => "Screen on".into(),
                    Some(false) => "Screen off".into(),
                    None => "Connected".into(),
                };
                card.tone = if self.screen == Some(true) { "good".into() } else { String::new() };
                let over = if p.wireless() { " \u{b7} Wi-Fi" } else { "" };
                card.sub = match self.listening {
                    0 => format!("{}{over} \u{b7} dashboard not open", p.name()),
                    _ => format!("{}{over} \u{b7} showing the dashboard", p.name()),
                };
                card.rows = vec![
                    if self.screen == Some(true) {
                        Row::new("Turn the screen off").icon("E708").action("off")
                    } else {
                        Row::new("Turn the screen on").icon("E7E8").action("on")
                    },
                    Row::new("Open the dashboard on the phone").icon("E8A7").action("open"),
                    Row::new("Edit the dashboard").icon("E70F").action("edit"),
                ];
            }
            (None, Some(why)) => {
                card.value = "No phone".into();
                card.sub = why;
                if self.adb_problem.is_some() && !self.adb_alive.load(Ordering::Acquire) {
                    card.rows.push(Row::new("Try again").icon("E72C").action("retry"));
                }
                card.rows.push(Row::new("Edit the dashboard").icon("E70F").action("edit"));
            }
            (None, None) => {}
        }
        let json = serde_json::to_string(&card).unwrap_or_default();
        if json != self.sent {
            self.sent = json;
            kit::send("phone", &card);
        }
    }

    /// Once a second: LibreHardwareMonitor's CPU temperature while the
    /// dashboard is showing and it's asked for.
    fn tick(&mut self) {
        // No phone with Wi-Fi on: look for it every 10 seconds.
        if self.wifi()
            && self.phone.is_none()
            && self.adb_alive.load(Ordering::Acquire)
            && self.adb_problem.is_none()
            && self.wifi_at.elapsed() >= Duration::from_secs(10)
            && !self.wifi_busy.swap(true, Ordering::AcqRel)
        {
            self.wifi_at = Instant::now();
            let stale = self
                .devices
                .iter()
                .filter(|d| d.wireless() && d.state == "offline")
                .map(|d| d.serial.clone())
                .collect();
            let _ = self.wifi_jobs.send(WifiJob::Look(stale));
        }
        if !(self.showing && self.toggle("lhm", false)) || self.temp_at.elapsed() < Duration::from_secs(2) {
            return;
        }
        if self.temp_busy.swap(true, Ordering::AcqRel) {
            return;
        }
        self.temp_at = Instant::now();
        let (tx, busy) = (self.tx.clone(), self.temp_busy.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Ev::CpuTemp(lhm_cpu_temp()));
            busy.store(false, Ordering::Release);
        });
    }
}

fn port_of(opts: &HashMap<String, String>) -> u16 {
    opts.get("port").and_then(|p| p.trim().parse().ok()).filter(|&p| p >= 1024).unwrap_or(DEFAULT_PORT)
}

/// Cascade's lines, on a thread of their own (a closed stdin is `Quit`).
fn listen_cascade(tx: Sender<Ev>) {
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            // Cascade's answer to `do mic` (kit doesn't know it).
            if let Some(m) = line.trim().strip_prefix("mic ") {
                let _ = tx.send(Ev::Mic(m.trim() == "muted"));
                continue;
            }
            // Whether game clips can clip: the deck hides those keys when not.
            if let Some(m) = line.trim().strip_prefix("clips ") {
                let _ = tx.send(Ev::Clips(m.trim() == "on"));
                continue;
            }
            if let Some(s) = kit::parse(&line) {
                let quit = s == Said::Quit;
                if tx.send(Ev::Cascade(s)).is_err() || quit {
                    return;
                }
            }
        }
        let _ = tx.send(Ev::Cascade(Said::Quit));
    });
}

/// Keeps adb's server going (finding or downloading adb.exe first) and
/// reports the devices on it as they change.
fn adb_thread(tx: Sender<Ev>, given: String, alive: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        // Whichever way it ends, Try again can start it again.
        struct Done(Arc<AtomicBool>);
        impl Drop for Done {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        let _done = Done(alive.clone());
        // Ending: marked first, so the card the problem brings offers Try again.
        let fail = |why: String| {
            alive.store(false, Ordering::Release);
            let _ = tx.send(Ev::AdbProblem(why));
        };
        let adb = match adb::find_adb(&given) {
            Some(a) => a,
            None if !given.trim().is_empty() => {
                fail(format!("There's no adb.exe at {given} (Settings)."));
                return;
            }
            None => {
                let _ = tx.send(Ev::AdbProblem("Getting adb (Google's platform-tools)…".into()));
                kit::popup("info", "Desk dashboard is getting adb from Google (about 7 MB)");
                match adb::download() {
                    Ok(a) => a,
                    Err(e) => {
                        kit::log(&format!("adb download: {e}"));
                        fail(format!("Couldn't get adb: {e}."));
                        return;
                    }
                }
            }
        };
        let mut said = false;
        loop {
            adb::set_exe(&adb);
            if let Err(e) = adb::start_server(&adb) {
                if !said {
                    kit::log(&format!("adb: {e}"));
                    let _ = tx.send(Ev::AdbProblem(format!("adb isn't running ({e}).")));
                    said = true;
                }
                std::thread::sleep(Duration::from_secs(10));
                continue;
            }
            said = false;
            let fwd = tx.clone();
            let r = adb::track(move |list| fwd.send(Ev::Devices(list)).is_ok());
            if r.is_ok() {
                return; // the main loop went away
            }
            // The server stopped (another adb killed it, say): start it again.
            let _ = tx.send(Ev::Devices(Vec::new()));
            std::thread::sleep(Duration::from_secs(2));
        }
    });
}

/// The phone's thread: adb commands, one after another.
fn phone_thread(tx: Sender<Ev>) -> Sender<Job> {
    let (jobs, rx): (Sender<Job>, Receiver<Job>) = mpsc::channel();
    std::thread::spawn(move || {
        for job in rx {
            let (serial, r) = match &job {
                Job::Prepare { serial, port, wake, open } => {
                    let mut r = adb::prepare(serial, *port);
                    if r.is_ok() && *wake {
                        r = adb::wake(serial);
                    }
                    if r.is_ok() && *open {
                        r = adb::open_page(serial, *port);
                    }
                    (serial, r)
                }
                Job::On(s) => (s, adb::wake(s)),
                Job::Tap(s, x, y) => (s, adb::tap(s, *x, *y)),
                Job::Off(s) => (s, adb::sleep(s)),
                Job::Open(s, port) => (s, adb::reverse(s, *port).and_then(|_| adb::open_page(s, *port))),
                Job::Query(s) => (s, Ok(())),
            };
            if let Err(e) = r {
                kit::log(&format!("adb: {e}"));
            }
            // Give the screen a moment to change before asking.
            if !matches!(job, Job::Query(_)) {
                std::thread::sleep(Duration::from_millis(250));
            }
            let _ = tx.send(Ev::Screen(serial.clone(), adb::screen_on(serial)));
        }
    });
    jobs
}

/// What the Wi-Fi thread remembers (`wifi.json`): the phone's USB serial
/// and Wi-Fi address from when it was last plugged in, and the last pairing
/// code tried (so a code left in Settings isn't tried again at each start).
fn wifi_memo() -> Value {
    std::fs::read_to_string(adb::home().join("wifi.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(json!({}))
}

fn save_wifi_memo(v: &Value) {
    let _ = std::fs::create_dir_all(adb::home());
    let _ = std::fs::write(adb::home().join("wifi.json"), v.to_string());
}

/// The Wi-Fi thread: setting the phone up for Wi-Fi while it's on USB,
/// finding it again on the network, and pairing (each can take seconds, so
/// not on the phone's thread, which turns the screen on and off).
fn wifi_thread(busy: Arc<AtomicBool>) -> Sender<WifiJob> {
    let (jobs, rx): (Sender<WifiJob>, Receiver<WifiJob>) = mpsc::channel();
    std::thread::spawn(move || {
        for job in rx {
            // adb.exe comes from adb's thread (maybe downloaded first).
            let until = Instant::now() + Duration::from_secs(120);
            while adb::exe().is_none() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(500));
            }
            let mut memo = wifi_memo();
            let str_of = |m: &Value, k: &str| m[k].as_str().unwrap_or("").to_string();
            match job {
                WifiJob::Wired(serial) => {
                    let Some(ip) = adb::wifi_ip(&serial) else {
                        kit::log("wifi: the phone isn't on Wi-Fi");
                        continue;
                    };
                    memo["serial"] = json!(serial);
                    memo["ip"] = json!(ip);
                    save_wifi_memo(&memo);
                    if adb::tcp_port(&serial) != Some(TCP_PORT) {
                        // adbd restarts: the phone leaves USB for a moment.
                        if let Err(e) = adb::tcpip(&serial, TCP_PORT) {
                            kit::log(&format!("wifi: adb tcpip: {e}"));
                            continue;
                        }
                        std::thread::sleep(Duration::from_secs(3));
                    }
                    let addr = format!("{ip}:{TCP_PORT}");
                    if adb::connect_to(&addr) {
                        kit::log(&format!("wifi: ready at {addr}"));
                    } else {
                        kit::log(&format!("wifi: couldn't connect to {addr}"));
                    }
                }
                WifiJob::Look(stale) => {
                    for s in &stale {
                        adb::disconnect(s);
                    }
                    let (serial, ip) = (str_of(&memo, "serial"), str_of(&memo, "ip"));
                    let mut found = !ip.is_empty() && adb::connect_to(&format!("{ip}:{TCP_PORT}"));
                    if !found {
                        // mDNS: its adbd on the network (instance "adb-<serial>"),
                        // or Wireless debugging (paired phones only answer).
                        for (instance, service, addr) in adb::mdns() {
                            let ours = !serial.is_empty() && instance.starts_with(&format!("adb-{serial}"));
                            let tls = service.starts_with("_adb-tls-connect");
                            if ((ours && service.starts_with("_adb._tcp")) || tls) && adb::connect_to(&addr) {
                                if ours && !tls {
                                    // A new address (DHCP): kept for next time.
                                    memo["ip"] = json!(addr.rsplit_once(':').map_or("", |a| a.0));
                                    save_wifi_memo(&memo);
                                }
                                found = true;
                                break;
                            }
                        }
                    }
                    if found {
                        kit::log("wifi: found the phone");
                    }
                    busy.store(false, Ordering::Release);
                }
                WifiJob::Pair(text) => {
                    if str_of(&memo, "code") == text {
                        continue;
                    }
                    memo["code"] = json!(text);
                    save_wifi_memo(&memo);
                    let Some((addr, code)) = adb::parse_code(&text) else {
                        kit::popup("problem", "Desk dashboard: type the 6-digit pairing code the phone shows.");
                        continue;
                    };
                    // The phone offers pairing on mDNS while it shows the code.
                    let serial = str_of(&memo, "serial");
                    let mut addr = addr;
                    for _ in 0..8 {
                        if addr.is_some() {
                            break;
                        }
                        let offers: Vec<_> =
                            adb::mdns().into_iter().filter(|(_, s, _)| s.starts_with("_adb-tls-pairing")).collect();
                        let best = offers
                            .iter()
                            .find(|(i, _, _)| !serial.is_empty() && i.contains(&serial))
                            .or(offers.first());
                        addr = best.map(|(_, _, a)| a.clone());
                        if addr.is_none() {
                            std::thread::sleep(Duration::from_secs(1));
                        }
                    }
                    let Some(addr) = addr else {
                        kit::popup(
                            "problem",
                            "Desk dashboard: no phone is waiting to pair. On the phone, open Wireless debugging > Pair device with pairing code, then type the new code.",
                        );
                        continue;
                    };
                    match adb::pair(&addr, &code) {
                        Ok(()) => {
                            kit::log(&format!("wifi: paired with {addr}"));
                            kit::popup("done", "Desk dashboard: paired with the phone over Wi-Fi");
                        }
                        Err(e) => {
                            kit::log(&format!("wifi: pairing with {addr}: {e}"));
                            kit::popup("problem", &format!("Desk dashboard couldn't pair with the phone: {e}"));
                        }
                    }
                }
                WifiJob::Forget(wired) => {
                    let ip = str_of(&memo, "ip");
                    if !ip.is_empty() {
                        adb::disconnect(&format!("{ip}:{TCP_PORT}"));
                    }
                    if let Some(s) = wired {
                        // adbd back to USB only (it restarts).
                        let _ = adb::run(&["-s", &s, "usb"], 10);
                    }
                }
            }
        }
    });
    jobs
}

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

/// The tiles the page draws itself (from `media`, `stats` and `weather`).
const KINDS: &[&str] =
    &["clock", "media", "stats", "cpu", "gpu", "ram", "net", "weather", "card", "printer", "deck", "blank"];

/// The tiles showing now: the main ones, or the layout `using` names.
fn shown_tiles(l: &Value) -> Vec<Value> {
    let using = l["using"].as_str().unwrap_or("main");
    let other = l["layouts"].as_array().into_iter().flatten().find(|x| x["name"] == using);
    other.unwrap_or(l)["tiles"].as_array().cloned().unwrap_or_default()
}

/// Cascade's own widgets panel cards, by their panel names: Cascade sends
/// them as `cascade.<name>` cards.
const BUILTIN: &[&str] =
    &["notifications", "phone", "calendar", "focus", "timer", "clocks", "storage", "recycle", "files", "clipboard"];

/// A tile's own settings (`opts`), kept small: at most 12, plain values only.
fn clean_opts(o: &Value) -> Option<Value> {
    let map = o.as_object()?;
    let kept: serde_json::Map<String, Value> = map
        .iter()
        .filter(|(k, v)| {
            k.len() <= 24
                && match v {
                    Value::Bool(_) => true,
                    Value::Number(n) => n.as_f64().is_some_and(|f| f.abs() < 1e6),
                    // (A deck key's app can be a long path.)
                    // (An empty one is the same as none.)
                    Value::String(s) => !s.is_empty() && s.len() <= 260,
                    _ => false,
                }
        })
        // A deck has up to six for each of its 12 keys.
        .take(96)
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    (!kept.is_empty()).then_some(Value::Object(kept))
}

/// A layout from the page, kept to what the page can draw.
fn clean_layout(l: &Value) -> Value {
    let pick = |k: &str, ok: &[&str], d: &str| {
        let v = l[k].as_str().unwrap_or(d);
        if ok.contains(&v) {
            v.to_string()
        } else {
            d.to_string()
        }
    };
    let tiles = |list: &Value| -> Vec<Value> {
        list.as_array()
            .into_iter()
            .flatten()
            .filter(|t| t["kind"].as_str().is_some_and(|k| KINDS.contains(&k) || BUILTIN.contains(&k)))
            .take(24)
            .map(|t| {
                let n = |k: &str, max: u64| t[k].as_u64().unwrap_or(1).clamp(1, max);
                let mut o = json!({"kind": t["kind"], "w": n("w", 4), "h": n("h", 4)});
                if let Some(c) = t["card"].as_str().filter(|c| c.len() < 80) {
                    o["card"] = c.into();
                }
                if let Some(opts) = clean_opts(&t["opts"]) {
                    o["opts"] = opts;
                }
                // A cell of its own: [column, row].
                if let Some([x, y]) = t["at"].as_array().map(Vec::as_slice) {
                    if let (Some(x), Some(y)) = (x.as_u64().filter(|x| *x < 64), y.as_u64().filter(|y| *y < 64)) {
                        o["at"] = json!([x, y]);
                    }
                }
                o
            })
            .collect()
    };
    // Other layouts (for routines to switch to): named, not "main", each once.
    let mut layouts: Vec<Value> = Vec::new();
    for x in l["layouts"].as_array().into_iter().flatten().take(8) {
        let Some(name) = x["name"].as_str().map(str::trim).filter(|n| !n.is_empty() && n.len() <= 32) else { continue };
        if name.eq_ignore_ascii_case("main") || layouts.iter().any(|o| o["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(name))) {
            continue;
        }
        layouts.push(json!({"name": name, "tiles": tiles(&x["tiles"])}));
    }
    let using = l["using"].as_str().filter(|u| layouts.iter().any(|x| x["name"] == *u)).unwrap_or("main");
    let mut out = json!({
        "orientation": pick("orientation", &["landscape", "portrait"], "landscape"),
        "theme": pick("theme", &["dark", "black", "light"], "dark"),
        "clock24": l["clock24"].as_bool().unwrap_or(false),
        "tiles": tiles(&l["tiles"]),
    });
    if !layouts.is_empty() {
        out["layouts"] = layouts.into();
        out["using"] = using.into();
    }
    out
}

fn layout_file() -> std::path::PathBuf {
    adb::home().join("layout.json")
}

fn load_layout() -> Value {
    std::fs::read_to_string(layout_file())
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .map(|l| clean_layout(&l))
        .unwrap_or_else(default_layout)
}

fn save_layout(l: &Value) {
    let _ = std::fs::create_dir_all(adb::home());
    // Whole or not at all: Cascade's Settings reads it too.
    let part = adb::home().join("layout.json.tmp");
    if std::fs::write(&part, serde_json::to_string_pretty(l).unwrap_or_default()).is_ok() {
        let _ = std::fs::rename(&part, layout_file());
    }
}

/// Where the running copy serves, for the Start entries (`--on` and so on).
fn remember_port(port: u16) {
    let _ = std::fs::create_dir_all(adb::home());
    let _ = std::fs::write(adb::home().join("port"), port.to_string());
}

fn running_port() -> Option<u16> {
    std::fs::read_to_string(adb::home().join("port")).ok()?.trim().parse().ok()
}

/// Sends a command to the copy running in Cascade's background.
fn ask_running(cmd: Value) {
    let Some(port) = running_port() else { return };
    let body = cmd.to_string();
    let Ok(mut s) = TcpStream::connect(("127.0.0.1", port)) else { return };
    let _ = write!(
        s,
        "POST /do HTTP/1.1\r\nHost: localhost:{port}\r\nX-Desk-Dash: 1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = s.read(&mut [0u8; 256]);
}

/// Opens a page in the PC's browser.
fn open_url(url: &str) {
    let mut cmd = std::process::Command::new("rundll32.exe");
    cmd.args(["url.dll,FileProtocolHandler", url]);
    let _ = cmd.spawn();
}

/// The CPU's temperature from LibreHardwareMonitor's web server
/// (http://127.0.0.1:8085/data.json), if it runs.
fn lhm_cpu_temp() -> Option<f32> {
    let mut s = TcpStream::connect_timeout(&"127.0.0.1:8085".parse().ok()?, Duration::from_millis(300)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    write!(s, "GET /data.json HTTP/1.1\r\nHost: 127.0.0.1:8085\r\nConnection: close\r\n\r\n").ok()?;
    let mut buf = Vec::new();
    s.take(4 << 20).read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);
    let body = &text[text.find("\r\n\r\n")? + 4..];
    let start = body.find('{')?;
    let v: Value = serde_json::from_str(&body[start..body.rfind('}')? + 1]).ok()?;
    cpu_temp_in(&v)
}

/// Finds the CPU's temperature in LibreHardwareMonitor's sensor tree:
/// "Package" or "Tctl/Tdie" first, else any core's.
fn cpu_temp_in(v: &Value) -> Option<f32> {
    fn walk(v: &Value, in_cpu: bool, out: &mut Vec<(u8, f32)>) {
        let text = v["Text"].as_str().unwrap_or("");
        let id = v["SensorId"].as_str().unwrap_or("").to_ascii_lowercase();
        let cpu = in_cpu || v["ImageURL"].as_str().is_some_and(|u| u.contains("cpu"));
        let temp = id.contains("/temperature/") || v["Type"].as_str() == Some("Temperature");
        if (id.contains("cpu") || cpu) && temp {
            let value = v["Value"].as_str().unwrap_or("");
            let n: String = value.chars().take_while(|c| c.is_ascii_digit() || *c == '.' || *c == ',').collect();
            if let Ok(t) = n.replace(',', ".").parse::<f32>() {
                let rank =
                    if text.contains("Package") || text.contains("Tctl") || text.contains("Tdie") { 0 } else { 1 };
                out.push((rank, t));
            }
        }
        for c in v["Children"].as_array().into_iter().flatten() {
            walk(c, cpu, out);
        }
    }
    let mut found = Vec::new();
    walk(v, false, &mut found);
    found.sort_by_key(|f| f.0);
    found.first().map(|f| f.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts_are_kept_tidy() {
        let l = clean_layout(&json!({
            "orientation": "sideways", "theme": "black",
            "tiles": [{"kind": "clock", "w": 9, "h": 0}, {"kind": "rm -rf"}, {"kind": "card", "card": "discord.voice"}]
        }));
        assert_eq!(l["orientation"], "landscape");
        assert_eq!(l["theme"], "black");
        assert_eq!(l["tiles"].as_array().unwrap().len(), 2);
        assert_eq!(l["tiles"][0]["w"], 4);
        assert_eq!(l["tiles"][0]["h"], 1);
        assert_eq!(l["tiles"][1]["card"], "discord.voice");
        assert_eq!(clean_layout(&default_layout()), default_layout());
    }

    #[test]
    fn layouts_for_routines() {
        let l = clean_layout(&json!({
            "tiles": [{"kind": "clock"}],
            "layouts": [
                {"name": "Gaming", "tiles": [{"kind": "deck", "opts": {"b1": 1}}, {"kind": "printer"}]},
                {"name": "main", "tiles": []},
                {"name": "gaming", "tiles": []},
                {"name": "", "tiles": []},
                {"name": "Night", "tiles": "nope"}
            ],
            "using": "Gaming"
        }));
        let names: Vec<&str> = l["layouts"].as_array().unwrap().iter().map(|x| x["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["Gaming", "Night"]);
        assert_eq!(l["using"], "Gaming");
        assert_eq!(shown_tiles(&l).len(), 2);
        assert_eq!(shown_tiles(&l)[0]["opts"]["b1"], 1);
        // An unknown one shows the main tiles.
        let l = clean_layout(&json!({"tiles": [{"kind": "clock"}], "using": "Gone"}));
        assert!(l.get("using").is_none());
        assert_eq!(shown_tiles(&l)[0]["kind"], "clock");
    }

    #[test]
    fn tiles_keep_their_settings_and_cascades_cards() {
        let l = clean_layout(&json!({"tiles": [
            {"kind": "timer", "w": 2, "h": 2},
            {"kind": "clock", "opts": {"seconds": true, "date": false, "zone": "x", "deep": {"a": 1}, "n": 2}},
        ]}));
        assert_eq!(l["tiles"][0]["kind"], "timer");
        assert_eq!(l["tiles"][1]["opts"], json!({"seconds": true, "date": false, "zone": "x", "n": 2}));
        assert!(clean_layout(&json!({"tiles": [{"kind": "clock", "opts": {"deep": []}}]}))["tiles"][0]
            .get("opts")
            .is_none());
        let at = clean_layout(&json!({"tiles": [{"kind": "clock", "at": [3, 1]}, {"kind": "clock", "at": [-1, 0]}, {"kind": "clock", "at": "x"}]}));
        assert_eq!(at["tiles"][0]["at"], json!([3, 1]));
        assert!(at["tiles"][1].get("at").is_none() && at["tiles"][2].get("at").is_none());
    }

    #[test]
    fn finds_the_cpu_temperature() {
        let tree = json!({"Text": "Sensor", "Children": [{"Text": "PC", "Children": [
            {"Text": "AMD Ryzen 5 3600", "ImageURL": "images_icon/cpu.png", "Children": [
                {"Text": "Temperatures", "Children": [
                    {"Text": "Core (CCD1)", "Value": "51.0 °C", "SensorId": "/amdcpu/0/temperature/3"},
                    {"Text": "Core (Tctl/Tdie)", "Value": "55.4 °C", "SensorId": "/amdcpu/0/temperature/2"}
                ]}
            ]},
            {"Text": "NVIDIA GeForce RTX 5070 Ti", "ImageURL": "images_icon/nvidia.png", "Children": [
                {"Text": "Temperatures", "Children": [{"Text": "GPU Core", "Value": "40.0 °C", "SensorId": "/gpu-nvidia/0/temperature/0"}]}
            ]}
        ]}]});
        assert_eq!(cpu_temp_in(&tree), Some(55.4));
        assert_eq!(cpu_temp_in(&json!({"Text": "Sensor"})), None);
    }
}
