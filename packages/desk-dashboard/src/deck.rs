//! The button deck's keys, as kept in its tile's `opts`: `b1` to `b12` say
//! what each does (the numbers below, as Settings and the page number them),
//! `p1`… what with (an app, a website, keys, a layout), `g1`… a game's key.
//!
//! The page only says which key of which tile was pressed: what's done is
//! read here from the saved layout, so nothing else can ask the PC to run
//! something by posting to the dashboard.

use serde_json::Value;

/// What a key press does.
#[derive(Debug, PartialEq)]
pub enum Press {
    /// Asked of Cascade (`do clip`, `do shot`…).
    Cascade(&'static str),
    /// A media key, through Cascade.
    Media(&'static str),
    /// A game found on the PC, by its key.
    Game(String),
    /// An app, file or folder.
    Open(String),
    /// A website (http or https only).
    Web(String),
    /// Keys pressed together, as virtual-key codes.
    Keys(Vec<u16>),
    /// Show one of the dashboard's layouts.
    Layout(String),
    /// A command line, run by cmd.exe with no window.
    Command(String),
    /// One of the Macros package's macros, by name.
    Macro(String),
}

/// The keys' defaults: save a clip, screenshot, mute the mic, play/pause.
pub const DEFAULTS: [i64; 12] = [1, 2, 5, 6, 0, 0, 0, 0, 0, 0, 0, 0];

/// Key `n` (1 to 12) of a deck tile.
pub fn press_of(tile: &Value, n: usize) -> Option<Press> {
    if !(1..=12).contains(&n) {
        return None;
    }
    let o = &tile["opts"];
    let code = o[format!("b{n}")].as_i64().unwrap_or(DEFAULTS[n - 1]);
    let param = || o[format!("p{n}")].as_str().map(|s| s.trim().trim_matches('"').trim().to_string()).filter(|s| !s.is_empty());
    Some(match code {
        1 => Press::Cascade("clip"),
        2 => Press::Cascade("shot"),
        3 => Press::Cascade("record"),
        4 => Press::Cascade("mark"),
        5 => Press::Cascade("mic"),
        6 => Press::Media("play-pause"),
        7 => Press::Media("next"),
        8 => Press::Media("previous"),
        9 => Press::Game(o[format!("g{n}")].as_str().filter(|g| !g.is_empty())?.to_string()),
        10 => Press::Open(param()?),
        11 => Press::Web(param().filter(|u| {
            let l = u.to_ascii_lowercase();
            (l.starts_with("https://") || l.starts_with("http://")) && !u.contains(char::is_whitespace)
        })?),
        12 => Press::Keys(keys_of(&param()?)?),
        13 => Press::Keys(vec![0xAF]), // volume up
        14 => Press::Keys(vec![0xAE]), // volume down
        15 => Press::Keys(vec![0xAD]), // mute the PC's sound
        16 => Press::Layout(param()?),
        // As typed: quotes can matter to a command line.
        18 => Press::Macro(param()?),
        17 => Press::Command(o[format!("p{n}")].as_str().map(str::trim).filter(|c| !c.is_empty())?.to_string()),
        _ => return None,
    })
}

/// Runs `line` as cmd.exe would (`cmd /c`), with no window, in the user's
/// own folder (not the dashboard's).
pub fn run_command(line: &str) {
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
        // Not waited on here: a thread reaps it, so it leaves no zombie behind.
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(e) => kit::log(&format!("couldn't run the command: {e}")),
    }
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

/// Presses `vks` together, then lets go in the other order.
#[cfg(windows)]
pub fn send_keys(vks: &[u16]) {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP,
    };
    // Keys Windows wants marked "extended" (arrows, Insert, Delete, Home, End, Page Up/Down, Win).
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_shortcuts() {
        assert_eq!(keys_of("Ctrl+Shift+M"), Some(vec![0x11, 0x10, 0x4D]));
        assert_eq!(keys_of("win + d"), Some(vec![0x5B, 0x44]));
        assert_eq!(keys_of("Alt+F4"), Some(vec![0x12, 0x73]));
        assert_eq!(keys_of("F13"), Some(vec![0x7C]));
        assert_eq!(keys_of("Ctrl+Shift"), None);
        assert_eq!(keys_of("Ctrl+A+B"), None);
        assert_eq!(keys_of("Ctrl+Banana"), None);
    }

    #[test]
    fn reads_keys() {
        let t = json!({"kind": "deck", "opts": {"b1": 11, "p1": "https://example.com", "b2": 11, "p2": "file:///c:/x",
            "b3": 10, "p3": "\"C:\\Games\\a.exe\"", "b4": 16, "p4": "Gaming", "b5": 9, "b7": 13,
            "b8": 17, "p8": " \"C:\\My Tools\\x.exe\" --go ", "b9": 17, "p9": "  "}});
        assert_eq!(press_of(&t, 1), Some(Press::Web("https://example.com".into())));
        assert_eq!(press_of(&t, 2), None);
        assert_eq!(press_of(&t, 3), Some(Press::Open("C:\\Games\\a.exe".into())));
        assert_eq!(press_of(&t, 4), Some(Press::Layout("Gaming".into())));
        assert_eq!(press_of(&t, 5), None); // a game with none picked
        assert_eq!(press_of(&t, 6), None); // off by default
        assert_eq!(press_of(&t, 7), Some(Press::Keys(vec![0xAF])));
        assert_eq!(press_of(&json!({"kind": "deck"}), 1), Some(Press::Cascade("clip")));
        assert_eq!(press_of(&t, 8), Some(Press::Command("\"C:\\My Tools\\x.exe\" --go".into())));
        assert_eq!(press_of(&t, 9), None);
        let m = json!({"kind": "deck", "opts": {"b1": 18, "p1": "Start streaming", "b2": 18}});
        assert_eq!(press_of(&m, 1), Some(Press::Macro("Start streaming".into())));
        assert_eq!(press_of(&m, 2), None);
        assert_eq!(press_of(&t, 13), None);
    }
}
