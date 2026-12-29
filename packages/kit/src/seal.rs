//! Keeping a secret a package got by itself (a sign-in it was handed back,
//! like Discord's token) in its own file, encrypted to your Windows account
//! (DPAPI), so it's no use on another PC or to another user.

use std::path::PathBuf;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{LocalFree, HLOCAL};
use windows_sys::Win32::Security::Cryptography::*;

fn crypt(data: &[u8], protect: bool) -> Option<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
    let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: null_mut() };
    unsafe {
        let ok = if protect {
            CryptProtectData(&input, null(), null(), null(), null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        } else {
            CryptUnprotectData(&input, null_mut(), null(), null(), null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        };
        if ok == 0 || out.pbData.is_null() {
            return None;
        }
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData as HLOCAL);
        Some(v)
    }
}

/// `%APPDATA%\Cascade\packages\.secrets\<package>.<name>`: Cascade
/// deletes a package's when it's removed.
pub fn path(name: &str) -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    let id = std::env::var("CASCADE_PACKAGE").unwrap_or_else(|_| "package".into());
    base.join("Cascade").join("packages").join(".secrets").join(format!("{id}.{name}"))
}

/// Writes `text` encrypted to file `name` (see `path`).
pub fn store(name: &str, text: &str) -> bool {
    let Some(b) = crypt(text.as_bytes(), true) else { return false };
    let p = path(name);
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    std::fs::write(p, b).is_ok()
}

/// Reads what `store` wrote, if it's there and is this user's.
pub fn load(name: &str) -> Option<String> {
    let b = std::fs::read(path(name)).ok()?;
    String::from_utf8(crypt(&b, false)?).ok()
}

pub fn forget(name: &str) {
    let _ = std::fs::remove_file(path(name));
}
