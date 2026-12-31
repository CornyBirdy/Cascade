//! Desktop icons in shell mode: what Explorer's desktop shows (your Desktop
//! folder and the public one, and the icons Windows is set to show there,
//! like This PC and the Recycle Bin; not the rest of the desktop's
//! namespace, which only File Explorer's sidebar shows). They start in
//! columns from the top left of the main screen, sorted as `desktop_sort`
//! says, and stay where you drag them, on any screen (see `deskgrid`; kept in
//! `desktop_icons.json`), unless Auto arrange icons is on.
//! Double-click one to open it; right-click it for its own menu, the one
//! Explorer shows (open with, cut, copy, delete, properties and whatever
//! programs add); drop files on the desktop to put them there. The
//! desktop's own menu is `shellmode::desktop_menu`.
//!
//! The icons sit in a see-through window just above the desktop (below
//! every app), so a wallpaper app's picture shows behind them.
//!
//! As in Explorer: drag a rubber band over the wallpaper to select icons,
//! Ctrl+click and Shift+click to add, and the keys: Enter, Delete (Shift for
//! good), F2 to rename, Ctrl+A, Ctrl+C, Ctrl+X, Ctrl+V, the arrows, F5 and
//! the menu key. Not (yet) as in Explorer: icons can't be dragged out onto
//! apps or into the folders beside them.

use std::cell::RefCell;
use std::path::PathBuf;
use std::time::Instant;

use windows::core::{implement, Interface, Ref, Result, HSTRING, PCSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::Graphics::Imaging::{CLSID_WICImagingFactory, IWICImagingFactory};
use windows::Win32::System::Com::*;
use windows::Win32::System::Ole::*;
use windows::Win32::System::Registry::HKEY_CURRENT_USER;
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::deskgrid::{self, Area, Spots, Want, CELL_H, CELL_W, MARGIN};
use crate::gfx::{Color, Gfx, Layer};
use crate::{config, msg};

const ICON: f32 = 44.0;
const ADVANCED: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced";

/// An icon on the desktop.
pub struct Item {
    /// How the shell names it (a path, or ::{GUID} for This PC and the like).
    pub path: String,
    pub name: String,
    /// Premultiplied BGRA, `icons::ICON_SIZE` square (empty if none).
    pixels: Vec<u8>,
}

/// The icons Windows lets you put on the desktop (Settings, Personalisation,
/// Themes, Desktop icon settings), and whether each shows when it was never
/// set: only the Recycle Bin does.
pub const WINDOWS_ICONS: [(&str, &str, bool); 5] = [
    ("{20D04FE0-3AEA-1069-A2D8-08002B30309D}", "This PC", false),
    ("{59031a47-3f72-44a7-89c5-5595fe6b30ee}", "User's files", false),
    ("{F02C1A0D-BE21-4350-88B0-7367FC96EF3C}", "Network", false),
    ("{645FF040-5081-101B-9F08-00AA002F954E}", "Recycle Bin", true),
    ("{5399E694-6CE5-4D6C-8FCE-1D8870FDCBA0}", "Control Panel", false),
];
const HIDE_ICONS: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\HideDesktopIcons";

/// Whether Windows' icon `guid` ("{...}") shows on the desktop, as Explorer
/// decides it: its HideDesktopIcons value, or (never set) only the Recycle Bin.
/// Anything else from the desktop's namespace (Libraries, Linux, a phone,
/// Home, Gallery) shows only when that value says 0, as in Explorer, where
/// they're only in the navigation pane.
pub fn windows_icon_shown(guid: &str) -> bool {
    let key = format!("{HIDE_ICONS}\\NewStartPanel");
    match crate::winset::reg_dword(HKEY_CURRENT_USER, &key, guid) {
        Some(v) => v == 0,
        None => WINDOWS_ICONS.iter().any(|(g, _, on)| g.eq_ignore_ascii_case(guid) && *on),
    }
}

pub fn set_windows_icon_shown(guid: &str, on: bool) {
    for start in ["NewStartPanel", "ClassicStartMenu"] {
        let key = format!("{HIDE_ICONS}\\{start}");
        crate::winset::set_reg_dword(HKEY_CURRENT_USER, &key, guid, (!on) as u32);
    }
    msg::post(msg::DESK_ICONS, 0, 0);
}

/// The `{GUID}` in a namespace item's path ("::{GUID}"), if it is one.
fn regitem(path: &str) -> Option<&str> {
    let g = path.strip_prefix("::")?;
    (g.starts_with('{') && g.ends_with('}') && !g.contains('\\')).then_some(g)
}

/// How the desktop is sorted (`desktop_sort`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Sort {
    Name,
    Size,
    Type,
    Date,
}

impl Sort {
    pub const ALL: [(Sort, &'static str, &'static str); 4] = [
        (Sort::Name, "name", "Name"),
        (Sort::Size, "size", "Size"),
        (Sort::Type, "type", "Item type"),
        (Sort::Date, "date", "Date modified"),
    ];

    pub fn current() -> Sort {
        let v = config::Config::load().desktop_sort;
        Sort::ALL.iter().find(|(_, k, _)| *k == v).map_or(Sort::Name, |(s, _, _)| *s)
    }

    pub fn set(self) {
        if let Some((_, k, _)) = Sort::ALL.iter().find(|(s, _, _)| *s == self) {
            config::Config::set("desktop_sort", k);
        }
        // Sorting puts them all back in columns, wherever they'd been dragged.
        RESORT.store(true, std::sync::atomic::Ordering::Relaxed);
        msg::post(msg::DESK_ICONS, 0, 0);
    }
}

/// Asked to sort the icons: the next read of the desktop forgets their places.
static RESORT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Turns Auto arrange icons or Align icons to grid (its config key) on or off.
pub fn set_arrange(key: &str, on: bool) {
    config::Config::set(key, if on { "true" } else { "false" });
    msg::post(msg::DESK_ICONS, 0, 0);
}

/// Whether Windows is set to show desktop icons.
pub fn shown() -> bool {
    crate::winset::reg_dword(HKEY_CURRENT_USER, ADVANCED, "HideIcons") != Some(1)
}

pub fn set_shown(on: bool) {
    crate::winset::set_reg_dword(HKEY_CURRENT_USER, ADVANCED, "HideIcons", (!on) as u32);
    msg::post(msg::DESK_ICONS, 0, 0);
}

/// The folders the desktop shows: yours and the public one (wherever
/// they've been moved to, OneDrive included).
fn desktop_dirs() -> Vec<PathBuf> {
    [known_folder(&FOLDERID_Desktop), known_folder(&FOLDERID_PublicDesktop)]
        .into_iter()
        .flatten()
        .filter(|p| p.is_dir())
        .collect()
}

fn known_folder(id: &windows::core::GUID) -> Option<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(PathBuf::from)
    }
}

/// The user's own Desktop folder (where new folders and dropped files go).
pub fn user_desktop() -> Option<PathBuf> {
    known_folder(&FOLDERID_Desktop)
}

fn same_dir(a: &std::path::Path, b: &std::path::Path) -> bool {
    a.to_string_lossy().trim_end_matches('\\').eq_ignore_ascii_case(b.to_string_lossy().trim_end_matches('\\'))
}

unsafe fn take(p: PWSTR) -> String {
    let s = p.to_string().unwrap_or_default();
    CoTaskMemFree(Some(p.0 as *const _));
    s
}

/// What a read of the desktop found.
pub struct Loaded {
    items: Vec<Item>,
    /// It was read to sort it: the icons go back in columns.
    resort: bool,
}

/// Reads what the desktop shows, on a thread of its own; posts `msg::DESK_ITEMS`.
pub fn spawn_load() {
    std::thread::spawn(|| unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        // (Before the sort order's read, so a sort asked for meanwhile gets a read of its own.)
        let resort = RESORT.swap(false, std::sync::atomic::Ordering::Relaxed);
        let items = load();
        let ptr = Box::into_raw(Box::new(Loaded { items, resort }));
        if !msg::post(msg::DESK_ITEMS, 0, ptr as isize) {
            drop(Box::from_raw(ptr));
        }
    });
}

/// Explorer's own choices for files: show hidden ones, and Windows' protected ones (desktop.ini).
fn show_hidden() -> (bool, bool) {
    let hidden = crate::winset::reg_dword(HKEY_CURRENT_USER, ADVANCED, "Hidden") == Some(1);
    let system = crate::winset::reg_dword(HKEY_CURRENT_USER, ADVANCED, "ShowSuperHidden") == Some(1);
    (hidden, hidden && system)
}

/// The sort key for `sort`: (text, number); the number is a size or (newest
/// first) a date.
fn sort_key(sort: Sort, rank: u8, path: &str, meta: Option<&std::fs::Metadata>) -> (String, u64) {
    match sort {
        Sort::Name => (String::new(), 0),
        Sort::Size => (String::new(), meta.map_or(0, |m| if m.is_dir() { 0 } else { m.len() })),
        Sort::Type => {
            let ext = std::path::Path::new(path).extension().map(|e| e.to_string_lossy().to_lowercase());
            (if rank == 2 { ext.unwrap_or_default() } else { String::new() }, 0)
        }
        Sort::Date => {
            let t = meta.and_then(|m| m.modified().ok());
            let secs = t.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
            (String::new(), u64::MAX - secs)
        }
    }
}

/// What the desktop shows, kept in step with the Desktop folders: Windows'
/// icons that are turned on (from the desktop's namespace), then exactly
/// what's in your Desktop folder and the public one, read from the disk
/// (hidden files as Explorer is set to show them).
unsafe fn load() -> Vec<Item> {
    let profile = known_folder(&FOLDERID_Profile);
    let sort = Sort::current();
    // (rank, sort key, number, item).
    let mut out: Vec<(u8, String, u64, Item)> = Vec::new();
    let wic: Option<IWICImagingFactory> = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok();
    let icon = |item: &IShellItem| wic.as_ref().and_then(|w| crate::icons::load_icon(item, w).ok()).unwrap_or_default();

    // Windows' icons: This PC, the Recycle Bin, your user folder...
    if let Ok(desktop) = SHGetDesktopFolder() {
        let mut list: Option<IEnumIDList> = None;
        let flags = (SHCONTF_FOLDERS.0 | SHCONTF_NONFOLDERS.0) as u32;
        if desktop.EnumObjects(HWND::default(), flags, &mut list).is_ok() {
            while let Some(list) = list.as_ref() {
                let mut pidl = [std::ptr::null_mut(); 1];
                let mut got = 0u32;
                if list.Next(&mut pidl, Some(&mut got)).is_err() || got == 0 {
                    break;
                }
                let item: Result<IShellItem> = SHCreateItemFromIDList(pidl[0]);
                CoTaskMemFree(Some(pidl[0] as *const _));
                let Ok(item) = item else { continue };
                let (Ok(name), Ok(path)) =
                    (item.GetDisplayName(SIGDN_NORMALDISPLAY), item.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING))
                else {
                    continue;
                };
                let (name, path) = (take(name), take(path));
                let wanted = match regitem(&path) {
                    Some(guid) => windows_icon_shown(guid),
                    // Your user folder can come as its path rather than its GUID.
                    None => {
                        profile.as_deref().is_some_and(|p| same_dir(p, std::path::Path::new(&path)))
                            && windows_icon_shown(WINDOWS_ICONS[1].0)
                    }
                };
                if wanted {
                    let pixels = icon(&item);
                    out.push((0, String::new(), 0, Item { path, name, pixels }));
                }
            }
        }
    }

    // The Desktop folders, as they are on the disk.
    let (hidden, system) = show_hidden();
    for dir in desktop_dirs() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            use std::os::windows::fs::MetadataExt;
            let Ok(meta) = e.metadata() else { continue };
            let attrs = meta.file_attributes();
            const HIDDEN: u32 = 0x2;
            const SYSTEM: u32 = 0x4;
            if attrs & HIDDEN != 0 && !(hidden && (attrs & SYSTEM == 0 || system)) {
                continue;
            }
            let path = e.path().to_string_lossy().into_owned();
            let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(path.as_str()), None) else {
                continue;
            };
            // The shell's name: no extension when Windows hides them, a shortcut without ".lnk".
            let name = item
                .GetDisplayName(SIGDN_NORMALDISPLAY)
                .map(|n| take(n))
                .unwrap_or_else(|_| e.file_name().to_string_lossy().into_owned());
            let rank = if meta.is_dir() { 1 } else { 2 };
            let (key, num) = sort_key(sort, rank, &path, Some(&meta));
            let pixels = icon(&item);
            out.push((rank, key, num, Item { path, name, pixels }));
        }
    }
    // Windows' icons first, then folders, then files; within each, by the sort and then the name.
    out.sort_by_key(|(rank, key, num, item)| (*rank, key.clone(), *num, item.name.to_lowercase()));
    out.into_iter().map(|(_, _, _, i)| i).collect()
}

