//! The mouse pointer in Cascade's look, everywhere in Windows: its own
//! pointers in any colour (`draw`), or a downloaded pack (`pack`).
//!
//! It's Windows' own setting that does it (`Control Panel\Cursors`, what
//! Mouse properties > Pointers writes), so apps need nothing done to them
//! and the pointers stay between sign-ins without Cascade running. What was
//! there before is kept (`state.txt`) and put back when Cascade's pointers
//! are turned off. If they're changed in Windows instead, Cascade lets go
//! at its next start and leaves them be.
//!
//! In `%APPDATA%\Cascade\cursors`: `drawn` (the files Windows loads for
//! Cascade's own), and `packs\<name>`, each file named after its pointer.

pub mod draw;
mod pack;

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, BITMAPINFO, BITMAPINFOHEADER,
    DIB_RGB_COLORS, HGDIOBJ,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::HKEY_CURRENT_USER;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::config::{self, Config};
use crate::winset::{del_reg_value, reg_dword, reg_text, set_reg_dword, set_reg_text};
use draw::{Finish, Role, Shape, Style, ROLES};

const KEY: &str = "Control Panel\\Cursors";
/// Says which kind of scheme the pointers are from (0: none, 1: one of the
/// user's, 2: Windows').
const SOURCE: &str = "Scheme Source";
/// Goes up when the drawing changes, so the files are made again.
const DRAWING: u32 = 1;

fn dir() -> PathBuf {
    config::dir().join("cursors")
}

fn packs_dir() -> PathBuf {
    dir().join("packs")
}

/// Which pointers to use.
#[derive(Clone, PartialEq, Debug)]
enum Want {
    /// Windows' (or whatever was there before Cascade's).
    Windows,
    Drawn(Style),
    /// A pack, by its folder's name.
    Pack(String),
}

impl Want {
    fn of(cfg: &Config) -> Want {
        match cfg.cursor_style.as_str() {
            "pack" if !cfg.cursor_pack.is_empty() => Want::Pack(cfg.cursor_pack.clone()),
            _ => style_of(&|k| cfg.get(k)).map_or(Want::Windows, Want::Drawn),
        }
    }

    /// Tells one look from another (and from the last one put on).
    fn key(&self) -> String {
        match self {
            Want::Windows => String::new(),
            Want::Drawn(s) => format!(
                "drawn {DRAWING} {:?} {:?} {:06X} {} {:06X}",
                s.shape, s.finish, s.fill, s.edge, s.mark
            ),
            Want::Pack(name) => format!("pack {name}"),
        }
    }
}

/// The look the settings ask for, if it's one Cascade draws.
pub fn style_of(get: &dyn Fn(&str) -> String) -> Option<Style> {
    let shape = Shape::parse(&get("cursor_style"))?;
    let accent = crate::theme::accent_rgb();
    let fill = match get("cursor_colour").as_str() {
        "light" => 0xFFFFFF,
        "accent" => accent,
        "custom" => crate::theme::parse_accent(&get("cursor_custom")).unwrap_or(accent),
        _ => 0x111111,
    };
    let edge = match get("cursor_edge").as_str() {
        "thin" => 0.7,
        "thick" => 2.0,
        _ => 1.1,
    };
    let mut s =
        Style { shape, finish: Finish::parse(&get("cursor_finish")).unwrap_or(Finish::Solid), fill, edge, mark: accent };
    // On the accent colour (or one near it) the busy ring's moving part has to be another.
    let far = |shift: u32| (((fill >> shift) & 0xFF) as i32 - ((accent >> shift) & 0xFF) as i32).abs();
    if far(16) + far(8) + far(0) < 150 {
        s.mark = s.edge_colour();
    }
    Some(s)
}

// ----------------------------------------------------------- putting on --

/// What was asked for last, so settings that have nothing to do with the pointer change nothing.
static ASKED: Mutex<Option<Want>> = Mutex::new(None);
/// Counts what's asked: one that's been overtaken is skipped.
static TURN: AtomicU64 = AtomicU64::new(0);
static BUSY: Mutex<()> = Mutex::new(());

