//! Packages: optional parts of Cascade that live in folders of their own,
//! each with its own exe and settings, and run only while they're on.
//!
//! A package is `%APPDATA%\Cascade\packages\<id>\package.json` (see
//! `Manifest`) and whatever it brings. Some are *bundled*: built into
//! cascade.exe, listed here so they can be turned on and off like the rest
//! (Clips, until its own package is published). An installed package with
//! the same `role` as a bundled one takes over from it, and removing it
//! hands the job back.
//!
//! There are two kinds. A *role* package fills a slot Cascade already
//! drives: for `clips`, Cascade still watches the window in front and owns
//! the hotkeys and the notch, and starts the package's exe with the same
//! command lines it gives itself (`--capture`, `--clips`). A *host* package
//! runs in the background while it's on and talks to Cascade in lines over
//! its stdin and stdout (see `host`).
//!
//! Off means off, as if it weren't installed: a package that's off or
//! removed has no process, no thread, no timer and no hotkey, Start doesn't
//! list or find it, its settings page is gone and its own command lines
//! (`--clips`) open Settings > Cascade > Packages instead. That page (see
//! `settings`, `Ctl::Packages`) is where packages are installed, updated,
//! removed and turned on or off (see `install`); Cascade then reads them
//! again (`changed`). A role package's switch is its old setting (`clips`),
//! so a switch for it anywhere else in Settings is the same switch.

