//! KDE Connect's packets (protocol 8), as this package needs them: a line
//! of JSON each, the identity both ends open with, and the code both show
//! when pairing. Written from the protocol, not from KDE Connect's code.

use serde_json::{json, Map, Value};

pub const VERSION: u64 = 8;
/// The port KDE Connect listens on (it moves up if that's taken).
pub const PORT: u16 = 1716;
pub const PORTS: std::ops::RangeInclusive<u16> = 1716..=1764;

pub const IDENTITY: &str = "kdeconnect.identity";
pub const PAIR: &str = "kdeconnect.pair";
pub const NOTIFICATION: &str = "kdeconnect.notification";
pub const NOTIFICATION_REQUEST: &str = "kdeconnect.notification.request";
pub const NOTIFICATION_REPLY: &str = "kdeconnect.notification.reply";
pub const NOTIFICATION_ACTION: &str = "kdeconnect.notification.action";
pub const BATTERY: &str = "kdeconnect.battery";

/// A packet from the phone.
#[derive(Clone, Debug, PartialEq)]
pub struct Packet {
    pub kind: String,
    pub body: Map<String, Value>,
    /// A file that comes with it: its size, and the phone's port it waits on.
    pub payload: Option<(u64, u16)>,
}

impl Packet {
    pub fn parse(line: &[u8]) -> Option<Packet> {
        let v: Value = serde_json::from_slice(line).ok()?;
        let kind = v.get("type")?.as_str()?.to_string();
        let body = v.get("body").and_then(Value::as_object).cloned().unwrap_or_default();
        let port = v.get("payloadTransferInfo").and_then(|t| t.get("port")).and_then(Value::as_u64);
        let size = v.get("payloadSize").and_then(Value::as_u64);
        let payload = match (size, port.and_then(|p| u16::try_from(p).ok())) {
            (Some(s), Some(p)) if s > 0 && p > 0 => Some((s, p)),
            _ => None,
        };
        Some(Packet { kind, body, payload })
    }

    /// (KDE Connect on a computer writes some ids as numbers.)
    pub fn text(&self, key: &str) -> String {
        match self.body.get(key) {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Number(n)) => n.to_string(),
            _ => String::new(),
        }
    }

    pub fn flag(&self, key: &str) -> bool {
        self.body.get(key).and_then(Value::as_bool).unwrap_or(false)
    }

    pub fn number(&self, key: &str) -> Option<i64> {
        self.body.get(key).and_then(Value::as_i64)
    }
}

/// A packet to send, as its line.
pub fn line(kind: &str, body: Value) -> Vec<u8> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    let mut out = json!({ "id": now, "type": kind, "body": body }).to_string().into_bytes();
    out.push(b'\n');
    out
}

/// Who this PC says it is. `to`: the device it's meant for, when that's
/// known (KDE Connect then turns away a connection that found another).
pub fn identity(id: &str, name: &str, to: Option<&str>) -> Vec<u8> {
    let mut body = json!({
        "deviceId": id,
        "deviceName": name,
        "deviceType": "desktop",
        "protocolVersion": VERSION,
        "incomingCapabilities": [NOTIFICATION, BATTERY],
        "outgoingCapabilities": [NOTIFICATION_REQUEST, NOTIFICATION_REPLY, NOTIFICATION_ACTION],
    });
    if let Some(to) = to {
        body["targetDeviceId"] = json!(to);
        body["targetProtocolVersion"] = json!(VERSION);
    }
    line(IDENTITY, body)
}

/// A device's name as KDE Connect allows it.
pub fn clean_name(name: &str) -> String {
    let s: String = name.chars().filter(|c| !c.is_control() && !"\"',;:.!?()[]<>".contains(*c)).take(32).collect();
    s.trim().to_string()
}

pub fn valid_id(id: &str) -> bool {
    (32..=38).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

type Der<'a> = (u8, &'a [u8], &'a [u8], &'a [u8]);

