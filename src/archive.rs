//! "Compress to ZIP file" and "Extract all..." in a file's right-click menu,
//! as Windows 11's Explorer has them. Windows 11 draws those two from its
//! own new-style menu, which a shell menu read the classic way never holds,
//! so Cascade adds them and does the work with the `tar.exe` Windows ships
//! (it writes and reads zips). Runs on a thread of its own, tar hidden, and
//! once it takes more than a moment it's a background job in the open notch
//! (see `bgtasks`), or Windows' progress box when there's no notch.

use std::ffi::OsStr;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::core::{Interface, GUID, HSTRING};
use windows::Win32::Foundation::{HANDLE, HWND};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Ole::IOleWindow;
use windows::Win32::System::Threading::{GetProcessIoCounters, IO_COUNTERS};
use windows::Win32::UI::Shell::{IProgressDialog, PROGDLG_AUTOTIME};
use windows::Win32::UI::WindowsAndMessaging::SetPropW;

use crate::menu::{Entry, Item};

/// Menu ids of the two commands (clear of the shell's, which count up from 1).
pub const ZIP_ID: usize = 0x7FFF_FFE4;
pub const UNZIP_ID: usize = 0x7FFF_FFE5;

/// A window property on the progress box, so the taskbar shows it as Files'
/// (see `dock::own_app_of`), wherever in Cascade it was started.
pub const PROGRESS_PROP: windows::core::PCWSTR = windows::core::w!("CascadeProgress");

/// The class of Windows' progress box (not in the `windows` crate).
const PROGRESS_DIALOG: GUID = GUID::from_u128(0xF8383852_FCD3_11D1_A6B9_006097DF5BD4);

/// How long a job runs before its progress box comes up.
const SHOW_AFTER: Duration = Duration::from_millis(400);

fn is_zip(p: &str) -> bool {
    p.to_lowercase().ends_with(".zip") && Path::new(p).is_file()
}

/// Adds Compress to ZIP file (and Extract all for a lone zip) to a file's
/// menu: Extract all after Open, Compress before Copy as path. Left alone
/// where the shell already offered them.
pub fn add_to_menu(entries: &mut Vec<Entry>, paths: &[String]) {
    if paths.is_empty() || paths.iter().any(|p| p.len() <= 3) {
        return; // a drive's menu
    }
    let has = |entries: &[Entry], needle: &str| {
        entries.iter().any(|e| matches!(e, Entry::Item(i) if i.text.to_lowercase().contains(needle)))
    };
    let mk = |id, text: &str, icon| {
        Entry::Item(Item { id, text: text.into(), icon, enabled: true, ..Default::default() })
    };
    let pos = |entries: &[Entry], t: &str| {
        entries.iter().position(|e| matches!(e, Entry::Item(i) if i.text.eq_ignore_ascii_case(t)))
    };
    if !has(entries, "compress to") {
        let at = pos(entries, "copy as path")
            .or_else(|| pos(entries, "properties").map(|p| p.saturating_sub(1)))
            .unwrap_or(entries.len());
        entries.insert(at, mk(ZIP_ID, "Compress to ZIP file", 0xE8B7));
    }
    if paths.len() == 1 && is_zip(&paths[0]) && !has(entries, "extract all") {
        let at = pos(entries, "open").map_or(0, |p| p + 1);
        entries.insert(at, mk(UNZIP_ID, "Extract all...", 0xF012));
    }
}

pub(crate) fn tar() -> PathBuf {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    Path::new(&root).join("System32").join("tar.exe")
}

#[derive(Debug, PartialEq)]
enum Outcome {
    Done,
    Failed,
    Cancelled,
}

/// Windows' own progress box, the one Explorer's copies are in the family of.
/// It runs on a thread of its own, so it stays live while this one waits.
struct Progress(IProgressDialog);

impl Progress {
    fn show(title: &str, what: &str, to: &str) -> Option<Self> {
        unsafe {
            let d: IProgressDialog = CoCreateInstance(&PROGRESS_DIALOG, None, CLSCTX_INPROC_SERVER).ok()?;
            let _ = d.SetTitle(&HSTRING::from(title));
            let _ = d.SetLine(1, &HSTRING::from(what), false, None);
            let _ = d.SetLine(2, &HSTRING::from(to), false, None);
            d.StartProgressDialog(None, None, PROGDLG_AUTOTIME, None).ok()?;
            Some(Self(d))
        }
    }

    /// Marks the box's window for the taskbar, once it has one.
    fn tag(&self) -> bool {
        unsafe {
            let Ok(h) = self.0.cast::<IOleWindow>().and_then(|w| w.GetWindow()) else { return false };
            h != HWND::default() && SetPropW(h, PROGRESS_PROP, Some(HANDLE(std::ptr::dangling_mut()))).is_ok()
        }
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        unsafe {
            let _ = self.0.StopProgressDialog();
        }
    }
}

/// How many bytes `child` has read so far: tar reads what it zips (or the
/// zip it extracts) once, so this against that size is how far it is.
fn bytes_read(child: &Child) -> u64 {
    let mut io = IO_COUNTERS::default();
    let h = HANDLE(child.as_raw_handle());
    match unsafe { GetProcessIoCounters(h, &mut io) } {
        Ok(()) => io.ReadTransferCount,
        Err(_) => 0,
    }
}

