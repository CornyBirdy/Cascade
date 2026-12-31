//! `cascade-pkg link`, `unlink`, `reload`: a package's folder loaded into
//! the real Cascade (Developer mode), the way Settings > Cascade > Features > Add your own >
//! Load a folder does. Cascade keeps the links in `packages\state.json`
//! (`dev`: the folder and, for a cargo project, where it builds; `dev_mode`:
//! Developer mode is on, without which links are ignored) and runs a
//! copy of the built exe, so a rebuild never finds it locked, and restarts
//! the package whenever the build changes.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::project;

/// Cascade's folder: %APPDATA%\Cascade.
fn cascade_dir() -> Result<PathBuf, String> {
    std::env::var_os("APPDATA")
        .map(|a| PathBuf::from(a).join("Cascade"))
        .ok_or_else(|| "APPDATA isn't set: is this Windows?".to_string())
}

fn state_path() -> Result<PathBuf, String> {
    Ok(cascade_dir()?.join("packages").join("state.json"))
}

fn load_state() -> Result<Value, String> {
    let text = std::fs::read_to_string(state_path()?).unwrap_or_default();
    Ok(serde_json::from_str(&text).unwrap_or_else(|_| json!({})))
}

fn save_state(v: &Value) -> Result<(), String> {
    let path = state_path()?;
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    std::fs::write(&path, serde_json::to_string_pretty(v).unwrap_or_default())
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// The links in Cascade's state, with the one for `dir` replaced or added.
pub fn with_link(state: &mut Value, dir: &str, target: &str) {
    if !state.is_object() {
        *state = json!({});
    }
    let list = state.as_object_mut().map(|o| o.entry("dev").or_insert_with(|| json!([]))).filter(|l| l.is_array());
    let Some(Value::Array(list)) = list else { return };
    list.retain(|l| !l.get("dir").and_then(Value::as_str).is_some_and(|d| d.eq_ignore_ascii_case(dir)));
    list.push(json!({ "dir": dir, "target": target }));
}

/// Takes out the links whose folder holds package `id`; how many went.
pub fn without_link(state: &mut Value, id: &str, id_of: impl Fn(&str) -> Option<String>) -> usize {
    let Some(Value::Array(list)) = state.get_mut("dev") else { return 0 };
    let before = list.len();
    list.retain(|l| l.get("dir").and_then(Value::as_str).and_then(&id_of).as_deref() != Some(id));
    before - list.len()
}

/// Turns on Developer mode (kept in state.json as `dev_mode`); false if it was on.
pub fn dev_mode_on(state: &mut Value) -> bool {
    if state.get("dev_mode").and_then(Value::as_bool) == Some(true) {
        return false;
    }
    if let Some(o) = state.as_object_mut() {
        o.insert("dev_mode".into(), Value::Bool(true));
    }
    true
}

pub fn link(dir: &Path, release: bool) -> Result<(), String> {
    let (p, warn) = crate::check::findings(dir)?;
    for w in &warn {
        println!("warning: {w}");
    }
    project::build(&p, release)?;
    let exe = project::exe(&p, release);
    if !exe.is_file() {
        return Err(format!("{} isn't there after the build", exe.display()));
    }
    let target = if p.cargo { project::target_dir(&p).to_string_lossy().into_owned() } else { String::new() };
    let mut state = load_state()?;
    with_link(&mut state, &p.dir.to_string_lossy(), &target);
    let turned_on = dev_mode_on(&mut state);
    save_state(&state)?;
    if turned_on {
        println!("Turned on Developer mode (Settings > Cascade > Features > Add your own).");
    }
    let told = notify(0, 0);
    println!("ok: {} is linked from {}", p.m.name, p.dir.display());
    println!("Cascade runs it from there and restarts it whenever you build again (cargo build).");
    if !told {
        println!("Cascade isn't running, so it'll pick it up when it starts.");
    }
    if !p.m.widgets.is_empty() {
        println!("Its cards are in the widgets panel's Add widget.");
    }
    Ok(())
}

pub fn unlink(id: &str) -> Result<(), String> {
    let mut state = load_state()?;
    let id_of = |dir: &str| {
        let text = std::fs::read_to_string(Path::new(dir).join("package.json")).ok()?;
        cascade_manifest::Manifest::parse(&text).ok().map(|m| m.id)
    };
    if without_link(&mut state, id, id_of) == 0 {
        return Err(format!("{id} isn't linked"));
    }
    save_state(&state)?;
    notify(0, 0);
    println!("ok: {id} is unlinked (its folder is untouched)");
    Ok(())
}

pub fn reload() -> Result<(), String> {
    if !notify(RELOAD, 0) {
        return Err("Cascade isn't running".into());
    }
    println!("ok: Cascade is restarting its linked packages");
    Ok(())
}

/// `msg::PACKAGES`' wParam asking Cascade to restart linked packages (see
/// Cascade's packages::install::DEV_RELOAD; lParam 0: all of them).
const RELOAD: usize = 3;

/// Posts `msg::PACKAGES` (WM_APP + 61) to Cascade's main window: wParam 0
/// reads the packages again. False if Cascade isn't running.
#[cfg(windows)]
fn notify(wparam: usize, lparam: isize) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowExW, GetPropW, PostMessageW, WM_APP};
    let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let (class, title, prop) = (wide("CascadeWindow"), wide("Cascade"), wide("CascadeMain"));
    unsafe {
        let mut after = std::ptr::null_mut();
        let mut first = std::ptr::null_mut();
        loop {
            let h = FindWindowExW(std::ptr::null_mut(), after, class.as_ptr(), title.as_ptr());
            if h.is_null() {
                break;
            }
            if !GetPropW(h, prop.as_ptr()).is_null() {
                first = h;
                break;
            }
            if first.is_null() {
                first = h;
            }
            after = h;
        }
        !first.is_null() && PostMessageW(first, WM_APP + 61, wparam, lparam) != 0
    }
}

#[cfg(not(windows))]
fn notify(_wparam: usize, _lparam: isize) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_links() {
        let mut s = json!({ "off": ["github"] });
        with_link(&mut s, r"C:\code\hello", r"C:\code\hello\target");
        with_link(&mut s, r"c:\code\HELLO", r"C:\t");
        with_link(&mut s, r"C:\code\other", "");
        assert_eq!(s["off"][0], "github");
        assert_eq!(s["dev"].as_array().unwrap().len(), 2);
        assert_eq!(s["dev"][0]["target"], r"C:\t");
        let id_of = |d: &str| Some(if d.ends_with("other") { "other".into() } else { "hello".into() });
        assert_eq!(without_link(&mut s, "hello", id_of), 1);
        assert_eq!(s["dev"][0]["dir"], r"C:\code\other");
    }

    #[test]
    fn turns_dev_mode_on() {
        let mut s = json!({ "off": [] });
        assert!(dev_mode_on(&mut s));
        assert_eq!(s["dev_mode"], true);
        assert!(!dev_mode_on(&mut s));
    }
}
