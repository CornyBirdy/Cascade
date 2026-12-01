//! Default apps: which app opens each kind of file, as Windows' Settings >
//! Apps > Default apps has it, without needing that app (a Store app, which
//! needs Explorer). Pick a file type, then one of the apps that can open it.
//!
//! Windows keeps a file type's choice in `...\FileExts\.ext\UserChoice`,
//! guarded by a hash of the type, the user, the app and the time, so other
//! programs can't change it behind your back. Cascade writes it the way the
//! Settings app does (the same hash), then asks Windows what the type opens
//! with now; if Windows turned the choice down, the old one is put back.

use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS, HWND};
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Shell::{
    AssocQueryStringW, SHChangeNotify, ASSOCF_NONE, ASSOCSTR, ASSOCSTR_EXECUTABLE, ASSOCSTR_FRIENDLYAPPNAME,
    SHCNE_ASSOCCHANGED, SHCNF_IDLIST,
};

use super::{reg_text, set_reg_text};
use crate::config;

const FILE_EXTS: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FileExts";

/// The kinds of file offered, by group.
const TYPES: &[(&str, &[(&str, &str)])] = &[
    (
        "Documents",
        &[
            (".txt", "Text"),
            (".log", "Log"),
            (".md", "Markdown"),
            (".pdf", "PDF"),
            (".docx", "Word document"),
            (".xlsx", "Excel workbook"),
            (".pptx", "PowerPoint"),
            (".csv", "CSV"),
            (".rtf", "Rich text"),
        ],
    ),
    (
        "Pictures",
        &[
            (".jpg", "JPEG"),
            (".png", "PNG"),
            (".gif", "GIF"),
            (".webp", "WebP"),
            (".bmp", "Bitmap"),
            (".svg", "SVG"),
            (".heic", "HEIC"),
        ],
    ),
    (
        "Video",
        &[
            (".mp4", "MP4"),
            (".mkv", "MKV"),
            (".avi", "AVI"),
            (".mov", "MOV"),
            (".webm", "WebM"),
            (".wmv", "WMV"),
        ],
    ),
    (
        "Music",
        &[
            (".mp3", "MP3"),
            (".wav", "WAV"),
            (".flac", "FLAC"),
            (".m4a", "M4A"),
            (".ogg", "OGG"),
            (".aac", "AAC"),
        ],
    ),
    ("Archives", &[(".zip", "ZIP"), (".rar", "RAR"), (".7z", "7z"), (".tar", "TAR"), (".gz", "GZ")]),
    (
        "Web and code",
        &[
            (".html", "HTML"),
            (".htm", "HTM"),
            (".json", "JSON"),
            (".xml", "XML"),
            (".ini", "INI"),
            (".ps1", "PowerShell script"),
            (".bat", "Batch file"),
        ],
    ),
];

// ------------------------------------------------------------ the hash --

