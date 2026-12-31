//! App icons and names for the dock, loaded off the UI thread through the
//! shell (works for normal .exe apps and Store apps alike).

use std::sync::mpsc::{channel, Sender};

use windows::core::{Interface, Result, HSTRING, PCWSTR};
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS,
    HBITMAP,
};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, FILE_FLAGS_AND_ATTRIBUTES,
};
use windows::Win32::System::Com::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, HICON};

use crate::msg;

pub const ICON_SIZE: u32 = 96;

/// System.Link.TargetParsingPath: the program behind a Start menu entry.
const PKEY_LINK_TARGET: PROPERTYKEY =
    PROPERTYKEY { fmtid: windows::core::GUID::from_u128(0xB9B4B3FC_2B51_4A42_B5D8_324146AFCF25), pid: 2 };
/// System.AppUserModel.PackageInstallPath: a Store app's folder.
const PKEY_PACKAGE_PATH: PROPERTYKEY =
    PROPERTYKEY { fmtid: windows::core::GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3), pid: 15 };
/// System.Tile.SmallLogoPath: its small logo, inside that folder.
const PKEY_SMALL_LOGO: PROPERTYKEY =
    PROPERTYKEY { fmtid: windows::core::GUID::from_u128(0x86D40B4D_9069_443C_819A_2A54090DCCEC), pid: 2 };
/// System.AppUserModel.ID: the app id a Start menu entry or shortcut gives
/// its program, which the program's windows carry too.
const PKEY_APP_ID: PROPERTYKEY =
    PROPERTYKEY { fmtid: windows::core::GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3), pid: 5 };

#[derive(Clone)]
pub struct IconResult {
    pub id: String,
    pub name: String,
    /// Premultiplied BGRA, ICON_SIZE square. Empty if the icon failed.
    pub pixels: Vec<u8>,
    /// A plain icon standing in for one that's taking too long (the real
    /// one may still come): it never replaces an icon already there.
    pub stand_in: bool,
    /// What a Start menu entry or shortcut stands for, so the dock can put
    /// the windows of the program it starts under it (see `dock::PinLink`).
    pub link: crate::dock::PinLink,
}

/// One icon for the dock or Start to load: an app id or a file, or (the
/// watchdog's stand-in for one that got stuck) just a plain icon for it.
#[derive(Clone)]
struct Job {
    id: String,
    stand_in: bool,
}

/// How long one app's icon may take before a plain one stands in for it
/// (a program on a network drive that's asleep, a stuck shell extension).
const ICON_LIMIT: std::time::Duration = std::time::Duration::from_secs(3);

/// Starts the threads that load app icons and names for the dock and Start:
/// send an app id or a path, and an `IconResult` comes back as `msg::ICON`.
/// A few threads share the work, so a slow icon doesn't hold up the rest,
/// and one that hangs is stood in for (see `shellpool`).
pub fn spawn() -> Sender<String> {
    let (tx, rx) = channel::<String>();
    let rx = std::sync::Mutex::new(rx);
    // Cascade's own exe is drawn from its embedded icon: the shell's icon
    // cache keeps showing the old picture after an update swaps the file.
    let own = std::env::current_exe().ok().map(|p| p.to_string_lossy().to_lowercase());
    crate::shellpool::start(crate::shellpool::Spec {
        threads: 3,
        init: Box::new(|| unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            Some(CoCreateInstance::<_, IWICImagingFactory>(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok())
        }),
        next: Box::new(move || {
            let id = rx.lock().ok()?.recv().ok()?;
            Some(Job { id, stand_in: false })
        }),
        run: Box::new(move |wic, job| unsafe {
            let r = if job.stand_in {
                stand_in(wic.as_ref(), &job.id)
            } else {
                load(wic.as_ref(), &job.id, own.as_deref())
            };
            let ptr = Box::into_raw(Box::new(r));
            if !msg::post(msg::ICON, 0, ptr as isize) {
                drop(Box::from_raw(ptr));
            }
        }),
        limit: Box::new(|_| ICON_LIMIT),
        stuck: Box::new(|job| (!job.stand_in).then(|| Job { id: job.id.clone(), stand_in: true })),
    });
    tx
}

