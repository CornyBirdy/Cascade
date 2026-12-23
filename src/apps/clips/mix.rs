//! The editor's sound chips as a mixer: a track left out (its tick off) is
//! left out of what you hear, not only of what's saved.
//!
//! A clip's Mix (its first sound track) is every app added up when it was
//! recorded, and Windows' players hear one sound track at a time, so a Mix
//! without some tracks has to be made: the clip is copied to a scratch file
//! with its Mix made again from the tracks kept (`crate::clips::join`, the
//! same as saving does), off the window's thread, and played from there
//! while the Mix is heard. The speaker on a track still hears that track
//! alone, from the clip itself.

use std::path::{Path, PathBuf};

use windows::Win32::Foundation::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use super::{Clips, WM_APP};

/// A remade Mix is ready (lparam: a boxed `Mixed`).
pub(super) const MIX_DONE: u32 = WM_APP + 16;

/// Which remake it was, the clip it's of, and the scratch file (or why not).
pub(super) type Mixed = (u64, PathBuf, Result<PathBuf, String>);

/// Where the remade Mixes go (emptied when Clips opens).
fn scratch() -> PathBuf {
    std::env::temp_dir().join("Cascade Clips mix")
}

/// Leftovers from an earlier Clips (one that closed mid-remake, or crashed).
pub(super) fn sweep() {
    let _ = std::fs::remove_dir_all(scratch());
}

/// Whether track `i` of `names` is the Mix, which is what's heard of the
/// others (made again from those kept), so it has no tick of its own.
pub(super) fn is_mix(names: &[String], i: usize) -> bool {
    i == 0 && names.first().is_some_and(|n| n == "Mix")
}

impl Clips {
    /// The file the player opens for `path`: the remade Mix, while the Mix
    /// is what's heard and some tracks are left out of it.
    pub(super) fn heard_file(&self, path: &Path) -> PathBuf {
        match &self.mixed {
            Some((of, file)) if self.listen == 0 && self.tl.is_none() && of == path => file.clone(),
            _ => path.to_path_buf(),
        }
    }

    /// The tracks kept changed: the Mix heard is made again without those
    /// left out (or, all kept again, the clip's own Mix is heard).
    pub(super) fn remix_heard(&mut self) {
        let Some(clip) = self.open.clone() else { return };
        if self.tl.is_some() {
            return;
        }
        self.mix_gen += 1;
        let names = self.track_names();
        if !crate::clips::remix(&names, &self.keep) {
            self.mixing = false;
            if self.mixed.is_some() {
                self.drop_mixed(true);
            }
            return;
        }
        self.mixing = true;
        let (gen, keep, src) = (self.mix_gen, self.keep.clone(), clip.path.clone());
        // To the end, however long it is (a length not read yet: all of it).
        let to = if self.len > 0.0 { self.len + 1.0 } else { 1e7 };
        let hwnd = self.hwnd.0 as isize;
        crate::named("clips mix", move || {
            unsafe {
                let _ = windows::Win32::System::Com::CoInitializeEx(
                    None,
                    windows::Win32::System::Com::COINIT_MULTITHREADED,
                );
            }
            let dir = scratch();
            let dst = dir.join(format!("{}-{gen}.mp4", std::process::id()));
            let made = std::fs::create_dir_all(&dir)
                .map_err(|e| e.to_string())
                .and_then(|_| {
                    crate::clips::join(&[(src.clone(), 0.0)], &dst, 0.0, to, &keep, &names).map_err(|e| e.message())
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

    /// A remade Mix is ready: heard from where it's at, if it's still the
    /// one wanted (else it's thrown away).
    pub(super) fn mix_done(&mut self, (gen, of, made): Mixed) {
        let wanted = gen == self.mix_gen && self.open.as_ref().is_some_and(|c| c.path == of);
        match made {
            Ok(file) if wanted => {
                self.mixing = false;
                let old = self.mixed.replace((of, file));
                if self.listen == 0 {
                    self.reload();
                }
                if let Some((_, f)) = old {
                    let _ = std::fs::remove_file(f);
                }
                let names = self.track_names();
                let out: Vec<&str> = names
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| !self.keep.get(*i).copied().unwrap_or(true))
                    .map(|(_, n)| n.as_str())
                    .collect();
                if self.listen == 0 {
                    self.say(format!("Hearing the Mix without {}", out.join(", ")));
                }
            }
            Ok(file) => {
                let _ = std::fs::remove_file(file);
            }
            Err(e) if wanted => {
                self.mixing = false;
                crate::config::log(&format!("clips: couldn't make the Mix again for {}: {e}", of.display()));
                self.say(format!("Couldn't make the Mix without those tracks: {e}"));
            }
            Err(_) => {}
        }
    }

    /// Back to the clip's own Mix (`reload`: hear it now), and the scratch file goes.
    pub(super) fn drop_mixed(&mut self, reload: bool) {
        let Some((_, file)) = self.mixed.take() else { return };
        if reload && self.listen == 0 && self.open.is_some() {
            self.reload();
        } else if !reload {
            // Let go of it before it's deleted (the player holds it open).
            self.unload();
        }
        let _ = std::fs::remove_file(file);
    }

    /// Something else is opened, or the editor closes: no remake is wanted any more.
    pub(super) fn forget_mix(&mut self) {
        self.mix_gen += 1;
        self.mixing = false;
        self.drop_mixed(false);
    }
}
