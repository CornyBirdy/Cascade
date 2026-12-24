//! What Cascade keeps for a package's `options` (a sign-in token, the
//! things it follows): `packages\.options\<id>.json`, outside the package's
//! own folder, so an update keeps them and removing the package takes them
//! away (`forget`). Secrets are encrypted to your Windows account (DPAPI):
//! the file is no use on another PC or to another user, and the value is
//! never shown again, only replaced.
//!
//! A host package gets them over its stdin as `option <key>\t<value>` lines
//! when it starts and whenever they change (see `host`); it never reads the
//! file.

use std::collections::BTreeMap;
use std::path::PathBuf;

use super::{Manifest, Opt};

fn path(id: &str) -> PathBuf {
    super::dir().join(".options").join(format!("{id}.json"))
}

/// A secret as stored: "dpapi:" and the encrypted bytes as hex.
const SEALED: &str = "dpapi:";

fn read(id: &str) -> BTreeMap<String, String> {
    std::fs::read_to_string(path(id)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn write(id: &str, map: &BTreeMap<String, String>) -> Result<(), String> {
    let p = path(id);
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(map).map_err(|e| e.to_string())?;
    std::fs::write(&p, text).map_err(|e| e.to_string())
}

/// Every option of `m` with its value (a secret decrypted; the default where none is set).
pub fn load(m: &Manifest) -> Vec<(String, String)> {
    let stored = read(&m.id);
    m.options
        .iter()
        .map(|o| {
            let v = match stored.get(&o.key) {
                Some(v) if o.secret() => unseal(v).unwrap_or_default(),
                Some(v) => v.clone(),
                None => o.default.clone(),
            };
            (o.key.clone(), v)
        })
        .collect()
}

/// Whether option `o` of package `id` has been given a value (a secret's
/// is never read back, only whether there is one).
pub fn is_set(id: &str, o: &Opt) -> bool {
    read(id).get(&o.key).is_some_and(|v| !v.is_empty())
}

/// Whether package `p` has a secret (a sign-in) still to be given.
pub fn needs_setup(p: &super::Package) -> bool {
    p.m.options.iter().any(|o| o.secret() && !is_set(&p.m.id, o))
}

/// The value of a plain (not secret) option, or its default.
pub fn value(id: &str, o: &Opt) -> String {
    if o.secret() {
        return String::new();
    }
    read(id).get(&o.key).cloned().unwrap_or_else(|| o.default.clone())
}

/// Sets option `o` of package `id` (an empty secret takes it away).
pub fn set(id: &str, o: &Opt, value: &str) -> Result<(), String> {
    let mut map = read(id);
    let value = value.replace(['\t', '\r', '\n'], " ");
    if o.secret() {
        if value.trim().is_empty() {
            map.remove(&o.key);
        } else {
            map.insert(o.key.clone(), seal(value.trim()).ok_or("Windows couldn't encrypt it")?);
        }
    } else {
        map.insert(o.key.clone(), value);
    }
    write(id, &map)
}

/// Takes away everything kept for package `id` (it was removed): its
/// options, and the secrets it keeps itself (`packages\.secrets\<id>.*`,
/// see the packages' `kit::seal`).
pub fn forget(id: &str) {
    let _ = std::fs::remove_file(path(id));
    let prefix = format!("{id}.");
    if let Ok(rd) = std::fs::read_dir(super::dir().join(".secrets")) {
        for e in rd.flatten() {
            if e.file_name().to_string_lossy().starts_with(&prefix) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

fn seal(text: &str) -> Option<String> {
    crypt(text.as_bytes(), true).map(|b| format!("{SEALED}{}", hex(&b)))
}

fn unseal(stored: &str) -> Option<String> {
    let bytes = unhex(stored.strip_prefix(SEALED)?)?;
    String::from_utf8(crypt(&bytes, false)?).ok()
}

/// DPAPI for the user signed in: encrypts (`protect`) or decrypts `data`.
fn crypt(data: &[u8], protect: bool) -> Option<Vec<u8>> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::*;
    let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe {
        let ok = if protect {
            CryptProtectData(&input, PCWSTR::null(), None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        } else {
            CryptUnprotectData(&input, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        };
        if ok.is_err() || out.pbData.is_null() {
            return None;
        }
        let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(out.pbData as *mut _)));
        Some(bytes)
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trips() {
        assert_eq!(unhex(&hex(&[0, 1, 0xab, 0xff])), Some(vec![0, 1, 0xab, 0xff]));
        assert_eq!(unhex("abc"), None);
        assert_eq!(unhex("zz"), None);
    }

    #[test]
    fn secrets_round_trip() {
        let sealed = seal("ghp_example").unwrap();
        assert!(sealed.starts_with(SEALED));
        assert!(!sealed.contains("ghp_example"));
        assert_eq!(unseal(&sealed).as_deref(), Some("ghp_example"));
    }
}
