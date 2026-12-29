//! Clearing out what older builds left behind.
//!
//! Cascade used to have a Lighting page that drove RGB hardware through a copy
//! of OpenRGB (kept in `OpenRGB` under Cascade's data folder) and its own
//! lighting engine. Both are gone. On start-up this closes whatever of it is
//! still running and deletes its files; once they are gone the check costs two
//! `exists` calls, so there is nothing to remember between runs.
//!
//! The PawnIO driver that Lighting's Administrator rights step may have
//! installed is left alone: it is a separate program with its own uninstaller
//! (Settings > Apps), and other software may use it.

use std::os::windows::process::CommandExt;
use windows::core::w;
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::*;

/// Runs in the background so start-up doesn't wait for it.
pub fn spawn_cleanup() {
    let dir = crate::config::dir();
    let (openrgb, json) = (dir.join("OpenRGB"), dir.join("lighting.json"));
    let leftovers = [dir.join("PawnIO_setup.exe"), dir.join("lighting.json.tmp")];
    if !openrgb.exists() && !json.exists() && !leftovers.iter().any(|p| p.exists()) {
        return;
    }
    std::thread::spawn(move || {
        // The old lighting engine (it kept a message window for being closed).
        unsafe {
            if let Ok(h) = FindWindowExW(Some(HWND_MESSAGE), None, w!("CascadeRgbEngine"), None) {
                let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        // OpenRGB, only the copy Cascade fetched (not one the person installed
        // themselves), and the task that started it with administrator rights.
        if openrgb.exists() {
            let script = format!(
                "Get-Process OpenRGB -ErrorAction SilentlyContinue | \
                 Where-Object {{ $_.Path -like '{}\\*' }} | Stop-Process -Force",
                openrgb.display().to_string().replace('\'', "''")
            );
            let _ = std::process::Command::new("powershell")
                .args(["-NoProfile", "-NonInteractive", "-Command", &script])
                .creation_flags(0x0800_0000)
                .status();
            let _ = std::process::Command::new("schtasks")
                .args(["/Delete", "/F", "/TN", "Cascade OpenRGB"])
                .creation_flags(0x0800_0000)
                .status();
            // Files can stay locked for a moment after the process ends.
            for _ in 0..5 {
                if std::fs::remove_dir_all(&openrgb).is_ok() || !openrgb.exists() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
        }
        let _ = std::fs::remove_file(&json);
        for p in &leftovers {
            let _ = std::fs::remove_file(p);
        }
    });
}