/// Watches the desktop folders, and says when something in them changed.
pub fn watch() {
    use windows::Win32::Storage::FileSystem::*;
    use windows::Win32::System::Threading::{WaitForMultipleObjects, INFINITE};
    crate::named("desktop watcher", || unsafe {
        // Names, and what sorting and hiding go by: attributes, size, date.
        let filter = FILE_NOTIFY_CHANGE_FILE_NAME
            | FILE_NOTIFY_CHANGE_DIR_NAME
            | FILE_NOTIFY_CHANGE_ATTRIBUTES
            | FILE_NOTIFY_CHANGE_SIZE
            | FILE_NOTIFY_CHANGE_LAST_WRITE;
        let handles: Vec<HANDLE> = desktop_dirs()
            .iter()
            .filter_map(|d| FindFirstChangeNotificationW(&HSTRING::from(d.as_os_str()), false, filter).ok())
            .collect();
        if handles.is_empty() {
            return;
        }
        loop {
            let r = WaitForMultipleObjects(&handles, false, INFINITE);
            let i = r.0 as usize;
            if i >= handles.len() {
                return;
            }
            // Changes come in bursts (a copy of many files): wait for the end of it.
            std::thread::sleep(std::time::Duration::from_millis(600));
            for h in &handles {
                let _ = FindNextChangeNotification(*h);
            }
            msg::post(msg::DESK_ICONS, 0, 0);
        }
    });
}

/// The whole desktop, every screen (virtual-screen pixels).
fn virtual_screen() -> RECT {
    unsafe {
        let (x, y) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
        let (w, h) = (GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN));
        RECT { left: x, top: y, right: x + w.max(1), bottom: y + h.max(1) }
    }
}

/// The icons' window. As Explorer's icon view, it covers the whole desktop
/// (every screen) just above the wallpaper: it takes the desktop's clicks
/// and keys, sets the pointer (a wallpaper app's window under it never
/// does), and draws the icons.
pub struct DeskIcons {
    pub hwnd: HWND,
    layer: Layer,
    items: Vec<Item>,
    bitmaps: Vec<Option<ID2D1Bitmap>>,
    generation: u32,
    /// Selected, one flag per item.
    sel: Vec<bool>,
    /// Where Shift+click and the arrow keys go from.
    anchor: Option<usize>,
    hovered: Option<usize>,
    tracking: bool,
    last_click: Option<(usize, Instant)>,
    /// A rubber band being dragged: where it started and where the pointer
    /// is (window pixels), and what was selected before it (Ctrl adds).
    band: Option<(POINT, POINT, Vec<bool>)>,
    /// The main screen's free area.
    area: RECT,
    /// Every screen's, the main one first (logical, in the window).
    areas: Vec<Area>,
    /// Where each item is (logical, in the window): its cell's corner.
    at: Vec<deskgrid::Pt>,
    /// The places the icons keep, by path.
    spots: Spots,
    /// Auto arrange icons, and Align icons to grid.
    auto: bool,
    align: bool,
    /// The selected icons being dragged (or about to be: a press on one).
    drag: Option<Drag>,
    /// The whole desktop: where the window is.
    screen: RECT,
    k: f32,
    pub dirty: bool,
    /// What the last frame showed, so the next one redraws only what changed
    /// (a rubber band's edges, the icons whose selection changed) instead of
    /// every screen's worth of pixels.
    drawn: Option<Drawn>,
}

/// A press on an icon, that moves the selected ones once the pointer has gone
/// far enough: where it started and where it is (window pixels).
struct Drag {
    from: POINT,
    now: POINT,
    moving: bool,
}

struct Drawn {
    sel: Vec<bool>,
    hovered: Option<usize>,
    band: Option<RECT>,
    ghosts: Option<RECT>,
    icons: bool,
}

/// What a click on the desktop asks for, done by the app outside its handler.
pub enum Ask {
    /// The shell menu for these items.
    ItemMenu(Vec<String>),
    /// The desktop's own menu (New folder, Show desktop icons, wallpaper).
    DesktopMenu,
}

impl DeskIcons {
    pub fn new(hwnd: HWND) -> Self {
        ICONS.store(hwnd.0 as isize, std::sync::atomic::Ordering::Relaxed);
        let cfg = config::Config::load();
        Self {
            hwnd,
            areas: Vec::new(),
            at: Vec::new(),
            spots: read_spots(),
            auto: cfg.desktop_auto_arrange,
            align: cfg.desktop_align_grid,
            drag: None,
            layer: Layer::default(),
            items: Vec::new(),
            bitmaps: Vec::new(),
            generation: 0,
            sel: Vec::new(),
            anchor: None,
            hovered: None,
            tracking: false,
            last_click: None,
            band: None,
            area: RECT::default(),
            screen: RECT::default(),
            k: 1.0,
            dirty: true,
            drawn: None,
        }
    }

    /// Hidden from outside (with every other window, by a program clearing the
    /// screen): shown again, still under every app.
    pub fn keep_shown(&self) {
        unsafe {
            if self.drawn.is_some() && !IsWindowVisible(self.hwnd).as_bool() {
                config::log("desktop: the icons were hidden from outside; showing them again");
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                ensure_low(self.hwnd);
            }
        }
    }

    pub fn set_items(&mut self, loaded: Loaded) {
        let keep: Vec<String> = self.selected_paths();
        let old = std::mem::replace(&mut self.items, loaded.items);
        if self.items.len() != old.len() || self.items.iter().zip(&old).any(|(a, b)| a.path != b.path) {
            self.drag = None;
        }
        self.arrange(&old, loaded.resort);
        self.bitmaps = (0..self.items.len()).map(|_| None).collect();
        self.sel = self.items.iter().map(|i| keep.contains(&i.path)).collect();
        self.anchor = self.anchor.filter(|&a| a < self.items.len());
        self.hovered = None;
        self.dirty = true;
        self.drawn = None;
        // Something just made from the menu (New folder...): selected, with its name ready to type, as in Explorer.
        let made = MADE.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some((path, when)) = made {
            let at = self.items.iter().position(|i| same_dir(std::path::Path::new(&i.path), &path));
            match at {
                Some(i) => {
                    self.select_only(Some(i));
                    self.rename(i);
                }
                // Not read yet: wait for the next read, for a while.
                None if when.elapsed().as_secs() < 5 => {
                    *MADE.lock().unwrap_or_else(|e| e.into_inner()) = Some((path, when));
                }
                None => {}
            }
        }
    }

    pub fn place(&mut self, area: RECT, k: f32) {
        let screen = virtual_screen();
        if area != self.area || k != self.k || screen != self.screen {
            self.area = area;
            self.screen = screen;
            self.k = k;
            self.dirty = true;
            self.drawn = None;
        }
        let areas = areas(area, screen, k);
        if areas != self.areas {
            self.areas = areas;
            self.drag = None;
            self.dirty = true;
            self.drawn = None;
            self.lay_out(&[]);
        }
    }

    /// Finds everything's place after a read of the desktop (`old`: what it showed before).
    fn arrange(&mut self, old: &[Item], resort: bool) {
        let cfg = config::Config::load();
        // Just put on the grid: that's where they are from now on.
        let snapped = cfg.desktop_align_grid && !self.align && !cfg.desktop_auto_arrange;
        (self.auto, self.align) = (cfg.desktop_auto_arrange, cfg.desktop_align_grid);
        if resort {
            self.spots.clear();
            write_spots(&self.spots);
        }
        // One icon went and another came at the same moment: it was renamed, and stays where it was.
        let key = |i: &Item| i.path.to_lowercase();
        let before: std::collections::HashSet<String> = old.iter().map(key).collect();
        let now: std::collections::HashSet<String> = self.items.iter().map(key).collect();
        let (mut went, mut came) = (before.difference(&now), now.difference(&before));
        if let (Some(a), None, Some(b), None) = (went.next(), went.next(), came.next(), came.next()) {
            if let Some(s) = self.spots.remove(a) {
                self.spots.insert(b.clone(), s);
                write_spots(&self.spots);
            }
        }
        self.lay_out(&put_points(&self.items, &self.spots, self.screen, self.k));
        if snapped {
            self.keep_places(0..self.items.len(), true);
        }
    }

    /// Works out where every icon goes; new ones keep the place they get.
    /// `put`: where some new ones were dropped (item, place).
    fn lay_out(&mut self, put: &[(usize, deskgrid::Pt)]) {
        if self.auto {
            self.at = deskgrid::flow(&self.areas, self.items.len());
            return;
        }
        let placed = {
            let wants: Vec<Want> = self
                .items
                .iter()
                .enumerate()
                .map(|(i, item)| match put.iter().find(|(p, _)| *p == i) {
                    Some((_, at)) => Want::At(*at),
                    None => self.spots.get(&item.path.to_lowercase()).map_or(Want::Any, Want::Kept),
                })
                .collect();
            deskgrid::layout(&self.areas, &wants, self.align)
        };
        self.at = placed.iter().map(|p| p.at).collect();
        // (No screens yet: nowhere to keep.)
        if !self.areas.is_empty() {
            self.keep_places(placed.iter().enumerate().filter(|(_, p)| p.keep).map(|(i, _)| i), false);
        }
    }

    /// Keeps these icons' places as they are now, and saves them if that's anything new.
    /// `known_only`: not one that's only here until its own screen is back.
    fn keep_places(&mut self, which: impl IntoIterator<Item = usize>, known_only: bool) {
        let here: std::collections::HashSet<String> = self.items.iter().map(|i| i.path.to_lowercase()).collect();
        let mut changed = false;
        for i in which {
            let Some(spot) = deskgrid::spot(&self.areas, self.at[i]) else { continue };
            let path = self.items[i].path.to_lowercase();
            let had = self.spots.get(&path);
            if had == Some(&spot) || (known_only && had.is_some_and(|h| h.screen != spot.screen)) {
                continue;
            }
            deskgrid::keep(&mut self.spots, path, spot, |p| here.contains(p));
            changed = true;
        }
        if changed {
            write_spots(&self.spots);
        }
    }

    /// Lets go of the icons being dragged, where they are now.
    fn drop_icons(&mut self, d: &Drag) {
        let (dx, dy) = self.dragged_by(d);
        let moved: Vec<usize> = (0..self.items.len()).filter(|&i| self.sel[i]).collect();
        let mut taken: Vec<deskgrid::Pt> =
            (0..self.items.len()).filter(|&i| !self.sel[i]).map(|i| self.at[i]).collect();
        for &i in &moved {
            let want = (self.at[i].0 + dx, self.at[i].1 + dy);
            self.at[i] = deskgrid::settle(&self.areas, want, &taken, self.align);
            taken.push(self.at[i]);
        }
        self.keep_places(moved, false);
        self.drawn = None;
        self.dirty = true;
    }

    /// How far the dragged icons are from their places (logical).
    fn dragged_by(&self, d: &Drag) -> (f32, f32) {
        ((d.now.x - d.from.x) as f32 / self.k, (d.now.y - d.from.y) as f32 / self.k)
    }

    /// The drag in progress, once it's moving.
    fn moving(&self) -> Option<&Drag> {
        self.drag.as_ref().filter(|d| d.moving)
    }

    /// The mouse went to someone else mid-drag, or Esc: everything stays where it was.
    pub fn on_capture_lost(&mut self) {
        let drag = self.drag.take().is_some_and(|d| d.moving);
        if self.band.take().is_some() || drag {
            self.drawn = None;
            self.dirty = true;
        }
    }

    fn selected_paths(&self) -> Vec<String> {
        self.items.iter().zip(&self.sel).filter(|(_, s)| **s).map(|(i, _)| i.path.clone()).collect()
    }

    /// Item `i`'s cell (logical, in the window).
    fn cell(&self, i: usize) -> (f32, f32) {
        self.at.get(i).copied().unwrap_or_default()
    }

    fn hit(&self, x: i32, y: i32) -> Option<usize> {
        if !shown() {
            return None;
        }
        let (x, y) = (x as f32 / self.k, y as f32 / self.k);
        // (The last drawn is on top.)
        self.at.iter().rposition(|&(l, t)| x >= l && y >= t && x < l + CELL_W && y < t + CELL_H)
    }