/// An app's (or file's) icon and name.
unsafe fn load(wic: Option<&IWICImagingFactory>, id: &str, own: Option<&str>) -> IconResult {
    // One of Cascade's own apps: its name and Windows' icon for it.
    if let Some(aumid) = id.strip_prefix("cascade-app:") {
        let name = crate::appwin::own_app(aumid).map(|a| a.0.to_string()).unwrap_or_default();
        // Drawn at the size wanted, so it fits its slot exactly.
        let pixels = match crate::appicons::pixels(aumid, ICON_SIZE) {
            Some(p) => p,
            None => match (wic, crate::appwin::own_app_icon(aumid, true)) {
                (Some(wic), Some(icon)) => {
                    let r = wic.CreateBitmapFromHICON(icon).and_then(|b| to_pixels(wic, &b)).unwrap_or_default();
                    let _ = DestroyIcon(icon);
                    r
                }
                _ => Vec::new(),
            },
        };
        return IconResult { id: id.to_string(), name, pixels, stand_in: false, link: Default::default() };
    }
    let item: Option<IShellItem> = SHCreateItemFromParsingName(&HSTRING::from(id), None).ok();
    let is_own = own == Some(id.to_lowercase().as_str());
    let pixels = match (&item, wic) {
        (_, Some(wic)) if is_own => own_icon(wic).or_else(|_| load_icon(item.as_ref().ok_or(E_FAIL)?, wic)),
        (Some(item), Some(wic)) => {
            store_icon(item, wic).or_else(|| small_icon(id, item, wic)).map(Ok).unwrap_or_else(|| load_icon(item, wic))
        }
        _ => Ok(Vec::new()),
    }
    .unwrap_or_default();
    let name = display_name(id, item.as_ref());
    let mut link = item.as_ref().map(|i| link_of(i)).unwrap_or_default();
    if link.target.is_none() {
        link.target = program_of_app_id(id);
    }
    if link.target.is_none() {
        link.target = squirrel_launcher(link.app_id.as_deref().unwrap_or(id));
    }
    IconResult { id: id.to_string(), name, pixels, stand_in: false, link }
}

/// The app id and program a Start menu entry or shortcut gives (nothing for
/// a plain program).
unsafe fn link_of(item: &IShellItem) -> crate::dock::PinLink {
    let Ok(item) = item.cast::<IShellItem2>() else { return Default::default() };
    let read = |key: &PROPERTYKEY| -> Option<String> {
        let p = item.GetString(key).ok()?;
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as *const _));
        (!s.is_empty()).then(|| s.to_lowercase())
    };
    crate::dock::PinLink { app_id: read(&PKEY_APP_ID), target: read(&PKEY_LINK_TARGET) }
}

