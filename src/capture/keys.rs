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

/// F12 on its own or with Shift: Windows keeps those two for debuggers and
/// won't register them for any app, so Cascade's keyboard hook takes them.
/// Some(whether Shift is in it) for one of them.
pub fn reserved_f12(mods: u32, vk: u32) -> Option<bool> {
    (vk == 0x7B && mods & !SHIFT == 0).then_some(mods & SHIFT != 0)
}

/// Windows only matches a shortcut when exactly its own modifiers are held, so
/// in a game F8 does nothing while Shift is held to sprint. These are the
/// combinations to take as well so that it does: for each of `taken`, its key
/// with more of Ctrl, Alt and Shift held, as (index in `taken`, modifiers, key).
/// One that is another of `taken`, or closer to it, is that one's; and Alt+F4
/// and Alt+Space stay the game's.
pub fn with_held(taken: &[(u32, u32)]) -> Vec<(usize, u32, u32)> {
    let mut list = Vec::new();
    for (i, &(mods, vk)) in taken.iter().enumerate() {
        for held in 1..=(ALT | CTRL | SHIFT) {
            if held & mods != mods || held == mods || (held & ALT != 0 && matches!(vk, 0x73 | 0x20)) {
                continue;
            }
            let better = |(j, &(m, k)): (usize, &(u32, u32))| {
                let more = m.count_ones().cmp(&mods.count_ones());
                k == vk && held & m == m && (more.is_gt() || (more.is_eq() && j < i))
            };
            if !taken.iter().enumerate().any(better) {
                list.push((i, held, vk));
            }
        }
    }
    list
}

/// Named keys: (the name shown, virtual key, other spellings read).
const NAMED: &[(&str, u32, &[&str])] = &[
    ("Home", 0x24, &[]),
    ("End", 0x23, &[]),
    ("Insert", 0x2D, &["ins"]),
    ("Delete", 0x2E, &["del"]),
    ("PageUp", 0x21, &["pgup"]),
    ("PageDown", 0x22, &["pgdn"]),
    ("Pause", 0x13, &[]),
    ("ScrollLock", 0x91, &[]),
    ("PrintScreen", 0x2C, &["prtsc"]),
    ("Space", 0x20, &[]),
    ("Up", 0x26, &[]),
    ("Down", 0x28, &[]),
    ("Left", 0x25, &[]),
    ("Right", 0x27, &[]),
];

fn vk(k: &str) -> Option<u32> {
    let b = k.as_bytes();
    if b.len() == 1 && (b[0].is_ascii_alphanumeric()) {
        return Some(b[0].to_ascii_uppercase() as u32);
    }
    if let Some(n) = k.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()) {
        return (1..=24).contains(&n).then_some(0x6F + n);
    }
    if let Some(n) = k.strip_prefix("num").and_then(|n| n.parse::<u32>().ok()) {
        return (n <= 9).then_some(0x60 + n);
    }
    NAMED.iter().find(|(name, _, other)| name.eq_ignore_ascii_case(k) || other.contains(&k)).map(|&(_, v, _)| v)
}

/// A key's name as `parse` reads it, or None for one a shortcut can't use.
pub fn key_name(vk: u32) -> Option<String> {
    match vk {
        0x30..=0x39 | 0x41..=0x5A => Some((vk as u8 as char).to_string()),
        0x70..=0x87 => Some(format!("F{}", vk - 0x6F)),
        0x60..=0x69 => Some(format!("Num{}", vk - 0x60)),
        _ => NAMED.iter().find(|&&(_, v, _)| v == vk).map(|(n, _, _)| n.to_string()),
    }
}

/// The modifiers' part of a shortcut's text ("Ctrl+Alt+").
pub fn mods_text(mods: u32) -> String {
    let mut s = String::new();
    for (bit, name) in [(CTRL, "Ctrl+"), (ALT, "Alt+"), (SHIFT, "Shift+"), (WIN, "Win+")] {
        if mods & bit != 0 {
            s += name;
        }
    }
    s
}

/// The text of a shortcut, as `parse` reads it back ("Ctrl+Shift+S").
pub fn text(mods: u32, vk: u32) -> Option<String> {
    let t = format!("{}{}", mods_text(mods), key_name(vk)?);
    parse(&t).map(|_| t)
}

