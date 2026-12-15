//! The file manager's reading side (see `files`): what's in a folder (a
//! real one, read straight from the disk; or one of Windows' own, such as
//! This PC or the Recycle Bin, through the shell), its icons and thumbnails,
//! all on threads of their own so the window never waits.

use std::collections::HashMap;
use std::sync::Mutex;

use windows::core::{Interface, HSTRING, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::DeleteObject;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::SystemServices::{SFGAO_FILESYSANCESTOR, SFGAO_FILESYSTEM, SFGAO_FOLDER, SFGAO_HIDDEN};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use windows::Win32::UI::Shell::*;

/// Where a tab is.
#[derive(Clone, Debug, PartialEq)]
pub enum Loc {
    /// Your folders and drives.
    Home,
    /// A folder on disk ("C:\Users\you").
    Path(String),
    /// One of Windows' own folders, by its shell name (::{GUID}, shell:...).
    Shell(String, String),
    /// Search results: (where, what for).
    Search(String, String),
}

impl Loc {
    /// What the tab and title say.
    pub fn title(&self) -> String {
        match self {
            Loc::Home => "Home".into(),
            Loc::Path(p) => {
                let t = p.trim_end_matches('\\');
                let name = t.rsplit('\\').next().unwrap_or(t);
                if name.len() == 2 && name.ends_with(':') {
                    format!("Local Disk ({name})")
                } else {
                    name.to_string()
                }
            }
            Loc::Shell(_, name) => name.clone(),
            Loc::Search(_, q) => format!("Search: {q}"),
        }
    }

    /// What the address box shows.
    pub fn address(&self) -> String {
        match self {
            Loc::Home => "Home".into(),
            Loc::Path(p) => p.clone(),
            Loc::Shell(_, name) => name.clone(),
            Loc::Search(scope, q) => format!("{q} in {scope}"),
        }
    }

    /// The folder on disk, if it is one (for New, Paste, Terminal...).
    pub fn dir(&self) -> Option<String> {
        match self {
            Loc::Path(p) => Some(p.clone()),
            _ => None,
        }
    }

    /// Where a typed address goes ("C:\", "shell:Downloads", "::{GUID}", "Home").
    pub fn parse(text: &str) -> Option<Loc> {
        let t = text.trim().trim_matches('"');
        if t.eq_ignore_ascii_case("home") || t.is_empty() {
            return Some(Loc::Home);
        }
        if t.eq_ignore_ascii_case("this pc") {
            return Some(this_pc());
        }
        if t.eq_ignore_ascii_case("recycle bin") {
            return Some(Loc::Shell("::{645FF040-5081-101B-9F08-00AA002F954E}".into(), "Recycle Bin".into()));
        }
        let expanded = crate::shellmode::expand_env(t);
        if std::path::Path::new(&expanded).is_dir() {
            let mut p = expanded;
            if p.len() == 2 && p.ends_with(':') {
                p.push('\\');
            }
            return Some(Loc::Path(p));
        }
        // shell:Downloads, ::{GUID} and the like: the shell knows where.
        unsafe {
            let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(t), None).ok()?;
            Some(from_item(&item))
        }
    }
}

pub fn this_pc() -> Loc {
    Loc::Shell("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}".into(), "This PC".into())
}

/// Phones, cameras and the like plugged in (MTP devices): what This PC
/// lists that's a device rather than a drive or folder. (name, shell name)
pub fn portable_devices() -> Vec<(String, String)> {
    let mut out = Vec::new();
    unsafe {
        let Ok(pc) = SHCreateItemFromParsingName::<_, _, IShellItem>(
            &HSTRING::from("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"),
            None,
        ) else {
            return out;
        };
        let Ok(list) = pc.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems) else { return out };
        loop {
            let mut batch = [None; 1];
            let mut got = 0u32;
            if list.Next(&mut batch, Some(&mut got)).is_err() || got == 0 {
                break;
            }
            let Some(it) = batch[0].take() else { break };
            let parse = it.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING).map(|p| take(p)).unwrap_or_default();
            // A device's shell name holds its device path (\\?\usb#vid_...).
            if parse.contains("\\\\?\\") {
                let name = it.GetDisplayName(SIGDN_NORMALDISPLAY).map(|p| take(p)).unwrap_or_default();
                out.push((name, parse));
            }
        }
    }
    out
}

/// Where a shell item is: its folder on disk if it has one.
unsafe fn from_item(item: &IShellItem) -> Loc {
    let name = item.GetDisplayName(SIGDN_NORMALDISPLAY).map(|p| take(p)).unwrap_or_default();
    if let Ok(p) = item.GetDisplayName(SIGDN_FILESYSPATH) {
        let p = take(p);
        if std::path::Path::new(&p).is_dir() {
            return Loc::Path(p);
        }
    }
    let parse = item.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING).map(|p| take(p)).unwrap_or_default();
    Loc::Shell(parse, name)
}

unsafe fn take(p: PWSTR) -> String {
    let s = p.to_string().unwrap_or_default();
    CoTaskMemFree(Some(p.0 as *const _));
    s
}

/// One thing in a folder.
#[derive(Clone, Debug, Default)]
pub struct Item {
    pub name: String,
    /// Its path, or its shell name for Windows' own things.
    pub path: String,
    /// It opens in the file manager (a folder, a drive, This PC...).
    pub folder: bool,
    pub size: Option<u64>,
    /// FILETIME, for sorting; and as text.
    pub modified: u64,
    pub date: String,
    pub kind: String,
    pub hidden: bool,
    /// What its icon is cached by (its extension for plain files).
    pub icon_key: String,
    /// A drive: (free, total).
    pub space: Option<(u64, u64)>,
    /// In the Recycle Bin: where it was deleted from, when (FILETIME, and as text).
    pub orig: String,
    pub deleted: u64,
    pub deleted_date: String,
}

