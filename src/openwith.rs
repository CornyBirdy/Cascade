//! "Open with", Cascade's own, for when Explorer isn't the shell.
//!
//! Windows' "How do you want to open this file?" box (OpenWith.exe) is a
//! window in one of Windows' special layers, which Explorer places. With
//! Cascade as the shell nothing places it: it comes up in the top-left
//! corner of the screen, almost all of it off the edge, and Cascade can't
//! reliably find it to move it (ordinary window lists leave such windows out).
//!
//! So without Explorer, a file nothing is set to open, and "Choose another
//! app", get this menu instead, centred over the window that asked: the apps
//! Windows suggests for the file, the rest under More apps, any of them as
//! the type's app from now on under "Always use for .ext files", and "Look
//! for another app on this PC". The app list and opening the file come from
//! Windows (`SHAssocEnumHandlers`), as its own box gets them; setting the
//! type's app is Settings > Default apps' own way (`winset::defaults`).
//!
//! Other apps' requests for Windows' box come here too, in shell mode, through
//! Windows' Open with launcher class, which Cascade answers for (see `openwithhost`).

use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::System::Com::{CoTaskMemFree, IDataObject};
use windows::Win32::System::Registry::{HKEY_CLASSES_ROOT, HKEY_CURRENT_USER};
use windows::Win32::UI::Shell::{
    AssocQueryStringW, BHID_DataObject, IAssocHandler, IShellItem, SHAssocEnumHandlers, SHCreateItemFromParsingName,
    ASSOCF_INIT_IGNOREUNKNOWN, ASSOCF_NOTRUNCATE, ASSOCSTR_COMMAND, ASSOC_FILTER, ASSOC_FILTER_NONE,
    ASSOC_FILTER_RECOMMENDED,
};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowRect};

use crate::config;

/// Whether Cascade's picker stands in for Windows' box: Explorer isn't the
/// shell (asked each time: this also runs in Files' own process).
pub fn wanted() -> bool {
    !crate::shellmode::explorer_is_shell()
}

/// Whether `path` is a file that nothing is set to open (Windows would show
/// its box for it).
pub fn unassociated(path: &str) -> bool {
    let p = std::path::Path::new(path);
    if !p.is_file() {
        return false;
    }
    let ext = match p.extension() {
        Some(e) => format!(".{}", e.to_string_lossy()),
        // No extension at all: Windows asks.
        None => return true,
    };
    let mut buf = [0u16; 2048];
    let mut len = buf.len() as u32;
    let found = unsafe {
        AssocQueryStringW(
            ASSOCF_INIT_IGNOREUNKNOWN | ASSOCF_NOTRUNCATE,
            ASSOCSTR_COMMAND,
            &HSTRING::from(ext.as_str()),
            PCWSTR::null(),
            Some(PWSTR(buf.as_mut_ptr())),
            &mut len,
        )
    };
    if found.is_err() {
        // A Store app's type has no command, only a ProgID: it's set.
        let choice = format!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FileExts\\{ext}\\UserChoice");
        let set = |v: Option<String>| v.is_some_and(|p| !p.trim().is_empty());
        return !set(crate::winset::reg_text(HKEY_CURRENT_USER, &choice, "ProgId"))
            && !set(crate::winset::reg_text(HKEY_CLASSES_ROOT, &ext, ""));
    }
    let command =
        String::from_utf16_lossy(&buf[..(len as usize).saturating_sub(1).min(buf.len())]).to_ascii_lowercase();
    command.trim().is_empty() || command.contains("openwith.exe")
}

/// The type's extension (".osv"), or "" when the file has none.
fn ext_of(path: &str) -> String {
    std::path::Path::new(path)
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy().to_lowercase()))
        .unwrap_or_default()
}

/// An app Windows offers for a file.
struct App {
    handler: IAssocHandler,
    /// What it's called ("Notepad").
    name: String,
    /// Its program (or, for a Store app, Windows' name for it).
    program: String,
}

unsafe fn take(p: PWSTR) -> String {
    let s = p.to_string().unwrap_or_default();
    CoTaskMemFree(Some(p.0 as *const _));
    s
}

