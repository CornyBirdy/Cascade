//! The things scenes change that aren't Cascade settings: read, and changed.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::{json, Value};
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, HWND_BROADCAST, WM_CLOSE, WM_SYSCOMMAND};

use super::model::{Pc, LAYOUT, OUTPUT, POWER, SCREEN, WALLPAPER};
use crate::capture::games::stem;

/// What `slot` is now, if it's one of these and can be read.
pub fn value(slot: &str) -> Option<String> {
    match slot {
        // The switch itself: Quiet hours' schedule isn't the scene's to put back.
        "win_dnd" => Some(crate::winset::quiet::manual().to_string()),
        POWER => crate::winset::power::now(),
        OUTPUT => crate::winset::audio::output_id(),
        WALLPAPER => crate::wallpaper::picture().map(|p| p.to_string_lossy().into_owned()),
        LAYOUT => layout_now(),
        _ => None,
    }
}

/// Changes `slot`. The slow ones happen on a thread of their own.
pub fn set(slot: &str, v: &str) {
    let v = v.to_string();
    match slot {
        POWER => crate::winset::power::put(&v),
        // Here and now, so a volume set after it is this device's.
        OUTPUT => crate::winset::audio::use_output(&v),
        WALLPAPER => crate::shell::off_thread(move || {
            let p = PathBuf::from(&v);
            if p.is_file() && crate::wallpaper::set_picture(&p) {
                crate::shellmode::reload_wallpaper();
                crate::winset::changed();
            }
        }),
        LAYOUT => dashboard(json!({ "do": "use", "layout": v })),
        SCREEN => dashboard(json!({ "do": "screen", "on": v == "true" })),
        _ => crate::config::log(&format!("scenes: nothing called {slot} to set")),
    }
}

/// Asks the windows of `app` to close, as their X would.
pub fn close(app: &str) {
    for (h, pid) in super::watch::windows(false) {
        if crate::dock::process_path(pid).is_some_and(|p| stem(&p) == app) {
            unsafe {
                let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }
}

pub fn pc(what: Pc) {
    match what {
        Pc::Lock => crate::shell::power(crate::shell::Power::Lock),
        // Comes back once the PC wakes.
        Pc::Sleep => {
            std::thread::spawn(|| crate::shell::power(crate::shell::Power::Sleep));
        }
        Pc::ScreenOff => unsafe {
            // SC_MONITORPOWER, off.
            let _ = PostMessageW(Some(HWND_BROADCAST), WM_SYSCOMMAND, WPARAM(0xF170), LPARAM(2));
        },
    }
}

// ------------------------------------------------------- Desk dashboard --

const DASH: &str = "desk-dashboard";

/// Whether the Desk dashboard package is installed and on.
pub fn dash_present() -> bool {
    crate::packages::get(DASH).is_some_and(|p| p.on() && p.usable())
}

fn dash_file(name: &str) -> Option<String> {
    std::fs::read_to_string(crate::config::dir().join(DASH).join(name)).ok()
}

fn dash_json() -> Option<Value> {
    serde_json::from_str(&dash_file("layout.json")?).ok()
}

/// The layout the dashboard shows ("main" for its first).
fn layout_now() -> Option<String> {
    let v = dash_json()?;
    Some(v["using"].as_str().filter(|n| !n.is_empty()).unwrap_or("main").to_string())
}

/// The dashboard's layouts by name, "main" first.
pub fn layouts() -> Vec<String> {
    let mut out = vec!["main".to_string()];
    if let Some(v) = dash_json() {
        let named = v["layouts"].as_array().into_iter().flatten().filter_map(|l| l["name"].as_str());
        out.extend(named.filter(|n| *n != "main").map(str::to_string));
    }
    out
}

/// Asks the running dashboard to do something (its page's own `POST /do`).
fn dashboard(what: Value) {
    if !dash_present() {
        return;
    }
    std::thread::spawn(move || {
        let port: u16 = dash_file("port").and_then(|p| p.trim().parse().ok()).unwrap_or(8777);
        let body = what.to_string();
        let ask = || -> std::io::Result<bool> {
            let mut s = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(500))?;
            s.set_read_timeout(Some(Duration::from_secs(2)))?;
            s.set_write_timeout(Some(Duration::from_secs(2)))?;
            write!(
                s,
                "POST /do HTTP/1.1\r\nHost: localhost:{port}\r\nContent-Type: application/json\r\nX-Desk-Dash: 1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )?;
            let mut head = [0u8; 12];
            s.read_exact(&mut head)?;
            Ok(head.ends_with(b" 200"))
        };
        // Signing in, the package may still be on its way up.
        for wait in [0, 3, 10] {
            std::thread::sleep(Duration::from_secs(wait));
            if ask().unwrap_or(false) {
                return;
            }
        }
        crate::config::log(&format!("scenes: the desk dashboard didn't take {body}"));
    });
}
