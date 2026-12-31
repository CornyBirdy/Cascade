//! A setting that's a list of apps ("discord, spotify"), shown as one box
//! per app with an empty one after the last (see `clipset`'s `Kind::Apps`):
//! what's in the list, what the apps are called, and the menu each box opens.
//!
//! The setting itself is the same comma-separated line as before, so lists
//! typed by hand still read, and what's in them that isn't known here (an
//! app since uninstalled) is shown as it was written and kept.

use std::sync::Mutex;

use windows::Win32::Foundation::HWND;

use crate::menu::{self, Entry, Item, Place};

/// What a list is of: which apps its menu offers first, and what its empty box says.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Of {
    /// Apps to record the sound of, or not.
    Sound,
    /// Programs that are games.
    Games,
    /// Any program.
    Programs,
}

impl Of {
    pub fn hint(self) -> &'static str {
        match self {
            Of::Sound | Of::Programs => "Choose an app",
            Of::Games => "Choose a game",
        }
    }
}

/// An app as (program name in lower case without ".exe", what to call it).
type App = (String, String);

/// What a name is compared by.
fn key(name: &str) -> String {
    let n = name.trim().to_lowercase();
    n.strip_suffix(".exe").map(str::to_string).unwrap_or(n)
}

/// The names in a list, as they're written, each once.
pub fn split(list: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in list.split([',', ';']).map(str::trim).filter(|n| !key(n).is_empty()) {
        if !out.iter().any(|o| key(o) == key(name)) {
            out.push(name.to_string());
        }
    }
    out
}

/// `list` with `text` in box `at` (the one after the last adds to it).
/// Nothing in `text` takes the box away, several names make several boxes,
/// and a name another box has already isn't there twice.
pub fn put(list: &[String], at: usize, text: &str) -> String {
    let at = at.min(list.len());
    let others: Vec<String> = list.iter().enumerate().filter(|(i, _)| *i != at).map(|(_, n)| key(n)).collect();
    let new = split(text).into_iter().filter(|n| !others.contains(&key(n)));
    let mut out: Vec<String> = list[..at].to_vec();
    out.extend(new);
    out.extend(list.iter().skip(at + 1).cloned());
    out.join(", ")
}

/// The apps with a shortcut in the Start menu, and every app's name found so
/// far (`look`). None until it has looked.
static INSTALLED: Mutex<Option<Vec<App>>> = Mutex::new(None);
static NAMES: Mutex<Vec<App>> = Mutex::new(Vec::new());

