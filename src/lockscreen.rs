//! Windows' own lock screen picture (`lock_picture`): left as Windows has it
//! (`windows`), or kept the same as the wallpaper (`wallpaper`), set again
//! whenever the wallpaper changes.
//!
//! It's set for you only, the way Windows' Settings sets it
//! (`Windows.System.UserProfile.LockScreen`), with no permission asked. A
//! picture set for the whole PC (by an older Cascade's "Lock screen
//! picture" button, or a work or school policy) wins over it: Settings says
//! so and offers to clear Cascade's one (which asks permission).
//!
//! Windows' lock and sign-in screens themselves are drawn by Windows, apart
//! from the shell: their clock and layout can't be changed. Cascade's own
//! lock (see `intro`) is the one with clock styles.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::HSTRING;
use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;

use crate::config;

static FOLLOW: AtomicBool = AtomicBool::new(false);

const CSP: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\PersonalizationCSP";
const POLICY: &str = "SOFTWARE\\Policies\\Microsoft\\Windows\\Personalization";

/// Takes `lock_picture`: with `wallpaper`, makes the lock screen the
/// wallpaper now (if it isn't already).
pub fn configure(mode: &str) {
    let follow = mode == "wallpaper";
    FOLLOW.store(follow, Ordering::Relaxed);
    if follow {
        sync(false);
    }
}

/// The wallpaper changed: the lock screen follows, if it's set to.
pub fn wallpaper_changed() {
    if FOLLOW.load(Ordering::Relaxed) {
        sync(false);
    }
}

/// Where Cascade keeps the last wallpaper it put on the lock screen, so it's
/// done once per change, not at every start.
fn stamp_path() -> PathBuf {
    config::dir().join("lockscreen.txt")
}

/// Puts the wallpaper on the lock screen, on a thread of its own (`force`:
/// even if it's the one put there last time).
pub fn sync(force: bool) {
    std::thread::spawn(move || {
        let key = crate::wallpaper::picture_key();
        if !force && std::fs::read_to_string(stamp_path()).is_ok_and(|s| s == key) {
            return;
        }
        let Some(path) = crate::wallpaper::picture() else {
            config::log("lock screen: the wallpaper is a plain colour; left the lock screen as it is");
            return;
        };
        // The file Windows keeps of the last picture has no extension, which
        // the lock screen won't take: hand it a copy that has one.
        let path = if path.extension().is_none() {
            let copy = config::dir().join("lockscreen.jpg");
            if std::fs::copy(&path, &copy).is_err() {
                return;
            }
            copy
        } else {
            path
        };
        match set_picture(&path) {
            Ok(()) => {
                let _ = std::fs::write(stamp_path(), &key);
                config::log(&format!("lock screen: picture set to {}", path.display()));
            }
            Err(e) => config::log(&format!("lock screen: couldn't set {}: {e}", path.display())),
        }
        if machine_picture() {
            config::log("lock screen: a picture set for the whole PC wins over this one (see Settings)");
        }
    });
}

/// Makes `path` the lock screen picture, for this user (Windows'
/// Settings' own way; no permission needed).
pub fn set_picture(path: &Path) -> windows::core::Result<()> {
    use windows::Storage::StorageFile;
    use windows::System::UserProfile::LockScreen;
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(path.as_os_str()))?.get()?;
    LockScreen::SetImageFileAsync(&file)?.get()
}

/// Asks for a picture and puts it on the lock screen (for this user), then
/// `done`. Stops the lock screen following the wallpaper.
pub fn choose(done: fn()) {
    crate::shell::off_thread(move || {
        let filters = [("Pictures", "*.jpg;*.jpeg;*.png;*.bmp"), ("All files", "*.*")];
        let Some(path) = crate::shell::choose_file("Choose a lock screen picture", &filters) else { return };
        match set_picture(&path) {
            Ok(()) => {
                config::log(&format!("lock screen: picture set to {}", path.display()));
                config::Config::set("lock_picture", "windows");
                crate::msg::post(crate::msg::RELOAD, 0, 0);
            }
            Err(e) => {
                config::log(&format!("lock screen: couldn't set {}: {e}", path.display()));
                crate::msg::note("Windows didn't take that picture for the lock screen.");
            }
        }
        done();
    });
}

/// Whether a lock screen picture is set for the whole PC (it wins over
/// the user's own).
pub fn machine_picture() -> bool {
    crate::winset::reg_dword(HKEY_LOCAL_MACHINE, CSP, "LockScreenImageStatus") == Some(1)
        || crate::winset::reg_text(HKEY_LOCAL_MACHINE, POLICY, "LockScreenImage").is_some_and(|s| !s.is_empty())
}

/// Whether the PC-wide picture is one Cascade set (its old button), which it
/// can take away again; a work or school policy it leaves alone.
pub fn machine_picture_is_ours() -> bool {
    crate::winset::reg_dword(HKEY_LOCAL_MACHINE, CSP, "LockScreenImageStatus") == Some(1)
}

/// Takes away the PC-wide picture Cascade set (asks permission), so your own
/// one shows.
pub fn clear_machine_picture() {
    std::thread::spawn(|| {
        let key = format!("HKLM\\{CSP}");
        let r = crate::winset::run_admin(&format!(
            "reg delete \"{key}\" /v LockScreenImagePath /f & reg delete \"{key}\" /v LockScreenImageUrl /f & reg delete \"{key}\" /v LockScreenImageStatus /f"
        ));
        config::log(&format!("lock screen: the PC-wide picture taken away: {r:?}"));
        crate::winset::changed();
    });
}
