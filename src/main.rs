#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![allow(clippy::too_many_arguments)]

#[cfg(not(windows))]
compile_error!("Cascade is a Windows app.");

mod appicons;
mod archive;
mod annotate;
mod apps;
mod appwin;
mod audio;
mod autoplay;
mod avatar;
mod backdrop;
mod banner;
mod bgtasks;
mod brightness;
mod bulkrename;
mod bt;
mod capture;
mod calendar;
mod clipboard;
mod clipimport;
mod clipexport;
mod clips;
mod clockdata;
mod clockhost;
mod config;
mod cursors;
mod deskgrid;
mod deskicons;
mod deskosd;
mod deskslide;
mod desktops;
mod devices;
mod dictate;
mod diskmap;
mod disktree;
mod dock;
mod drafts;
mod dragmatch;
mod editbox;
mod eject;
mod drop;
mod ducker;
mod edges;
mod emoji;
mod fileindex;
mod files;
mod filesio;
mod fmp4;
mod gestures;
mod gfx;
mod glass;
mod glassmath;
mod helper;
mod highlight;
mod http;
mod icons;
mod ics;
mod intro;
mod intromath;
mod keygrab;
mod keyhook;
mod lang;
mod launcher;
mod legacy;
mod lens;
mod lensmath;
mod library;
mod lockscreen;
mod maker;
mod marks;
mod media;
mod menu;
mod netstate;
mod mft;
mod minanim;
mod mingpu;
mod minmath;
mod minpaint;
mod mixer;
mod mouseedge;
mod mousehook;
mod notchpop;
mod notifications;
mod nvml;
mod openwith;
mod openwithhost;
mod packages;
mod panelinfo;
mod pano;
mod panomath;
mod pomodoro;
mod prevpane;
mod preview;
mod priority;
mod quickmenu;
mod quickshare;
mod radios;
mod recorder;
mod recui;
mod renamer;
mod run;
mod rx;
mod scenes;
mod settings;
mod shell;
mod shellmode;
mod shellpool;
mod slide;
mod smart;
mod snapanim;
mod snapassist;
mod snapdrag;
mod snapflyout;
mod snip;
mod snipedit;
mod spring;
mod startlinks;
mod superdrag;
mod switcher;
mod sysmon;
mod systray;
mod tablet;
mod theme;
mod tools;
mod ui;
mod undelete;
mod update;
mod usage;
mod vdesk;
mod viewer;
mod viewzoom;
mod wallguest;
mod wallpaper;
mod weather;
mod widgets;
mod wifi;
mod winset;
mod wobble;
mod worldclock;
mod worldmap;

/// Messages worker threads post to the main (notch) window.
pub mod msg {
    use std::sync::atomic::{AtomicIsize, Ordering};
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

