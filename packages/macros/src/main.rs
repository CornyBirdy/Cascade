//! Macros: steps run one after another (keys, text, waits, apps, websites,
//! commands, media and volume keys, Cascade's own clip keys), started by a
//! hotkey, from a widgets panel card or from the Desk dashboard's button
//! deck (see package.json and docs/packages.md).
//!
//! They're kept in `%APPDATA%\Cascade\macros\macros.json` and edited in a
//! page this package serves on 127.0.0.1 (Start's "Edit macros"). Its port
//! and a key are in `link.json` beside it; every ask needs the key, and the
//! Desk dashboard runs a macro with `POST /run`.

#![windows_subsystem = "windows"]

mod steps;

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use kit::{Card, Ctx, Row};
use serde_json::{json, Value};

use steps::Macro;

/// The card's id (package.json's `widgets`).
const CARD: &str = "macros";
/// The editor (served at `/`).
const EDITOR: &str = include_str!("editor.html");

/// What the card, the hotkeys and the little server share.
#[derive(Default)]
struct Shared {
    macros: Mutex<Vec<Macro>>,
    /// The macros running now, by name (one isn't started twice at once).
    running: Mutex<HashSet<String>>,
    /// Hotkeys Windows wouldn't give us, by macro: why.
    problems: Mutex<HashMap<String, String>>,
    /// The hotkeys' thread, to be told the macros changed (0: not yet).
    hotkey_thread: AtomicU32,
    /// The card should be sent again.
    changed: AtomicBool,
}

impl Shared {
    /// Runs macro `name` on a thread of its own (unless it's running now).
    /// From a hotkey, it waits until the hotkey's own keys are let go.
    fn run(self: &Arc<Self>, name: &str, from_hotkey: bool) -> bool {
        let Some(m) = self.macros.lock().unwrap().iter().find(|m| m.name.eq_ignore_ascii_case(name)).cloned() else {
            return false;
        };
        if !self.running.lock().unwrap().insert(m.name.clone()) {
            return true;
        }
        let me = self.clone();
        std::thread::spawn(move || {
            if from_hotkey {
                steps::wait_for_hands_off();
            }
            kit::log(&format!("running macro {}", m.name));
            steps::run(&m.steps);
            me.running.lock().unwrap().remove(&m.name);
        });
        true
    }

    /// New macros: saved, and the hotkeys and card follow.
    fn set(&self, list: Vec<Macro>) -> std::io::Result<()> {
        save(&list)?;
        *self.macros.lock().unwrap() = list;
        self.changed.store(true, Ordering::Relaxed);
        hotkeys_changed(self.hotkey_thread.load(Ordering::Relaxed));
        Ok(())
    }

    fn listed(&self) -> Value {
        let mut v = steps::json_of(&self.macros.lock().unwrap());
        v["problems"] = json!(*self.problems.lock().unwrap());
        v
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--edit") {
        // From Start: the running copy's editor, in the browser.
        match link() {
            Some((port, key)) => open_url(&format!("http://127.0.0.1:{port}/?k={key}")),
            None => kit::log("macros isn't running: turn it on in Cascade's Settings > Cascade > Features"),
        }
        return;
    }
    let _ = std::fs::create_dir_all(home());
    // Not the package's own folder: a program a macro starts must not keep it busy.
    let _ = std::env::set_current_dir(home());
    let shared = Arc::new(Shared::default());
    *shared.macros.lock().unwrap() = load();
    shared.changed.store(true, Ordering::Relaxed);
    serve(shared.clone());
    hotkeys(shared.clone());
    kit::run(App { shared });
}

struct App {
    shared: Arc<Shared>,
}

impl kit::Service for App {
    fn read(&mut self, _widget: &str, _ctx: &Ctx) -> Card {
        card_of(&self.shared.macros.lock().unwrap(), &self.shared.problems.lock().unwrap())
    }

    fn click(&mut self, _widget: &str, action: &str, _ctx: &Ctx) -> bool {
        if action == "edit" {
            if let Some((port, key)) = link() {
                open_url(&format!("http://127.0.0.1:{port}/?k={key}"));
            }
        } else if let Some(name) = action.strip_prefix("run ") {
            self.shared.run(name, false);
        }
        false
    }

    fn tick(&mut self, ctx: &Ctx) -> Vec<(String, Card)> {
        if !self.shared.changed.swap(false, Ordering::Relaxed) || !ctx.on(CARD) {
            return Vec::new();
        }
        vec![(CARD.into(), self.read(CARD, ctx))]
    }
}

