//! Developer mode: packages loaded straight from the folder they're being
//! made in (Settings > Cascade > Packages > Load a folder…, or the SDK's
//! `cascade-pkg link`), with no zip and no install.
//!
//! The links live in `packages\state.json` (`dev`), and only count while
//! Developer mode is on (`dev_mode`). A linked package stands in for an
//! installed one with the same id. Its exe is its entry in the folder or,
//! for a cargo project, the newest of `target\debug` and `target\release`.
//! Cascade never runs that file itself: it runs a copy in
//! `packages\.dev\<id>\<build stamp>\`, so `cargo build` never finds the exe
//! in use, and while a linked host package is on, a thread watches its build
//! and restarts it when a new one lands (`watch`). Unloading forgets the
//! link and nothing else: the folder is the developer's and is never touched.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use super::{Manifest, Package, State};

/// A folder loaded in Developer mode.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Link {
    pub dir: String,
    /// Where cargo builds it, when that's not the folder's own `target`
    /// (a workspace's); cascade-pkg fills it in.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub target: String,
}

/// `msg::PACKAGES`' wParam asking Cascade to restart linked packages: lParam
/// is a package's place in `all()` plus one, or 0 for every linked one.
pub const RELOAD: usize = 3;

/// A build this new may still be being written: wait before copying it.
const SETTLE: Duration = Duration::from_millis(1500);

pub fn on() -> bool {
    State::load().dev_mode
}

/// Turns Developer mode on or off (off: the links stay, but count for nothing).
pub fn set_on(on: bool) {
    let mut s = State::load();
    s.dev_mode = on;
    s.save();
}

/// The linked packages, read now (none while Developer mode is off).
pub fn read() -> Vec<Package> {
    let s = State::load();
    if !s.dev_mode {
        return Vec::new();
    }
    let mut out: Vec<Package> = Vec::new();
    for link in s.dev {
        let dir = PathBuf::from(&link.dir);
        let text = match std::fs::read_to_string(dir.join("package.json")) {
            Ok(t) => t,
            Err(e) => {
                crate::config::log(&format!("packages: linked folder {} has no package.json ({e})", link.dir));
                continue;
            }
        };
        match Manifest::parse(&text) {
            Ok(m) if !out.iter().any(|p| p.m.id == m.id) => out.push(Package { m, dir: Some(dir), dev: Some(link) }),
            Ok(m) => crate::config::log(&format!("packages: {} is linked twice, {} skipped", m.id, link.dir)),
            Err(e) => crate::config::log(&format!("packages: linked {}: {e}", link.dir)),
        }
    }
    out
}

/// Loads the package in `dir` (Settings' Load a folder…): checked as
/// Install checks a zip, and it must have been built.
pub fn load(dir: &Path) -> Result<Manifest, String> {
    let text = std::fs::read_to_string(dir.join("package.json"))
        .map_err(|_| "There's no package.json in that folder, so it isn't a Cascade package".to_string())?;
    let m = Manifest::parse(&text)?;
    let link = Link { dir: dir.to_string_lossy().into_owned(), target: String::new() };
    let p = Package { m: m.clone(), dir: Some(dir.to_path_buf()), dev: Some(link.clone()) };
    if source(&p, &link).is_none() {
        return Err(format!("There's no {} in it yet: build it first (cargo build), then load it", m.entry));
    }
    let mut s = State::load();
    s.dev.retain(|l| !l.dir.eq_ignore_ascii_case(&link.dir));
    s.dev.push(link);
    s.dev_mode = true;
    s.save();
    Ok(m)
}

/// Forgets package `p`'s link (its folder is left as it is) and its copies.
pub fn unload(p: &Package) {
    let Some(link) = &p.dev else { return };
    let mut s = State::load();
    s.dev.retain(|l| !l.dir.eq_ignore_ascii_case(&link.dir));
    s.save();
    let _ = std::fs::remove_dir_all(copies(&p.m.id));
}

/// Asks Cascade to restart linked package `p` (or all of them with None),
/// from any process.
pub fn reload(p: Option<&Package>) {
    let n = p.and_then(|p| super::all().iter().position(|q| q.m.id == p.m.id)).map_or(0, |i| i + 1);
    if let Some(main) = crate::helper::main_window() {
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                Some(main),
                crate::msg::PACKAGES,
                windows::Win32::Foundation::WPARAM(RELOAD),
                windows::Win32::Foundation::LPARAM(n as isize),
            );
        }
    }
}

