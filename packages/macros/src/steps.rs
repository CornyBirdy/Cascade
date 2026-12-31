//! A macro's steps: what each can be, read from macros.json, and doing them.

use serde_json::{json, Value};
use std::time::Duration;

/// The most steps a macro has, and the longest wait (ms).
pub const MAX_STEPS: usize = 64;
pub const MAX_WAIT: u64 = 60_000;

/// One step of a macro.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// Keys pressed together ("Ctrl+Shift+M"), as virtual-key codes.
    Keys(Vec<u16>),
    /// Text typed as it is.
    Text(String),
    /// A pause, in milliseconds.
    Wait(u64),
    /// An app, file or folder (or a program's name, such as notepad).
    Open(String),
    /// A website (http or https only).
    Web(String),
    /// A command line, run by cmd.exe with no window.
    Command(String),
    /// A media key, through Cascade (play-pause, next, previous).
    Media(&'static str),
    /// The PC's volume: up, down, mute (as the keyboard's keys).
    Volume(u16),
    /// Asked of Cascade: save a clip, a screenshot, record, bookmark, mute the mic.
    Cascade(&'static str),
}

/// A step from macros.json, or None if it isn't one (or isn't allowed).
pub fn step_of(v: &Value) -> Option<Step> {
    let s = |k: &str| v[k].as_str().map(str::trim).filter(|s| !s.is_empty() && s.len() <= 2000);
    Some(match v["do"].as_str()? {
        "keys" => Step::Keys(keys_of(s("keys")?)?),
        // Typed as written: spaces at the ends count.
        "text" => Step::Text(v["text"].as_str().filter(|t| !t.is_empty() && t.len() <= 2000)?.to_string()),
        "wait" => Step::Wait(v["ms"].as_u64().or_else(|| v["ms"].as_str()?.trim().parse().ok())?.min(MAX_WAIT)),
        "open" => Step::Open(s("path")?.trim_matches('"').to_string()),
        "web" => Step::Web(s("url").filter(|u| {
            let l = u.to_ascii_lowercase();
            (l.starts_with("https://") || l.starts_with("http://")) && !u.contains(char::is_whitespace)
        })?.to_string()),
        "command" => Step::Command(s("line")?.to_string()),
        "media" => Step::Media(match s("key")? {
            "play-pause" => "play-pause",
            "next" => "next",
            "previous" => "previous",
            _ => return None,
        }),
        "volume" => Step::Volume(match s("key")? {
            "up" => 0xAF,
            "down" => 0xAE,
            "mute" => 0xAD,
            _ => return None,
        }),
        "cascade" => Step::Cascade(match s("what")? {
            "clip" => "clip",
            "shot" => "shot",
            "record" => "record",
            "mark" => "mark",
            "mic" => "mic",
            _ => return None,
        }),
        _ => return None,
    })
}

/// A macro as saved: its name, its hotkey ("" for none) and its steps.
#[derive(Clone, Debug, PartialEq)]
pub struct Macro {
    pub name: String,
    pub hotkey: String,
    pub steps: Vec<Value>,
}

/// The macros in macros.json's `{"macros": [...]}`, kept to what can be
/// done: named once each (case aside), up to 200, steps as given (an
/// unknown step is kept, so a newer one isn't lost, and skipped when run).
pub fn macros_of(v: &Value) -> Vec<Macro> {
    let mut out: Vec<Macro> = Vec::new();
    for m in v["macros"].as_array().into_iter().flatten().take(200) {
        let Some(name) = m["name"].as_str().map(str::trim).filter(|n| !n.is_empty() && n.len() <= 60) else { continue };
        if out.iter().any(|o| o.name.eq_ignore_ascii_case(name)) {
            continue;
        }
        let hotkey = m["hotkey"].as_str().map(str::trim).filter(|h| keys_of(h).is_some()).unwrap_or("").to_string();
        let steps = m["steps"].as_array().map(|s| s.iter().take(MAX_STEPS).filter(|x| x.is_object()).cloned().collect()).unwrap_or_default();
        out.push(Macro { name: name.to_string(), hotkey, steps });
    }
    out
}

/// Back to macros.json's form.
pub fn json_of(list: &[Macro]) -> Value {
    json!({"macros": list.iter().map(|m| json!({"name": m.name, "hotkey": m.hotkey, "steps": m.steps})).collect::<Vec<_>>()})
}

/// Does `steps` one after another (the unknown ones skipped).
pub fn run(steps: &[Value]) {
    for v in steps {
        match step_of(v) {
            Some(Step::Keys(vks)) => send_keys(&vks),
            Some(Step::Text(t)) => type_text(&t),
            Some(Step::Wait(ms)) => std::thread::sleep(Duration::from_millis(ms)),
            Some(Step::Open(p) | Step::Web(p)) => open(&p),
            Some(Step::Command(line)) => command(&line),
            Some(Step::Media(k)) => kit::media(k),
            Some(Step::Volume(vk)) => send_keys(&[vk]),
            Some(Step::Cascade(what)) => kit::say(&format!("do {what}")),
            None => {}
        }
        // A moment between steps, so the app in front keeps up.
        std::thread::sleep(Duration::from_millis(30));
    }
}

/// A hotkey as RegisterHotKey wants it: (modifiers, key).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn hotkey_of(text: &str) -> Option<(u32, u32)> {
    let vks = keys_of(text)?;
    let (main, mods) = vks.split_last()?;
    // A hotkey needs Ctrl, Alt or Win (Shift alone, or none, would take typing away).
    let mut m = 0x4000; // MOD_NOREPEAT
    for &k in mods {
        m |= match k {
            0x12 => 0x1, // MOD_ALT
            0x11 => 0x2, // MOD_CONTROL
            0x10 => 0x4, // MOD_SHIFT
            0x5B => 0x8, // MOD_WIN
            _ => 0,
        };
    }
    let function_key = (0x70..=0x87).contains(main);
    (m & 0xB != 0 || function_key).then_some((m, *main as u32))
}

