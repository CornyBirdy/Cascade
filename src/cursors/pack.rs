//! Reading a downloaded cursor pack: which of its files is which pointer.
//! Packs come with an `.inf` that says (it's what "right-click > Install"
//! runs), and those without one are told by their files' names, which
//! nearly all follow the names in Windows' own list ("Normal Select",
//! "Link Select"...) or its files' ("aero_link").

use super::draw::{Role, ROLES};
use std::collections::HashMap;

/// An `.inf`'s text, whichever way it was saved.
pub fn text_of(bytes: &[u8]) -> String {
    match bytes {
        [0xFF, 0xFE, rest @ ..] => {
            let wide: Vec<u16> = rest.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
            String::from_utf16_lossy(&wide)
        }
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// A line without its comment (a `;` that isn't inside quotes).
fn code(line: &str) -> &str {
    let mut quoted = false;
    for (i, c) in line.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ';' if !quoted => return line[..i].trim(),
            _ => {}
        }
    }
    line.trim()
}

/// The parts of `line` between commas (those inside quotes don't count),
/// without their quotes.
fn fields(line: &str) -> Vec<String> {
    let (mut out, mut quoted) = (vec![String::new()], false);
    for c in line.chars() {
        match c {
            '"' => quoted = !quoted,
            ',' if !quoted => out.push(String::new()),
            c => out.last_mut().unwrap().push(c),
        }
    }
    out.iter().map(|f| f.trim().to_string()).collect()
}

/// `text` with its `%names%` filled in from the pack's [Strings].
fn filled(text: &str, strings: &HashMap<String, String>) -> String {
    let (mut out, mut rest) = (String::new(), text);
    while let Some(i) = rest.find('%') {
        out += &rest[..i];
        let after = &rest[i + 1..];
        match after.find('%') {
            Some(j) => {
                match strings.get(&after[..j].to_lowercase()) {
                    Some(v) => out += v,
                    // %10% (the Windows folder) and the like: only the file's name matters.
                    None => out += &rest[i..i + j + 2],
                }
                rest = &after[j + 1..];
            }
            None => {
                out += &rest[i..];
                rest = "";
            }
        }
    }
    out + rest
}

/// The file's name at the end of a path.
fn base(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path).trim()
}

/// What an `.inf` installs: the pack's name, and the file for each pointer.
pub fn from_inf(text: &str) -> (Option<String>, Vec<(Role, String)>) {
    // A line ending in \ goes on in the next one.
    let text = text.replace("\\\r\n", "").replace("\\\n", "");
    let mut strings = HashMap::new();
    let mut section = String::new();
    for l in text.lines().map(code) {
        if let Some(s) = l.strip_prefix('[') {
            section = s.trim_end_matches(']').trim().to_lowercase();
        } else if section == "strings" {
            if let Some((k, v)) = l.split_once('=') {
                strings.insert(k.trim().to_lowercase(), v.trim().trim_matches('"').to_string());
            }
        }
    }
    let (mut name, mut files): (Option<String>, Vec<(Role, String)>) = (None, Vec::new());
    let mut add = |role: Role, path: &str| {
        let file = base(path);
        if file.contains('.') && !files.iter().any(|(r, _)| *r == role) {
            files.push((role, file.to_string()));
        }
    };
    for l in text.lines().map(code) {
        let f: Vec<String> = fields(l).iter().map(|f| filled(f, &strings)).collect();
        let (Some(root), Some(key)) = (f.first(), f.get(1)) else { continue };
        if !matches!(root.to_uppercase().as_str(), "HKCU" | "HKLM") {
            continue;
        }
        let key = key.to_lowercase();
        // Root, key, value, flags, then what's written: a scheme lists every
        // file in one string, or each pointer is set on a line of its own.
        let value = f.get(2).map_or("", |v| v.as_str());
        let data = f.get(4..).unwrap_or_default().join(",");
        if key.ends_with("\\cursors\\schemes") {
            name = name.or(Some(value.to_string()));
            for (role, path) in ROLES.iter().zip(data.split(',')) {
                add(*role, path);
            }
        } else if key.ends_with("\\cursors") {
            if value.is_empty() {
                name = name.or(Some(data));
            } else if let Some(role) = ROLES.iter().find(|r| r.name().eq_ignore_ascii_case(value)) {
                add(*role, &data);
            }
        }
    }
    (name.filter(|n| !n.trim().is_empty()), files)
}

/// Which pointer a file is, by its name.
fn guess(file: &str) -> Option<Role> {
    let stem = file.rsplit_once('.').map_or(file, |(s, _)| s).to_lowercase();
    let words: Vec<&str> = stem.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let run: String = words.concat();
    let has = |any: &[&str]| any.iter().any(|w| run.contains(w));
    let word = |any: &[&str]| any.iter().any(|w| words.contains(w));
    // In an order that sorts out names holding two of these ("Working in
    // Background" and "Busy", "Handwriting" and "Hand", "Text Select").
    let tests: [(Role, bool); 17] = [
        (Role::AppStarting, has(&["appstart", "working", "background", "progress", "starting"])),
        (Role::Wait, has(&["busy", "wait", "loading", "hourglass"])),
        (Role::Help, has(&["help", "question"])),
        (Role::Crosshair, has(&["cross", "precis"])),
        (Role::IBeam, has(&["beam", "text"])),
        (Role::NWPen, has(&["pen", "handwriting"])),
        (Role::No, has(&["unavail", "notallowed", "forbid", "block", "prohibit"]) || word(&["no"])),
        (Role::SizeNWSE, has(&["nwse", "diagonalresize1", "diagonal1", "diag1", "dgn1"])),
        (Role::SizeNESW, has(&["nesw", "diagonalresize2", "diagonal2", "diag2", "dgn2"])),
        (Role::SizeNS, has(&["sizens", "vert", "updown"]) || word(&["ns"])),
        (Role::SizeWE, has(&["sizewe", "horizontal", "horz", "leftright"]) || word(&["ew", "we"])),
        (Role::SizeAll, has(&["move", "sizeall", "fleur"])),
        (Role::UpArrow, has(&["alternate", "uparrow"]) || word(&["up", "alt"])),
        (Role::Pin, has(&["location"]) || word(&["pin"])),
        (Role::Person, has(&["person"])),
        (Role::Hand, has(&["link", "hand"])),
        (Role::Arrow, has(&["arrow", "normal", "pointer", "default"])),
    ];
    tests.iter().find(|(_, yes)| *yes).map(|(r, _)| *r)
}