    fn select_only(&mut self, i: Option<usize>) {
        self.sel.iter_mut().for_each(|s| *s = false);
        if let Some(s) = i.and_then(|i| self.sel.get_mut(i)) {
            *s = true;
        }
        self.anchor = i;
        self.dirty = true;
    }

    pub fn on_move(&mut self, x: i32, y: i32) {
        unsafe {
            if !self.tracking {
                let mut t = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: self.hwnd,
                    dwHoverTime: 0,
                };
                self.tracking = TrackMouseEvent(&mut t).is_ok();
            }
        }
        if let Some((start, _, before)) = self.band.take() {
            let now = POINT { x, y };
            // Everything the band touches is selected (added to what was, with Ctrl).
            let (l, t) = (start.x.min(x) as f32 / self.k, start.y.min(y) as f32 / self.k);
            let (r, b) = (start.x.max(x) as f32 / self.k, start.y.max(y) as f32 / self.k);
            for i in 0..self.items.len() {
                let (cx, cy) = self.cell(i);
                let (cx0, cy0, cx1, cy1) = (cx + 6.0, cy + 4.0, cx + CELL_W - 6.0, cy + CELL_H - 4.0);
                let touched = cx0 < r && cx1 > l && cy0 < b && cy1 > t;
                self.sel[i] = before.get(i).copied().unwrap_or(false) || touched;
            }
            self.band = Some((start, now, before));
            self.dirty = true;
            return;
        }
        if let Some(d) = &mut self.drag {
            d.now = POINT { x, y };
            if !d.moving {
                let (w, h) = unsafe { (GetSystemMetrics(SM_CXDRAG), GetSystemMetrics(SM_CYDRAG)) };
                if (x - d.from.x).abs() < w.max(2) && (y - d.from.y).abs() < h.max(2) {
                    return;
                }
                d.moving = true;
                self.hovered = None;
                self.last_click = None;
                // The icons left behind fade: all of it's drawn again.
                self.drawn = None;
            }
            self.dirty = true;
            return;
        }
        let h = self.hit(x, y);
        if h != self.hovered {
            self.hovered = h;
            self.dirty = true;
        }
    }

    pub fn on_leave(&mut self) {
        self.tracking = false;
        if self.hovered.take().is_some() {
            self.dirty = true;
        }
    }

    /// A press: selects (Ctrl adds or takes away, Shift selects a run), a
    /// second press soon after on the same icon opens it, and a press on the
    /// wallpaper starts a rubber band.
    pub fn on_press(&mut self, x: i32, y: i32, ctrl: bool, shift: bool) {
        let hit = self.hit(x, y);
        let now = Instant::now();
        let double = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime() } as u128;
        if let (Some(i), Some((j, t))) = (hit, self.last_click) {
            if i == j && now.duration_since(t).as_millis() <= double && !ctrl && !shift {
                self.open_selected();
                self.last_click = None;
                return;
            }
        }
        self.last_click = hit.map(|i| (i, now));
        match hit {
            Some(i) if ctrl => {
                self.sel[i] = !self.sel[i];
                self.anchor = Some(i);
            }
            Some(i) if shift => {
                let a = self.anchor.unwrap_or(i);
                let (lo, hi) = (a.min(i), a.max(i));
                // Everything in the box between the two; in order when they're arranged by themselves.
                let (p, q) = (self.cell(a), self.cell(i));
                let within = |v: f32, m: f32, n: f32| v >= m.min(n) - 1.0 && v <= m.max(n) + 1.0;
                for k in 0..self.sel.len() {
                    let (x, y) = self.cell(k);
                    self.sel[k] =
                        if self.auto { k >= lo && k <= hi } else { within(x, p.0, q.0) && within(y, p.1, q.1) };
                }
            }
            Some(i) => {
                if !self.sel[i] {
                    self.select_only(Some(i));
                }
                self.anchor = Some(i);
                if !self.auto {
                    let at = POINT { x, y };
                    self.drag = Some(Drag { from: at, now: at, moving: false });
                    unsafe {
                        SetCapture(self.hwnd);
                    }
                }
            }
            None => {
                let before = if ctrl { self.sel.clone() } else { vec![false; self.items.len()] };
                if !ctrl {
                    self.sel.iter_mut().for_each(|s| *s = false);
                }
                self.band = Some((POINT { x, y }, POINT { x, y }, before));
                unsafe {
                    SetCapture(self.hwnd);
                }
            }
        }
        self.dirty = true;
    }

    /// The button went up: a press on an icon among several selected (and
    /// no drag) leaves just that one selected, as in Explorer.
    pub fn on_release(&mut self, x: i32, y: i32, ctrl: bool, shift: bool) {
        if self.band.take().is_some() {
            unsafe {
                let _ = ReleaseCapture();
            }
            self.dirty = true;
            return;
        }
        let drag = self.drag.take();
        unsafe {
            let _ = ReleaseCapture();
        }
        if let Some(mut d) = drag.filter(|d| d.moving) {
            d.now = POINT { x, y };
            self.drop_icons(&d);
            return;
        }
        if let Some(i) = self.hit(x, y) {
            if !ctrl && !shift && self.sel.iter().filter(|s| **s).count() > 1 {
                self.select_only(Some(i));
            }
        }
    }

    /// A right-click: the shell menu for what's selected (selecting the icon
    /// first if it wasn't), or the desktop's menu.
    /// What a right-click at `x`, `y` would show the menu for (none for the desktop's own).
    pub fn menu_paths_at(&self, x: i32, y: i32) -> Option<Vec<String>> {
        let i = self.hit(x, y)?;
        Some(if self.sel[i] { self.selected_paths() } else { vec![self.items[i].path.clone()] })
    }

    pub fn on_right(&mut self, x: i32, y: i32) -> Ask {
        if self.drag.is_some() {
            self.on_capture_lost();
            unsafe {
                let _ = ReleaseCapture();
            }
        }
        // Something new made from the desktop's menu goes where it was opened.
        *MENU_AT.lock().unwrap_or_else(|e| e.into_inner()) =
            Some(POINT { x: x + self.screen.left, y: y + self.screen.top });
        match self.hit(x, y) {
            Some(i) => {
                if !self.sel[i] {
                    self.select_only(Some(i));
                }
                Ask::ItemMenu(self.selected_paths())
            }
            None => {
                self.select_only(None);
                Ask::DesktopMenu
            }
        }
    }

    fn open_selected(&self) {
        for p in self.selected_paths() {
            crate::shell::open(&p);
        }
    }

    /// A key, while the desktop has the focus. Returns what to ask the app for.
    pub fn on_key(&mut self, vk: u16) -> Option<Ask> {
        use windows::Win32::UI::Input::KeyboardAndMouse::*;
        let down = |k: VIRTUAL_KEY| unsafe { GetKeyState(k.0 as i32) } < 0;
        let (ctrl, shift) = (down(VK_CONTROL), down(VK_SHIFT));
        let paths = self.selected_paths();
        match VIRTUAL_KEY(vk) {
            VK_RETURN => self.open_selected(),
            VK_DELETE if !paths.is_empty() => delete(self.hwnd, &paths, shift),
            VK_F2 => {
                if let Some(i) = self.anchor.filter(|&a| self.sel.get(a) == Some(&true)) {
                    self.rename(i);
                }
            }
            VK_F5 => {
                msg::post(msg::DESK_ICONS, 0, 0);
            }
            VK_ESCAPE => self.on_capture_lost(),
            VK_APPS => {
                *MENU_AT.lock().unwrap_or_else(|e| e.into_inner()) = None;
                return Some(if paths.is_empty() { Ask::DesktopMenu } else { Ask::ItemMenu(paths) });
            }
            k if ctrl && k.0 == b'A' as u16 => {
                self.sel.iter_mut().for_each(|s| *s = true);
                self.dirty = true;
            }
            k if ctrl && k.0 == b'C' as u16 && !paths.is_empty() => verb(self.hwnd, &paths, "copy", false),
            k if ctrl && k.0 == b'X' as u16 && !paths.is_empty() => verb(self.hwnd, &paths, "cut", false),
            k if ctrl && k.0 == b'V' as u16 => paste(self.hwnd),
            VK_UP | VK_DOWN | VK_LEFT | VK_RIGHT if !self.items.is_empty() => {
                let (dx, dy) = match VIRTUAL_KEY(vk) {
                    VK_UP => (0.0, -1.0),
                    VK_DOWN => (0.0, 1.0),
                    VK_LEFT => (-1.0, 0.0),
                    _ => (1.0, 0.0),
                };
                let next = self.anchor.map_or(0, |a| deskgrid::toward(&self.at, a, dx, dy).unwrap_or(a));
                self.select_only(Some(next));
            }
            _ => {}
        }
        None
    }

    /// F2: a text box over the icon's name; Enter renames it, Esc leaves it.
    fn rename(&mut self, i: usize) {
        let Some(item) = self.items.get(i) else { return };
        let (cx, cy) = self.cell(i);
        let k = self.k;
        let (x, y) = (self.screen.left + ((cx - 10.0) * k) as i32, self.screen.top + ((cy + 12.0 + ICON) * k) as i32);
        unsafe {
            let instance = GetWindowLongPtrW(self.hwnd, GWLP_HINSTANCE);
            // ES_CENTER | ES_AUTOHSCROLL
            let style = WS_POPUP | WS_BORDER | WS_VISIBLE | WINDOW_STYLE(0x1 | 0x80);
            let Ok(edit) = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                windows::core::w!("EDIT"),
                &HSTRING::from(item.name.as_str()),
                style,
                x,
                y,
                ((CELL_W + 20.0) * k) as i32,
                (24.0 * k) as i32,
                Some(self.hwnd),
                None,
                Some(HINSTANCE(instance as *mut _)),
                None,
            ) else {
                return;
            };
            // The apps' text box font (see `gfx::edit_font`); it goes with the box.
            let font = crate::gfx::edit_font((13.0 * k) as i32, 400);
            SendMessageW(edit, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
            RENAME_FONT.with(|f| {
                let old = f.replace(font);
                if !old.is_invalid() {
                    let _ = windows::Win32::Graphics::Gdi::DeleteObject(old.into());
                }
            });
            crate::editbox::adopt(edit);
            RENAMING.with(|r| *r.borrow_mut() = Some((edit, item.path.clone())));
            let _ = windows::Win32::UI::Shell::SetWindowSubclass(edit, Some(rename_proc), 1, 0);
            let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(edit));
            // EM_SETSEL: all of it, ready to type over.
            SendMessageW(edit, 0x00B1, Some(WPARAM(0)), Some(LPARAM(-1)));
        }
    }

    /// Icon `i`'s cell in window pixels, with a little room around it.
    fn cell_px(&self, i: usize) -> RECT {
        let (x, y) = self.cell(i);
        let k = self.k;
        RECT {
            left: (x * k).floor() as i32 - 2,
            top: (y * k).floor() as i32 - 2,
            right: ((x + CELL_W) * k).ceil() as i32 + 2,
            bottom: ((y + CELL_H) * k).ceil() as i32 + 2,
        }
    }

    /// The rubber band in window pixels.
    fn band_px(&self) -> Option<RECT> {
        self.band.as_ref().map(|(a, b, _)| RECT {
            left: a.x.min(b.x) - 2,
            top: a.y.min(b.y) - 2,
            right: a.x.max(b.x) + 3,
            bottom: a.y.max(b.y) + 3,
        })
    }

    /// What's drawn of the dragged icons, in window pixels.
    fn ghosts_px(&self) -> Option<RECT> {
        let d = self.moving()?;
        let (dx, dy) = (d.now.x - d.from.x, d.now.y - d.from.y);
        (0..self.items.len()).filter(|&i| self.sel[i]).map(|i| self.cell_px(i)).reduce(union).map(|r| RECT {
            left: r.left + dx,
            top: r.top + dy,
            right: r.right + dx,
            bottom: r.bottom + dy,
        })
    }

    /// What has to be redrawn since the last frame: None for everything,
    /// Some(empty) for nothing.
    fn damage(&self, icons: bool) -> Option<RECT> {
        let d = self.drawn.as_ref()?;
        if d.icons != icons || d.sel.len() != self.items.len() {
            return None;
        }
        let mut out: Option<RECT> = None;
        let mut add = |r: RECT| {
            out = Some(out.map_or(r, |o| union(o, r)));
        };
        for i in 0..self.items.len() {
            let sel_changed = d.sel[i] != self.sel.get(i).copied().unwrap_or(false);
            let hover_changed = (d.hovered == Some(i)) != (self.hovered == Some(i));
            if sel_changed || hover_changed {
                add(self.cell_px(i));
            }
        }
        for (now, then) in [(self.band_px(), d.band), (self.ghosts_px(), d.ghosts)] {
            if now != then {
                for r in [now, then].into_iter().flatten() {
                    add(r);
                }
            }
        }
        let (pw, ph) = (self.screen.right - self.screen.left, self.screen.bottom - self.screen.top);
        Some(out.map_or(RECT::default(), |r| RECT {
            left: r.left.max(0),
            top: r.top.max(0),
            right: r.right.min(pw),
            bottom: r.bottom.min(ph),
        }))
    }

    pub fn render(&mut self, gfx: &mut Gfx) -> Result<()> {
        self.dirty = false;
        if self.generation != gfx.generation {
            self.bitmaps.iter_mut().for_each(|b| *b = None);
            self.generation = gfx.generation;
            self.drawn = None;
        }
        let icons = shown();
        if icons {
            for (i, item) in self.items.iter().enumerate() {
                if self.bitmaps[i].is_none() && !item.pixels.is_empty() {
                    let s = crate::icons::ICON_SIZE;
                    self.bitmaps[i] = gfx.bitmap(s, s, &item.pixels).ok();
                }
            }
        }
        let k = self.k;
        let (pw, ph) = (self.screen.right - self.screen.left, self.screen.bottom - self.screen.top);
        let (w, h) = (pw as f32 / k, ph as f32 / k);
        // Signing in: the icons fade up column by column (see `intro`), so
        // every frame is drawn whole until they're in.
        let left = self.areas.first().map_or(0.0, |a| a.x + MARGIN);
        let intro = crate::intro::pose(crate::intromath::Part::DeskIcons(0)).is_some();
        let part = if intro { None } else { self.damage(icons) };
        if part.is_some_and(|r| r.right <= r.left || r.bottom <= r.top) {
            return Ok(());
        }
        match part {
            Some(r) => gfx.begin_part(&mut self.layer, pw, ph, r, k)?,
            None => gfx.begin(&mut self.layer, pw, ph, k)?,
        }
        {
            let p = gfx.painter();
            let f = &gfx.fonts;
            // All but clear everywhere, so the whole desktop takes the
            // pointer (a fully clear pixel would let it through).
            p.rrect(0.0, 0.0, w, h, 0.0, Color(0.0, 0.0, 0.0, 1.0 / 255.0));
            // Icon `i` with its cell at `x`, `y`, `a` opaque.
            let draw = |i: usize, x: f32, y: f32, a: f32| {
                let (cx, cy) = (x + CELL_W / 2.0, y + 8.0 + ICON / 2.0);
                match &self.bitmaps[i] {
                    Some(b) => p.image(b, cx - ICON / 2.0, cy - ICON / 2.0, ICON, ICON, a),
                    None => p.rrect(cx - ICON / 2.0, cy - ICON / 2.0, ICON, ICON, 8.0, Color::white(0.2 * a)),
                }
                // The name, two lines at most, with a shadow so it reads over any wallpaper.
                let (tx, ty, tw, th) = (x + 4.0, y + 12.0 + ICON, CELL_W - 8.0, CELL_H - ICON - 16.0);
                let name = &self.items[i].name;
                p.text_wrap(name, &f.small, tx + 1.0, ty + 1.0, tw, th, Color(0.0, 0.0, 0.0, 0.8 * a));
                p.text_wrap(name, &f.small, tx, ty, tw, th, Color::white(0.97 * a));
            };
            let moving = self.moving();
            for i in (0..self.items.len()).filter(|_| icons) {
                let (x, y) = self.cell(i);
                let pose = if intro {
                    let column = ((x - left) / CELL_W).max(0.0) as usize;
                    crate::intro::pose(crate::intromath::Part::DeskIcons(column))
                        .unwrap_or(crate::intromath::Pose::REST)
                } else {
                    crate::intromath::Pose::REST
                };
                if pose.alpha <= 0.0 {
                    continue;
                }
                let y = y + pose.lift * 14.0;
                let selected = self.sel.get(i) == Some(&true);
                if selected && moving.is_some() {
                    // Where it's being dragged from.
                    draw(i, x, y, 0.35);
                    continue;
                }
                let hovered = Some(i) == self.hovered;
                if selected || hovered {
                    let bg = match (selected, hovered) {
                        (true, true) => crate::theme::accent().alpha(0.45),
                        (true, false) => crate::theme::accent().alpha(0.32),
                        _ => Color::white(0.10),
                    };
                    p.rrect(x + 2.0, y + 2.0, CELL_W - 4.0, CELL_H - 4.0, 6.0, bg);
                    if selected {
                        let edge = crate::theme::accent().alpha(0.6);
                        p.stroke_rrect(x + 2.5, y + 2.5, CELL_W - 5.0, CELL_H - 5.0, 6.0, edge, 1.0);
                    }
                }
                draw(i, x, y, pose.alpha);
            }
            // The dragged ones, under the pointer.
            if let Some(d) = moving.filter(|_| icons) {
                let (dx, dy) = self.dragged_by(d);
                for i in (0..self.items.len()).filter(|&i| self.sel[i]) {
                    let (x, y) = self.cell(i);
                    draw(i, x + dx, y + dy, 0.8);
                }
            }
            // The rubber band.
            if let Some((a, b, _)) = &self.band {
                let (l, t) = (a.x.min(b.x) as f32 / k, a.y.min(b.y) as f32 / k);
                let (bw, bh) = ((a.x - b.x).abs() as f32 / k, (a.y - b.y).abs() as f32 / k);
                p.rrect(l, t, bw, bh, 2.0, crate::theme::accent().alpha(0.22));
                p.stroke_rrect(l + 0.5, t + 0.5, bw - 1.0, bh - 1.0, 2.0, crate::theme::accent().alpha(0.85), 1.0);
            }
        }
        let pos = POINT { x: self.screen.left, y: self.screen.top };
        let r = match part {
            Some(part) => gfx.present_part(&self.layer, self.hwnd, pos, pw, ph, 255, part),
            None => gfx.present(&self.layer, self.hwnd, pos, pw, ph, 255),
        };
        self.drawn = r.is_ok().then(|| Drawn {
            sel: self.sel.clone(),
            hovered: self.hovered,
            band: self.band_px(),
            ghosts: self.ghosts_px(),
            icons,
        });
        unsafe {
            if !IsWindowVisible(self.hwnd).as_bool() {
                // Shown just above the desktop (see `keep_low`), never over apps.
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                ensure_low(self.hwnd);
            }
        }
        r
    }
}