/// "Ctrl+Shift+M" as virtual-key codes: any of Ctrl, Shift, Alt and Win,
/// then one other key.
pub fn keys_of(text: &str) -> Option<Vec<u16>> {
    let mut out = Vec::new();
    let mut main = None;
    for part in text.split('+').map(|p| p.trim().to_ascii_lowercase()) {
        let vk: u16 = match part.as_str() {
            "ctrl" | "control" => 0x11,
            "shift" => 0x10,
            "alt" => 0x12,
            "win" | "windows" | "super" => 0x5B,
            _ => {
                if main.is_some() {
                    return None;
                }
                main = Some(key_of(&part)?);
                continue;
            }
        };
        if !out.contains(&vk) {
            out.push(vk);
        }
    }
    out.push(main?);
    Some(out)
}

fn key_of(k: &str) -> Option<u16> {
    let b = k.as_bytes();
    if b.len() == 1 && (b[0].is_ascii_alphanumeric()) {
        return Some(b[0].to_ascii_uppercase() as u16);
    }
    if let Some(n) = k.strip_prefix('f').and_then(|n| n.parse::<u16>().ok()).filter(|n| (1..=24).contains(n)) {
        return Some(0x6F + n);
    }
    Some(match k {
        "space" => 0x20,
        "enter" | "return" => 0x0D,
        "tab" => 0x09,
        "esc" | "escape" => 0x1B,
        "backspace" => 0x08,
        "delete" | "del" => 0x2E,
        "insert" | "ins" => 0x2D,
        "home" => 0x24,
        "end" => 0x23,
        "pageup" | "pgup" => 0x21,
        "pagedown" | "pgdn" => 0x22,
        "up" => 0x26,
        "down" => 0x28,
        "left" => 0x25,
        "right" => 0x27,
        "printscreen" | "prtsc" => 0x2C,
        "pause" => 0x13,
        _ => return None,
    })
}

