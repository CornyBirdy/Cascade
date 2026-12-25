//! Editing's sound tracks: the apps ticked in the Sound drop-down are what's
//! heard with the video, and what a saved, cut or exported clip takes.
//!
//! Windows' players hear one sound track at a time, so what's played is
//! picked per file (`crate::clips::pick`): the Mix when every app's ticked,
//! the one track when only one is, nothing (muted) when none is. Several,
//! but not all, need a Mix made of just those: the file is copied to a
//! scratch file with its Mix made again from them (`crate::clips::join`,
//! the same as saving does), off the window's thread, and played from there
//! once it's ready (the whole Mix meanwhile). A timeline's pieces are each
//! made as they come up, the next one ahead of time.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use super::{Clips, WM_APP};
use crate::clips::Pick;

/// A remade Mix is ready (lparam: a boxed `Mixed`).
pub(super) const MIX_DONE: u32 = WM_APP + 16;

/// Which remake it was, the file it's of, and the scratch file (or why not).
pub(super) type Mixed = (u64, PathBuf, Result<PathBuf, String>);

/// The Mixes made again (file -> its scratch copy), and those being made.
#[derive(Default)]
pub(super) struct Remakes {
    pub made: HashMap<PathBuf, PathBuf>,
    pub making: HashSet<PathBuf>,
    pub gen: u64,
    count: u64,
}

/// Where the remade Mixes go (emptied when Clips opens).
fn scratch() -> PathBuf {
    std::env::temp_dir().join("Cascade Clips mix")
}

/// Leftovers from an earlier Clips (one that closed mid-remake, or crashed).
pub(super) fn sweep() {
    let _ = std::fs::remove_dir_all(scratch());
}

/// Whether track `i` of `names` is the Mix (made of the others, so it's
/// never in the list to tick).
pub(super) fn is_mix(names: &[String], i: usize) -> bool {
    i == 0 && names.first().is_some_and(|n| n == "Mix")
}

impl Clips {
    /// The apps' tracks to tick: (place among `track_names`, name).
    pub(super) fn apps(&self) -> Vec<(usize, String)> {
        let names = self.track_names();
        names.iter().enumerate().filter(|(i, _)| !is_mix(&names, *i)).map(|(i, n)| (i, n.clone())).collect()
    }

    /// The apps left unticked.
    fn unticked(&self) -> HashSet<String> {
        let names = self.track_names();
        names
            .iter()
            .enumerate()
            .filter(|(i, _)| !is_mix(&names, *i) && !self.keep.get(*i).copied().unwrap_or(true))
            .map(|(_, n)| n.clone())
            .collect()
    }

    /// File `path`'s sound tracks' names (the Mix first) and the apps in its
    /// Mix (empty: not known).
    fn file_tracks(&self, path: &Path) -> (Vec<String>, Vec<String>) {
        if self.tl.is_some() {
            let apps = self.piece_apps.get(path).cloned().unwrap_or_default();
            let piece = crate::clips::Piece { tracks: apps.clone(), ..Default::default() };
            return (piece.sound_names(), apps);
        }
        let names = self.track_names();
        let apps = if is_mix(&names, 0) { names[1..].to_vec() } else { Vec::new() };
        (names, apps)
    }

    /// What to hear (or save) of file `path`, with the apps ticked now.
    pub(super) fn pick_for(&self, path: &Path) -> Pick {
        let off = self.unticked();
        let (names, apps) = self.file_tracks(path);
        match crate::clips::pick(&names, &apps, &|n| !off.contains(n)) {
            // Without a Mix to make again, the first of them.
            Pick::Several(v) if !is_mix(&names, 0) => Pick::One(v[0]),
            p => p,
        }
    }

    /// The sound tracks of `path` that a part saved or exported from a
    /// timeline adds together (by their place; none: silence).
    pub(super) fn places_for(&self, path: &Path) -> Vec<usize> {
        match self.pick_for(path) {
            Pick::Mix => vec![0],
            Pick::One(k) => vec![k],
            Pick::Several(v) => v,
            Pick::Nothing => Vec::new(),
        }
    }

    /// What the player opens for `path`: the file, the sound track to hear,
    /// and whether it's silent. A Mix of several apps not made yet is asked
    /// for (the whole Mix plays meanwhile).
    pub(super) fn heard(&mut self, path: &Path) -> (PathBuf, usize, bool) {
        match self.pick_for(path) {
            Pick::Mix => (path.to_path_buf(), 0, false),
            Pick::One(k) => (path.to_path_buf(), k, false),
            Pick::Nothing => (path.to_path_buf(), 0, true),
            Pick::Several(_) => match self.remakes.made.get(path) {
                Some(file) => (file.clone(), 0, false),
                None => {
                    self.remake(path);
                    (path.to_path_buf(), 0, false)
                }
            },
        }
    }