// -------------------------------------------------------------- places --

fn union(a: RECT, b: RECT) -> RECT {
    RECT {
        left: a.left.min(b.left),
        top: a.top.min(b.top),
        right: a.right.max(b.right),
        bottom: a.bottom.max(b.bottom),
    }
}

fn spots_path() -> PathBuf {
    config::dir().join("desktop_icons.json")
}

fn read_spots() -> Spots {
    let text = std::fs::read_to_string(spots_path()).unwrap_or_default();
    serde_json::from_str(&text).unwrap_or_default()
}

fn write_spots(spots: &Spots) {
    let Ok(text) = serde_json::to_string(spots) else { return };
    let (path, part) = (spots_path(), spots_path().with_extension("part"));
    if let Err(e) = std::fs::write(&part, text).and_then(|_| std::fs::rename(&part, &path)) {
        config::log(&format!("desktop: couldn't save where the icons are: {e}"));
    }
}

/// Every screen's free area in the icons' window (logical), the main one
/// (whose area is `main`) first.
fn areas(main: RECT, screen: RECT, k: f32) -> Vec<Area> {
    use windows::Win32::Graphics::Gdi::*;
    unsafe extern "system" fn collect(h: HMONITOR, _: HDC, _: *mut RECT, out: LPARAM) -> windows::core::BOOL {
        (*(out.0 as *mut Vec<HMONITOR>)).push(h);
        true.into()
    }
    let mut mons: Vec<HMONITOR> = Vec::new();
    let mut out: Vec<(bool, Area)> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(collect), LPARAM(&mut mons as *mut _ as isize));
        for m in mons {
            let mut mi = MONITORINFOEXW::default();
            mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
            if !GetMonitorInfoW(m, &mut mi as *mut _ as *mut MONITORINFO).as_bool() {
                continue;
            }
            const PRIMARY: u32 = 1;
            let first = mi.monitorInfo.dwFlags & PRIMARY != 0;
            let r = if first { main } else { mi.monitorInfo.rcWork };
            // The monitor's own name, which stays when Windows numbers the screens anew.
            const INTERFACE_NAME: u32 = 1;
            let mut dd = DISPLAY_DEVICEW { cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32, ..Default::default() };
            let device = windows::core::PCWSTR(mi.szDevice.as_ptr());
            let named = EnumDisplayDevicesW(device, 0, &mut dd, INTERFACE_NAME).as_bool() && dd.DeviceID[0] != 0;
            let name: &[u16] = if named { &dd.DeviceID } else { &mi.szDevice };
            let end = name.iter().position(|c| *c == 0).unwrap_or(name.len());
            out.push((
                !first,
                Area {
                    key: String::from_utf16_lossy(&name[..end]),
                    x: (r.left - screen.left) as f32 / k,
                    y: (r.top - screen.top) as f32 / k,
                    w: (r.right - r.left) as f32 / k,
                    h: (r.bottom - r.top) as f32 / k,
                },
            ));
        }
    }
    out.sort_by(|(p, a), (q, b)| (p, &a.key).cmp(&(q, &b.key)));
    out.into_iter().map(|(_, a)| a).collect()
}

/// Files on their way to the desktop (dropped on it, or made from its menu),
/// by name in lower case, and where they should go (screen pixels).
static PUT: std::sync::Mutex<Option<(Vec<String>, POINT, Instant)>> = std::sync::Mutex::new(None);
/// Where the desktop's menu was last opened with the mouse (screen pixels).
static MENU_AT: std::sync::Mutex<Option<POINT>> = std::sync::Mutex::new(None);

fn put_at(files: &[String], at: POINT) {
    let name = |f: &String| Some(std::path::Path::new(f).file_name()?.to_string_lossy().to_lowercase());
    *PUT.lock().unwrap_or_else(|e| e.into_inner()) =
        Some((files.iter().filter_map(name).collect(), at, Instant::now()));
}

/// The items that have no place yet but were put somewhere (see `PUT`), with where.
fn put_points(items: &[Item], spots: &Spots, screen: RECT, k: f32) -> Vec<(usize, deskgrid::Pt)> {
    let mut put = PUT.lock().unwrap_or_else(|e| e.into_inner());
    // (A big copy can take a while to get to its last file.)
    let Some((names, at, _)) = put.as_mut().filter(|(_, _, when)| when.elapsed().as_secs() < 600) else {
        return Vec::new();
    };
    let corner = ((at.x - screen.left) as f32 / k - CELL_W / 2.0, (at.y - screen.top) as f32 / k - CELL_H / 2.0);
    let mut out = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let path = item.path.to_lowercase();
        let Some(name) = std::path::Path::new(&path).file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        if let Some(n) = names.iter().position(|x| *x == name).filter(|_| !spots.contains_key(&path)) {
            names.remove(n);
            out.push((i, corner));
        }
    }
    out
}

/// Keeps the icons' window just above the desktop window, below every app,
/// whatever asks it to move up (being shown, clicked, given the focus). For
/// its `WM_WINDOWPOSCHANGING`.
///
/// It's only ever put at the very bottom (and the desktop then under it, see
/// `ensure_low`), never "under such a window": a window can be placed under
/// another only as Windows allows, and under an always-on-top one (some sit
/// low in the order, like a console's hidden window) it goes to the top of
/// the ordinary windows instead, over every app, where it took their clicks.
pub fn keep_low(hwnd: HWND, pos: &mut WINDOWPOS) {
    // Being shown counts even when it says "leave the order alone": a new
    // window starts at the top, so shown where it is, it would come up over
    // every app open at the time (switching to shell mode with apps open)
    // and take all their clicks.
    if pos.flags.contains(SWP_NOZORDER) && !pos.flags.contains(SWP_SHOWWINDOW) {
        return;
    }
    let Some(desktop) = crate::shellmode::desktop() else { return };
    if unsafe { GetWindow(desktop, GW_HWNDPREV) }.ok() == Some(hwnd) {
        // Right above the desktop already: it stays there.
        pos.flags |= SWP_NOZORDER;
        return;
    }
    // To the bottom, under the desktop for a moment; the desktop goes under
    // it once the moves in progress are done.
    pos.flags &= !SWP_NOZORDER;
    pos.hwndInsertAfter = HWND_BOTTOM;
    lower_soon();
}