/// "19/11/2026 8:03 AM", in Windows' own short formats.
pub fn date_text(ft: u64) -> String {
    use windows::Win32::Globalization::{GetDateFormatEx, GetTimeFormatEx, DATE_SHORTDATE, TIME_NOSECONDS};
    if ft == 0 {
        return String::new();
    }
    unsafe {
        let f = FILETIME { dwLowDateTime: ft as u32, dwHighDateTime: (ft >> 32) as u32 };
        let mut utc = SYSTEMTIME::default();
        let mut local = SYSTEMTIME::default();
        if FileTimeToSystemTime(&f, &mut utc).is_err()
            || SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).is_err()
        {
            return String::new();
        }
        let (mut d, mut t) = ([0u16; 64], [0u16; 64]);
        let nd = GetDateFormatEx(
            windows::core::PCWSTR::null(),
            DATE_SHORTDATE,
            Some(&local),
            windows::core::PCWSTR::null(),
            Some(&mut d),
            windows::core::PCWSTR::null(),
        );
        let nt = GetTimeFormatEx(
            windows::core::PCWSTR::null(),
            TIME_NOSECONDS,
            Some(&local),
            windows::core::PCWSTR::null(),
            Some(&mut t),
        );
        let s = |b: &[u16], n: i32| String::from_utf16_lossy(&b[..(n.max(1) - 1) as usize]);
        format!("{} {}", s(&d, nd), s(&t, nt))
    }
}

/// A drive's name as Explorer shows it: its label and letter, "Windows (C:)"
/// ("Local Disk (D:)" when it has no label). Falls back to the bare letter.
pub fn drive_name(root: &str) -> String {
    let mut info = SHFILEINFOW::default();
    unsafe {
        SHGetFileInfoW(
            &HSTRING::from(root),
            FILE_ATTRIBUTE_NORMAL,
            Some(&mut info),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_DISPLAYNAME,
        );
    }
    let n = info.szDisplayName.iter().position(|&c| c == 0).unwrap_or(0);
    let name = String::from_utf16_lossy(&info.szDisplayName[..n]);
    if name.is_empty() {
        root.trim_end_matches('\\').to_string()
    } else {
        name
    }
}

/// "Text Document" for ".txt": Windows' name for a kind of file (asked once per extension).
fn type_name(ext: &str, dir: bool) -> String {
    static CACHE: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);
    if dir {
        return "File folder".into();
    }
    let key = ext.to_ascii_lowercase();
    if let Some(t) = CACHE.lock().ok().and_then(|c| c.as_ref().and_then(|m| m.get(&key).cloned())) {
        return t;
    }
    let mut info = SHFILEINFOW::default();
    let name = HSTRING::from(format!("x{key}"));
    unsafe {
        SHGetFileInfoW(
            &name,
            FILE_ATTRIBUTE_NORMAL,
            Some(&mut info),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_TYPENAME | SHGFI_USEFILEATTRIBUTES,
        );
    }
    let n = info.szTypeName.iter().position(|&c| c == 0).unwrap_or(0);
    let mut t = String::from_utf16_lossy(&info.szTypeName[..n]);
    if t.is_empty() {
        t = if key.is_empty() { "File".into() } else { format!("{} File", key.trim_start_matches('.').to_uppercase()) };
    }
    if let Ok(mut c) = CACHE.lock() {
        c.get_or_insert_with(HashMap::new).insert(key, t.clone());
    }
    t
}

/// Whether each file ending `ext` draws its own icon, so it can't share one
/// icon with the rest of its kind: programs, shortcuts and icon files, and
/// any kind whose icon handler (a shell extension, like OpenOSV's for .osv)
/// hands each file an icon of its own.
fn own_icon(ext: &str) -> bool {
    matches!(ext, ".exe" | ".lnk" | ".ico" | ".url" | ".cpl" | ".msc" | ".scr" | ".appref-ms" | ".cur" | ".ani")
        || handlers(ext).1
}

/// The icon key every ordinary folder shares, so a folder of fifty
/// folders asks the shell for one icon, not fifty.
const PLAIN_FOLDER: &str = "dir:plain";

/// Whether a folder draws the ordinary yellow folder icon. One that has an
/// icon of its own (a desktop.ini sets one only on a folder that's read-only
/// or a system folder), a link, a cloud folder, or one of the profile's
/// special folders (Downloads, Pictures...) doesn't, so it's asked for alone.
fn plain_folder(attrs: u32, path: &str) -> bool {
    const ODD: u32 = FILE_ATTRIBUTE_READONLY.0
        | FILE_ATTRIBUTE_SYSTEM.0
        | FILE_ATTRIBUTE_REPARSE_POINT.0
        | FILE_ATTRIBUTE_OFFLINE.0
        | 0x0040_0000 // FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS
        | 0x0004_0000; // FILE_ATTRIBUTE_RECALL_ON_OPEN
    if attrs & ODD != 0 {
        return false;
    }
    static SPECIAL: std::sync::OnceLock<std::collections::HashSet<String>> = std::sync::OnceLock::new();
    let special = SPECIAL.get_or_init(|| {
        use windows::Win32::UI::Shell::{
            FOLDERID_Contacts, FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Favorites,
            FOLDERID_Links, FOLDERID_Music, FOLDERID_Pictures, FOLDERID_Profile, FOLDERID_SavedGames,
            FOLDERID_SavedSearches, FOLDERID_Videos, KF_FLAG_DEFAULT,
        };
        let mut set = std::collections::HashSet::new();
        for id in [
            &FOLDERID_Desktop,
            &FOLDERID_Downloads,
            &FOLDERID_Documents,
            &FOLDERID_Pictures,
            &FOLDERID_Music,
            &FOLDERID_Videos,
            &FOLDERID_Contacts,
            &FOLDERID_Favorites,
            &FOLDERID_Links,
            &FOLDERID_SavedGames,
            &FOLDERID_SavedSearches,
            &FOLDERID_Profile,
        ] {
            if let Ok(p) = unsafe { SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None) } {
                set.insert(unsafe { take(p) }.trim_end_matches('\\').to_lowercase());
            }
        }
        set
    });
    let low = path.trim_end_matches('\\').to_lowercase();
    // The profile's own children (3D Objects, OneDrive...) are named in the
    // profile; anything else sits under a folder that's not special.
    !special.contains(&low) && !low.ends_with("\\onedrive") && !low.contains("\\onedrive - ")
}

