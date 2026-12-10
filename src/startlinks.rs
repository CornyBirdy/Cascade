//! Adding your own shortcuts to Start (Settings > Start > Your shortcuts):
//! the Add to Start box (`cascade.exe --add-to-start`) takes an app, a
//! file, a folder or a website, and a name, and puts a shortcut for it in
//! your Start Menu\Programs folder, so it joins All apps and search (in
//! Windows' Start too), pinned to Start if you like. Remove takes one away.
//!
//! The shortcuts are ordinary .lnk files, marked as Cascade's in their
//! comment, so Remove only ever offers the ones added here. A website's
//! shortcut opens it in your browser through Windows' URL handler (a .lnk
//! can't point at a web address), with the browser's icon.

use std::path::{Path, PathBuf};

use windows::core::{w, Interface, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::apps::{App, Ctx, Kit, Look};
use crate::gfx::{Align, Fonts, Painter};
use crate::run::{self, Plan};

const CLASS: PCWSTR = w!("CascadeAddToStart");
pub const AUMID: &str = "Cascade.AddToStart";
/// The comment that marks a shortcut as added here.
const MARK: &str = "Added to Start in Cascade";

/// Where the shortcuts go: your own Start Menu\Programs folder.
pub fn folder() -> Option<PathBuf> {
    let appdata = std::env::var_os("APPDATA")?;
    Some(PathBuf::from(appdata).join(r"Microsoft\Windows\Start Menu\Programs"))
}

/// Shows the Add to Start box (from the main process): the open one, or a new one.
pub fn open() {
    unsafe {
        if let Ok(h) = FindWindowW(CLASS, PCWSTR::null()) {
            let _ = SetForegroundWindow(h);
            return;
        }
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
    crate::appwin::launch(&["--add-to-start"]);
}

// ------------------------------------------------------------------ names --

/// A name for a shortcut to `target`, until you type your own: a website's
/// address without `www.`, a file's name without its ending, a folder's name.
pub fn suggested_name(target: &str) -> String {
    let t = target.trim().trim_matches('"');
    if t.is_empty() {
        return String::new();
    }
    let lower = t.to_ascii_lowercase();
    let web = lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("www.");
    if web {
        let rest = t.split_once("://").map_or(t, |(_, r)| r);
        let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
        let host = host.strip_prefix("www.").or_else(|| host.strip_prefix("WWW.")).unwrap_or(host);
        return host.to_string();
    }
    // A program and its arguments: the program's name.
    let first = match t.split_once(' ') {
        Some((head, _)) if !head.contains(['\\', '/', ':']) => head,
        // A path to a program, then what it starts with: up to the program.
        _ => lower.find(".exe ").map_or(t, |i| &t[..i + 4]),
    };
    let trimmed = first.trim_end_matches(['\\', '/']);
    let last = trimmed.rsplit(['\\', '/']).next().unwrap_or(trimmed);
    if last.len() == 2 && last.ends_with(':') {
        return format!("{} drive", last[..1].to_ascii_uppercase());
    }
    match last.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && ext.len() <= 4 && !ext.contains(' ') => stem.to_string(),
        _ => last.to_string(),
    }
}

/// `name` made safe as a file name (Windows refuses \ / : * ? " < > |).
pub fn file_name(name: &str) -> String {
    let clean: String =
        name.trim().chars().map(|c| if "\\/:*?\"<>|".contains(c) || c.is_control() { '-' } else { c }).collect();
    clean.trim_end_matches(['.', ' ']).to_string()
}

// --------------------------------------------------------------- making --

/// The full path of a program typed by name (`notepad`, `wt`, `chrome`).
fn program_path(name: &str) -> Option<String> {
    let name = name.trim().trim_matches('"');
    if name.contains(['\\', '/', ':']) {
        let p = Path::new(name);
        if p.exists() {
            return Some(name.to_string());
        }
        let exe = format!("{name}.exe");
        return Path::new(&exe).exists().then_some(exe);
    }
    let mut buf = vec![0u16; 1024];
    let n = unsafe {
        windows::Win32::Storage::FileSystem::SearchPathW(
            PCWSTR::null(),
            &HSTRING::from(name),
            w!(".exe"),
            Some(&mut buf),
            None,
        )
    } as usize;
    if n > 0 && n < buf.len() {
        return Some(String::from_utf16_lossy(&buf[..n]));
    }
    let exe = if name.to_ascii_lowercase().ends_with(".exe") { name.to_string() } else { format!("{name}.exe") };
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        let key = format!("Software\\Microsoft\\Windows\\CurrentVersion\\App Paths\\{exe}");
        if let Some(p) = crate::winset::reg_text(root, &key, "") {
            let p = run::expand(p.trim_matches('"'));
            if Path::new(&p).exists() {
                return Some(p);
            }
        }
    }
    let local = std::env::var("LOCALAPPDATA").ok()?;
    let alias = format!("{local}\\Microsoft\\WindowsApps\\{exe}");
    Path::new(&alias).exists().then_some(alias)
}