/// The icons' window, for the window procedure to know it without asking
/// the app (which may be busy when Windows moves it).
static ICONS: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

pub fn is_icons(hwnd: HWND) -> bool {
    hwnd.0 as isize != 0 && ICONS.load(std::sync::atomic::Ordering::Relaxed) == hwnd.0 as isize
}

/// Sent to the icons' window (posted, so it runs once Windows has finished
/// moving windows about) to put it back just above the desktop. Only the
/// icons' window reads it (see `is_icons`).
pub const LOWER: u32 = WM_APP + 0x200;

/// Asks for `ensure_low` once the window moves in progress are done: when
/// the desktop or the icons' window has just moved in the order.
pub fn lower_soon() {
    let h = ICONS.load(std::sync::atomic::Ordering::Relaxed);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(h as *mut _)), LOWER, WPARAM(0), LPARAM(0));
        }
    }
}

/// Whether a window is one you can see (shown, not minimised, not hidden
/// by Windows on another virtual desktop).
fn seen(h: HWND) -> bool {
    unsafe {
        if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() {
            return false;
        }
        // Shown but with no size (a console's hidden window is).
        let mut r = RECT::default();
        if GetWindowRect(h, &mut r).is_err() || r.right - r.left < 2 || r.bottom - r.top < 2 {
            return false;
        }
        let mut cloaked = 0u32;
        let _ = windows::Win32::Graphics::Dwm::DwmGetWindowAttribute(
            h,
            windows::Win32::Graphics::Dwm::DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut std::ffi::c_void,
            4,
        );
        cloaked == 0
    }
}

/// The first window you can see that's between the icons' window and the
/// desktop, so under the icons: an app whose clicks the icons take (their
/// window catches the pointer everywhere). None: the icons are where they
/// should be, or only hidden and minimised windows are under them.
fn covered(hwnd: HWND, desktop: HWND) -> Option<HWND> {
    unsafe {
        let mut h = GetWindow(hwnd, GW_HWNDNEXT).ok()?;
        // (Bounded, in case the order changes under the walk.)
        for _ in 0..4096 {
            if h.is_invalid() || h == desktop {
                return None;
            }
            if seen(h) {
                return Some(h);
            }
            h = GetWindow(h, GW_HWNDNEXT).ok()?;
        }
        None
    }
}

fn class_of(h: HWND) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(h, &mut buf) }.max(0) as usize;
    String::from_utf16_lossy(&buf[..n])
}

/// Puts the icons' window back just above the desktop if anything lifted
/// it, or let a window in under it. Asked whenever the desktop or the icons
/// move in the order, when the pointer moves over the icons, on a click,
/// and every couple of seconds. Quick when nothing needs doing.
pub fn ensure_low(hwnd: HWND) {
    let Some(desktop) = crate::shellmode::desktop() else { return };
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || GetWindow(hwnd, GW_HWNDNEXT).ok() == Some(desktop) {
            return;
        }
        let app = covered(hwnd, desktop);
        // Both to the very bottom, the icons first and then the desktop under
        // them, which leaves the icons right above the desktop whatever else
        // is about (see `keep_low`). The desktop never moves anywhere but the
        // bottom (see `shellmode::desktop_proc`).
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER;
        let _ = SetWindowPos(hwnd, Some(HWND_BOTTOM), 0, 0, 0, 0, flags);
        let _ = SetWindowPos(desktop, Some(HWND_BOTTOM), 0, 0, 0, 0, flags);
        // Over an app (rather than over hidden or minimised windows only,
        // which are harmless): said in the log, at most every few seconds,
        // with whether it worked.
        if let Some(app) = app {
            static SAID: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
            let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
            if said.is_none_or(|t| t.elapsed().as_secs() >= 5) {
                *said = Some(Instant::now());
                let fg = GetForegroundWindow();
                let now_under = covered(hwnd, desktop);
                config::log(&format!(
                    "desktop: the icons' window was over an app ({}; in front: {}); put back at the bottom: {}",
                    class_of(app),
                    class_of(fg),
                    match now_under {
                        None => "done".to_string(),
                        Some(w) => format!("still over {} (always on top: {})", class_of(w), topmost(w)),
                    }
                ));
            }
        }
    }
}

fn topmost(h: HWND) -> bool {
    unsafe { GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0 }
}

/// For a click on the icons: if their window had come up over an app, it's
/// put back under it, and the app now under the pointer is answered (the
/// click was meant for it). None: the click is the desktop's.
pub fn app_under_pointer(hwnd: HWND) -> Option<HWND> {
    let desktop = crate::shellmode::desktop()?;
    covered(hwnd, desktop)?;
    ensure_low(hwnd);
    unsafe {
        let mut p = POINT::default();
        GetCursorPos(&mut p).ok()?;
        let root = GetAncestor(WindowFromPoint(p), GA_ROOT);
        (!root.is_invalid() && root != hwnd && root != desktop).then_some(root)
    }
}

// ------------------------------------------------------------ renaming --

thread_local! {
    /// The rename box on screen and the item it renames.
    static RENAMING: RefCell<Option<(HWND, String)>> = const { RefCell::new(None) };
    /// Its font.
    static RENAME_FONT: std::cell::Cell<windows::Win32::Graphics::Gdi::HFONT> =
        std::cell::Cell::new(windows::Win32::Graphics::Gdi::HFONT::default());
}

/// Ends renaming: renames the item (through the shell, as Explorer does,
/// which keeps hidden extensions) when `keep`.
fn finish_rename(keep: bool) {
    let Some((edit, path)) = RENAMING.with(|r| r.borrow_mut().take()) else { return };
    unsafe {
        let mut buf = [0u16; 260];
        let n = GetWindowTextW(edit, &mut buf) as usize;
        let name = String::from_utf16_lossy(&buf[..n]).trim().to_string();
        let _ = DestroyWindow(edit);
        let font = RENAME_FONT.with(|f| f.take());
        if !font.is_invalid() {
            let _ = windows::Win32::Graphics::Gdi::DeleteObject(font.into());
        }
        if !keep || name.is_empty() {
            return;
        }
        let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(path.as_str()), None) else {
            return;
        };
        if let Ok(op) = CoCreateInstance::<_, IFileOperation>(&FileOperation, None, CLSCTX_ALL) {
            let ok =
                op.RenameItem(&item, &HSTRING::from(name.as_str()), None).is_ok() && op.PerformOperations().is_ok();
            config::log(&format!("desktop: renamed {path} to {name}: {ok}"));
        }
        msg::post(msg::DESK_ICONS, 0, 0);
    }
}

unsafe extern "system" fn rename_proc(hwnd: HWND, m: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    const DONE: u32 = WM_APP + 1;
    match m {
        WM_KEYDOWN if wp.0 == 0x0D || wp.0 == 0x1B => {
            let _ = PostMessageW(Some(hwnd), DONE, WPARAM((wp.0 == 0x0D) as usize), LPARAM(0));
            return LRESULT(0);
        }
        // Enter and Esc make no beep.
        WM_CHAR if wp.0 == 0x0D || wp.0 == 0x1B => return LRESULT(0),
        WM_KILLFOCUS => {
            let _ = PostMessageW(Some(hwnd), DONE, WPARAM(1), LPARAM(0));
        }
        DONE => {
            finish_rename(wp.0 == 1);
            return LRESULT(0);
        }
        _ => {}
    }
    windows::Win32::UI::Shell::DefSubclassProc(hwnd, m, wp, lp)
}

// ------------------------------------------------------- shell commands --

/// The shell's menu handler for several items (those in the same folder as
/// the first: a menu covers one folder's items), or for one.
unsafe fn context_menu(paths: &[String]) -> Option<IContextMenu> {
    let first = paths.first()?;
    // The Recycle Bin's items have their own handler (Restore, Delete for good...).
    if in_bin(first) {
        if let Some(cm) = bin_menu(paths) {
            return Some(cm);
        }
    }
    let parent = |p: &str| PathBuf::from(p).parent().map(|d| d.to_path_buf());
    let same: Vec<&String> = paths.iter().filter(|p| parent(p) == parent(first)).collect();
    if same.len() > 1 {
        let mut pidls = Vec::new();
        for p in &same {
            let mut pidl = std::ptr::null_mut();
            if SHParseDisplayName(&HSTRING::from(p.as_str()), None, &mut pidl, 0, None).is_ok() {
                pidls.push(pidl as *const ITEMIDLIST);
            }
        }
        let array = SHCreateShellItemArrayFromIDLists(&pidls);
        for p in &pidls {
            CoTaskMemFree(Some(*p as *const _));
        }
        if let Ok(cm) = array.and_then(|a| a.BindToHandler::<_, IContextMenu>(None, &BHID_SFUIObject)) {
            return Some(cm);
        }
    }
    let item = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(first.as_str()), None).ok()?;
    item.BindToHandler::<_, IContextMenu>(None, &BHID_SFUIObject).ok()
}

/// Whether `path` is one of the files the Recycle Bin keeps.
pub(crate) fn in_bin(path: &str) -> bool {
    path.to_ascii_lowercase().contains("\\$recycle.bin\\")
}

/// The Recycle Bin's own items for these paths (the files it keeps): the
/// shell knows them by more than the file, which is what Restore needs.
unsafe fn bin_items(paths: &[String]) -> Vec<IShellItem> {
    let want: Vec<String> = paths.iter().map(|p| p.to_lowercase()).collect();
    let mut out = Vec::new();
    let Ok(folder) = SHGetKnownFolderItem::<IShellItem>(&FOLDERID_RecycleBinFolder, KF_FLAG_DEFAULT, None) else {
        return out;
    };
    let Ok(list) = folder.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems) else { return out };
    loop {
        let mut batch = [None; 1];
        let mut got = 0u32;
        if list.Next(&mut batch, Some(&mut got)).is_err() || got == 0 {
            break;
        }
        let Some(it) = batch[0].take() else { break };
        let name = |kind| it.GetDisplayName(kind).ok().map(|p| p.to_string().unwrap_or_default().to_lowercase());
        let fs = name(SIGDN_FILESYSPATH).unwrap_or_default();
        let parse = name(SIGDN_DESKTOPABSOLUTEPARSING).unwrap_or_default();
        if want.contains(&fs) || want.contains(&parse) {
            out.push(it);
        }
    }
    out
}

/// The menu handler for items in the Recycle Bin.
unsafe fn bin_menu(paths: &[String]) -> Option<IContextMenu> {
    let items = bin_items(paths);
    let mut pidls = Vec::new();
    for it in &items {
        if let Ok(pidl) = SHGetIDListFromObject(it) {
            pidls.push(pidl as *const ITEMIDLIST);
        }
    }
    let array = SHCreateShellItemArrayFromIDLists(&pidls);
    for p in &pidls {
        CoTaskMemFree(Some(*p as *const _));
    }
    array.and_then(|a| a.BindToHandler::<_, IContextMenu>(None, &BHID_SFUIObject)).ok()
}

/// Restore: the Recycle Bin's items `paths` back where they were deleted from
/// (Windows asks about any clash). Takes as long as the shell does.
pub fn bin_restore(owner: HWND, paths: &[String]) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    verb(owner, paths, "undelete", false);
}

/// Empty Recycle Bin: Windows asks first, and shows its progress.
pub fn bin_empty(owner: HWND) {
    unsafe {
        let r = SHEmptyRecycleBinW(Some(owner), windows::core::PCWSTR::null(), 0);
        config::log(&format!("files: empty Recycle Bin: {r:?}"));
    }
}

// What's been cut (and not pasted yet) is told by the clipboard: Windows marks
// a cut by a "Preferred DropEffect" of move beside the files. Read again only
// when the clipboard has changed.
static CUT: std::sync::LazyLock<std::sync::Mutex<(u32, std::collections::HashSet<String>)>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new((0, std::collections::HashSet::new())));