/// The card: each macro, to run with a click, and the editor.
fn card_of(list: &[Macro], problems: &HashMap<String, String>) -> Card {
    let mut rows: Vec<Row> = list
        .iter()
        .take(12)
        .map(|m| {
            let sub = match (problems.get(&m.name), m.hotkey.as_str()) {
                (Some(p), _) => p.clone(),
                (None, "") => format!("{} steps", m.steps.len()),
                (None, h) => h.to_string(),
            };
            Row::new(&m.name).under(sub).icon("E768").action(format!("run {}", m.name))
        })
        .collect();
    rows.push(Row::new("Edit macros").icon("E70F").action("edit"));
    Card {
        title: "Macros".into(),
        rows,
        empty: if list.is_empty() { "No macros yet".into() } else { String::new() },
        updated: kit::time::now(),
        ..Default::default()
    }
}

// ------------------------------------------------------------ the store --

/// Where it keeps its macros: `%APPDATA%\Cascade\macros`.
fn home() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("Cascade").join("macros")
}

fn load() -> Vec<Macro> {
    let text = std::fs::read_to_string(home().join("macros.json")).unwrap_or_default();
    steps::macros_of(&serde_json::from_str(&text).unwrap_or(Value::Null))
}

/// Written whole, by a new file renamed over the old (never half-written).
fn save(list: &[Macro]) -> std::io::Result<()> {
    let to = home().join("macros.json");
    let tmp = home().join("macros.json.new");
    std::fs::write(&tmp, serde_json::to_vec_pretty(&steps::json_of(list)).unwrap_or_default())?;
    std::fs::rename(&tmp, &to)
}

/// The running copy's port and key (`link.json`).
fn link() -> Option<(u16, String)> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(home().join("link.json")).ok()?).ok()?;
    Some((v["port"].as_u64()? as u16, v["key"].as_str()?.to_string()))
}

fn open_url(url: &str) {
    let _ = std::process::Command::new("rundll32.exe").args(["url.dll,FileProtocolHandler", url]).spawn();
}

// ---------------------------------------------------------- the hotkeys --

/// The macros' hotkeys, on a thread of their own with its own message queue.
#[cfg(windows)]
fn hotkeys(shared: Arc<Shared>) {
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey};
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetMessageW, PeekMessageW, MSG, PM_NOREMOVE, WM_APP, WM_HOTKEY};
    std::thread::spawn(move || unsafe {
        let mut msg: MSG = std::mem::zeroed();
        // Makes the queue, so it can be told before its first wait.
        PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_NOREMOVE);
        shared.hotkey_thread.store(GetCurrentThreadId(), Ordering::Relaxed);
        let mut taken: Vec<String> = Vec::new();
        let register = |taken: &mut Vec<String>| {
            for id in 0..taken.len() {
                UnregisterHotKey(std::ptr::null_mut(), id as i32 + 1);
            }
            taken.clear();
            let mut problems = HashMap::new();
            for m in shared.macros.lock().unwrap().iter() {
                let Some((mods, vk)) = steps::hotkey_of(&m.hotkey) else {
                    if !m.hotkey.is_empty() {
                        problems.insert(m.name.clone(), format!("{} needs Ctrl, Alt or Win", m.hotkey));
                    }
                    continue;
                };
                taken.push(m.name.clone());
                if RegisterHotKey(std::ptr::null_mut(), taken.len() as i32, mods, vk) == 0 {
                    problems.insert(m.name.clone(), format!("{} is taken by another app", m.hotkey));
                }
            }
            *shared.problems.lock().unwrap() = problems;
            shared.changed.store(true, Ordering::Relaxed);
        };
        register(&mut taken);
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            match msg.message {
                WM_HOTKEY => {
                    if let Some(name) = taken.get((msg.wParam as usize).wrapping_sub(1)).cloned() {
                        shared.run(&name, true);
                    }
                }
                WM_APP => register(&mut taken),
                _ => {}
            }
        }
    });
}

#[cfg(not(windows))]
fn hotkeys(_shared: Arc<Shared>) {}

/// Tells the hotkeys' thread to take the macros' hotkeys again.
#[cfg(windows)]
fn hotkeys_changed(thread: u32) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_APP};
    if thread != 0 {
        unsafe {
            PostThreadMessageW(thread, WM_APP, 0, 0);
        }
    }
}

#[cfg(not(windows))]
fn hotkeys_changed(_thread: u32) {}

// ------------------------------------------------------------- the server --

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

/// The editor and its asks on 127.0.0.1 (a port Windows picks), each with the key.
fn serve(shared: Arc<Shared>) {
    let Ok(listener) = TcpListener::bind(("127.0.0.1", 0)) else {
        kit::log("couldn't start the editor's server");
        return;
    };
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
    let key = new_key();
    let _ = std::fs::write(home().join("link.json"), json!({"port": port, "key": key}).to_string());
    std::thread::spawn(move || {
        for s in listener.incoming().flatten() {
            let (shared, key) = (shared.clone(), key.clone());
            std::thread::spawn(move || {
                let _ = answer(s, &shared, &key, port);
            });
        }
    });
}

/// An ask: its method, path and body, if it has our key and is for us
/// (its Host is this port on 127.0.0.1 or localhost, so another site can't
/// reach it through a name of its own).
#[derive(Debug, PartialEq)]
pub struct Ask {
    pub method: String,
    pub path: String,
    pub body: Vec<u8>,
}

