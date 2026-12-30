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
//! (`--clips`) open Settings > Cascade > Features instead. That page (see
//! `settings`, `Ctl::Features`) lists packages among Cascade's own features,
//! and is where they're installed, updated, removed and turned on or off
//! (see `install`); Add your own, under it, installs one from a link or a
//! zip and has Developer mode. Cascade then reads them again (`changed`). A role package's switch is its old setting (`clips`),
//! so a switch for it anywhere else in Settings is the same switch.

pub mod builtin;
pub mod cards;
pub mod catalog;
pub mod dev;
pub mod host;
pub mod install;
pub mod jobs;
pub mod notes;
pub mod options;
pub mod share;

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::Deserialize;

// What package.json says and the checks it must pass live in the
// `cascade-manifest` crate (packages/manifest), which the SDK's cascade-pkg
// uses too, so `cascade-pkg check` and Install always agree.
pub use cascade_manifest::{valid_id, Manifest, Opt, Source, Widget};

/// A package Cascade knows: installed (its folder) or bundled (none), or
/// a developer's copy loaded from where it's being made (`dev`).
#[derive(Clone, Debug, PartialEq)]
pub struct Package {
    pub m: Manifest,
    pub dir: Option<PathBuf>,
    /// Loaded from a folder in Developer mode (see `dev`): never deleted,
    /// updated or zipped, run from a copy of its newest build.
    pub dev: Option<dev::Link>,
}

/// Glyph for a package that names none: a box.
pub const BOX: u32 = 0xE7B8;

impl Package {
    pub fn bundled(&self) -> bool {
        self.dir.is_none()
    }

    /// The exe that runs it (a developer's copy: a copy of its newest build).
    pub fn exe(&self) -> Option<PathBuf> {
        if let Some(link) = &self.dev {
            return dev::exe(self, link);
        }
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

    /// What it's filed under in Settings' Features: a place in
    /// `cascade_manifest::TAGS`, or past the end for Other. One of Cascade's
    /// own installed before they had tags goes by the list's.
    pub fn tag(&self) -> usize {
        tag(&self.m)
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
            cmd.current_dir(d).env(DIR_VAR, d);
        }
        cmd.spawn().is_ok()
    }
}

/// A glyph from hex ("E714", "0xE714"), or the box.
pub fn glyph(hex: &str) -> u32 {
    cascade_manifest::glyph(hex).unwrap_or(BOX)
}

/// The tag of a manifest (see `Package::tag`).
pub fn tag(m: &Manifest) -> usize {
    cascade_manifest::tag(&m.tag)
        .or_else(|| catalog::get(&m.id).and_then(|c| cascade_manifest::tag(&c.tag)))
        .unwrap_or(cascade_manifest::TAGS.len())
}

/// Set in a package's environment when Cascade starts it, so a package that
/// is a copy of cascade.exe doesn't hand the job straight back to itself.
pub const GUARD: &str = "CASCADE_PACKAGE";

/// Set to a package's folder when Cascade starts it (a developer's copy
/// runs from elsewhere, so the exe's own folder isn't it).
pub const DIR_VAR: &str = "CASCADE_PACKAGE_DIR";

/// Where installed packages live.
pub fn dir() -> PathBuf {
    crate::config::dir().join("packages")
}

/// What Cascade keeps about packages (not in their folders): which are
/// off, and Developer mode with the folders it loaded (see `dev`).
#[derive(Default, serde::Serialize, Deserialize)]
pub struct State {
    #[serde(default)]
    pub off: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dev_mode: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dev: Vec<dev::Link>,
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
    /// The picture its Preview shows in Settings' Features.
    pub preview: Option<crate::library::Art>,
}

pub const ROLES: &[Role] = &[
    // Game clips: `--capture <pid> <hwnd> <name>` (lines on stdout, see
    // `capture`), `--clips [file]` for the gallery, `--clips --settings`.
    Role { name: "clips", switch: "clips", page: "pg_clips", preview: Some(crate::library::Art::Clips) },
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
            Ok(m) => Some(Package { m, dir: None, dev: None }),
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
            Ok(m) if m.id == name => out.push(Package { m, dir: Some(path), dev: None }),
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
    // A developer's copy stands in for an installed one with its id.
    for d in dev::read() {
        list.retain(|p| p.m.id != d.m.id);
        list.push(d);
    }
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

/// Opens Settings > Cascade > Features, package `id`'s row lit up if it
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
                windows::Win32::Foundation::WPARAM(crate::settings::FEATURES_PAGE + 1),
                windows::Win32::Foundation::LPARAM(lit as isize),
            );
        }
    }
}

/// Something about packages changed (Settings' Features page, a job it ran):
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
    fn roles_match_the_manifest_crate() {
        // cascade-pkg warns about a role Cascade doesn't know from this list.
        let names: Vec<&str> = ROLES.iter().map(|r| r.name).collect();
        assert_eq!(names, cascade_manifest::ROLES);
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
