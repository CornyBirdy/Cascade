//! Cascade Clips on its own: `cascade-clips.exe` (cascade.exe built with
//! the `clips-only` feature), for a PC without Cascade. Started with no
//! arguments, it does in the background what Cascade's window does for game
//! clips: it watches the window in front for games, starts the capture
//! helper (the same exe, `--capture`), takes the shortcuts while a game
//! records, and shows what happened as a small pop-up at the top of the
//! screen, since there's no notch. An icon in the tray opens Clips, its
//! settings, turns clips on or off, starts it with Windows, or quits.
//!
//! The rest is shared with Cascade as it is: the gallery and editor
//! (`--clips`), the settings (`--clips --settings`), the helper and the
//! `clips_*` lines of config.ini in %APPDATA%\Cascade. With Cascade running,
//! Cascade records, so this just opens Clips.
//!
//! It updates itself from its branch's pre-release (`update`): once a day it
//! looks for a newer build and says so in a pop-up; clicking that, the tray's
//! item or Update now in Clips' settings (`--update`) downloads it, swaps the
//! exe and starts the new one (`--updated`), which waits for this one to go.

use std::time::Instant;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::Registry::HKEY_CURRENT_USER;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::capture::{self, settings::Action, Event, This, Watch};
use crate::config::Config;
use crate::gfx::{Align, Color, Gfx, Layer};
use crate::msg;
use crate::update;

/// The background window's class (also how a second start finds the first,
/// and how Clips' settings tell it to read the config again).
pub const CLASS: PCWSTR = w!("CascadeClipsHost");
const POP_CLASS: PCWSTR = w!("CascadeClipsPop");

/// The tray icon's messages, and a window that came to the front.
const TRAY: u32 = WM_APP + 100;
const FRONT: u32 = WM_APP + 101;
/// Update now (Clips' settings start `cascade-clips.exe --update`, which tells the one running).
const UPDATE_NOW: u32 = WM_APP + 102;

/// The tray menu's items.
const OPEN: usize = 1;
const SETTINGS: usize = 2;
const ON: usize = 3;
const AUTOSTART: usize = 4;
const QUIT: usize = 5;
const CHECK: usize = 6;
const INSTALL: usize = 7;

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE: &str = "Cascade Clips";

/// The pop-up's timer, and how long it takes to fade.
const POP_TIMER: usize = 1;
const FADE_S: f32 = 0.18;

/// What clicking a pop-up opens.
#[derive(Clone)]
enum Then {
    Clip(std::path::PathBuf),
    Gallery,
    Settings,
    Update,
    Nothing,
}

/// The pop-up at the top middle of the main screen: a line about what just
/// happened, for a few seconds.
struct Pop {
    hwnd: HWND,
    gfx: Option<Gfx>,
    layer: Layer,
    text: String,
    dot: Color,
    then: Then,
    since: Instant,
    ms: u32,
}

struct Host {
    watch: Watch,
    cfg: Config,
    tray: NOTIFYICONDATAW,
    taskbar_created: u32,
    hook: HWINEVENTHOOK,
    pop: Pop,
}

thread_local! {
    static HOST: std::cell::RefCell<Option<Host>> = const { std::cell::RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Host) -> R) -> Option<R> {
    HOST.with(|h| h.try_borrow_mut().ok()?.as_mut().map(f))
}