/// Waits (up to a second) until Ctrl, Shift, Alt and Win are let go, so a
/// hotkey's own keys don't join the macro's.
#[cfg(windows)]
pub fn wait_for_hands_off() {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    for _ in 0..50 {
        let held = [0x10, 0x11, 0x12, 0x5B, 0x5C].iter().any(|&vk| unsafe { GetAsyncKeyState(vk) } as u16 & 0x8000 != 0);
        if !held {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(not(windows))]
pub fn wait_for_hands_off() {}

/// Presses `vks` together, then lets go in the other order.
#[cfg(windows)]
pub fn send_keys(vks: &[u16]) {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP,
    };
    let extended = |vk: u16| matches!(vk, 0x21..=0x28 | 0x2D | 0x2E | 0x5B);
    let key = |vk: u16, up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: (if up { KEYEVENTF_KEYUP } else { 0 }) | (if extended(vk) { KEYEVENTF_EXTENDEDKEY } else { 0 }),
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let mut all: Vec<INPUT> = vks.iter().map(|&v| key(v, false)).collect();
    all.extend(vks.iter().rev().map(|&v| key(v, true)));
    unsafe {
        SendInput(all.len() as u32, all.as_ptr(), std::mem::size_of::<INPUT>() as i32);
    }
}

#[cfg(not(windows))]
pub fn send_keys(vks: &[u16]) {
    kit::log(&format!("would press {vks:?}"));
}

/// Types `text` as it is, whatever the keyboard's layout (Unicode keys).
#[cfg(windows)]
pub fn type_text(text: &str) {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE,
    };
    let key = |unit: u16, up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: 0,
                wScan: unit,
                dwFlags: KEYEVENTF_UNICODE | if up { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    // A new line as Enter (apps read it from that key, not a character).
    for (k, line) in text.split('\n').enumerate() {
        if k > 0 {
            send_keys(&[0x0D]);
        }
        let units: Vec<u16> = line.trim_end_matches('\r').encode_utf16().collect();
        for chunk in units.chunks(64) {
            let all: Vec<INPUT> = chunk.iter().flat_map(|&u| [key(u, false), key(u, true)]).collect();
            unsafe {
                SendInput(all.len() as u32, all.as_ptr(), std::mem::size_of::<INPUT>() as i32);
            }
        }
    }
}

#[cfg(not(windows))]
pub fn type_text(text: &str) {
    kit::log(&format!("would type {} characters", text.chars().count()));
}

/// Opens an app, file, folder or website the way Explorer would.
#[cfg(windows)]
pub fn open(link: &str) {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let w: Vec<u16> = link.encode_utf16().chain(std::iter::once(0)).collect();
    let verb: Vec<u16> = "open\0".encode_utf16().collect();
    unsafe {
        ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), w.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL);
    }
}

#[cfg(not(windows))]
pub fn open(link: &str) {
    kit::log(&format!("would open {link}"));
}

/// Runs `line` as cmd.exe would (`cmd /c`), with no window, in the user's
/// own folder, and doesn't wait for it.
pub fn command(line: &str) {
    let mut c = std::process::Command::new("cmd");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.raw_arg(format!("/c {line}")).creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    c.arg("/c").arg(line);
    if let Some(home) = std::env::var_os("USERPROFILE") {
        c.current_dir(home);
    }
    c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    match c.spawn() {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(e) => kit::log(&format!("couldn't run a command: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_steps() {
        assert_eq!(step_of(&json!({"do": "keys", "keys": "Ctrl+C"})), Some(Step::Keys(vec![0x11, 0x43])));
        assert_eq!(step_of(&json!({"do": "text", "text": " hi "})), Some(Step::Text(" hi ".into())));
        assert_eq!(step_of(&json!({"do": "wait", "ms": 999_999})), Some(Step::Wait(MAX_WAIT)));
        assert_eq!(step_of(&json!({"do": "wait", "ms": "250"})), Some(Step::Wait(250)));
        assert_eq!(step_of(&json!({"do": "web", "url": "file:///c:/x"})), None);
        assert_eq!(step_of(&json!({"do": "open", "path": "\"C:\\a b\\x.exe\""})), Some(Step::Open("C:\\a b\\x.exe".into())));
        assert_eq!(step_of(&json!({"do": "volume", "key": "mute"})), Some(Step::Volume(0xAD)));
        assert_eq!(step_of(&json!({"do": "cascade", "what": "format c:"})), None);
        assert_eq!(step_of(&json!({"do": "nope"})), None);
    }

    #[test]
    fn reads_macros() {
        let v = json!({"macros": [
            {"name": " Stream ", "hotkey": "Ctrl+Alt+1", "steps": [{"do": "wait", "ms": 1}, 5]},
            {"name": "stream", "steps": []},
            {"name": "", "steps": []},
            {"name": "Bad key", "hotkey": "Ctrl+Banana"}
        ]});
        let m = macros_of(&v);
        assert_eq!(m.len(), 2);
        assert_eq!((m[0].name.as_str(), m[0].hotkey.as_str(), m[0].steps.len()), ("Stream", "Ctrl+Alt+1", 1));
        assert_eq!(m[1].hotkey, "");
        assert_eq!(macros_of(&json_of(&m)), m);
    }

    #[test]
    fn reads_hotkeys() {
        assert_eq!(hotkey_of("Ctrl+Alt+1"), Some((0x4003, 0x31)));
        assert_eq!(hotkey_of("Win+Shift+S"), Some((0x400C, 0x53)));
        assert_eq!(hotkey_of("F13"), Some((0x4000, 0x7C)));
        assert_eq!(hotkey_of("Shift+A"), None);
        assert_eq!(hotkey_of("A"), None);
    }
}