pub fn ask_of(raw: &[u8], key: &str, port: u16) -> Option<Ask> {
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&raw[..end]).ok()?;
    let mut lines = head.lines();
    let mut first = lines.next()?.split(' ');
    let (method, target) = (first.next()?.to_string(), first.next()?);
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    if !query.split('&').any(|kv| kv.strip_prefix("k=") == Some(key)) {
        return None;
    }
    let host = lines.clone().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim().eq_ignore_ascii_case("host").then(|| v.trim().to_ascii_lowercase())
    })?;
    if host != format!("127.0.0.1:{port}") && host != format!("localhost:{port}") {
        return None;
    }
    Some(Ask { method, path: path.to_string(), body: raw[end + 4..].to_vec() })
}

fn answer(mut s: TcpStream, shared: &Arc<Shared>, key: &str, port: u16) -> std::io::Result<()> {
    let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
    let mut raw = Vec::new();
    let mut b = [0u8; 8192];
    // The head, then as much body as it says (1 MB at most).
    loop {
        let n = s.read(&mut b)?;
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&b[..n]);
        if let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&raw[..end]).to_ascii_lowercase();
            let len = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok()))
                .unwrap_or(0)
                .min(1 << 20);
            if raw.len() >= end + 4 + len {
                raw.truncate(end + 4 + len);
                break;
            }
        }
        if raw.len() > (1 << 20) + 8192 {
            break;
        }
    }
    let reply = |s: &mut TcpStream, code: &str, kind: &str, body: &[u8]| {
        write!(
            s,
            "HTTP/1.1 {code}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
            body.len()
        )?;
        s.write_all(body)
    };
    let Some(a) = ask_of(&raw, key, port) else {
        return reply(&mut s, "403 Forbidden", "text/plain", b"");
    };
    match (a.method.as_str(), a.path.as_str()) {
        ("GET", "/") => reply(&mut s, "200 OK", "text/html; charset=utf-8", EDITOR.as_bytes()),
        ("GET", "/list") => reply(&mut s, "200 OK", "application/json", shared.listed().to_string().as_bytes()),
        ("POST", "/save") => {
            let v: Value = serde_json::from_slice(&a.body).unwrap_or(Value::Null);
            if !v["macros"].is_array() {
                return reply(&mut s, "400 Bad Request", "text/plain", b"");
            }
            match shared.set(steps::macros_of(&v)) {
                Ok(()) => reply(&mut s, "200 OK", "application/json", shared.listed().to_string().as_bytes()),
                Err(e) => reply(&mut s, "500 Internal Server Error", "text/plain", e.to_string().as_bytes()),
            }
        }
        ("POST", "/run") => {
            let v: Value = serde_json::from_slice(&a.body).unwrap_or(Value::Null);
            let name = v["name"].as_str().unwrap_or("");
            let found = shared.run(name, false);
            reply(&mut s, if found { "200 OK" } else { "404 Not Found" }, "application/json", b"{}")
        }
        _ => reply(&mut s, "404 Not Found", "text/plain", b""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_need_the_key_and_our_host() {
        let ok = b"POST /run?k=abc HTTP/1.1\r\nHost: 127.0.0.1:5000\r\nContent-Length: 2\r\n\r\n{}";
        assert_eq!(ask_of(ok, "abc", 5000), Some(Ask { method: "POST".into(), path: "/run".into(), body: b"{}".to_vec() }));
        assert_eq!(ask_of(ok, "abd", 5000), None);
        assert_eq!(ask_of(ok, "abc", 5001), None);
        let other = b"GET /list?k=abc HTTP/1.1\r\nHost: evil.example:5000\r\n\r\n";
        assert_eq!(ask_of(other, "abc", 5000), None);
        let local = b"GET /list?x=1&k=abc HTTP/1.1\r\nhost: LOCALHOST:5000\r\n\r\n";
        assert_eq!(ask_of(local, "abc", 5000).map(|a| a.path), Some("/list".into()));
    }

    #[test]
    fn the_card_lists_macros() {
        let list = steps::macros_of(&json!({"macros": [{"name": "Stream", "hotkey": "Ctrl+Alt+1", "steps": [{"do": "wait", "ms": 1}]}, {"name": "Quiet", "steps": []}]}));
        let mut problems = HashMap::new();
        problems.insert("Quiet".to_string(), "x".to_string());
        let c = card_of(&list, &problems);
        assert_eq!(c.rows.len(), 3);
        assert_eq!((c.rows[0].sub.as_str(), c.rows[0].action.as_str()), ("Ctrl+Alt+1", "run Stream"));
        assert_eq!(c.rows[1].sub, "x");
        assert_eq!(c.rows[2].action, "edit");
        assert_eq!(card_of(&[], &HashMap::new()).empty, "No macros yet");
    }
}