/// The program a Start entry with no app id of its own stands for, from the
/// id Windows makes up for it out of the program's path: Steam's entry is
/// `shell:AppsFolder\{7C5A40EF-...}\Steam\Steam.exe`, the GUID being Program
/// Files (x86). Lowercased, like `link_of`'s.
fn program_of_app_id(id: &str) -> Option<String> {
    let rest = id.get(..17).filter(|p| p.eq_ignore_ascii_case("shell:AppsFolder\\")).map(|_| &id[17..])?;
    if !rest.to_ascii_lowercase().ends_with(".exe") {
        return None;
    }
    if rest.get(1..3) == Some(":\\") {
        return Some(rest.to_lowercase());
    }
    let (guid, path) = rest.strip_prefix('{')?.split_once("}\\")?;
    let guid = windows::core::GUID::try_from(guid).ok()?;
    let folder = unsafe {
        let p = SHGetKnownFolderPath(&guid, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    };
    (!folder.is_empty()).then(|| format!("{folder}\\{path}").to_lowercase())
}

/// The launcher of a Squirrel (Electron) app from the app id it gives its
/// Start entry, for an entry that doesn't say what it starts: Discord's
/// `com.squirrel.Discord.Discord` is `%LOCALAPPDATA%\Discord\Update.exe`,
/// which starts the newest `app-x.y.z\Discord.exe` (see `dock::same_install`),
/// as Slack's `com.squirrel.slack.slack` is Slack's. Lowercased, like
/// `link_of`'s; nothing unless that launcher is there.
fn squirrel_launcher(id: &str) -> Option<String> {
    let id = id.to_lowercase();
    let aumid = id.strip_prefix("shell:appsfolder\\").unwrap_or(&id);
    let (name, _exe) = aumid.strip_prefix("com.squirrel.")?.split_once('.')?;
    if name.is_empty() || name.contains(['\\', '/', ':']) || name.contains("..") {
        return None;
    }
    let local = std::env::var("LOCALAPPDATA").ok()?;
    let launcher = format!("{local}\\{name}\\update.exe");
    std::path::Path::new(&launcher).is_file().then(|| launcher.to_lowercase())
}

/// What shows while an app's real icon is stuck: the plain icon for its
/// kind of file (no disk or shell extension touched), and its file name.
unsafe fn stand_in(wic: Option<&IWICImagingFactory>, id: &str) -> IconResult {
    let file = id.contains(":\\") || id.starts_with("\\\\");
    let pixels = match wic {
        Some(wic) if file => generic_icon(wic, id, false, ICON_SIZE).unwrap_or_default(),
        _ => Vec::new(),
    };
    let name = id.rsplit(['\\', '/']).next().unwrap_or(id).trim_end_matches(".exe").to_string();
    IconResult { id: id.to_string(), name, pixels, stand_in: true, link: Default::default() }
}

/// The plain icon Windows shows for a kind of file (by `name`'s ending) or
/// for a folder, at `px` square, from the system's icon lists. It never
/// touches the file itself, so it's safe to ask for one on a drive that
/// isn't answering: what stands in while a real icon is stuck.
pub(crate) unsafe fn generic_icon(wic: &IWICImagingFactory, name: &str, folder: bool, px: u32) -> Option<Vec<u8>> {
    use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL};
    use windows::Win32::UI::Controls::{IImageList, ILD_TRANSPARENT};
    let mut info = SHFILEINFOW::default();
    let (fake, attrs) = if folder {
        ("folder".to_string(), FILE_ATTRIBUTE_DIRECTORY)
    } else {
        let leaf = name.rsplit(['\\', '/']).next().unwrap_or(name);
        let ext = leaf.rfind('.').filter(|&i| i > 0).map_or("", |i| &leaf[i..]);
        (format!("x{ext}"), FILE_ATTRIBUTE_NORMAL)
    };
    let found = SHGetFileInfoW(
        &HSTRING::from(fake),
        attrs,
        Some(&mut info),
        std::mem::size_of::<SHFILEINFOW>() as u32,
        SHGFI_SYSICONINDEX | SHGFI_USEFILEATTRIBUTES,
    );
    if found == 0 {
        return None;
    }
    // The smallest of the system's lists that's at least as big as wanted.
    let mut best: Option<IImageList> = None;
    for which in [SHIL_SMALL, SHIL_LARGE, SHIL_EXTRALARGE, SHIL_JUMBO] {
        let Ok(list) = SHGetImageList::<IImageList>(which as i32) else { continue };
        let (mut cx, mut cy) = (0, 0);
        let big_enough = list.GetIconSize(&mut cx, &mut cy).is_ok() && cx as u32 >= px;
        best = Some(list);
        if big_enough {
            break;
        }
    }
    let icon = best?.GetIcon(info.iIcon, ILD_TRANSPARENT.0).ok()?;
    let r = wic.CreateBitmapFromHICON(icon).and_then(|b| to_pixels_sized(wic, &b, px)).ok();
    let _ = DestroyIcon(icon);
    r
}

pub(crate) unsafe fn load_icon(item: &IShellItem, wic: &IWICImagingFactory) -> Result<Vec<u8>> {
    let factory: IShellItemImageFactory = item.cast()?;
    let size = SIZE { cx: ICON_SIZE as i32, cy: ICON_SIZE as i32 };
    let hbmp = factory
        .GetImage(size, SIIGBF(SIIGBF_ICONONLY.0 | SIIGBF_BIGGERSIZEOK.0))
        .or_else(|_| factory.GetImage(size, SIIGBF_BIGGERSIZEOK))?;
    let result = from_hbitmap(wic, hbmp).and_then(|bmp| to_pixels(wic, &bmp));
    let _ = DeleteObject(hbmp.into());
    result
}