pub mod cards;
pub mod catalog;
pub mod host;
pub mod install;
pub mod options;

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::Deserialize;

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
    /// What it wants to hear about: "foreground".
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
fn valid_key(k: &str) -> bool {
    !k.is_empty() && k.len() <= 48 && k.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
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
                return Err(format!("\"{}\" isn't an option key (lower-case letters, digits, - and _, once each)", o.key));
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

/// A package Cascade knows: installed (its folder) or bundled (none).
#[derive(Clone, Debug, PartialEq)]
pub struct Package {
    pub m: Manifest,
    pub dir: Option<PathBuf>,
}

/// Glyph for a package that names none: a box.
pub const BOX: u32 = 0xE7B8;

impl Package {
    pub fn bundled(&self) -> bool {
        self.dir.is_none()
    }

    /// The exe that runs it.
    pub fn exe(&self) -> Option<PathBuf> {
        match &self.dir {
            Some(d) => Some(d.join(&self.m.entry)),
            None => std::env::current_exe().ok(),
        }
    }

    /// Fits this build of Cascade (local builds, numbered 0, take anything).
    pub fn fits(&self) -> bool {
        let build = crate::update::current();
        build == 0 || self.m.min_cascade <= build
    }

    pub fn glyph(&self) -> u32 {
        glyph(&self.m.icon)
    }

    /// It's on: a role's own switch for a role package (Clips: `clips`),
    /// else not in the list of those turned off.
    pub fn on(&self) -> bool {
        match role(&self.m.role) {
            Some(r) => crate::config::Config::load().get(r.switch) == "true",
            None => !State::load().off.contains(&self.m.id),
        }
    }

    /// Runs as Cascade's own: on, fits this build, and its exe is there.
    pub fn usable(&self) -> bool {
        self.fits() && self.exe().is_some_and(|e| e.is_file())
    }

    /// Starts it with `args` (its Start entry, its settings).
    pub fn run(&self, args: &[String]) -> bool {
        let Some(exe) = self.exe() else { return false };
        let mut cmd = std::process::Command::new(&exe);
        cmd.args(args).env(GUARD, &self.m.id);
        if let Some(d) = &self.dir {
            cmd.current_dir(d);
        }
        cmd.spawn().is_ok()
    }
}

/// A glyph from hex ("E714", "0xE714"), or the box.
pub fn glyph(hex: &str) -> u32 {
    let h = hex.trim().trim_start_matches("0x").trim_start_matches("0X");
    u32::from_str_radix(h, 16).ok().filter(|&g| (0xE000..=0xF8FF).contains(&g)).unwrap_or(BOX)
}

/// Set in a package's environment when Cascade starts it, so a package that
/// is a copy of cascade.exe doesn't hand the job straight back to itself.
pub const GUARD: &str = "CASCADE_PACKAGE";

/// Where installed packages live.
pub fn dir() -> PathBuf {
    crate::config::dir().join("packages")
}

/// What Cascade keeps about packages (not in their folders): which are off.
#[derive(Default, serde::Serialize, Deserialize)]
pub struct State {
    #[serde(default)]
    pub off: Vec<String>,
}

impl State {
    fn path() -> PathBuf {
        dir().join("state.json")
    }

    pub fn load() -> State {
        std::fs::read_to_string(Self::path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn save(&self) {
        let _ = std::fs::create_dir_all(dir());
        if let Ok(text) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(Self::path(), text);
        }
    }
}

/// Turns a package on or off (a role's own switch for role packages).
pub fn set_on(p: &Package, on: bool) {
    match role(&p.m.role) {
        Some(r) => crate::config::Config::set(r.switch, if on { "true" } else { "false" }),
        None => {
            let mut s = State::load();
            s.off.retain(|o| *o != p.m.id);
            if !on {
                s.off.push(p.m.id.clone());
            }
            s.save();
        }
    }
}

/// A slot of Cascade's that a package can fill: Cascade keeps its side of
/// the job and starts whichever exe plays the role (see the module's notes).
/// Adding a role is a line here and the place in Cascade that starts it
/// calling `role_package`; packages themselves need nothing but a manifest.
pub struct Role {
    pub name: &'static str,
    /// The config key that turns it on and off (it was a setting before it was a package).
    pub switch: &'static str,
    /// Its page in Settings (see `settings::tree`), shown only while it's on.
    pub page: &'static str,
}

pub const ROLES: &[Role] = &[
    // Game clips: `--capture <pid> <hwnd> <name>` (lines on stdout, see
    // `capture`), `--clips [file]` for the gallery, `--clips --settings`.
    Role { name: "clips", switch: "clips", page: "pg_clips" },
];

pub fn role(name: &str) -> Option<&'static Role> {
    ROLES.iter().find(|r| !name.is_empty() && r.name == name)
}

/// Whether role `name`'s package is on (its switch, in the config file).
pub fn role_on(name: &str) -> bool {
    role(name).is_some_and(|r| crate::config::Config::load().get(r.switch) == "true")
}

/// The command lines (their first argument: "--clips") of the Start entries
/// of packages that are off: Cascade's own apps started that way are hidden
/// from Start until the package is on again.
pub fn hidden_flags() -> Vec<String> {
    let cfg = crate::config::Config::load();
    let off = State::load().off;
    all()
        .into_iter()
        .filter(|p| match role(&p.m.role) {
            Some(r) => cfg.get(r.switch) != "true",
            None => off.contains(&p.m.id),
        })
        .flat_map(|p| p.m.start.into_iter().filter_map(|e| e.args.into_iter().next()))
        .collect()
}

/// Packages built into cascade.exe: their manifests, kept in the repo's
/// `packages` folder like any other package's (their `entry` is cascade.exe itself).
const BUNDLED: &[&str] = &[include_str!("../../packages/clips/package.json")];

fn bundled() -> Vec<Package> {
    BUNDLED
        .iter()
        .filter_map(|text| match Manifest::parse(text) {
            Ok(m) => Some(Package { m, dir: None }),
            Err(e) => {
                crate::config::log(&format!("packages: a bundled manifest is broken ({e})"));
                None
            }
        })
        .collect()
}

/// Every installed package's folder, read now.
fn read_installed() -> Vec<Package> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir()).into_iter().flatten().flatten() {
        let path = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        if !path.is_dir() || name.starts_with('.') {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(path.join("package.json")) else { continue };
        match Manifest::parse(&text) {
            Ok(m) if m.id == name => out.push(Package { m, dir: Some(path) }),
            Ok(m) => crate::config::log(&format!("packages: {name} says it's {}, so it's skipped", m.id)),
            Err(e) => crate::config::log(&format!("packages: {name}: {e}")),
        }
    }
    out.sort_by_key(|p| p.m.name.to_lowercase());
    out
}

/// Installed and bundled packages, read once and kept until `reload`.
static CACHE: Mutex<Option<Vec<Package>>> = Mutex::new(None);

/// Every package: installed first (by name), then bundled ones that no
/// installed package stands in for.
pub fn all() -> Vec<Package> {
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(list) = cache.as_ref() {
        return list.clone();
    }
    let mut list = read_installed();
    for b in bundled() {
        if !list.iter().any(|p| p.m.id == b.m.id || (!b.m.role.is_empty() && p.m.role == b.m.role)) {
            list.push(b);
        }
    }
    *cache = Some(list.clone());
    list
}