/// The files on the clipboard if they were cut, lower case; `None` when the
/// clipboard couldn't be opened just now.
unsafe fn read_cut() -> Option<std::collections::HashSet<String>> {
    use windows::Win32::System::DataExchange::{
        CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW,
    };
    use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
    const CF_HDROP: u32 = 15;
    let mut out = std::collections::HashSet::new();
    let fmt = RegisterClipboardFormatW(windows::core::w!("Preferred DropEffect"));
    if fmt == 0 || IsClipboardFormatAvailable(fmt).is_err() || IsClipboardFormatAvailable(CF_HDROP).is_err() {
        return Some(out);
    }
    if OpenClipboard(None).is_err() {
        return None;
    }
    if let Ok(h) = GetClipboardData(fmt) {
        let g = HGLOBAL(h.0);
        let p = GlobalLock(g) as *const u32;
        let effect = if p.is_null() { 0 } else { p.read_unaligned() };
        let _ = GlobalUnlock(g);
        // DROPEFFECT_MOVE
        if effect & 2 != 0 {
            if let Ok(h) = GetClipboardData(CF_HDROP) {
                let drop = HDROP(h.0);
                let n = DragQueryFileW(drop, u32::MAX, None);
                for i in 0..n {
                    let len = DragQueryFileW(drop, i, None) as usize;
                    let mut buf = vec![0u16; len + 1];
                    let got = DragQueryFileW(drop, i, Some(&mut buf)) as usize;
                    out.insert(String::from_utf16_lossy(&buf[..got.min(len)]).to_lowercase());
                }
            }
        }
    }
    let _ = CloseClipboard();
    Some(out)
}

/// Looks at the clipboard again if it has changed since last time.
pub fn cut_refresh() {
    unsafe {
        let seq = windows::Win32::System::DataExchange::GetClipboardSequenceNumber();
        let mut c = CUT.lock().unwrap_or_else(|e| e.into_inner());
        if c.0 != seq {
            if let Some(set) = read_cut() {
                *c = (seq, set);
            }
        }
    }
}

/// Whether `path` was cut and is still waiting to be pasted (Explorer shows
/// such files faded); `cut_refresh` first.
pub fn is_cut(path: &str) -> bool {
    let c = CUT.lock().unwrap_or_else(|e| e.into_inner());
    !c.1.is_empty() && c.1.contains(&path.to_lowercase())
}

/// Whether anything is cut and waiting.
pub fn any_cut() -> bool {
    !CUT.lock().unwrap_or_else(|e| e.into_inner()).1.is_empty()
}

/// Esc: forget the cut, as Explorer does (the files stay as they were).
pub fn cancel_cut() {
    unsafe {
        let _ = OleSetClipboard(None);
    }
}

/// Runs one of the shell's verbs ("delete", "copy", "cut", "paste") on items.
pub(crate) fn verb(owner: HWND, paths: &[String], name: &str, shift: bool) {
    unsafe {
        let Some(cm) = context_menu(paths) else { return };
        // Handlers know their verbs once they've filled a menu.
        if let Ok(menu) = CreatePopupMenu() {
            let _ = cm.QueryContextMenu(menu, 0, 1, 0x7FFF, CMF_NORMAL);
            let verb = std::ffi::CString::new(name).unwrap_or_default();
            let mut info = CMINVOKECOMMANDINFO {
                cbSize: std::mem::size_of::<CMINVOKECOMMANDINFO>() as u32,
                hwnd: owner,
                lpVerb: PCSTR(verb.as_ptr() as *const u8),
                nShow: SW_SHOWNORMAL.0,
                ..Default::default()
            };
            if shift {
                info.fMask |= CMIC_MASK_SHIFT_DOWN;
            }
            let r = cm.InvokeCommand(&info);
            config::log(&format!("desktop: {name} on {} item(s): {r:?}", paths.len()));
            let _ = DestroyMenu(menu);
        }
        msg::post(msg::DESK_ICONS, 0, 0);
    }
}

/// Delete: files and folders go to the Recycle Bin (for good with Shift, after
/// Windows asks), through Windows' own file operation with its progress and
/// questions, on a thread of its own. Windows' icons (This PC, the Recycle
/// Bin...) picked on their own are taken off the desktop instead, as
/// unticking them in Desktop icon settings does; View brings them back.
pub fn delete(owner: HWND, paths: &[String], for_good: bool) {
    delete_then(owner, paths, for_good, || {});
}

/// `delete`, then `done` (on the thread that did it) once Windows has
/// finished, whether it all went or not.
pub fn delete_then(owner: HWND, paths: &[String], for_good: bool, done: impl FnOnce() + Send + 'static) {
    let (icons, files): (Vec<String>, Vec<String>) = paths.iter().cloned().partition(|p| regitem(p).is_some());
    // Only when they're all that's picked: Ctrl+A and Delete clears the files, not the Recycle Bin.
    if files.is_empty() {
        for p in &icons {
            if let Some(g) = regitem(p) {
                set_windows_icon_shown(g, false);
            }
        }
    }
    if files.is_empty() {
        done();
        return;
    }
    let owner = owner.0 as isize;
    std::thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let Ok(op) = CoCreateInstance::<_, IFileOperation>(&FileOperation, None, CLSCTX_ALL) else {
            done();
            return;
        };
        // Things in the Recycle Bin go for good (Windows asks first).
        let bin = files.first().is_some_and(|p| in_bin(p));
        let for_good = for_good || bin;
        let mut flags = FOF_NOCONFIRMMKDIR.0;
        if !for_good {
            // To the Recycle Bin, without asking (as Explorer does by default).
            flags |= FOF_ALLOWUNDO.0 | FOFX_RECYCLEONDELETE.0 | FOF_NOCONFIRMATION.0;
        }
        let _ = op.SetOperationFlags(FILEOPERATION_FLAGS(flags));
        let _ = op.SetOwnerWindow(HWND(owner as *mut _));
        let mut n = 0;
        let items: Vec<IShellItem> = if bin {
            bin_items(&files)
        } else {
            files
                .iter()
                .filter_map(|p| SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(p.as_str()), None).ok())
                .collect()
        };
        for item in &items {
            if op.DeleteItem(item, None).is_ok() {
                n += 1;
            }
        }
        let r = op.PerformOperations();
        config::log(&format!("desktop: deleted {n} of {} item(s) (for good: {for_good}): {r:?}", files.len()));
        msg::post(msg::DESK_ICONS, 0, 0);
        done();
    });
}

/// What one delete from Files left behind, for Ctrl+Z (see `delete_tracked`).
pub struct DeleteReport {
    /// It was a Ctrl+Y (doing a delete again), so the redo list stays.
    pub redo: bool,
    /// (where it was, the Recycle Bin's own name for it) for each item that is
    /// now in the Recycle Bin.
    pub recycled: Vec<(String, String)>,
    /// How many went for good (Shift+Delete, too big for the bin, or no bin on that drive).
    pub permanent: usize,
}

static REPORTS: std::sync::Mutex<Vec<DeleteReport>> = std::sync::Mutex::new(Vec::new());

/// What finished deletes left, oldest first. Read after the message `delete_tracked` posts.
pub fn take_delete_reports() -> Vec<DeleteReport> {
    std::mem::take(&mut *REPORTS.lock().unwrap_or_else(|e| e.into_inner()))
}

/// `delete`, then tells the window `notify` (a message with no arguments) what
/// became of each item, so a Recycle Bin delete can be undone: the items that
/// went, found in the Recycle Bin by where they came from.
pub fn delete_tracked(owner: HWND, paths: &[String], for_good: bool, redo: bool, notify: u32) {
    let paths_v: Vec<String> = paths.to_vec();
    let hwnd = owner.0 as isize;
    delete_then(owner, paths, for_good, move || {
        let mut gone = Vec::new();
        for p in &paths_v {
            if regitem(p).is_some() {
                continue;
            }
            if !std::path::Path::new(p).exists() {
                gone.push(p.clone());
            }
        }
        let mut recycled = if for_good || gone.is_empty() { Vec::new() } else { unsafe { bin_lookup(&gone) } };
        // Only what the bin really holds counts as recycled.
        recycled.retain(|(o, _)| gone.iter().any(|g| g.eq_ignore_ascii_case(o)));
        let permanent = gone.len().saturating_sub(recycled.len());
        REPORTS.lock().unwrap_or_else(|e| e.into_inner()).push(DeleteReport { redo, recycled, permanent });
        unsafe {
            let _ = PostMessageW(Some(HWND(hwnd as *mut _)), notify, WPARAM(0), LPARAM(0));
        }
    });
}

/// For each of the paths `originals` that's in the Recycle Bin (the newest
/// copy if it has several): (where it was, the bin's own name for it).
unsafe fn bin_lookup(originals: &[String]) -> Vec<(String, String)> {
    let mut best: std::collections::HashMap<String, (u64, String)> = std::collections::HashMap::new();
    let wants: Vec<String> = originals.iter().map(|p| whole(p)).collect();
    let Ok(folder) = SHGetKnownFolderItem::<IShellItem>(&FOLDERID_RecycleBinFolder, KF_FLAG_DEFAULT, None) else {
        return Vec::new();
    };
    let Ok(list) = folder.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems) else { return Vec::new() };
    loop {
        let mut batch = [None; 1];
        let mut got = 0u32;
        if list.Next(&mut batch, Some(&mut got)).is_err() || got == 0 {
            break;
        }
        let Some(it) = batch[0].take() else { break };
        let text = |kind| it.GetDisplayName(kind).ok().map(|p| p.to_string().unwrap_or_default());
        let name = text(SIGDN_NORMALDISPLAY).unwrap_or_default();
        let (mut orig, mut deleted) = (name.clone(), 0u64);
        if let Ok(i2) = it.cast::<IShellItem2>() {
            if !name.contains('\\') {
                let dir =
                    i2.GetString(&crate::filesio::PKEY_DELETED_FROM).ok().map(|p| p.to_string().unwrap_or_default());
                orig = format!("{}\\{}", dir.unwrap_or_default().trim_end_matches('\\'), name);
            }
            if let Ok(ft) = i2.GetFileTime(&crate::filesio::PKEY_DATE_DELETED) {
                deleted = ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64;
            }
        }
        let bin_path = text(SIGDN_FILESYSPATH).filter(|s| !s.is_empty()).or_else(|| text(SIGDN_DESKTOPABSOLUTEPARSING));
        let Some(bin_path) = bin_path else { continue };
        let orig = orig.trim_end_matches('\\').to_lowercase();
        // (With Windows hiding file extensions the name comes without its own;
        // the bin's name for it always has it.)
        let bare = std::path::Path::new(&bin_path).extension().map(|e| format!("{orig}.{}", e.to_string_lossy().to_lowercase()));
        let Some(key) = std::iter::once(orig).chain(bare).find(|k| wants.contains(k)) else { continue };
        if best.get(&key).is_none_or(|(d, _)| deleted >= *d) {
            best.insert(key, (deleted, bin_path));
        }
    }
    originals
        .iter()
        .zip(&wants)
        .filter_map(|(o, w)| best.get(w).map(|(_, b)| (o.clone(), b.clone())))
        .collect()
}

/// `path` as the Recycle Bin has it, in small letters: its folder's name in
/// full ("RUNNER~1" is short for another). The folder's still there; the file isn't.
unsafe fn whole(path: &str) -> String {
    let path = path.trim_end_matches('\\');
    let Some((dir, name)) = path.rsplit_once('\\') else { return path.to_lowercase() };
    let mut long = vec![0u16; 1024];
    let n = windows::Win32::Storage::FileSystem::GetLongPathNameW(&HSTRING::from(dir), Some(&mut long)) as usize;
    let dir = if (1..long.len()).contains(&n) { String::from_utf16_lossy(&long[..n]) } else { dir.to_string() };
    format!("{}\\{name}", dir.trim_end_matches('\\')).to_lowercase()
}

/// Ctrl+V: what's on the clipboard, into the Desktop folder. On a thread of
/// its own: the shell's paste is the whole copy, however long it takes.
pub fn paste(owner: HWND) {
    if let Some(dir) = user_desktop() {
        paste_into(owner, &dir);
    }
}

/// What's on the clipboard, into folder `dir` (a copy or a move), on a thread of its own.
pub fn paste_into(owner: HWND, dir: &std::path::Path) {
    let owner = owner.0 as isize;
    let dir = dir.to_string_lossy().into_owned();
    crate::shell::off_thread(move || verb(HWND(owner as *mut _), &[dir], "paste", false));
}