/// A DER value at the start of `d`: its tag, its content, its whole
/// encoding, and what follows.
fn der(d: &[u8]) -> Option<Der<'_>> {
    let (&tag, &first) = (d.first()?, d.get(1)?);
    let (len, head) = if first < 0x80 {
        (first as usize, 2)
    } else {
        let n = (first & 0x7F) as usize;
        if n == 0 || n > 4 {
            return None;
        }
        let len = d.get(2..2 + n)?.iter().fold(0usize, |a, &b| a << 8 | b as usize);
        (len, 2 + n)
    };
    let end = head.checked_add(len)?;
    Some((tag, d.get(head..end)?, d.get(..end)?, d.get(end..)?))
}

/// What a certificate says: its subject's common name (KDE Connect puts the
/// device's id there) and its public key (SubjectPublicKeyInfo, DER).
pub fn cert_parts(cert: &[u8]) -> Option<(String, Vec<u8>)> {
    const COMMON_NAME: &[u8] = &[0x55, 0x04, 0x03];
    let (_, cert, ..) = der(cert)?;
    let (_, mut rest, ..) = der(cert)?;
    // version [0] (optional), serial, signature, issuer, validity, subject, key.
    if rest.first() == Some(&0xA0) {
        rest = der(rest)?.3;
    }
    for _ in 0..4 {
        rest = der(rest)?.3;
    }
    let (_, mut names, _, rest) = der(rest)?;
    let key = der(rest)?.2.to_vec();
    let mut name = None;
    while !names.is_empty() {
        let (_, set, _, next) = der(names)?;
        let (_, pair, ..) = der(set)?;
        let (_, oid, _, value) = der(pair)?;
        if oid == COMMON_NAME {
            name = String::from_utf8(der(value)?.1.to_vec()).ok();
        }
        names = next;
    }
    Some((name?, key))
}

/// The eight characters both ends show while pairing: from both public keys
/// and when the pairing was asked for, so someone in between can't match it.
pub fn code(a: &[u8], b: &[u8], asked: i64) -> String {
    let (hi, lo) = if a < b { (b, a) } else { (a, b) };
    let mut h = ring::digest::Context::new(&ring::digest::SHA256);
    h.update(hi);
    h.update(lo);
    h.update(asked.to_string().as_bytes());
    h.finish().as_ref()[..4].iter().map(|b| format!("{b:02X}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_packets() {
        let p = Packet::parse(
            br#"{"id":1,"type":"kdeconnect.notification","body":{"id":"0|a|1","silent":true},"payloadSize":10,"payloadTransferInfo":{"port":1739}}"#,
        )
        .unwrap();
        assert_eq!((p.kind.as_str(), p.text("id").as_str(), p.flag("silent")), (NOTIFICATION, "0|a|1", true));
        assert_eq!(p.payload, Some((10, 1739)));
        // Nothing to fetch without both a size and a port.
        let p = Packet::parse(br#"{"type":"x","body":{},"payloadSize":10,"payloadTransferInfo":{}}"#).unwrap();
        assert_eq!(p.payload, None);
        assert!(Packet::parse(b"not json").is_none());
        assert!(Packet::parse(br#"{"body":{}}"#).is_none());
    }

    #[test]
    fn names_and_ids() {
        assert_eq!(clean_name("Corny's \"PC\" (main)"), "Cornys PC main");
        assert_eq!(clean_name("...").len(), 0);
        assert!(valid_id("0123456789abcdef0123456789abcdef"));
        assert!(!valid_id("short"));
        assert!(!valid_id("0123456789abcdef0123456789abcd/."));
    }

    #[test]
    fn the_code_is_the_same_at_both_ends() {
        assert_eq!(code(b"aaa", b"bbb", 5), code(b"bbb", b"aaa", 5));
        assert_ne!(code(b"aaa", b"bbb", 5), code(b"aaa", b"bbb", 6));
        assert_eq!(code(b"aaa", b"bbb", 5).len(), 8);
    }

    #[test]
    fn broken_certificates_are_turned_down() {
        assert!(cert_parts(&[]).is_none());
        assert!(cert_parts(&[0x30, 0x84, 0xFF, 0xFF, 0xFF, 0xFF]).is_none());
        assert!(cert_parts(&[0x30, 0x02, 0x30, 0x00]).is_none());
    }
}