/// The interface a thumbnail provider registers under (IThumbnailProvider).
const THUMBNAIL_PROVIDER: &str = "{E357FCCD-A995-4576-B01F-234630154E96}";

/// What the shell has registered for files ending `ext`, found the way
/// Explorer finds it (the extension, its program's class, the kind's
/// SystemFileAssociations): (a thumbnail provider, an icon handler). Looked
/// up once for each extension and kept.
fn handlers(ext: &str) -> (bool, bool) {
    static SEEN: std::sync::OnceLock<Mutex<HashMap<String, (bool, bool)>>> = std::sync::OnceLock::new();
    if ext.len() < 2 {
        return (false, false);
    }
    let seen = SEEN.get_or_init(Default::default);
    if let Some(h) = seen.lock().ok().and_then(|s| s.get(ext).copied()) {
        return h;
    }
    let h = (shell_extension(ext, THUMBNAIL_PROVIDER), shell_extension(ext, "IconHandler"));
    if let Ok(mut s) = seen.lock() {
        s.insert(ext.to_string(), h);
    }
    h
}

/// Whether files ending `ext` have a shell extension under `ShellEx\<which>`.
fn shell_extension(ext: &str, which: &str) -> bool {
    let mut buf = [0u16; 128];
    let mut len = buf.len() as u32;
    let found = unsafe {
        AssocQueryStringW(
            ASSOCF_INIT_IGNOREUNKNOWN,
            ASSOCSTR_SHELLEXTENSION,
            &HSTRING::from(ext),
            &HSTRING::from(which),
            Some(PWSTR(buf.as_mut_ptr())),
            &mut len,
        )
    };
    found.is_ok() && len > 1
}

pub fn ext_of(name: &str) -> String {
    match name.rfind('.') {
        Some(i) if i > 0 => name[i..].to_ascii_lowercase(),
        _ => String::new(),
    }
}

/// The name as shown: without its extension when Windows is set to hide them.
fn shown_name(name: &str, hide_ext: bool) -> String {
    if hide_ext {
        if let Some(i) = name.rfind('.') {
            if i > 0 {
                return name[..i].to_string();
            }
        }
    }
    name.to_string()
}

/// A folder on disk, read straight from it (fast even with thousands of files).
fn read_dir(dir: &str, hidden: bool, system: bool, hide_ext: bool) -> Vec<Item> {
    let mut out = Vec::new();
    let pattern = HSTRING::from(format!("{}\\*", dir.trim_end_matches('\\')));
    unsafe {
        let mut fd = WIN32_FIND_DATAW::default();
        let Ok(h) = FindFirstFileExW(
            &pattern,
            FindExInfoBasic,
            &mut fd as *mut _ as *mut _,
            FindExSearchNameMatch,
            None,
            FIND_FIRST_EX_LARGE_FETCH,
        ) else {
            return out;
        };
        loop {
            let n = fd.cFileName.iter().position(|&c| c == 0).unwrap_or(0);
            let name = String::from_utf16_lossy(&fd.cFileName[..n]);
            let attrs = fd.dwFileAttributes;
            let is_hidden = attrs & FILE_ATTRIBUTE_HIDDEN.0 != 0;
            let is_system = attrs & FILE_ATTRIBUTE_SYSTEM.0 != 0;
            let skip = name == "." || name == ".." || (is_hidden && !hidden) || (is_hidden && is_system && !system);
            if !skip {
                let dir_ = attrs & FILE_ATTRIBUTE_DIRECTORY.0 != 0;
                let path = format!("{}\\{name}", dir.trim_end_matches('\\'));
                let ext = if dir_ { String::new() } else { ext_of(&name) };
                let modified =
                    ((fd.ftLastWriteTime.dwHighDateTime as u64) << 32) | fd.ftLastWriteTime.dwLowDateTime as u64;
                let size = ((fd.nFileSizeHigh as u64) << 32) | fd.nFileSizeLow as u64;
                out.push(Item {
                    name: if dir_ { name.clone() } else { shown_name(&name, hide_ext) },
                    icon_key: if dir_ {
                        if plain_folder(attrs, &path) {
                            PLAIN_FOLDER.into()
                        } else {
                            path.clone()
                        }
                    } else if own_icon(&ext) {
                        path.clone()
                    } else {
                        format!("ext:{ext}")
                    },
                    path,
                    folder: dir_,
                    size: (!dir_).then_some(size),
                    modified,
                    date: date_text(modified),
                    kind: type_name(&ext, dir_),
                    hidden: is_hidden,
                    space: None,
                    ..Default::default()
                });
            }
            if FindNextFileW(h, &mut fd).is_err() {
                break;
            }
        }
        let _ = FindClose(h);
    }
    out
}

const PKEY_SIZE: windows::Win32::Foundation::PROPERTYKEY =
    PROPERTYKEY { fmtid: windows::core::GUID::from_u128(0xB725F130_47EF_101A_A5F1_02608C9EEBAC), pid: 12 };
const PKEY_MODIFIED: PROPERTYKEY =
    PROPERTYKEY { fmtid: windows::core::GUID::from_u128(0xB725F130_47EF_101A_A5F1_02608C9EEBAC), pid: 14 };
const PKEY_TYPE: PROPERTYKEY =
    PROPERTYKEY { fmtid: windows::core::GUID::from_u128(0xB725F130_47EF_101A_A5F1_02608C9EEBAC), pid: 4 };

/// The Recycle Bin's own columns: "Original Location" and "Date Deleted".
pub(crate) const PKEY_DELETED_FROM: PROPERTYKEY =
    PROPERTYKEY { fmtid: windows::core::GUID::from_u128(0x9B174B33_40FF_11D2_A27E_00C04FC30871), pid: 2 };
pub(crate) const PKEY_DATE_DELETED: PROPERTYKEY =
    PROPERTYKEY { fmtid: windows::core::GUID::from_u128(0x9B174B33_40FF_11D2_A27E_00C04FC30871), pid: 3 };

/// The Recycle Bin's name to the shell.
pub const BIN_PARSE: &str = "::{645FF040-5081-101B-9F08-00AA002F954E}";