/// Shows the shell's own menu for the desktop items `paths` at the pointer, and does what's picked.
///
/// The shell's side (its menu handler, the extensions programs add to it,
/// and the command picked, which can be a long copy) runs off the window
/// thread, so a slow extension never stalls the taskbar: on the process's
/// menu thread, which keeps the shell's handlers warm between menus, or on
/// a thread of its own while that one is busy with a menu already.
pub fn item_menu(owner: HWND, paths: &[String]) {
    let (owner, paths, clicked) = (owner.0 as isize, paths.to_vec(), Instant::now());
    if let Err(MenuJob::Show(owner, paths, clicked)) = menu_job(MenuJob::Show(owner, paths, clicked)) {
        crate::shell::off_thread(move || unsafe {
            if let Some(p) = prepare(&paths) {
                finish(HWND(owner as *mut _), p, clicked, "own thread");
            }
        });
    }
}

/// The right button went down on `paths`: the shell's menu for them is
/// read now, while the button's held, so it's ready to show on release.
pub fn prefetch_menu(paths: Vec<String>) {
    if !paths.is_empty() {
        let _ = menu_job(MenuJob::Prefetch(paths));
    }
}

/// Loads the shell's menu handlers (what programs add to a file's menu:
/// 7-Zip, Defender, NVIDIA, PowerToys...) on the menu thread, `after` the
/// window's come up, so the first right-click doesn't wait for them.
pub fn warm_menus(after: std::time::Duration) {
    crate::named("menu warm-up", move || {
        std::thread::sleep(after);
        let _ = menu_job(MenuJob::Warm);
    });
}

/// What the menu thread is asked to do.
enum MenuJob {
    /// Read the menu for these items ahead of time (the right button's down).
    Prefetch(Vec<String>),
    /// Show the menu for these items (owner window, items, when the click came).
    Show(isize, Vec<String>, Instant),
    /// Load the shell's handlers.
    Warm,
}

/// The process's menu thread: its id, the jobs waiting for it, and whether
/// a menu is up (or about to be), when a second one goes elsewhere.
struct MenuThread {
    tid: u32,
    jobs: std::collections::VecDeque<MenuJob>,
    menu_up: bool,
}
static MENU_THREAD: std::sync::Mutex<Option<MenuThread>> = std::sync::Mutex::new(None);
/// Posted to the menu thread: there's a job waiting.
const MENU_JOB: u32 = WM_APP + 7;

/// Hands `job` to the menu thread (started the first time); gives it back
/// when the thread is busy showing a menu.
fn menu_job(job: MenuJob) -> std::result::Result<(), MenuJob> {
    let mut t = MENU_THREAD.lock().unwrap_or_else(|e| e.into_inner());
    if t.is_none() {
        *t = start_menu_thread();
    }
    let Some(mt) = t.as_mut() else { return Err(job) };
    if mt.menu_up {
        return Err(job);
    }
    if matches!(job, MenuJob::Show(..)) {
        mt.menu_up = true;
    }
    mt.jobs.push_back(job);
    let tid = mt.tid;
    drop(t);
    unsafe {
        let _ = PostThreadMessageW(tid, MENU_JOB, WPARAM(0), LPARAM(0));
    }
    Ok(())
}

fn start_menu_thread() -> Option<MenuThread> {
    let (tx, rx) = std::sync::mpsc::channel();
    crate::named("shell menus", move || unsafe {
        use windows::Win32::System::Threading::GetCurrentThreadId;
        // OLE, not only COM: the clipboard and drag and drop need it.
        let _ = OleInitialize(None);
        let mut m = MSG::default();
        // The thread's message queue, before anyone posts to it.
        let _ = PeekMessageW(&mut m, None, 0, 0, PM_NOREMOVE);
        let _ = tx.send(GetCurrentThreadId());
        let mut ready: Option<Prepared> = None;
        // Windows a command leaves open on this thread (a Properties box,
        // an extension's dialog) are kept going by this loop, as
        // Explorer's threads do, and the next menu doesn't wait for them.
        while GetMessageW(&mut m, None, 0, 0).0 > 0 {
            if m.hwnd.is_invalid() && m.message == MENU_JOB {
                loop {
                    let job =
                        MENU_THREAD.lock().unwrap_or_else(|e| e.into_inner()).as_mut().and_then(|t| t.jobs.pop_front());
                    let Some(job) = job else { break };
                    run_menu_job(job, &mut ready);
                }
                continue;
            }
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    });
    let tid = rx.recv_timeout(std::time::Duration::from_secs(2)).ok()?;
    Some(MenuThread { tid, jobs: Default::default(), menu_up: false })
}

unsafe fn run_menu_job(job: MenuJob, ready: &mut Option<Prepared>) {
    match job {
        MenuJob::Prefetch(paths) => {
            if !ready.as_ref().is_some_and(|p| p.paths == paths && p.made.elapsed().as_secs() < 5) {
                *ready = None;
                *ready = prepare(&paths);
            }
        }
        MenuJob::Show(owner, paths, clicked) => {
            let early = ready.take().filter(|p| p.paths == paths && p.made.elapsed().as_secs() < 5);
            let (p, how) = match early {
                Some(p) => (Some(p), "read on press"),
                None => (prepare(&paths), "read on release"),
            };
            if let Some(p) = p {
                finish(HWND(owner as *mut _), p, clicked, how);
            }
            if let Some(t) = MENU_THREAD.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                t.menu_up = false;
            }
        }
        MenuJob::Warm => {
            let started = Instant::now();
            // An app (Cascade itself) and a folder (its own): between them,
            // the handlers every file, every app and every folder gets.
            let exe = std::env::current_exe().ok();
            let dir = exe.as_ref().and_then(|e| e.parent().map(|d| d.to_path_buf()));
            for p in [exe, dir].into_iter().flatten() {
                let _ = prepare(&[p.to_string_lossy().into_owned()]);
            }
            config::log(&format!("menus: shell menu handlers loaded in {} ms", started.elapsed().as_millis()));
        }
    }
}

/// What the window thread, showing a shell menu, tells the menu's thread.
enum MenuAsk {
    /// A submenu was opened: read it (its key, see `menu::Item::lazy`) and send it back.
    Fill(usize, std::sync::mpsc::Sender<Vec<crate::menu::Entry>>),
    /// The menu's gone: what was picked (0 for nothing).
    Picked(usize),
}

/// A menu waiting for the window thread to show it, and where to send the pick.
type Asking = (Vec<crate::menu::Entry>, std::sync::mpsc::Sender<MenuAsk>, Instant);
static ASKING: std::sync::Mutex<Option<Asking>> = std::sync::Mutex::new(None);

/// Has the window thread show `entries` at the pointer and waits for the
/// pick, reading each submenu with `fill` as it's opened (the shell's menu
/// handler lives on this thread, so its submenus are filled here).
fn ask_ui(
    entries: Vec<crate::menu::Entry>,
    clicked: Instant,
    fill: &mut dyn FnMut(usize) -> Vec<crate::menu::Entry>,
) -> usize {
    let (tx, rx) = std::sync::mpsc::channel();
    *ASKING.lock().unwrap_or_else(|e| e.into_inner()) = Some((entries, tx, clicked));
    if !msg::post(msg::DESK_MENU_SHOW, 0, 0) {
        return 0;
    }
    // Windows an earlier command left open on this thread (a Properties
    // box) keep being handled while the menu is up.
    let mut m = MSG::default();
    loop {
        match rx.try_recv() {
            Ok(MenuAsk::Fill(key, reply)) => {
                let _ = reply.send(fill(key));
            }
            Ok(MenuAsk::Picked(id)) => return id,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => return 0,
            Err(std::sync::mpsc::TryRecvError::Empty) => unsafe {
                MsgWaitForMultipleObjects(None, false, 15, QS_ALLINPUT);
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                    // The menu thread's own "job waiting" note: its jobs are
                    // taken up once this menu's done.
                    if m.hwnd.is_invalid() && m.message == MENU_JOB {
                        continue;
                    }
                    let _ = TranslateMessage(&m);
                    DispatchMessageW(&m);
                }
            },
        }
    }
}

/// For `msg::DESK_MENU_SHOW`, on the window thread: shows the waiting menu.
pub fn show_asked(owner: HWND) {
    let Some((entries, tx, clicked)) = ASKING.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
    config::log(&format!("menus: menu up {} ms after the click", clicked.elapsed().as_millis()));
    let asks = tx.clone();
    let id = crate::menu::show_filled(owner, entries, crate::menu::Place::Cursor, move |key| {
        let (reply, got) = std::sync::mpsc::channel();
        if asks.send(MenuAsk::Fill(key, reply)).is_err() {
            return Vec::new();
        }
        wait_for_sub(&got)
    });
    let _ = tx.send(MenuAsk::Picked(id));
}

/// Waits (a few seconds at most) for a submenu the menu's thread is reading.
/// Messages other windows send this thread are handled meanwhile: a shell
/// extension that talks to the window that owns the menu would otherwise
/// hang until the wait ran out.
fn wait_for_sub(got: &std::sync::mpsc::Receiver<Vec<crate::menu::Entry>>) -> Vec<crate::menu::Entry> {
    use std::sync::mpsc::TryRecvError;
    let start = Instant::now();
    let mut m = MSG::default();
    loop {
        match got.try_recv() {
            Ok(entries) => return entries,
            Err(TryRecvError::Disconnected) => return Vec::new(),
            Err(TryRecvError::Empty) if start.elapsed().as_secs() >= 4 => {
                config::log("desktop: a submenu took too long to read; shown empty");
                return Vec::new();
            }
            Err(TryRecvError::Empty) => unsafe {
                MsgWaitForMultipleObjects(None, false, 10, QS_SENDMESSAGE);
                let _ = PeekMessageW(&mut m, None, 0, 0, PM_NOREMOVE | PM_QS_SENDMESSAGE);
            },
        }
    }
}

/// The id of the Eject Cascade adds when the shell's menu has none.
const EJECT_ID: usize = 0x7FFF_FFE8;

/// The first id the shell's menu uses.
const FIRST: u32 = 1;

/// A shell menu read and waiting to be shown.
struct Prepared {
    paths: Vec<String>,
    cm: IContextMenu,
    menu: HMENU,
    entries: Vec<crate::menu::Entry>,
    /// Its submenus, not read yet: handle to place in their menu.
    subs: std::collections::HashMap<usize, u32>,
    made: Instant,
    bind_ms: u128,
    query_ms: u128,
}

impl std::ops::Drop for Prepared {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyMenu(self.menu);
        }
    }
}

/// Reads the shell's menu for `paths`. Its submenus (Open with, Send to,
/// and the extensions') are filled by the shell only when one is opened,
/// as in Explorer.
unsafe fn prepare(paths: &[String]) -> Option<Prepared> {
    let started = Instant::now();
    let cm = context_menu(paths)?;
    let menu = CreatePopupMenu().ok()?;
    let bound = started.elapsed();
    if cm.QueryContextMenu(menu, 0, FIRST, 0x7FFF, CMF_NORMAL | CMF_CANRENAME).is_err() {
        let _ = DestroyMenu(menu);
        return None;
    }
    let queried = started.elapsed();
    let mut subs = std::collections::HashMap::new();
    let entries = crate::menu::from_hmenu_lazy(menu, &mut |sub, i| {
        subs.insert(sub.0 as usize, i);
    });
    Some(Prepared {
        paths: paths.to_vec(),
        cm,
        menu,
        entries,
        subs,
        made: Instant::now(),
        bind_ms: bound.as_millis(),
        query_ms: (queried - bound).as_millis(),
    })
}

