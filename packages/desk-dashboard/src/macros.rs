//! The button deck's side of the Macros package (`macros`): that package
//! keeps and runs the macros, and says where to ask in
//! `%APPDATA%\Cascade\macros\link.json` (a port on 127.0.0.1 and a key).

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::time::Duration;

use serde_json::{json, Value};

/// The package's port and key, if it's running (or ran).
fn link() -> Option<(u16, String)> {
    let base = std::env::var_os("APPDATA").map(PathBuf::from)?;
    let text = std::fs::read_to_string(base.join("Cascade").join("macros").join("link.json")).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    let key = v["key"].as_str().filter(|k| k.chars().all(|c| c.is_ascii_alphanumeric()))?;
    Some((v["port"].as_u64().and_then(|p| u16::try_from(p).ok()).filter(|&p| p > 0)?, key.to_string()))
}

/// Asks the package `method path` with `body`: its reply's JSON, if 200.
fn ask(method: &str, path: &str, body: &str) -> Option<Value> {
    let (port, key) = link()?;
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_millis(500)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(3))).ok()?;
    write!(
        s,
        "{method} {path}?k={key} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .ok()?;
    let mut got = Vec::new();
    let _ = s.take(1 << 20).read_to_end(&mut got);
    crate::bambu::body_of(&got)
}

/// The macros' names (None: the package isn't on).
pub fn names() -> Option<Vec<String>> {
    let v = ask("GET", "/list", "")?;
    Some(v["macros"].as_array()?.iter().filter_map(|m| m["name"].as_str().map(str::to_string)).collect())
}

/// Runs macro `name` (it runs in the package; this doesn't wait for it).
pub fn run(name: &str) -> bool {
    ask("POST", "/run", &json!({"name": name}).to_string()).is_some()
}