    /// Whether the Mix of the piece playing is being made.
    pub(super) fn mixing(&self) -> bool {
        self.pieces.get(self.piece).is_some_and(|(p, _)| self.remakes.making.contains(p))
    }

    /// A timeline's next piece made ahead of time, and remade pieces that
    /// aren't this one or the next let go (each is a copy of a minute).
    pub(super) fn after_load(&mut self) {
        let near: Vec<PathBuf> = self.pieces.iter().skip(self.piece).take(2).map(|(p, _)| p.clone()).collect();
        let far: Vec<PathBuf> = self.remakes.made.keys().filter(|k| !near.contains(k)).cloned().collect();
        for k in far {
            if let Some(f) = self.remakes.made.remove(&k) {
                let _ = std::fs::remove_file(f);
            }
        }
        if let Some(next) = near.get(1) {
            if matches!(self.pick_for(next), Pick::Several(_)) {
                self.remake(next);
            }
        }
    }

    /// Makes `path`'s Mix again from the apps ticked, off this thread.
    fn remake(&mut self, path: &Path) {
        if self.remakes.made.contains_key(path) || !self.remakes.making.insert(path.to_path_buf()) {
            return;
        }
        let (names, _) = self.file_tracks(path);
        let off = self.unticked();
        let keep: Vec<bool> = names.iter().enumerate().map(|(i, n)| is_mix(&names, i) || !off.contains(n)).collect();
        self.remakes.count += 1;
        let (gen, n, src) = (self.remakes.gen, self.remakes.count, path.to_path_buf());
        let hwnd = self.hwnd.0 as isize;
        crate::named("clips mix", move || {
            unsafe {
                let _ = windows::Win32::System::Com::CoInitializeEx(
                    None,
                    windows::Win32::System::Com::COINIT_MULTITHREADED,
                );
            }
            let dir = scratch();
            let dst = dir.join(format!("{}-{gen}-{n}.mp4", std::process::id()));
            // To the end, however long it is.
            let made = std::fs::create_dir_all(&dir)
                .map_err(|e| e.to_string())
                .and_then(|_| {
                    crate::clips::join(&[(src.clone(), 0.0)], &dst, 0.0, 1e7, &keep, &names).map_err(|e| e.message())
                })
                .map(|_| dst.clone());
            if made.is_err() {
                let _ = std::fs::remove_file(&dst);
            }
            let ptr = Box::into_raw(Box::new((gen, src, made)));
            unsafe {
                if PostMessageW(Some(HWND(hwnd as *mut _)), MIX_DONE, WPARAM(0), LPARAM(ptr as isize)).is_err() {
                    let (_, _, made) = *Box::from_raw(ptr);
                    if let Ok(f) = made {
                        let _ = std::fs::remove_file(f);
                    }
                }
            }
        });
    }

    /// The apps ticked changed: what's heard follows at once (Mixes made
    /// for the old ticks are let go).
    pub(super) fn tracks_changed(&mut self) {
        // Played or paused as it was (letting go of a remade Mix stops the player).
        let (was, at) = (self.playing, self.pos);
        self.forget_mix();
        if self.open.is_some() {
            self.load(at);
            if !was && self.playing {
                self.toggle();
            }
            self.pos = at;
        }
    }

    /// A remade Mix is ready: heard from where it's at, if it's of the piece
    /// playing (else kept for when it comes up), and still wanted.
    pub(super) fn mix_done(&mut self, (gen, of, made): Mixed) {
        if gen != self.remakes.gen {
            if let Ok(f) = made {
                let _ = std::fs::remove_file(f);
            }
            return;
        }
        self.remakes.making.remove(&of);
        let playing = self.pieces.get(self.piece).is_some_and(|(p, _)| *p == of);
        match made {
            Ok(file) => {
                if let Some(old) = self.remakes.made.insert(of, file) {
                    let _ = std::fs::remove_file(old);
                }
                if playing {
                    self.reload();
                }
            }
            Err(e) => {
                crate::config::log(&format!("clips: couldn't make the Mix again for {}: {e}", of.display()));
                if playing {
                    self.say(format!("Couldn't mix just those tracks: {e}"));
                }
            }
        }
    }

    /// Something else is opened, the editor closes, or the ticks changed:
    /// no remake is wanted any more, and the scratch files go.
    pub(super) fn forget_mix(&mut self) {
        self.remakes.gen += 1;
        self.remakes.making.clear();
        if self.remakes.made.is_empty() {
            return;
        }
        // Let go of the file before it's deleted (the player holds it open).
        self.unload();
        for (_, f) in self.remakes.made.drain() {
            let _ = std::fs::remove_file(f);
        }
    }
}