/// Shows the menu `p` and does what's picked.
unsafe fn finish(owner: HWND, p: Prepared, clicked: Instant, how: &str) {
    {
        let paths = &p.paths[..];
        let cm = &p.cm;
        let cm2 = cm.cast::<IContextMenu2>().ok();
        let mut subs = p.subs.clone();
        let entries = p.entries.clone();
        let mut texts = crate::menu::texts(&entries);
        let mut shown = crate::menu::compact(entries);
        crate::bulkrename::add_to_menu(&mut shown);
        crate::archive::add_to_menu(&mut shown, paths);
        // A drive that can be ejected always has Eject, if the shell's menu left it out.
        let drive = (paths.len() == 1).then(|| crate::eject::letter_of_root(&paths[0])).flatten();
        if drive.is_some_and(crate::eject::can_eject)
            && !shown.iter().any(|e| matches!(e, crate::menu::Entry::Item(i) if i.text.eq_ignore_ascii_case("eject")))
        {
            let at = shown
                .iter()
                .rposition(|e| matches!(e, crate::menu::Entry::Item(i) if i.text.eq_ignore_ascii_case("properties")))
                .map_or(shown.len(), |p| p.saturating_sub(1));
            shown.insert(
                at,
                crate::menu::Entry::Item(crate::menu::Item {
                    id: EJECT_ID,
                    text: "Eject".into(),
                    enabled: true,
                    ..Default::default()
                }),
            );
        }
        config::log(&format!(
            "menus: menu for {} item(s) ready {} ms after the click ({how}; handler {} ms, its menu {} ms; {})",
            paths.len(),
            clicked.elapsed().as_millis(),
            p.bind_ms,
            p.query_ms,
            paths
                .first()
                .and_then(|f| std::path::Path::new(f).extension())
                .map_or_else(|| "no extension".to_string(), |e| format!(".{}", e.to_string_lossy().to_lowercase())),
        ));
        let id = ask_ui(shown, clicked, &mut |key| {
            let Some(&i) = subs.get(&key) else { return Vec::new() };
            let sub = HMENU(key as *mut _);
            let t = Instant::now();
            if let Some(c) = &cm2 {
                let _ = c.HandleMenuMsg(WM_INITMENUPOPUP, WPARAM(key), LPARAM(i as isize));
            }
            let mut found = Vec::new();
            let got = crate::menu::from_hmenu_lazy(sub, &mut |s, j| found.push((s.0 as usize, j)));
            subs.extend(found);
            // What a pick in it was (Choose another app...) is told by its words.
            texts.extend(crate::menu::texts(&got));
            let ms = t.elapsed().as_millis();
            if ms >= 150 {
                config::log(&format!("desktop: a submenu took {ms} ms to read"));
            }
            got
        }) as u32;
        if id as usize == EJECT_ID {
            if let Some(letter) = drive {
                crate::eject::start(owner, letter);
            }
            return;
        }
        let mut buf = [0u8; 64];
        let verb_ok = (FIRST..0x8000).contains(&id)
            && cm
                .GetCommandString(
                    (id - FIRST) as usize,
                    GCS_VERBA,
                    None,
                    windows::core::PSTR(buf.as_mut_ptr()),
                    buf.len() as u32,
                )
                .is_ok();
        let is = |v: &[u8]| verb_ok && buf.starts_with(v);
        // Rename only works in a folder view: the desktop does it itself (F2).
        if is(b"rename\0") {
            msg::post(msg::DESK_RENAME, 0, 0);
            return;
        }
        // "Choose another app" (or a lone "Open with..."): without Explorer
        // Windows' box lands in a corner of the screen, so Cascade's own.
        let text = texts
            .iter()
            .find(|(i, _)| *i == id as usize)
            .map(|(_, t)| t.replace('&', "").trim_end_matches(['.', '\u{2026}']).trim().to_lowercase())
            .unwrap_or_default();
        // Eject: Cascade's own, which tells what's holding the drive when it's busy.
        if (is(b"eject\0") || text == "eject") && paths.len() == 1 {
            if let Some(letter) = crate::eject::letter_of_root(&paths[0]) {
                crate::eject::start(owner, letter);
                return;
            }
        }
        let open_as = is(b"openas\0") || text.starts_with("choose another app") || text == "open with";
        if open_as && paths.len() == 1 && crate::openwith::wanted() {
            crate::openwith::pick(Some(owner), &paths[0]);
            return;
        }
        // Rename in bulk: Cascade's own window, which tells the one that opened it what it did.
        if id as usize == crate::bulkrename::MENU_ID {
            crate::bulkrename::start(owner, paths);
            return;
        }
        // Compress to ZIP file, Extract all: Windows 11's own, done here.
        if id as usize == crate::archive::ZIP_ID {
            crate::archive::compress(paths);
            return;
        }
        if id as usize == crate::archive::UNZIP_ID {
            if let Some(z) = paths.first() {
                crate::archive::extract(z);
            }
            return;
        }
        // The shell's Delete expects Explorer's view to carry it out: Cascade does it.
        if is(b"delete\0") {
            use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_SHIFT};
            delete(owner, paths, GetAsyncKeyState(VK_SHIFT.0 as i32) < 0);
            return;
        }
        if id >= FIRST {
            let info = CMINVOKECOMMANDINFO {
                cbSize: std::mem::size_of::<CMINVOKECOMMANDINFO>() as u32,
                hwnd: owner,
                // The command's number, passed as the verb's "pointer".
                lpVerb: PCSTR(std::ptr::without_provenance((id - FIRST) as usize)),
                nShow: SW_SHOWNORMAL.0,
                ..Default::default()
            };
            let r = cm.InvokeCommand(&info);
            config::log(&format!("desktop: menu command {} on {} item(s): {r:?}", id - FIRST, paths.len()));
            // Copy and Cut leave the files on the clipboard from this thread,
            // which is about to end: hand them to Windows to keep.
            if is(b"copy\0") || is(b"cut\0") {
                let _ = OleFlushClipboard();
            }
        }
        msg::post(msg::DESK_ICONS, 0, 0);
    }
}

impl DeskIcons {
    /// Starts renaming the selected icon (the menu's Rename).
    pub fn rename_selected(&mut self) {
        if let Some(i) =
            self.anchor.filter(|&a| self.sel.get(a) == Some(&true)).or_else(|| self.sel.iter().position(|s| *s))
        {
            self.rename(i);
        }
    }
}

/// What the desktop's menu just made, to select and rename once it's read.
static MADE: std::sync::Mutex<Option<(PathBuf, Instant)>> = std::sync::Mutex::new(None);

/// A free name on the desktop: "New folder", then "New folder (2)" and on.
pub(crate) fn free_name(dir: &std::path::Path, stem: &str, ext: &str) -> Option<PathBuf> {
    (1..1000)
        .map(|n| if n == 1 { format!("{stem}{ext}") } else { format!("{stem} ({n}){ext}") })
        .map(|f| dir.join(f))
        .find(|p| !p.exists())
}

fn made(path: PathBuf, ok: bool) {
    config::log(&format!("desktop: made {} ({ok})", path.display()));
    if ok {
        if let Some(at) = *MENU_AT.lock().unwrap_or_else(|e| e.into_inner()) {
            put_at(&[path.to_string_lossy().into_owned()], at);
        }
        *MADE.lock().unwrap_or_else(|e| e.into_inner()) = Some((path, Instant::now()));
        msg::post(msg::DESK_ICONS, 0, 0);
    }
}

/// Makes a new folder on the desktop, ready to name.
pub fn new_folder() {
    let Some(path) = user_desktop().and_then(|d| free_name(&d, "New folder", "")) else { return };
    let ok = std::fs::create_dir(&path).is_ok();
    made(path, ok);
}

/// Makes a new, empty text document on the desktop, ready to name.
pub fn new_text_document() {
    let Some(path) = user_desktop().and_then(|d| free_name(&d, "New Text Document", ".txt")) else { return };
    let ok = std::fs::write(&path, b"").is_ok();
    made(path, ok);
}

/// Windows' Create Shortcut wizard, making it on the desktop.
pub fn new_shortcut() {
    if let Some(dir) = user_desktop() {
        let args = format!("appwiz.cpl,NewLinkHere {}\\", dir.display());
        crate::shell::launch("rundll32.exe", &args, false);
    }
}

/// Whether there are files on the clipboard to paste.
pub fn can_paste() -> bool {
    use windows::Win32::System::DataExchange::IsClipboardFormatAvailable;
    const CF_HDROP: u32 = 15;
    unsafe { IsClipboardFormatAvailable(CF_HDROP).is_ok() }
}

/// Paste shortcut: shortcuts to what's on the clipboard, on the desktop.
/// Paste shortcut: a shortcut on the desktop to each file on the clipboard
/// ("Name - Shortcut", as Explorer names them), on a thread of its own.
pub fn paste_shortcut(_owner: HWND) {
    if let Some(dir) = user_desktop() {
        paste_shortcut_into(dir);
    }
}

/// Shortcuts to what's on the clipboard, in folder `dir`.
pub fn paste_shortcut_into(dir: PathBuf) {
    crate::shell::off_thread(move || unsafe {
        let Ok(data) = OleGetClipboard() else { return };
        for f in crate::drop::files(&data) {
            let target = PathBuf::from(&f);
            let stem = target.file_stem().or(target.file_name()).map(|s| s.to_string_lossy().into_owned());
            let Some(path) = free_name(&dir, &format!("{} - Shortcut", stem.unwrap_or_default()), ".lnk") else {
                continue;
            };
            let Ok(link) = CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER) else { return };
            let ok = link.SetPath(&HSTRING::from(f.as_str())).is_ok()
                && link.cast::<IPersistFile>().and_then(|p| p.Save(&HSTRING::from(path.as_os_str()), true)).is_ok();
            config::log(&format!("desktop: shortcut to {f}: {ok}"));
        }
        msg::post(msg::DESK_ICONS, 0, 0);
    });
}

// ------------------------------------------------------------ dropping --

#[implement(IDropTarget)]
struct Drop;

fn effect(out: *mut DROPEFFECT, e: DROPEFFECT) {
    if let Some(o) = unsafe { out.as_mut() } {
        *o = e;
    }
}

/// Move within a drive, copy across drives, as Explorer does (Ctrl: always copy).
fn how(keys: MODIFIERKEYS_FLAGS, first: Option<&str>) -> DROPEFFECT {
    const MK_CONTROL: u32 = 0x8;
    let Some(dir) = user_desktop() else { return DROPEFFECT_NONE };
    if keys.0 & MK_CONTROL != 0 {
        return DROPEFFECT_COPY;
    }
    let drive = |p: &str| p.get(..2).map(str::to_ascii_lowercase);
    match first {
        Some(f) if drive(f) == drive(&dir.to_string_lossy()) => DROPEFFECT_MOVE,
        _ => DROPEFFECT_COPY,
    }
}

impl IDropTarget_Impl for Drop_Impl {
    fn DragEnter(
        &self,
        data: Ref<IDataObject>,
        keys: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        out: *mut DROPEFFECT,
    ) -> Result<()> {
        let files = data.ok().map(crate::drop::files).unwrap_or_default();
        effect(out, if files.is_empty() { DROPEFFECT_NONE } else { how(keys, files.first().map(String::as_str)) });
        Ok(())
    }

    fn DragOver(&self, keys: MODIFIERKEYS_FLAGS, _: &POINTL, out: *mut DROPEFFECT) -> Result<()> {
        effect(out, how(keys, None));
        Ok(())
    }

    fn DragLeave(&self) -> Result<()> {
        Ok(())
    }

    fn Drop(&self, data: Ref<IDataObject>, keys: MODIFIERKEYS_FLAGS, pt: &POINTL, out: *mut DROPEFFECT) -> Result<()> {
        let files = data.ok().map(crate::drop::files).unwrap_or_default();
        let Some(dir) = user_desktop() else { return Ok(()) };
        // Files already on the desktop dropped back on it: nothing to do.
        let files: Vec<String> =
            files.into_iter().filter(|f| PathBuf::from(f).parent() != Some(dir.as_path())).collect();
        if files.is_empty() {
            effect(out, DROPEFFECT_NONE);
            return Ok(());
        }
        let e = how(keys, files.first().map(String::as_str));
        effect(out, e);
        put_at(&files, POINT { x: pt.x, y: pt.y });
        // Windows' own copy (or move), with its progress and "replace?" boxes, on a thread of its own.
        std::thread::spawn(move || unsafe {
            let from: Vec<u16> = files.iter().flat_map(|f| f.encode_utf16().chain([0])).chain([0]).collect();
            let to: Vec<u16> = dir.as_os_str().to_string_lossy().encode_utf16().chain([0, 0]).collect();
            let mut op = SHFILEOPSTRUCTW {
                wFunc: if e == DROPEFFECT_MOVE { FO_MOVE } else { FO_COPY },
                pFrom: windows::core::PCWSTR(from.as_ptr()),
                pTo: windows::core::PCWSTR(to.as_ptr()),
                fFlags: FOF_ALLOWUNDO.0 as u16,
                ..Default::default()
            };
            let r = SHFileOperationW(&mut op);
            config::log(&format!("desktop: dropped {} item(s) (result {r})", files.len()));
        });
        Ok(())
    }
}

/// Makes `hwnd` (the desktop's windows) take dropped files.
pub fn register_drop(hwnd: HWND) {
    let target: IDropTarget = Drop.into();
    unsafe {
        let _ = RegisterDragDrop(hwnd, &target);
    }
}

pub fn revoke_drop(hwnd: HWND) {
    unsafe {
        let _ = RevokeDragDrop(hwnd);
    }
}