/// One of Windows' own folders (This PC, the Recycle Bin...), through the shell.
unsafe fn read_shell(parse: &str, hide_ext: bool) -> Vec<Item> {
    // The Recycle Bin's items are named the way it keeps them (see below).
    let bin = parse.eq_ignore_ascii_case(BIN_PARSE);
    let mut out = Vec::new();
    let Ok(folder) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(parse), None) else { return out };
    let Ok(list) = folder.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems) else { return out };
    loop {
        let mut batch = [None; 1];
        let mut got = 0u32;
        if list.Next(&mut batch, Some(&mut got)).is_err() || got == 0 {
            break;
        }
        let Some(it) = batch[0].take() else { break };
        let mut name = it.GetDisplayName(SIGDN_NORMALDISPLAY).map(|p| take(p)).unwrap_or_default();
        // The Recycle Bin hands back each item's whole old path as its name
        // ("C:\\Users\\me\\Downloads\\clip.mp4"); Explorer shows just "clip.mp4", with
        // the folder in Original location.
        let mut from = String::new();
        if bin {
            if let Some((dir, last)) = name.trim_end_matches('\\').rsplit_once('\\') {
                from = dir.to_string();
                name = last.to_string();
            }
        }
        let attrs = it
            .GetAttributes(SFGAO_FOLDER | SFGAO_FILESYSTEM | SFGAO_HIDDEN | SFGAO_FILESYSANCESTOR)
            .unwrap_or_default();
        let fs_path = it.GetDisplayName(SIGDN_FILESYSPATH).ok().map(|p| take(p));
        let parse = it.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING).map(|p| take(p)).unwrap_or_default();
        let folder = attrs.0 & SFGAO_FOLDER.0 != 0 && !parse.to_ascii_lowercase().ends_with(".zip");
        let (mut size, mut modified, mut kind) = (None, 0u64, String::new());
        let (mut orig, mut deleted) = (String::new(), 0u64);
        if let Ok(i2) = it.cast::<IShellItem2>() {
            orig = i2.GetString(&PKEY_DELETED_FROM).map(|p| take(p)).unwrap_or_default();
            if let Ok(ft) = i2.GetFileTime(&PKEY_DATE_DELETED) {
                deleted = ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64;
            }
            size = i2.GetUInt64(&PKEY_SIZE).ok();
            if let Ok(ft) = i2.GetFileTime(&PKEY_MODIFIED) {
                modified = ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64;
            }
            kind = i2.GetString(&PKEY_TYPE).map(|p| take(p)).unwrap_or_default();
        }
        if orig.is_empty() {
            orig = from;
        }
        // A drive: its free space.
        let path = fs_path.clone().unwrap_or(parse.clone());
        let space = (path.len() == 3 && path.ends_with(":\\")).then(|| {
            let (mut free, mut total) = (0u64, 0u64);
            let _ = GetDiskFreeSpaceExW(&HSTRING::from(path.as_str()), None, Some(&mut total), Some(&mut free));
            (free, total)
        });
        // A drive says what sort of device it is (SSD, HDD, USB...) where Windows' own kind is only "Local Disk".
        if space.is_some() {
            if let Some(k) = drive_kind(path.as_bytes()[0] as char) {
                kind = k;
            }
        }
        // Recycled files take their kind's icon (shared with the rest of the
        // kind, so a full bin isn't a hundred separate icon requests), and
        // recycled folders the plain one.
        let icon_key = if !bin {
            path.clone()
        } else if folder {
            PLAIN_FOLDER.into()
        } else {
            let ext = ext_of(&name);
            if own_icon(&ext) {
                path.clone()
            } else {
                format!("ext:{ext}")
            }
        };
        if bin && !folder {
            name = shown_name(&name, hide_ext);
        }
        out.push(Item {
            name,
            icon_key,
            path,
            folder,
            size: if folder { None } else { size },
            modified,
            date: date_text(modified),
            kind,
            hidden: attrs.0 & SFGAO_HIDDEN.0 != 0,
            space,
            orig,
            deleted,
            deleted_date: date_text(deleted),
        });
    }
    out
}

/// Drives already asked about (fixed ones only: a stick or disc can change under a letter).
static DRIVE_KINDS: Mutex<Option<HashMap<char, Option<String>>>> = Mutex::new(None);

/// What sort of device drive `letter` is: "NVMe SSD", "SSD", "HDD", "USB drive",
/// "DVD/CD drive", "Network drive"... None when Windows won't say (the caller
/// keeps its own plain label). Needs no admin rights; a fixed drive is asked
/// once and remembered, and this only runs on the folder-reading thread.
fn drive_kind(letter: char) -> Option<String> {
    let letter = letter.to_ascii_uppercase();
    let root = format!("{letter}:\\");
    let ty = unsafe { GetDriveTypeW(&HSTRING::from(root.as_str())) };
    match ty {
        4 => return Some("Network drive".into()),
        5 => return Some("DVD/CD drive".into()),
        6 => return Some("RAM disk".into()),
        2 | 3 => {}
        _ => return None,
    }
    if ty == 3 {
        let cache = DRIVE_KINDS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(Some(hit)) = cache.as_ref().map(|m| m.get(&letter)) {
            return hit.clone();
        }
    }
    let found = probe_drive(letter, ty == 2);
    if ty == 3 {
        let mut cache = DRIVE_KINDS.lock().unwrap_or_else(|e| e.into_inner());
        cache.get_or_insert_with(HashMap::new).insert(letter, found.clone());
    }
    found
}