/// Follows the settings (`cursor_*`, and the accent colour). Quick when
/// nothing about the pointer changed; the work is done on a thread.
pub fn configure(cfg: &Config) {
    let want = Want::of(cfg);
    let mut asked = ASKED.lock().unwrap_or_else(|e| e.into_inner());
    if asked.as_ref() == Some(&want) {
        return;
    }
    let first = asked.is_none();
    *asked = Some(want.clone());
    drop(asked);
    let turn = TURN.fetch_add(1, Ordering::SeqCst) + 1;
    let _ = std::thread::Builder::new().name("cursors".into()).spawn(move || {
        let _one = BUSY.lock().unwrap_or_else(|e| e.into_inner());
        if TURN.load(Ordering::SeqCst) == turn {
            apply(&want, first);
        }
    });
}

/// What Cascade put on, and what was there before it.
#[derive(Default, Debug, PartialEq)]
struct State {
    /// `Want::key` of what's on.
    on: String,
    /// The registry's values from before (None: there was no such value).
    before: Vec<(String, Option<String>)>,
    source: Option<u32>,
}

impl State {
    fn path() -> PathBuf {
        dir().join("state.txt")
    }

    fn parse(text: &str) -> State {
        let mut s = State::default();
        for l in text.lines() {
            let mut f = l.splitn(3, '\t');
            match (f.next(), f.next(), f.next()) {
                (Some("on"), Some(k), _) => s.on = k.into(),
                (Some("source"), Some(v), _) => s.source = v.parse().ok(),
                (Some("was"), Some(n), v) => s.before.push((n.into(), v.map(str::to_string))),
                _ => {}
            }
        }
        s
    }

    fn text(&self) -> String {
        let mut t = format!("on\t{}\n", self.on);
        if let Some(v) = self.source {
            t += &format!("source\t{v}\n");
        }
        for (n, v) in &self.before {
            t += &match v {
                Some(v) => format!("was\t{n}\t{v}\n"),
                None => format!("was\t{n}\n"),
            };
        }
        t
    }

    fn load() -> State {
        std::fs::read_to_string(Self::path()).map(|t| Self::parse(&t)).unwrap_or_default()
    }

    fn save(&self) {
        let _ = std::fs::create_dir_all(dir());
        if let Err(e) = std::fs::write(Self::path(), self.text()) {
            config::log(&format!("cursors: can't save what was there before: {e}"));
        }
    }
}

/// The registry's values: the scheme's name, then each pointer's file.
fn names() -> impl Iterator<Item = &'static str> {
    std::iter::once("").chain(ROLES.iter().map(|r| r.name()))
}

fn read_now() -> State {
    State {
        on: String::new(),
        before: names().map(|n| (n.to_string(), reg_text(HKEY_CURRENT_USER, KEY, n))).collect(),
        source: reg_dword(HKEY_CURRENT_USER, KEY, SOURCE),
    }
}

/// Whether Windows' pointers now are ones Cascade put there.
fn ours(now: &State) -> bool {
    let home = dir().to_string_lossy().to_lowercase();
    now.before.iter().any(|(_, v)| v.as_ref().is_some_and(|v| v.to_lowercase().starts_with(&home)))
}

/// Windows' own file for a pointer, as its default scheme has it.
fn windows_path(role: Role) -> String {
    role.windows_file().map_or(String::new(), |f| format!("%SystemRoot%\\cursors\\{f}"))
}

fn windows_default() -> State {
    State {
        on: String::new(),
        before: std::iter::once((String::new(), Some("Windows Default".to_string())))
            .chain(ROLES.iter().map(|r| (r.name().to_string(), Some(windows_path(*r)))))
            .collect(),
        source: Some(2),
    }
}

fn write_values(values: &[(String, Option<String>)], source: Option<u32>) -> bool {
    let mut ok = true;
    for (n, v) in values {
        match v {
            Some(v) if v.contains('%') => ok &= set_reg_expand(n, v),
            Some(v) => ok &= set_reg_text(HKEY_CURRENT_USER, KEY, n, v),
            None => del_reg_value(HKEY_CURRENT_USER, KEY, n),
        }
    }
    match source {
        Some(v) => ok &= set_reg_dword(HKEY_CURRENT_USER, KEY, SOURCE, v),
        None => del_reg_value(HKEY_CURRENT_USER, KEY, SOURCE),
    }
    // Every app's pointers change at once.
    unsafe { ok & SystemParametersInfoW(SPI_SETCURSORS, 0, None, SPIF_SENDCHANGE).is_ok() }
}

