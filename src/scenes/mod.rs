//! Scenes (Settings > Scenes): when something happens (a game opens, it's
//! ten at night, a call starts), Cascade changes what the scene says, and
//! puts it back when that ends. Phones have the same as modes and routines.
//!
//! - `model`: what a scene is, and its words.
//! - `engine`: how scenes come on, overlap and end. Pure, so it's tested.
//! - `watch`: a thread that looks at what the scenes ask about, there only
//!   once a scene comes on by itself. It hands Cascade what it saw.
//! - `act`: reading and changing the things that aren't settings.
//!
//! Cascade's window does the rest (`ui::App::scenes_*`), as every setting
//! is changed there. The scenes are in scenes.json in Cascade's folder, and
//! what's on (with what to put back) in scenes-on.json, so an update or a
//! crash doesn't leave the PC as a scene had it.

pub mod act;
pub mod engine;
pub mod model;
pub mod watch;

use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

pub use engine::{Engine, Facts};
pub use model::Scene;

use crate::msg;

/// `msg::SCENES`: what it's about (wParam).
/// The watcher looked (lParam: a boxed `Facts`).
pub const FACTS: usize = 0;
/// The scenes were changed in Settings.
pub const EDITED: usize = 1;
/// Turn scene lParam on or off, or whichever it isn't.
pub const ON: usize = 2;
pub const OFF: usize = 3;
pub const FLIP: usize = 4;
/// Something was picked for the scene being edited (lParam: a boxed `Scene`).
pub const PICKED: usize = 5;

struct Stored {
    scenes: Arc<Vec<Scene>>,
    /// Scenes this build can't read (made by a newer one): kept as they are.
    others: Vec<Value>,
}

static STORED: Mutex<Option<Stored>> = Mutex::new(None);
/// The scenes that are on, for whoever shows them.
static ON_NOW: Mutex<Vec<u32>> = Mutex::new(Vec::new());

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn path() -> std::path::PathBuf {
    crate::config::dir().join("scenes.json")
}

fn on_path() -> std::path::PathBuf {
    crate::config::dir().join("scenes-on.json")
}

fn read() -> Stored {
    let mut out = Stored { scenes: Arc::default(), others: Vec::new() };
    let Ok(text) = std::fs::read_to_string(path()) else { return out };
    let Ok(v) = serde_json::from_str::<Value>(&text) else {
        // Edited by hand and broken: kept beside it, not written over.
        crate::config::log("scenes: scenes.json can't be read, kept as scenes.json.bad");
        let _ = std::fs::rename(path(), path().with_extension("json.bad"));
        return out;
    };
    let mut scenes = Vec::new();
    for s in v["scenes"].as_array().into_iter().flatten() {
        match serde_json::from_value::<Scene>(s.clone()) {
            Ok(s) => scenes.push(s),
            Err(e) => {
                crate::config::log(&format!("scenes: one can't be read ({e})"));
                out.others.push(s.clone());
            }
        }
    }
    out.scenes = Arc::new(scenes);
    out
}

/// The scenes, in order.
pub fn list() -> Arc<Vec<Scene>> {
    lock(&STORED).get_or_insert_with(read).scenes.clone()
}

/// Writes `text` so a crash half way leaves the old file.
fn write(to: &std::path::Path, text: &str) {
    let part = to.with_extension("json.part");
    let _ = std::fs::create_dir_all(crate::config::dir());
    if std::fs::write(&part, text).and_then(|_| std::fs::rename(&part, to)).is_err() {
        crate::config::log(&format!("scenes: couldn't write {}", to.display()));
    }
}

/// Keeps `scenes` in place of the ones there were, and has Cascade follow them.
pub fn save(scenes: Vec<Scene>) {
    let mut s = lock(&STORED);
    let st = s.get_or_insert_with(read);
    let all: Vec<Value> = scenes.iter().filter_map(|s| serde_json::to_value(s).ok()).chain(st.others.clone()).collect();
    write(&path(), &serde_json::to_string_pretty(&json!({ "scenes": all })).unwrap_or_default());
    st.scenes = Arc::new(scenes);
    drop(s);
    msg::post(msg::SCENES, EDITED, 0);
}

/// An id no scene has.
pub fn new_id() -> u32 {
    list().iter().map(|s| s.id).max().unwrap_or(0) + 1
}

/// The ids of the scenes that are on.
pub fn on_now() -> Vec<u32> {
    lock(&ON_NOW).clone()
}

/// The scenes by name for a menu: (id, name, on).
pub fn menu() -> Vec<(u32, String, bool)> {
    let on = on_now();
    list().iter().map(|s| (s.id, s.name.clone(), on.contains(&s.id))).collect()
}

/// `cascade.exe --scene <name>`: turns the scene on, or off if it's on
/// (from a shortcut or a button deck), in the copy that's running.
pub fn from_command_line(name: &str) {
    let Some(s) = list().iter().find(|s| s.name.eq_ignore_ascii_case(name.trim())).cloned() else {
        crate::config::log(&format!("scenes: --scene: there's no scene called {name}"));
        return;
    };
    if let Some(main) = crate::helper::main_window() {
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                Some(main),
                msg::SCENES,
                windows::Win32::Foundation::WPARAM(FLIP),
                windows::Win32::Foundation::LPARAM(s.id as isize),
            );
        }
    }
}

/// The scenes that are on, as Cascade's window keeps them.
#[derive(Default)]
pub struct Live {
    pub engine: Engine,
    /// `engine` as last written.
    saved: String,
}

impl Live {
    /// What was on when Cascade last ran. `again`: it restarted itself (an
    /// update), so nothing starts over.
    pub fn load(again: bool) -> Live {
        let saved = std::fs::read_to_string(on_path()).unwrap_or_default();
        let mut engine: Engine = serde_json::from_str(&saved).unwrap_or_default();
        if !again {
            engine.fresh();
        }
        let mut live = Live { engine, saved };
        live.keep();
        live
    }

    /// Writes what's on, if that changed.
    pub fn keep(&mut self) {
        *lock(&ON_NOW) = self.engine.active.iter().map(|a| a.id).collect();
        let now = serde_json::to_string(&self.engine).unwrap_or_default();
        if now != self.saved && !(self.saved.is_empty() && self.engine == Engine::default()) {
            write(&on_path(), &now);
            self.saved = now;
        }
    }
}