/// An icon drawn only in small sizes (older apps, like 7-Zip's), scaled up
/// to fill the slot. Asked for big, the shell shows these small inside a
/// frame, which looks like an outline round the app. None for icons that
/// come in big sizes (or whose file can't be read): the shell draws those.
unsafe fn small_icon(id: &str, item: &IShellItem, wic: &IWICImagingFactory) -> Option<Vec<u8>> {
    for (file, index) in icon_locations(id, item) {
        let Some(largest) = largest_icon(&file, index) else { continue };
        if largest >= ICON_SIZE {
            return None;
        }
        let mut icon = HICON::default();
        let file = HSTRING::from(file.as_str());
        let found = SHDefExtractIconW(&file, index, 0, Some(&mut icon as *mut _), None, largest);
        // S_FALSE (nothing extracted) counts as success: check the icon too.
        if found.is_err() || icon.is_invalid() {
            continue;
        }
        let result = wic.CreateBitmapFromHICON(icon).and_then(|bmp| to_pixels(wic, &bmp));
        let _ = DestroyIcon(icon);
        if let Ok(pixels) = result {
            return Some(pixels);
        }
    }
    None
}

/// A Store app's logo straight from its package, without the coloured tile
/// "plate" the shell draws it on when asked for an image (a square round
/// the icon, on many apps). As the taskbar does, the `altform-unplated`
/// asset (made for dark backgrounds) is used when the app has one, at the
/// size nearest the slot; otherwise any of the logo's sizes, which are all
/// see-through. None for anything that isn't a Store app.
unsafe fn store_icon(item: &IShellItem, wic: &IWICImagingFactory) -> Option<Vec<u8>> {
    let item: IShellItem2 = item.cast().ok()?;
    let read = |key: &PROPERTYKEY| -> Option<String> {
        let p = item.GetString(key).ok()?;
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as *const _));
        (!s.is_empty()).then_some(s)
    };
    let root = read(&PKEY_PACKAGE_PATH)?;
    let logo = std::path::Path::new(&root).join(read(&PKEY_SMALL_LOGO)?);
    let file = best_logo(&logo)?;
    let decoder = wic
        .CreateDecoderFromFilename(
            &HSTRING::from(file.as_os_str()),
            None,
            windows::Win32::Foundation::GENERIC_READ,
            WICDecodeMetadataCacheOnDemand,
        )
        .ok()?;
    let frame = decoder.GetFrame(0).ok()?;
    let bmp = wic.CreateBitmapFromSource(&frame, WICBitmapCacheOnLoad).ok()?;
    to_pixels(wic, &bmp).ok()
}

/// The best file for a logo named like `Assets\Square44x44Logo.png`: its
/// variants sit beside it as `Square44x44Logo.targetsize-48_altform-unplated.png`,
/// `….scale-200.png` and so on.
fn best_logo(logo: &std::path::Path) -> Option<std::path::PathBuf> {
    let dir = logo.parent()?;
    let stem = logo.file_stem()?.to_string_lossy().to_lowercase();
    let ext = logo.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let mut best: Option<(u32, std::path::PathBuf)> = None;
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().to_lowercase();
        let Some(rest) = name.strip_prefix(&format!("{stem}.")) else { continue };
        let Some(quals) = rest.strip_suffix(&format!(".{ext}")) else { continue };
        if name.contains("contrast-") || name.contains("lightunplated") {
            continue; // high-contrast and light-taskbar versions
        }
        let size =
            |key: &str| quals.split(['_', '.']).find_map(|q| q.strip_prefix(key)).and_then(|n| n.parse::<u32>().ok());
        // Pixel size: targetsize-N is N px; scale-N is the 44 px logo at N%.
        let px = size("targetsize-").or_else(|| size("scale-").map(|s| 44 * s / 100)).unwrap_or(44);
        // Unplated first, then the size nearest the slot (bigger is better than smaller).
        let unplated = quals.contains("altform-unplated");
        let fit = if px >= ICON_SIZE { px - ICON_SIZE } else { 1000 + ICON_SIZE - px };
        let score = if unplated { fit } else { 10_000 + fit };
        if best.as_ref().is_none_or(|(b, _)| score < *b) {
            best = Some((score, entry.path()));
        }
    }
    best.map(|(_, p)| p).or_else(|| logo.exists().then(|| logo.to_path_buf()))
}