/// A path with `%names%` in it (REG_EXPAND_SZ).
fn set_reg_expand(name: &str, text: &str) -> bool {
    use windows::Win32::System::Registry::{RegSetKeyValueW, REG_EXPAND_SZ};
    let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(KEY),
            &HSTRING::from(name),
            REG_EXPAND_SZ.0,
            Some(wide.as_ptr() as *const c_void),
            (wide.len() * 2) as u32,
        )
        .is_ok()
    }
}

/// The file Cascade has for a pointer in `folder`, if there's one.
fn file_in(folder: &Path, role: Role) -> Option<PathBuf> {
    ["cur", "ani"].iter().map(|e| folder.join(format!("{}.{e}", role.name()))).find(|p| p.is_file())
}

fn folder_of(want: &Want) -> PathBuf {
    match want {
        Want::Pack(name) => packs_dir().join(name),
        _ => dir().join("drawn"),
    }
}

/// Puts `want` on (`first`: Cascade is only starting, nobody asked).
fn apply(want: &Want, first: bool) {
    let now = read_now();
    let mine = ours(&now);
    let mut state = State::load();
    if *want == Want::Windows {
        if mine {
            let back = if state.before.is_empty() { windows_default() } else { state };
            let ok = write_values(&back.before, back.source);
            config::log(&format!("cursors: Windows' own put back ({})", if ok { "ok" } else { "failed" }));
        }
        let _ = std::fs::remove_file(State::path());
        let _ = std::fs::remove_dir_all(dir().join("drawn"));
        crate::winset::changed();
        return;
    }
    let folder = folder_of(want);
    if first && !mine && !state.on.is_empty() {
        // Picked in Windows since: theirs stay.
        config::log("cursors: changed in Windows, so Cascade's are off");
        let _ = std::fs::remove_file(State::path());
        Config::set("cursor_style", "windows");
        crate::msg::post(crate::msg::RELOAD, 0, 0);
        return;
    }
    if first && state.on == want.key() && file_in(&folder, Role::Arrow).is_some() {
        return;
    }
    if let Want::Drawn(style) = want {
        if let Err(e) = write_files(&folder, style) {
            config::log(&format!("cursors: can't write the pointers: {e}"));
            return;
        }
    } else if file_in(&folder, Role::Arrow).is_none() {
        config::log(&format!("cursors: no pack in {}", folder.display()));
        return;
    }
    if !mine {
        state = now;
    }
    // Kept before anything is changed, and marked as on once it is.
    state.on = String::new();
    state.save();
    let mut values = vec![(String::new(), Some("Cascade".to_string()))];
    for r in ROLES {
        // A pointer the pack doesn't have is Windows' own.
        let path = file_in(&folder, r).map_or_else(|| windows_path(r), |p| p.to_string_lossy().into_owned());
        values.push((r.name().into(), Some(path)));
    }
    let ok = write_values(&values, Some(1));
    state.on = want.key();
    state.save();
    config::log(&format!("cursors: {} ({})", want.key(), if ok { "ok" } else { "failed" }));
    crate::winset::changed();
}

fn write_files(folder: &Path, style: &Style) -> std::io::Result<()> {
    std::fs::create_dir_all(folder)?;
    for r in ROLES {
        let (ext, bytes) = draw::file(r, style);
        std::fs::write(folder.join(format!("{}.{ext}", r.name())), bytes)?;
    }
    Ok(())
}

// ---------------------------------------------------------------- packs --

/// The packs there are, by name.
fn packs() -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(packs_dir())
        .map(|d| {
            d.flatten().filter(|e| e.path().is_dir()).map(|e| e.file_name().to_string_lossy().into_owned()).collect()
        })
        .unwrap_or_default();
    out.sort_by_key(|n| n.to_lowercase());
    out
}

/// The pack in use's name, for its row in Settings.
pub fn pack_label(cfg: &Config) -> String {
    if cfg.cursor_style == "pack" && !cfg.cursor_pack.is_empty() {
        cfg.cursor_pack.clone()
    } else {
        "None".into()
    }
}