/// "1:05", "1:02:03".
fn hms(s: u32) -> String {
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

fn autostart() -> bool {
    crate::winset::reg_text(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE).is_some()
}

fn set_autostart(on: bool) {
    if on {
        let Ok(exe) = std::env::current_exe() else { return };
        crate::winset::set_reg_text(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE, &format!("\"{}\"", exe.display()));
    } else {
        crate::winset::del_reg_value(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE);
    }
}

/// `cascade-clips.exe` with no arguments: game clips in the background, with
/// an icon in the tray.
pub fn run() {
    let args: Vec<String> = std::env::args().collect();
    let flag = |f: &str| args.iter().any(|a| a == f);
    let (updated, update_now) = (flag("--updated"), flag("--update"));
    unsafe {
        // Just updated: the old copy is still letting go of the game and the tray.
        if updated {
            for _ in 0..75 {
                if FindWindowW(CLASS, PCWSTR::null()).is_err() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
        }
        // Already running: it updates, or opens Clips.
        if let Ok(host) = FindWindowW(CLASS, PCWSTR::null()) {
            if update_now {
                let _ = PostMessageW(Some(host), UPDATE_NOW, WPARAM(0), LPARAM(0));
            } else {
                crate::appwin::launch(&["--clips"]);
            }
            return;
        }
        // Cascade is running (it records itself): just Clips.
        if crate::helper::main_window().is_some() {
            crate::appwin::launch(&["--clips"]);
            return;
        }
        let _ =
            windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
    }
    // The first start: game clips on, and starting with Windows (both can be turned off in the tray).
    let first = !crate::config::path().exists();
    let mut cfg = Config::load();
    if first {
        Config::set("clips", "true");
        set_autostart(true);
        cfg = Config::load();
    }
    update::cleanup();
    update::configure(&update::clips_channel(), &cfg.github_token);
    let instance = crate::appwin::instance();
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc),
            hInstance: instance,
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let pc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(pop_proc),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_HAND).unwrap_or_default(),
            lpszClassName: POP_CLASS,
            ..Default::default()
        };
        RegisterClassExW(&pc);
        let Ok(hwnd) = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS,
            w!("Cascade Clips"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance),
            None,
        ) else {
            return;
        };
        let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let pop = CreateWindowExW(ex, POP_CLASS, w!(""), WS_POPUP, 0, 0, 1, 1, None, None, Some(instance), None)
            .unwrap_or_default();
        msg::set_target(hwnd);
        let mut tray = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: TRAY,
            hIcon: crate::shell::app_icon(16).unwrap_or_default(),
            ..Default::default()
        };
        tip(&mut tray, cfg.clips.on);
        let _ = Shell_NotifyIconW(NIM_ADD, &tray);
        // Each window that comes to the front (checked for a game).
        let hook = SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            None,
            Some(on_front),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );
        let mut watch = Watch::new(hwnd);
        watch.configure(&cfg.clips);
        let host = Host {
            watch,
            cfg,
            tray,
            taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
            hook,
            pop: Pop {
                hwnd: pop,
                gfx: Gfx::new().ok(),
                layer: Layer::default(),
                text: String::new(),
                dot: Color(1.0, 1.0, 1.0, 1.0),
                then: Then::Gallery,
                since: Instant::now(),
                ms: 0,
            },
        };
        HOST.with(|h| *h.borrow_mut() = Some(host));
        if first {
            say("Cascade Clips is on: it's in the tray, and Alt+F10 saves a clip in a game", Then::Settings, 6000);
        } else if updated {
            let text = match update::current() {
                0 => "Cascade Clips is updated".to_string(),
                n => format!("Cascade Clips is updated to build {n}"),
            };
            say(&text, Then::Nothing, 4000);
        }
        if update_now {
            install();
        }
        spawn_update_check();
        // A game already in front.
        let _ = PostMessageW(Some(hwnd), FRONT, WPARAM(GetForegroundWindow().0 as usize), LPARAM(0));
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        if let Some(h) = HOST.with(|h| h.borrow_mut().take()) {
            let _ = Shell_NotifyIconW(NIM_DELETE, &h.tray);
            let _ = DestroyIcon(h.tray.hIcon);
            let _ = UnhookWinEvent(h.hook);
            let _ = DestroyWindow(h.pop.hwnd);
            // Dropping the watch stops a recording properly.
            drop(h);
        }
    }
}

/// When the last automatic look for an update was: this file's time.
fn checked_file() -> std::path::PathBuf {
    crate::config::path().with_file_name("clips-update-check")
}

/// Whether a day has gone by since the last automatic look.
fn check_due() -> bool {
    let age = std::fs::metadata(checked_file()).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
    age.is_none_or(|a| a >= std::time::Duration::from_secs(23 * 3600))
}

/// Looks for a newer build once a day (soon after starting, then as each day
/// passes while it runs), unless that's turned off; a pop-up says what it found.
fn spawn_update_check() {
    crate::named("clips update check", || loop {
        std::thread::sleep(std::time::Duration::from_secs(30));
        if Config::load().clips.update_auto && check_due() {
            let _ = std::fs::write(checked_file(), b"");
            if let Some(build) = update::newer() {
                msg::post(msg::UPDATE, update::AVAILABLE, build as isize);
            }
        }
        std::thread::sleep(std::time::Duration::from_secs(3600));
    });
}