/// The program that opens `scheme:` links (the browser for https), for a
/// web shortcut's icon.
fn handler(scheme: &str) -> Option<String> {
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    unsafe {
        AssocQueryStringW(
            ASSOCF_NONE,
            ASSOCSTR_EXECUTABLE,
            &HSTRING::from(scheme),
            w!("open"),
            Some(PWSTR(buf.as_mut_ptr())),
            &mut len,
        )
        .ok()
        .ok()?;
    }
    let s = String::from_utf16_lossy(&buf[..(len as usize).saturating_sub(1).min(buf.len())]);
    Path::new(&s).exists().then_some(s)
}

/// What a shortcut to `target` points at: (program or file, arguments,
/// icon file), or why there isn't one.
fn link_parts(target: &str) -> Result<(String, String, Option<String>), String> {
    let typed = target.trim();
    let not_found = || format!("Cascade can't find \u{201C}{typed}\u{201D}. Check it, or pick it with File or Folder.");
    match run::plan_here(typed) {
        Plan::Nothing => Err("Type or pick what the shortcut opens.".into()),
        Plan::Folder(p) if p.is_empty() => Err(not_found()),
        Plan::Folder(p) => {
            // A shell: place (shell:downloads) as the folder it is.
            if Path::new(&p).is_dir() {
                return Ok((p, String::new(), None));
            }
            let item: windows::core::Result<IShellItem> =
                unsafe { SHCreateItemFromParsingName(&HSTRING::from(p.as_str()), None) };
            let path = item.ok().and_then(|i| unsafe { i.GetDisplayName(SIGDN_FILESYSPATH).ok() }).map(|s| unsafe {
                let t = s.to_string().unwrap_or_default();
                windows::Win32::System::Com::CoTaskMemFree(Some(s.0 as *const _));
                t
            });
            match path {
                Some(d) if Path::new(&d).is_dir() => Ok((d, String::new(), None)),
                _ => Err(not_found()),
            }
        }
        Plan::Open(t) if Path::new(&t).exists() => Ok((t, String::new(), None)),
        Plan::Open(link) => {
            // A web address or other link: Windows' URL handler opens it in its app.
            let scheme = link.split(':').next().unwrap_or("https").to_ascii_lowercase();
            let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
            let icon = handler(&scheme);
            Ok((format!("{root}\\System32\\rundll32.exe"), format!("url.dll,FileProtocolHandler {link}"), icon))
        }
        Plan::Launch(file, args) => match program_path(&file) {
            Some(p) => Ok((p, args, None)),
            None => Err(not_found()),
        },
    }
}

fn link_object() -> windows::core::Result<IShellLinkW> {
    unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }
}

/// Makes a shortcut named `name` in Start for `target`; its path, or why not.
pub fn create(target: &str, name: &str) -> Result<PathBuf, String> {
    let dir = folder().ok_or("Windows didn't say where your Start menu is.")?;
    let base = file_name(name);
    if base.is_empty() {
        return Err("Give the shortcut a name.".into());
    }
    let (file, args, icon) = link_parts(target)?;
    let _ = std::fs::create_dir_all(&dir);
    // Never over one that's there: "Name (2)", "Name (3)"...
    let mut path = dir.join(format!("{base}.lnk"));
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("{base} ({n}).lnk"));
        n += 1;
    }
    let saved = unsafe {
        link_object().and_then(|link| {
            link.SetPath(&HSTRING::from(file.as_str()))?;
            link.SetArguments(&HSTRING::from(args.as_str()))?;
            link.SetDescription(&HSTRING::from(MARK))?;
            if let Some(icon) = &icon {
                link.SetIconLocation(&HSTRING::from(icon.as_str()), 0)?;
            }
            // Programs start in their own folder, as their installers' shortcuts do.
            if args.is_empty() || icon.is_none() {
                if let Some(d) = Path::new(&file).parent().filter(|d| d.is_dir() && Path::new(&file).is_file()) {
                    link.SetWorkingDirectory(&HSTRING::from(d.as_os_str()))?;
                }
            }
            let persist: IPersistFile = link.cast()?;
            persist.Save(&HSTRING::from(path.as_os_str()), true)
        })
    };
    match saved {
        Ok(()) => {
            crate::config::log(&format!("start: added {} -> {file} {args}", path.display()));
            Ok(path)
        }
        Err(e) => Err(format!("Windows wouldn't save the shortcut ({e}).")),
    }
}