/// Finds the installed apps, on a thread of its own, and has `hwnd` drawn
/// again once their names are known.
pub fn look(hwnd: HWND) {
    let hwnd = hwnd.0 as isize;
    crate::named("app names", move || {
        unsafe {
            use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let installed = installed();
        let mut names = installed.clone();
        add(&mut names, crate::capture::running_apps());
        add(&mut names, crate::ducker::audio_apps());
        *INSTALLED.lock().unwrap_or_else(|e| e.into_inner()) = Some(installed);
        *NAMES.lock().unwrap_or_else(|e| e.into_inner()) = names;
        crate::appwin::redraw(HWND(hwnd as *mut _));
    });
}

/// Adds the apps of `more` that `to` doesn't have.
fn add(to: &mut Vec<App>, more: Vec<App>) {
    for a in more {
        if !to.iter().any(|(k, _)| *k == a.0) {
            to.push(a);
        }
    }
}

fn installed() -> Vec<App> {
    let mut plain = Vec::new();
    let mut with_args = Vec::new();
    for (name, lnk) in crate::launcher::start_folder_shortcuts() {
        if name.to_lowercase().contains("uninstall") {
            continue;
        }
        let Some((target, args)) = (unsafe { crate::shellmode::link_parts(std::path::Path::new(&lnk)) }) else {
            continue;
        };
        if let Some(app) = program_of(&target, &args) {
            if args.trim().is_empty() { &mut plain } else { &mut with_args }.push((app, name));
        }
    }
    // An app's own shortcut names it, before one that opens it at something.
    let mut out = Vec::new();
    add(&mut out, plain);
    add(&mut out, with_args);
    out.sort_by_key(|(_, n)| n.to_lowercase());
    out
}

/// The program a shortcut runs, if it's an app's: not Windows' own tools,
/// nor an uninstaller, nor a web page as an app (its program is the browser's helper).
fn program_of(target: &str, args: &str) -> Option<String> {
    let lower = target.to_lowercase();
    if !lower.ends_with(".exe") || lower.contains(":\\windows\\") {
        return None;
    }
    let name = crate::capture::games::stem(target);
    // Discord and others start through an updater: "Update.exe --processStart Discord.exe".
    let args = args.to_lowercase();
    if let Some(rest) = args.split_once("--processstart").map(|(_, r)| r.trim_start_matches(['=', ' '])) {
        let app = match rest.strip_prefix('"') {
            Some(r) => r.split('"').next(),
            None => rest.split_whitespace().next(),
        };
        return app.map(key).filter(|a| !a.is_empty());
    }
    let skip = name.starts_with("unins") || matches!(name.as_str(), "update" | "chrome_proxy" | "msedge_proxy");
    (!skip).then_some(name)
}

/// What to call the app written as `name` in a list: its own name if it's
/// known, or as it's written.
pub fn shown(name: &str) -> String {
    let k = key(name);
    let names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
    match names.iter().find(|(a, _)| *a == k) {
        Some((_, n)) => n.clone(),
        None if name.to_lowercase().ends_with(".exe") => name[..name.len() - 4].to_string(),
        None => name.to_string(),
    }
}

/// What was picked in a box's menu.
pub enum Picked {
    /// This program.
    App(String),
    /// A program's file, to choose.
    File,
    /// A name, to type.
    Type,
}

const TYPE: usize = 1;
const FILE: usize = 2;
const FIRST: usize = 10;

/// The menu's lines, and the program each app's line stands for (from id
/// `FIRST` on). An app shows once, under the first heading that has it, and
/// not at all if another box has it. `now`: what's in the box.
fn entries(
    groups: Vec<(&str, Vec<App>)>,
    now: Option<&str>,
    taken: &[String],
    looking: bool,
) -> (Vec<Entry>, Vec<String>) {
    let now = now.map(key);
    let taken: Vec<String> = taken.iter().map(|t| key(t)).filter(|t| Some(t) != now.as_ref()).collect();
    let mut out = Vec::new();
    let mut ids: Vec<String> = Vec::new();
    let last = groups.len().saturating_sub(1);
    for (n, (head, mut apps)) in groups.into_iter().enumerate() {
        // The other ways in, over the long list of what's installed.
        if n == last {
            if !out.is_empty() {
                out.push(Entry::Separator);
            }
            out.push(menu::item(FILE, "Choose a program\u{2026}"));
            out.push(menu::item(TYPE, "Type a name\u{2026}"));
            out.push(Entry::Separator);
        }
        apps.retain(|(a, name)| {
            // A list may have the app by its name, too ("Google Chrome").
            !taken.contains(a) && !taken.contains(&key(name)) && !ids.contains(a) && a != "cascade"
        });
        apps.sort_by_key(|(_, n)| n.to_lowercase());
        if !apps.is_empty() {
            out.push(Entry::Header(head.into()));
        }
        for (app, name) in apps {
            let on = now.as_ref().is_some_and(|n| *n == app || *n == key(&name));
            out.push(menu::check(FIRST + ids.len(), name, on));
            ids.push(app);
        }
    }
    if looking {
        out.push(Entry::Item(Item { text: "Still finding installed apps\u{2026}".into(), ..Default::default() }));
    }
    while out.last() == Some(&Entry::Separator) {
        out.pop();
    }
    (out, ids)
}

/// Opens the menu of box `at` of `list`, and waits for what's picked.
pub fn pick(owner: HWND, of: Of, list: &[String], at: usize) -> Option<Picked> {
    let installed = INSTALLED.lock().unwrap_or_else(|e| e.into_inner()).clone();
    // Those running go by the name Start has for them, as their box will.
    let named = |mut apps: Vec<App>| {
        for (app, name) in &mut apps {
            if let Some((_, n)) = installed.iter().flatten().find(|(a, _)| a == app) {
                *name = n.clone();
            }
        }
        apps
    };
    let running = named(crate::capture::running_apps());
    let mut groups = Vec::new();
    if of == Of::Sound {
        groups.push(("With sound now", named(crate::ducker::audio_apps())));
    }
    groups.push(("Open now", running));
    // Ones opened since the names were found, for their boxes.
    {
        let mut names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
        for (_, apps) in &groups {
            add(&mut names, apps.clone());
        }
    }
    let looking = installed.is_none();
    groups.push(("Installed", installed.unwrap_or_default()));
    let (entries, ids) = entries(groups, list.get(at).map(String::as_str), list, looking);
    match menu::show(owner, entries, Place::Cursor) {
        0 => None,
        TYPE => Some(Picked::Type),
        FILE => Some(Picked::File),
        n => ids.get(n - FIRST).cloned().map(Picked::App),
    }
}

/// Windows' Open box, for a program; its name for a list. A name with a
/// comma in it can't be in one.
pub fn choose() -> Option<String> {
    let path = super::pick_file("Choose a program", &[("Programs", "*.exe")])?;
    let path = path.to_string_lossy();
    let app = crate::capture::games::stem(&path);
    let name = crate::icons::exe_description(&path).unwrap_or_else(|| app.clone());
    add(&mut NAMES.lock().unwrap_or_else(|e| e.into_inner()), vec![(app.clone(), name)]);
    Some(app)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(s: &str) -> Vec<String> {
        split(s)
    }

    #[test]
    fn lists_read_as_they_were_typed() {
        assert_eq!(
            list(" Discord, spotify.exe ;; Google Chrome,discord.exe, "),
            ["Discord", "spotify.exe", "Google Chrome"]
        );
        assert!(list("  ,").is_empty());
    }

    #[test]
    fn a_box_is_filled_changed_and_emptied() {
        let l = list("discord, spotify");
        assert_eq!(put(&[], 0, "cs2"), "cs2");
        assert_eq!(put(&l, 2, "chrome"), "discord, spotify, chrome");
        assert_eq!(put(&l, 0, "opera"), "opera, spotify");
        assert_eq!(put(&l, 0, ""), "spotify");
        assert_eq!(put(&l, 2, "  "), "discord, spotify");
        // Several typed at once, as in the old box, and one that's there already.
        assert_eq!(put(&l, 2, "chrome, vlc"), "discord, spotify, chrome, vlc");
        assert_eq!(put(&l, 2, "Discord.exe"), "discord, spotify");
        assert_eq!(put(&l, 1, "Spotify"), "discord, Spotify");
    }

    #[test]
    fn what_a_shortcut_runs() {
        let app = |t: &str, a: &str| program_of(t, a);
        assert_eq!(app(r"C:\Program Files\VideoLAN\VLC\vlc.exe", "").as_deref(), Some("vlc"));
        assert_eq!(
            app(r"C:\Users\me\AppData\Local\Discord\Update.exe", "--processStart Discord.exe").as_deref(),
            Some("discord")
        );
        assert_eq!(app(r"C:\x\Update.exe", "--processStart \"My App.exe\" -a").as_deref(), Some("my app"));
        assert_eq!(app(r"C:\Windows\System32\cmd.exe", ""), None);
        assert_eq!(app(r"C:\Program Files\Google\Chrome\Application\chrome_proxy.exe", "--app-id=x"), None);
        assert_eq!(app(r"C:\Games\x\unins000.exe", ""), None);
        assert_eq!(app(r"C:\Games\x\readme.txt", ""), None);
    }

    #[test]
    fn the_menu_has_each_app_once_and_not_ones_in_other_boxes() {
        let a = |k: &str, n: &str| (k.to_string(), n.to_string());
        let groups = vec![
            ("With sound now", vec![a("spotify", "Spotify"), a("discord", "Discord")]),
            ("Open now", vec![a("discord", "Discord"), a("chrome", "Google Chrome")]),
            ("Installed", vec![a("vlc", "VLC"), a("spotify", "Spotify")]),
        ];
        let (entries, ids) = entries(groups, Some("Discord.exe"), &list("Discord.exe, google chrome"), false);
        assert_eq!(ids, ["discord", "spotify", "vlc"]);
        // The one in the box is ticked, and nothing's left of a heading with no apps.
        assert!(entries.contains(&menu::check(FIRST, "Discord", true)));
        assert!(!entries.contains(&Entry::Header("Open now".into())));
        assert!(entries.contains(&menu::item(TYPE, "Type a name\u{2026}")));
    }
}