/// Asks the volume for its bus (NVMe, SATA, USB...) and whether it seeks (a spinning disk).
fn probe_drive(letter: char, removable: bool) -> Option<String> {
    use windows::Win32::System::Ioctl::{
        PropertyStandardQuery, StorageDeviceProperty, StorageDeviceSeekPenaltyProperty, DEVICE_SEEK_PENALTY_DESCRIPTOR,
        IOCTL_STORAGE_QUERY_PROPERTY, STORAGE_DEVICE_DESCRIPTOR, STORAGE_PROPERTY_QUERY,
    };
    use windows::Win32::System::IO::DeviceIoControl;
    unsafe {
        // No access rights asked for: enough to ask the drive about itself, without admin.
        let h = CreateFileW(
            &HSTRING::from(format!("\\\\.\\{letter}:")),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
        .ok()?;
        let ask = |id, out: *mut std::ffi::c_void, len: usize| -> bool {
            let q = STORAGE_PROPERTY_QUERY { PropertyId: id, QueryType: PropertyStandardQuery, ..Default::default() };
            let mut got = 0u32;
            DeviceIoControl(
                h,
                IOCTL_STORAGE_QUERY_PROPERTY,
                Some(&q as *const _ as *const _),
                std::mem::size_of::<STORAGE_PROPERTY_QUERY>() as u32,
                Some(out),
                len as u32,
                Some(&mut got),
                None,
            )
            .is_ok()
        };
        // The descriptor is followed by strings; a roomy, aligned buffer holds it all.
        let mut buf = [0u64; 128];
        let bus = ask(StorageDeviceProperty, buf.as_mut_ptr() as *mut _, std::mem::size_of_val(&buf))
            .then(|| (*(buf.as_ptr() as *const STORAGE_DEVICE_DESCRIPTOR)).BusType.0);
        let mut seek = DEVICE_SEEK_PENALTY_DESCRIPTOR::default();
        let spins = ask(
            StorageDeviceSeekPenaltyProperty,
            &mut seek as *mut _ as *mut _,
            std::mem::size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>(),
        )
        .then_some(seek.IncursSeekPenalty);
        let _ = CloseHandle(h);
        let media = match spins {
            Some(true) => Some("HDD"),
            Some(false) => Some("SSD"),
            None => None,
        };
        Some(
            match (bus, media) {
                (Some(7), Some(m)) if !removable => format!("USB {m}"),
                (Some(7), _) => "USB drive".into(),
                (Some(12 | 13), _) => "SD card".into(),
                (Some(17), _) => "NVMe SSD".into(),
                (Some(14 | 15), _) => "Virtual disk".into(),
                (_, Some("SSD")) if matches!(bus, Some(11)) => "SATA SSD".into(),
                (_, Some(m)) => m.into(),
                (_, None) if removable => "Removable drive".into(),
                _ => return None,
            }
        )
    }
}

/// Home: your folders, then your drives.
unsafe fn read_home() -> Vec<Item> {
    let mut out = Vec::new();
    for id in [
        &FOLDERID_Desktop,
        &FOLDERID_Downloads,
        &FOLDERID_Documents,
        &FOLDERID_Pictures,
        &FOLDERID_Music,
        &FOLDERID_Videos,
    ] {
        if let Ok(p) = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None) {
            let path = take(p);
            let name = path.rsplit('\\').next().unwrap_or(&path).to_string();
            out.push(Item {
                name,
                icon_key: path.clone(),
                path,
                folder: true,
                kind: "Folder".into(),
                ..Default::default()
            });
        }
    }
    out.extend(read_shell("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}", false).into_iter().filter(|i| i.space.is_some()));
    out
}

/// Search results: from the instant index when it's on, or by walking the
/// folder (stopping at 2,000 found or 20 seconds).
fn read_search(scope: &str, query: &str, hide_ext: bool) -> Vec<Item> {
    let to_item = |path: String, dir: bool, size: Option<u64>| {
        let name = path.rsplit('\\').next().unwrap_or(&path).to_string();
        let ext = if dir { String::new() } else { ext_of(&name) };
        let meta = std::fs::metadata(&path).ok();
        let modified = meta
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs() * 10_000_000 + 116_444_736_000_000_000);
        Item {
            name: if dir { name.clone() } else { shown_name(&name, hide_ext) },
            icon_key: if dir || own_icon(&ext) { path.clone() } else { format!("ext:{ext}") },
            kind: path.rsplit_once('\\').map(|(p, _)| p.to_string()).unwrap_or_default(),
            path,
            folder: dir,
            size,
            modified,
            date: date_text(modified),
            ..Default::default()
        }
    };
    if let Some(hits) = crate::fileindex::search(query, scope, 2000) {
        return hits.into_iter().map(|h| to_item(h.path, h.dir, (!h.dir).then_some(h.size))).collect();
    }
    let words: Vec<String> = query.to_lowercase().split_whitespace().map(str::to_string).collect();
    let start = std::time::Instant::now();
    let mut out = Vec::new();
    let mut stack = vec![std::path::PathBuf::from(scope)];
    while let Some(d) = stack.pop() {
        if out.len() >= 2000 || start.elapsed().as_secs() > 20 {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&d) else { continue };
        for e in entries.flatten() {
            use std::os::windows::fs::MetadataExt;
            let Ok(m) = e.metadata() else { continue };
            if m.file_attributes() & (0x2 | 0x400) != 0 {
                continue;
            }
            let name = e.file_name().to_string_lossy().to_lowercase();
            if m.is_dir() {
                stack.push(e.path());
            }
            if words.iter().all(|w| name.contains(w.as_str())) {
                out.push(to_item(
                    e.path().to_string_lossy().into_owned(),
                    m.is_dir(),
                    (!m.is_dir()).then_some(m.len()),
                ));
            }
        }
    }
    out
}

/// Explorer's settings: show hidden files, show protected system files, hide extensions.
pub fn explorer_settings() -> (bool, bool, bool) {
    use windows::Win32::System::Registry::HKEY_CURRENT_USER;
    const ADV: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced";
    let hidden = crate::winset::reg_dword(HKEY_CURRENT_USER, ADV, "Hidden") == Some(1);
    let system = crate::winset::reg_dword(HKEY_CURRENT_USER, ADV, "ShowSuperHidden") == Some(1);
    let hide_ext = crate::winset::reg_dword(HKEY_CURRENT_USER, ADV, "HideFileExt") != Some(0);
    (hidden, system, hide_ext)
}

/// File name extensions as Files has them: 0 as Windows says, 1 shown, 2 hidden.
static EXT_MODE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

pub fn set_ext_mode(mode: u8) {
    EXT_MODE.store(mode, std::sync::atomic::Ordering::Relaxed);
}

