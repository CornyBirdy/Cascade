//! What a Cascade package's `package.json` says (`Manifest`), and the checks
//! Cascade makes before it installs one (`Manifest::parse`, `check_folder`).
//!
//! cascade.exe (src/packages) and the SDK's `cascade-pkg` both use this, so
//! what `cascade-pkg check` passes is what Install takes. `lint` adds the
//! softer warnings only the tool shows: things Cascade quietly works around
//! (a bad glyph shows a box) but a package maker wants to hear about.

use std::path::{Path, PathBuf};

use serde::Deserialize;

/// The roles a package can play (see Cascade's `packages::ROLES`).
pub const ROLES: &[&str] = &["clips"];

/// Events a host package can ask to hear about (`host.events`).
pub const EVENTS: &[&str] = &["foreground", "power", "media", "stats", "weather", "cards", "controls"];

/// Option kinds (`options[].kind`); empty reads as `text`.
pub const KINDS: &[&str] = &["text", "secret", "toggle", "choice"];

/// What a package can be filed under in Settings' Features (`tag`), in the
/// order they're listed. Cascade's own features use the same ones.
pub const TAGS: &[&str] = &[
    "Windows",
    "Taskbar & Start",
    "Notch",
    "Productivity",
    "Sound & devices",
    "Gaming",
    "Phone & chat",
    "Developer",
    "Money",
];

/// A tag's place in `TAGS`, however it's capitalised.
pub fn tag(name: &str) -> Option<usize> {
    TAGS.iter().position(|t| t.eq_ignore_ascii_case(name.trim()))
}

/// The biggest a widget can be made: cells across, down.
pub const MAX_CELLS: [u8; 2] = [4, 9];

/// A Start entry (Start's Tools and search): its name, glyph and arguments.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Entry {
    pub name: String,
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub args: Vec<String>,
}

/// A folder for Files' sidebar (`%VAR%` expanded).
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Place {
    pub name: String,
    #[serde(default)]
    pub icon: String,
    pub path: String,
}

/// How a host package runs in the background (see `host`).
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Host {
    #[serde(default)]
    pub args: Vec<String>,
    /// What it wants to hear about: "foreground", "power", "media", "stats",
    /// "weather", "cards", "controls" (see Cascade's `packages::share`).
    #[serde(default)]
    pub events: Vec<String>,
}

/// Where updates come from: a GitHub repo's releases, and the asset (a zip) in them.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Source {
    #[serde(default)]
    pub github: String,
    #[serde(default)]
    pub asset: String,
}

/// A card a host package puts in the widgets panel (see `cards`): Cascade
/// draws it from what the package sends (`card <id>\t<json>`).
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Widget {
    /// Lower-case letters, digits and `-`, unique in the package.
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub icon: String,
    /// A line on what it shows (the Add widget sheet, Settings).
    #[serde(default)]
    pub description: String,
    /// The smallest and biggest it can be made (cells across, down).
    #[serde(default)]
    pub min: Option<[u8; 2]>,
    #[serde(default)]
    pub max: Option<[u8; 2]>,
    /// It can show in Start too (in the left column, under the rest). Start
    /// doesn't tell the package it's open, so such a card should be sent
    /// whenever it changes, not only while the panel's open.
    #[serde(default)]
    pub start: bool,
}

/// A setting of a package's that Cascade asks for and keeps (a sign-in
/// token, a list of things to follow), shown in the package's settings
/// window (`--package-setup <id>`) and handed to it over its stdin.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Opt {
    /// Lower-case letters, digits, `-` and `_`.
    pub key: String,
    pub label: String,
    #[serde(default)]
    pub description: String,
    /// `text` (the default), `secret` (kept encrypted, never shown again),
    /// `toggle` or `choice`.
    #[serde(default)]
    pub kind: String,
    /// A choice's options: (value, label).
    #[serde(default)]
    pub choices: Vec<[String; 2]>,
    #[serde(default)]
    pub default: String,
    /// A web page that helps fill it in (where to make a token), shown as a link.
    #[serde(default)]
    pub link: String,
}

impl Opt {
    pub fn secret(&self) -> bool {
        self.kind == "secret"
    }
}