/// The comment in a shortcut.
fn comment(path: &Path) -> Option<String> {
    unsafe {
        let link = link_object().ok()?;
        let file: IPersistFile = link.cast().ok()?;
        file.Load(&HSTRING::from(path.as_os_str()), STGM_READ).ok()?;
        let mut buf = [0u16; 512];
        link.GetDescription(&mut buf).ok()?;
        let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..n]))
    }
}

/// The shortcuts added here: (name, path), A to Z.
pub fn added() -> Vec<(String, PathBuf)> {
    let Some(dir) = folder() else { return Vec::new() };
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<(String, PathBuf)> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")))
        .filter(|p| comment(p).as_deref() == Some(MARK))
        .filter_map(|p| Some((p.file_stem()?.to_string_lossy().into_owned(), p)))
        .collect();
    out.sort_by_key(|(n, _)| n.to_lowercase());
    out
}

/// Settings' line about them.
pub fn summary() -> String {
    match added().len() {
        0 => "None yet. Shortcuts you add here show up in this list.".into(),
        1 => "1 added. Pick it to take it out of Start.".into(),
        n => format!("{n} added. Pick one to take it out of Start."),
    }
}

/// Asks which added shortcut to take out of Start (a menu at the pointer,
/// over `owner`) and deletes it; its path, to unpin it too.
pub fn pick_remove(owner: HWND) -> Option<String> {
    let list = added();
    if list.is_empty() {
        crate::winset::tell("You haven't added any shortcuts to Start yet. Add one with Add\u{2026} above.".into());
        return None;
    }
    let names: Vec<String> = list.iter().map(|(n, _)| format!("Remove \u{201C}{n}\u{201D}")).collect();
    let i = crate::winset::pick(owner, &names, None)?;
    let (name, path) = &list[i];
    let ok = std::fs::remove_file(path).is_ok();
    crate::config::log(&format!("start: removed {name} ({ok})"));
    ok.then(|| path.to_string_lossy().into_owned())
}

// --------------------------------------------------------------- the box --

const ID_TARGET: u16 = 10;
const ID_NAME: u16 = 11;
const EN_SETFOCUS: u16 = 0x0100;
const EN_KILLFOCUS: u16 = 0x0200;
const EN_CHANGE: u16 = 0x0300;

const ADD: u32 = 1;
const CANCEL: u32 = 2;
const PICK_FILE: u32 = 3;
const PICK_FOLDER: u32 = 4;
const PIN: u32 = 5;

const PAD: f32 = 20.0;
const LABEL_W: f32 = 64.0;
const FIELD_H: f32 = 34.0;
const TARGET_Y: f32 = 86.0;
const NAME_Y: f32 = 150.0;
const PICK_W: f32 = 84.0;
const FOOT: f32 = 64.0;
const CONTENT_H: f32 = 330.0;

struct AddBox {
    hwnd: HWND,
    target: HWND,
    name: HWND,
    font: HFONT,
    brush: HBRUSH,
    pin: bool,
    /// The name was typed (not filled in from what it opens).
    named: bool,
    /// The name is being filled in by the box, not typed.
    filling: bool,
    error: Option<String>,
}

impl AddBox {
    fn place(&mut self) {
        let k = crate::appwin::scale(self.hwnd);
        let (w, _) = crate::appwin::client(self.hwnd);
        let x = PAD + LABEL_W;
        let tw = w - x - PAD - 2.0 * (PICK_W + 8.0);
        run::place_edit(self.target, k, x, TARGET_Y, tw, FIELD_H);
        run::place_edit(self.name, k, x, NAME_Y, w - x - PAD, FIELD_H);
        unsafe {
            let old = std::mem::replace(&mut self.font, run::edit_font(k));
            for e in [self.target, self.name] {
                SendMessageW(e, WM_SETFONT, Some(WPARAM(self.font.0 as usize)), Some(LPARAM(1)));
            }
            if !old.is_invalid() {
                let _ = DeleteObject(old.into());
            }
        }
    }

    fn fill_name(&mut self) {
        if self.named {
            return;
        }
        let name = suggested_name(&run::edit_text(self.target));
        self.filling = true;
        run::set_edit_text(self.name, &name);
        self.filling = false;
    }