/// The menu of packs: one to use, add or remove (see `winset::queue`).
pub fn pick_pack(owner: HWND) {
    use crate::menu::{check, item, show, Entry, Place};
    const NONE: usize = 1;
    const ADD: usize = 2;
    const REMOVE: usize = 3;
    let cfg = Config::load();
    let on = (cfg.cursor_style == "pack").then_some(cfg.cursor_pack.clone()).filter(|p| !p.is_empty());
    let packs = packs();
    let mut entries = vec![check(NONE, "None", on.is_none())];
    entries.extend(packs.iter().enumerate().map(|(i, n)| check(10 + i, n.as_str(), on.as_ref() == Some(n))));
    entries.push(Entry::Separator);
    entries.push(item(ADD, "Add a pack\u{2026}"));
    if let Some(n) = &on {
        entries.push(item(REMOVE, format!("Remove {n}")));
    }
    match show(owner, entries, Place::Cursor) {
        0 => return,
        ADD => return add_pack(),
        n @ (NONE | REMOVE) => {
            if on.is_some() {
                Config::set("cursor_style", "windows");
            }
            if let (REMOVE, Some(name)) = (n, on) {
                Config::set("cursor_pack", "");
                std::thread::spawn(move || {
                    let _one = BUSY.lock().unwrap_or_else(|e| e.into_inner());
                    let _ = std::fs::remove_dir_all(packs_dir().join(name));
                });
            }
        }
        n => {
            let Some(name) = packs.get(n - 10) else { return };
            use_pack(name);
        }
    }
    crate::msg::post(crate::msg::RELOAD, 0, 0);
}

fn use_pack(name: &str) {
    Config::set("cursor_pack", name);
    Config::set("cursor_style", "pack");
}

/// Asks for a pack, and puts it on.
fn add_pack() {
    std::thread::spawn(|| {
        let _ = unsafe {
            windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED)
        };
        let kinds = [("Cursor packs", "*.zip;*.inf;*.cur;*.ani")];
        let Some(path) = crate::shell::choose_file("Choose a cursor pack (a .zip, or any file in it)", &kinds) else {
            return;
        };
        let added = import(&path);
        config::log(&format!("cursors: {} added {added:?}", path.display()));
        match added.first() {
            Some(name) => {
                use_pack(name);
                // One that was already on, added again: its files are new.
                *ASKED.lock().unwrap_or_else(|e| e.into_inner()) = Some(Want::Windows);
                crate::msg::post(crate::msg::RELOAD, 0, 0);
            }
            None => crate::winset::tell(format!(
                "There are no pointers Windows can use in {}.\n\nA pack is a .zip or folder of .cur and .ani files, \
                 usually with an .inf that says which is which.",
                path.file_name().unwrap_or_default().to_string_lossy()
            )),
        }
    });
}

/// The files a pack can have in `folder` and up to `depth` folders into it.
fn pack_files(folder: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(d) = std::fs::read_dir(folder) else { return };
    for e in d.flatten() {
        let (path, kind) = (e.path(), e.file_type());
        if kind.as_ref().is_ok_and(|k| k.is_dir()) {
            if depth > 0 {
                pack_files(&path, depth - 1, out);
            }
        } else if out.len() < 4000 && (is(&path, "cur") || is(&path, "ani") || is(&path, "inf")) {
            out.push(path);
        }
    }
}

fn is(path: &Path, ext: &str) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext))
}