/// The apps Windows lists for `ext` (".txt", or "" for a file with no extension).
fn apps(ext: &str, filter: ASSOC_FILTER) -> Vec<App> {
    let mut out: Vec<App> = Vec::new();
    unsafe {
        let key = if ext.is_empty() { HSTRING::from(".") } else { HSTRING::from(ext) };
        let Ok(list) = SHAssocEnumHandlers(&key, filter) else { return out };
        loop {
            let mut one: [Option<IAssocHandler>; 1] = [None];
            let mut got = 0u32;
            if list.Next(&mut one, Some(&mut got)).is_err() || got == 0 {
                break;
            }
            let Some(handler) = one[0].take() else { break };
            let name = handler.GetUIName().map(|p| take(p)).unwrap_or_default();
            let program = handler.GetName().map(|p| take(p)).unwrap_or_default();
            if name.trim().is_empty() || out.iter().any(|a| a.name.eq_ignore_ascii_case(&name)) {
                continue;
            }
            out.push(App { handler, name, program });
        }
    }
    out
}

/// Where the menu goes: the middle of `owner` (Files, say), or of the
/// window in front.
fn middle_of(owner: Option<HWND>) -> POINT {
    let h = owner.filter(|h| !h.is_invalid()).unwrap_or_else(|| unsafe { GetForegroundWindow() });
    let mut r = RECT::default();
    if !h.is_invalid() && unsafe { GetWindowRect(h, &mut r) }.is_ok() && r.left > -10000 {
        return POINT { x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 3 };
    }
    let mut pt = POINT::default();
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt);
    }
    pt
}

/// Shows the picker for `path` on a thread of its own and opens the file
/// with what's picked. `owner`: the window it goes over.
pub fn pick(owner: Option<HWND>, path: &str) {
    let path = path.to_string();
    let owner = owner.map(|h| h.0 as isize);
    std::thread::spawn(move || unsafe {
        let _ = windows::Win32::System::Ole::OleInitialize(None);
        let owner = owner.map(|h| HWND(h as *mut _));
        let _ = run(owner, &path);
        windows::Win32::System::Ole::OleUninitialize();
    });
}

const ALWAYS: usize = 1000;
const BROWSE: usize = 9001;

/// Shows the picker for `path` here and now (an OLE thread) and opens the
/// file with what's picked. False when nothing was picked.
pub(crate) fn run(owner: Option<HWND>, path: &str) -> bool {
    use crate::menu::{self, Entry, Place};
    let ext = ext_of(path);
    let file = std::path::Path::new(path).file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
    // Windows' suggestions first, then everything else it knows can open files.
    let mut all = apps(&ext, ASSOC_FILTER_RECOMMENDED);
    let suggested = all.len();
    for a in apps(&ext, ASSOC_FILTER_NONE) {
        if !all.iter().any(|b| b.name.eq_ignore_ascii_case(&a.name)) {
            all.push(a);
        }
    }
    all[suggested..].sort_by_key(|a| a.name.to_lowercase());
    // With no suggestions, the first few of the rest stand in for them.
    let top = if suggested > 0 { suggested } else { all.len().min(6) };
    let item = |id: usize, a: &App| menu::item(id, a.name.as_str());

    let mut entries = vec![Entry::Header(format!("Open {file} with"))];
    entries.extend(all[..top].iter().enumerate().map(|(i, a)| item(i + 1, a)));
    if all.len() > top {
        let more = all[top..].iter().enumerate().map(|(i, a)| item(top + i + 1, a)).collect();
        entries.push(menu::sub("More apps", more));
    }
    entries.push(Entry::Separator);
    if !ext.is_empty() && !all.is_empty() {
        let always = all.iter().enumerate().map(|(i, a)| item(ALWAYS + i + 1, a)).collect();
        entries.push(menu::sub(format!("Always use for {ext} files"), always));
    }
    entries.push(menu::item(BROWSE, "Look for another app on this PC\u{2026}"));

    let picked = menu::show(owner.unwrap_or_default(), entries, Place::Centre(middle_of(owner)));
    match picked {
        0 => return false,
        BROWSE => browse(path, &ext),
        n if n > ALWAYS => {
            if let Some(a) = all.get(n - ALWAYS - 1) {
                always(&ext, a);
                open(path, a);
            }
        }
        n => {
            if let Some(a) = all.get(n - 1) {
                open(path, a);
            }
        }
    }
    true
}