/// MD5 of `data` (the hash Windows guards a choice with is built on it).
fn md5(data: &[u8]) -> [u8; 16] {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14,
        20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6,
        10, 15, 21,
    ];
    let k: Vec<u32> = (0..64).map(|i| ((i as f64 + 1.0).sin().abs() * 4294967296.0) as u32).collect();
    let (mut a0, mut b0, mut c0, mut d0) = (0x67452301u32, 0xefcdab89u32, 0x98badcfeu32, 0x10325476u32);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&((data.len() as u64).wrapping_mul(8)).to_le_bytes());
    for chunk in msg.chunks(64) {
        let m: Vec<u32> = chunk.chunks(4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])).collect();
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (mut f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            f = f.wrapping_add(a).wrapping_add(k[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(f.rotate_left(S[i]));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    let mut out = [0u8; 16];
    for (i, v) in [a0, b0, c0, d0].into_iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    out
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

/// The `Hash` Windows expects beside a `UserChoice`'s `ProgId`, for the
/// text `ext + sid + progid + time + experience` (lower case).
fn user_choice_hash(base: &str) -> String {
    let word = |b: &[u8], i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    let mut bytes: Vec<u8> = base.to_lowercase().encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
    bytes.extend([0, 0]);
    let sum = md5(&bytes);
    let len = bytes.len() as u32;
    let length = u32::from(len & 4 == 0) + (len >> 2) - 1;
    if length <= 1 {
        return String::new();
    }
    let rounds = ((length - 2) >> 1) + 1;
    let (m1, m2) = (word(&sum, 0) | 1, word(&sum, 4) | 1);

    // First pass.
    let (a1, a2) = {
        let (md51, md52) = (m1.wrapping_add(0x69FB0000), m2.wrapping_add(0x13DB0000));
        let (mut cache, mut out1, mut out2, mut p) = (0u32, 0u32, 0u32, 0usize);
        for _ in 0..rounds {
            let r0 = word(&bytes, p).wrapping_add(out1);
            let r1 = word(&bytes, p + 4);
            p += 8;
            let r2a = r0.wrapping_mul(md51).wrapping_sub(0x10FA9605u32.wrapping_mul(r0 >> 16));
            let r2b = 0x79F8A395u32.wrapping_mul(r2a).wrapping_add(0x689B6B9Fu32.wrapping_mul(r2a >> 16));
            let r3 = 0xEA970001u32.wrapping_mul(r2b).wrapping_sub(0x3C101569u32.wrapping_mul(r2b >> 16));
            let r4 = r3.wrapping_add(r1);
            let r5 = cache.wrapping_add(r3);
            let r6a = r4.wrapping_mul(md52).wrapping_sub(0x3CE8EC25u32.wrapping_mul(r4 >> 16));
            let r6b = 0x59C3AF2Du32.wrapping_mul(r6a).wrapping_sub(0x2232E0F1u32.wrapping_mul(r6a >> 16));
            out1 = 0x1EC90001u32.wrapping_mul(r6b).wrapping_add(0x35BD1EC9u32.wrapping_mul(r6b >> 16));
            out2 = r5.wrapping_add(out1);
            cache = out2;
        }
        (out1, out2)
    };

    // Second pass.
    let (b1, b2) = {
        let (mut cache, mut out1, mut out2, mut p) = (0u32, 0u32, 0u32, 0usize);
        for _ in 0..rounds {
            let r0 = word(&bytes, p).wrapping_add(out1);
            p += 8;
            let r1a = r0.wrapping_mul(m1);
            let r1b = 0xB1110000u32.wrapping_mul(r1a).wrapping_sub(0x30674EEFu32.wrapping_mul(r1a >> 16));
            let r2a = 0x5B9F0000u32.wrapping_mul(r1b).wrapping_sub(0x78F7A461u32.wrapping_mul(r1b >> 16));
            let r2b = 0x12CEB96Du32.wrapping_mul(r2a >> 16).wrapping_sub(0x46930000u32.wrapping_mul(r2a));
            let r3 = 0x1D830000u32.wrapping_mul(r2b).wrapping_add(0x257E1D83u32.wrapping_mul(r2b >> 16));
            let r4a = m2.wrapping_mul(r3.wrapping_add(word(&bytes, p - 4)));
            let r4b = 0x16F50000u32.wrapping_mul(r4a).wrapping_sub(0x5D8BE90Bu32.wrapping_mul(r4a >> 16));
            let r5a = 0x96FF0000u32.wrapping_mul(r4b).wrapping_sub(0x2C7C6901u32.wrapping_mul(r4b >> 16));
            let r5b = 0x2B890000u32.wrapping_mul(r5a).wrapping_add(0x7C932B89u32.wrapping_mul(r5a >> 16));
            out1 = 0x9F690000u32.wrapping_mul(r5b).wrapping_sub(0x405B6097u32.wrapping_mul(r5b >> 16));
            out2 = out1.wrapping_add(cache).wrapping_add(r3);
            cache = out2;
        }
        (out1, out2)
    };

    let mut out = [0u8; 8];
    out[..4].copy_from_slice(&(b1 ^ a1).to_le_bytes());
    out[4..].copy_from_slice(&(b2 ^ a2).to_le_bytes());
    base64(&out)
}

// ------------------------------------------------------------- reading --

/// Asks Windows about a file type (".txt"), a ProgID or a program ("notepad.exe").
fn assoc(what: ASSOCSTR, name: &str) -> Option<String> {
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    let found = unsafe {
        AssocQueryStringW(ASSOCF_NONE, what, &HSTRING::from(name), PCWSTR::null(), Some(PWSTR(buf.as_mut_ptr())), &mut len)
    };
    if found.is_err() {
        return None;
    }
    let text = String::from_utf16_lossy(&buf[..(len as usize).saturating_sub(1).min(buf.len())]);
    (!text.trim().is_empty()).then_some(text)
}

/// The names of a key's values (and their text, for the ones that hold text).
fn value_names(root: HKEY, key: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    unsafe {
        let mut handle = HKEY::default();
        if RegOpenKeyExW(root, &HSTRING::from(key), Some(0), KEY_READ, &mut handle) != ERROR_SUCCESS {
            return out;
        }
        for i in 0.. {
            let mut name = [0u16; 512];
            let mut name_len = name.len() as u32;
            let mut data = [0u16; 512];
            let mut size = (data.len() * 2) as u32;
            let mut kind = REG_VALUE_TYPE(0);
            let r = RegEnumValueW(
                handle,
                i,
                Some(PWSTR(name.as_mut_ptr())),
                &mut name_len,
                None,
                Some(&mut kind as *mut REG_VALUE_TYPE as *mut u32),
                Some(data.as_mut_ptr() as *mut u8),
                Some(&mut size),
            );
            if r == ERROR_MORE_DATA {
                continue;
            }
            if r != ERROR_SUCCESS {
                break;
            }
            let text = if kind == REG_SZ || kind == REG_EXPAND_SZ {
                let chars = &data[..(size as usize / 2).min(data.len())];
                let end = chars.iter().position(|&c| c == 0).unwrap_or(chars.len());
                String::from_utf16_lossy(&chars[..end])
            } else {
                String::new()
            };
            out.push((String::from_utf16_lossy(&name[..name_len as usize]), text));
        }
        let _ = RegCloseKey(handle);
    }
    out
}

fn user_choice_key(ext: &str) -> String {
    format!("{FILE_EXTS}\\{ext}\\UserChoice")
}

/// The name of the app `ext` opens with now.
fn current_name(ext: &str) -> String {
    assoc(ASSOCSTR_FRIENDLYAPPNAME, ext).unwrap_or_else(|| "None".into())
}

/// An app that can open a type of file.
pub(crate) struct Candidate {
    pub(crate) progid: String,
    pub(crate) name: String,
}

/// The apps Windows lists for `ext`: the ProgIDs and programs registered for it.
pub(crate) fn candidates(ext: &str) -> Vec<Candidate> {
    let mut progids: Vec<String> = Vec::new();
    let mut add = |p: String| {
        let p = p.trim().to_string();
        if !p.is_empty() && !progids.iter().any(|q| q.eq_ignore_ascii_case(&p)) {
            progids.push(p);
        }
    };
    if let Some(p) = reg_text(HKEY_CLASSES_ROOT, ext, "") {
        add(p);
    }
    if let Some(p) = reg_text(HKEY_CURRENT_USER, &user_choice_key(ext), "ProgId") {
        add(p);
    }
    for key in [format!("{ext}\\OpenWithProgids"), format!("SystemFileAssociations\\{ext}\\OpenWithProgids")] {
        for (n, _) in value_names(HKEY_CLASSES_ROOT, &key) {
            add(n);
        }
    }
    for (n, _) in value_names(HKEY_CURRENT_USER, &format!("{FILE_EXTS}\\{ext}\\OpenWithProgids")) {
        add(n);
    }
    for key in [format!("{ext}\\OpenWithList"), format!("SystemFileAssociations\\{ext}\\OpenWithList")] {
        for (n, exe) in value_names(HKEY_CLASSES_ROOT, &key) {
            if n.len() == 1 && exe.to_lowercase().ends_with(".exe") {
                add(format!("Applications\\{exe}"));
            }
        }
    }
    for (n, exe) in value_names(HKEY_CURRENT_USER, &format!("{FILE_EXTS}\\{ext}\\OpenWithList")) {
        if n.len() == 1 && exe.to_lowercase().ends_with(".exe") {
            add(format!("Applications\\{exe}"));
        }
    }
    let mut out: Vec<Candidate> = Vec::new();
    for progid in progids {
        let ask = progid.strip_prefix("Applications\\").unwrap_or(&progid).to_string();
        let Some(name) = assoc(ASSOCSTR_FRIENDLYAPPNAME, &ask) else { continue };
        if !out.iter().any(|c| c.name.eq_ignore_ascii_case(&name)) {
            out.push(Candidate { progid, name });
        }
    }
    out.sort_by_key(|c| c.name.to_lowercase());
    out
}

// ------------------------------------------------------------- writing --

/// Windows' own wording, part of what the hash is made from.
const EXPERIENCE: &str = "User Choice set via Windows User Experience {D18B6DD5-6124-4341-9318-804003BAFA0B}";

/// The time now, to the minute, as the hash wants it (high word, then low).
fn hash_time() -> String {
    let t = unsafe { windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime() };
    let ticks = (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64;
    let ticks = ticks - ticks % 600_000_000;
    format!("{:08x}{:08x}", ticks >> 32, ticks & 0xFFFF_FFFF)
}

fn delete_choice(ext: &str) -> bool {
    let r = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, &HSTRING::from(user_choice_key(ext))) };
    r == ERROR_SUCCESS || r == windows::Win32::Foundation::ERROR_FILE_NOT_FOUND
}

/// Makes `progid` what `ext` opens with. False if Windows wouldn't have it.
pub(crate) fn set_choice(ext: &str, progid: &str) -> bool {
    let Some(sid) = crate::avatar::user_sid() else { return false };
    let key = user_choice_key(ext);
    let before = (reg_text(HKEY_CURRENT_USER, &key, "ProgId"), reg_text(HKEY_CURRENT_USER, &key, "Hash"));
    let restore = |why: &str| {
        config::log(&format!("defaults: {ext} to {progid} didn't take ({why}), putting {:?} back", before.0));
        delete_choice(ext);
        if let (Some(p), Some(h)) = &before {
            set_reg_text(HKEY_CURRENT_USER, &key, "ProgId", p);
            set_reg_text(HKEY_CURRENT_USER, &key, "Hash", h);
        }
    };
    if !delete_choice(ext) {
        config::log(&format!("defaults: couldn't clear the choice for {ext}"));
        return false;
    }
    if !set_reg_text(HKEY_CURRENT_USER, &key, "ProgId", progid) {
        restore("ProgId");
        return false;
    }
    let hash = user_choice_hash(&format!("{ext}{sid}{progid}{}{EXPERIENCE}", hash_time()));
    if hash.is_empty() || !set_reg_text(HKEY_CURRENT_USER, &key, "Hash", &hash) {
        restore("Hash");
        return false;
    }
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
    // Windows ignores a choice whose hash it doesn't agree with: ask what the type opens with now.
    let ask = progid.strip_prefix("Applications\\").unwrap_or(progid);
    if let (Some(want), Some(now)) = (assoc(ASSOCSTR_EXECUTABLE, ask), assoc(ASSOCSTR_EXECUTABLE, ext)) {
        if !want.eq_ignore_ascii_case(&now) {
            restore("Windows kept another app");
            return false;
        }
    }
    config::log(&format!("defaults: {ext} now opens with {progid}"));
    true
}

// -------------------------------------------------------------- picking --

/// Settings > Apps > Default apps > File types: pick a type, then an app.
/// The list stays so several can be changed.
pub fn pick(owner: HWND) {
    use crate::menu::{self, Entry, Item, Place};
    let mut at = windows::Win32::Foundation::POINT::default();
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut at);
    }
    let mut place = Place::Cursor;
    let mut flat: Vec<&str> = Vec::new();
    for (_, list) in TYPES {
        flat.extend(list.iter().map(|(e, _)| *e));
    }
    loop {
        let mut id = 0usize;
        let mut entries = Vec::new();
        for (group, list) in TYPES {
            let subs = list
                .iter()
                .map(|(ext, label)| {
                    id += 1;
                    Entry::Item(Item {
                        id,
                        text: format!("{label} ({ext})"),
                        hint: current_name(ext),
                        enabled: true,
                        ..Default::default()
                    })
                })
                .collect();
            entries.push(menu::sub(*group, subs));
        }
        let picked = menu::show(owner, entries, place);
        let Some(ext) = picked.checked_sub(1).and_then(|i| flat.get(i).copied()) else { break };
        place = Place::Centre(at);
        let apps = candidates(ext);
        if apps.is_empty() {
            super::tell(format!("Windows lists no app for {ext} files."));
            continue;
        }
        let now = current_name(ext);
        let entries = apps
            .iter()
            .enumerate()
            .map(|(i, a)| menu::check(i + 1, a.name.as_str(), a.name.eq_ignore_ascii_case(&now)))
            .collect();
        let Some(app) = menu::show(owner, entries, place).checked_sub(1).and_then(|i| apps.get(i)) else {
            continue;
        };
        if !set_choice(ext, &app.progid) {
            super::tell(format!(
                "Windows wouldn't let Cascade change {ext} files to {}. Right-click one > Open with > Choose another app > Always instead.",
                app.name
            ));
        }
        super::changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md5_known_values() {
        let hex = |d: [u8; 16]| d.iter().map(|b| format!("{b:02x}")).collect::<String>();
        assert_eq!(hex(md5(b"")), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(hex(md5(b"abc")), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(hex(md5(&[b'a'; 100])), "36a92cc94a9e0fa21f625f8bfb007adf");
    }

    #[test]
    fn base64_known_values() {
        assert_eq!(base64(b"Man"), "TWFu");
        assert_eq!(base64(b"Ma"), "TWE=");
        assert_eq!(base64(&[0u8; 8]), "AAAAAAAAAAA=");
    }
}