/// Where an item's icon may come from, best first: (file, index as for
/// ExtractIcon). The shell's own answer, then a Start entry's program, then
/// the app id itself when it names a program: an exe path, or a Start entry
/// kept as `{known folder}\path\app.exe` (see `program_of_app_id`), which
/// has no link to read.
unsafe fn icon_locations(id: &str, item: &IShellItem) -> Vec<(String, i32)> {
    let mut out = Vec::new();
    if let Ok(pidl) = SHGetIDListFromObject(item) {
        let mut info = SHFILEINFOW::default();
        let found = SHGetFileInfoW(
            PCWSTR(pidl as *const u16),
            FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut info as *mut _),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICONLOCATION | SHGFI_PIDL,
        );
        CoTaskMemFree(Some(pidl as *const _));
        let name = &info.szDisplayName;
        let file = String::from_utf16_lossy(&name[..name.iter().position(|&c| c == 0).unwrap_or(name.len())]);
        if found != 0 && !file.is_empty() {
            out.push((crate::shellmode::expand_env(&file), info.iIcon));
        }
    }
    if let Ok(item) = item.cast::<IShellItem2>() {
        if let Ok(p) = item.GetString(&PKEY_LINK_TARGET) {
            let s = p.to_string().unwrap_or_default();
            CoTaskMemFree(Some(p.0 as *const _));
            if !s.is_empty() {
                out.push((crate::shellmode::expand_env(&s), 0));
            }
        }
    }
    let file = program_of_app_id(id).unwrap_or_else(|| crate::shellmode::expand_env(id));
    let named = [".exe", ".dll", ".ico"].iter().any(|e| file.to_ascii_lowercase().ends_with(e));
    if named && !out.iter().any(|(f, _)| f.eq_ignore_ascii_case(&file)) {
        out.push((file, 0));
    }
    out
}

/// The largest image (in pixels, 256 for "256 or more") in the icon at
/// `index` in an .exe, .dll or .ico file. `index` counts icons as
/// ExtractIcon does: from 0 in resource order, or minus a resource id.
fn largest_icon(path: &str, index: i32) -> Option<u32> {
    largest_in(path, index).or_else(|| {
        // Windows' own DLLs keep their icons in SystemResources\<name>.mun.
        let name = path.rsplit(['\\', '/']).next()?;
        let windir = std::env::var("WINDIR").ok()?;
        largest_in(&format!(r"{windir}\SystemResources\{name}.mun"), index)
    })
}