/// Forgets what was read, so the next `all` reads the folder again.
pub fn reload() {
    *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

pub fn get(id: &str) -> Option<Package> {
    all().into_iter().find(|p| p.m.id == id)
}

/// The installed package that plays `role`, if one is usable; None means
/// cascade.exe does it itself (a bundled package).
pub fn role_package(role: &str) -> Option<Package> {
    all().into_iter().find(|p| !p.bundled() && !role.is_empty() && p.m.role == role && p.usable())
}

/// Starts a package's Start entry `n` (not while it's off).
pub fn open_entry(id: &str, n: usize) {
    if let Some(p) = get(id).filter(|p| p.on()) {
        if let Some(e) = p.m.start.get(n) {
            p.run(&e.args);
        }
    }
}

/// Opens Settings > Cascade > Packages, package `id`'s card lit up if it
/// isn't empty. Works from any process: Cascade's main window is asked.
pub fn open_page(id: &str) {
    let lit = all().iter().position(|p| p.m.id == id).map_or(0, |i| i + 1);
    if let Some(main) = crate::helper::main_window() {
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(
                windows::Win32::UI::WindowsAndMessaging::ASFW_ANY,
            );
            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                Some(main),
                crate::msg::OPEN_SETTINGS_AT,
                windows::Win32::Foundation::WPARAM(crate::settings::PACKAGES_PAGE + 1),
                windows::Win32::Foundation::LPARAM(lit as isize),
            );
        }
    }
}

/// Something about packages changed (Settings' Packages page, a job it ran):
/// Cascade reads them again, starts or stops host packages, and Start and
/// Files list what's there now.
pub fn changed() {
    reload();
    if let Some(main) = crate::helper::main_window() {
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                Some(main),
                crate::msg::PACKAGES,
                windows::Win32::Foundation::WPARAM(0),
                windows::Win32::Foundation::LPARAM(0),
            );
        }
    }
}

/// The widgets panel's cards from packages that are on and run: each
/// package's id and its widget.
pub fn widgets() -> Vec<(String, Widget)> {
    all()
        .into_iter()
        .filter(|p| !p.bundled() && p.m.host.is_some() && p.usable() && p.on())
        .flat_map(|p| {
            let id = p.m.id.clone();
            p.m.widgets.into_iter().map(move |w| (id.clone(), w))
        })
        .collect()
}

/// Opens package `id`'s settings: its own (`settings` in its manifest), or
/// else the window Cascade draws from its `options`.
pub fn open_settings(id: &str) {
    let Some(p) = get(id) else { return };
    if !p.m.settings.is_empty() {
        p.run(&p.m.settings);
    } else if !p.m.options.is_empty() {
        crate::appwin::launch(&["--package-setup", id]);
    }
}

/// Whether package `p` has settings to open (its own or its options).
pub fn has_settings(p: &Package) -> bool {
    !p.m.settings.is_empty() || !p.m.options.is_empty()
}

/// A package's options were changed (from any process): Cascade hands
/// them to the running packages again.
pub fn options_changed() {
    if let Some(main) = crate::helper::main_window() {
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                Some(main),
                crate::msg::PACKAGES,
                windows::Win32::Foundation::WPARAM(install::OPTIONS),
                windows::Win32::Foundation::LPARAM(0),
            );
        }
    }
}

/// Folders for Files' sidebar from packages that are on: (glyph, name, path).
pub fn places() -> Vec<(u32, String, String)> {
    let mut out = Vec::new();
    for p in all().into_iter().filter(|p| !p.bundled() && p.usable() && p.on()) {
        for f in &p.m.files {
            let path = expand(&f.path);
            if !path.is_empty() {
                out.push((glyph(&f.icon), f.name.clone(), path));
            }
        }
    }
    out
}

/// `%VAR%` in `s`, filled in from the environment.
pub fn expand(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(a) = rest.find('%') {
        let Some(b) = rest[a + 1..].find('%') else { break };
        let name = &rest[a + 1..a + 1 + b];
        out.push_str(&rest[..a]);
        match std::env::var(name) {
            Ok(v) if !name.is_empty() => out.push_str(&v),
            _ => out.push_str(&rest[a..a + b + 2]),
        }
        rest = &rest[a + b + 2..];
    }
    out.push_str(rest);
    out
}

/// "1.10.2" later than "1.9"? Numbers compared part by part; a leading "v" is fine.
pub fn newer(a: &str, b: &str) -> bool {
    fn parts(v: &str) -> Vec<u32> {
        v.trim().trim_start_matches(['v', 'V']).split(['.', '-', '+']).map_while(|p| p.parse().ok()).collect()
    }
    let (a, b) = (parts(a), parts(b));
    if a.is_empty() {
        return false;
    }
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (a.get(i).copied().unwrap_or(0), b.get(i).copied().unwrap_or(0));
        if x != y {
            return x > y;
        }
    }
    false
}

