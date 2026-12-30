//! Highlights (`clips_highlights`): what the game itself says happened (a
//! kill, a round won), marked on the timeline as Steam does for games that
//! tell it. Only from feeds a game's makers offer for this: nothing is read
//! from the game's memory or its picture.
//!
//! Counter-Strike 2 is the only one so far (`cs2`): a small file in its cfg
//! folder asks it to send its state to an address on this PC, which the
//! capture helper listens at while it records. Cascade puts the file there
//! when the setting is turned on (the game reads it as it starts) and takes
//! it away when it's turned off.

mod cs2;
mod post;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use super::helper::Shared;
use super::settings::Settings;
use crate::config;

/// The most kept of one session.
const MOST: usize = 5000;

/// Whether highlights are wanted, as the settings are.
pub fn wanted(s: &Settings) -> bool {
    s.clipping() && s.highlights
}

/// Counter-Strike 2's cfg folder in each Steam library that has it.
fn cs2_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> =
        super::games::steam().iter().map(|common| cs2::cfg_dir(Path::new(common))).filter(|d| d.is_dir()).collect();
    dirs.dedup();
    dirs
}

/// Puts the games' files in place, or takes them away.
pub fn set_up(on: bool) {
    for dir in cs2_dirs() {
        if on {
            ask_in(&dir);
        } else {
            let file = dir.join(cs2::FILE);
            if file.exists() {
                let _ = std::fs::remove_file(&file);
                config::log(&format!("highlights: {} removed", file.display()));
            }
        }
    }
}

/// Makes sure Counter-Strike 2's file is in its cfg folder `dir`, as it
/// should be. The word in it that says a post is the game's is kept if it's
/// there already: a game running has read it.
fn ask_in(dir: &Path) {
    let file = dir.join(cs2::FILE);
    let was = std::fs::read_to_string(&file).unwrap_or_default();
    let token = cs2::token(&was).unwrap_or_else(|| {
        let mut b = [0u8; 16];
        let _ = getrandom::getrandom(&mut b);
        b.iter().map(|b| format!("{b:02x}")).collect()
    });
    let text = cs2::file_text(&token);
    if was == text {
        return;
    }
    match std::fs::write(&file, text) {
        Ok(()) => config::log(&format!("highlights: {} written, for the next time the game starts", file.display())),
        Err(e) => config::log(&format!("highlights: {} couldn't be written ({e})", file.display())),
    }
}

/// In the capture helper: listens to the game being recorded for as long as
/// the helper runs, if it's one that says what happens in it (or the whole
/// screen is recorded: whichever comes to be played).
pub fn listen(shared: &Arc<Shared>) {
    if !shared.settings.highlights {
        return;
    }
    let dirs = if shared.game_pid == 0 {
        cs2_dirs()
    } else {
        crate::dock::process_path(shared.game_pid).and_then(|p| cs2::cfg_dir_of(&p)).into_iter().collect()
    };
    if dirs.is_empty() {
        return;
    }
    let shared = shared.clone();
    // Never joined: it waits for the game to call, and ends with the process.
    std::thread::spawn(move || {
        for dir in &dirs {
            ask_in(dir);
        }
        let tokens = || -> Vec<String> {
            dirs.iter()
                .filter_map(|d| cs2::token(&std::fs::read_to_string(d.join(cs2::FILE)).unwrap_or_default()))
                .collect()
        };
        // The helper before this one may still be finishing off: tried again till it's gone.
        let mut said = false;
        let listener = loop {
            match std::net::TcpListener::bind(("127.0.0.1", cs2::PORT)) {
                Ok(l) => break l,
                Err(e) if !said => {
                    said = true;
                    config::log(&format!("highlights: port {} is taken ({e}), trying again", cs2::PORT));
                }
                Err(_) => {}
            }
            std::thread::sleep(Duration::from_secs(2));
        };
        config::log("highlights: listening to Counter-Strike 2");
        let mut game = cs2::Game::default();
        let mut known = tokens();
        let mut heard = false;
        for call in listener.incoming() {
            let Some(body) = call.ok().and_then(|mut c| post::take(&mut c)) else { continue };
            let Ok(state) = serde_json::from_slice::<serde_json::Value>(&body) else { continue };
            // Only the game knows the word in its file (any web page can post to this PC).
            let word = state["auth"]["token"].as_str().unwrap_or_default();
            if !known.iter().any(|t| t == word) {
                known = tokens();
                if !known.iter().any(|t| t == word) {
                    continue;
                }
            }
            if !heard {
                heard = true;
                config::log("highlights: Counter-Strike 2 is talking");
            }
            let found = game.hear(&state, shared.clock());
            // On hold there's no picture for them to be on.
            if found.is_empty() || shared.held() {
                continue;
            }
            let mut all = shared.highlights.lock().unwrap_or_else(|e| e.into_inner());
            all.extend(found);
            let over = all.len().saturating_sub(MOST);
            all.drain(..over);
        }
    });
}