fn largest_in(path: &str, index: i32) -> Option<u32> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let mut read = |at: u64, len: usize| -> Option<Vec<u8>> {
        let mut b = vec![0u8; len];
        f.seek(SeekFrom::Start(at)).ok()?;
        f.read_exact(&mut b).ok()?;
        Some(b)
    };
    let u16_at = |b: &[u8], i: usize| Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?));
    let u32_at = |b: &[u8], i: usize| Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?));
    // An icon directory: a count at 4, then entries starting with the width.
    let widest = |dir: &[u8], entry: usize| {
        let count = u16_at(dir, 4)? as usize;
        (0..count).map(|i| dir.get(6 + i * entry).map(|&w| if w == 0 { 256 } else { w as u32 })).max()?
    };
    let head = read(0, 64)?;
    if path.to_ascii_lowercase().ends_with(".ico") {
        let count = u16_at(&head, 4)? as usize;
        return widest(&read(0, 6 + count * 16)?, 16);
    }
    if head.get(..2)? != b"MZ" {
        return None;
    }
    // PE headers: where the resources are, then the section holding them.
    let pe = u32_at(&head, 0x3c)? as u64;
    let nt = read(pe, 24)?;
    if nt.get(..4)? != b"PE\0\0" {
        return None;
    }
    let sections = u16_at(&nt, 6)? as usize;
    let opt_len = u16_at(&nt, 20)? as usize;
    let opt = read(pe + 24, opt_len)?;
    let dirs = match u16_at(&opt, 0)? {
        0x10b => 96,
        0x20b => 112,
        _ => return None,
    };
    let (res_rva, res_len) = (u32_at(&opt, dirs + 16)?, u32_at(&opt, dirs + 20)?);
    if res_rva == 0 || res_len == 0 || res_len > 64 << 20 {
        return None;
    }
    let table = read(pe + 24 + opt_len as u64, sections * 40)?;
    // (file offset, bytes of it stored in the file) for the resources.
    let (file_at, stored) = table.as_chunks::<40>().0.iter().find_map(|s| {
        let s = s.as_slice();
        let (va, size, raw_len, raw) = (u32_at(s, 12)?, u32_at(s, 8)?, u32_at(s, 16)?, u32_at(s, 20)?);
        let into = res_rva.checked_sub(va)?;
        (into < size.max(raw_len)).then(|| ((raw + into) as u64, raw_len.saturating_sub(into)))
    })?;
    // Only the few pieces of the resources needed are read, not the whole
    // section (megabytes in some programs).
    let limit = res_len.min(stored) as usize;
    let mut res = |off: usize, len: usize| -> Option<Vec<u8>> {
        if off.checked_add(len)? > limit {
            return None;
        }
        read(file_at + off as u64, len)
    };
    // A resource directory's entries, named ones first: (name or id, offset).
    let off = {
        let mut entries = |at: usize| -> Option<Vec<(u32, u32)>> {
            let head = res(at, 16)?;
            let n = u16_at(&head, 12)? as usize + u16_at(&head, 14)? as usize;
            let list = res(at + 16, n * 8)?;
            (0..n).map(|i| Some((u32_at(&list, i * 8)?, u32_at(&list, i * 8 + 4)?))).collect()
        };
        const SUBDIR: u32 = 0x8000_0000;
        const RT_GROUP_ICON: u32 = 14;
        let (_, groups) = entries(0)?.into_iter().find(|&(id, off)| id == RT_GROUP_ICON && off & SUBDIR != 0)?;
        let groups = entries((groups & !SUBDIR) as usize)?;
        let (_, mut off) = if index >= 0 {
            *groups.get(index as usize)?
        } else {
            *groups.iter().find(|&&(id, _)| id == index.unsigned_abs())?
        };
        // Down through the group's first language to its data.
        for _ in 0..4 {
            if off & SUBDIR == 0 {
                break;
            }
            off = entries((off & !SUBDIR) as usize)?.first()?.1;
        }
        off
    };
    let entry = res(off as usize, 8)?;
    let (data_rva, data_len) = (u32_at(&entry, 0)?, u32_at(&entry, 4)? as usize);
    let at = data_rva.checked_sub(res_rva)? as usize;
    if data_len > 64 << 10 {
        return None;
    }
    widest(&res(at, data_len)?, 14)
}

/// Cascade's own icon, straight from the exe's resources.
unsafe fn own_icon(wic: &IWICImagingFactory) -> Result<Vec<u8>> {
    let icon = crate::shell::app_icon(ICON_SIZE as i32).ok_or(E_FAIL)?;
    let result = wic.CreateBitmapFromHICON(icon).and_then(|bmp| to_pixels(wic, &bmp));
    let _ = DestroyIcon(icon);
    result
}

/// A bitmap the shell handed over (IShellItemImageFactory::GetImage) as a
/// premultiplied WIC bitmap, whatever kind of alpha it came with.
///
/// The shell isn't consistent: icons come premultiplied, but a thumbnail
/// (a folder's preview above all) can come with straight alpha, its
/// see-through pixels still holding a colour, often white. Taken as
/// premultiplied, those pixels add their colour to whatever is behind them
/// (Direct2D draws a = 0 with a colour as light, not as nothing), which is
/// the white square round a folder. So the bits are read and judged: any
/// pixel brighter than its own alpha can't be premultiplied, so the whole
/// picture is straight and gets premultiplied here; one with no alpha at
/// all (plain RGB) is made opaque.
pub(crate) unsafe fn from_hbitmap(wic: &IWICImagingFactory, hbmp: HBITMAP) -> Result<IWICBitmap> {
    let mut bm = BITMAP::default();
    if GetObjectW(hbmp.into(), std::mem::size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as *mut _)) == 0
        || bm.bmWidth <= 0
        || bm.bmHeight <= 0
    {
        return Err(E_FAIL.into());
    }
    let (w, h) = (bm.bmWidth, bm.bmHeight);
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut px = vec![0u8; w as usize * h as usize * 4];
    let screen = GetDC(None);
    let rows = GetDIBits(screen, hbmp, 0, h as u32, Some(px.as_mut_ptr() as *mut _), &mut info, DIB_RGB_COLORS);
    ReleaseDC(None, screen);
    if rows != h {
        return Err(E_FAIL.into());
    }
    fix_alpha(&mut px);
    wic.CreateBitmapFromMemory(w as u32, h as u32, &GUID_WICPixelFormat32bppPBGRA, w as u32 * 4, &px)
}