/// An update going now (clicked twice, it still downloads once).
static INSTALLING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn install() {
    if !INSTALLING.swap(true, std::sync::atomic::Ordering::Relaxed) {
        update::spawn_install();
    }
}

/// What the updater said (`msg::UPDATE`), in a pop-up.
fn on_update(hwnd: HWND, what: usize, n: isize) {
    let (blue, green, amber) = (Color(0.3, 0.6, 1.0, 1.0), Color(0.42, 0.84, 0.52, 1.0), Color(1.0, 0.76, 0.2, 1.0));
    let (text, dot, then, ms) = match what {
        update::AVAILABLE => {
            update::set_available(n as u32);
            (format!("Cascade Clips build {n} is out \u{2014} click to update"), blue, Then::Update, 10_000)
        }
        update::CHECKED | update::UP_TO_DATE => {
            let text = match n {
                0 => "Cascade Clips is up to date".to_string(),
                n => format!("Cascade Clips is up to date (build {n})"),
            };
            (text, green, Then::Nothing, 3000)
        }
        update::INSTALLING => (format!("Updating Cascade Clips to build {n}\u{2026}"), blue, Then::Nothing, 60_000),
        // The new copy has started and waits for this one to go.
        update::INSTALLED => {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return;
        }
        update::NO_ACCESS => (
            "Couldn't reach Cascade Clips' downloads \u{2014} click to try again".to_string(),
            amber,
            Then::Update,
            6000,
        ),
        update::FAILED => {
            ("Couldn't update Cascade Clips \u{2014} click to try again".to_string(), amber, Then::Update, 6000)
        }
        _ => return,
    };
    if what != update::INSTALLING {
        INSTALLING.store(false, std::sync::atomic::Ordering::Relaxed);
    }
    with(|h| show(h, text, dot, then, ms));
}

/// The tray icon's tooltip.
fn tip(data: &mut NOTIFYICONDATAW, on: bool) {
    let text = if on { "Cascade Clips" } else { "Cascade Clips (off)" };
    data.szTip = [0; 128];
    for (d, s) in data.szTip.iter_mut().zip(text.encode_utf16()) {
        *d = s;
    }
}

unsafe extern "system" fn on_front(_: HWINEVENTHOOK, _: u32, hwnd: HWND, obj: i32, _: i32, _: u32, _: u32) {
    if obj != 0 {
        return;
    }
    if let Ok(host) = FindWindowW(CLASS, PCWSTR::null()) {
        let _ = PostMessageW(Some(host), FRONT, WPARAM(hwnd.0 as usize), LPARAM(0));
    }
}

/// Shows a pop-up (from inside a handler: the host is borrowed).
fn say(text: &str, then: Then, ms: u32) {
    with(|h| show(h, text.to_string(), Color(0.3, 0.6, 1.0, 1.0), then, ms));
}

fn show(h: &mut Host, text: String, dot: Color, then: Then, ms: u32) {
    let p = &mut h.pop;
    p.text = text;
    p.dot = dot;
    p.then = then;
    p.since = Instant::now();
    p.ms = ms;
    unsafe {
        SetTimer(Some(p.hwnd), POP_TIMER, 16, None);
    }
    draw_pop(p);
}

