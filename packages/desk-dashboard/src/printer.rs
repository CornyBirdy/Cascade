//! A Bambu Lab printer on the local network (made for the P2S; the X1, P1
//! and A1 talk the same way): what it's printing, from its own MQTT broker
//! (TLS on port 8883, user `bblp`, the printer's LAN access code), and its
//! camera (see `camera`). Nothing goes through Bambu's cloud.
//!
//! The printer sends `device/<serial>/report` messages, each only what
//! changed, so they're merged into one picture of it; a `pushall` asks for
//! everything at the start. It's connected while a printer tile is on show,
//! and in between if prints go in Cascade's notch (`job_of`): one quiet
//! connection on the network at home.

use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

/// Where the printer is and how to get in.
#[derive(Clone, Debug, PartialEq)]
pub struct Printer {
    pub ip: IpAddr,
    pub serial: String,
    pub code: String,
}

impl Printer {
    /// From the package's options; None until all three are set.
    pub fn from(ip: &str, serial: &str, code: &str) -> Option<Printer> {
        let (serial, code) = (serial.trim().to_ascii_uppercase(), code.trim().to_string());
        let ip = ip.trim().parse().ok()?;
        let ok = |s: &str, max: usize| !s.is_empty() && s.len() <= max && s.chars().all(|c| c.is_ascii_alphanumeric());
        (ok(&serial, 32) && ok(&code, 32)).then_some(Printer { ip, serial, code })
    }

    /// The camera's stream (RTSP over TLS, as the X1, P2S and H2D give it).
    pub fn camera_url(&self) -> String {
        format!("rtsps://bblp:{}@{}:322/streaming/live/1", self.code, self.ip)
    }
}

/// What the printer thread is told.
pub enum Want {
    /// The printer to use (None: not set up).
    Printer(Option<Printer>),
    /// Whether anyone wants to know: a printer tile's on show, or prints go
    /// in the notch.
    Shown(bool),
}

// ------------------------------------------------------------------ MQTT --

fn remaining_len(mut n: usize, out: &mut Vec<u8>) {
    loop {
        let mut b = (n % 128) as u8;
        n /= 128;
        if n > 0 {
            b |= 0x80;
        }
        out.push(b);
        if n == 0 {
            break;
        }
    }
}

fn packet(kind: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![kind];
    remaining_len(body.len(), &mut out);
    out.extend_from_slice(body);
    out
}

fn string(s: &str, out: &mut Vec<u8>) {
    out.extend_from_slice(&(s.len() as u16).to_be_bytes());
    out.extend_from_slice(s.as_bytes());
}

pub fn connect_packet(client: &str, user: &str, pass: &str) -> Vec<u8> {
    let mut b = Vec::new();
    string("MQTT", &mut b);
    b.push(4); // 3.1.1
    b.push(0xC2); // user, password, clean session
    b.extend_from_slice(&60u16.to_be_bytes());
    string(client, &mut b);
    string(user, &mut b);
    string(pass, &mut b);
    packet(0x10, &b)
}

pub fn subscribe_packet(id: u16, topic: &str) -> Vec<u8> {
    let mut b = id.to_be_bytes().to_vec();
    string(topic, &mut b);
    b.push(0);
    packet(0x82, &b)
}

pub fn publish_packet(topic: &str, payload: &[u8]) -> Vec<u8> {
    let mut b = Vec::new();
    string(topic, &mut b);
    b.extend_from_slice(payload);
    packet(0x30, &b)
}

/// One whole packet from the front of `buf`: its type byte and body, and
/// how many bytes it took. None until it has all arrived.
pub fn take_packet(buf: &[u8]) -> Option<(u8, &[u8], usize)> {
    let kind = *buf.first()?;
    let (mut len, mut mul, mut i) = (0usize, 1usize, 1usize);
    loop {
        let b = *buf.get(i)?;
        len += (b & 0x7F) as usize * mul;
        i += 1;
        if b & 0x80 == 0 {
            break;
        }
        mul *= 128;
        if i > 4 {
            return Some((0, &[], buf.len())); // nonsense: drop it all
        }
    }
    let end = i.checked_add(len)?;
    (buf.len() >= end).then(|| (kind, &buf[i..end], end))
}