/// The package a running exe belongs to, if it's inside one's folder.
pub fn owns(exe: &Path, pkg_dir: &Path) -> bool {
    let (e, d) = (exe.to_string_lossy().to_lowercase(), pkg_dir.to_string_lossy().to_lowercase());
    let d = d.trim_end_matches('\\').to_string() + "\\";
    e.starts_with(&d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_manifest() {
        let m = Manifest::parse(
            r#"{"id":"clips","name":"Cascade Clips","version":"1.0.0","entry":"cascade-clips.exe","role":"clips",
                "start":[{"name":"Clips","icon":"E714","args":["--clips"]}],
                "source":{"github":"CornyBirdy/Cascade","asset":"cascade-clips.zip"}}"#,
        )
        .unwrap();
        assert_eq!(m.role, "clips");
        assert_eq!(m.start[0].args, vec!["--clips".to_string()]);
        assert_eq!(m.source.unwrap().asset, "cascade-clips.zip");
        assert!(Manifest::parse(r#"{"id":"Bad Id","name":"x","version":"1","entry":"x.exe"}"#).is_err());
        assert!(Manifest::parse(r#"{"id":"x","name":"x","version":"1","entry":"..\\x.exe"}"#).is_err());
        assert!(Manifest::parse(r#"{"id":"x","name":"x","version":"1","entry":"C:\\x.exe"}"#).is_err());
        assert!(Manifest::parse(r#"{"id":"x","name":"x","version":"1","entry":"bin\\x.exe"}"#).is_ok());
    }

    #[test]
    fn reads_widgets_and_options() {
        let m = Manifest::parse(
            r#"{"id":"github","name":"GitHub","version":"1.0.0","entry":"github.exe","host":{},
                "widgets":[{"id":"prs","name":"Pull requests","min":[2,1]}],
                "options":[{"key":"token","label":"Token","kind":"secret"}]}"#,
        )
        .unwrap();
        assert_eq!(m.widgets[0].min, Some([2, 1]));
        assert!(m.options[0].secret());
        // Widgets need a host to feed them, and ids and keys must be good and once each.
        assert!(Manifest::parse(r#"{"id":"x","name":"x","version":"1","entry":"x.exe","widgets":[{"id":"a","name":"A"}]}"#).is_err());
        assert!(Manifest::parse(
            r#"{"id":"x","name":"x","version":"1","entry":"x.exe","host":{},"widgets":[{"id":"a","name":"A"},{"id":"a","name":"B"}]}"#
        )
        .is_err());
        assert!(Manifest::parse(r#"{"id":"x","name":"x","version":"1","entry":"x.exe","options":[{"key":"Bad Key","label":"x"}]}"#).is_err());
    }

    #[test]
    fn repo_packages_read() {
        // Every package kept in the repo (packages/<id>/package.json) reads.
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("packages");
        let mut n = 0;
        for e in std::fs::read_dir(root).into_iter().flatten().flatten() {
            let Ok(text) = std::fs::read_to_string(e.path().join("package.json")) else { continue };
            let m = Manifest::parse(&text).unwrap_or_else(|err| panic!("{}: {err}", e.path().display()));
            assert_eq!(m.id, e.file_name().to_string_lossy());
            n += 1;
        }
        assert!(n >= 1);
    }

    #[test]
    fn bundled_manifests_read() {
        let b = bundled();
        assert_eq!(b.len(), BUNDLED.len());
        assert!(b.iter().all(|p| p.m.role.is_empty() || role(&p.m.role).is_some()));
    }

    #[test]
    fn compares_versions() {
        assert!(newer("1.10.0", "1.9.3"));
        assert!(newer("v2", "1.9"));
        assert!(!newer("1.0", "1.0.0"));
        assert!(!newer("1.0.0", "1.0.1"));
        assert!(!newer("latest", "1.0"));
    }

    #[test]
    fn glyphs_and_paths() {
        assert_eq!(glyph("E714"), 0xE714);
        assert_eq!(glyph("0xE714"), 0xE714);
        assert_eq!(glyph(""), BOX);
        assert_eq!(glyph("41"), BOX);
        assert!(owns(Path::new("C:\\A\\packages\\clips\\x.exe"), Path::new("C:\\a\\packages\\clips")));
        assert!(!owns(Path::new("C:\\A\\packages\\clips2\\x.exe"), Path::new("C:\\a\\packages\\clips")));
    }
}