/// Makes BGRA pixels of unknown alpha into proper premultiplied ones (see
/// `from_hbitmap`).
pub(crate) fn fix_alpha(px: &mut [u8]) {
    let pixels = px.as_chunks_mut::<4>().0;
    if pixels.iter().all(|p| p[3] == 0) {
        if pixels.iter().any(|p| p[0] | p[1] | p[2] != 0) {
            pixels.iter_mut().for_each(|p| p[3] = 255);
        }
    } else if pixels.iter().any(|p| p[0].max(p[1]).max(p[2]) > p[3]) {
        for p in pixels.iter_mut() {
            let a = p[3] as u32;
            for c in &mut p[..3] {
                *c = ((*c as u32 * a + 127) / 255) as u8;
            }
        }
    }
}

/// Scales a bitmap to ICON_SIZE square, premultiplied BGRA.
pub(crate) unsafe fn to_pixels(wic: &IWICImagingFactory, bmp: &IWICBitmap) -> Result<Vec<u8>> {
    to_pixels_sized(wic, bmp, ICON_SIZE)
}

/// Scales a bitmap to `size` square, premultiplied BGRA (as is, if it's that size already).
pub(crate) unsafe fn to_pixels_sized(wic: &IWICImagingFactory, bmp: &IWICBitmap, size: u32) -> Result<Vec<u8>> {
    // Fant both ways: a cubic grows small icons a little sharper, but rings
    // at their see-through edges, which reads as a faint outline.
    let mode = WICBitmapInterpolationModeFant;
    let scaler = wic.CreateBitmapScaler()?;
    scaler.Initialize(bmp, size, size, mode)?;
    let conv = wic.CreateFormatConverter()?;
    conv.Initialize(
        &scaler,
        &GUID_WICPixelFormat32bppPBGRA,
        WICBitmapDitherTypeNone,
        None,
        0.0,
        WICBitmapPaletteTypeCustom,
    )?;
    let mut px = vec![0u8; (size * size * 4) as usize];
    conv.CopyPixels(std::ptr::null(), size * 4, &mut px)?;
    Ok(px)
}

/// Fits a picture of any shape (a thumbnail) into `size` square without
/// stretching it: scaled to fit, centred, see-through around it, as
/// Explorer draws a wide or tall thumbnail in its square tile. A picture
/// that came back with no alpha at all (a thumbnail provider that hands
/// over plain RGB) is made opaque, or it would draw as nothing.
pub(crate) unsafe fn to_pixels_fit(wic: &IWICImagingFactory, bmp: &IWICBitmap, size: u32) -> Result<Vec<u8>> {
    let (mut w, mut h) = (0u32, 0u32);
    bmp.GetSize(&mut w, &mut h)?;
    if w == 0 || h == 0 || size == 0 {
        return Err(E_FAIL.into());
    }
    let k = size as f32 / w.max(h) as f32;
    let fw = ((w as f32 * k).round() as u32).clamp(1, size);
    let fh = ((h as f32 * k).round() as u32).clamp(1, size);
    let scaler = wic.CreateBitmapScaler()?;
    scaler.Initialize(bmp, fw, fh, WICBitmapInterpolationModeFant)?;
    let conv = wic.CreateFormatConverter()?;
    conv.Initialize(
        &scaler,
        &GUID_WICPixelFormat32bppPBGRA,
        WICBitmapDitherTypeNone,
        None,
        0.0,
        WICBitmapPaletteTypeCustom,
    )?;
    let mut fit = vec![0u8; (fw * fh * 4) as usize];
    conv.CopyPixels(std::ptr::null(), fw * 4, &mut fit)?;
    let no_alpha = fit.as_chunks::<4>().0.iter().all(|p| p[3] == 0);
    if no_alpha && fit.as_chunks::<4>().0.iter().any(|p| p[0] | p[1] | p[2] != 0) {
        fit.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p[3] = 255);
    }
    let (size, fw, fh) = (size as usize, fw as usize, fh as usize);
    let mut px = vec![0u8; size * size * 4];
    let (ox, oy) = ((size - fw) / 2, (size - fh) / 2);
    for y in 0..fh {
        let dst = ((oy + y) * size + ox) * 4;
        px[dst..dst + fw * 4].copy_from_slice(&fit[y * fw * 4..(y + 1) * fw * 4]);
    }
    Ok(px)
}

