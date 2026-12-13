//! What the widgets panel's file and storage cards show: the Recycle Bin's
//! fill, the newest files in Downloads and Screenshots, the PC's drives and
//! the battery. Read once on a thread of its own when the panel opens (only
//! the parts its cards need), never while the panel is closed or those cards
//! are hidden, so nothing runs for cards that are off.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, KEY_READ};
use windows::Win32::UI::Shell::{
    FOLDERID_Downloads, FOLDERID_Screenshots, SHEmptyRecycleBinW, SHQueryRecycleBinW, SHQUERYRBINFO,
};

use crate::msg;

/// Files listed for each folder on the Recent files card.
pub const RECENT_MAX: usize = 5;

/// Which parts to read (the cards in the panel).
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Needs {
    pub bin: bool,
    pub files: bool,
    pub drives: bool,
    pub battery: bool,
}

impl Needs {
    pub fn any(self) -> bool {
        self.bin || self.files || self.drives || self.battery
    }
}

/// The Recycle Bin: what's in it and how much it may hold.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Bin {
    pub items: u64,
    pub bytes: u64,
    /// The most it keeps, all drives together (0: not known).
    pub capacity: u64,
}

impl Bin {
    /// How full it is, 0 to 1 (None when its size limit isn't known).
    pub fn fill(&self) -> Option<f32> {
        (self.capacity > 0).then(|| (self.bytes as f64 / self.capacity as f64).clamp(0.0, 1.0) as f32)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RecentFile {
    pub name: String,
    pub path: PathBuf,
    pub modified: SystemTime,
    pub bytes: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Drive {
    /// "C:\\".
    pub root: String,
    pub label: String,
    pub free: u64,
    pub total: u64,
}

impl Drive {
    pub fn used(&self) -> f32 {
        if self.total == 0 {
            return 0.0;
        }
        (1.0 - self.free as f64 / self.total as f64).clamp(0.0, 1.0) as f32
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Battery {
    pub percent: u8,
    pub plugged: bool,
}

/// Everything read, for the cards (a part not asked for stays as it was).
#[derive(Clone, Debug, Default)]
pub struct Info {
    pub bin: Option<Bin>,
    pub downloads: Vec<RecentFile>,
    pub screenshots: Vec<RecentFile>,
    /// The folders those came from (for opening them).
    pub downloads_dir: Option<PathBuf>,
    pub screenshots_dir: Option<PathBuf>,
    pub drives: Vec<Drive>,
    pub battery: Option<Battery>,
    /// Which parts this reading has.
    pub has: Needs,
}

impl Info {
    /// Takes the parts `new` has, keeping the rest.
    pub fn merge(&mut self, new: Info) {
        let has = new.has;
        if has.bin {
            self.bin = new.bin;
        }
        if has.files {
            self.downloads = new.downloads;
            self.screenshots = new.screenshots;
            self.downloads_dir = new.downloads_dir;
            self.screenshots_dir = new.screenshots_dir;
        }
        if has.drives {
            self.drives = new.drives;
        }
        if has.battery {
            self.battery = new.battery;
        }
        self.has = Needs {
            bin: self.has.bin || has.bin,
            files: self.has.files || has.files,
            drives: self.has.drives || has.drives,
            battery: self.has.battery || has.battery,
        };
    }
}

/// Reads what `needs` asks for on a thread of its own; it arrives as
/// `msg::PANEL_INFO` (a boxed `Info`).
pub fn read(needs: Needs) {
    if !needs.any() {
        return;
    }
    std::thread::spawn(move || {
        let _ = unsafe {
            windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED)
        };
        let info = read_now(needs);
        let ptr = Box::into_raw(Box::new(info));
        if !msg::post(msg::PANEL_INFO, 0, ptr as isize) {
            drop(unsafe { Box::from_raw(ptr) });
        }
    });
}

fn read_now(needs: Needs) -> Info {
    let mut info = Info { has: needs, ..Info::default() };
    if needs.bin {
        info.bin = bin();
    }
    if needs.files {
        info.downloads_dir = crate::apps::known_folder(&FOLDERID_Downloads);
        info.screenshots_dir = crate::apps::known_folder(&FOLDERID_Screenshots)
            .or_else(|| std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("Pictures").join("Screenshots")));
        info.downloads = info.downloads_dir.as_deref().map(newest).unwrap_or_default();
        info.screenshots = info.screenshots_dir.as_deref().map(newest).unwrap_or_default();
    }
    if needs.drives {
        info.drives = drives();
    }
    if needs.battery {
        info.battery = crate::ui::battery_now().map(|(percent, plugged)| Battery { percent, plugged });
    }
    info
}

/// The Recycle Bin's items and size, and the most it may hold: each drive's
/// limit (set in its Properties) is kept under BitBucket\Volume in megabytes.
fn bin() -> Option<Bin> {
    let mut q = SHQUERYRBINFO { cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32, ..Default::default() };
    unsafe { SHQueryRecycleBinW(PCWSTR::null(), &mut q).ok()? };
    const VOLUMES: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\BitBucket\\Volume";
    let capacity: u64 = crate::winset::subkeys(HKEY_CURRENT_USER, VOLUMES, KEY_READ)
        .iter()
        .filter_map(|v| crate::winset::reg_dword(HKEY_CURRENT_USER, &format!("{VOLUMES}\\{v}"), "MaxCapacity"))
        .map(|mb| mb as u64 * 1024 * 1024)
        .sum();
    Some(Bin { items: q.i64NumItems.max(0) as u64, bytes: q.i64Size.max(0) as u64, capacity })
}

/// Empties the Recycle Bin for good (no box asking first: the card asked),
/// then reads it again. On a thread of its own.
pub fn empty_bin() {
    std::thread::spawn(|| {
        const SHERB_NOCONFIRMATION: u32 = 0x1;
        const SHERB_NOPROGRESSUI: u32 = 0x2;
        let _ = unsafe { SHEmptyRecycleBinW(None, PCWSTR::null(), SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI) };
        let info = read_now(Needs { bin: true, ..Needs::default() });
        let ptr = Box::into_raw(Box::new(info));
        if !msg::post(msg::PANEL_INFO, 0, ptr as isize) {
            drop(unsafe { Box::from_raw(ptr) });
        }
    });
}

/// Whether a file in Downloads is one to list (not a download still on its
/// way, nor a hidden helper file).
fn listable(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    !(lower.ends_with(".crdownload")
        || lower.ends_with(".part")
        || lower.ends_with(".partial")
        || lower.ends_with(".tmp")
        || lower == "desktop.ini"
        || lower.starts_with('~'))
}

/// The newest few files in `dir` (folders left out), newest first.
fn newest(dir: &Path) -> Vec<RecentFile> {
    let Ok(read) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<RecentFile> = read
        .flatten()
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            if !meta.is_file() {
                return None;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            if !listable(&name) {
                return None;
            }
            Some(RecentFile { name, path: e.path(), modified: meta.modified().ok()?, bytes: meta.len() })
        })
        .collect();
    out.sort_by_key(|f| std::cmp::Reverse(f.modified));
    out.truncate(RECENT_MAX);
    out
}

/// The PC's fixed drives (not USB sticks or network drives), with their
/// free space.
fn drives() -> Vec<Drive> {
    const DRIVE_FIXED: u32 = 3;
    let mask = unsafe { GetLogicalDrives() };
    let mut out = Vec::new();
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let root = format!("{}:\\", (b'A' + i as u8) as char);
        let h = HSTRING::from(root.as_str());
        if unsafe { GetDriveTypeW(&h) } != DRIVE_FIXED {
            continue;
        }
        let (mut free, mut total) = (0u64, 0u64);
        if unsafe { GetDiskFreeSpaceExW(&h, None, Some(&mut total), Some(&mut free)) }.is_err() || total == 0 {
            continue;
        }
        let mut name = [0u16; 261];
        let label = if unsafe { GetVolumeInformationW(&h, Some(&mut name), None, None, None, None) }.is_ok() {
            let n = name.iter().position(|&c| c == 0).unwrap_or(name.len());
            String::from_utf16_lossy(&name[..n])
        } else {
            String::new()
        };
        out.push(Drive { root, label, free, total });
    }
    out
}

/// "3.4 MB", "820 KB", "1.2 GB".
pub fn size(bytes: u64) -> String {
    const K: f64 = 1024.0;
    let b = bytes as f64;
    if b < K {
        format!("{bytes} B")
    } else if b < K * K {
        format!("{:.0} KB", b / K)
    } else if b < K * K * K {
        format!("{:.1} MB", b / (K * K))
    } else if b < K * K * K * K {
        format!("{:.1} GB", b / (K * K * K))
    } else {
        format!("{:.2} TB", b / (K * K * K * K))
    }
}

/// "just now", "5 min ago", "3 h ago", "yesterday", "4 days ago".
pub fn ago(t: SystemTime) -> String {
    let secs = SystemTime::now().duration_since(t).map(|d| d.as_secs()).unwrap_or(0);
    match secs {
        0..60 => "just now".to_string(),
        60..3600 => format!("{} min ago", secs / 60),
        3600..86_400 => format!("{} h ago", secs / 3600),
        86_400..172_800 => "yesterday".to_string(),
        _ => format!("{} days ago", secs / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_read_well() {
        assert_eq!(size(512), "512 B");
        assert_eq!(size(2048), "2 KB");
        assert_eq!(size(3 * 1024 * 1024 + 400 * 1024), "3.4 MB");
        assert_eq!(size(5 * 1024 * 1024 * 1024), "5.0 GB");
    }

    #[test]
    fn half_downloads_are_left_out() {
        assert!(!listable("movie.mkv.crdownload"));
        assert!(!listable("desktop.ini"));
        assert!(!listable("~$report.docx"));
        assert!(listable("report.pdf"));
    }

    #[test]
    fn bin_fill_needs_a_limit() {
        assert_eq!(Bin { items: 3, bytes: 50, capacity: 0 }.fill(), None);
        assert_eq!(Bin { items: 3, bytes: 50, capacity: 100 }.fill(), Some(0.5));
    }

    #[test]
    fn merge_keeps_what_wasnt_read() {
        let mut a = Info { bin: Some(Bin { items: 1, bytes: 2, capacity: 3 }), ..Info::default() };
        a.has.bin = true;
        let b = Info { drives: vec![], has: Needs { drives: true, ..Needs::default() }, ..Info::default() };
        a.merge(b);
        assert!(a.bin.is_some());
        assert!(a.has.bin && a.has.drives);
    }
}