/// The text of a key to hold down, as `parse` reads it back, from the keys
/// pressed into a shortcut box (`keygrab`'s, its modifiers as one each). None
/// for one that types something or moves the text cursor by itself: held,
/// it's taken from every app.
pub fn hold_text(pressed: &[u16]) -> Option<String> {
    let (mut mods, mut key) = (0, None);
    for &k in pressed {
        match k {
            crate::keygrab::ALT => mods |= ALT,
            crate::keygrab::CTRL => mods |= CTRL,
            crate::keygrab::SHIFT => mods |= SHIFT,
            crate::keygrab::WIN => mods |= WIN,
            k => key = Some(k as u32),
        }
    }
    let key = key?;
    // Function keys, the number pad, Pause, Scroll Lock and Insert.
    let alone = matches!(key, 0x70..=0x87 | 0x60..=0x69 | 0x13 | 0x91 | 0x2D);
    (mods & !SHIFT != 0 || alone).then(|| text(mods, key)).flatten()
}

/// The same shortcut, however it's written.
pub fn same(a: &str, b: &str) -> bool {
    matches!((parse(a), parse(b)), (Some(x), Some(y)) if x == y)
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

    #[test]
    fn knows_the_f12s_windows_keeps() {
        let f12 = |t: &str| parse(t).and_then(|(m, k)| reserved_f12(m, k));
        assert_eq!(f12("F12"), Some(false));
        assert_eq!(f12("Shift+F12"), Some(true));
        assert_eq!(f12("Ctrl+F12"), None);
        assert_eq!(f12("Alt+F12"), None);
        assert_eq!(f12("F11"), None);
    }

    #[test]
    fn works_with_other_modifiers_held() {
        let of = |t: &[&str]| {
            let taken: Vec<_> = t.iter().map(|t| parse(t).unwrap()).collect();
            with_held(&taken).into_iter().map(|(i, m, k)| (t[i].to_string(), text(m, k).unwrap())).collect::<Vec<_>>()
        };
        let all = of(&["F8"]);
        assert_eq!(all.len(), 7);
        for t in ["Shift+F8", "Ctrl+F8", "Alt+F8", "Ctrl+Alt+Shift+F8"] {
            assert!(all.contains(&("F8".into(), t.into())), "{t}");
        }
        // Each combination is one shortcut's: its own, or the one nearest to it.
        let two = of(&["F12", "Ctrl+F12"]);
        assert!(two.contains(&("F12".into(), "Shift+F12".into())));
        assert!(two.contains(&("Ctrl+F12".into(), "Ctrl+Shift+F12".into())));
        assert!(!two.iter().any(|(_, t)| t == "Ctrl+F12"));
        let mut texts: Vec<_> = of(&["F12", "Ctrl+F12", "Alt+F12"]).into_iter().map(|(_, t)| t).collect();
        texts.sort();
        let n = texts.len();
        texts.dedup();
        assert_eq!((n, texts.len()), (5, 5));
        // Ctrl+F11 needs its Ctrl, and closing the game stays Alt+F4.
        assert!(of(&["Ctrl+F11"]).iter().all(|(_, t)| t.starts_with("Ctrl+")));
        assert!(!of(&["F4"]).iter().any(|(_, t)| t.contains("Alt+")));
    }

    #[test]
    fn a_key_to_hold_types_nothing() {
        use crate::keygrab as g;
        assert_eq!(hold_text(&[g::ALT, b'Q' as u16]).as_deref(), Some("Alt+Q"));
        assert_eq!(hold_text(&[0x78]).as_deref(), Some("F9"));
        assert_eq!(hold_text(&[g::CTRL, g::SHIFT, 0x20]).as_deref(), Some("Ctrl+Shift+Space"));
        for typed in [&[b'Q' as u16][..], &[g::SHIFT, b'Q' as u16], &[0x20], &[0x25], &[g::ALT], &[g::BACKSPACE], &[]] {
            assert_eq!(hold_text(typed), None, "{typed:?}");
        }
    }

    #[test]
    fn writes_shortcuts_back() {
        assert_eq!(text(CTRL | SHIFT, b'S' as u32).as_deref(), Some("Ctrl+Shift+S"));
        assert_eq!(text(ALT, 0x79).as_deref(), Some("Alt+F10"));
        assert_eq!(text(0, 0x77).as_deref(), Some("F8"));
        assert_eq!(text(CTRL, 0x63).as_deref(), Some("Ctrl+Num3"));
        // A bare letter isn't a shortcut, and Ctrl alone isn't a key.
        assert_eq!(text(0, b'S' as u32), None);
        assert_eq!(text(CTRL, 0x11), None);
        assert!(same("alt + f10", "Alt+F10"));
        assert!(!same("Alt+F9", "Alt+F10"));
        for vk in (0x30..=0x5A).chain(0x60..=0x69).chain(0x70..=0x87).chain([0x24, 0x2C, 0x26]) {
            if let Some(t) = text(ALT, vk) {
                assert_eq!(parse(&t), Some((ALT, vk)), "{t}");
            }
        }
    }
}