fn name_of(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// Copies the packs in `path` (a zip, or a file of a pack) into Cascade's
/// own folder; their names. A zip can have several (a dark and a light one).
fn import(path: &Path) -> Vec<String> {
    if !is(path, "zip") {
        let folder = path.parent().unwrap_or(Path::new("."));
        let mut files = Vec::new();
        // Its files are beside it, or in a folder of theirs beside the .inf.
        pack_files(folder, is(path, "inf") as usize, &mut files);
        if is(path, "inf") {
            files.retain(|f| !is(f, "inf") || f == path);
            return packs_in(&files, &name_of(folder));
        }
        files.retain(|f| !is(f, "inf"));
        // One pointer among files that aren't a pack: only that one, as the arrow.
        let names: Vec<String> = files.iter().map(|f| name_of(f)).collect();
        if pack::from_names(&names).len() < 3 {
            let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            return save_pack(&stem, &[(Role::Arrow, path.to_path_buf())]).into_iter().collect();
        }
        return packs_in(&files, &name_of(folder));
    }
    let tmp = dir().join(".incoming");
    let _ = std::fs::remove_dir_all(&tmp);
    if std::fs::create_dir_all(&tmp).is_err() {
        return Vec::new();
    }
    let done = crate::tools::jobs::quiet(&crate::archive::tar()).arg("-xf").arg(path).arg("-C").arg(&tmp).status();
    let mut out = Vec::new();
    // tar can complain about one file and still have the rest.
    if done.is_ok() {
        let mut files = Vec::new();
        pack_files(&tmp, 5, &mut files);
        out = packs_in(&files, &path.file_stem().unwrap_or_default().to_string_lossy());
    }
    let _ = std::fs::remove_dir_all(&tmp);
    out
}

/// Saves the packs among `files`: one for each `.inf`, or the folder with
/// the most pointers told by their names.
fn packs_in(files: &[PathBuf], name: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for inf in files.iter().filter(|f| is(f, "inf")).take(24) {
        let Ok(bytes) = std::fs::read(inf) else { continue };
        let (title, listed) = pack::from_inf(&pack::text_of(&bytes));
        let home = inf.parent().unwrap_or(Path::new(""));
        // The file called that nearest the .inf (packs in one zip share names).
        let find = |file: &str| {
            files
                .iter()
                .filter(|f| f.starts_with(home) && name_of(f).eq_ignore_ascii_case(file))
                .min_by_key(|f| f.components().count())
        };
        let have: Vec<(Role, PathBuf)> = listed.iter().filter_map(|(r, f)| Some((*r, find(f)?.clone()))).collect();
        let title = title.unwrap_or_else(|| name.to_string());
        // Two of a name in one zip are told apart by their folders.
        let title = if out.contains(&pack::folder_name(&title)) { format!("{title} {}", name_of(home)) } else { title };
        out.extend(save_pack(&title, &have));
    }
    if !out.is_empty() {
        return out;
    }
    let mut folders: Vec<&Path> = files.iter().filter_map(|f| f.parent()).collect();
    folders.sort();
    folders.dedup();
    let best = folders
        .iter()
        .map(|d| {
            let mut names: Vec<String> =
                files.iter().filter(|f| f.parent() == Some(*d) && !is(f, "inf")).map(|f| name_of(f)).collect();
            names.sort();
            pack::from_names(&names).into_iter().map(|(r, f)| (r, d.join(f))).collect::<Vec<_>>()
        })
        .max_by_key(|p| p.len());
    best.and_then(|p| save_pack(name, &p)).into_iter().collect()
}

/// Copies a pack's files into its folder; its name, if it has an arrow
/// Windows can load.
fn save_pack(title: &str, files: &[(Role, PathBuf)]) -> Option<String> {
    let good: Vec<_> = files.iter().filter(|(_, f)| picture(f, 32).is_some()).collect();
    if !good.iter().any(|(r, _)| *r == Role::Arrow) {
        return None;
    }
    let name = pack::folder_name(title);
    let to = packs_dir().join(&name);
    let _ = std::fs::remove_dir_all(&to);
    std::fs::create_dir_all(&to).ok()?;
    for (role, f) in good {
        // Which of the two it is goes by what's in it: Windows does, and some are named wrong.
        let ext = if is(f, "ani") { "ani" } else { "cur" };
        std::fs::copy(f, to.join(format!("{}.{ext}", role.name()))).ok()?;
    }
    Some(name)
}

// ------------------------------------------------------------- pictures --

/// A pointer's picture for Settings: BGRA multiplied by its alpha, `size` square.
pub fn preview(role: Role, size: usize, get: &dyn Fn(&str) -> String) -> Option<Vec<u8>> {
    if let Some(style) = style_of(get) {
        // Part way round, so the busy ring shows it moves.
        let mut px = draw::picture(role, &style, size, 0.12).rgba;
        for c in px.as_chunks_mut::<4>().0 {
            let a = c[3] as u32;
            let by = |v: u8| ((v as u32 * a + 127) / 255) as u8;
            (c[0], c[1], c[2]) = (by(c[2]), by(c[1]), by(c[0]));
        }
        return Some(px);
    }
    if get("cursor_style") == "pack" {
        if let Some(f) = file_in(&packs_dir().join(get("cursor_pack")), role) {
            return picture(&f, size);
        }
        return windows_picture(role, size, &windows_path(role));
    }
    // What turning Cascade's off brings back.
    let now = read_now();
    let was = if ours(&now) { State::load() } else { now };
    let path = was.before.into_iter().find(|(n, _)| n == role.name()).and_then(|(_, v)| v);
    windows_picture(role, size, &path.unwrap_or_else(|| windows_path(role)))
}

/// A pointer from a path as the registry has it (empty: one built into Windows).
fn windows_picture(role: Role, size: usize, path: &str) -> Option<Vec<u8>> {
    if !path.is_empty() {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
        let lower = path.to_lowercase();
        let full = match lower.find("%systemroot%") {
            Some(0) => format!("{root}{}", &path["%systemroot%".len()..]),
            _ => path.to_string(),
        };
        if let Some(p) = picture(Path::new(&full), size) {
            return Some(p);
        }
    }
    // user32's own pictures of them (its cursor groups 100 and on).
    let id = match role {
        Role::IBeam => 101,
        Role::Crosshair => 103,
        _ => return None,
    };
    unsafe {
        let user = GetModuleHandleW(windows::core::w!("user32.dll")).ok()?;
        load(Some(HINSTANCE(user.0)), PCWSTR(id as *const u16), IMAGE_FLAGS(0), size)
    }
}

/// The picture in a pointer's file (a moving one's first).
fn picture(path: &Path, size: usize) -> Option<Vec<u8>> {
    let name = HSTRING::from(path.as_os_str());
    unsafe { load(None, PCWSTR(name.as_ptr()), LR_LOADFROMFILE, size) }
}

unsafe fn load(module: Option<HINSTANCE>, name: PCWSTR, how: IMAGE_FLAGS, size: usize) -> Option<Vec<u8>> {
    let h = LoadImageW(module, name, IMAGE_CURSOR, size as i32, size as i32, how).ok()?;
    let cursor = HCURSOR(h.0);
    let px = on(cursor, size, 0).zip(on(cursor, size, 255));
    let _ = DestroyCursor(cursor);
    let (black, white) = px?;
    // Drawn over black and over white: how far apart the two are is how much
    // shows through (which also gets right the old kind, with no alpha).
    let mut out = vec![0u8; size * size * 4];
    for ((o, b), w) in out.as_chunks_mut::<4>().0.iter_mut().zip(black.as_chunks::<4>().0).zip(white.as_chunks::<4>().0) {
        let through = (0..3).map(|i| w[i] as i32 - b[i] as i32).max().unwrap_or(0);
        if through < 0 {
            // It inverts what's under it: a grey that shows on both.
            *o = [128, 128, 128, 255];
        } else {
            o[..3].copy_from_slice(&b[..3]);
            o[3] = (255 - through) as u8;
        }
    }
    Some(out)
}

/// `cursor` drawn over a plain ground of `shade`, BGRA.
unsafe fn on(cursor: HCURSOR, size: usize, shade: u8) -> Option<Vec<u8>> {
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size as i32,
            biHeight: -(size as i32),
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    let dc = CreateCompatibleDC(None);
    let mut bits: *mut c_void = std::ptr::null_mut();
    let bmp = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0);
    let mut out = None;
    if let Ok(bmp) = bmp {
        if !bits.is_null() {
            let before = SelectObject(dc, HGDIOBJ(bmp.0));
            let px = std::slice::from_raw_parts_mut(bits as *mut u8, size * size * 4);
            px.fill(shade);
            if DrawIconEx(dc, 0, 0, HICON(cursor.0), size as i32, size as i32, 0, None, DI_NORMAL).is_ok() {
                out = Some(px.to_vec());
            }
            SelectObject(dc, before);
        }
        let _ = DeleteObject(HGDIOBJ(bmp.0));
    }
    let _ = DeleteDC(dc);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const STYLE: Style = Style { shape: Shape::Soft, finish: Finish::Solid, fill: 0xE81123, edge: 1.1, mark: 0xFFFFFF };

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("cascade-cursors-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn what_was_there_survives_being_saved() {
        let s = State {
            on: "drawn 1".into(),
            before: vec![
                (String::new(), Some("Windows Default".into())),
                ("Arrow".into(), Some("%SystemRoot%\\cursors\\aero_arrow.cur".into())),
                ("IBeam".into(), Some(String::new())),
                ("Pin".into(), None),
            ],
            source: Some(2),
        };
        assert_eq!(State::parse(&s.text()), s);
        assert_eq!(State::parse(""), State::default());
    }

    #[test]
    fn settings_make_a_look() {
        let get = |style: &'static str, colour: &'static str| {
            move |k: &str| match k {
                "cursor_style" => style.to_string(),
                "cursor_colour" => colour.to_string(),
                "cursor_custom" => "#123456".to_string(),
                _ => String::new(),
            }
        };
        assert_eq!(style_of(&get("windows", "dark")), None);
        assert_eq!(style_of(&get("pack", "dark")), None);
        assert_eq!(style_of(&get("dot", "custom")).map(|s| (s.shape, s.fill)), Some((Shape::Dot, 0x123456)));
        // The busy ring's moving part shows on the accent colour too.
        let s = style_of(&get("rounded", "accent")).unwrap();
        assert_ne!(s.fill, s.mark);
    }

    /// Windows loads every file, at the size asked for, and it's the picture that was drawn.
    #[test]
    fn windows_loads_the_pointers() {
        let d = scratch("load");
        write_files(&d, &STYLE).unwrap();
        for r in ROLES {
            let f = file_in(&d, r).unwrap();
            for size in [32usize, 48, 128] {
                let got = picture(&f, size).unwrap_or_else(|| panic!("{r:?} doesn't load at {size}"));
                let mut want = draw::picture(r, &STYLE, size, 0.0).rgba;
                for c in want.as_chunks_mut::<4>().0 {
                    let a = c[3] as u32;
                    let by = |v: u8| (v as u32 * a / 255) as u8;
                    *c = [by(c[2]), by(c[1]), by(c[0]), c[3]];
                }
                let off = got.iter().zip(&want).filter(|(a, b)| a.abs_diff(**b) > 4).count();
                assert!(off < size, "{r:?} at {size}: {off} of {} differ", got.len());
            }
            let name = HSTRING::from(f.as_os_str());
            unsafe {
                let h = LoadImageW(None, PCWSTR(name.as_ptr()), IMAGE_CURSOR, 32, 32, LR_LOADFROMFILE).unwrap();
                let mut info = ICONINFO::default();
                GetIconInfo(HICON(h.0), &mut info).unwrap();
                assert_eq!(info.fIcon.0, 0);
                let hot = draw::picture(r, &STYLE, 32, 0.0).hot;
                assert_eq!((info.xHotspot, info.yHotspot), (hot.0 as u32, hot.1 as u32), "{r:?}");
                let _ = DeleteObject(HGDIOBJ(info.hbmColor.0));
                let _ = DeleteObject(HGDIOBJ(info.hbmMask.0));
                let _ = DestroyCursor(HCURSOR(h.0));
            }
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The whole of it, on the machine's own pointers, so only where that's
    /// nobody's: put on, seen by Windows, changed, and put back as it was.
    #[test]
    fn goes_on_and_comes_off() {
        if std::env::var_os("GITHUB_ACTIONS").is_none() {
            return;
        }
        // The arrow Windows shows now (its shared one, that every app has).
        let arrow = || unsafe {
            let mut info = ICONINFO::default();
            GetIconInfo(HICON(LoadCursorW(None, IDC_ARROW).unwrap().0), &mut info).unwrap();
            let _ = DeleteObject(HGDIOBJ(info.hbmColor.0));
            let _ = DeleteObject(HGDIOBJ(info.hbmMask.0));
            (info.xHotspot, info.yHotspot)
        };
        let (before, was) = (read_now(), arrow());
        assert!(!ours(&before));
        let soft = Want::Drawn(STYLE);
        apply(&soft, false);
        assert!(ours(&read_now()));
        assert_eq!(State::load().on, soft.key());
        assert_eq!(arrow(), (3, 3));
        // Another look keeps what was there first.
        let dot = Want::Drawn(Style { shape: Shape::Dot, ..STYLE });
        apply(&dot, false);
        assert_eq!(arrow(), (16, 16));
        assert_eq!(State::load().before, before.before);
        // Starting again changes nothing.
        apply(&dot, true);
        assert_eq!(arrow(), (16, 16));
        // Changed in Windows while Cascade was off: left as they are.
        write_values(&before.before, before.source);
        apply(&soft, true);
        assert_eq!(read_now(), before);
        assert!(!State::path().exists());
        apply(&soft, false);
        assert_eq!(arrow(), (3, 3));
        apply(&Want::Windows, false);
        assert_eq!(read_now(), before);
        assert_eq!(arrow(), was);
        assert!(!State::path().exists());
    }

    #[test]
    fn finds_the_packs_in_a_folder() {
        let d = scratch("pack");
        let (_, cur) = draw::file(Role::Arrow, &STYLE);
        let (_, ani) = draw::file(Role::Wait, &STYLE);
        for f in ["Normal Select.cur", "Link Select.cur", "Text Select.cur"] {
            std::fs::write(d.join(f), &cur).unwrap();
        }
        std::fs::write(d.join("Busy.ani"), &ani).unwrap();
        std::fs::write(d.join("Help Select.cur"), b"not a cursor").unwrap();
        let name = format!("Cascade test {}", std::process::id());
        let mut files = Vec::new();
        pack_files(&d, 1, &mut files);
        assert_eq!(packs_in(&files, &name), vec![name.clone()]);
        let to = packs_dir().join(&name);
        assert!(file_in(&to, Role::Arrow).is_some() && file_in(&to, Role::Wait).is_some());
        assert!(file_in(&to, Role::Help).is_none(), "a broken file is left out");
        let _ = std::fs::remove_dir_all(&to);
        // Nothing that points: not a pack.
        assert!(save_pack(&name, &[(Role::Help, d.join("Link Select.cur"))]).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
mod diag {
    use super::*;
    use std::io::Write;
    #[test]
    fn cursors_diag() {
        let mut e = std::io::stderr();
        let root = std::env::var("SystemRoot").unwrap();
        for f in ["aero_busy.ani", "aero_working.ani"] {
            let b = std::fs::read(format!("{root}\\Cursors\\{f}")).unwrap();
            let int = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
            let _ = writeln!(e, "DIAG {f} {} riff {}", b.len(), int(4));
            let mut i = 12;
            while i + 8 <= b.len() {
                let n = int(i + 4) as usize;
                let id = String::from_utf8_lossy(&b[i..i + 4]).into_owned();
                let _ = writeln!(e, "DIAG  {id} {n} {:?}", &b[i + 8..(i + 8 + n.min(36)).min(b.len())]);
                if id == "LIST" {
                    let mut j = i + 12;
                    for _ in 0..2 {
                        if j + 8 > b.len() { break; }
                        let _ = writeln!(e, "DIAG   {} {} {:?}", String::from_utf8_lossy(&b[j..j + 4]), int(j + 4), &b[j + 8..(j + 8 + 130).min(b.len())]);
                        j += 8 + int(j + 4) as usize;
                    }
                }
                i += 8 + n + (n & 1);
            }
        }
        let st = Style { shape: Shape::Soft, finish: Finish::Solid, fill: 0xE81123, edge: 1.1, mark: 0xFFFFFF };
        let f = std::env::temp_dir().join("diag.ani");
        for sizes in [&[32usize][..], &[32, 48], &[32, 48, 64], &[32, 48, 64, 96], &[32, 48, 64, 96, 128], &[128, 96, 64, 48, 32]] {
            for frames in [1usize, 2, 8, 16, 24] {
                for ticks in [2u32, 3] {
                    let fr: Vec<_> = (0..frames)
                        .map(|t| draw::cur(&sizes.iter().map(|&s| draw::picture(Role::Wait, &st, s, t as f32 / 24.0)).collect::<Vec<_>>()))
                        .collect();
                    let bytes = draw::ani(&fr, ticks);
                    std::fs::write(&f, &bytes).unwrap();
                    let name = HSTRING::from(f.as_os_str());
                    unsafe {
                        let h = LoadImageW(None, PCWSTR(name.as_ptr()), IMAGE_CURSOR, 32, 32, LR_LOADFROMFILE);
                        let d = h.as_ref().ok().map(|h| {
                            [0u32, 1].map(|step| {
                                let dc = CreateCompatibleDC(None);
                                let r = DrawIconEx(dc, 0, 0, HICON(h.0), 32, 32, step, None, DI_NORMAL);
                                let _ = DeleteDC(dc);
                                format!("{r:?}")
                            })
                        });
                        let _ = writeln!(e, "DIAG {sizes:?} x{frames} t{ticks} {} bytes: {:?} draw {d:?} pic {}", bytes.len(), h.map(|_| ()), picture(&f, 32).is_some());
                    }
                }
            }
        }
    }
}