    fn pick(&mut self, folder: bool) {
        let chosen = if folder {
            pick_folder()
        } else {
            crate::apps::pick_file("Pick an app or file", &[("Apps and files", "*.*")])
        };
        if let Some(p) = chosen {
            run::set_edit_text(self.target, &p.to_string_lossy());
            self.error = None;
            self.fill_name();
        }
        unsafe {
            let _ = SetFocus(Some(self.target));
        }
    }

    fn add(&mut self) {
        let target = run::edit_text(self.target);
        let mut name = run::edit_text(self.name);
        if name.trim().is_empty() {
            name = suggested_name(&target);
        }
        match create(&target, &name) {
            Ok(path) => {
                let path = path.to_string_lossy().into_owned();
                if self.pin && !run::hand_over(self.hwnd, run::COPY_PIN, &path) {
                    crate::config::log("start: Cascade isn't running, so the new shortcut wasn't pinned");
                }
                unsafe {
                    let _ = DestroyWindow(self.hwnd);
                }
            }
            Err(e) => {
                self.error = Some(e);
                crate::appwin::redraw(self.hwnd);
            }
        }
    }
}

/// Windows' folder picker.
fn pick_folder() -> Option<PathBuf> {
    std::thread::spawn(|| unsafe {
        let _ =
            windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
        let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = dlg.GetOptions().ok()?;
        dlg.SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).ok()?;
        let _ = dlg.SetTitle(w!("Pick a folder"));
        dlg.Show(None).ok()?;
        let item = dlg.GetResult().ok()?;
        let s = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = s.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(s.0 as *const _));
        path.map(PathBuf::from)
    })
    .join()
    .ok()
    .flatten()
}

impl App for AddBox {
    fn draw(&mut self, p: &Painter, f: &Fonts, w: f32, h: f32, kit: &mut Kit) {
        let s = crate::apps::style();
        run::draw_icon(p, AUMID, PAD, 20.0, 40.0);
        p.text(
            "Add a shortcut to Start",
            &f.title,
            PAD + 56.0,
            16.0,
            w - PAD * 2.0 - 56.0,
            28.0,
            Align::Left,
            s.ink(0.95),
        );
        let say = "An app, file, folder or website. It joins All apps and search.";
        p.text(say, &f.small, PAD + 56.0, 42.0, w - PAD * 2.0 - 56.0, 22.0, Align::Left, s.ink(0.65));
        let focus = unsafe { GetFocus() };
        let x = PAD + LABEL_W;
        // Opens: [what it opens] [File...] [Folder...]
        p.text("Opens", &f.body, PAD, TARGET_Y, LABEL_W, FIELD_H, Align::Left, s.ink(0.88));
        let tw = w - x - PAD - 2.0 * (PICK_W + 8.0);
        run::draw_field(p, x, TARGET_Y, tw, FIELD_H, focus == self.target);
        let bx = x + tw + 8.0;
        kit.button(p, f, bx, TARGET_Y + 1.0, PICK_W, FIELD_H - 2.0, "File\u{2026}", None, Look::Key, PICK_FILE);
        kit.button(
            p,
            f,
            bx + PICK_W + 8.0,
            TARGET_Y + 1.0,
            PICK_W,
            FIELD_H - 2.0,
            "Folder\u{2026}",
            None,
            Look::Key,
            PICK_FOLDER,
        );
        let hint = "A path, a program's name (with anything to start it with), or a web address.";
        p.text(hint, &f.small, x, TARGET_Y + FIELD_H + 4.0, w - x - PAD, 20.0, Align::Left, s.ink(0.55));
        // Name: [its name in Start]
        p.text("Name", &f.body, PAD, NAME_Y, LABEL_W, FIELD_H, Align::Left, s.ink(0.88));
        run::draw_field(p, x, NAME_Y, w - x - PAD, FIELD_H, focus == self.name);
        run::draw_check(p, f, kit, x, NAME_Y + FIELD_H + 14.0, "Pin it to Start", self.pin, PIN);
        if let Some(e) = &self.error {
            p.text(e, &f.small, x, NAME_Y + FIELD_H + 44.0, w - x - PAD, 20.0, Align::Left, run::error_ink());
        } else if self.pin {
            let note = "Pinned apps show on Cascade's taskbar too: they share one list.";
            p.text(note, &f.small, x, NAME_Y + FIELD_H + 44.0, w - x - PAD, 20.0, Align::Left, s.ink(0.55));
        }
        // The foot: Add and Cancel.
        let fy = h - FOOT + 16.0;
        p.line(0.0, h - FOOT, w, h - FOOT, s.line(), 1.0);
        let bw = 92.0;
        kit.button(p, f, w - PAD - bw, fy, bw, 32.0, "Cancel", None, Look::Key, CANCEL);
        kit.button(p, f, w - PAD - 2.0 * bw - 8.0, fy, bw, 32.0, "Add", None, Look::Accent, ADD);
    }