    pub const MEDIA: u32 = WM_APP + 1;
    pub const VOLUME: u32 = WM_APP + 2;
    pub const BRIGHTNESS: u32 = WM_APP + 3;
    pub const SPECTRUM: u32 = WM_APP + 4;
    pub const AUDIO_DEVICE: u32 = WM_APP + 5;
    pub const TRAY: u32 = WM_APP + 6;
    pub const APPBAR: u32 = WM_APP + 7;
    pub const RADIOS: u32 = WM_APP + 8;
    pub const BRIGHTNESS_LEVEL: u32 = WM_APP + 9;
    pub const ICON: u32 = WM_APP + 10;
    pub const WEATHER: u32 = WM_APP + 11;
    pub const UPDATE: u32 = WM_APP + 12;
    pub const OPEN_LAUNCHER: u32 = WM_APP + 13;
    pub const OPEN_SETTINGS: u32 = WM_APP + 14;
    pub const APPS: u32 = WM_APP + 15;
    pub const TRAY_ICON: u32 = WM_APP + 17;
    pub const OUTSIDE_CLICK: u32 = WM_APP + 18;
    pub const KEY_CHECK: u32 = WM_APP + 19;
    /// Alt+Tab: wParam 0 next, 1 previous, 2 commit, 3 cancel.
    pub const SWITCH: u32 = WM_APP + 20;
    /// The notifications widget's list (a boxed `notifications::Snapshot`).
    pub const NOTIFS: u32 = WM_APP + 21;
    /// A Win+key shortcut Cascade handles (wParam: the key, e.g. 'X').
    pub const SHORTCUT: u32 = WM_APP + 22;
    /// A stats reading (a boxed `sysmon::Readings`).
    pub const STATS: u32 = WM_APP + 23;
    /// The Start menu's recent files (a boxed `Vec<launcher::RecentFile>`).
    pub const RECENT: u32 = WM_APP + 24;
    /// The clipboard history (a boxed `clipboard::Clips`).
    pub const CLIPS: u32 = WM_APP + 25;
    /// A clipboard item is back on the clipboard, ready to paste (wParam 1) or not (0).
    pub const CLIP_PASTE: u32 = WM_APP + 26;
    /// Your calendar's events (a boxed `Vec<ics::Event>`).
    pub const CALENDAR: u32 = WM_APP + 27;
    /// The virtual desktops changed (no payload; read them with `desktops::read`).
    pub const DESKTOPS: u32 = WM_APP + 28;
    /// Wi-Fi networks in range (a boxed `wifi::Report`).
    pub const WIFI: u32 = WM_APP + 29;
    /// Bluetooth changed (no payload; read it with `bt::report`).
    pub const BLUETOOTH: u32 = WM_APP + 30;
    /// Cascade started late with Windows (see `shell::hint_late_autostart`).
    pub const AUTOSTART: u32 = WM_APP + 31;
    /// A window was sent to another desktop (wParam 1) or couldn't be (0); lParam is the window.
    pub const WINDOW_MOVED: u32 = WM_APP + 32;
    /// The windows on each virtual desktop (a boxed `Vec<Vec<desktops::DeskWindow>>`).
    pub const DESK_APPS: u32 = WM_APP + 33;
    /// Shell mode: Cascade's desktop window was clicked and has the focus.
    pub const DESKTOP: u32 = WM_APP + 34;
    /// A line for the notch from a worker thread (a boxed `String`).
    pub const NOTE: u32 = WM_APP + 35;
    /// Shell mode, switching now (wParam 1: to Cascade as the shell; 2: back to Explorer).
    pub const SHELL_SWITCH: u32 = WM_APP + 36;
    /// A Windows setting changed (see `winset`): the settings window shows the new value.
    pub const WIN_CHANGED: u32 = WM_APP + 37;
    /// A Windows-settings picker or button is waiting to run (see `winset::queue`).
    pub const WIN_ACTION: u32 = WM_APP + 38;
    /// Open the settings window (wParam: the page, plus one; 0 for where it was).
    pub const OPEN_SETTINGS_AT: u32 = WM_APP + 39;
    /// Files the Start menu's search found (a boxed `(u32, Vec<(String, String)>)`).
    pub const FILES: u32 = WM_APP + 40;
    /// Shell mode: the desktop's icons, read (a boxed `deskicons::Loaded`).
    pub const DESK_ITEMS: u32 = WM_APP + 41;
    /// Shell mode: read the desktop's icons again (something changed, or their setting).
    pub const DESK_ICONS: u32 = WM_APP + 42;
    /// Shell mode: show a desktop icon's menu (see `ui::DESK_MENU_FOR`).
    pub const DESK_MENU: u32 = WM_APP + 43;
    /// Snip now, after the delay that was asked for (wParam: the instance).
    pub const SNIP_NOW: u32 = WM_APP + 44;
    /// Shell mode: rename the selected desktop icon (its menu's Rename).
    pub const DESK_RENAME: u32 = WM_APP + 45;
    /// The clipboard reader was refused: bring Cascade's clipboard menu (or the
    /// widgets panel) to the front so Windows hands the history over.
    pub const CLIP_FRONT: u32 = WM_APP + 46;
    /// A picker changed the config file: read it again.
    pub const RELOAD: u32 = WM_APP + 47;
    /// Shell mode: a desktop item's menu, built on a thread of its own, to show (see `deskicons::item_menu`).
    pub const DESK_MENU_SHOW: u32 = WM_APP + 48;
    /// Start a snip (from `--snip`: Snip's taskbar button or Start).
    pub const SNIP: u32 = WM_APP + 49;
    /// Win+arrow (wParam: the key, plus 0x100 with Shift), for the window in front.
    pub const WIN_ARROW: u32 = WM_APP + 50;
    /// The Wi-Fi tool's reading (a boxed `(u32, Option<tools::wifi::Network>)`).
    pub const TOOL: u32 = WM_APP + 51;
    /// Open Start on its Tools page (from Tools' taskbar button).
    pub const OPEN_TOOLS: u32 = WM_APP + 52;
    /// The sign-in or unlock animation moved on (see `intro`): draw the parts.
    pub const INTRO: u32 = WM_APP + 53;
    /// Liquid Glass on screen stopped working (see `glass::fell_back`): place the panels again.
    pub const GLASS_FELL: u32 = WM_APP + 54;
    /// A volume key was pressed (see `keyhook`): show the volume pop-up even when the level didn't change.
    pub const VOLUME_KEY: u32 = WM_APP + 55;
    /// How the PC is connected changed (see `netstate`).
    pub const NETWORK: u32 = WM_APP + 56;
    /// An eject of a drive is about to start (wParam: its letter): Files lets go of the drive.
    pub const EJECT_LEAVE: u32 = WM_APP + 57;
    /// An eject of a drive ended (wParam: its letter; lParam: 1 when it worked): Files reads its drives again.
    pub const EJECT_DONE: u32 = WM_APP + 58;
    /// The widgets panel's Recycle Bin, recent files, drives and battery (a boxed `panelinfo::Info`).
    pub const PANEL_INFO: u32 = WM_APP + 59;
    /// Game clips' helper said something (a boxed `(capture::Event, String)`: the event and the game).
    pub const CAPTURE: u32 = WM_APP + 60;
    /// Packages changed (Settings' Features page, see `packages::changed`): read
    /// them again. wParam `packages::install::LET_GO`: first stop what runs
    /// from packages, one's being updated or removed.
    pub const PACKAGES: u32 = WM_APP + 61;
    /// A host package said something (a boxed `(String, packages::host::Said)`: its id and what; 0: hear what waited).
    pub const PACKAGE_SAID: u32 = WM_APP + 62;
    /// A touchpad gesture asks for something of Cascade's (wParam: one of
    /// `gestures::ask`; lParam 1 for right or up).
    pub const GESTURE: u32 = WM_APP + 63;
    /// A process with tray icons ended (wParam: its id): drop its icons.
    pub const TRAY_GONE: u32 = WM_APP + 64;
    /// An accent colour was picked in Windows' colour box (wparam: 0xRRGGBB).
    pub const ACCENT: u32 = WM_APP + 65;
    /// Clock (another process) changed clock.json, or wants the focus timer
    /// played, reset or skipped (wParam: one of `clockdata::POKE_*`).
    pub const CLOCK: u32 = WM_APP + 70;
    /// Scenes (see `scenes`): wParam says what (`scenes::FACTS`...), lParam a boxed value or a scene's id.
    pub const SCENES: u32 = WM_APP + 76;
    /// The key held to draw on the screen went down (wParam 1) or was let go of (0), see `annotate`.
    pub const ANNOTATE: u32 = WM_APP + 72;
    /// A window (wParam) is going into its button, heard before the app
    /// itself is done with it (see `minanim::watch`).
    pub const MINIMISING: u32 = WM_APP + 80;