/// What's at `loc` (on the calling thread: call it from a worker).
pub fn load(loc: &Loc, show_hidden: bool) -> Vec<Item> {
    let (hidden, system, hide_ext) = explorer_settings();
    let hide_ext = match EXT_MODE.load(std::sync::atomic::Ordering::Relaxed) {
        1 => false,
        2 => true,
        _ => hide_ext,
    };
    let hidden = hidden || show_hidden;
    unsafe {
        match loc {
            Loc::Home => read_home(),
            Loc::Path(p) => read_dir(p, hidden, system && hidden, hide_ext),
            Loc::Shell(parse, _) => read_shell(parse, hide_ext).into_iter().filter(|i| hidden || !i.hidden).collect(),
            Loc::Search(scope, q) => read_search(scope, q, hide_ext),
        }
    }
}

// --------------------------------------------------------------- icons --

/// Icons that have come back: (key, pixels, size, stand-in). A stand-in is a
/// plain icon for one that's taking too long (see `shellpool`): it never
/// replaces a picture already there, and the real one may still come later.
pub type Arrived = std::sync::Arc<Mutex<Vec<(String, Vec<u8>, u32, bool)>>>;

/// One icon or thumbnail asked for.
#[derive(Clone)]
struct Job {
    /// Told apart from any other job, even one for the same key.
    id: u64,
    key: String,
    path: String,
    thumb: bool,
    folder: bool,
    px: u32,
    /// Make the plain stand-in for it, not the real picture.
    stand_in: bool,
    /// Asked again after its place stopped being slow: done even off screen.
    retry: bool,
}

#[derive(Default)]
struct QueueState {
    jobs: Vec<Job>,
    /// The keys the window is showing right now (see `IconQueue::want`).
    wanted: std::collections::HashSet<String>,
    /// Keys taken off the queue because they went off screen, for the
    /// window to ask for again if they come back (`IconQueue::dropped`).
    dropped: Vec<String>,
    /// Places (see `places`) with a job stuck in them, and how many.
    slow: HashMap<String, usize>,
    /// The stuck jobs still waiting on the shell, and the places each
    /// counted as slow.
    stuck: HashMap<u64, Vec<String>>,
    /// Jobs given a stand-in because their place was slow: queued again
    /// once the place answers.
    parked: Vec<Job>,
    closed: bool,
}

type Shared = std::sync::Arc<(Mutex<QueueState>, std::sync::Condvar)>;

fn lock(q: &Shared) -> std::sync::MutexGuard<'_, QueueState> {
    q.0.lock().unwrap_or_else(|e| e.into_inner())
}

/// The icons and thumbnails Files has asked for, worked through by a few
/// threads. What's on screen goes first (the window says which with `want`
/// after each frame), icons ahead of thumbnails, in the order asked: so after
/// a scroll the new rows' icons aren't waiting behind the ones scrolled past,
/// and a slow video thumbnail doesn't hold the plain icons up. What has gone
/// off screen before its turn is dropped, not done. Dropping the queue stops
/// the threads.
pub struct IconQueue {
    shared: Shared,
    out: Arrived,
    hwnd: isize,
    msg: u32,
}

impl IconQueue {
    /// Asks for `path`'s icon (or thumbnail) at `px`, to come back as `key`.
    /// `folder` says it's a folder (for its stand-in, should it get stuck).
    pub fn request(&self, key: String, path: String, thumb: bool, folder: bool, px: u32) {
        // A kind of file's icon another window already has.
        if let Some(pixels) = shared_icon(&key) {
            deliver(&self.out, self.hwnd, self.msg, key, pixels, px, false);
            return;
        }
        let (_, cv) = &*self.shared;
        let mut q = lock(&self.shared);
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        q.jobs.push(Job { id, key, path, thumb, folder, px, stand_in: false, retry: false });
        cv.notify_one();
    }

    /// The keys on screen now, replacing the last lot. Whatever's waiting
    /// that isn't among them is dropped (see `dropped`).
    pub fn want(&self, keys: std::collections::HashSet<String>) {
        let mut q = lock(&self.shared);
        let QueueState { jobs, wanted, dropped, .. } = &mut *q;
        *wanted = keys;
        jobs.retain(|j| {
            let keep = j.retry || wanted.contains(&j.key);
            if !keep {
                dropped.push(j.key.clone());
            }
            keep
        });
    }

    /// The keys dropped from the queue since last asked: they'll never
    /// come, so the window asks again when it next shows them.
    pub fn dropped(&self) -> Vec<String> {
        std::mem::take(&mut lock(&self.shared).dropped)
    }
}

impl Drop for IconQueue {
    fn drop(&mut self) {
        lock(&self.shared).closed = true;
        self.shared.1.notify_all();
    }
}

/// How many threads ask the shell for icons at once.
const ICON_THREADS: usize = 4;

/// How long an icon may take before a plain one stands in for it.
const ICON_LIMIT: std::time::Duration = std::time::Duration::from_millis(2500);

/// How long a thumbnail may take (a big video's takes a while) before the
/// file's icon shows instead.
const THUMB_LIMIT: std::time::Duration = std::time::Duration::from_secs(6);

/// Icons that are the same in every Files window (a kind of file's, the
/// plain folder's), kept for as long as Cascade runs so a new window shows
/// them straight away.
static SHARED_ICONS: Mutex<Option<HashMap<String, Vec<u8>>>> = Mutex::new(None);

fn shareable(key: &str) -> bool {
    key.starts_with("ext:") || key.starts_with(PLAIN_FOLDER)
}

fn shared_icon(key: &str) -> Option<Vec<u8>> {
    if !shareable(key) {
        return None;
    }
    SHARED_ICONS.lock().ok()?.as_ref()?.get(key).cloned()
}

fn keep_shared(key: &str, pixels: &[u8]) {
    if !shareable(key) || pixels.is_empty() {
        return;
    }
    if let Ok(mut c) = SHARED_ICONS.lock() {
        let c = c.get_or_insert_with(HashMap::new);
        if c.len() >= 2000 {
            c.clear();
        }
        c.insert(key.to_string(), pixels.to_vec());
    }
}