/// Draws the pop-up as it is now (fading in, shown, or fading out).
fn draw_pop(p: &mut Pop) -> bool {
    let t = p.since.elapsed().as_secs_f32();
    let end = p.ms as f32 / 1000.0;
    let alpha = (t / FADE_S).min(1.0).min(((end - t) / FADE_S).max(0.0));
    unsafe {
        if alpha <= 0.0 && t > FADE_S {
            let _ = ShowWindow(p.hwnd, SW_HIDE);
            return false;
        }
    }
    let Some(gfx) = &mut p.gfx else { return false };
    let k = unsafe { GetDpiForWindow(p.hwnd).max(96) as f32 / 96.0 };
    let tw = gfx.measure(&p.text, &gfx.fonts.body).min(560.0);
    let (w, hgt) = (tw + 58.0, 44.0);
    let (pw, ph) = ((w * k).ceil() as i32, (hgt * k).ceil() as i32);
    if gfx.begin(&mut p.layer, pw, ph, k).is_err() {
        return true;
    }
    {
        let pt = gfx.painter();
        pt.rrect(0.5, 0.5, w - 1.0, hgt - 1.0, hgt / 2.0, Color(0.09, 0.09, 0.1, 0.94));
        pt.stroke_rrect(0.5, 0.5, w - 1.0, hgt - 1.0, hgt / 2.0, Color::white(0.12), 1.0);
        pt.circle(24.0, hgt / 2.0, 5.0, p.dot);
        pt.text(&p.text, &gfx.fonts.body, 40.0, 0.0, tw + 4.0, hgt, Align::Left, Color::white(0.95));
    }
    // The top middle of the main screen's work area, sliding down a little as it comes.
    let mut wa = RECT::default();
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut wa as *mut _ as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    let drop = ((1.0 - (t / FADE_S).min(1.0)) * 10.0 * k) as i32;
    let pos = POINT { x: wa.left + (wa.right - wa.left - pw) / 2, y: wa.top + (20.0 * k) as i32 - drop };
    let _ = gfx.present(&p.layer, p.hwnd, pos, pw, ph, (alpha * 255.0) as u8);
    unsafe {
        let _ = SetWindowPos(
            p.hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
    // Fading needs frames; in between, it only waits to go.
    let fading = t < FADE_S || t > end - FADE_S;
    unsafe {
        SetTimer(
            Some(p.hwnd),
            POP_TIMER,
            if fading { 16 } else { ((end - FADE_S - t) * 1000.0).max(16.0) as u32 },
            None,
        );
    }
    true
}

unsafe extern "system" fn pop_proc(hwnd: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_TIMER if wp.0 == POP_TIMER => {
            if with(|h| draw_pop(&mut h.pop)) != Some(true) {
                let _ = KillTimer(Some(hwnd), POP_TIMER);
            }
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_LBUTTONUP => {
            let then = with(|h| {
                h.pop.ms = 0;
                h.pop.then.clone()
            });
            let _ = ShowWindow(hwnd, SW_HIDE);
            match then {
                Some(Then::Clip(path)) => crate::appwin::launch(&["--clips", &path.to_string_lossy()]),
                Some(Then::Settings) => crate::appwin::launch(&["--clips", "--settings"]),
                Some(Then::Gallery) => crate::appwin::launch(&["--clips"]),
                Some(Then::Update) => install(),
                Some(Then::Nothing) | None => {}
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, m, wp, lp),
    }
}

/// The helper said something: kept track of, and said in a pop-up (as the
/// notch says it in Cascade; see `ui::on_capture`).
fn on_capture(h: &mut Host, e: Event, game: String) {
    h.watch.on_event(&e);
    let c = &h.cfg.clips;
    if c.popups == "none" {
        return;
    }
    let all = c.popups == "all";
    let (red, green, amber, blue) = (
        Color(1.0, 0.27, 0.23, 1.0),
        Color(0.42, 0.84, 0.52, 1.0),
        Color(1.0, 0.76, 0.2, 1.0),
        Color(0.3, 0.6, 1.0, 1.0),
    );
    let (text, dot, then, ms) = match e {
        Event::Started { .. } if all && c.background() => {
            let what = if c.target == "everything" { "your screen".to_string() } else { game };
            (
                format!("Recording {what} \u{2014} {} ready to save", capture::settings::show_secs(c.seconds)),
                red,
                Then::Gallery,
                2500,
            )
        }
        Event::Started { .. } if all => {
            (format!("{game} \u{2014} {} records", c.record_key), blue, Then::Gallery, 2500)
        }
        Event::Saved { secs, path } => (format!("Clip saved \u{2014} {}", hms(secs)), green, Then::Clip(path), 4000),
        Event::Recording => (format!("Recording \u{2014} {} again to stop", c.record_key), red, Then::Gallery, 3000),
        Event::Recorded { secs, path } => {
            (format!("Recording saved \u{2014} {}", hms(secs)), green, Then::Clip(path), 4500)
        }
        Event::Marked if all || c.popups == "clips" => ("Bookmark added".to_string(), amber, Then::Gallery, 1800),
        Event::Problem(text) => (text, amber, Then::Settings, 6000),
        _ => return,
    };
    show(h, text, dot, then, ms);
}

/// The "record this window" key (see `ui::record_this_window`).
fn record_this(h: &mut Host) {
    let fg = unsafe { GetForegroundWindow() };
    let text = match h.watch.record_this(fg) {
        This::Started { name, add: Some(exe) } => {
            let mut list = h.cfg.clips.games.trim().trim_end_matches(',').to_string();
            if !list.is_empty() {
                list += ", ";
            }
            list += &exe;
            Config::set("clips_games", &list);
            reload(h);
            format!("Recording {name} \u{2014} added to your games")
        }
        This::Started { name, add: None } => format!("Recording {name}"),
        This::Already(name) => format!("Already recording {name}"),
        This::Nothing => "Bring a game's window to the front, then press it again".to_string(),
    };
    show(h, text, Color(1.0, 0.27, 0.23, 1.0), Then::Gallery, 3000);
}

/// The config file changed (Clips' settings, or the tray): read it again.
fn reload(h: &mut Host) {
    h.cfg = Config::load();
    h.watch.configure(&h.cfg.clips);
    tip(&mut h.tray, h.cfg.clips.on);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &h.tray);
    }
}

/// The tray icon's menu.
fn menu(hwnd: HWND) {
    let on = with(|h| h.cfg.clips.on).unwrap_or(false);
    let newer = update::available();
    let update_item = if newer > update::current() {
        crate::menu::item(INSTALL, format!("Update to build {newer}"))
    } else {
        crate::menu::item(CHECK, "Check for updates")
    };
    let entries = vec![
        crate::menu::item(OPEN, "Open Clips"),
        crate::menu::item(SETTINGS, "Settings"),
        crate::menu::Entry::Separator,
        crate::menu::check(ON, "Game clips on", on),
        crate::menu::check(AUTOSTART, "Start with Windows", autostart()),
        crate::menu::Entry::Separator,
        update_item,
        crate::menu::item(QUIT, "Quit Cascade Clips"),
    ];
    unsafe {
        let _ = SetForegroundWindow(hwnd);
    }
    match crate::menu::show(hwnd, entries, crate::menu::Place::Cursor) {
        OPEN => crate::appwin::launch(&["--clips"]),
        SETTINGS => crate::appwin::launch(&["--clips", "--settings"]),
        ON => {
            Config::set("clips", if on { "false" } else { "true" });
            with(reload);
        }
        AUTOSTART => set_autostart(!autostart()),
        CHECK => update::spawn_check(),
        INSTALL => install(),
        QUIT => unsafe {
            let _ = DestroyWindow(hwnd);
        },
        _ => {}
    }
}

unsafe extern "system" fn proc(hwnd: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        FRONT => {
            with(|h| h.watch.on_foreground(HWND(wp.0 as *mut _)));
            LRESULT(0)
        }
        WM_HOTKEY => {
            if let Some(a) = capture::action_of(wp.0 as i32) {
                with(|h| match a {
                    Action::This => record_this(h),
                    a => h.watch.on_hotkey(a),
                });
            }
            LRESULT(0)
        }
        msg::CAPTURE => {
            let b = Box::from_raw(lp.0 as *mut (Event, String));
            let (e, game) = *b;
            with(|h| on_capture(h, e, game));
            LRESULT(0)
        }
        msg::NOTE => {
            let b = Box::from_raw(lp.0 as *mut String);
            with(|h| show(h, *b, Color(1.0, 0.76, 0.2, 1.0), Then::Settings, 5000));
            LRESULT(0)
        }
        msg::RELOAD => {
            with(reload);
            LRESULT(0)
        }
        msg::UPDATE => {
            on_update(hwnd, wp.0, lp.0);
            LRESULT(0)
        }
        UPDATE_NOW => {
            install();
            LRESULT(0)
        }
        TRAY => {
            match (lp.0 & 0xFFFF) as u32 {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => crate::appwin::launch(&["--clips"]),
                WM_RBUTTONUP | WM_CONTEXTMENU => menu(hwnd),
                _ => {}
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        // Explorer restarted: the tray icon again.
        m if with(|h| h.taskbar_created == m) == Some(true) => {
            with(|h| Shell_NotifyIconW(NIM_ADD, &h.tray));
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, m, wp, lp),
    }
}