    static TARGET: AtomicIsize = AtomicIsize::new(0);

    pub fn set_target(hwnd: HWND) {
        TARGET.store(hwnd.0 as isize, Ordering::Release);
    }

    pub fn post(msg: u32, w: usize, l: isize) -> bool {
        let h = TARGET.load(Ordering::Acquire);
        h != 0 && unsafe { PostMessageW(Some(HWND(h as *mut _)), msg, WPARAM(w), LPARAM(l)).is_ok() }
    }

    /// Says `text` in the notch (or a message box with the notch off), from any thread.
    pub fn note(text: impl Into<String>) {
        let ptr = Box::into_raw(Box::new(text.into()));
        if !post(NOTE, 0, ptr as isize) {
            drop(unsafe { Box::from_raw(ptr) });
        }
    }
}

/// Starts a thread with a name, so a performance check (Process Explorer,
/// `GetThreadDescription`) can tell which feature a busy thread belongs to.
pub(crate) fn named<F, T>(name: &str, f: F)
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    if let Err(e) = std::thread::Builder::new().name(name.into()).spawn(f) {
        config::log(&format!("couldn't start the {name} thread: {e}"));
    }
}

fn main() {
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    if std::env::args().any(|a| a == "--key-helper") {
        helper::run();
        return;
    }
    // Cascade's own apps, each in a process of its own (see `appwin`).
    let args: Vec<String> = std::env::args().collect();
    // Other apps' Open with, started by Windows in shell mode (see `openwithhost`).
    if args.iter().any(|a| a == openwithhost::FLAG) {
        openwithhost::serve();
        return;
    }
    let after = |flag: &str| args.iter().position(|a| a == flag).map(|i| args.get(i + 1).cloned());
    // Unsaved work for the app to bring back, instead of a file (see `drafts`).
    let recover = after("--recover").flatten();
    // Snip runs in the Cascade that's running: tell it to start one.
    // Sending with Quick Share: the files after the flag.
    if let Some(i) = args.iter().position(|a| a == "--quickshare-send") {
        quickshare::send::run(args[i + 1..].to_vec());
        return;
    }
    if args.iter().any(|a| a == "--snip") {
        if let Some(main) = helper::main_window() {
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                    Some(main),
                    msg::SNIP,
                    windows::Win32::Foundation::WPARAM(0),
                    windows::Win32::Foundation::LPARAM(0),
                );
            }
        }
        return;
    }
    if let Some(name) = after("--scene").flatten() {
        scenes::from_command_line(&name);
        return;
    }
    if let Some(path) = after("--disk") {
        diskmap::run(path);
        return;
    }
    // Bulk rename: the file with the paths to work on (see `bulkrename`).
    if let Some(list) = after("--rename") {
        bulkrename::run(list);
        return;
    }
    // Windows' everyday apps, Cascade's way (see `apps`).
    if args.iter().any(|a| a == "--calc") {
        apps::calc::run();
        return;
    }
    if args.iter().any(|a| a == "--camera") {
        apps::camera::run();
        return;
    }
    if args.iter().any(|a| a == "--clock") {
        apps::clock::run();
        return;
    }
    // Cascade's Run box (Win+R) and its Add to Start box (see `run`, `startlinks`).
    if args.iter().any(|a| a == "--run") {
        run::run_window();
        return;
    }
    if args.iter().any(|a| a == "--add-to-start") {
        startlinks::run_window();
        return;
    }
    if args.iter().any(|a| a == "--soundrec") {
        apps::soundrec::run();
        return;
    }
    if let Some(file) = after("--notepad") {
        apps::notepad::run(file.filter(|_| recover.is_none()), recover);
        return;
    }
    // Game clips' capture helper, for one game (see `capture::helper`).
    if let Some(i) = args.iter().position(|a| a == "--capture") {
        capture::helper::run(&args[i + 1..]);
        return;
    }
    if let Some(file) = after("--player") {
        apps::player::run(file);
        return;
    }
    // A screen recording in Clips' editor (Edit on the pop-up after one). It's
    // part of recording the screen, so it's there with the Clips package off.
    if let Some(Some(file)) = after("--edit-recording") {
        apps::clips::run_recording(file);
        return;
    }
    // Clips while its package is off: it's as good as uninstalled, so its
    // command lines open Settings > Cascade > Features, on Clips, instead.
    let clips_args = args.iter().any(|a| a == "--clips" || a == "--clips-import");
    if clips_args && std::env::var_os(packages::GUARD).is_none() && !packages::role_on("clips") {
        packages::open_page("clips");
        return;
    }
    // Game clips' settings, in Clips (`--clips --settings [key]`: at a setting, if one's named).
    if args.windows(2).any(|w| w[0] == "--clips" && w[1] == "--settings") {
        apps::clips::run_settings(after("--settings").flatten());
        return;
    }
    // Importing clips from Steam's game recording and Medal (see `clipimport`).
    if args.iter().any(|a| a == "--clips-import") {
        apps::clipimport::run();
        return;
    }
    // Game clips' gallery and editor (a clip to open in the editor, if any).
    // An installed package that plays Clips' role opens its own instead.
    if let Some(file) = after("--clips") {
        if std::env::var_os(packages::GUARD).is_none() {
            if let Some(p) = packages::role_package("clips") {
                let from = args.iter().position(|a| a == "--clips").unwrap_or(0);
                if p.run(&args[from..]) {
                    return;
                }
            }
        }
        apps::clips::run(file);
        return;
    }
    // A package's settings, drawn from its options (see `apps::pkgset`).
    if let Some(Some(id)) = after("--package-setup") {
        apps::pkgset::run(&id);
        return;
    }
    // Packages are in Settings (Cascade > Features), on one package if named.
    if let Some(id) = after("--packages") {
        packages::open_page(id.as_deref().unwrap_or(""));
        return;
    }
    // A tool's window (see `tools::win`): the tool, then any files to start with.
    if let Some(i) = args.iter().position(|a| a == "--tool") {
        match args.get(i + 1) {
            Some(id) => tools::win::run(id, args[i + 2..].to_vec()),
            // Tools' own taskbar button: Start, on its Tools page.
            None => {
                if let Some(main) = helper::main_window() {
                    unsafe {
                        let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                            Some(main),
                            msg::OPEN_TOOLS,
                            windows::Win32::Foundation::WPARAM(0),
                            windows::Win32::Foundation::LPARAM(0),
                        );
                    }
                }
            }
        }
        return;
    }
    if let Some(file) = after("--paint") {
        apps::paint::run(file.filter(|_| recover.is_none()), recover);
        return;
    }
    if let Some(path) = after("--files") {
        files::run(path);
        return;
    }
    if let Some(path) = after("--view") {
        viewer::run(path);
        return;
    }
    // The instant-search index, run with admin rights by its task (see `fileindex`).
    if std::env::args().any(|a| a == "--indexer") {
        fileindex::run_indexer();
        return;
    }
    // What Windows starts in shell mode: the guard, which starts Cascade
    // proper and keeps it running (see `shellmode`).
    if std::env::args().any(|a| a == "--shell") {
        shellmode::guard();
        return;
    }
    // Shell mode, switching now (see `shellmode::take_over`).
    if std::env::args().any(|a| a == "--shell-now") {
        shellmode::take_over();
        return;
    }
    // The way out of shell mode from Task Manager's Run box.
    if std::env::args().any(|a| a == "--shell-off") {
        shellmode::turn_off();
        return;
    }
    // After an update the new copy starts while the old one is still
    // shutting down, so give it a few seconds to let go.
    let updated = std::env::args().any(|a| a == "--updated");
    let mut tries = if updated { 50 } else { 1 };
    while !shell::claim_single_instance() {
        tries -= 1;
        if tries == 0 {
            // In shell mode a second copy at sign-in is routine (the guard's
            // and the sign-in task's both start): only one asked for by name
            // opens the settings.
            shellmode::detect();
    // Older builds had a Lighting page (OpenRGB): clear out what it left behind.
    legacy::spawn_cleanup();
            let quiet = shellmode::active() && !std::env::args().any(|a| a == "--settings");
            // Already running (e.g. "Cascade Settings" from the Start menu):
            // ask that copy to show its settings.
            if !quiet {
                shell::signal_running_instance();
            }
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    update::cleanup();
    shellmode::detect();
    // Other apps' Open with is Cascade's while it's the shell, Windows' otherwise.
    openwithhost::stand_in(shellmode::active());
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        // For dropping files on the taskbar (see `drop`).
        let _ = windows::Win32::System::Ole::OleInitialize(None);
    }
    if let Err(e) = ui::run() {
        use windows::core::{w, HSTRING};
        use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR};
        unsafe {
            MessageBoxW(None, &HSTRING::from(format!("Cascade could not start:\n{e}")), w!("Cascade"), MB_ICONERROR);
        }
    }
    // Shell mode, after Quit: Explorer takes over now that Cascade's windows are gone.
    shellmode::on_exit();
}