/// "Pick the app for .ext files", with no file to open (what an app asks
/// for when it wants to be made a type's app): the apps Windows lists for
/// the type, the one picked set as its app. False when nothing was picked.
pub(crate) fn run_for_type(owner: Option<HWND>, ext: &str) -> bool {
    use crate::menu::{self, Entry, Place};
    let ext = ext.trim().to_lowercase();
    let mut all = apps(&ext, ASSOC_FILTER_RECOMMENDED);
    for a in apps(&ext, ASSOC_FILTER_NONE) {
        if !all.iter().any(|b| b.name.eq_ignore_ascii_case(&a.name)) {
            all.push(a);
        }
    }
    if all.is_empty() {
        return false;
    }
    let mut entries = vec![Entry::Header(format!("Always open {ext} files with"))];
    entries.extend(all.iter().enumerate().map(|(i, a)| menu::item(i + 1, a.name.as_str())));
    let picked = menu::show(owner.unwrap_or_default(), entries, Place::Centre(middle_of(owner)));
    match all.get(picked.wrapping_sub(1)) {
        Some(a) => {
            always(&ext, a);
            true
        }
        None => false,
    }
}

/// Opens `path` with `app`, as Windows' box does.
fn open(path: &str, app: &App) {
    let ok = unsafe {
        SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(path), None)
            .and_then(|item| item.BindToHandler::<_, IDataObject>(None, &BHID_DataObject))
            .and_then(|data| app.handler.Invoke(&data))
    };
    config::log(&format!("open with: {path} with {} ({}): {ok:?}", app.name, app.program));
}

/// Makes `app` what `ext` files open with from now on.
fn always(ext: &str, app: &App) {
    let Some(progid) = progid_for(ext, app) else {
        config::log(&format!("open with: no way to make {} the app for {ext}", app.name));
        crate::winset::tell(format!(
            "Cascade couldn't make {} the app for {ext} files. It's opening this one anyway.",
            app.name
        ));
        return;
    };
    if !crate::winset::defaults::set_choice(ext, &progid) {
        crate::winset::tell(format!(
            "Windows wouldn't let Cascade make {} the app for {ext} files. It's opening this one anyway.",
            app.name
        ));
    }
}

/// The ProgID Windows knows `app` by for `ext`: one registered for the type
/// with the same name, else `Applications\<program>.exe` (registered for
/// you, as Windows' own box does, when it isn't yet).
fn progid_for(ext: &str, app: &App) -> Option<String> {
    if let Some(c) =
        crate::winset::defaults::candidates(ext).into_iter().find(|c| c.name.eq_ignore_ascii_case(&app.name))
    {
        return Some(c.progid);
    }
    let program = std::path::Path::new(&app.program);
    let is_exe = program.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) && program.is_absolute();
    if !is_exe {
        return None;
    }
    register_program(program)
}

/// `Applications\<name>.exe` for `program`, adding its open command for you
/// when Windows doesn't have one.
fn register_program(program: &std::path::Path) -> Option<String> {
    let exe = program.file_name()?.to_string_lossy().into_owned();
    let key = format!("Applications\\{exe}\\shell\\open\\command");
    if crate::winset::reg_text(HKEY_CLASSES_ROOT, &key, "").is_none() {
        let command = format!("\"{}\" \"%1\"", program.display());
        if !crate::winset::set_reg_text(HKEY_CURRENT_USER, &format!("Software\\Classes\\{key}"), "", &command) {
            return None;
        }
    }
    Some(format!("Applications\\{exe}"))
}

/// "Look for another app on this PC": a program, picked in Windows' Open box,
/// opens the file (Windows' box offers it next time too).
fn browse(path: &str, ext: &str) {
    let Some(program) = crate::shell::choose_file("Open with", &[("Programs", "*.exe")]) else { return };
    let ok = crate::shell::launch(&program.to_string_lossy(), &format!("\"{path}\""), false);
    config::log(&format!("open with: {path} with {}: {ok}", program.display()));
    // Listed for the type from now on, as Windows does.
    if let (false, Some(exe)) = (ext.is_empty(), program.file_name()) {
        if register_program(&program).is_some() {
            let list = format!("Software\\Classes\\{ext}\\OpenWithList\\{}", exe.to_string_lossy());
            let _ = crate::winset::set_reg_text(HKEY_CURRENT_USER, &list, "", "");
        }
    }
}