/// An option key: lower-case letters, digits, `-` and `_`.
pub fn valid_key(k: &str) -> bool {
    !k.is_empty()
        && k.len() <= 48
        && k.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// `package.json`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub publisher: String,
    #[serde(default)]
    pub description: String,
    /// A glyph of Windows' icon font, as hex ("E714").
    #[serde(default)]
    pub icon: String,
    /// What it's filed under in Settings' Features: one of `TAGS` ("Other" without one).
    #[serde(default)]
    pub tag: String,
    /// The lowest Cascade build it works with (0: any).
    #[serde(default)]
    pub min_cascade: u32,
    /// Its exe, inside its folder.
    pub entry: String,
    /// A slot of Cascade's it fills ("clips"), if any.
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub start: Vec<Entry>,
    #[serde(default)]
    pub files: Vec<Place>,
    /// Arguments that open its own settings.
    #[serde(default)]
    pub settings: Vec<String>,
    #[serde(default)]
    pub host: Option<Host>,
    #[serde(default)]
    pub source: Option<Source>,
    /// Cards for the widgets panel (a host package's; see `cards`).
    #[serde(default)]
    pub widgets: Vec<Widget>,
    /// Settings Cascade keeps for it (see `options`).
    #[serde(default)]
    pub options: Vec<Opt>,
}

impl Manifest {
    /// Reads and checks a `package.json`.
    pub fn parse(text: &str) -> Result<Manifest, String> {
        let m: Manifest = serde_json::from_str(text.trim_start_matches('\u{feff}'))
            .map_err(|e| format!("package.json can't be read ({e})"))?;
        if !valid_id(&m.id) {
            return Err(format!("\"{}\" isn't a package id (lower-case letters, digits and -)", m.id));
        }
        if m.name.trim().is_empty() || m.version.trim().is_empty() {
            return Err("package.json needs a name and a version".into());
        }
        if !inside(&m.entry) {
            return Err(format!("Its entry \"{}\" isn't a file inside the package", m.entry));
        }
        for (i, w) in m.widgets.iter().enumerate() {
            if !valid_id(&w.id) || m.widgets[..i].iter().any(|o| o.id == w.id) {
                return Err(format!("\"{}\" isn't a widget id (lower-case letters, digits and -, once each)", w.id));
            }
        }
        if !m.widgets.is_empty() && m.host.is_none() {
            return Err("A package with widgets needs \"host\": they're fed while it runs".into());
        }
        for (i, o) in m.options.iter().enumerate() {
            if !valid_key(&o.key) || m.options[..i].iter().any(|p| p.key == o.key) {
                return Err(format!(
                    "\"{}\" isn't an option key (lower-case letters, digits, - and _, once each)",
                    o.key
                ));
            }
        }
        Ok(m)
    }
}

/// Lower-case letters, digits and `-`; not empty, not too long, not hidden.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 48
        && !id.starts_with('-')
        && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// A relative path that stays inside its folder ("bin\\app.exe", not "..\\x" or "C:\\x").
pub fn inside(rel: &str) -> bool {
    let rel = rel.trim();
    !rel.is_empty()
        && !rel.contains(':')
        && !rel.starts_with(['\\', '/'])
        && rel.split(['\\', '/']).all(|part| !part.is_empty() && part != "." && part != "..")
}

/// A glyph of Windows' icon font from hex ("E714", "0xE714"), if it is one.
pub fn glyph(hex: &str) -> Option<u32> {
    let h = hex.trim().trim_start_matches("0x").trim_start_matches("0X");
    u32::from_str_radix(h, 16).ok().filter(|g| (0xE000..=0xF8FF).contains(g))
}

/// Where `package.json` is in an unpacked zip: at the top, or in the one folder there.
pub fn find_root(unpacked: &Path) -> Result<PathBuf, String> {
    if unpacked.join("package.json").is_file() {
        return Ok(unpacked.to_path_buf());
    }
    let dirs: Vec<PathBuf> =
        std::fs::read_dir(unpacked).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    match dirs.as_slice() {
        [one] if one.join("package.json").is_file() => Ok(one.clone()),
        _ => Err("There's no package.json in it, so it isn't a Cascade package".to_string()),
    }
}