/// The file for each pointer, told by the files' names (the first of two
/// that look the same).
pub fn from_names(files: &[String]) -> Vec<(Role, String)> {
    let mut out: Vec<(Role, String)> = Vec::new();
    for f in files {
        if let Some(r) = guess(f) {
            if !out.iter().any(|(o, _)| *o == r) {
                out.push((r, f.clone()));
            }
        }
    }
    out
}

/// `name` as a folder can be called.
pub fn folder_name(name: &str) -> String {
    let s: String =
        name.chars().map(|c| if c.is_control() || "<>:\"/\\|?*=#;".contains(c) { ' ' } else { c }).take(60).collect();
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let s = s.trim_matches(['.', ' ']);
    if s.is_empty() {
        "Pointers".into()
    } else {
        s.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INF: &str = r#"
; Installs a scheme
[Version]
signature="$CHICAGO$"
[DefaultInstall]
CopyFiles = Scheme.Cur
AddReg    = Scheme.Reg,Wreg
[Scheme.Reg]
HKCU,"Control Panel\Cursors\Schemes","%SCHEME_NAME%",,"%10%\%CUR_DIR%\%pointer%,%10%\%CUR_DIR%\%help%,%10%\%CUR_DIR%\work.ani,,%10%\%CUR_DIR%\cross.cur"
[Wreg]
HKCU,"Control Panel\Cursors",,0x00020000,"%SCHEME_NAME%"
HKCU,"Control Panel\Cursors",Hand,0x00020000,"%10%\%CUR_DIR%\%link%" ; the hand
HKCU,"Control Panel\Cursors",Arrow,0x00020000,"%10%\%CUR_DIR%\other.cur"
[Strings]
CUR_DIR = "Cursors\Night; Blue"
SCHEME_NAME = "Night Blue"
pointer = "Normal Select.cur"
help = "help.cur"
link = "link.cur"
"#;

    #[test]
    fn reads_an_inf() {
        let (name, files) = from_inf(INF);
        assert_eq!(name.as_deref(), Some("Night Blue"));
        let of = |r: Role| files.iter().find(|(f, _)| *f == r).map(|(_, f)| f.as_str());
        assert_eq!(of(Role::Arrow), Some("Normal Select.cur"));
        assert_eq!(of(Role::Help), Some("help.cur"));
        assert_eq!(of(Role::AppStarting), Some("work.ani"));
        assert_eq!(of(Role::Wait), None);
        assert_eq!(of(Role::Crosshair), Some("cross.cur"));
        assert_eq!(of(Role::Hand), Some("link.cur"));
        // Saved as "Unicode", with Windows' line ends.
        let wide: Vec<u8> = [0xFF, 0xFE]
            .into_iter()
            .chain(INF.replace('\n', "\r\n").encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        assert_eq!(from_inf(&text_of(&wide)).1, files);
        assert!(from_inf("not an inf % at all").1.is_empty());
    }

    #[test]
    fn tells_files_by_their_names() {
        for (file, role) in [
            ("Normal Select.cur", Role::Arrow),
            ("Working In Background.ani", Role::AppStarting),
            ("Busy.ani", Role::Wait),
            ("Handwriting.cur", Role::NWPen),
            ("Link Select.cur", Role::Hand),
            ("Alternate Select.cur", Role::UpArrow),
            ("Diagonal Resize 1.cur", Role::SizeNWSE),
            ("aero_nesw.cur", Role::SizeNESW),
            ("aero_ns.cur", Role::SizeNS),
            ("aero_ew.cur", Role::SizeWE),
            ("aero_unavail.cur", Role::No),
            ("aero_arrow.cur", Role::Arrow),
            ("aero_up.cur", Role::UpArrow),
            ("Location Select.cur", Role::Pin),
            ("Person Select.cur", Role::Person),
            ("Text Select.cur", Role::IBeam),
        ] {
            assert_eq!(guess(file), Some(role), "{file}");
        }
        assert_eq!(guess("cat.cur"), None);
        // Every one of Windows' own files.
        for r in ROLES {
            if let Some(f) = r.windows_file() {
                assert_eq!(guess(f), Some(r), "{f}");
            }
            assert_eq!(guess(&format!("{}.cur", r.name())), Some(r));
        }
        let two = from_names(&["arrow.cur".into(), "pointer.cur".into()]);
        assert_eq!(two, vec![(Role::Arrow, "arrow.cur".to_string())]);
    }

    #[test]
    fn names_make_folders() {
        assert_eq!(folder_name(" Night: Blue/2  "), "Night Blue 2");
        assert_eq!(folder_name("..."), "Pointers");
    }
}