/// The app's friendly name: an exe's "File description", else the shell's name.
unsafe fn display_name(id: &str, item: Option<&IShellItem>) -> String {
    if id.to_ascii_lowercase().ends_with(".exe") {
        if let Some(d) = file_description(id) {
            return d;
        }
    }
    if let Some(item) = item {
        if let Ok(p) = item.GetDisplayName(SIGDN_NORMALDISPLAY) {
            let s = p.to_string().unwrap_or_default();
            CoTaskMemFree(Some(p.0 as *const _));
            if !s.is_empty() {
                return s.trim_end_matches(".exe").to_string();
            }
        }
    }
    id.rsplit(['\\', '/']).next().unwrap_or(id).trim_end_matches(".exe").to_string()
}

/// An exe's "File description" ("Google Chrome"), if it has one.
pub fn exe_description(path: &str) -> Option<String> {
    unsafe { file_description(path) }
}

unsafe fn file_description(path: &str) -> Option<String> {
    let path = HSTRING::from(path);
    let size = GetFileVersionInfoSizeW(&path, None);
    if size == 0 {
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    GetFileVersionInfoW(&path, None, size, buf.as_mut_ptr() as *mut _).ok()?;
    let mut ptr: *mut std::ffi::c_void = std::ptr::null_mut();
    let mut len = 0u32;
    let query = |q: &str, ptr: &mut *mut std::ffi::c_void, len: &mut u32| {
        VerQueryValueW(buf.as_ptr() as *const _, &HSTRING::from(q), ptr, len).as_bool()
    };
    let mut langs: Vec<String> = Vec::new();
    if query("\\VarFileInfo\\Translation", &mut ptr, &mut len) && len >= 4 {
        let pairs = std::slice::from_raw_parts(ptr as *const u16, len as usize / 2);
        for p in pairs.chunks(2) {
            if let [lang, cp] = p {
                langs.push(format!("{lang:04x}{cp:04x}"));
            }
        }
    }
    langs.extend(["040904b0".to_string(), "040904e4".to_string()]);
    for l in langs {
        if query(&format!("\\StringFileInfo\\{l}\\FileDescription"), &mut ptr, &mut len) && len > 1 {
            let s = PCWSTR(ptr as *const u16).to_string().ok()?;
            let s = s.trim().to_string();
            if !s.is_empty() {
                return Some(s);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{fix_alpha, largest_icon};

    #[test]
    fn straight_alpha_is_premultiplied() {
        // A see-through white pixel and a half-see-through white one, straight alpha.
        let mut px = vec![255, 255, 255, 0, 255, 255, 255, 128];
        fix_alpha(&mut px);
        assert_eq!(px, vec![0, 0, 0, 0, 128, 128, 128, 128]);
    }

    #[test]
    fn premultiplied_is_left_alone() {
        let mut px = vec![0, 0, 0, 0, 100, 60, 20, 128, 255, 255, 255, 255];
        let was = px.clone();
        fix_alpha(&mut px);
        assert_eq!(px, was);
    }

    #[test]
    fn no_alpha_is_opaque() {
        let mut px = vec![10, 20, 30, 0, 0, 0, 0, 0];
        fix_alpha(&mut px);
        assert_eq!(px, vec![10, 20, 30, 255, 0, 0, 0, 255]);
        let mut empty = vec![0u8; 8];
        fix_alpha(&mut empty);
        assert_eq!(empty, vec![0u8; 8]);
    }

    #[test]
    fn reads_icon_sizes_from_a_dll() {
        let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
        // Its icons live in SystemResources\shell32.dll.mun on current Windows.
        assert_eq!(largest_icon(&format!(r"{windir}\System32\shell32.dll"), 0), Some(256));
        assert_eq!(largest_icon(&format!(r"{windir}\System32\shell32.dll"), 100_000), None);
    }
}
