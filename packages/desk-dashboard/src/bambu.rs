//! The 3D printer tile's side of the 3D printer package (`bambu-printer`):
//! that package talks to the printer and runs its camera, and says where to
//! ask in `%APPDATA%\Cascade\bambu-printer\link.json` (a port on 127.0.0.1
//! and a key). This asks it for the status while a printer tile can be seen,
//! and passes its camera on to the phone.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};

/// The package's port and key, if it's running (or ran).
fn link() -> Option<(u16, String)> {
    let base = std::env::var_os("APPDATA").map(PathBuf::from)?;
    let text = std::fs::read_to_string(base.join("Cascade").join("bambu-printer").join("link.json")).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    let key = v["key"].as_str().filter(|k| k.chars().all(|c| c.is_ascii_alphanumeric()))?;
    Some((v["port"].as_u64().and_then(|p| u16::try_from(p).ok()).filter(|&p| p > 0)?, key.to_string()))
}

/// Opens `path` on the package, the request sent.
fn ask(path: &str) -> Option<TcpStream> {
    let (port, key) = link()?;
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_millis(500)).ok()?;
    write!(s, "GET {path}?k={key} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").ok()?;
    Some(s)
}

/// What the tile shows when the package can't be asked.
fn missing() -> Value {
    json!({"online": false, "problem": "No printer package", "camera": "off"})
}

/// The printer's status, from the package.
pub fn status() -> Value {
    let Some(s) = ask("/status") else { return missing() };
    let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
    let mut got = Vec::new();
    if s.take(256 * 1024).read_to_end(&mut got).is_err() && got.is_empty() {
        return missing();
    }
    body_of(&got).unwrap_or_else(missing)
}

/// The JSON after a 200 reply's headers.
pub fn body_of(reply: &[u8]) -> Option<Value> {
    let at = reply.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&reply[..at]).ok()?;
    if !head.starts_with("HTTP/1.1 200") && !head.starts_with("HTTP/1.0 200") {
        return None;
    }
    serde_json::from_slice(&reply[at + 4..]).ok()
}

/// The camera, passed straight on to the phone (the package's reply,
/// headers and all), until either end goes.
pub fn camera(mut to: TcpStream) -> std::io::Result<()> {
    let Some(mut from) = ask("/cam") else {
        return to.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Type: text/plain\r\nContent-Length: 9\r\nConnection: close\r\n\r\nNo camera");
    };
    let _ = to.set_nodelay(true);
    std::io::copy(&mut from, &mut to).map(|_| ())
}

/// Asks for the status every 2 seconds while `on`, telling `tell`.
pub fn watch(on: Arc<AtomicBool>, tell: impl Fn(Value) + Send + 'static) {
    std::thread::spawn(move || loop {
        if on.load(Ordering::Relaxed) {
            tell(status());
            for _ in 0..8 {
                std::thread::sleep(Duration::from_millis(250));
            }
        } else {
            std::thread::sleep(Duration::from_millis(250));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_replies() {
        let ok = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"online\":true,\"percent\":42}";
        assert_eq!(body_of(ok).unwrap()["percent"], 42);
        assert!(body_of(b"HTTP/1.1 403 Forbidden\r\n\r\n").is_none());
        assert!(body_of(b"HTTP/1.1 200 OK\r\n\r\nnot json").is_none());
    }
}