/// A PUBLISH packet's topic and payload (QoS 0; a packet id is skipped).
pub fn publish_of(kind: u8, body: &[u8]) -> Option<(&str, &[u8])> {
    if kind & 0xF0 != 0x30 || body.len() < 2 {
        return None;
    }
    let n = u16::from_be_bytes([body[0], body[1]]) as usize;
    let topic = std::str::from_utf8(body.get(2..2 + n)?).ok()?;
    let skip = if kind & 0x06 != 0 { 2 } else { 0 };
    Some((topic, body.get(2 + n + skip..)?))
}

// ---------------------------------------------------------------- report --

/// Merges a report (only what changed) into what's known.
pub fn merge(into: &mut Value, from: &Value) {
    match (into, from) {
        (Value::Object(a), Value::Object(b)) => {
            for (k, v) in b {
                match a.get_mut(k) {
                    Some(old) if old.is_object() && v.is_object() => merge(old, v),
                    _ => {
                        a.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        (a, b) => *a = b.clone(),
    }
}

/// What the dashboard shows of what's known.
pub fn summary(known: &Value) -> Value {
    let p = &known["print"];
    let num = |k: &str| p[k].as_f64().or_else(|| p[k].as_str().and_then(|s| s.parse().ok()));
    json!({
        "online": true,
        "state": p["gcode_state"].as_str().unwrap_or(""),
        "percent": num("mc_percent"),
        "left": num("mc_remaining_time"),
        "name": p["subtask_name"].as_str().filter(|s| !s.is_empty()).or(p["gcode_file"].as_str()).unwrap_or(""),
        "layer": num("layer_num"),
        "layers": num("total_layer_num"),
        "nozzle": num("nozzle_temper"),
        "nozzle_to": num("nozzle_target_temper"),
        "bed": num("bed_temper"),
        "bed_to": num("bed_target_temper"),
        "chamber": num("chamber_temper"),
        "error": num("print_error").filter(|&e| e != 0.0),
    })
}

/// A print under way as a row in Cascade's open notch, from `summary`.
pub fn job_of(s: &Value) -> Option<kit::Job> {
    if s["online"] != true {
        return None;
    }
    let verb = match s["state"].as_str()? {
        "RUNNING" => "Printing",
        "PAUSE" => "Paused:",
        "PREPARE" | "SLICING" => "Getting ready to print",
        _ => return None,
    };
    let name = s["name"].as_str().unwrap_or("").trim();
    let name = name.trim_end_matches(".3mf").trim_end_matches(".gcode");
    let mut j = kit::Job::new(format!("{verb} {}", if name.is_empty() { "a model" } else { name }));
    let percent = s["percent"].as_f64().filter(|_| s["state"] != "PREPARE" && s["state"] != "SLICING");
    let mut note = Vec::new();
    if let Some(p) = percent {
        j = j.progress(p as f32 / 100.0);
        note.push(format!("{p:.0}%"));
    }
    if let Some(m) = s["left"].as_f64().filter(|&m| m >= 1.0 && percent.is_some()) {
        note.push(match (m as u64 / 60, m as u64 % 60) {
            (0, m) => format!("{m} min left"),
            (h, 0) => format!("{h} h left"),
            (h, m) => format!("{h} h {m} min left"),
        });
    }
    Some(j.note(note.join(" \u{b7} ")))
}

fn offline(problem: &str) -> Value {
    json!({"online": false, "problem": problem})
}

// ------------------------------------------------------------------- TLS --

/// The printer's certificate is its own (signed by Bambu, not a public
/// authority, and named for its serial), so it isn't checked: the access
/// code is what keeps others out, and this only ever talks on the LAN.
#[derive(Debug)]
struct AnyCert(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for AnyCert {
    fn verify_server_cert(
        &self,
        _: &rustls::pki_types::CertificateDer<'_>,
        _: &[rustls::pki_types::CertificateDer<'_>],
        _: &rustls::pki_types::ServerName<'_>,
        _: &[u8],
        _: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

type Tls = rustls::StreamOwned<rustls::ClientConnection, TcpStream>;

fn open(p: &Printer, port: u16) -> Result<Tls, String> {
    // ring's own (the printers offer nothing post-quantum to go with the other).
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AnyCert(provider)))
        .with_no_client_auth();
    let name = rustls::pki_types::ServerName::IpAddress(p.ip.into());
    let conn = rustls::ClientConnection::new(Arc::new(config), name).map_err(|e| e.to_string())?;
    let tcp = TcpStream::connect_timeout(&SocketAddr::new(p.ip, port), Duration::from_secs(5))
        .map_err(|_| "Can't reach the printer (is it on, and on this network?)".to_string())?;
    tcp.set_read_timeout(Some(Duration::from_secs(5))).map_err(|e| e.to_string())?;
    tcp.set_write_timeout(Some(Duration::from_secs(5))).map_err(|e| e.to_string())?;
    let _ = tcp.set_nodelay(true);
    Ok(rustls::StreamOwned::new(conn, tcp))
}

/// What ended a connection: the printer's problem in words, or that the
/// thread was told something new (and goes round again).
enum End {
    Problem(String),
    Told,
}

/// Talks to the printer until it drops, or something's told.
fn session(p: &Printer, port: u16, tell: &dyn Fn(Value), rx: &Receiver<Want>, pending: &mut Vec<Want>) -> End {
    let mut s = match open(p, port) {
        Ok(s) => s,
        Err(e) => return End::Problem(e),
    };
    let client = format!("cascade-dash-{:x}", std::process::id());
    let hello = connect_packet(&client, "bblp", &p.code);
    if s.write_all(&hello).and_then(|_| s.flush()).is_err() {
        return End::Problem("The printer closed the connection. Is LAN mode on?".into());
    }
    let mut buf = Vec::new();
    let mut known = json!({});
    let mut ready = false;
    let mut chunk = [0u8; 16 * 1024];
    let mut pinged = Instant::now();
    let mut heard = Instant::now();
    let mut told_at = Instant::now() - Duration::from_secs(10);
    let mut dirty = false;
    loop {
        match rx.try_recv() {
            // Already connected: that's what it asks for.
            Ok(Want::Shown(true)) => {}
            Ok(w) => {
                pending.push(w);
                return End::Told;
            }
            Err(TryRecvError::Disconnected) => return End::Told,
            Err(TryRecvError::Empty) => {}
        }
        match s.read(&mut chunk) {
            Ok(0) => {
                return End::Problem(if ready {
                    "The printer closed the connection".into()
                } else {
                    "The printer closed the connection. Check its access code and that LAN mode is on.".into()
                })
            }
            Ok(n) => {
                heard = Instant::now();
                buf.extend_from_slice(&chunk[..n]);
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(_) => return End::Problem("Lost the printer".into()),
        }
        while let Some((kind, body, used)) = take_packet(&buf) {
            match kind & 0xF0 {
                0x20 => {
                    // CONNACK: 0 is in; 4 and 5 are a wrong user or password.
                    match body.get(1).copied().unwrap_or(255) {
                        0 => {
                            ready = true;
                            let sub = subscribe_packet(1, &format!("device/{}/report", p.serial));
                            let ask = publish_packet(
                                &format!("device/{}/request", p.serial),
                                br#"{"pushing":{"sequence_id":"0","command":"pushall"}}"#,
                            );
                            if s.write_all(&sub).and_then(|_| s.write_all(&ask)).and_then(|_| s.flush()).is_err() {
                                return End::Problem("Lost the printer".into());
                            }
                        }
                        4 | 5 => return End::Problem("The printer turned the access code down: check it in its settings".into()),
                        _ => return End::Problem("The printer said no".into()),
                    }
                }
                0x30 => {
                    if let Some((_, payload)) = publish_of(kind, body) {
                        if let Ok(v) = serde_json::from_slice::<Value>(payload) {
                            if v.get("print").is_some() {
                                merge(&mut known, &v);
                                dirty = true;
                            }
                        }
                    }
                }
                _ => {} // SUBACK, PINGRESP
            }
            buf.drain(..used);
        }
        // Reports come several a second while printing: at most one a second goes on.
        if dirty && told_at.elapsed() >= Duration::from_secs(1) {
            dirty = false;
            told_at = Instant::now();
            tell(summary(&known));
        }
        if ready && pinged.elapsed() >= Duration::from_secs(30) {
            pinged = Instant::now();
            if s.write_all(&[0xC0, 0]).and_then(|_| s.flush()).is_err() {
                return End::Problem("Lost the printer".into());
            }
        }
        if heard.elapsed() >= Duration::from_secs(if ready { 95 } else { 15 }) {
            return End::Problem(if ready { "The printer stopped answering" } else { "The printer didn't answer" }.into());
        }
    }
}

/// The printer's thread: connected while it's set up and shown, telling
/// `tell` what it's doing (at most once a second) or why it can't.
pub fn run(rx: Receiver<Want>, port: u16, tell: impl Fn(Value) + Send + 'static) {
    std::thread::spawn(move || {
        let (mut printer, mut shown) = (None::<Printer>, false);
        let mut pending: Vec<Want> = Vec::new();
        let mut wait = Duration::from_secs(5);
        // The problem last logged: a printer that's off all day says it once.
        let mut logged = String::new();
        loop {
            let next = if pending.is_empty() {
                if printer.is_some() && shown {
                    rx.try_recv().ok()
                } else {
                    match rx.recv() {
                        Ok(w) => Some(w),
                        Err(_) => return,
                    }
                }
            } else {
                Some(pending.remove(0))
            };
            match next {
                Some(Want::Printer(p)) => {
                    if p != printer {
                        wait = Duration::from_secs(5);
                        if p.is_none() {
                            tell(offline("Not set up"));
                        }
                    }
                    printer = p;
                    continue;
                }
                Some(Want::Shown(on)) => {
                    shown = on;
                    continue;
                }
                None => {}
            }
            let Some(p) = printer.clone().filter(|_| shown) else { continue };
            match session(&p, port, &tell, &rx, &mut pending) {
                End::Told => {}
                End::Problem(why) => {
                    if why != logged {
                        kit::log(&format!("printer: {why}"));
                        logged.clone_from(&why);
                    }
                    tell(offline(&why));
                    // Try again soon, then less often; anything told cuts the wait short.
                    if let Ok(w) = rx.recv_timeout(wait) {
                        pending.push(w);
                    }
                    wait = (wait * 2).min(Duration::from_secs(60));
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn makes_and_reads_mqtt_packets() {
        let c = connect_packet("me", "bblp", "12345678");
        assert_eq!(c[0], 0x10);
        assert_eq!(c[1] as usize, c.len() - 2);
        assert_eq!(&c[2..8], b"\0\x04MQTT");
        assert_eq!(c[9], 0xC2);
        let s = subscribe_packet(1, "device/X/report");
        assert_eq!(&s[..4], &[0x82, 20, 0, 1]);
        // A long publish needs two length bytes.
        let big = vec![b'x'; 300];
        let p = publish_packet("t", &big);
        assert_eq!(&p[..3], &[0x30, 0xAF, 0x02]);
        let (kind, body, used) = take_packet(&p).unwrap();
        assert_eq!((kind, used), (0x30, p.len()));
        assert_eq!(publish_of(kind, body), Some(("t", &big[..])));
        assert!(take_packet(&p[..100]).is_none());
        assert!(take_packet(&[]).is_none());
    }

    #[test]
    fn merges_reports() {
        let mut known = json!({});
        merge(&mut known, &json!({"print": {"gcode_state": "RUNNING", "mc_percent": 10, "nozzle_temper": 219.5, "subtask_name": "Benchy"}}));
        merge(&mut known, &json!({"print": {"mc_percent": 11, "mc_remaining_time": 42}}));
        let s = summary(&known);
        assert_eq!(s["state"], "RUNNING");
        assert_eq!(s["percent"], 11.0);
        assert_eq!(s["left"], 42.0);
        assert_eq!(s["nozzle"], 219.5);
        assert_eq!(s["name"], "Benchy");
        assert_eq!(s["error"], Value::Null);
    }

    #[test]
    fn a_print_as_the_notch_shows_it() {
        let mut s = json!({"online": true, "state": "RUNNING", "name": "Benchy.gcode.3mf", "percent": 42.0, "left": 72.0});
        let j = job_of(&s).unwrap();
        assert_eq!((j.title.as_str(), j.note.as_str()), ("Printing Benchy", "42% \u{b7} 1 h 12 min left"));
        assert_eq!((j.progress, j.stop), (Some(0.42), false));
        s["state"] = json!("PREPARE");
        assert_eq!(job_of(&s).unwrap().progress, None);
        for over in ["FINISH", "IDLE", "FAILED", ""] {
            s["state"] = json!(over);
            assert_eq!(job_of(&s), None);
        }
        assert_eq!(job_of(&offline("x")), None);
    }

    #[test]
    fn reads_the_options() {
        let p = Printer::from(" 192.168.1.50 ", "01p00a123456789", "12345678").unwrap();
        assert_eq!(p.serial, "01P00A123456789");
        assert_eq!(p.camera_url(), "rtsps://bblp:12345678@192.168.1.50:322/streaming/live/1");
        assert!(Printer::from("printer.local", "x", "y").is_none());
        assert!(Printer::from("192.168.1.50", "", "12345678").is_none());
        assert!(Printer::from("192.168.1.50", "ABC", "12 34").is_none());
    }
}