/// What Install checks in a package's folder before it's put in place: the
/// manifest reads (`Manifest::parse`), fits Cascade build `build` (0: a local
/// build, which takes anything) and its entry is there.
pub fn check_folder(root: &Path, build: u32) -> Result<Manifest, String> {
    let text = std::fs::read_to_string(root.join("package.json")).map_err(|e| format!("package.json: {e}"))?;
    let m = Manifest::parse(&text)?;
    if build != 0 && m.min_cascade > build {
        return Err(format!("{} needs Cascade build {} or later (this is {build})", m.name, m.min_cascade));
    }
    if !root.join(&m.entry).is_file() {
        return Err(format!("{} isn't in the package", m.entry));
    }
    Ok(m)
}

/// "1.2.3": numbers with dots, as Update compares them with release tags.
fn version_ok(v: &str) -> bool {
    let v = v.trim().trim_start_matches(['v', 'V']);
    let core = v.split(['-', '+']).next().unwrap_or("");
    !core.is_empty() && core.split('.').all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
}

/// Warnings about a manifest that reads (Cascade takes it, but something in
/// it won't work the way its maker meant). Empty: nothing to say.
pub fn lint(m: &Manifest) -> Vec<String> {
    let mut out = Vec::new();
    let glyph_at = |what: &str, hex: &str, out: &mut Vec<String>| {
        if !hex.is_empty() && glyph(hex).is_none() {
            out.push(format!("{what}: \"{hex}\" isn't a Segoe Fluent Icons glyph (hex E000 to F8FF), so a box shows"));
        }
    };
    if !version_ok(&m.version) {
        out.push(format!("version \"{}\" isn't like 1.2.3, so Update can't compare it with release tags", m.version));
    }
    if m.icon.is_empty() {
        out.push("No icon: Settings' Features shows a box (pick a glyph, such as \"E8BD\")".into());
    }
    glyph_at("icon", &m.icon, &mut out);
    if tag(&m.tag).is_none() {
        let list = TAGS.join(", ");
        out.push(if m.tag.is_empty() {
            format!("No tag: it's filed under Other in Settings' Features (pick one: {list})")
        } else {
            format!("tag \"{}\" isn't one of {list}, so it's filed under Other", m.tag)
        });
    }
    if m.description.trim().is_empty() {
        out.push("No description: Settings' Features has nothing to say about it".into());
    }
    if !m.entry.to_ascii_lowercase().ends_with(".exe") {
        out.push(format!("entry \"{}\" isn't an .exe", m.entry));
    }
    if !m.role.is_empty() && !ROLES.contains(&m.role.as_str()) {
        out.push(format!("role \"{}\" isn't one of Cascade's ({}), so it does nothing", m.role, ROLES.join(", ")));
    }
    for (i, e) in m.start.iter().enumerate() {
        if e.name.trim().is_empty() {
            out.push(format!("start[{i}] has no name"));
        }
        glyph_at(&format!("start[{i}].icon"), &e.icon, &mut out);
    }
    for (i, f) in m.files.iter().enumerate() {
        if f.name.trim().is_empty() || f.path.trim().is_empty() {
            out.push(format!("files[{i}] needs a name and a path"));
        }
        glyph_at(&format!("files[{i}].icon"), &f.icon, &mut out);
    }
    if let Some(h) = &m.host {
        for e in &h.events {
            if !EVENTS.contains(&e.as_str()) {
                out.push(format!("host.events: \"{e}\" isn't an event Cascade sends ({})", EVENTS.join(", ")));
            }
        }
    }
    if m.host.is_none() && m.start.is_empty() && m.files.is_empty() && m.role.is_empty() && m.settings.is_empty() {
        out.push("It has no host, start, files, settings or role, so nothing ever starts it".into());
    }
    for w in &m.widgets {
        let at = format!("widgets \"{}\"", w.id);
        glyph_at(&format!("{at} icon"), &w.icon, &mut out);
        for (name, size) in [("min", w.min), ("max", w.max)] {
            if let Some([x, y]) = size {
                if x == 0 || y == 0 || x > MAX_CELLS[0] || y > MAX_CELLS[1] {
                    out.push(format!("{at}: {name} [{x}, {y}] is outside 1 to 4 across and 1 to 9 down"));
                }
            }
        }
        if let (Some(a), Some(b)) = (w.min, w.max) {
            if a[0] > b[0] || a[1] > b[1] {
                out.push(format!("{at}: min is bigger than max"));
            }
        }
    }
    for o in &m.options {
        let at = format!("options \"{}\"", o.key);
        if !o.kind.is_empty() && !KINDS.contains(&o.kind.as_str()) {
            out.push(format!("{at}: kind \"{}\" isn't one of {}; it shows as text", o.kind, KINDS.join(", ")));
        }
        if o.kind == "choice" {
            if o.choices.is_empty() {
                out.push(format!("{at}: a choice with no choices"));
            } else if !o.default.is_empty() && !o.choices.iter().any(|c| c[0] == o.default) {
                out.push(format!("{at}: default \"{}\" isn't one of its choices", o.default));
            }
        }
        if o.kind == "toggle" && !o.default.is_empty() && o.default != "true" && o.default != "false" {
            out.push(format!("{at}: a toggle's default is \"true\" or \"false\""));
        }
        if !o.link.is_empty() && !o.link.starts_with("https://") {
            out.push(format!("{at}: link should be an https:// page"));
        }
    }
    if let Some(s) = &m.source {
        let parts: Vec<&str> = s.github.split('/').collect();
        if parts.len() != 2 || parts.iter().any(|p| p.trim().is_empty()) {
            out.push(format!("source.github \"{}\" isn't owner/repo", s.github));
        }
        if !s.asset.to_ascii_lowercase().ends_with(".zip") {
            out.push(format!("source.asset \"{}\" isn't a .zip", s.asset));
        }
    } else {
        out.push(
            "No source: Update can't find new versions (add {\"github\": \"you/repo\", \"asset\": \"<id>.zip\"})"
                .into(),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_ids_and_paths() {
        assert!(valid_id("sticky-notes"));
        assert!(!valid_id("Sticky"));
        assert!(!valid_id("-x"));
        assert!(inside("bin\\x.exe"));
        assert!(!inside("..\\x.exe"));
        assert!(!inside("C:\\x.exe"));
        assert!(!inside("/x.exe"));
        assert_eq!(glyph("E714"), Some(0xE714));
        assert_eq!(glyph("41"), None);
    }

    #[test]
    fn parses_and_lints() {
        let m = Manifest::parse(
            r#"{"id":"hello","name":"Hello","version":"1.0.0","entry":"hello.exe","icon":"E8BD","tag":"gaming",
            "description":"Hi","host":{},"source":{"github":"me/hello","asset":"hello.zip"}}"#,
        )
        .unwrap();
        assert!(lint(&m).is_empty(), "{:?}", lint(&m));
        let m = Manifest::parse(
            r#"{"id":"x","name":"X","version":"one","entry":"x.bat","icon":"zz","tag":"Toys","role":"nope",
            "host":{"events":["mouse"]},
            "widgets":[{"id":"a","name":"A","min":[5,1],"max":[2,1]}],
            "options":[{"key":"c","label":"C","kind":"choice","choices":[["a","A"]],"default":"b"}]}"#,
        )
        .unwrap();
        let w = lint(&m).join("\n");
        for bit in ["version", "glyph", "Toys", ".exe", "role", "mouse", "outside", "bigger", "default \"b\"", "No source"] {
            assert!(w.contains(bit), "missing {bit} in {w}");
        }
    }

    #[test]
    fn checks_a_folder() {
        let dir = std::env::temp_dir().join(format!("cascade-manifest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("inner")).unwrap();
        let json = r#"{"id":"hello","name":"Hello","version":"1.0.0","entry":"hello.exe","min_cascade":500}"#;
        std::fs::write(dir.join("inner/package.json"), json).unwrap();
        let root = find_root(&dir).unwrap();
        assert_eq!(root, dir.join("inner"));
        assert!(check_folder(&root, 0).unwrap_err().contains("isn't in the package"));
        std::fs::write(root.join("hello.exe"), b"MZ").unwrap();
        assert!(check_folder(&root, 0).is_ok());
        assert!(check_folder(&root, 400).unwrap_err().contains("500"));
        assert!(check_folder(&root, 600).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
