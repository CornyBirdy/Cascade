//! Shortcut text ("Alt+F10", "Ctrl+Shift+S") as RegisterHotKey's modifiers and key.

pub const ALT: u32 = 0x1;
pub const CTRL: u32 = 0x2;
pub const SHIFT: u32 = 0x4;
pub const WIN: u32 = 0x8;

/// (modifiers, virtual key), or None if it isn't a shortcut Cascade can register.
pub fn parse(text: &str) -> Option<(u32, u32)> {
    let mut mods = 0;
    let mut key = None;
    for part in text.split('+').map(|p| p.trim().to_ascii_lowercase()).filter(|p| !p.is_empty()) {
        match part.as_str() {
            "alt" => mods |= ALT,
            "ctrl" | "control" => mods |= CTRL,
            "shift" => mods |= SHIFT,
            "win" | "windows" => mods |= WIN,
            k => key = Some(vk(k)?),
        }
    }
    let key = key?;
    // A bare letter or digit would take the key from every app; function
    // keys and the like may stand alone.
    let plain = (0x30..=0x5A).contains(&key);
    (mods != 0 || !plain).then_some((mods, key))
}

fn vk(k: &str) -> Option<u32> {
    let b = k.as_bytes();
    if b.len() == 1 && (b[0].is_ascii_alphanumeric()) {
        return Some(b[0].to_ascii_uppercase() as u32);
    }
    if let Some(n) = k.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()) {
        return (1..=24).contains(&n).then_some(0x6F + n);
    }
    Some(match k {
        "home" => 0x24,
        "end" => 0x23,
        "insert" | "ins" => 0x2D,
        "delete" | "del" => 0x2E,
        "pageup" | "pgup" => 0x21,
        "pagedown" | "pgdn" => 0x22,
        "pause" => 0x13,
        "scrolllock" => 0x91,
        "printscreen" | "prtsc" => 0x2C,
        "space" => 0x20,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_shortcuts() {
        assert_eq!(parse("Alt+F10"), Some((ALT, 0x79)));
        assert_eq!(parse("ctrl + shift + s"), Some((CTRL | SHIFT, b'S' as u32)));
        assert_eq!(parse("F8"), Some((0, 0x77)));
        assert_eq!(parse("S"), None);
        assert_eq!(parse("Alt+Nope"), None);
        assert_eq!(parse(""), None);
    }
}