    fn press(&mut self, id: u32, _: &Ctx) {
        match id {
            ADD => self.add(),
            CANCEL => unsafe {
                let _ = DestroyWindow(self.hwnd);
            },
            PICK_FILE => self.pick(false),
            PICK_FOLDER => self.pick(true),
            PIN => self.pin = !self.pin,
            _ => {}
        }
        crate::appwin::redraw(self.hwnd);
    }

    fn key(&mut self, vk: u16, _: &Ctx) -> bool {
        match vk {
            0x0D => self.add(),
            0x1B => unsafe {
                let _ = DestroyWindow(self.hwnd);
            },
            _ => return false,
        }
        true
    }

    fn command(&mut self, id: u16, code: u16, ctx: &Ctx) {
        match (id, code) {
            (ID_TARGET, EN_CHANGE) => {
                self.error = None;
                self.fill_name();
                ctx.redraw();
            }
            (ID_NAME, EN_CHANGE) if !self.filling => {
                // Typed over: it's yours now (cleared, it follows again).
                self.named = !run::edit_text(self.name).trim().is_empty();
                self.error = None;
                ctx.redraw();
            }
            (_, EN_SETFOCUS | EN_KILLFOCUS) => ctx.redraw(),
            _ => {}
        }
    }

    fn size(&mut self, _: &Ctx) {
        self.place();
    }

    fn message(&mut self, m: u32, _: WPARAM, _: LPARAM, ctx: &Ctx) -> bool {
        match m {
            run::KEY_ENTER => self.add(),
            run::KEY_ESCAPE => unsafe {
                let _ = DestroyWindow(self.hwnd);
            },
            // Up and down move between the two boxes.
            run::KEY_UP | run::KEY_DOWN => unsafe {
                let next = if GetFocus() == self.target { self.name } else { self.target };
                let _ = SetFocus(Some(next));
            },
            _ => return false,
        }
        ctx.redraw();
        true
    }

    fn edit_brush(&self) -> Option<HBRUSH> {
        Some(self.brush)
    }

    fn restyled(&mut self, _: &Ctx) {
        unsafe {
            let old = std::mem::replace(&mut self.brush, CreateSolidBrush(COLORREF(crate::apps::edit_colours().1)));
            if !old.is_invalid() {
                let _ = DeleteObject(old.into());
            }
            for e in [self.target, self.name] {
                run::theme_edit(e);
                let _ = InvalidateRect(Some(e), None, true);
            }
        }
    }
}

/// `cascade.exe --add-to-start`: the Add to Start box.
pub fn run_window() {
    crate::apps::run(CLASS, "Add to Start", AUMID, 600, CONTENT_H as i32 + 40, |ctx| {
        run::make_box(ctx.hwnd);
        let target = run::make_edit(ctx.hwnd, ID_TARGET, true);
        let name = run::make_edit(ctx.hwnd, ID_NAME, false);
        let mut b = AddBox {
            hwnd: ctx.hwnd,
            target,
            name,
            font: HFONT::default(),
            brush: unsafe { CreateSolidBrush(COLORREF(crate::apps::edit_colours().1)) },
            pin: true,
            named: false,
            filling: false,
            error: None,
        };
        b.place();
        unsafe {
            let _ = SetFocus(Some(target));
        }
        run::hook_keys();
        Box::new(b)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_from_what_it_opens() {
        assert_eq!(suggested_name("https://www.youtube.com/watch?v=1"), "youtube.com");
        assert_eq!(suggested_name("www.bambulab.com"), "bambulab.com");
        assert_eq!(suggested_name("C:\\Program Files\\Steam\\steam.exe"), "steam");
        assert_eq!(suggested_name("\"C:\\Games\\My Game\""), "My Game");
        assert_eq!(suggested_name("D:\\Projects\\"), "Projects");
        assert_eq!(suggested_name("D:\\"), "D drive");
        assert_eq!(suggested_name("notepad C:\\notes.txt"), "notepad");
        assert_eq!(suggested_name("C:\\Program Files\\App\\app.exe --fast"), "app");
        assert_eq!(suggested_name("wt"), "wt");
        assert_eq!(suggested_name(""), "");
    }

    #[test]
    fn names_safe_for_files() {
        assert_eq!(file_name("a/b:c?"), "a-b-c-");
        assert_eq!(file_name("  Steam. "), "Steam");
    }
}
