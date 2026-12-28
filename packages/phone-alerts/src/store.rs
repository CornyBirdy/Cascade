//! What's kept between runs: this PC's identity and the paired phones,
//! encrypted to your Windows account (`kit::seal`) and deleted with the
//! package. Icons are plain PNGs beside Cascade's other files.

use std::net::SocketAddr;
use std::path::PathBuf;

use serde_json::{json, Value};

use crate::link::Me;

/// A phone that was paired: only this certificate gets in as `id`.
#[derive(Clone, Debug, PartialEq)]
pub struct Phone {
    pub id: String,
    pub name: String,
    pub cert: Vec<u8>,
    /// Where it was last.
    pub addr: Option<SocketAddr>,
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.is_empty() || !s.len().is_multiple_of(2) || !s.is_ascii() {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

#[cfg(windows)]
use kit::seal::{load, store};

#[cfg(not(windows))]
fn load(name: &str) -> Option<String> {
    std::fs::read_to_string(kit::seal::path(name)).ok()
}

#[cfg(not(windows))]
fn store(name: &str, text: &str) -> bool {
    let p = kit::seal::path(name);
    p.parent().is_some_and(|d| std::fs::create_dir_all(d).is_ok()) && std::fs::write(p, text).is_ok()
}

fn read(name: &str) -> Option<Value> {
    serde_json::from_str(&load(name)?).ok()
}

/// This PC as phones know it, made the first time. (A new one would have
/// every phone pair again, so it's kept with the pairings.)
pub fn me(name: &str) -> Option<Me> {
    let kept = read("me").and_then(|v| {
        let part = |k: &str| v.get(k).and_then(Value::as_str);
        Some(Me {
            id: part("id")?.to_string(),
            name: name.to_string(),
            cert: unhex(part("cert")?)?,
            key: unhex(part("key")?)?,
        })
    });
    if kept.is_some() {
        return kept;
    }
    let me = Me::new(name)?;
    store("me", &json!({ "id": me.id, "cert": hex(&me.cert), "key": hex(&me.key) }).to_string());
    Some(me)
}

pub fn phones() -> Vec<Phone> {
    let Some(Value::Array(list)) = read("phones") else { return Vec::new() };
    list.iter()
        .filter_map(|v| {
            let part = |k: &str| v.get(k).and_then(Value::as_str);
            Some(Phone {
                id: part("id")?.to_string(),
                name: part("name")?.to_string(),
                cert: unhex(part("cert")?)?,
                addr: part("addr").and_then(|a| a.parse().ok()),
            })
        })
        .collect()
}

pub fn keep_phones(list: &[Phone]) -> bool {
    let list: Vec<Value> = list
        .iter()
        .map(|p| json!({ "id": p.id, "name": p.name, "cert": hex(&p.cert), "addr": p.addr.map(|a| a.to_string()) }))
        .collect();
    store("phones", &Value::Array(list).to_string())
}

fn icons() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    base.join("Cascade").join("phone-alerts").join("icons")
}

/// Where the icon with this hash (as the phone gave it) goes; None if it
/// isn't a hash, as it names a file.
pub fn icon(hash: &str) -> Option<PathBuf> {
    let ok = (16..=64).contains(&hash.len()) && hash.bytes().all(|b| b.is_ascii_hexdigit());
    ok.then(|| icons().join(format!("{}.png", hash.to_ascii_lowercase())))
}

/// Keeps the icons folder small: past 300, the oldest go.
pub fn tidy_icons() {
    let Ok(dir) = std::fs::read_dir(icons()) else { return };
    let mut all: Vec<_> = dir
        .flatten()
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .filter(|(_, p)| p.extension().is_some_and(|x| x == "png" || x == "part"))
        .collect();
    all.sort_by_key(|e| std::cmp::Reverse(e.0));
    for (_, p) in all.into_iter().skip(300) {
        let _ = std::fs::remove_file(p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trips() {
        assert_eq!(unhex(&hex(&[0, 1, 0xAB, 0xFF])).unwrap(), [0, 1, 0xAB, 0xFF]);
        assert!(unhex("abc").is_none() && unhex("zz").is_none() && unhex("").is_none());
    }

    #[test]
    fn an_icon_only_from_a_hash() {
        assert!(icon("d41d8cd98f00b204e9800998ecf8427e").is_some());
        assert!(icon("../../../../evil").is_none());
        assert!(icon("d41d8cd98f00b204e9800998ecf8427/").is_none());
    }
}