/// Hands an icon to the window, with one message for a run of them (the
/// window takes them all at once).
fn deliver(out: &Arrived, hwnd: isize, msg: u32, key: String, pixels: Vec<u8>, px: u32, stand_in: bool) {
    let first = match out.lock() {
        Ok(mut d) => {
            d.push((key, pixels, px, stand_in));
            d.len() == 1
        }
        Err(_) => false,
    };
    if first {
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                Some(HWND(hwnd as *mut _)),
                msg,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

/// The drive or share a path is on: "C:\" or "\\server\share"; empty
/// for one of Windows' own places (::{GUID}...).
fn root_of(path: &str) -> String {
    let b = path.as_bytes();
    if b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic() {
        return format!("{}:\\", (b[0] as char).to_ascii_uppercase());
    }
    if let Some(rest) = path.strip_prefix("\\\\") {
        if !rest.starts_with("?\\") && !rest.starts_with(".\\") {
            let mut parts = rest.splitn(3, '\\');
            let (server, share) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
            return format!("\\\\{server}\\{share}").to_lowercase();
        }
    }
    String::new()
}

/// Whether a drive or share is one that can be slow to answer: a network
/// share, a USB stick or disc, anything that isn't a disk inside the PC.
/// Asked of Windows at most every half minute per drive.
fn far_away(root: &str) -> bool {
    if root.starts_with("\\\\") {
        return true;
    }
    if root.is_empty() {
        return false;
    }
    static SEEN: Mutex<Option<HashMap<String, (std::time::Instant, bool)>>> = Mutex::new(None);
    if let Some((at, far)) = SEEN.lock().ok().and_then(|s| s.as_ref().and_then(|m| m.get(root).copied())) {
        if at.elapsed().as_secs() < 30 {
            return far;
        }
    }
    let kind = unsafe { GetDriveTypeW(&HSTRING::from(root)) };
    // 3 is a fixed disk, 6 a RAM disk; the rest (network, removable, disc,
    // unknown) can stall.
    let far = !matches!(kind, 3 | 6);
    if let Ok(mut s) = SEEN.lock() {
        s.get_or_insert_with(HashMap::new).insert(root.to_string(), (std::time::Instant::now(), far));
    }
    far
}

/// Where a job could get stuck, so that once one job is stuck there the
/// others waiting on the same thing get stand-ins at once rather than each
/// getting stuck in turn: its drive, if that's a network share or a USB
/// stick; otherwise its kind of file (one kind's thumbnail handler or
/// icon handler hanging). Folders on the PC's own disks have none.
fn places(job: &Job) -> Vec<String> {
    let root = root_of(&job.path);
    if far_away(&root) {
        return vec![format!("root:{root}")];
    }
    let ext = ext_of(&job.path);
    if job.folder || ext.len() < 2 {
        return Vec::new();
    }
    vec![format!("{}:{ext}", if job.thumb { "thumb" } else { "icon" })]
}

/// The next job: on screen first, icons before thumbnails, then the order asked.
fn next_job(q: &Shared) -> Option<Job> {
    let (_, cv) = &**q;
    let mut st = lock(q);
    loop {
        if st.closed {
            return None;
        }
        let best = (0..st.jobs.len()).min_by_key(|&i| {
            let j = &st.jobs[i];
            (!st.wanted.contains(&j.key), j.thumb, i)
        });
        if let Some(i) = best {
            return Some(st.jobs.remove(i));
        }
        st = cv.wait(st).unwrap_or_else(|e| e.into_inner());
    }
}

/// What shows while a job's real picture is stuck: for a thumbnail nothing
/// (the window shows the file's icon), for an icon the plain one for its
/// kind of file, which doesn't touch the file.
unsafe fn stand_in(wic: &IWICImagingFactory, job: &Job) -> Vec<u8> {
    if job.thumb {
        return Vec::new();
    }
    crate::icons::generic_icon(wic, &job.path, job.folder, job.px).unwrap_or_default()
}

unsafe fn run_job(q: &Shared, out: &Arrived, hwnd: isize, msg: u32, wic: &IWICImagingFactory, job: &Job) {
    if job.stand_in {
        deliver(out, hwnd, msg, job.key.clone(), stand_in(wic, job), job.px, true);
        return;
    }
    // Its place has a job stuck in it: a stand-in now, the real picture
    // once the place answers.
    let places = places(job);
    let parked = {
        let mut st = lock(q);
        let slow = !st.slow.is_empty() && places.iter().any(|p| st.slow.contains_key(p));
        if slow {
            st.parked.push(job.clone());
        }
        slow
    };
    if parked {
        deliver(out, hwnd, msg, job.key.clone(), stand_in(wic, job), job.px, true);
        return;
    }
    let pixels = image(wic, &job.path, job.thumb, job.px).unwrap_or_default();
    keep_shared(&job.key, &pixels);
    deliver(out, hwnd, msg, job.key.clone(), pixels, job.px, false);
    // It had been stuck: its place answers again, so whatever was parked
    // there is asked for again.
    let (_, cv) = &**q;
    let mut st = lock(q);
    if let Some(places) = st.stuck.remove(&job.id) {
        for p in &places {
            if let Some(n) = st.slow.get_mut(p) {
                *n -= 1;
                if *n == 0 {
                    st.slow.remove(p);
                }
            }
        }
        let parked = std::mem::take(&mut st.parked);
        let (back, still): (Vec<Job>, Vec<Job>) =
            parked.into_iter().partition(|j| !self::places(j).iter().any(|p| st.slow.contains_key(p)));
        st.parked = still;
        if !back.is_empty() {
            st.jobs.extend(back.into_iter().map(|j| Job { retry: true, ..j }));
            cv.notify_all();
        }
    }
}

/// A job has run past its limit (called on the watchdog's thread): its
/// place counts as slow until it's done, and a stand-in is made for it.
fn stuck_job(q: &Shared, job: &Job) -> Option<Job> {
    if job.stand_in {
        return None;
    }
    let places = places(job);
    let mut st = lock(q);
    for p in &places {
        *st.slow.entry(p.clone()).or_default() += 1;
    }
    st.stuck.insert(job.id, places);
    Some(Job { stand_in: true, ..job.clone() })
}

/// Starts the threads that fetch icons and thumbnails: ask through the
/// queue, collect (key, premultiplied BGRA `size` square, size, stand-in)
/// from `Arrived`; `hwnd` is sent `msg` when some have come. The shell is
/// asked for the size wanted, so it draws (or picks) the icon at that size
/// and nothing is shrunk afterwards. A job that hangs gets a stand-in after
/// a few seconds and doesn't hold the others up (see `shellpool`).
pub fn icon_worker(hwnd: HWND, msg: u32) -> (IconQueue, Arrived) {
    let shared: Shared = std::sync::Arc::new((Mutex::new(QueueState::default()), std::sync::Condvar::new()));
    let done: Arrived = std::sync::Arc::new(Mutex::new(Vec::new()));
    let hwnd = hwnd.0 as isize;
    let (for_next, for_run, for_stuck, out) = (shared.clone(), shared.clone(), shared.clone(), done.clone());
    crate::shellpool::start(crate::shellpool::Spec {
        threads: ICON_THREADS,
        init: Box::new(|| unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            CoCreateInstance::<_, IWICImagingFactory>(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()
        }),
        next: Box::new(move || next_job(&for_next)),
        run: Box::new(move |wic, job| unsafe { run_job(&for_run, &out, hwnd, msg, wic, job) }),
        limit: Box::new(|job| if job.thumb { THUMB_LIMIT } else { ICON_LIMIT }),
        stuck: Box::new(move |job| stuck_job(&for_stuck, job)),
    });
    (IconQueue { shared, out: done.clone(), hwnd, msg }, done)
}

unsafe fn image(wic: &IWICImagingFactory, path: &str, thumb: bool, px: u32) -> Option<Vec<u8>> {
    let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path), None).ok()?;
    let factory: IShellItemImageFactory = item.cast().ok()?;
    let size = SIZE { cx: px as i32, cy: px as i32 };
    // A thumbnail may come back bigger; an icon asked for at its own size
    // comes at exactly that (the shell picks its nearest drawing of it).
    // A folder only ever gets a real preview: when the shell has none it
    // would hand back its icon on an opaque white square, so fail instead
    // and let the caller show the plain transparent folder icon.
    let is_dir = thumb && std::fs::metadata(path).map(|m| m.is_dir()).unwrap_or(false);
    let hbmp = if is_dir {
        factory.GetImage(size, SIIGBF(SIIGBF_THUMBNAILONLY.0 | SIIGBF_BIGGERSIZEOK.0)).ok()?
    } else {
        let flags = if thumb { SIIGBF_BIGGERSIZEOK } else { SIIGBF_ICONONLY };
        factory.GetImage(size, flags).or_else(|_| factory.GetImage(size, SIIGBF_BIGGERSIZEOK)).ok()?
    };
    // Read as the shell really drew it: a folder preview's see-through
    // corners can come with straight alpha and a white colour in them.
    let r = crate::icons::from_hbitmap(wic, hbmp).ok().and_then(|b| {
        if thumb {
            crate::icons::to_pixels_fit(wic, &b, px).ok()
        } else {
            crate::icons::to_pixels_sized(wic, &b, px).ok()
        }
    });
    let _ = DeleteObject(hbmp.into());
    // A real folder preview has a shape with see-through corners; a solid
    // opaque box (the shell's no-alpha fallback, however it was letterboxed
    // into the square) is not a preview.
    if is_dir {
        if let Some(px) = &r {
            let size = px.len() / 4;
            let side = (size as f64).sqrt() as usize;
            let (mut x0, mut y0, mut x1, mut y1) = (side, side, 0, 0);
            for (i, p) in px.as_chunks::<4>().0.iter().enumerate() {
                if p[3] != 0 {
                    let (x, y) = (i % side, i / side);
                    x0 = x0.min(x);
                    y0 = y0.min(y);
                    x1 = x1.max(x);
                    y1 = y1.max(y);
                }
            }
            if x1 < x0 {
                return None;
            }
            let area = (x1 - x0 + 1) * (y1 - y0 + 1);
            let opaque = px.as_chunks::<4>().0.iter().filter(|p| p[3] == 255).count();
            if opaque * 100 >= area * 96 {
                return None;
            }
        }
    }
    r
}