/// Runs tar over `total` bytes of input, with how far it is in the open notch
/// and its stop (or, with no notch to show it, Windows' box and its Cancel).
fn run(args: &[&OsStr], total: u64, title: &str, what: &str, to: &str) -> Outcome {
    let Ok(mut child) = crate::tools::jobs::quiet(&tar()).args(args).spawn() else { return Outcome::Failed };
    let started = Instant::now();
    let total = total.max(1);
    let read = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let row = crate::bgtasks::can_show().then(|| {
        let (read, stop, title) = (read.clone(), stop.clone(), what.to_string());
        crate::bgtasks::follow(
            0xE8B7,
            None,
            move || {
                let frac = read.load(Ordering::Relaxed) as f32 / total as f32;
                Some(crate::bgtasks::State { title: title.clone(), note: String::new(), frac: Some(frac) })
            },
            Some(Box::new(move || stop.store(true, Ordering::Relaxed))),
        )
    });
    let mut shown: Option<Progress> = None;
    let mut tagged = false;
    loop {
        match child.try_wait() {
            Ok(Some(s)) if s.success() => return Outcome::Done,
            Ok(Some(_)) | Err(_) => return Outcome::Failed,
            Ok(None) => {}
        }
        // Never full before tar is done: it still has the last of it to write.
        let done = bytes_read(&child).min(total - total / 100);
        read.store(done, Ordering::Relaxed);
        if row.is_none() && shown.is_none() && started.elapsed() >= SHOW_AFTER {
            shown = Progress::show(title, what, to);
        }
        if let Some(p) = &shown {
            tagged = tagged || p.tag();
            unsafe {
                let _ = p.0.SetProgress64(done, total);
                if p.0.HasUserCancelled().as_bool() {
                    stop.store(true, Ordering::Relaxed);
                }
            }
        }
        if stop.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Outcome::Cancelled;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The bytes in a file, or in everything under a folder (links not followed).
fn size_of(p: &Path) -> u64 {
    let Ok(m) = std::fs::symlink_metadata(p) else { return 0 };
    if m.is_file() {
        return m.len();
    }
    if !m.is_dir() {
        return 0;
    }
    std::fs::read_dir(p).map_or(0, |d| d.flatten().map(|e| size_of(&e.path())).sum())
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Zips `paths` (all in one folder) into "<name>.zip" beside them: named
/// after the item if there's one, "Archive.zip" for several, as Explorer does.
pub fn compress(paths: &[String]) {
    let paths = paths.to_vec();
    crate::shell::off_thread(move || compress_(&paths));
}

fn compress_(paths: &[String]) {
    let Some(first) = paths.first().map(PathBuf::from) else { return };
    let Some(dir) = first.parent().map(Path::to_path_buf) else { return };
    let stem = if paths.len() == 1 {
        first.file_stem().or(first.file_name()).map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
    } else {
        "Archive".into()
    };
    let Some(out) = crate::deskicons::free_name(&dir, &stem, ".zip") else { return };
    let names: Vec<std::ffi::OsString> =
        paths.iter().filter_map(|p| Path::new(p).file_name().map(|n| n.to_os_string())).collect();
    let (a, c, f, d) = ("-a".as_ref(), "-c".as_ref(), "-f".as_ref(), "-C".as_ref());
    let mut args: Vec<&std::ffi::OsStr> = vec![a, c, f, out.as_os_str(), d, dir.as_os_str()];
    args.extend(names.iter().map(|n| n.as_os_str()));
    let total = paths.iter().map(|p| size_of(Path::new(p))).sum();
    let what = match paths.len() {
        1 => format!("Compressing {}", file_name(&first)),
        n => format!("Compressing {n} items"),
    };
    let ok = run(&args, total, "Compressing...", &what, &format!("To {}", file_name(&out)));
    crate::config::log(&format!("archive: zip {} item(s) to {}: {ok:?}", paths.len(), out.display()));
    if ok != Outcome::Done {
        let _ = std::fs::remove_file(&out);
    }
}

/// Extracts a zip into a new folder named after it, beside it.
pub fn extract(zip: &str) {
    let zip = PathBuf::from(zip);
    crate::shell::off_thread(move || extract_(&zip));
}

fn extract_(zip: &Path) {
    let (Some(dir), Some(stem)) = (zip.parent(), zip.file_stem()) else { return };
    let Some(dest) = crate::deskicons::free_name(dir, &stem.to_string_lossy(), "") else { return };
    if std::fs::create_dir(&dest).is_err() {
        return;
    }
    let (x, f, d) = ("-x".as_ref(), "-f".as_ref(), "-C".as_ref());
    let ok = run(
        &[x, f, zip.as_os_str(), d, dest.as_os_str()],
        size_of(zip),
        "Extracting...",
        &format!("Extracting {}", file_name(zip)),
        &format!("To {}", file_name(&dest)),
    );
    crate::config::log(&format!("archive: extract {} to {}: {ok:?}", zip.display(), dest.display()));
    // Cancelled: the folder was made just now for this, so it goes with its part.
    if ok == Outcome::Cancelled {
        let _ = std::fs::remove_dir_all(&dest);
    }
}