/// Where a linked package's copies are kept.
fn copies(id: &str) -> PathBuf {
    super::dir().join(".dev").join(id)
}

/// The newest build of a linked package: its entry in the folder, or what
/// cargo built (debug or release, whichever is newer).
pub fn source(p: &Package, link: &Link) -> Option<PathBuf> {
    let dir = p.dir.as_ref()?;
    let file = Path::new(&p.m.entry).file_name()?;
    let mut found = vec![dir.join(&p.m.entry)];
    let mut targets = vec![dir.join("target")];
    if !link.target.is_empty() {
        targets.insert(0, PathBuf::from(&link.target));
    }
    for t in targets {
        found.push(t.join("debug").join(file));
        found.push(t.join("release").join(file));
    }
    found
        .into_iter()
        .filter_map(|path| {
            let meta = std::fs::metadata(&path).ok().filter(|m| m.is_file())?;
            Some((meta.modified().ok()?, path))
        })
        .max_by_key(|(t, _)| *t)
        .map(|(_, path)| path)
}

/// A build's stamp (when it was written and its size), and whether it's
/// settled (not written to for a moment).
fn stamp(path: &Path) -> Option<(String, bool)> {
    let meta = std::fs::metadata(path).ok()?;
    let at = meta.modified().ok()?;
    let nanos = at.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_nanos();
    let settled = at.elapsed().map_or(true, |e| e >= SETTLE);
    Some((format!("{nanos:x}-{:x}", meta.len()), settled))
}

/// The copy of a linked package's newest build that runs, made when the
/// build changes. While a new build is still being written, the last copy runs.
pub fn exe(p: &Package, link: &Link) -> Option<PathBuf> {
    let src = source(p, link)?;
    let (st, settled) = stamp(&src)?;
    let base = copies(&p.m.id);
    let name = src.file_name()?.to_owned();
    let to = base.join(&st).join(&name);
    if to.is_file() {
        return Some(to);
    }
    if !settled {
        return newest_copy(&base, &name);
    }
    std::fs::create_dir_all(to.parent()?).ok()?;
    let part = to.with_extension("part");
    if std::fs::copy(&src, &part).is_err() || std::fs::rename(&part, &to).is_err() {
        let _ = std::fs::remove_file(&part);
        return newest_copy(&base, &name);
    }
    // Older copies go (one still running stays until next time).
    for e in std::fs::read_dir(&base).into_iter().flatten().flatten() {
        if e.file_name() != st.as_str() {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
    Some(to)
}

fn newest_copy(base: &Path, name: &std::ffi::OsStr) -> Option<PathBuf> {
    std::fs::read_dir(base)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path().join(name))
        .filter_map(|p| Some((std::fs::metadata(&p).ok()?.modified().ok()?, p)))
        .max_by_key(|(t, _)| *t)
        .map(|(_, p)| p)
}

static WATCHING: AtomicBool = AtomicBool::new(false);

/// While a linked host package is on, watches its build once a second and
/// asks Cascade to restart it when a new one has landed. The thread ends
/// when there's none left to watch (`Hosts::sync` starts it again).
pub fn watch() {
    let wanted = || -> Vec<Package> {
        super::all().into_iter().filter(|p| p.dev.is_some() && p.m.host.is_some() && p.on()).collect()
    };
    if wanted().is_empty() || WATCHING.swap(true, Ordering::SeqCst) {
        return;
    }
    crate::named("package dev watch", move || {
        let mut seen: HashMap<String, String> = HashMap::new();
        loop {
            std::thread::sleep(Duration::from_secs(1));
            let list = wanted();
            if list.is_empty() {
                WATCHING.store(false, Ordering::SeqCst);
                return;
            }
            for p in list {
                let Some(link) = &p.dev else { continue };
                let Some((st, true)) = source(&p, link).and_then(|s| stamp(&s)) else { continue };
                if seen.insert(p.m.id.clone(), st.clone()).is_some_and(|old| old != st) {
                    crate::config::log(&format!("packages: {} was rebuilt, restarting it", p.m.id));
                    reload(Some(&p));
                }
            }
        }
    });
}