/// Whether a file gets a thumbnail rather than its icon in the big views:
/// pictures, videos and PDFs, and any kind something has registered a
/// thumbnail provider for (as Explorer would draw it), like OpenOSV's
/// covers for .osv clips.
pub fn has_thumbnail(name: &str) -> bool {
    let ext = ext_of(name);
    matches!(
        ext.as_str(),
        ".jpg"
            | ".jpeg"
            | ".png"
            | ".gif"
            | ".bmp"
            | ".webp"
            | ".heic"
            | ".tif"
            | ".tiff"
            | ".mp4"
            | ".mkv"
            | ".mov"
            | ".avi"
            | ".webm"
            | ".pdf"
    ) || handlers(&ext).0
}

/// A file's thumbnail on its own (not through the icon threads): `px` square,
/// premultiplied BGRA, the picture fitted inside. For one-off callers (the
/// Clips app's gallery); call on a thread that has COM.
pub fn thumbnail(path: &str, px: u32) -> Option<Vec<u8>> {
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        image(&wic, path, true, px)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roots_are_the_drive_or_the_share() {
        assert_eq!(root_of(r"c:\Users\you\a.txt"), r"C:\");
        assert_eq!(root_of(r"\\NAS\Media\Films\a.mkv"), r"\\nas\media");
        assert_eq!(root_of(r"\\nas\media"), r"\\nas\media");
        assert_eq!(root_of("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"), "");
        assert_eq!(root_of(r"\\?\C:\a"), "");
    }

    #[test]
    fn stuck_places_are_the_share_or_the_kind() {
        let job = |path: &str, thumb: bool, folder: bool| Job {
            id: 0,
            key: String::new(),
            path: path.into(),
            thumb,
            folder,
            px: 16,
            stand_in: false,
            retry: false,
        };
        assert_eq!(places(&job(r"\\nas\media\a.mkv", true, false)), vec![r"root:\\nas\media".to_string()]);
        // Folders on the PC's own disk have none: one stuck folder preview
        // mustn't stop every other's.
        assert!(places(&job(r"\\?\x\folder", true, true)).is_empty());
        assert!(places(&job("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}", false, true)).is_empty());
    }
}

