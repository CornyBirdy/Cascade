//! The settings window ("Cascade Settings" in the Start menu). Laid out as
//! Windows 11's Settings: a sidebar with a short list of categories, each
//! opening a page of pages to go into (see `tree`), breadcrumbs and a back
//! arrow over each page, and settings as cards in groups, in a window that
//! sizes to the screen and can be resized. It moves
//! as Windows' does: pages slide in, the sidebar's marker glides to the page,
//! scrolling eases, toggles slide and hovers fade. Drawn with Direct2D like
//! the rest of Cascade; only the text boxes are native EDIT controls. Every
//! change is written to config.ini and applied at once.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Instant;

use windows::core::{w, Result, BOOL};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWINDOWATTRIBUTE};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::config::Config;
use crate::gfx::{Align, Color, Fonts, Gfx, Measure, Painter};
use crate::library::{self, Picker};
use crate::theme;
use crate::weather::Lookup;

pub mod tree;
mod board;
mod changelog;
mod deskdash;
mod features;
mod packages;
mod scenepick;
mod scenes;
mod wbpreview;
mod widgetboard;
mod winrows;

use features::FtPart;
use packages::PkgPart;
pub use features::{pick_tag, TAG_PICK};
pub use widgetboard::{pick_opt, OPT_PICK};
pub use scenepick::{run as pick_for_scene, SCENE_PICK};
use scenes::ScPart;

/// The window's size when it opens (less on a small screen), and the least it goes to.
const DEF_W: f32 = 1120.0;
const DEF_H: f32 = 840.0;
pub const MIN_W: f32 = 820.0;
pub const MIN_H: f32 = 560.0;
const SIDEBAR: f32 = 290.0;
/// Widest the cards get (a wide window centres them).
const MAX_CONTENT: f32 = 1040.0;
const ROW_H: f32 = 68.0;
const ROW_GAP: f32 = 4.0;
/// A group heading, and a row with no description (e.g. a sidebar shortcut).
const HEAD_H: f32 = 46.0;
const COMPACT_H: f32 = 52.0;
const TOP: f32 = 104.0;
const CARD: Color = Color(1.0, 1.0, 1.0, 0.048);
/// The sidebar: a page's height.
const NAV_H: f32 = 36.0;
/// The timer that runs the window's animations.
pub const ANIM_TIMER: usize = 77;
/// How long a page takes to slide in.
const PAGE_S: f32 = 0.30;
/// Each row after the title starts sliding in this much after the one
/// above it (up to `STAGGER_MOST` rows), so a page cascades in.
const STAGGER_S: f32 = 0.018;
const STAGGER_MOST: usize = 8;
/// How long an on/off state (a selection ring, a pill) takes to ease over.
const FADE_S: f32 = 0.16;
/// `fade` slots for a row's own parts, apart from its items' numbers.
const FADE_RESET: usize = 1000;
const FADE_KNOB: usize = 1001;
/// How long values read for drawing are kept (Windows' own settings are
/// slow to read; they're read again after this, or when anything changes).
const VALUES_S: f32 = 1.0;
/// How long a row brought in by another setting takes to grow open.
const GROW_S: f32 = 0.24;

fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// Eases both ways alike (for states that turn on and off).
fn smooth(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Windows' "Animation effects" (off: reduce motion).
fn windows_animates() -> bool {
    let mut on = BOOL(1);
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some(&mut on as *mut BOOL as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    on.as_bool()
}

fn hash_of(v: impl std::hash::Hash) -> u64 {
    use std::hash::Hasher;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

/// Draws page `page`'s icon (see `tree::Page::icon`) centred on (cx, cy):
/// a glyph of Windows' icon font, or for the notch, the taskbar and Start,
/// drawn.
fn page_icon(p: &Painter, f: &Fonts, page: usize, cx: f32, cy: f32, c: Color) {
    let Some(g) = tree::get(page) else { return };
    match (char::from_u32(g.icon).filter(|_| g.icon != 0), &f.icons) {
        (Some(ch), Some(font)) => p.text(&ch.to_string(), font, cx - 12.0, cy - 18.0, 24.0, 36.0, Align::Center, c),
        _ => match g.key {
            "pg_notch" => p.stroke_rrect(cx - 8.0, cy - 3.5, 16.0, 7.0, 3.5, c, 1.3),
            "pg_desktop" | "pg_taskbar" => {
                p.stroke_rrect(cx - 8.0, cy - 6.0, 16.0, 12.0, 2.0, c, 1.2);
                p.rrect(cx - 8.0, cy + 3.0, 16.0, 3.0, 1.0, c);
            }
            // Start: four panes.
            "pg_start" => {
                for (ox, oy) in [(-7.0, -7.0), (0.5, -7.0), (-7.0, 0.5), (0.5, 0.5)] {
                    p.stroke_rrect(cx + ox, cy + oy, 6.5, 6.5, 1.0, c, 1.2);
                }
            }
            _ => p.circle(cx, cy, 2.5, c),
        },
    }
}
/// Where a row that opens a page starts its title (after the page's icon).
const OPEN_PAD: f32 = 58.0;
/// How long a setting shown from search stays lit, then fades.
const FLASH_HOLD: f32 = 1.1;
const FLASH_FADE: f32 = 0.7;
/// Narrowest a segmented button gets (they widen to fit their labels).
const CHOICE_W: f32 = 84.0;
/// Each extra line of a wrapped description.
const LINE_H: f32 = 15.0;
/// Most lines a description wraps to.
const MAX_LINES: usize = 3;

pub const SECTIONS: [&str; 29] = [
    "General",
    "Appearance",
    "Notch",
    "Taskbar",
    "Start menu",
    "Windows & keys",
    "Widgets",
    "Screens",
    "Focus & weather",
    "Updates",
    "About",
    // Windows' own settings (see `winset`), after a rule in the sidebar.
    "Display",
    "Sound",
    "Network & internet",
    "Bluetooth & devices",
    "Glass & colour",
    "Apps",
    "Gaming",
    "Power & battery",
    "Time & language",
    "Accessibility",
    "Privacy & security",
    "Debloat",
    "System",
    // Cascade's newer pages, at the end so the numbers above stay put.
    "Home",
    "Motion",
    "Features",
    "Lock screen",
    "What's new",
];

/// The pages for Windows' own settings, by number (see `winset::page_for`).
pub mod page {
    pub const DISPLAY: usize = 11;
    pub const SOUND: usize = 12;
    pub const NETWORK: usize = 13;
    pub const DEVICES: usize = 14;
    pub const LOOK: usize = 15;
    pub const APPS: usize = 16;
    pub const GAMING: usize = 17;
    pub const POWER: usize = 18;
    pub const TIME: usize = 19;
    pub const ACCESS: usize = 20;
    pub const PRIVACY: usize = 21;
    pub const DEBLOAT: usize = 22;
    pub const SYSTEM: usize = 23;
    /// Cascade's own pages that other code opens.
    pub const KEYS: usize = 5;
    pub const HOME: usize = 24;
    pub const MOTION: usize = 25;
    pub const FEATURES: usize = 26;
    pub const LOCK: usize = 27;
    pub const CHANGELOG: usize = 28;
}

/// A line of the sidebar: a page, or a group's name over the pages after it.
#[derive(Clone, Copy, PartialEq)]
enum Nav {
    Page(usize),
    Group(&'static str),
}

/// The sidebar, in order: as Windows 11's Settings, a short list of
/// categories, each opening a page of the pages under it (see `tree`).
const NAV: [Nav; 10] = [
    Nav::Page(tree::HOME),
    Nav::Page(tree::PERSONALISE),
    Nav::Page(tree::DESKTOP),
    Nav::Page(tree::SCENES),
    Nav::Page(tree::SYSTEM),
    Nav::Page(tree::DEVICES),
    Nav::Page(tree::APPS),
    Nav::Page(tree::PRIVACY),
    Nav::Page(tree::CASCADE),
    // Room under the last page.
    Nav::Group(""),
];

/// Where page `section` is in the sidebar: where the category it's under is.
fn nav_pos(section: usize) -> Option<usize> {
    let top = if tree::get(section).is_some() { tree::top(section) } else { section };
    NAV.iter().position(|&s| s == Nav::Page(top))
}

/// Where sidebar entry `pos` starts (before scrolling).
fn nav_y(pos: usize) -> f32 {
    NAV_TOP + 6.0 + pos as f32 * NAV_H
}

/// The sidebar list's whole height.
fn nav_total() -> f32 {
    nav_y(NAV.len()) - NAV_TOP + 16.0
}

/// The blurred wallpaper behind the window (see `Settings::backdrop`): made
/// on a thread, for the screen it's for.
type Mica = (RECT, u32, u32, Vec<u8>);
static MICA_DONE: std::sync::Mutex<Option<Mica>> = std::sync::Mutex::new(None);
static MICA_PENDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The wallpaper of `screen`, a sixteenth of its size and blurred: drawn
/// back at full size, it's as soft as Windows' Mica.
fn mica_picture(screen: RECT) -> Option<Mica> {
    let (w, h) = (((screen.right - screen.left) / 16).max(8), ((screen.bottom - screen.top) / 16).max(8));
    let mut px = crate::wallpaper::thumbnail(w, h)?;
    for _ in 0..3 {
        blur(&mut px, w as usize, h as usize, 3);
    }
    // Mostly grey, as Mica is: only a hint of the wallpaper's colour.
    for p in px.as_chunks_mut::<4>().0 {
        let l = (p[0] as u32 * 29 + p[1] as u32 * 150 + p[2] as u32 * 77) / 256;
        for c in p.iter_mut().take(3) {
            *c = ((l * 3 + *c as u32) / 4) as u8;
        }
    }
    Some((screen, w as u32, h as u32, px))
}

/// Mica's tint over the wallpaper: Windows' dark grey, the picture only just
/// there; layered, the backdrop's neutral tone with a little more picture.
fn mica_tint() -> Color {
    if theme::layers() {
        theme::SURFACES_DARK.sunken.alpha(0.95)
    } else {
        Color(0.118, 0.118, 0.125, 0.93)
    }
}

/// The window's own colour under everything.
fn bg() -> Color {
    theme::app_bg()
}

/// A settings card: a faint lift over the page, or (layered) the raised tone
/// with a step more when `lit` by the pointer.
fn card_fill(lit: f32) -> Color {
    if theme::layers() {
        let c = theme::SURFACES_DARK.raised;
        Color(c.0 + 0.03 * lit, c.1 + 0.03 * lit, c.2 + 0.03 * lit, 1.0)
    } else {
        CARD.alpha(CARD.3 + 0.03 * lit)
    }
}

/// A card in `fill`: layered, a soft shadow under it and Acrylic's finish
/// on it (a fine edge lit along the top), so cards stand off the page;
/// otherwise just the fill. Settings' cards keep Acrylic's finish whatever
/// the look: Liquid Glass's sheen and lit rim made the page itself look like
/// the glass it sets up, which is meant for the shell's panels.
fn card(p: &Painter, x: f32, y: f32, w: f32, h: f32, r: f32, fill: Color) {
    if theme::layers() {
        let mut s = theme::settings_style();
        s.glass = false;
        s.raised = fill;
        s.surface(p, x, y, w, h, r, theme::Depth::Raised);
    } else {
        p.rrect(x, y, w, h, r, fill);
    }
}

/// A box blur of `radius` over BGRA pixels, across then down.
fn blur(px: &mut [u8], w: usize, h: usize, radius: usize) {
    let mut line = Vec::new();
    for (len, step, count, stride) in [(w, 4, h, w * 4), (h, w * 4, w, 4)] {
        for n in 0..count {
            let base = n * stride;
            line.clear();
            line.extend((0..len).map(|i| {
                let o = base + i * step;
                [px[o] as u32, px[o + 1] as u32, px[o + 2] as u32, px[o + 3] as u32]
            }));
            for i in 0..len {
                let (a, b) = (i.saturating_sub(radius), (i + radius).min(len - 1));
                let mut sum = [0u32; 4];
                for v in &line[a..=b] {
                    for c in 0..4 {
                        sum[c] += v[c];
                    }
                }
                let o = base + i * step;
                for c in 0..4 {
                    px[o + c] = (sum[c] / (b - a + 1) as u32) as u8;
                }
            }
        }
    }
}

/// The page that lists what the search box found: one past the real sections,
/// so it has no sidebar entry. Its rows are the matching rows of the others.
const SEARCH: usize = SECTIONS.len();
/// First-run setup: its steps are pages after the search page, with no sidebar (see `setup_rows`).
pub const SETUP: usize = SECTIONS.len() + 1;
/// Cascade > Features (see `packages::open_page`).
pub const FEATURES_PAGE: usize = tree::FEATURES;
const SETUP_STEPS: usize = 5;
/// The bar along the bottom of setup (Back, Skip, Next).
const SETUP_BAR: f32 = 68.0;
/// The search box's id (for its change notifications) and place in the sidebar.
pub const SEARCH_ID: usize = 900;
const SEARCH_BOX: (f32, f32, f32, f32) = (14.0, 18.0, SIDEBAR - 28.0, 32.0);
/// Where the sidebar's section list starts, under the search box.
const NAV_TOP: f32 = 64.0;
const BOX_BG: Color = Color(0.169, 0.169, 0.169, 1.0);

/// What the search box found: the settings that match what was typed, each
/// group under a heading naming its section, and which section each came
/// from (for `shown`, which goes by the section a row really belongs to).
struct Found {
    rows: Vec<Row>,
    from: Vec<(&'static str, usize)>,
}

thread_local! {
    static FOUND: RefCell<Found> = const { RefCell::new(Found { rows: Vec::new(), from: Vec::new() }) };
}

/// Other words people look a setting up by (what it's called elsewhere, or
/// what it's for), so a search for "mouse acceleration" finds "Enhance
/// pointer precision" however the setting itself is named.
fn aliases(key: &str) -> &'static str {
    match key {
        "pg_clips" | "clips" | "clips_capture" => "replay instant replay clip clipping shadowplay record game recording highlights capture buffer medal steam",
        "clips_record_key" | "clips_mode" => "record recording manual start stop hotkey shortcut capture video",
        "clips_mark_key" => "bookmark marker timeline marker flag moment hotkey shortcut",
        "clips_this_key" | "clips_games" => "game not detected not found missing add game manual window hotkey",
        "clips_two_games" => "two second game switch follow stay first front hold another",
        "clips_target" => "record everything desktop whole screen fullscreen apps all the time background",
        "clips_key" => "save clip hotkey shortcut instant replay",
        "clips_shot_key" | "clips_shot_copy" => "screenshot screen shot capture picture image print screen prtsc hotkey shortcut clipboard",
        "clips_preset" | "clips_quality" | "clips_codec" | "clips_fps" | "clips_resolution" => "quality preset low balanced high ultra custom bitrate resolution frame rate fps codec",
        "clips_app" => "gallery editor trim cut clips videos recordings watch settings options cascade clips",
        "clips_timeline" | "clips_timeline_seconds" => "timeline background recording disk storage space steam rewind hours calculator",
        "clips_highlights" => "highlights kills deaths ace mvp rounds won events moments markers automatic counter-strike counter strike cs2 csgo steam timeline",
        "clips_seconds" | "clips_limits" | "clips_ram_mb" => "clip length memory ram limit space calculator how long automatic advanced",
        "pg_scenes" | "scenes" => "scene modes routines mode routine automation automations automate automatic shortcuts bixby tasker if then trigger condition when gaming bedtime focus schedule profile profiles",
        "pg_features" | "features" => "features extras packages package plugins plug-ins add-ons addons extensions mods install uninstall update remove store optional turn on off",
        "pg_packages" | "packages" => "packages package plugins plug-ins add-ons addons extensions mods install store make your own sdk developer mode ai prompt load folder zip github link",
        "pg_changelog" | "changelog" => "changelog change log whats new what's new release notes patch notes version history updates",
        "taskbar_auto_full" => "dock bar floating full width maximised maximized flush switch automatic auto lumabar island",
        "taskbar_screen_apps" => "multi monitor multiple screens displays windows only this screen per screen separate each",
        "taskbar_screen_running" => "multi monitor multiple screens displays pinned apps per screen contents running only",
        "taskbar_screen_search" => "multi monitor multiple screens displays search box per screen contents",
        "taskbar_screen_clock" => "multi monitor multiple screens displays clock per screen contents",
        "annotate" | "annotate_key" => "annotate annotation annotations draw drawing live screen pen arrow circle square box highlight present presentation zoomit epic pen overlay hotkey shortcut",
        "win_mouse_precision" => "mouse acceleration accel pointer precision enhance raw input sensitivity",
        "win_mouse_speed" => "mouse sensitivity dpi cursor speed pointer",
        "win_mouse_wheel" => "mouse scroll wheel speed scrolling lines",
        "win_mouse_sideways" => "mouse horizontal scroll tilt wheel",
        "win_mouse_primary" => "mouse left handed right handed swap buttons",
        "win_mouse_dblclick" => "mouse double click speed",
        "win_mouse_trails" => "mouse cursor trail",
        "win_mouse_sonar" => "mouse locate find cursor pointer ctrl",
        "win_mouse_vanish" => "mouse hide cursor typing",
        "win_mouse_snap" => "mouse snap default button dialog",
        "win_mouse_shadow" => "mouse cursor shadow",
        "pg_pointer" | "cursor_look" | "cursor_colour_look" | "cursor_custom" | "cursor_finish" | "cursor_edge" => {
            "mouse cursor custom cursors pointer scheme theme skin arrow hand black white colour color"
        }
        "win_cursor_size" | "win_acc_pointer" => "mouse cursor pointer size bigger larger",
        "cursor_pack_pick" => "mouse custom cursors cursor scheme theme skin download import install cur ani inf zip",
        "win_kb_delay" | "win_kb_rate" => "keyboard key repeat typing speed",
        "win_kb_blink" => "keyboard caret text cursor blink",
        "win_kb_cues" => "keyboard accelerator underline alt",
        "win_night" | "win_night_strength" | "win_night_schedule" => "blue light warm colours eye strain",
        "win_scale" => "dpi zoom text size bigger",
        "win_resolution" => "monitor screen size pixels",
        "win_refresh" => "monitor hz fps 144 165 240 smooth",
        "win_hdr" => "hdr10 high dynamic range",
        "win_time_24h" => "military time clock format 12 hour",
        "win_dnd" | "win_dnd_schedule" | "win_dnd_fullscreen" | "win_toasts" => {
            "focus assist quiet hours do not disturb dnd schedule sleep notifications"
        }
        "win_airplane" => "flight mode radios",
        "win_camera" => "webcam privacy",
        "win_mic_access" | "win_mic" | "win_input" => "microphone mic privacy recording",
        "win_game_mode" | "win_gpu_hags" | "win_gpu_vrr" | "win_gpu_windowed" => "games fps latency performance",
        "win_snap" | "win_snap_layouts" | "win_snap_suggest" => "multitasking windows tile arrange",
        "win_signin_wake" => "password lock sleep wake require sign in",
        "win_notif_lock" | "win_notif_sounds" => "notifications toast lock screen sound",
        "win_file_ext" | "win_hidden" | "win_full_path" | "win_compact_view" | "win_recent_items" => {
            "file explorer folder options"
        }
        k if k.starts_with("win_gesture") => "touchpad trackpad gestures swipe three four fingers tap task view desktops",
        k if k.starts_with("win_tp_") => "touchpad trackpad laptop tap click scroll zoom pinch gestures",
        k if k.starts_with("win_wu_") || k == "win_update" => "windows update pause active hours restart patch",
        "win_brightness" => "screen brightness dim monitor backlight",
        "win_app_notifs" => "notifications per app turn off toasts",
        "win_sense_when" | "win_sense_bin" | "win_sense_downloads" => "storage sense clean recycle bin downloads temporary files",
        "win_dev_mode" | "win_sudo" | "win_terminal" | "win_ps_scripts" | "win_long_paths" => {
            "for developers developer mode sudo terminal powershell execution policy long paths"
        }
        "win_hand" | "win_pen_effects" | "win_pen_cursor" => "pen windows ink stylus handedness left right",
        "win_usb_errors" | "win_usb_weak" => "usb notifications charging",
        "win_net_profile" | "win_net_discovery" | "win_net_files" => {
            "network profile public private discovery file printer sharing advanced sharing settings"
        }
        "win_region" | "win_format" => "country region locale regional format language",
        "win_dst" => "daylight saving summer time",
        "win_type_suggest" | "win_type_multi" | "win_type_autocorrect" | "win_type_spelling" | "win_type_insights" => {
            "typing text suggestions autocorrect spelling keyboard"
        }
        "win_sound_flash" => "hearing deaf visual notifications sound sentry flash",
        "win_mouse_keys" => "mouse keys number pad numpad",
        "win_dynamic_lock" | "win_restart_apps" => "sign-in options lock phone bluetooth",
        "win_search_history" | "win_search_msa" | "win_search_aad" => "search permissions history cloud bing",
        "win_bitlocker" => "bitlocker encryption",
        _ => "",
    }
}

/// Finds the settings that match every word of `query` in their name,
/// description, key or where they are. Each page's are listed under a
/// heading naming where it is ("System › Display"), which opens it.
fn search(query: &str) {
    let cfg = Config::load();
    search_in(query, &|k: &str| cfg.get(k));
}

/// `search`, with settings read by `get` (a package that's off isn't found).
fn search_in(query: &str, get: &dyn Fn(&str) -> String) {
    let words: Vec<String> = query.to_lowercase().split_whitespace().map(str::to_string).collect();
    let (mut out, mut from) = (Vec::new(), Vec::new());
    if !words.is_empty() {
        for s in tree::TREE..tree::TREE + tree::PAGES.len() {
            if packages::page_off(s, get) {
                continue;
            }
            let name = tree::trail(s);
            let hits: Vec<Row> = searchable(s)
                .into_iter()
                .chain(clips_rows(s))
                .filter(|r| {
                    let extra = match r.ctl {
                        Ctl::Chips(chips) => chips.iter().map(|(_, l)| *l).collect::<Vec<_>>().join(" "),
                        Ctl::Tiles(p) => p.options().iter().map(|(l, _)| *l).collect::<Vec<_>>().join(" "),
                        _ => String::new(),
                    };
                    let text = format!(
                        "{} {} {} {} {} {}",
                        r.title,
                        r.desc,
                        r.key.replace('_', " "),
                        name,
                        extra,
                        aliases(r.key)
                    )
                    .to_lowercase();
                    words.iter().all(|w| text.contains(w))
                })
                .collect();
            if hits.is_empty() {
                continue;
            }
            out.push(heading(tree::PAGES[s - tree::TREE].key, name));
            for r in hits {
                from.push((r.key, s));
                out.push(r);
            }
        }
        if out.is_empty() {
            out.push(row(
                "search-none",
                "Nothing matches that",
                "Try another word: a setting's name, or what it does.",
                Ctl::Note,
            ));
        }
    }
    FOUND.with(|f| *f.borrow_mut() = Found { rows: out, from });
}

/// The rows of page `s` that search can list: not headings, notes, folds,
/// previews or galleries; the Motion page's animation cards as switches.
fn searchable(s: usize) -> Vec<Row> {
    let mut out = Vec::new();
    for r in rows(s) {
        match r.ctl {
            Ctl::Heading | Ctl::Note | Ctl::More | Ctl::Preview(_) | Ctl::Pointers | Ctl::Looks(_) | Ctl::Links(_) => {}
            // The Bluetooth list is found as a link to its page.
            Ctl::Devices => out.push(row(
                r.key,
                "Add or remove Bluetooth devices",
                "Pair, connect, disconnect or remove headphones, mice, controllers and phones.",
                Ctl::Open(tree::BLUETOOTH),
            )),
            // Cascade's own packages by name, each as a link to its row.
            Ctl::Features => out.extend(
                crate::packages::catalog::all()
                    .iter()
                    .map(|m| row(packages::row_key(&m.id), &m.name, &m.description, Ctl::Open(tree::FEATURES))),
            ),
            Ctl::Packages => out.push(row(
                r.key,
                "Install a package from a link or a zip, or make your own",
                "Paste a GitHub repo, pick a zip, copy the AI prompt or turn on Developer mode.",
                Ctl::Open(tree::PACKAGES),
            )),
            Ctl::Scenes => out.push(row(
                r.key,
                "Make, change or turn on a scene",
                "Modes and routines: when something happens, Cascade does what you picked.",
                Ctl::Open(tree::SCENES),
            )),
            Ctl::Widgets => out.push(row(
                r.key,
                "Add, move or remove widgets",
                "Drag widgets onto the taskbar, the widgets panel or the desk dashboard.",
                Ctl::Open(tree::WIDGETS),
            )),
            Ctl::Cards(Shelf::Motion) => {
                out.extend(library::MOTION.iter().map(|c| row(c.key, c.name, c.desc, Ctl::Toggle)));
            }
            Ctl::Cards(_) => {}
            _ => out.push(r),
        }
    }
    out
}

/// Game clips' settings, which are set in Clips (see `apps::clipset`): found
/// by search on the Game clips page, each a button that opens Clips at it.
fn clips_rows(s: usize) -> Vec<Row> {
    if tree::get(s).is_none_or(|g| g.key != "pg_clips") {
        return Vec::new();
    }
    crate::apps::clipset::ROWS
        .iter()
        .filter(|r| in_clips(r.key))
        .map(|r| row(r.key, r.title, r.desc, Ctl::Button("Open in Clips")))
        .collect()
}

/// Whether `key` is one of game clips' settings that live in Clips.
pub fn in_clips(key: &str) -> bool {
    crate::apps::clipset::has(key) && tree::home_of(key).is_none()
}

/// Opens Clips on its settings (at setting `key`, if any).
pub fn open_in_clips(key: Option<&str>) {
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
    match key {
        Some(k) => crate::appwin::launch(&["--clips", "--settings", k]),
        None => crate::appwin::launch(&["--clips", "--settings"]),
    }
}

/// Settings whose name holds every word of `query`, for the Start menu's
/// search: (the setting's name, where it is, its page, its key), the best few.
pub fn find(query: &str) -> Vec<(String, &'static str, usize, &'static str)> {
    let cfg = Config::load();
    find_in(query, &|k: &str| cfg.get(k))
}

/// `find`, with settings read by `get` (a package that's off isn't found).
fn find_in(query: &str, get: &dyn Fn(&str) -> String) -> Vec<(String, &'static str, usize, &'static str)> {
    let words: Vec<String> = query.to_lowercase().split_whitespace().map(str::to_string).collect();
    if words.is_empty() || query.trim().len() < 3 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for s in tree::TREE..tree::TREE + tree::PAGES.len() {
        // A package that's off isn't found (its settings go with it).
        if packages::page_off(s, get) {
            continue;
        }
        let name = tree::trail(s);
        let last = tree::PAGES[s - tree::TREE].title;
        for r in searchable(s).into_iter().chain(clips_rows(s)) {
            // A row that opens a page is found by that page's name alone.
            if matches!(r.ctl, Ctl::Open(_)) {
                continue;
            }
            let text = format!("{} {} {}", r.title, name, aliases(r.key)).to_lowercase();
            if words.iter().all(|w| text.contains(w.as_str())) {
                out.push((r.title.to_string(), name, s, r.key, last));
            }
        }
    }
    // Page names that match come first ("display" finds the Display page).
    out.sort_by_key(|(t, _, _, _, page)| {
        (!page.to_lowercase().starts_with(&words[0]), !t.to_lowercase().starts_with(&words[0]))
    });
    let mut out: Vec<_> = out.into_iter().map(|(t, n, s, k, _)| (t, n, s, k)).collect();
    out.truncate(3);
    out
}

#[derive(Clone, Copy)]
enum Unit {
    Fps,
    Px,
    Ms,
    Min,
    Times,
    Percent,
    Count,
    Seconds,
    Db,
}

#[derive(Clone)]
enum Ctl {
    Toggle,
    Slider {
        min: f32,
        max: f32,
        step: f32,
        unit: Unit,
    },
    Text {
        secret: bool,
    },
    /// A shortcut: click it, then press the keys (see `keygrab`); nothing
    /// is typed. With `mouse`, a tablet button's: a chevron at its end lists
    /// right-click, middle-click, the eraser and nothing too.
    Keys {
        mouse: bool,
    },
    /// Segmented buttons: (config value, label).
    Choice(&'static [(&'static str, &'static str)]),
    Button(&'static str),
    /// A value to pick from a list (Windows' settings: a resolution, a
    /// device...): shows the value, and clicking it shows the list.
    Pick,
    /// The themes, as a grid of samples to click.
    Gallery,
    /// An accent colour as dots to click: Cascade's (true: Windows' own),
    /// the first dot following the other one, then Windows' palette
    /// (`theme::PALETTE`), then + for any colour.
    Accents(bool),
    /// Tiles to drag between lanes (which widgets show, where and in what order).
    Board(Board),
    /// The screens as they sit on the desk, to drag into place and click to choose.
    Arrange,
    /// The pen tablet's pressure curve, with points to drag (tip, softness,
    /// full press) and the pen's pressure now on it.
    PenCurve,
    /// A pad to try the pen on.
    PenPad,
    Note,
    /// The maker's mark: small and grey, opens their page.
    Maker,
    /// A group title with no control.
    Heading,
    /// A choice made from drawn pictures (see `library::Picker`).
    Tiles(Picker),
    /// Switches as pills to click: (setting, label).
    Chips(&'static [(&'static str, &'static str)]),
    /// The looks gallery (true: the built-in ones only, for first-run setup).
    Looks(bool),
    /// Cards with a picture and a switch (see `library::Card`).
    Cards(Shelf),
    /// Shortcut cards that open other pages: (label, page).
    Links(&'static [(&'static str, usize)]),
    /// The page's part of Cascade drawn as it's set up now (true: with Start open).
    Preview(bool),
    /// Every mouse pointer as it's set up now, over light and dark (see `cursors`).
    Pointers,
    /// The fold: the rows under it show only once it's clicked open.
    More,
    /// Opens another page (see `tree`): the whole card is the button, with
    /// the page's icon before its name and a chevron after.
    Open(usize),
    /// Bluetooth: Add device (looking nearby, pairing with Cascade's own
    /// prompts) and the paired devices, to connect, disconnect or remove.
    Devices,
    /// Every feature, built in or a package, to search, filter, turn on or
    /// off, install and remove (see `features`).
    Features,
    /// Packages from elsewhere: install one from a link or a zip, or make
    /// one (see `packages`).
    Packages,
    /// Scenes: the list of them, and the editor (see `scenes`).
    Scenes,
    /// Every widget and where it shows: a picture of the taskbar, the
    /// widgets panel and the desk dashboard to drag them onto from a bank
    /// (see `widgetboard`).
    Widgets,
}

/// Which cards a `Ctl::Cards` row shows.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Shelf {
    /// The animations.
    Motion,
    /// The extras first-run setup offers.
    Setup,
}

#[derive(Clone)]
struct Row {
    key: &'static str,
    title: &'static str,
    desc: &'static str,
    ctl: Ctl,
}

const fn row(key: &'static str, title: &'static str, desc: &'static str, ctl: Ctl) -> Row {
    Row { key, title, desc, ctl }
}

fn heading(key: &'static str, title: &'static str) -> Row {
    row(key, title, "", Ctl::Heading)
}

fn row_h(r: &Row) -> f32 {
    match r.ctl {
        Ctl::Heading => HEAD_H,
        Ctl::Gallery => BOARD_HEAD + gallery_rows() as f32 * (SWATCH_H + SWATCH_GAP) - SWATCH_GAP + 16.0,
        Ctl::Accents(_) => BOARD_HEAD + accent_rows() as f32 * (DOT + DOT_GAP) - DOT_GAP + 16.0,
        // Sized to what its lanes hold in `refit`; this is only a first guess.
        Ctl::Board(b) => BOARD_HEAD + b.lanes().len() as f32 * 70.0 + 16.0,
        Ctl::Arrange => BOARD_HEAD + ARRANGE_H + 16.0,
        Ctl::PenCurve => BOARD_HEAD + CURVE_H + 16.0,
        Ctl::PenPad => BOARD_HEAD + PAD_H + 16.0,
        Ctl::Note | Ctl::Maker => ROW_H,
        // Sized to the window in `refit`; this is only a first guess.
        Ctl::Tiles(_) | Ctl::Chips(_) | Ctl::Links(_) => BOARD_HEAD + 140.0,
        Ctl::Looks(_) | Ctl::Cards(_) => BOARD_HEAD + 480.0,
        Ctl::Preview(_) | Ctl::Pointers | Ctl::Devices | Ctl::Features | Ctl::Packages | Ctl::Scenes | Ctl::Widgets => 400.0,
        Ctl::More => ROW_H,
        _ if r.desc.is_empty() => COMPACT_H,
        _ => ROW_H,
    }
}

fn slider(min: f32, max: f32, step: f32, unit: Unit) -> Ctl {
    Ctl::Slider { min, max, step, unit }
}

/// Room for a board row's title and description, above its lanes.
const BOARD_HEAD: f32 = 58.0;
/// The pressure graph's height (and width), and the test pad's height.
const CURVE_H: f32 = 190.0;
const PAD_H: f32 = 220.0;
/// The screen arrangement's height, and the room around the screens in it.
const ARRANGE_H: f32 = 230.0;
const ARRANGE_PAD: f32 = 20.0;

/// The screens of an arrangement filling `area` (logical units): how many
/// desktop pixels a unit is, and each screen's box.
fn screen_boxes(area: (f32, f32, f32, f32), rects: &[RECT]) -> (f32, Vec<(f32, f32, f32, f32)>) {
    let (l, t) = rects.iter().fold((i32::MAX, i32::MAX), |(l, t), r| (l.min(r.left), t.min(r.top)));
    let (rr, b) = rects.iter().fold((i32::MIN, i32::MIN), |(rr, b), r| (rr.max(r.right), b.max(r.bottom)));
    if rects.is_empty() {
        return (1.0, Vec::new());
    }
    let (bw, bh) = ((rr - l).max(1) as f32, (b - t).max(1) as f32);
    let k = ((area.2 - 2.0 * ARRANGE_PAD) / bw).min((area.3 - 2.0 * ARRANGE_PAD) / bh).min(0.1);
    let (ox, oy) = (area.0 + (area.2 - bw * k) / 2.0, area.1 + (area.3 - bh * k) / 2.0);
    let boxes = rects
        .iter()
        .map(|r| {
            let (x, y) = (ox + (r.left - l) as f32 * k, oy + (r.top - t) as f32 * k);
            (x + 2.0, y + 2.0, (r.right - r.left) as f32 * k - 4.0, (r.bottom - r.top) as f32 * k - 4.0)
        })
        .collect();
    (1.0 / k, boxes)
}

/// A screen being dragged in the arrangement (layout units).
#[derive(Clone, Copy)]
struct ScreenDrag {
    row: usize,
    screen: usize,
    start: (f32, f32),
    at: (f32, f32),
    moved: bool,
}

/// The theme gallery: columns of samples, each a preview over its name.
const SWATCH_COLS: usize = 5;
const SWATCH_PREVIEW: f32 = 72.0;
const SWATCH_H: f32 = SWATCH_PREVIEW + 24.0;
const SWATCH_GAP: f32 = 10.0;

/// The accent dots: the Windows accent first, then the palette.
const DOT: f32 = 30.0;
const DOT_GAP: f32 = 10.0;
const DOT_COLS: usize = 13;

fn accent_rows() -> usize {
    (CUSTOM_DOT + 1).div_ceil(DOT_COLS)
}

/// The last dot: any colour, from a colour picker.
const CUSTOM_DOT: usize = theme::PALETTE.len() + 1;

/// Dot `k`'s centre in an accent grid filling `area`.
fn dot_at(area: (f32, f32, f32, f32), k: usize) -> (f32, f32) {
    let step = ((area.2 - DOT) / (DOT_COLS - 1) as f32).min(DOT + 18.0);
    let (col, line) = (k % DOT_COLS, k / DOT_COLS);
    (area.0 + DOT / 2.0 + col as f32 * step, area.1 + DOT / 2.0 + line as f32 * (DOT + DOT_GAP))
}

/// What dot `k` sets `accent` to.
fn accent_value(k: usize) -> Option<String> {
    match k {
        0 => Some("windows".into()),
        k => theme::PALETTE.get(k - 1).map(|(c, _)| format!("#{c:06X}")),
    }
}

/// The colour picked with the picker, if `accent` is one not in the palette.
fn custom_accent(value: &str) -> Option<u32> {
    theme::parse_accent(value).filter(|c| !theme::PALETTE.iter().any(|(p, _)| p == c))
}

/// Cascade's accent colour now (0xRRGGBB).
fn cascade_accent_rgb() -> Option<u32> {
    let c = theme::accent();
    let ch = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    Some((ch(c.0) << 16) | (ch(c.1) << 8) | ch(c.2))
}

/// Which dot Windows' accent `value` (#RRGGBB) is: the first when it's
/// Cascade's, a palette colour's, or the last (+) for any other.
fn win_accent_index(value: &str) -> Option<usize> {
    let c = theme::parse_accent(value)?;
    if Some(c) == cascade_accent_rgb() {
        return Some(0);
    }
    Some(theme::PALETTE.iter().position(|(p, _)| *p == c).map_or(CUSTOM_DOT, |i| i + 1))
}

/// Which dot `accent` is.
fn accent_index(value: &str) -> Option<usize> {
    match theme::parse_accent(value) {
        None => Some(0),
        Some(c) => Some(theme::PALETTE.iter().position(|(p, _)| *p == c).map_or(CUSTOM_DOT, |i| i + 1)),
    }
}

fn gallery_rows() -> usize {
    theme::THEMES.len().div_ceil(SWATCH_COLS)
}

/// Sample `k` of a gallery whose samples fill `area`: (x, y, w).
fn swatch_rect(area: (f32, f32, f32, f32), k: usize) -> (f32, f32, f32) {
    let w = (area.2 - (SWATCH_COLS - 1) as f32 * SWATCH_GAP) / SWATCH_COLS as f32;
    let (col, line) = (k % SWATCH_COLS, k / SWATCH_COLS);
    (area.0 + col as f32 * (w + SWATCH_GAP), area.1 + line as f32 * (SWATCH_H + SWATCH_GAP), w)
}

/// A set of things arranged by dragging tiles between lanes: the shown lane
/// and a last lane holding the hidden ones. (Widgets have a picture of
/// their own: see `widgetboard`.)
#[derive(Clone, Copy, PartialEq)]
enum Board {
    /// Start's left column: Pinned, Recent and Tools, in order, or left out.
    /// (Not a list of its own: shown means `start_show_pinned` /
    /// `start_show_recent` / `start_tools_place = column`, the order is
    /// `start_order`.)
    Start,
}

impl Board {
    /// (config name, label) of everything on the board.
    fn items(self) -> Vec<(&'static str, &'static str)> {
        vec![("pinned", "Pinned"), ("recent", "Recent"), ("tools", "Tools")]
    }

    /// A tile's glyph in Windows' icon font, if it isn't one Cascade draws (see `tile_icon`).
    fn glyph(self, item: &str) -> Option<u32> {
        tile_glyph(item).map(|c| c as u32)
    }

    /// The hint beside a lane's name.
    fn hint(self, j: usize, empty: bool) -> &'static str {
        let add = j + 1 == self.lanes().len();
        match (add, empty) {
            (true, true) => "Everything's on",
            (true, false) => "Click one to put it on",
            (false, true) => "Drag one here",
            (false, false) => "",
        }
    }

    fn lanes(self) -> &'static [&'static str] {
        &["Left column", "Add"]
    }

    /// The settings to write for lanes arranged like `lanes` (shown lane
    /// first, the hidden one last).
    fn changes(self, lanes: &[Vec<&'static str>]) -> Vec<(&'static str, String)> {
        let shown = lanes.first().map_or(&[][..], |l| &l[..]);
        let on = |n: &str| shown.contains(&n).to_string();
        // The ones left out keep their place after the shown ones.
        let order: Vec<&str> = lanes.iter().flatten().copied().collect();
        let mut out = vec![
            ("start_order", order.join(",")),
            ("start_show_pinned", on("pinned")),
            ("start_show_recent", on("recent")),
            ("start_tools_place", if shown.contains(&"tools") { "column" } else { "button" }.to_string()),
        ];
        // Putting Tools in the column turns the tools on.
        if shown.contains(&"tools") {
            out.push(("start_show_tools", "true".to_string()));
        }
        out
    }

    fn label(self, item: &str) -> &'static str {
        self.items().into_iter().find(|(k, _)| *k == item).map_or("", |(_, l)| l)
    }

    /// What each lane holds, in order; the hidden lane last.
    fn read(self, get: &dyn Fn(&str) -> String) -> Vec<Vec<&'static str>> {
        let on = |k: &str| get(k) == "true";
        let shown = |n: &str| match n {
            "pinned" => on("start_show_pinned"),
            "recent" => on("start_show_recent"),
            _ => on("start_show_tools") && get("start_tools_place") == "column",
        };
        let order = crate::config::start_order(&get("start_order"));
        let mut lanes = vec![Vec::new(), Vec::new()];
        for name in order.split(',') {
            if let Some(&(item, _)) = self.items().iter().find(|(k, _)| *k == name) {
                lanes[if shown(item) { 0 } else { 1 }].push(item);
            }
        }
        lanes
    }
}

/// A tile being dragged on a board (layout units).
#[derive(Clone, Copy)]
struct TileDrag {
    row: usize,
    item: &'static str,
    lane: usize,
    start: (f32, f32),
    at: (f32, f32),
    /// Where in the tile it was picked up.
    grab: (f32, f32),
    /// Dragged rather than only clicked.
    moved: bool,
}

/// The little picture on a board tile.
fn tile_icon(p: &Painter, item: &str, cx: f32, cy: f32, c: Color) {
    match item {
        "lang" => {
            // A key with a letter on it.
            p.stroke_rrect(cx - 7.0, cy - 6.0, 14.0, 12.0, 2.0, c, 1.2);
            p.line(cx - 3.0, cy + 3.0, cx, cy - 3.0, c, 1.2);
            p.line(cx, cy - 3.0, cx + 3.0, cy + 3.0, c, 1.2);
            p.line(cx - 1.6, cy + 0.6, cx + 1.6, cy + 0.6, c, 1.0);
        }
        "desktops" => {
            // Two desktops, one behind the other.
            p.stroke_rrect(cx - 7.0, cy - 6.0, 11.0, 8.0, 1.5, c, 1.2);
            p.rrect(cx - 3.0, cy - 2.0, 11.0, 8.0, 1.5, c);
        }
        "weather" => crate::ui::weather_icon(p, cx, cy, 17.0, 2, true, c.3),
        "music" | "media" => {
            p.circle(cx - 2.4, cy + 4.0, 2.8, c);
            p.line(cx + 0.2, cy + 4.0, cx + 0.2, cy - 6.0, c, 1.4);
            p.line(cx + 0.2, cy - 6.0, cx + 5.0, cy - 3.6, c, 1.4);
        }
        "cpu" => {
            p.stroke_rrect(cx - 5.0, cy - 5.0, 10.0, 10.0, 1.5, c, 1.3);
            p.rrect(cx - 2.0, cy - 2.0, 4.0, 4.0, 0.8, c);
            for t in [-2.5, 2.5] {
                p.line(cx + t, cy - 8.0, cx + t, cy - 5.5, c, 1.2);
                p.line(cx + t, cy + 5.5, cx + t, cy + 8.0, c, 1.2);
                p.line(cx - 8.0, cy + t, cx - 5.5, cy + t, c, 1.2);
                p.line(cx + 5.5, cy + t, cx + 8.0, cy + t, c, 1.2);
            }
        }
        "ram" => {
            p.stroke_rrect(cx - 8.0, cy - 4.5, 16.0, 8.0, 1.5, c, 1.3);
            for i in 0..3 {
                p.rrect(cx - 5.5 + i as f32 * 4.0, cy - 2.5, 3.0, 4.0, 0.6, c);
            }
            for i in 0..4 {
                let x = cx - 6.0 + i as f32 * 4.0;
                p.line(x, cy + 3.5, x, cy + 6.0, c, 1.2);
            }
        }
        "gpu" => {
            p.stroke_rrect(cx - 7.0, cy - 5.0, 15.0, 10.0, 1.5, c, 1.3);
            p.stroke_circle(cx + 1.0, cy, 2.8, c, 1.2);
            p.line(cx - 7.0, cy + 5.0, cx - 7.0, cy + 7.5, c, 1.3);
        }
        "net" => {
            p.line(cx - 3.0, cy + 6.0, cx - 3.0, cy - 4.0, c, 1.4);
            p.polygon(&[(cx - 6.0, cy - 3.0), (cx - 3.0, cy - 7.0), (cx, cy - 3.0)], c);
            p.line(cx + 3.0, cy - 6.0, cx + 3.0, cy + 4.0, c, 1.4);
            p.polygon(&[(cx, cy + 3.0), (cx + 3.0, cy + 7.0), (cx + 6.0, cy + 3.0)], c);
        }
        "widgets" | "pinned" => {
            for (dx, dy) in [(-6.0, -6.0), (1.0, -6.0), (-6.0, 1.0), (1.0, 1.0)] {
                p.rrect(cx + dx, cy + dy, 5.0, 5.0, 1.4, c);
            }
        }
        "recent" => {
            // A clock.
            p.stroke_circle(cx, cy, 7.0, c, 1.3);
            p.line(cx, cy, cx, cy - 4.5, c, 1.3);
            p.line(cx, cy, cx + 3.2, cy + 1.8, c, 1.3);
        }
        "tools" => {
            // A toolbox: its lid's handle and the box.
            p.stroke_rrect(cx - 3.0, cy - 7.0, 6.0, 4.0, 1.2, c, 1.2);
            p.stroke_rrect(cx - 8.0, cy - 3.0, 16.0, 10.0, 1.8, c, 1.3);
            p.line(cx - 8.0, cy + 1.0, cx + 8.0, cy + 1.0, c, 1.1);
        }
        "system" => {
            p.arc(cx, cy + 2.5, 7.0, std::f32::consts::PI, std::f32::consts::TAU, c, 1.4);
            p.line(cx, cy + 2.5, cx + 3.5, cy - 2.5, c, 1.4);
            p.circle(cx, cy + 2.5, 1.6, c);
        }
        "phone" => {
            p.stroke_rrect(cx - 4.5, cy - 7.0, 9.0, 14.0, 2.2, c, 1.3);
            p.line(cx - 1.5, cy + 4.5, cx + 1.5, cy + 4.5, c, 1.3);
        }
        "calendar" => {
            p.stroke_rrect(cx - 6.0, cy - 5.0, 12.0, 11.0, 2.2, c, 1.3);
            p.line(cx - 6.0, cy - 1.5, cx + 6.0, cy - 1.5, c, 1.3);
            p.line(cx - 3.0, cy - 7.0, cx - 3.0, cy - 4.0, c, 1.3);
            p.line(cx + 3.0, cy - 7.0, cx + 3.0, cy - 4.0, c, 1.3);
        }
        "timer" => {
            // A clock face.
            p.stroke_circle(cx, cy, 7.0, c, 1.3);
            p.line(cx, cy, cx, cy - 4.0, c, 1.3);
            p.line(cx, cy, cx + 3.0, cy + 1.5, c, 1.3);
        }
        "focus" => {
            // A stopwatch: its button and face.
            p.stroke_circle(cx, cy + 1.0, 6.5, c, 1.3);
            p.line(cx, cy - 8.0, cx, cy - 5.5, c, 1.4);
            p.line(cx, cy + 1.0, cx + 2.5, cy - 2.0, c, 1.3);
        }
        "clocks" => {
            // A globe.
            p.stroke_circle(cx, cy, 7.0, c, 1.3);
            p.line(cx - 7.0, cy, cx + 7.0, cy, c, 1.1);
            p.stroke_rrect(cx - 3.0, cy - 7.0, 6.0, 14.0, 3.0, c, 1.1);
        }
        "storage" => {
            // A drive with its light.
            p.stroke_rrect(cx - 8.0, cy - 4.0, 16.0, 8.0, 2.0, c, 1.3);
            p.circle(cx + 4.5, cy, 1.3, c);
        }
        "recycle" => {
            // A bin.
            p.line(cx - 7.0, cy - 5.0, cx + 7.0, cy - 5.0, c, 1.4);
            p.line(cx - 2.0, cy - 7.0, cx + 2.0, cy - 7.0, c, 1.3);
            p.stroke_rrect(cx - 5.0, cy - 4.0, 10.0, 11.0, 1.8, c, 1.3);
        }
        "files" => {
            // A page with its corner turned.
            p.polygon_edged(
                &[(cx - 5.0, cy - 7.0), (cx + 2.0, cy - 7.0), (cx + 5.0, cy - 4.0), (cx + 5.0, cy + 7.0), (cx - 5.0, cy + 7.0)],
                Color::white(0.0),
                c,
                1.3,
            );
            p.line(cx - 2.5, cy, cx + 2.5, cy, c, 1.1);
            p.line(cx - 2.5, cy + 3.0, cx + 2.5, cy + 3.0, c, 1.1);
        }
        "clock" => {
            // A clock face.
            p.stroke_circle(cx, cy, 7.0, c, 1.3);
            p.line(cx, cy, cx, cy - 4.5, c, 1.3);
            p.line(cx, cy, cx + 3.5, cy + 1.5, c, 1.3);
        }
        "blank" => {
            // An empty, dashed square.
            for (x0, y0, x1, y1) in [
                (-7.0, -7.0, -2.0, -7.0),
                (2.0, -7.0, 7.0, -7.0),
                (7.0, -7.0, 7.0, -2.0),
                (7.0, 2.0, 7.0, 7.0),
                (7.0, 7.0, 2.0, 7.0),
                (-2.0, 7.0, -7.0, 7.0),
                (-7.0, 7.0, -7.0, 2.0),
                (-7.0, -2.0, -7.0, -7.0),
            ] {
                p.line(cx + x0, cy + y0, cx + x1, cy + y1, c, 1.2);
            }
        }
        "notes" => {
            // A ticked box and a line.
            p.stroke_rrect(cx - 7.0, cy - 6.0, 6.0, 6.0, 1.5, c, 1.2);
            p.line(cx - 5.8, cy - 3.0, cx - 4.3, cy - 1.6, c, 1.2);
            p.line(cx - 4.3, cy - 1.6, cx - 2.0, cy - 4.8, c, 1.2);
            p.line(cx + 1.0, cy - 3.0, cx + 7.0, cy - 3.0, c, 1.3);
            p.line(cx - 7.0, cy + 4.0, cx + 7.0, cy + 4.0, c, 1.3);
        }
        _ => {}
    }
}

/// A board tile's picture in Windows' icon font, where it has one (the
/// rest, like the weather's, are drawn: see `tile_icon`).
fn tile_glyph(item: &str) -> Option<char> {
    let code = match item {
        "lang" => 0xE765,
        "desktops" => 0xE7C4,
        "music" | "media" => 0xE8D6,
        "net" => 0xE968,
        "widgets" => 0xE8A9,
        "pinned" => 0xE718,
        "recent" => 0xE823,
        "tools" => 0xE90F,
        "phone" => 0xE8EA,
        "calendar" => 0xE787,
        "focus" => 0xE916,
        "timer" => 0xE121,
        "clocks" => 0xE774,
        "storage" => 0xEDA2,
        "recycle" => 0xE74D,
        "files" => 0xE8A5,
        "notes" => 0xE70B,
        "clipboard" => 0xE77F,
        "notifications" => 0xEA8F,
        "printer" => 0xE749,
        "deck" => 0xE80A,
        _ => return None,
    };
    char::from_u32(code)
}

const GOOD: Color = Color(0.42, 0.84, 0.52, 1.0);
const BAD: Color = Color(1.0, 0.46, 0.42, 1.0);
const WARN: Color = Color(0.98, 0.76, 0.36, 1.0);

/// The line under the Location box: whether the place was found (and
/// which one), still being looked up, or not found. `on` is whether the
/// weather is turned on at all.
fn location_note(location: &str, on: bool) -> Option<(String, Color, Option<bool>)> {
    if !on {
        return None;
    }
    Some(match crate::weather::lookup(location)? {
        Lookup::Checking => ("Looking it up\u{2026}".into(), Color::white(0.55), None),
        Lookup::Found(name) if location.trim().is_empty() => (format!("From your IP: {name}"), GOOD, Some(true)),
        Lookup::Found(name) => (format!("Found: {name}"), GOOD, Some(true)),
        Lookup::NotFound => ("Not found. Try \"City, Country\" or lat,lon.".into(), BAD, Some(false)),
        Lookup::Offline => ("Couldn't check: no connection. Retrying soon.".into(), WARN, None),
    })
}

fn rows(section: usize) -> Vec<Row> {
    use Ctl::*;
    if section == SEARCH {
        return FOUND.with(|f| f.borrow().rows.clone());
    }
    if tree::get(section).is_some() {
        return tree::page_rows(section);
    }
    match section {
        0 => vec![
            row("autostart", "Start with Windows", "Launch Cascade when you sign in.", Toggle),
            row(
                "shell_mode",
                "Run as the Windows shell",
                "Cascade in Explorer's place, so the Windows taskbar and Start menu never exist. Turning it on offers to switch now, without signing out.",
                Toggle,
            ),
            row("hide_in_fullscreen", "Hide in fullscreen", "Get out of the way of games and videos.", Toggle),
            row("setup_run", "Set up Cascade", "Go through the first-run setup again: a look, your taskbar and Start, and the extras.", Button("Run setup")),
            heading("h_updates", "Updates"),
            row("update_check_now", "Updates", "Look for a newer build of Cascade.", Button("Check for updates")),
            row("update_now", "Update Cascade", "Download and install the newest build.", Button("Update now")),
            row("update_check", "Check automatically", "Look for a new build every few hours.", Toggle),
            row("more_general", "More options", "Priority, where updates come from, the GitHub token and Windows Update.", More),
            heading("h_perf", "Performance"),
            row(
                "priority",
                "Priority",
                "How much of the PC Cascade gets, so the taskbar, Start and the notch never lag behind a game or a busy app.",
                Choice(&[("high", "High"), ("above_normal", "Above normal"), ("normal", "Normal")]),
            ),
            heading("h_update_more", "More on updates"),
            row("update_branch", "Update from", "Stable releases, or the newest build of a branch.", Pick),
            row("github_token", "GitHub token", "Only needed while the repo is private.", Text { secret: true }),
            row("win_update", "Windows Update", "Look for updates now.", Button("Check")),
        ],
        1 => vec![],
        2 => vec![
            row("notch", "Show the notch", "The island at the top of your main screen.", Toggle),
            row("notch_shape", "Shape", "The lip pulls the notch down from a thin strip when you push the pointer into it; the notch is there all the time.", Tiles(Picker::NotchShape)),
            row("scale", "Size", "Scales the whole notch.", slider(0.6, 2.0, 0.05, Unit::Times)),
            row("clock_seconds", "Seconds on the clock", "Counts the seconds on the notch's clock.", Toggle),
            heading("h_music", "While music or the focus timer plays"),
            row(
                "live_activity",
                "Live activity",
                "Show it on the closed notch. Off: it stays plain.",
                Toggle,
            ),
            row(
                "visualizer",
                "Bars in the notch",
                "Moving bars beside the album art when the notch grows for music, and on the open notch's Media tab.",
                Toggle,
            ),
            row(
                "lip_visualizer",
                "Moving lip line",
                "The coloured line pulses out from the middle with the music instead of staying still.",
                Toggle,
            ),
            heading("h_popups", "Pop-ups"),
            row("notch_popups", "Show in the notch", "Click one to turn it on or off.", Chips(&[("volume_osd", "Volume"), ("brightness_osd", "Brightness"), ("charge_osd", "Charger")])),
            row(
                "usb_popups",
                "USB devices",
                "Say when one is plugged in: flight controllers, radios, headsets, phones and your list, or any device.",
                Choice(&[("known", "Known"), ("all", "Any"), ("off", "Off")]),
            ),
            row("more_notch", "More options", "Style and edge one by one, its place along the edge, the lip's size, the hover delay, fullscreen apps, the Windows flyout and the volume mixer.", More),
            heading("h_shape", "Shape, exactly"),
            row(
                "notch_style",
                "Style",
                "Lip: pulled down from a thin strip on hover.",
                Choice(&[("lip", "Lip"), ("notch", "Notch")]),
            ),
            row(
                "notch_edge",
                "Edge",
                "Which edge of the screen it sits on.",
                Choice(&[("top", "Top"), ("bottom", "Bottom"), ("left", "Left"), ("right", "Right")]),
            ),
            row(
                "notch_position",
                "Position along the edge",
                "0% = the left or top end, 50% = the middle.",
                slider(0.0, 1.0, 0.01, Unit::Percent),
            ),
            row("lip_width", "Lip length", "How long the resting lip is.", slider(40.0, 400.0, 2.0, Unit::Px)),
            row("lip_height", "Lip thickness", "Push the pointer into it to open.", slider(2.0, 16.0, 1.0, Unit::Px)),
            row(
                "idle_width",
                "Notch width",
                "Width of the closed notch (Notch style).",
                slider(100.0, 320.0, 2.0, Unit::Px),
            ),
            heading("h_behaviour", "Behaviour"),
            row(
                "expand_delay_ms",
                "Hover delay",
                "How long to hover before it opens.",
                slider(0.0, 800.0, 10.0, Unit::Ms),
            ),
            row(
                "notch_fullscreen",
                "Notch over fullscreen apps",
                "Keep the notch on top of fullscreen apps and games (the taskbar still hides).",
                Toggle,
            ),
            row(
                "hide_windows_flyout",
                "Hide the Windows flyout",
                "Hide the built-in volume / brightness flyout.",
                Toggle,
            ),
            row("scroll_volume", "Scroll to change volume", "Scroll over the closed notch.", Toggle),
            row(
                "controls_mixer",
                "Volume mixer",
                "Each app playing sound on Controls, with its own volume, and the output device to pick.",
                Toggle,
            ),
            row(
                "quick_more",
                "More quick toggles",
                "A second row on Controls: VPN, Project (screens) and Accessibility.",
                Toggle,
            ),
            row("usb_unplug", "Unplugging too", "Also say when one is unplugged.", Toggle),
            row(
                "edit_devices",
                "Your devices",
                "Names, and what clicking the pop-up opens (devices.txt).",
                Button("Edit list"),
            ),
        ],
        3 => vec![
            row("taskbar_preview", "", "", Preview(false)),
            row("dock", "Show the taskbar", "Cascade's taskbar along an edge of the screen.", Toggle),
            row(
                "taskbar_edge",
                "Position",
                "Which edge of the screen it sits on. On the left or right it stands upright.",
                Choice(&[("bottom", "Bottom"), ("top", "Top"), ("left", "Left"), ("right", "Right")]),
            ),
            row("taskbar_layout", "Layout", "Its style, alignment and where the Start button sits, in one choice.", Tiles(Picker::TaskbarLayout)),
            row("taskbar_parts", "What's on it", "Click one to show or hide it. Widgets are placed in Personalisation > Widgets.", Chips(&[("show_search", "Search box"), ("show_status", "Network, volume and battery"), ("show_clock", "Clock"), ("tray_icons", "App icons by the clock")])),
            row("dock_icon_size", "Icon size", "Size of the app icons.", slider(16.0, 48.0, 1.0, Unit::Px)),
            row(
                "dock_magnify",
                "Magnification",
                "Grow icons under the cursor (0 for the Windows look).",
                slider(0.0, 1.0, 0.05, Unit::Percent),
            ),
            row("dock_autohide", "Auto-hide", "Push the mouse to its edge of the screen to show it.", Toggle),
            row(
                "top_bar",
                "Top bar around the notch",
                "Two glass pills either side of the notch, shaped like the taskbar: the app in front on the left, the tray, network, volume, battery and clock on the right (they leave the taskbar). With the taskbar at the top, it splits around the notch into one row instead.",
                Toggle,
            ),
            row(
                "top_bar_autohide",
                "Hide the top bar until you point at it",
                "It drops down when you push the mouse into the top of the screen, so it takes no room.",
                Toggle,
            ),
            row(
                "taskbar_peek",
                "Peek at windows",
                "Rest the pointer on a window's preview to see where it is: the other windows turn to glass.",
                Toggle,
            ),
            row("more_taskbar", "More options", "Replacing the Windows taskbar, the layout one setting at a time, padding and gaps, battery percentage, what the status icons open, and other screens.", More),
            heading("h_layout_exact", "Layout, exactly"),
            row(
                "taskbar_style",
                "Style",
                "One bar, or separate floating islands.",
                Choice(&[("full", "Full width"), ("floating", "Floating")]),
            ),
            row(
                "taskbar_auto_full",
                "Full width when a window is maximised",
                "A floating taskbar becomes one bar across the screen while a window is maximised on that screen, and floats again after.",
                Toggle,
            ),
            row(
                "taskbar_align",
                "Alignment",
                "Where Start and your apps sit (Left is the top on an upright taskbar).",
                Choice(&[("center", "Centre"), ("left", "Left")]),
            ),
            row(
                "taskbar_start",
                "Start button",
                "With your apps (centre or left, as set above), or alone on its own island at the far left (or top).",
                Choice(&[("with_apps", "With the apps"), ("left", "Far left")]),
            ),
            row(
                "taskbar_tile",
                "Icon padding",
                "Space between an icon and the edge of its highlight.",
                slider(0.0, 16.0, 1.0, Unit::Px),
            ),
            row(
                "taskbar_pad",
                "Bar padding",
                "Gap from the bar's edge to its buttons, the same on all four sides.",
                slider(0.0, 24.0, 1.0, Unit::Px),
            ),
            row(
                "taskbar_gap",
                "Gap from the screen edge",
                "Set it equal to Bar padding for an even look. 0 = flush.",
                slider(0.0, 32.0, 1.0, Unit::Px),
            ),
            heading("h_bar_more", "More"),
            row("hide_taskbar", "Replace the Windows taskbar", "Hide the Windows one while Cascade's is on.", Toggle),
            row("battery_percent", "Battery percentage", "The charge level as a number next to the battery icon.", Toggle),
            row(
                "status_click",
                "Clicking them",
                "The notch's Controls, or Windows' quick settings.",
                Choice(&[("notch", "Notch"), ("windows", "Windows")]),
            ),
            heading("h_screens", "Other screens"),
            row(
                "taskbar_screens",
                "Taskbar on",
                "With more than one screen: a taskbar on each, or on the main one only.",
                Choice(&[("all", "Every screen"), ("main", "Main screen")]),
            ),
            row(
                "taskbar_screen_apps",
                "Apps on each taskbar",
                "Every open window, or only the ones on that screen. Pinned apps show on all of them.",
                Choice(&[("all", "All windows"), ("screen", "That screen's")]),
            ),
            row("taskbar_screen_clock", "Clock on other screens", "The widgets and tray stay on the main screen.", Toggle),
            row("taskbar_screen_search", "Search box on other screens", "The Search button next to Start on the other screens' taskbars.", Toggle),
            row(
                "taskbar_screen_running",
                "Only running apps on other screens",
                "Leave the pinned apps to the main screen: the other taskbars show just what's open (on that screen, with the setting above).",
                Toggle,
            ),
            row(
                "taskbar_screen_edge",
                "Position on other screens",
                "The same edge as the main screen's taskbar, or another.",
                Choice(&[
                    ("same", "Same"),
                    ("bottom", "Bottom"),
                    ("top", "Top"),
                    ("left", "Left"),
                    ("right", "Right"),
                ]),
            ),
        ],
        4 => vec![
            row("start_preview", "", "", Preview(true)),
            row("launcher", "Cascade Start menu", "Opened by the Start button on the taskbar.", Toggle),
            row("launcher_win_key", "Open with the Win key", "Win+E, Win+R and other shortcuts keep working.", Toggle),
            row(
                "start_layout",
                "Layout",
                "A starting point. Every part of it can be changed below.",
                Tiles(Picker::StartLayout),
            ),
            row(
                "start_board",
                "Left column",
                "Drag Pinned, Recent and Tools to put them in order. × takes one out of the column, + puts it back.",
                Board(self::Board::Start),
            ),
            heading("h_shortcuts", "Your shortcuts"),
            row(
                "start_add_shortcut",
                "Add a shortcut",
                "An app, file, folder or website, with the name you want. It joins All apps and search, and can be pinned.",
                Button("Add\u{2026}"),
            ),
            row("start_remove_shortcut", "Shortcuts you've added", "", Button("Remove\u{2026}")),
            heading("h_start_parts", "What Start shows"),
            row("start_show_all_apps", "All apps list", "Every app A to Z on the right.", Toggle),
            row("start_show_sidebar", "Sidebar", "Account, folders, settings and power.", Toggle),
            row(
                "start_sidebar_compact",
                "Compact sidebar",
                "A slim icon rail. The button at its top opens the full sidebar.",
                Toggle,
            ),
            row(
                "start_show_tools",
                "Tools",
                "Picture, text, PDF, audio, video and PC tools in Start. Tab opens them all.",
                Toggle,
            ),
            row(
                "start_tools_place",
                "Where the tools sit",
                "Behind a Tools button at the top, or in the left column with Pinned and Recent.",
                Choice(&[("button", "Tools button"), ("column", "Left column")]),
            ),
            row("start_columns", "Pinned columns", "Apps per row in Pinned (and tools per row in the left column).", slider(3.0, 6.0, 1.0, Unit::Count)),
            row("start_pinned_rows", "Pinned rows", "Rows of pinned apps.", slider(1.0, 4.0, 1.0, Unit::Count)),
            row("start_height", "Height", "How tall the menu is.", slider(500.0, 800.0, 10.0, Unit::Px)),
            row(
                "start_position",
                "Position",
                "Where it opens. Auto follows the taskbar's alignment.",
                Choice(&[("auto", "Auto"), ("center", "Centre"), ("left", "Left")]),
            ),
            row(
                "start_web_search",
                "Web search",
                "Offered under your search. Sums, unit conversions and commands are answered either way.",
                Choice(&[("google", "Google"), ("bing", "Bing"), ("duckduckgo", "DuckDuckGo"), ("none", "None")]),
            ),
            row(
                "file_index",
                "Instant file search",
                "Finds any file or folder on your drives as you type, from Windows' own file tables, like Everything. Asks for permission once; about 45 MB of memory per million files.",
                Toggle,
            ),
            row("more_start", "More options", "Tools in search, the sidebar's buttons and shortcuts, your picture, and working over admin apps.", More),
            row("start_search_tools", "Tools in search", "Typing a tool's name or job (resize, qr, json) offers it.", Toggle),
            row(
                "start_search_files",
                "Files in search",
                "Typing 3 letters or more also looks for files and folders by name. Off, search only offers apps, settings and answers. A typed path (C:\\Users, ~\\Downloads) always opens.",
                Toggle,
            ),
            row("start_search_recent", "Recent files in search", "Files you opened lately are offered when their name matches.", Toggle),
            heading("h_side", "Sidebar buttons"),
            row("start_show_profile", "Account button", "Your name at the top of the sidebar.", Toggle),
            row(
                "profile_picture_choose",
                "Profile picture",
                "On the account button. Your Windows account's picture until you choose one.",
                Button("Choose\u{2026}"),
            ),
            row("profile_picture_clear", "Your own picture", "", Button("Use Windows'")),
            row("start_show_cascade", "Cascade button", "Opens Cascade's settings, above Power.", Toggle),
            heading("h_places", "Sidebar shortcuts"),
            row("start_place_settings", "Settings", "", Toggle),
            row("start_place_explorer", "File Explorer", "", Toggle),
            row("start_place_downloads", "Downloads", "", Toggle),
            row("start_place_documents", "Documents", "", Toggle),
            row("start_place_pictures", "Pictures", "", Toggle),
            row("start_place_music", "Music", "", Toggle),
            row("start_place_videos", "Videos", "", Toggle),
            row("start_place_network", "Network", "", Toggle),
            heading("h_admin", "Admin apps"),
            row(
                "admin_helper",
                "Work over admin apps",
                "So the Win key works over Task Manager. Asks for permission once.",
                Toggle,
            ),
        ],
        5 => vec![
            heading("h_windows_keys", "Windows"),
            row(
                "super_drag",
                "Super drag",
                "Hold the Win key and drag a window by any part of it, not only its title bar.",
                Toggle,
            ),
            row(
                "snap_drag",
                "Snap by dragging",
                "Drag a window to a screen's edge to snap it to that half, a corner for a quarter, the top to maximise.",
                Toggle,
            ),
            row("alt_tab", "Alt+Tab switcher", "Cascade's own, with live previews, instead of Windows'.", Toggle),
            row("alt_tab_look", "Alt+Tab look", "Cards with live previews, larger previews, big app icons, or a list of titles.", Tiles(Picker::AltTab)),
            heading("h_annotate", "Draw on screen"),
            row(
                "annotate",
                "Draw on screen",
                "Hold the key below and draw over anything with the mouse. Let go and it's gone. Each hold starts with the pen; the arrow, square, circle and colours come out of the notch. Shift keeps a shape even, and a right-click takes back the last one.",
                Toggle,
            ),
            row("annotate_key", "Key to hold", "Click the box, then press the keys.", Keys { mouse: false }),
            heading("h_menus", "Windows' shortcut menus, in Cascade's look"),
            row(
                "shortcut_win_n",
                "Win+N",
                "The widgets panel, with your notifications and the calendar.",
                Toggle,
            ),
            row(
                "shortcut_win_a",
                "Win+A",
                "The notch's Controls (Wi-Fi, Bluetooth, volume, brightness) instead of Windows' quick settings.",
                Toggle,
            ),
            row(
                "shortcut_win_v",
                "Win+V",
                "Your clipboard history (Windows' own, pins and all) by the text cursor. Click an item or press Enter to paste it.",
                Toggle,
            ),
            row(
                "shortcut_win_tab",
                "Win+Tab",
                "Task View: this desktop's windows to pick from, and your virtual desktops to switch to or add.",
                Toggle,
            ),
            row(
                "run_box",
                "Win+R",
                "Cascade's Run box: type a program, folder, file or website. Folders open in Files, not File Explorer. Run in the Win+X menu opens it too.",
                Toggle,
            ),
            row("run_open", "Try the Run box", "", Button("Open Run")),
            row(
                "shortcuts_note",
                "Turned off",
                "The key opens Windows' own menu, as usual. Other Win+key shortcuts are never touched.",
                Note,
            ),
            heading("h_autoplay", "Drives"),
            row(
                "autoplay",
                "AutoPlay",
                "Plugging in a USB drive, memory card or disc asks what to do: open it in Files, import photos, play, eject. Follows Windows' AutoPlay settings. Only when Cascade is the shell, where Windows can't show its own.",
                Toggle,
            ),
            row(
                "autoplay_forget",
                "Forget AutoPlay choices",
                "Takes back every \"Always do this\" made in Cascade's AutoPlay box. Windows' own AutoPlay settings stay.",
                Button("Forget"),
            ),
        ],
        6 => vec![
            row("widget_board", "", "", Widgets),
            heading("h_panel", "Widgets"),
            row(
                "widget_visualizer",
                "Music visualizer",
                "Bars that move with the music, on the music widget and the panel's music card.",
                Toggle,
            ),
            heading("h_weather", "Weather"),
            row("weather", "Show weather", "On the taskbar, and in the notch when nothing plays.", Toggle),
            row(
                "weather_location",
                "Location",
                "City, or lat,lon. Empty = detect from your IP.",
                Text { secret: false },
            ),
            row("fahrenheit", "Use Fahrenheit", "Otherwise Celsius.", Toggle),
            heading("h_focus", "Focus timer"),
            row("focus_minutes", "Focus length", "Length of a focus session.", slider(5.0, 90.0, 5.0, Unit::Min)),
            row("break_minutes", "Break length", "Length of a break.", slider(1.0, 30.0, 1.0, Unit::Min)),
            heading("h_calendar", "Calendar"),
            row(
                "calendar_url",
                "Calendar link",
                "Your calendar's private iCal address (Google: its settings > Secret address in iCal format).",
                Text { secret: true },
            ),
            heading("h_clocks", "World clocks"),
            row(
                "world_clocks",
                "Places",
                "Up to 6, by city (London, New York, Tokyo), or Name=Windows time zone. For the World clocks card.",
                Text { secret: false },
            ),
            heading("h_links", "Widgets working together"),
            row(
                "link_meeting_music",
                "Meetings pause music",
                "When an event on your calendar starts, the music pauses.",
                Toggle,
            ),
            row(
                "link_meeting_focus",
                "Meetings pause the focus timer",
                "When an event on your calendar starts, a running focus timer pauses.",
                Toggle,
            ),
            row(
                "link_focus_music",
                "Focus plays music",
                "Starting a focus session plays your music, and its break pauses it.",
                Toggle,
            ),
            row("more_widgets", "More options", "Panel columns, the desktops widget, graphics cards, how often stats refresh, what clicking the weather opens, and the calendar countdown.", More),
            heading("h_panel_more", "Panel and taskbar"),
            row(
                "widgets_columns",
                "Panel columns",
                "Cards side by side. In the panel's edit mode you can also drag its free corner to make it wider, narrower or shorter.",
                Choice(&[("1", "One"), ("2", "Two"), ("3", "Three"), ("4", "Four")]),
            ),
            row(
                "desktops_style",
                "Desktops widget",
                "A dot per desktop, or a numbered box for each.",
                Choice(&[("dots", "Dots"), ("numbers", "Numbers")]),
            ),
            row(
                "stats_seconds",
                "Stats refresh",
                "Seconds between readings (only while one is on screen).",
                slider(1.0, 10.0, 1.0, Unit::Seconds),
            ),
            heading("h_gpu", "Graphics cards"),
            row(
                "gpu_cards",
                "Cards",
                "Every card, or just one of them, on the taskbar and in the panel.",
                Choice(&[("all", "All"), ("1", "GPU 1"), ("2", "GPU 2")]),
            ),
            row("gpu_temp", "Temperature", "Each card's temperature on the taskbar widget.", Toggle),
            row(
                "gpu_value",
                "Taskbar figure",
                "What the GPU widget shows for each card.",
                Choice(&[("load", "Load"), ("memory", "Memory"), ("power", "Power")]),
            ),
            row(
                "gpu_label",
                "Label",
                "Each card by number (GPU 1) or by name (RTX 5070 Ti).",
                Choice(&[("number", "Number"), ("name", "Name")]),
            ),
            heading("h_weather_more", "Weather and calendar"),
            row(
                "weather_click",
                "Clicking the weather",
                "Opens this.",
                Choice(&[
                    ("panel", "Panel"),
                    ("google", "Google"),
                    ("bing", "Bing"),
                    ("custom", "Custom"),
                    ("none", "Nothing"),
                ]),
            ),
            row("weather_url", "Custom page", "Used by Custom. {q} is replaced by the search.", Text { secret: false }),
            row(
                "calendar_soon",
                "Countdown",
                "How long before an event the closed notch starts counting down to it.",
                slider(0.0, 30.0, 1.0, Unit::Min),
            ),
        ],
        7 => vec![],
        // Windows' settings added since (see `winrows`).
        8 => winrows::rows(),
        9 => vec![],
        // The pages people go to most, then only the looks you've saved: the
        // built-in ones are offered by first-run setup.
        page::HOME => vec![
            heading("h_yours", "Make it yours"),
            row("home_links", "", "", Links(&[("Taskbar", tree::TASKBAR), ("Start menu", tree::START), ("Theme & colour", tree::THEME), ("Notch", tree::NOTCH), ("Motion", tree::MOTION), ("Features", tree::FEATURES)])),
            row("my_looks", "Your looks", "Looks you've saved, and how things were before you last applied one. The bin on a look deletes it.", Looks(false)),
            row("look_save", "Save my current look", "Keep how Cascade looks now as a look of your own, to come back to.", Button("Save look")),
            row(
                "setup_again",
                "First-run setup",
                "Home is where Settings opens from now on. The five-step welcome you saw at the start can be run again here.",
                Button("Run setup"),
            ),
        ],
        page::MOTION => vec![
            row("animations", "Animations", "One switch for every animation below. Snapping also follows Windows' own Animation effects.", Toggle),
            row("motion_cards", "Each animation", "Point at one to see it, and switch it on or off.", Cards(Shelf::Motion)),
            row(
                "min_look",
                "Minimise style",
                "Windows shrinks the window into its taskbar button; Mac pours it in like a genie. Point at one to see it.",
                Tiles(Picker::MinStyle),
            ),
            row(
                "restore_look",
                "Restore style",
                "How a minimised window comes back out of its button.",
                Tiles(Picker::RestoreStyle),
            ),
            row(
                "login_look",
                "Signing in",
                "How the taskbar, notch and desktop icons come in. Focus, Lift and Fade cover the desktop first (at sign-in, in shell mode only). Point at one to see it.",
                Tiles(Picker::LoginStyle),
            ),
            row("login_unlock", "When unlocking too", "Play it each time you come back from the lock screen, not only when you sign in.", Toggle),
            row("login_try", "Try it", "Plays it now, as if you'd just signed in.", Button("Play it now")),
            row(
                "wobbly_strength",
                "Wobbliness",
                "How far windows bend and swing.",
                slider(0.3, 2.0, 0.1, Unit::Times),
            ),
            row(
                "wobbly_friction",
                "Settling",
                "Low keeps them wobbling a while; high settles them at once.",
                slider(0.1, 1.0, 0.05, Unit::Percent),
            ),
            row("more_motion", "More options", "The desktop switch pop-up and the animation frame cap.", More),
            heading("h_motion_more", "More"),
            row(
                "desktop_osd",
                "Desktop switch pop-up",
                "Your desktops pop out of the notch for a moment as you switch between them.",
                Toggle,
            ),
            row(
                "max_fps",
                "Animation frame cap",
                "Also limited to your monitor's refresh rate.",
                slider(30.0, 240.0, 10.0, Unit::Fps),
            ),
        ],
        page::FEATURES => vec![
            row(features::ROW, "", "", Features),
        ],
        s if (SETUP..SETUP + SETUP_STEPS).contains(&s) => setup_rows(s - SETUP),
        page::DISPLAY => vec![
            heading("h_screens", "Screens"),
            row(
                "win_arrange",
                "Arrange your screens",
                "Drag a screen to where it sits on your desk; click one to choose it for the settings below.",
                Ctl::Arrange,
            ),
            row("win_identify", "Identify", "Shows each screen's number on it, for a few seconds.", Button("Identify")),
            row("win_screen", "Screen", "Which screen the settings below are for.", Pick),
            row("win_layout", "Multiple screens", "Extend, duplicate, or show on one screen only (Win+P).", Pick),
            row("win_primary", "Main screen", "Make this the main screen.", Button("Make main")),
            heading("h_scale", "Scale & layout"),
            row("win_scale", "Scale", "Makes text, apps and everything else bigger.", Pick),
            row("win_resolution", "Display resolution", "Windows asks whether to keep a new one.", Pick),
            row("win_refresh", "Refresh rate", "Higher is smoother, for games and scrolling.", Pick),
            row("win_orientation", "Display orientation", "Turn the picture for a screen on its side.", Pick),
            row("win_hdr", "Use HDR", "Brighter highlights and richer colour.", Toggle),
            row("win_display_info", "Advanced display", "", Note),
            heading("h_night", "Night light"),
            row("win_night", "Night light", "Warmer colours, easier on the eyes at night.", Toggle),
            row("win_night_strength", "Strength", "How warm the colours get.", slider(0.1, 1.0, 0.05, Unit::Percent)),
            row("win_night_schedule", "Schedule", "When it comes on.", Pick),
            row("win_gpu_note", "Graphics", "Which GPU each app uses, Auto HDR and variable refresh rate are in Apps & gaming > Gaming.", Note),
            heading("h_crossing", "Moving between screens"),
            row(
                "mouse_match",
                "Match the pointer across screens",
                "Keeps the pointer's real-world height when it crosses between screens of different sizes.",
                Toggle,
            ),
            row(
                "mouse_align",
                "Screens line up at the",
                "Auto reads it from the Windows arrangement.",
                Choice(&[("auto", "Auto"), ("top", "Top"), ("middle", "Middle"), ("bottom", "Bottom")]),
            ),
            row(
                "screen_inches",
                "Screen sizes",
                "Diagonal inches, left to right (27,24). Empty = read from the screens.",
                Text { secret: false },
            ),
            row(
                "wallpaper_match",
                "Match wallpaper across screens",
                "One picture across every screen, at the same real size on each, carrying on from one to the next. Not for wallpaper apps (Wallpaper Engine): they draw their own.",
                Toggle,
            ),
            row(
                "drag_match",
                "Match window size while dragging (work in progress)",
                "A window dragged across two screens keeps one real size.",
                Toggle,
            ),
            row("screens_info", "Detected", "", Note),
                ],
        page::SOUND => vec![
            heading("h_output", "Output"),
            row("win_output", "Play sound through", "The default output, for every app.", Pick),
            row("win_volume", "Volume", "", slider(0.0, 1.0, 0.01, Unit::Percent)),
            heading("h_out_dev", "Output device properties"),
            row("win_snd_out_dev", "Device", "Which output the settings below are for.", Pick),
            row("win_snd_out_vol", "Volume", "This device's own level.", slider(0.0, 1.0, 0.01, Unit::Percent)),
            row("win_snd_out_bal", "Balance", "Left (below 0) or right (above 0).", slider(-1.0, 1.0, 0.05, Unit::Percent)),
            row("win_snd_out_mute", "Mute", "", Toggle),
            row("win_snd_out_format", "Format", "The sample rate and bit depth it plays at.", Pick),
            row("win_snd_out_default", "Default device", "Make this the output for everything.", Button("Set as default")),
            row("win_snd_out_comm", "Default for calls", "Discord, Teams and other calls use this one.", Button("Use for calls")),
            row("win_snd_out_disable", "Turn off", "Hide this device from Windows and every app.", Button("Turn off")),
            heading("h_input", "Input"),
            row("win_input", "Microphone", "The default input apps listen to.", Pick),
            row("win_mic", "Input level", "", slider(0.0, 1.0, 0.01, Unit::Percent)),
            heading("h_in_dev", "Input device properties"),
            row("win_snd_in_dev", "Device", "Which input the settings below are for.", Pick),
            row("win_snd_in_vol", "Input volume", "This device's own level.", slider(0.0, 1.0, 0.01, Unit::Percent)),
            row("win_snd_in_mute", "Mute", "", Toggle),
            row("win_snd_in_format", "Format", "The sample rate and bit depth it records at.", Pick),
            row("win_snd_in_default", "Default device", "Make this the microphone for everything.", Button("Set as default")),
            row("win_snd_in_comm", "Default for calls", "Calls use this microphone.", Button("Use for calls")),
            row("win_snd_in_disable", "Turn off", "Hide this device from Windows and every app.", Button("Turn off")),
            heading("h_sound_more", "More"),
            row("win_snd_disabled", "Turned-off devices", "", Button("Turn on\u{2026}")),
            row("win_snd_mono", "Mono audio", "Both ears hear everything (one-sided headphones, hearing in one ear).", Toggle),
            row("win_snd_ducking", "During calls", "What other sounds do while Windows hears a call.", Pick),
            row("win_mixer", "Volume mixer", "Each app's volume (Windows' classic mixer).", Button("Open")),
            row(
                "win_sound_cpl",
                "More sound settings",
                "Enhancements, spatial sound and system sounds.",
                Button("Open"),
            ),
            heading("h_ducker", "Auto ducker"),
            row(
                "ducker",
                "Auto ducker",
                "While one app is making sound (Discord, with friends talking), turn the others down. They come back when it stops.",
                Toggle,
            ),
            row("ducker_trigger", "When this app makes sound", "Pick from the apps with sound (several if you like).", Pick),
            row("ducker_targets", "Turn these apps down", "Pick the apps, or every other app.", Pick),
            row(
                "ducker_threshold",
                "Counts as sound above",
                "Lower hears quiet voices too; higher only loud sound.",
                slider(-60.0, -10.0, 1.0, Unit::Db),
            ),
            row(
                "ducker_attack",
                "Ignore sounds shorter than",
                "A click, a laugh or one word on someone's open mic won't turn the others down.",
                slider(100.0, 3000.0, 100.0, Unit::Ms),
            ),
            row(
                "ducker_level",
                "Turn them down to",
                "A share of their own volume.",
                slider(0.0, 1.0, 0.05, Unit::Percent),
            ),
            row(
                "ducker_release",
                "Bring them back after",
                "How long it has to be quiet first.",
                slider(200.0, 5000.0, 100.0, Unit::Ms),
            ),
        ],
        page::NETWORK => vec![
            heading("h_net", "Network"),
            row("win_net_info", "Connection", "What you're connected through.", Note),
            row("win_wifi", "Wi-Fi", "", Toggle),
            row("win_wifi_info", "Wi-Fi properties", "", Note),
            row("win_metered", "Metered connection", "Windows and apps hold back big downloads on this Wi-Fi network.", Toggle),
            row("win_airplane", "Airplane mode", "Turns every radio off: Wi-Fi, Bluetooth and mobile data.", Toggle),
            heading("h_join", "Join a network"),
            row("win_join_ssid", "Network", "One in range (with a lock if it needs a password).", Pick),
            row("win_join_pw", "Password", "For a network that needs one.", Text { secret: true }),
            row("win_join", "Join", "Joins it, and remembers it for next time, as Windows does.", Button("Join")),
            row("win_known", "Known networks", "Networks Windows remembers.", Button("Manage\u{2026}")),
            heading("h_adapter", "Adapter settings"),
            row("win_adapter", "Adapter", "Which network adapter the settings below are for.", Pick),
            row("win_adapter_info", "Properties", "", Note),
            row("win_ip_mode", "IP assignment", "Automatic from the router (DHCP), or an address you set.", Pick),
            row("win_ip_addr", "IP address", "Like 192.168.1.20.", Text { secret: false }),
            row("win_ip_mask", "Subnet mask", "Like 255.255.255.0 (or 24).", Text { secret: false }),
            row("win_ip_gateway", "Gateway", "Your router's address, like 192.168.1.1.", Text { secret: false }),
            row("win_dns_mode", "DNS server assignment", "Automatic from the router, or servers you choose.", Pick),
            row("win_dns_preset", "Use a provider", "Fills in a well-known DNS service's addresses.", Pick),
            row("win_dns1", "Preferred DNS", "Like 1.1.1.1.", Text { secret: false }),
            row("win_dns2", "Alternate DNS", "Used when the preferred one doesn't answer.", Text { secret: false }),
            row("win_doh", "DNS over HTTPS", "Encrypts lookups so the network can't read or change them.", Pick),
            row("win_ip_save", "Save", "Applies the IP and DNS settings above (Windows asks for permission).", Button("Save")),
            heading("h_hotspot", "Mobile hotspot"),
            row("win_hotspot", "Mobile hotspot", "Share this PC's internet over Wi-Fi.", Toggle),
            row("win_hotspot_from", "Share my internet connection from", "The connection devices on the hotspot use.", Pick),
            row("win_hotspot_name", "Network name", "What devices see when they look for Wi-Fi (1 to 32 characters).", Text { secret: false }),
            row("win_hotspot_pw", "Network password", "8 to 63 characters.", Text { secret: false }),
            row("win_hotspot_band", "Network band", "5 GHz is faster; 2.4 GHz reaches further and suits older devices.", Pick),
            row("win_hotspot_security", "Security", "WPA3 is stronger; some older devices only know WPA2.", Pick),
            row("win_hotspot_saver", "Power saving", "Turns the hotspot off when no device has been connected for a while.", Toggle),
            row("win_hotspot_devices", "Connected devices", "", Note),
            heading("h_proxy", "Proxy"),
            row("win_proxy_auto", "Automatically detect settings", "Finds the network's proxy by itself.", Toggle),
            row("win_proxy_script_on", "Use setup script", "A proxy auto-config (PAC) address.", Toggle),
            row("win_proxy_script", "Script address", "", Text { secret: false }),
            row("win_proxy_manual", "Use a proxy server", "Every app using Windows' settings goes through it.", Toggle),
            row("win_proxy_server", "Proxy address", "host:port, like proxy.example.com:8080.", Text { secret: false }),
            row("win_proxy_bypass", "Don't use the proxy for", "Addresses separated by semicolons; <local> for local names.", Text { secret: false }),
            heading("h_net_more", "More"),
            row("win_vpn", "VPN", "Connect to a VPN set up on this PC.", Button("Open")),
            row("win_ncpa", "Network adapters", "Windows' classic list: sharing, bridges, each adapter's properties.", Button("Open")),
            row("win_net_reset", "Network reset", "Sets every adapter back to Windows' defaults (needs a restart).", Button("Reset now")),
        ],
        page::DEVICES => vec![
            heading("h_bt", "Bluetooth"),
            row("win_bt", "Bluetooth", "", Toggle),
            row("win_bt_list", "", "", Devices),
            row("win_printers", "Printers & scanners", "Printers, scanners and everything plugged in.", Button("Open")),
            heading("h_mouse", "Mouse"),
            row("win_mouse_primary", "Primary mouse button", "Right for left-handed use.", Pick),
            row("win_mouse_speed", "Pointer speed", "", slider(1.0, 20.0, 1.0, Unit::Count)),
            row(
                "win_mouse_precision",
                "Mouse acceleration",
                "Windows calls it Enhance pointer precision: the pointer goes further the faster you move the mouse. Turn it off for games and steady aim.",
                Toggle,
            ),
            row("win_mouse_wheel", "Lines to scroll", "How far one notch of the wheel scrolls.", slider(1.0, 100.0, 1.0, Unit::Count)),
            row("win_mouse_sideways", "Characters to scroll sideways", "How far one notch of a sideways wheel (or tilt) scrolls.", slider(1.0, 100.0, 1.0, Unit::Count)),
            row("win_mouse_inactive", "Scroll inactive windows", "The wheel scrolls what's under the pointer, not only the window in front.", Toggle),
            row("win_mouse_dblclick", "Double-click speed", "The longest gap between the two clicks.", slider(200.0, 900.0, 10.0, Unit::Ms)),
            row("win_mouse_trails", "Pointer trails", "Leaves a short trail behind the pointer, easier to follow.", Toggle),
            row("win_mouse_sonar", "Find the pointer with Ctrl", "Press Ctrl to ring the pointer, if you've lost it on a big screen.", Toggle),
            row("win_mouse_vanish", "Hide the pointer while typing", "It comes back when you move the mouse.", Toggle),
            row("win_mouse_snap", "Snap to the default button", "In dialog boxes the pointer jumps to the button you'd most likely press.", Toggle),
            row("win_mouse_shadow", "Pointer shadow", "A soft shadow under the pointer.", Toggle),
            row("win_mouse_pointers", "Windows' pointer schemes", "Each pointer one at a time (Windows' Mouse properties).", Button("Open")),
            heading("h_keyboard", "Keyboard"),
            row("win_kb_delay", "Repeat delay", "How long a key is held before it repeats (0 short, 3 long).", slider(0.0, 3.0, 1.0, Unit::Count)),
            row("win_kb_rate", "Repeat rate", "How fast it repeats (31 fastest).", slider(0.0, 31.0, 1.0, Unit::Count)),
            row("win_kb_blink", "Cursor blink rate", "The gap between blinks of the text cursor.", slider(100.0, 1200.0, 50.0, Unit::Ms)),
            row("win_kb_cues", "Underline access keys", "Shows the underlined letter for Alt shortcuts in menus.", Toggle),
            heading("h_quickshare", "Quick Share"),
            row(
                "quickshare",
                "Quick Share",
                "Send and receive files with Android phones and PCs nearby, over your Wi-Fi.",
                Toggle,
            ),
            row("quickshare_send", "Send files", "To a phone or PC nearby (or right-click files > Share with Quick Share).", Button("Send\u{2026}")),
            row(
                "quickshare_accept",
                "When someone shares",
                "Ask shows who it is and the PIN first; automatically takes it at once.",
                Choice(&[("ask", "Ask"), ("auto", "Automatically")]),
            ),
            row("quickshare_name", "Name", "What phones see this PC as. Empty: this PC's own name.", Text { secret: false }),
            row("quickshare_folder", "Save to", "Where files you receive go. Empty: Downloads.", Text { secret: false }),
            row(
                "quickshare_menus",
                "In right-click menus",
                "Share with Quick Share on files, and in Send to.",
                Toggle,
            ),
            heading("h_tablet", "Pen tablet"),
            row(
                "tablet",
                "Built-in tablet driver",
                "10moon, Vinsa and their relatives, with pressure, without their own driver.",
                Toggle,
            ),
            row(
                "tablet_mode",
                "The pen works as",
                "A pen (Windows Ink: pressure in drawing apps), or a mouse for apps that only take one.",
                Choice(&[("ink", "Pen"), ("mouse", "Mouse")]),
            ),
            row(
                "tablet_screen",
                "Maps to",
                "The whole tablet over every screen, or over the main one.",
                Choice(&[("all", "Every screen"), ("main", "Main screen")]),
            ),
            row(
                "tablet_keep_shape",
                "Keep proportions",
                "Uses the part of the tablet shaped like the screen, so circles stay round.",
                Toggle,
            ),
            row("tablet_left", "Left-handed", "Turns the tablet round, its buttons on the right.", Toggle),
            row(
                "tablet_curve",
                "Pressure",
                "Drag the points: where the pen starts drawing, how soft or firm it feels, and how hard is a full press. The dot is your pen now.",
                PenCurve,
            ),
            row("tablet_test", "Try it", "Draw here with the pen: the line follows your pressure.", PenPad),
            row(
                "tablet_lower",
                "Lower pen button",
                "",
                Choice(&[("right", "Right-click"), ("middle", "Middle-click"), ("eraser", "Eraser"), ("keys", "Shortcut"), ("none", "Nothing")]),
            ),
            row("tablet_lower_keys", "Its shortcut", "Click the box, then press the keys. They're held while the button is.", Keys { mouse: false }),
            row(
                "tablet_upper",
                "Upper pen button",
                "",
                Choice(&[("right", "Right-click"), ("middle", "Middle-click"), ("eraser", "Eraser"), ("keys", "Shortcut"), ("none", "Nothing")]),
            ),
            row("tablet_upper_keys", "Its shortcut", "Click the box, then press the keys. They're held while the button is.", Keys { mouse: false }),
            row(
                "tablet_hold_click",
                "Press and hold to right-click",
                "Windows' pen gesture: holding the pen still on the tablet right-clicks. Off, holding it just keeps drawing.",
                Toggle,
            ),
            heading("h_tablet_keys", "Tablet buttons"),
            row(
                "tablet_keys_note",
                "The buttons on the tablet",
                "Press a button on the tablet (or click a box), then the keys it should press: they're held while the button is. The arrow has right-click, middle-click, the eraser and nothing.",
                Note,
            ),
            row("tablet_key1", "Button 1", "", Keys { mouse: true }),
            row("tablet_key2", "Button 2", "", Keys { mouse: true }),
            row("tablet_key3", "Button 3", "", Keys { mouse: true }),
            row("tablet_key4", "Button 4", "", Keys { mouse: true }),
            row("tablet_key5", "Button 5", "", Keys { mouse: true }),
            row("tablet_key6", "Button 6", "", Keys { mouse: true }),
            row("tablet_key7", "Button 7", "", Keys { mouse: true }),
            row("tablet_key8", "Button 8", "", Keys { mouse: true }),
            row("tablet_key9", "Button 9", "", Keys { mouse: true }),
            row("tablet_key10", "Button 10", "", Keys { mouse: true }),
            row("tablet_key11", "Button 11", "", Keys { mouse: true }),
            row("tablet_key12", "Button 12", "", Keys { mouse: true }),
        ],
        // Everything about the look, Cascade's and Windows', on one page: the
        // theme (the title and description show the one picked), its colours, the glass.
        page::LOOK => vec![
            row("look_preview", "", "", Preview(false)),
            row("theme", "Theme", "", Gallery),
            row("accent", "Accent colour", "", Accents(false)),
            heading("h_glass", "Glass"),
            row("corners", "Corners", "Taskbar, Start menu, panels and the lip.", Tiles(Picker::Corners)),
            row("acrylic", "Blur", "Blur what's behind the taskbar and panels. The lip in Acrylic, and Liquid Glass with Refraction on, always do.", Toggle),
            row(
                "taskbar_opacity",
                "Tint",
                "How strong the glass's tint is: taskbar, panels and the lip (at least 50% on the lip in Acrylic, so its text reads).",
                slider(0.0, 1.0, 0.05, Unit::Percent),
            ),
            row(
                "theme_edge",
                "Edge",
                "How strongly the edge catches the light (and, with Refraction, how far it bends). 0% = no outline.",
                slider(0.0, 2.0, 0.05, Unit::Percent),
            ),
            row(
                "refraction",
                "Refraction",
                "The edge bends what's behind it like a lens, as Apple's liquid glass does. Reads the screen just around each panel a few times a second; off draws the edge instead.",
                Toggle,
            ),
            row(
                "accent_glass",
                "Accent colour on the glass",
                "Tint the taskbar, Start menu, panels and the lip with it, as Windows can.",
                Toggle,
            ),
            heading("h_cursor", "Mouse pointer"),
            row("cursor_preview", "", "", Pointers),
            row("cursor_look", "Shape", "Cascade's own pointers, used by every app. Windows puts back the ones you had.", Tiles(Picker::Pointer)),
            row("cursor_colour_look", "Colour", "The accent colour follows Cascade's.", Tiles(Picker::PointerColour)),
            row("cursor_custom", "Your colour", "", Button("Choose\u{2026}")),
            row(
                "cursor_finish",
                "Finish",
                "Glass lets what's under it show through; Outline is hollow.",
                Choice(&[("solid", "Solid"), ("glass", "Glass"), ("outline", "Outline")]),
            ),
            row(
                "cursor_edge",
                "Edge",
                "The line round it that keeps it in sight on any background.",
                Choice(&[("thin", "Thin"), ("normal", "Normal"), ("thick", "Thick")]),
            ),
            row("win_cursor_size", "Size", "1 is Windows' usual size.", slider(1.0, 15.0, 1.0, Unit::Count)),
            row("cursor_pack_pick", "Cursor pack", "Use pointers you've downloaded: a .zip, or a folder of .cur and .ani files.", Pick),
            heading("h_mode", "Light and dark"),
            row("win_dark_apps", "Dark mode for apps", "Apps that follow Windows' choice.", Toggle),
            row("win_dark_windows", "Dark mode for Windows", "Windows' own menus and dialogs.", Toggle),
            heading("h_wall", "Background"),
            row("win_wallpaper", "Wallpaper", "A picture for the desktop.", Button("Choose\u{2026}")),
            row("more_look", "More options", "The Start menu's own tint, accent on title bars, transparency and how the wallpaper fits. The lock screen has a page of its own.", More),
            heading("h_glass_more", "Glass, exactly"),
            row(
                "start_opacity",
                "Start menu tint",
                "The same, for the Start menu.",
                slider(0.0, 1.0, 0.05, Unit::Percent),
            ),
            row(
                "taskbar_corners",
                "Corners",
                "Taskbar, Start menu, panels and the lip.",
                Choice(&[("round", "Round"), ("small", "Small"), ("square", "Square")]),
            ),
            heading("h_windows_more", "Windows"),
            row("win_accent_bars", "Accent colour on title bars", "And on window borders.", Toggle),
            row("win_transparency", "Transparency effects", "Windows' and apps' see-through surfaces.", Toggle),
            row("win_wallpaper_fit", "Fit", "How the picture fills each screen.", Pick),
        ],
        page::CHANGELOG => changelog::rows(),
        page::LOCK => vec![
            row(
                "lock_note",
                "Two lock screens",
                "Windows' own lock and sign-in screens belong to Windows: only their picture can change, and they always show Windows' own clock. Cascade's lock, with the clock you pick here, comes up for a moment when you lock from Cascade, just before Windows locks, and lifts away when you're back. Win+L goes straight to Windows'.",
                Note,
            ),
            heading("h_cascade_lock", "Cascade's lock"),
            row(
                "lock_animation",
                "Cascade's lock",
                "Lock in Start, Win+X and the power menu brings up Cascade's lock for about a second, then Windows locks. Off: Windows locks with no lead-in.",
                Toggle,
            ),
            row("lock_clock_look", "Clock", "The clock on Cascade's lock, over your wallpaper softened.", Tiles(Picker::LockClock)),
            row("lock_try", "Try it", "Locks the PC now, with Cascade's lock.", Button("Lock now")),
            heading("h_windows_lock", "Windows' lock screen"),
            row(
                "lock_picture",
                "Picture",
                "Windows: whatever Windows shows now (Spotlight, a picture or a slideshow). Wallpaper: the same picture as your desktop, kept in step when you change it.",
                Choice(&[("windows", "Windows"), ("wallpaper", "Wallpaper")]),
            ),
            row("win_lockscreen_now", "Put the wallpaper on it now", "In case it didn't follow.", Button("Update")),
            row("win_lockscreen", "Your own picture", "Any picture, for you only (no permission needed).", Button("Choose\u{2026}")),
            row(
                "win_lockscreen_clear",
                "Picture for the whole PC",
                "An older Cascade set a lock screen picture for everyone on this PC, which hides yours. Clear it (Windows asks for permission).",
                Button("Clear"),
            ),
            row(
                "win_no_lock_screen",
                "Skip the lock screen",
                "Straight to signing in, without the picture to dismiss first. A Windows policy: Pro, Enterprise and Education follow it, Home ignores it. Asks for permission.",
                Toggle,
            ),
        ],
        page::APPS => vec![
            heading("h_installed", "Installed apps"),
            row("win_uninstall", "Uninstall an app", "Desktop programs and Store apps.", Pick),
            row("win_startup", "Startup apps", "Which apps start when you sign in (ticked: on).", Pick),
            row("win_appwiz", "Programs and Features", "Windows' classic list: repair, change and updates.", Button("Open")),
            row("win_features", "Windows features", "Turn optional parts of Windows on or off.", Button("Open")),
            heading("h_defaults", "Default apps"),
            row(
                "file_manager",
                "Open folders in",
                "Cascade's Files (tabs, instant search, no Explorer needed) or File Explorer.",
                Choice(&[("cascade", "Files"), ("explorer", "File Explorer")]),
            ),
            row(
                "app_layers",
                "Layered surfaces in apps",
                "Trial: Files, Settings and Cascade's other apps (Disk viewer, Calculator, Notepad, Paint and the rest) give each part its own tone, so they have depth. Off: flat colours. Apps already open pick it up when you switch back to them.",
                Toggle,
            ),
            row(
                "photo_viewer",
                "Open pictures in",
                "Auto: Cascade's viewer in shell mode (where Photos can't open), your usual app otherwise.",
                Choice(&[("auto", "Auto"), ("cascade", "Cascade"), ("windows", "Usual app")]),
            ),
            row(
                "win_defaults",
                "Default app for a file type",
                "Pick a kind of file (text, pictures, video, music, archives, web...), then the app that opens it.",
                Pick,
            ),
            row(
                "win_defaults_note",
                "Default apps",
                "Windows guards these choices; Cascade sets them the way Windows' own Settings does, and says if Windows turned one down.",
                Note,
            ),
        ],
        page::GAMING => vec![
            heading("h_game", "Gaming"),
            row("win_game_mode", "Game Mode", "Windows puts the game first: no driver installs or update restarts mid-game.", Toggle),
            row("win_game_bar", "Game Bar", "Win+G opens Xbox Game Bar (if it's installed).", Toggle),
            row("win_game_capture", "Record in the background", "Game Bar keeps the last moments of play to save as a clip (costs some performance).", Toggle),
            heading("h_graphics", "Graphics"),
            row("win_gpu_add", "Choose an app's GPU", "Pick a program, then whether it runs on the power-saving or high-performance GPU.", Button("Add an app\u{2026}")),
            row("win_gpu_list", "Apps with a GPU set", "", Button("Change\u{2026}")),
            row("win_gpu_hags", "Hardware-accelerated GPU scheduling", "The GPU schedules its own work: lower latency (needs a restart).", Toggle),
            row("win_gpu_windowed", "Optimisations for windowed games", "Lower latency for games in a window or borderless.", Toggle),
            row("win_gpu_vrr", "Variable refresh rate", "G-Sync / FreeSync for games that don't turn it on themselves.", Toggle),
            row("win_gpu_autohdr", "Auto HDR", "Brighter colour for older games on an HDR screen.", Toggle),
            // Cascade's game clips (see `capture`): clipping's switch here; everything
            // else about them is set in Clips (see `apps::clipset`). The Clips package's
            // own switch (`clips`) is on Settings > Cascade > Features: turning clipping
            // off here leaves the package, Clips and its clips where they are.
            heading("h_clips", "Game clips"),
            row(
                "clips_capture",
                "Clipping",
                "Keeps the last moments of a game in memory while you play; a key or the notch saves them as a clip. Off, nothing records, but Clips and your clips stay.",
                Toggle,
            ),
            row(
                "clips_app",
                "Cascade Clips",
                "Clip length, shortcuts, quality, sound, games and where clips are saved are all set in Clips, beside your clips.",
                Button("Open Clips"),
            ),
        ],
        page::POWER => vec![
            row("win_battery", "Battery", "This PC's battery.", Note),
            row("win_power_mode", "Power mode", "Balanced, or better battery life, or more speed (on the Balanced plan).", Pick),
            row("win_power_plan", "Power plan", "High performance, Ultimate and the like set everything themselves.", Pick),
            heading("h_plugged", "Plugged in"),
            row("win_screen_ac", "Turn off the screen after", "Plugged in.", Pick),
            row("win_sleep_ac", "Sleep after", "Plugged in.", Pick),
            row("win_hibernate_ac", "Hibernate after", "Plugged in.", Pick),
            heading("h_battery", "On battery"),
            row("win_screen_dc", "Turn off the screen after", "On battery.", Pick),
            row("win_sleep_dc", "Sleep after", "On battery.", Pick),
            row("win_hibernate_dc", "Hibernate after", "On battery.", Pick),
            row("win_saver_at", "Energy saver", "Turns on by itself at this much battery.", Pick),
            row("win_saver_dim", "Lower brightness in energy saver", "", Toggle),
            row(
                "battery_saver",
                "Battery saver",
                "On battery, turn off the visualizer bars and read stats less often.",
                Toggle,
            ),
            heading("h_buttons", "Buttons and lid"),
            row("win_pbutton_ac", "Power button", "What pressing it does (plugged in).", Pick),
            row("win_pbutton_dc", "Power button on battery", "", Pick),
            row("win_sbutton_ac", "Sleep button", "On keyboards that have one.", Pick),
            row("win_lid_ac", "Closing the lid", "Plugged in.", Pick),
            row("win_lid_dc", "Closing the lid on battery", "", Pick),
            row("win_signin_wake", "Ask for a password after sleep", "When Windows wakes from sleep (or the screen saver) it asks you to sign in again.", Toggle),
            row("win_power_cpl", "More power settings", "Windows' classic Power Options: each plan's advanced settings.", Button("Open")),
        ],
        page::TIME => vec![
            heading("h_time", "Date & time"),
            row("win_time_auto", "Set time automatically", "From Windows' time server (Windows asks for permission to change).", Toggle),
            row("win_tz_auto", "Set time zone automatically", "From where the PC is (needs Location).", Toggle),
            row("win_timezone", "Time zone", "Where your clock's time comes from.", Pick),
            row(
                "win_time_sync",
                "Set the time now",
                "Syncs the clock with Windows' time server (Windows asks first).",
                Button("Sync now"),
            ),
            row("win_time_cpl", "Date and time", "Windows' classic date and time, and extra clocks.", Button("Open")),
            heading("h_formats", "Formats"),
            row("win_time_24h", "24-hour clock", "13:00 rather than 1:00 PM.", Toggle),
            row("win_time_date", "Short date", "How dates are written.", Pick),
            row("win_time_week", "First day of the week", "Where calendars start.", Pick),
            heading("h_language", "Language"),
            row("win_layouts", "Keyboard layouts", "The layouts you type with.", Note),
            row("win_intl", "Region and language", "Languages and keyboards to add, and every format.", Button("Open")),
        ],
        page::ACCESS => vec![
            heading("h_vision", "Vision"),
            row("win_acc_text", "Text size", "For Windows' own and Store apps' text.", slider(1.0, 2.25, 0.05, Unit::Percent)),
            row("win_acc_pointer", "Mouse pointer size", "", slider(1.0, 15.0, 1.0, Unit::Count)),
            row("win_acc_caret", "Text cursor thickness", "", slider(1.0, 20.0, 1.0, Unit::Px)),
            row("win_acc_anim", "Animation effects", "Windows' own animations (Cascade's are its own).", Toggle),
            row("win_acc_scrollbars", "Always show scrollbars", "In Windows' and Store apps, rather than only when the pointer is near.", Toggle),
            row("win_acc_notif", "Dismiss notifications after", "", Pick),
            row("win_acc_contrast", "High contrast", "Strong colours for text and edges.", Toggle),
            row("win_acc_colour", "Colour filters", "Greyscale, inverted and colour-blindness filters (Ease of Access).", Button("Open")),
            heading("h_keys", "Keyboard"),
            row("win_acc_sticky", "Sticky keys", "Press Shift, Ctrl, Alt or Win one at a time for shortcuts.", Toggle),
            row("win_acc_sticky_shortcut", "Sticky keys shortcut", "Shift five times turns Sticky keys on (off: no pop-up mid-game).", Toggle),
            row("win_acc_filter", "Filter keys", "Ignores brief or repeated presses.", Toggle),
            row("win_acc_toggle", "Toggle keys", "A tone when Caps, Num or Scroll Lock is pressed.", Toggle),
            heading("h_tools", "Tools"),
            row("win_magnifier", "Magnifier", "Zooms in on part of the screen (Win++).", Button("Open")),
            row("win_narrator", "Narrator", "Reads the screen aloud.", Button("Open")),
            row("win_osk", "On-screen keyboard", "Type with the mouse or a touch screen.", Button("Open")),
            row(
                "win_ease",
                "Ease of Access Center",
                "Windows' classic accessibility settings: mouse keys and more.",
                Button("Open"),
            ),
        ],
        page::PRIVACY => vec![
            heading("h_notify", "Notifications"),
            row("win_dnd", "Do not disturb", "Notification pop-ups stay quiet; they still go in the list.", Toggle),
            row("win_dnd_schedule", "Quiet hours", "When it comes on by itself.", Pick),
            row("win_dnd_fullscreen", "Quiet while an app is fullscreen", "Games and films: nothing pops up over them.", Toggle),
            row("win_toasts", "Notifications from apps", "Windows' own switch for every app's notifications.", Toggle),
            row("win_notif_sounds", "Notification sounds", "Let notifications play a sound.", Toggle),
            row("win_notif_lock", "Notifications on the lock screen", "Show them on the lock screen, before you sign in.", Toggle),
            heading("h_general", "General"),
            row("win_ad_id", "Advertising ID", "Lets apps show ads based on what you do.", Toggle),
            row("win_track_launches", "Track app launches", "Lets Windows sort Start and search by what you use.", Toggle),
            row("win_tailored", "Tailored experiences", "Tips and offers from Microsoft based on diagnostic data.", Toggle),
            row(
                "win_speech",
                "Online speech recognition",
                "Lets dictation (Win+H) use Microsoft's speech service.",
                Toggle,
            ),
            heading("h_privacy", "App permissions"),
            row("win_camera", "Camera", "Let apps use the camera.", Toggle),
            row("win_mic_access", "Microphone", "Let apps use the microphone.", Toggle),
            row("win_location", "Location", "Let apps know where this PC is.", Toggle),
            row("win_cap_contacts", "Contacts", "Let apps read your contacts.", Toggle),
            row("win_cap_calendar", "Calendar", "Let apps read your calendar.", Toggle),
            row("win_cap_calls", "Phone calls", "Let apps make calls.", Toggle),
            row("win_cap_account", "Account info", "Let apps see your name and picture.", Toggle),
            row("win_cap_documents", "Documents", "Let apps open your Documents folder.", Toggle),
            row("win_cap_pictures", "Pictures", "Let apps open your Pictures folder.", Toggle),
            row("win_cap_videos", "Videos", "Let apps open your Videos folder.", Toggle),
            row("win_cap_files", "File system", "Let apps that ask open any file you can.", Toggle),
            row("win_cap_screenshots", "Screenshots", "Let apps take pictures of the screen.", Toggle),
            row("win_cap_radios", "Radios", "Let apps turn Wi-Fi and Bluetooth on and off.", Toggle),
            row("win_cap_notifications", "Notification access", "Let apps read your notifications.", Toggle),
            row("win_cap_diagnostics", "App diagnostics", "Let apps see what other apps are doing.", Toggle),
            row("win_cap_email", "Email", "Let apps read your email.", Toggle),
            row("win_cap_messaging", "Messaging", "Let apps read and send text messages.", Toggle),
            row("win_cap_tasks", "Tasks", "Let apps read your to-do lists.", Toggle),
            row("win_cap_music", "Music library", "Let apps open your Music folder.", Toggle),
            row("win_cap_downloads", "Downloads folder", "Let apps open your Downloads folder.", Toggle),
            row("win_cap_motion", "Motion", "Let apps use movement and activity sensors.", Toggle),
            row("win_cap_bluetooth", "Bluetooth devices", "Let apps talk to Bluetooth devices that aren't paired.", Toggle),
            row("win_cap_usb", "USB devices", "Let apps use USB devices that aren't claimed by Windows.", Toggle),
            row("win_cap_borders", "Screenshot borders", "Let apps take screenshots without Windows' yellow border.", Toggle),
        ],
        page::DEBLOAT => vec![
            row("win_db_status", "Debloat", "", Note),
            row("win_db_all", "Turn everything on", "Every switch below (Windows asks once for the machine-wide ones).", Button("All on")),
            row("win_db_none", "Turn everything off", "Windows' own defaults back, for every switch below.", Button("All off")),
            heading("h_db_ai", "Telemetry and AI"),
            row("win_db_telemetry", "Telemetry", "Optional diagnostic data off, and the telemetry service stopped (Windows asks for permission).", Toggle),
            row("win_db_copilot", "Copilot", "Turns Windows Copilot off.", Toggle),
            row("win_db_recall", "Recall and Click to Do", "No snapshots of what's on your screen, and no Click to Do.", Toggle),
            row("win_db_typing", "Typing and inking data", "Windows stops learning from what you type and write.", Toggle),
            row("win_db_activity", "Activity history", "Windows stops keeping and uploading what you've opened (asks for permission).", Toggle),
            heading("h_db_ads", "Ads and suggestions"),
            row("win_db_suggestions", "Suggestions and sponsored apps", "No suggested apps in Start, no tips, no apps installed by themselves.", Toggle),
            row("win_db_lockscreen", "Lock screen tips", "No fun facts and ads on the lock screen.", Toggle),
            row("win_db_web_search", "Web results in Windows search", "Windows' own search stays on this PC (no Bing).", Toggle),
            row("win_db_feedback", "Feedback requests", "Windows stops asking for feedback.", Toggle),
            heading("h_db_bg", "In the background"),
            row("win_db_edge", "Edge in the background", "No startup boost, and Edge closes when you close it.", Toggle),
            row("win_db_delivery", "Sharing updates with other PCs", "Updates come from Microsoft only, not uploaded to or downloaded from other PCs (asks for permission).", Toggle),
        ],
        page::SYSTEM => vec![
            heading("h_about", "About"),
            row("about", "Cascade", "A tiny native notch, taskbar and Start menu for Windows.", Maker),
            row("win_about", "This PC", "Its name, Windows and hardware.", Note),
            row("resources", "Cascade's resource use", "", Note),
            heading("h_cascade_files", "Cascade's files"),
            row("open_config", "Config file", "Every setting, as plain text.", Button("Open")),
            row("open_folder", "Data folder", "Config, pinned apps and logs.", Button("Open")),
            // Add your own (see `packages`): the whole page is this one row.
            row(packages::ROW, "", "", Packages),
            // Scenes, the same (see `scenes`).
            row(scenes::ROW, "", "", Scenes),
            row(
                "defender_exclude",
                "Stop Windows Security deleting Cascade",
                "Adds Cascade's folder to Windows Security's exclusions (Windows asks for permission once).",
                Button("Add exclusion"),
            ),
            heading("h_pc", "This PC"),
            row("win_rename", "Rename this PC", "The name other devices see.", Button("Rename")),
            row("win_account", "Account", "", Note),
            row("win_accounts", "User accounts", "Add, remove and change accounts and passwords.", Button("Open")),
            row("win_lock", "Lock", "Locks the PC (Win+L).", Button("Lock")),
            heading("h_storage", "Storage"),
            row("win_storage", "Storage", "Space on each drive.", Note),
            row("win_diskmap", "Disk viewer", "What's taking the space, as a tree or a map you can click into.", Button("Open")),
            row("win_storage_sense", "Storage Sense", "Empties the Recycle Bin and temporary files now and then.", Toggle),
            row("win_cleanup", "Free up space", "Windows' Disk Cleanup.", Button("Clean up")),
            heading("h_system_more", "System"),
            row("win_clip_history", "Clipboard history", "Keeps what you copy, for Win+V.", Toggle),
            row("win_rdp", "Remote Desktop", "Lets you connect to this PC from another (Windows asks for permission).", Toggle),
            row("win_devmgr", "Device Manager", "Drivers and hardware.", Button("Open")),
            row("win_env", "Environment variables", "PATH and the like.", Button("Open")),
            row(
                "win_sysprops",
                "Advanced system settings",
                "Performance, virtual memory, startup and recovery.",
                Button("Open"),
            ),
            row("win_taskmgr", "Task Manager", "What's running, and how hard the PC is working.", Button("Open")),
            heading("h_files", "Files"),
            row("win_file_ext", "Show file extensions", "\u{201c}photo.jpg\u{201d} rather than \u{201c}photo\u{201d}, on the desktop and in Open boxes.", Toggle),
            row("win_hidden", "Show hidden files", "On the desktop and in Open boxes.", Toggle),
            row("win_recent_items", "Recent files", "Keeps the files you open, for Jump Lists and Quick access.", Toggle),
            row("win_full_path", "Full path in the title bar", "File Explorer's title shows the whole address.", Toggle),
            row("win_compact_view", "Compact view", "Less space between items in File Explorer.", Toggle),
            heading("h_multitask", "Multitasking"),
            row("win_snap", "Snap windows", "Drag a window to an edge or corner to fit it there (Win+arrows).", Toggle),
            row("win_snap_layouts", "Snap layouts", "Pointing at a window's maximise button shows layouts.", Toggle),
            row("win_snap_suggest", "Snap suggestions", "After snapping a window, Windows offers what to put beside it.", Toggle),
            row("win_shake", "Shake a window to minimise the rest", "Grab a window's title bar and shake it.", Toggle),
            heading("h_recovery", "Recovery"),
            row("win_restore", "System Restore", "Puts system files and settings back to an earlier point.", Button("Open")),
            row("win_advanced_startup", "Advanced startup", "Restarts into recovery: safe mode, startup settings, UEFI.", Button("Restart now")),
            row("win_reset_pc", "Reset this PC", "Reinstalls Windows, keeping your files or not.", Button("Reset")),
        ],
        10 => vec![],
        _ => vec![],
    }
}

/// Whether row `key` of `section` would change anything with the other
/// settings as they are. Rows that wouldn't (a lip setting in Notch style,
/// the Start menu's parts with Cascade's Start menu off) are left out, and
/// come back as soon as they would.
fn shown(section: usize, key: &str, get: &dyn Fn(&str) -> String) -> bool {
    if section == SEARCH {
        let from = FOUND.with(|f| f.borrow().from.iter().find(|(k, _)| *k == key).map(|&(_, s)| s));
        return from.is_none_or(|s| shown(s, key, get));
    }
    // A page of the tree: a row to open a page shows while that page has
    // something to show; a setting goes by the page it comes from.
    if tree::get(section).is_some() {
        if let Some(p) = tree::by_key(key) {
            return !visible_rows(p, get).is_empty();
        }
        return tree::from(key).is_none_or(|s| shown(s, key, get));
    }
    let on = |k: &str| get(k) == "true";
    let lip = get("notch_style") == "lip";
    let side = matches!(get("notch_edge").as_str(), "left" | "right");
    // Windows' settings that don't apply here (HDR on a screen without it, battery on a desktop...).
    if key.starts_with("win_") && !crate::winset::shown(key) {
        return false;
    }
    // The folds come and go with what's under them (see `visible_rows`).
    if key.starts_with("more_") {
        return true;
    }
    // A package's switch shows only while it's on: off, it's as good as
    // uninstalled, and Settings > Cascade > Features turns it back on.
    if crate::packages::ROLES.iter().any(|r| r.switch == key) && !on(key) {
        return false;
    }
    match (section, key) {
        (page::MOTION, "motion_cards") => on("animations"),
        // Turned on, the button to Clips (where its settings are) comes in under the switch.
        (page::GAMING, "clips_app" | "clips_capture") => on("clips"),
        (page::MOTION, "login_look" | "login_unlock" | "login_try") => on("animations") && on("login_animation"),
        (page::LOCK, "lock_clock_look" | "lock_try") => on("animations") && on("lock_animation"),
        (page::LOCK, "win_lockscreen_now") => get("lock_picture") == "wallpaper",
        (page::MOTION, "wobbly_strength" | "wobbly_friction") => on("animations") && on("wobbly"),
        // Your looks only once there's one (Save my current look, under it, makes one).
        (page::HOME, "my_looks") => library::all_looks().len() > library::LOOKS.len(),
        // Check first; Update now once there's something to update to.
        (0, "update_now") => on("update_available"),
        (0, "update_check_now") => !on("update_available"),
        (page::LOOK, "cursor_colour_look" | "cursor_finish" | "cursor_edge") => {
            !matches!(get("cursor_style").as_str(), "windows" | "pack")
        }
        (page::LOOK, "cursor_custom") => {
            !matches!(get("cursor_style").as_str(), "windows" | "pack") && get("cursor_colour") == "custom"
        }
        (page::LOOK, "refraction") => get("theme") == "liquid_glass",
        (page::KEYS, "alt_tab_look") => on("alt_tab"),
        // Explorer snaps windows when it's the shell; Cascade does when it is.
        (page::KEYS, "snap_drag") => on("shell_mode") || on("shell_active"),
        // As the shell, Windows starts Cascade itself.
        (0, "autostart") => !on("shell_active"),
        (page::POWER, "battery_saver") => on("battery"),
        // Notch.
        (2, "notch") => true,
        (2, _) if !on("notch") => false,
        (2, "lip_width" | "lip_height") => lip,
        // Only a PC with a battery has a charger to plug in.
        (2, "charge_osd") => on("battery"),
        (2, "idle_width") => !lip,
        // The line only shows on a slim strip, and only with Live activity.
        (2, "lip_visualizer") => on("live_activity") && (lip || side),
        (2, "hide_windows_flyout") => on("volume_osd") || on("brightness_osd"),
        (2, "usb_unplug" | "edit_devices") => get("usb_popups") != "off",
        (page::KEYS, "autoplay_forget") => on("autoplay"),
        (page::SOUND, "ducker_trigger" | "ducker_targets" | "ducker_threshold" | "ducker_attack" | "ducker_level" | "ducker_release") => {
            on("ducker")
        }
        // Taskbar.
        (3, "dock") => true,
        (3, _) if !on("dock") => false,
        (3, "status_click") => on("show_status"),
        // A bar of its own only while the taskbar is on another edge.
        (3, "top_bar_autohide") => on("top_bar") && get("taskbar_edge") != "top",
        // Only a PC with a battery has a level to show.
        (3, "taskbar_auto_full") => get("taskbar_style") == "floating",
        (3, "battery_percent") => on("show_status") && on("battery"),
        (
            3,
            "taskbar_screen_apps" | "taskbar_screen_clock" | "taskbar_screen_edge" | "taskbar_screen_search" | "taskbar_screen_running",
        ) => get("taskbar_screens") == "all",
        // Start menu: the helper also serves Alt+Tab and the shortcuts.
        (4, "launcher" | "admin_helper") => true,
        (4, _) if !on("launcher") => false,
        (4, "start_pinned_rows") => on("start_show_pinned"),
        (4, "start_columns") => {
            on("start_show_pinned") || (on("start_show_tools") && get("start_tools_place") == "column")
        }
        (4, "start_tools_place" | "start_search_tools") => on("start_show_tools"),
        (4, k) if k.starts_with("start_place_") => on("start_show_sidebar"),
        (4, "start_sidebar_compact" | "start_show_profile" | "start_show_cascade") => on("start_show_sidebar"),
        (page::KEYS, "run_open") => on("run_box"),
        (page::KEYS, "annotate_key") => on("annotate"),
        (4, "profile_picture_choose") => on("start_show_sidebar") && on("start_show_profile"),
        (4, "profile_picture_clear") => {
            on("start_show_sidebar") && on("start_show_profile") && !get("profile_picture").trim().is_empty()
        }
        // Widgets: settings for widgets that aren't placed anywhere.
        (6, "widget_visualizer") => widgetboard::on_taskbar(get, "music") || widgetboard::on_panel(get, "music"),
        // The open panel always reads once a second; this is the taskbar's.
        (6, "stats_seconds") => ["cpu", "ram", "gpu", "net"].iter().any(|n| widgetboard::on_taskbar(get, n)),
        (6, "widgets_columns") => widgetboard::panel_count(get) > 1,
        (6, "desktops_style") => widgetboard::on_taskbar(get, "desktops"),
        // The GPU widget on the taskbar, or the panel's system card.
        (6, "gpu_cards") => widgetboard::on_taskbar(get, "gpu") || widgetboard::on_panel(get, "system"),
        (6, "gpu_temp" | "gpu_value" | "gpu_label") => widgetboard::on_taskbar(get, "gpu"),
        // Screens.
        // The pen tablet's settings only with the driver on.
        (page::DEVICES, "quickshare_accept" | "quickshare_name" | "quickshare_folder" | "quickshare_menus") => {
            on("quickshare")
        }
        (page::DEVICES, "tablet_lower_keys") => on("tablet") && get("tablet_lower") == "keys",
        (page::DEVICES, "tablet_upper_keys") => on("tablet") && get("tablet_upper") == "keys",
        (page::DEVICES, k) if k.starts_with("tablet_") => on("tablet"),
        (page::DISPLAY, "mouse_align" | "screen_inches") => {
            on("mouse_match") || on("drag_match") || on("wallpaper_match")
        }
        // Weather.
        (6, "weather_location" | "fahrenheit" | "weather_click") => on("weather"),
        (6, "weather_url") => on("weather") && get("weather_click") == "custom",
        (6, "calendar_soon") => !get("calendar_url").trim().is_empty(),
        _ => true,
    }
}

/// The rows of `section` that apply (see `shown`), without headings (or a
/// fold) left with nothing under them.
fn visible_rows(section: usize, get: &dyn Fn(&str) -> String) -> Vec<Row> {
    let mut out: Vec<Row> = Vec::new();
    let empty = |r: &Row| matches!(r.ctl, Ctl::Heading | Ctl::More);
    let keep = |r: &Row| matches!(r.ctl, Ctl::Heading) || shown(section, r.key, get);
    for r in rows(section).into_iter().filter(keep) {
        // A heading straight after another, or after the fold, had nothing under it.
        if matches!(r.ctl, Ctl::Heading | Ctl::More) && out.last().is_some_and(|l| matches!(l.ctl, Ctl::Heading)) {
            out.pop();
        }
        out.push(r);
    }
    while out.last().is_some_and(empty) {
        out.pop();
    }
    out
}

/// Descriptions that depend on other settings: what a row does with the
/// notch as it's set up, or (true) what it's waiting on elsewhere, shown as
/// a warning.
fn live_desc(key: &str, get: &dyn Fn(&str) -> String) -> Option<(&'static str, bool)> {
    let on = |k: &str| get(k) == "true";
    let lip = get("notch_style") == "lip";
    let side = matches!(get("notch_edge").as_str(), "left" | "right");
    let taskbar_off = "Needs Cascade's taskbar: turn on Taskbar > Show the taskbar.";
    Some(match key {
        "live_activity" if lip => (
            "A coloured line lights up on the closed lip, in the album art's colour or showing the timer's progress. Off: the lip stays plain.",
            false,
        ),
        "live_activity" if side => (
            "A coloured line lights up on the closed notch, in the album art's colour or showing the timer's progress. Off: it stays plain.",
            false,
        ),
        "live_activity" => {
            ("The closed notch grows to show the album art or the timer. Off: it stays plain.", false)
        }
        // Without the notch growing for music, the Media tab is all that's left.
        "visualizer" if lip || side || !on("live_activity") => ("Moving bars on the open notch's Media tab.", false),
        "autostart" if on("autostart_late") => (
            "Windows' startup list runs Cascade late. Turn this off and on again to start it as you sign in instead (Windows asks for permission once).",
            true,
        ),
        "shell_mode" if on("shell_active") && !on("shell_mode") => (
            "Off from your next sign-in. For Explorer now: turn this on and off again and say yes, or right-click the taskbar > Quit to Explorer.",
            false,
        ),
        "shell_mode" if on("shell_active") => (
            "Cascade is the shell: Explorer's taskbar and Start menu don't exist. Store apps and Windows' Settings need Explorer. Turning this off offers to bring Explorer back now.",
            false,
        ),
        "shell_mode" if on("shell_mode") => (
            "On from your next sign-in. Store apps and Windows' Settings need Explorer. If Cascade fails to start, Explorer comes back by itself.",
            true,
        ),
        "shell_mode" if !on("dock") || !on("launcher") => (
            "Turn on Cascade's taskbar and Start menu first: as the shell, they are the only ones there are.",
            true,
        ),
        "wallpaper_match" if !on("shell_active") => (
            "Needs Cascade as the shell: until then Windows draws the wallpaper.",
            true,
        ),
        "drag_match" if !on("shell_active") || !on("snap_drag") => (
            "WORK IN PROGRESS: expect glitches. Needs Cascade as the shell, and Windows & shortcuts > Snap by dragging on.",
            true,
        ),
        "drag_match" => (
            "WORK IN PROGRESS: expect glitches. Both halves of a window look the same size while you drag it across screens. Once you let go it's back to normal.",
            true,
        ),
        "shortcut_win_n" if !on("dock") => (taskbar_off, true),
        "shortcut_win_a" if !on("notch") => {
            ("The notch's Controls instead of Windows' quick settings. The notch is off, so they come down on their own.", false)
        }
        "status_click" if get("status_click") == "notch" && !on("notch") => {
            ("The notch is off, so Controls come down on their own and go again once they close.", false)
        }
        "start_opacity" if !on("launcher") => {
            ("Needs Cascade's Start menu: turn on Start menu > Cascade Start menu.", true)
        }
        _ => return None,
    })
}

fn fmt(v: f32, unit: Unit) -> String {
    match unit {
        Unit::Fps => format!("{v:.0} fps"),
        Unit::Px => format!("{v:.0} px"),
        Unit::Ms => format!("{v:.0} ms"),
        Unit::Min => format!("{v:.0} min"),
        Unit::Times => format!("{v:.2}\u{d7}"),
        Unit::Percent => format!("{:.0}%", v * 100.0),
        Unit::Count => format!("{v:.0}"),
        Unit::Seconds => format!("{v:.0} s"),
        Unit::Db => format!("{v:.0} dB"),
    }
}

/// The pen tablet's pressure curve: where it starts drawing, where a press
/// is full, and how firm it is between (see `tablet::curve`).
#[derive(Clone, Copy, PartialEq, Debug)]
struct PenCurve {
    tip: f32,
    full: f32,
    firmness: f32,
}

impl PenCurve {
    fn read(get: &dyn Fn(&str) -> String) -> PenCurve {
        let num = |k: &str, d: f32| get(k).parse::<f32>().unwrap_or(d);
        PenCurve {
            tip: num("tablet_tip", 0.04).clamp(0.0, 0.3),
            full: num("tablet_full", 0.9).clamp(0.4, 1.0),
            firmness: num("tablet_firmness", 1.0).clamp(0.3, 3.0),
        }
    }

    fn at(&self, level: f32) -> f32 {
        crate::tablet::curve(level, self.tip, self.full, self.firmness)
    }

    /// The draggable points (level, pressure): the tip, the bend, a full press.
    fn points(&self) -> [(f32, f32); 3] {
        let mid = (self.tip + self.full) / 2.0;
        [(self.tip, 0.0), (mid, self.at(mid)), (self.full, 1.0)]
    }

    /// Point `which` dragged to (level, pressure).
    fn moved(mut self, which: u8, level: f32, pressure: f32) -> PenCurve {
        match which {
            0 => self.tip = level.clamp(0.0, 0.3_f32.min(self.full - 0.1)),
            2 => self.full = level.clamp(0.4_f32.max(self.tip + 0.1), 1.0),
            _ => self.firmness = (pressure.clamp(0.04, 0.96).ln() / 0.5f32.ln()).clamp(0.3, 3.0),
        }
        self
    }

    fn change(&self) -> Change {
        let r = |v: f32| format!("{:.2}", v);
        Change::Many(vec![
            ("tablet_tip", r(self.tip)),
            ("tablet_full", r(self.full)),
            ("tablet_firmness", r(self.firmness)),
        ])
    }
}

/// The graph's plot inside the pressure row's control (x, y, w, h).
fn curve_plot(area: (f32, f32, f32, f32)) -> (f32, f32, f32, f32) {
    let h = area.3 - 16.0;
    (area.0 + 10.0, area.1 + 6.0, (area.2 * 0.55).clamp(h, 420.0), h)
}

/// The test pad's Clear button (x, y, w, h).
fn pad_clear(area: (f32, f32, f32, f32)) -> (f32, f32, f32, f32) {
    (area.0 + area.2 - 86.0, area.1 + 10.0, 76.0, 28.0)
}

#[derive(Clone, Copy, PartialEq)]
enum Hit {
    Nav(usize),
    Row(usize),
    /// Only a `glow` key: the pointer is somewhere on row `0`'s card.
    Over(usize),
    /// The arrow before the breadcrumbs: up to the page this one is on.
    Back,
    /// One of the breadcrumbs over the page: that page.
    Crumb(usize),
    /// A search result's card (not its control): shows it where it lives.
    Jump(usize),
    /// The "reset to default" button of a row.
    Reset(usize),
    /// A board tile: row, lane, slot.
    Tile(usize, usize, usize),
    /// Part of the widgets picture or bank: row, which.
    Wb(usize, widgetboard::WPart),
    /// A theme in the gallery: row, theme.
    Swatch(usize, usize),
    /// A screen in the arrangement: row, screen.
    Screen(usize, usize),
    /// An accent colour's dot: row, dot (0 the Windows accent).
    Accent(usize, usize),
    /// A picture, pill, look or link of a row: row, which.
    Pick(usize, usize),
    /// A saved look's delete button: row, look.
    LookDel(usize, usize),
    /// A card: row, card.
    Card(usize, usize),
    /// The Apply box: a part's tick, Apply, Cancel, or the box itself.
    ApplyPart(usize),
    ApplyOk,
    ApplyCancel,
    ApplyBox,
    /// The toast's Undo.
    Undo,
    /// First-run setup's buttons.
    SetupBack,
    SetupSkip,
    SetupNext,
    /// A button in the Bluetooth list: row, which.
    Dev(usize, DevPart),
    /// Something on the Scenes page: row, which.
    Scene(usize, ScPart),
    /// Something on the Features page: row, which.
    Ft(usize, FtPart),
    /// A button or switch for a package: row, which.
    Pkg(usize, PkgPart),
}

/// The buttons of the Bluetooth list (`Ctl::Devices`).
#[derive(Clone, Copy, PartialEq, Debug)]
enum DevPart {
    /// Add device, or Stop looking.
    Search,
    /// Pair a device found nearby.
    Pair(usize),
    /// The pairing question's Pair and Cancel.
    Yes,
    No,
    /// A paired device's Connect or Disconnect, and Remove.
    Connect(usize),
    Remove(usize),
}

/// A part of the Bluetooth list, top to bottom.
#[derive(Clone, Copy, PartialEq)]
enum DevBlock {
    Add,
    /// The adapter has stopped working (instead of Add).
    Stopped,
    Label(&'static str),
    Looking,
    Found(usize),
    Prompt,
    Note,
    Paired(usize),
    NonePaired,
}

impl DevBlock {
    fn h(self) -> f32 {
        match self {
            DevBlock::Add | DevBlock::Stopped | DevBlock::Paired(_) => 68.0,
            DevBlock::Label(_) => 36.0,
            DevBlock::Looking | DevBlock::NonePaired => 52.0,
            DevBlock::Found(_) => 60.0,
            DevBlock::Prompt => 112.0,
            DevBlock::Note => 30.0,
        }
    }
}

/// A button of the Bluetooth list: what it does, where (x, y, w, h), its label.
type DevButton = (DevPart, (f32, f32, f32, f32), String);

/// The gap between the Bluetooth list's cards.
const DEV_GAP: f32 = 4.0;

/// What the Bluetooth list shows, in order.
fn dev_blocks(r: &crate::bt::Report) -> Vec<DevBlock> {
    let mut out = vec![if r.stopped { DevBlock::Stopped } else { DevBlock::Add }];
    if r.prompt.is_some() {
        out.push(DevBlock::Prompt);
    }
    if r.note.is_some() {
        out.push(DevBlock::Note);
    }
    if r.searching || !r.found.is_empty() {
        out.push(DevBlock::Label("Nearby"));
        out.extend((0..r.found.len()).map(DevBlock::Found));
        if r.searching {
            out.push(DevBlock::Looking);
        }
    }
    out.push(DevBlock::Label("Your devices"));
    if r.devices.is_empty() {
        out.push(DevBlock::NonePaired);
    }
    out.extend((0..r.devices.len()).map(DevBlock::Paired));
    out
}

/// The buttons of a block that's at (x, y), `w` wide: what, where, and its label.
fn dev_buttons(
    b: DevBlock,
    r: &crate::bt::Report,
    remove_armed: Option<&str>,
    x: f32,
    y: f32,
    w: f32,
) -> Vec<DevButton> {
    let h = b.h();
    let bw = 120.0;
    let right = |k: f32| (x + w - 16.0 - (k + 1.0) * bw - k * 8.0, y + (h - 32.0) / 2.0, bw, 32.0);
    match b {
        DevBlock::Add => {
            let label = if r.searching { "Stop looking" } else { "Add device" };
            vec![(DevPart::Search, right(0.0), label.into())]
        }
        DevBlock::Found(k) => {
            let label = match &r.pairing {
                Some(id) if r.found.get(k).is_some_and(|f| &f.id == id) => "Pairing\u{2026}",
                _ => "Pair",
            };
            vec![(DevPart::Pair(k), right(0.0), label.into())]
        }
        DevBlock::Prompt => {
            let y = y + h - 48.0;
            let at = |k: f32| (x + w - 16.0 - (k + 1.0) * bw - k * 8.0, y, bw, 32.0);
            let yes = match r.prompt.as_ref().map(|p| &p.ask) {
                Some(crate::bt::Ask::TypeThere(_)) => None,
                Some(crate::bt::Ask::Compare(_)) => Some("They match"),
                _ => Some("Pair"),
            };
            let mut out = vec![(DevPart::No, at(0.0), "Cancel".to_string())];
            if let Some(yes) = yes {
                out.push((DevPart::Yes, at(1.0), yes.to_string()));
            }
            out
        }
        DevBlock::Paired(k) => {
            let Some(d) = r.devices.get(k) else { return Vec::new() };
            let armed = remove_armed == Some(d.id.as_str());
            let mut out = vec![(DevPart::Remove(k), right(0.0), if armed { "Remove?" } else { "Remove" }.to_string())];
            if d.audio {
                let label = if d.connected { "Disconnect" } else { "Connect" };
                out.push((DevPart::Connect(k), right(1.0), label.into()));
            }
            out
        }
        _ => Vec::new(),
    }
}

thread_local! {
    /// Every setting's default (asked for each row on every frame).
    static DEFAULTS: Config = Config::default();
}

/// The default for `key`, if the row should offer a reset button.
fn default_of(key: &str) -> Option<String> {
    if matches!(key, "autostart" | "shell_mode" | "github_token" | "admin_helper") {
        return None;
    }
    let d = DEFAULTS.with(|c| c.get(key));
    (!d.is_empty() || matches!(key, "weather_location" | "weather_url")).then_some(d)
}

/// Whether `value` differs from the default (sliders compare as numbers).
fn changed(r: &Row, value: &str) -> Option<String> {
    let d = default_of(r.key)?;
    let differs = match r.ctl {
        Ctl::Slider { step, .. } => match (value.parse::<f32>(), d.parse::<f32>()) {
            (Ok(a), Ok(b)) => (a - b).abs() > step / 2.0,
            _ => value != d,
        },
        Ctl::Toggle | Ctl::Choice(_) | Ctl::Text { .. } | Ctl::Keys { .. } => value != d,
        _ => false,
    };
    differs.then_some(d)
}

pub enum Change {
    Set(&'static str, String),
    /// Several values at once (e.g. both sides of the taskbar).
    Many(Vec<(&'static str, String)>),
    Action(&'static str),
}

/// Something easing over: where it's drawn, and where it's going.
type Eased = (f32, f32);

pub struct Settings {
    pub hwnd: HWND,
    k: f32,
    section: usize,
    scroll: f32,
    hovered: Option<Hit>,
    /// Where the pointer is, and the row whose card it's on: that card
    /// stays lit all over, not just on its control.
    pointer: Option<(f32, f32)>,
    over: Option<usize>,
    tracking: bool,
    drag: Option<(usize, f32)>,
    tile_drag: Option<TileDrag>,
    /// A widget being carried on Personalisation > Widgets.
    wb_drag: Option<widgetboard::WbDrag>,
    screen_drag: Option<ScreenDrag>,
    /// A point of the pressure graph being dragged: row, which point, and
    /// the curve as it's being set (tip, full press, firmness).
    pen_drag: Option<(usize, u8, PenCurve)>,
    /// The test pad's lines (points in the pad, logical units, with their
    /// pressure), whether the pen's drawing one now, and the pen reading
    /// last shown.
    pad: RefCell<Vec<Vec<(f32, f32, f32)>>>,
    pad_down: bool,
    pen_seq: u64,
    /// The tablet's own buttons held when last looked (see `follow_buttons`).
    tablet_held: u16,
    /// The trigger app's level for the Auto ducker's slider: the meter, the
    /// level shown (dB, quick up and slow down; None: no app chosen), when it
    /// was last read, and the apps it watches (and when they were last read).
    duck_meter: crate::ducker::Meter,
    duck_db: Option<f32>,
    duck_read: Instant,
    duck_apps: Vec<String>,
    duck_apps_at: Option<Instant>,
    /// Rows that just came into view (a setting turned on brought them):
    /// when, so they grow open rather than appear at once.
    appear: RefCell<HashMap<&'static str, Instant>>,
    /// The wallpaper, blurred, behind everything as Windows 11's Mica is
    /// (see `backdrop`), and the screen it was made for.
    mica: RefCell<Option<Mica>>,
    /// Text boxes: window, row key, and the text they were loaded with (only
    /// a box the user actually edited is written back). Every text row of the
    /// section has one; those of rows left out are hidden.
    edits: Vec<(HWND, &'static str, String)>,
    font: HFONT,
    pub brush: HBRUSH,
    measure: Option<Measure>,
    /// The current section's rows sized to their text.
    fit: RefCell<Fit>,
    /// The search box (a native text box in the sidebar), what it held when
    /// last read, and the section to go back to when it is emptied.
    search_edit: HWND,
    search: String,
    before_search: usize,
    /// The client area, logical units (it can be resized).
    cw: f32,
    ch: f32,
    /// Where scrolling is going (`scroll` eases to it), and the sidebar's scroll.
    scroll_to: f32,
    nav_scroll: f32,
    /// The sidebar's marker, gliding to the open page.
    nav_mark: f32,
    /// When the open page was opened (it slides in).
    page_since: Instant,
    /// How lit each recently hovered thing is (fading in and out).
    glow: Vec<(Hit, f32)>,
    /// Each toggle's knob: where it's drawn (0 off, 1 on) and where it's going.
    knobs: RefCell<HashMap<&'static str, (f32, f32)>>,
    last_tick: Instant,
    animating: std::cell::Cell<bool>,
    /// Something's moving (scrolling, a fade, a knob): the app's frame loop
    /// steps it at the screen's own rate (see `wants_frame`); the timer only
    /// stands in where that loop can't run (a window being dragged, the pen
    /// page being watched).
    moving: Cell<bool>,
    /// Whether each look is the one in use, worked out once per values read
    /// (comparing every setting of every look on every frame showed up).
    in_use: RefCell<HashMap<(bool, usize), bool>>,
    /// Pages whose "More options" fold is open.
    expanded: HashSet<usize>,
    /// The Apply box, while a look is being applied.
    apply: Option<ApplyBox>,
    /// "Applied …" with its Undo, for a while after.
    toast: Option<Toast>,
    /// When the pointer came onto what it's over (cards play their pictures).
    hover_since: Instant,
    /// Whether a card's picture is playing (set as it's drawn; see `tick`).
    playing: std::cell::Cell<bool>,
    /// Values read for drawing, and live descriptions (Windows' own
    /// settings take a while to read): kept until something changes, or
    /// for `VALUES_S`, rather than read for every row on every frame.
    values: RefCell<HashMap<String, String>>,
    descs: RefCell<HashMap<&'static str, Option<String>>>,
    values_at: Cell<Instant>,
    /// Whether the rows need picking and sizing again (something changed),
    /// rather than on every frame of an animation.
    fit_dirty: Cell<bool>,
    /// The backdrop drawn once at the window's size, and what for.
    backdrop_bmp: RefCell<Option<(u64, ID2D1Bitmap)>>,
    /// Pictures of looks, links, tiles and cards, drawn once.
    thumbs: RefCell<HashMap<u64, ID2D1Bitmap>>,
    /// The wallpaper's bitmap, made once (for the render target it's for).
    wall_bmp: RefCell<Option<(u32, ID2D1Bitmap)>>,
    /// Whether things move: Animations on, and Windows' animation effects.
    motion: Cell<bool>,
    /// On/off states easing over (selection rings, pills, ticks): where
    /// each is drawn (0 off, 1 on) and where it's going. By row key and item.
    fades: RefCell<HashMap<(&'static str, usize), Eased>>,
    /// Segmented buttons' highlight sliding to the picked option: where
    /// it's drawn and where it's going (option numbers).
    slides: RefCell<HashMap<&'static str, (f32, f32)>>,
    /// Personalisation > Widgets: each placed widget's box on the picture
    /// (from the row's corner), drawn and aimed at, so widgets slide aside
    /// when one is carried in or moved (see `widgetboard`).
    wb_slides: RefCell<widgetboard::Slides>,
    /// The deck button whose words are being typed on the Widgets page, and
    /// where their text box goes (drawn there by `wb_paint`).
    wb_typing: Cell<Option<usize>>,
    wb_box: Cell<Option<(f32, f32, f32, f32)>>,
    /// The Desk dashboard tile whose settings show on the Widgets page: its
    /// place and widget.
    wb_tile: Option<(usize, String)>,
    /// What the pointer's holding down (drawn pressed).
    pressed: Option<Hit>,
    /// The PIN being typed for a Bluetooth pairing that asks for one.
    bt_pin: String,
    /// The paired device whose Remove was clicked once (a second click removes it).
    bt_remove: Option<String>,
    /// The Features page's state (see `features`).
    ft: RefCell<features::FtUi>,
    /// The packages' (see `packages`).
    pkg: RefCell<packages::PkgUi>,
    /// The Scenes page's (see `scenes`).
    sc: RefCell<scenes::ScUi>,
    /// Which way the open page came in: 0 up from below, 1 from the right,
    /// -1 from the left (setup's steps going forward and back).
    page_dir: f32,
    /// When the Apply box opened, and the box fading away after it closed.
    apply_since: Instant,
    apply_closing: Option<(ApplyBox, Instant)>,
    /// A setting just shown where it lives (from search): lit up for a moment.
    flash: Option<(&'static str, Instant)>,
    /// How far each page was scrolled when a page under it was opened (Back
    /// comes out to it there).
    scrolled: HashMap<usize, f32>,
    /// The shortcut box that was clicked and is waiting for keys.
    grab: Option<KeyBox>,
}

/// A shortcut box waiting for keys (see `keygrab`).
struct KeyBox {
    key: &'static str,
    /// The keys held now, shown as they're pressed.
    held: Vec<u16>,
    /// Why the last keys weren't taken.
    note: Option<String>,
}

/// The width of a tablet button box's arrow (its mouse actions).
const KEYS_MENU_W: f32 = 34.0;

/// A tablet button's mouse actions: (setting, as shown).
const MOUSE_ACTIONS: [(&str, &str); 4] =
    [("right", "Right-click"), ("middle", "Middle-click"), ("eraser", "Eraser"), ("none", "Nothing")];

/// A shortcut box's value as keycaps ("Ctrl", "Shift", "Z"), or a mouse
/// action's name as the one cap.
fn key_caps(value: &str) -> Vec<String> {
    let v = value.trim().to_ascii_lowercase();
    let mouse = match v.as_str() {
        "" | "none" | "nothing" => Some("Nothing"),
        "right" | "right-click" | "right click" => Some("Right-click"),
        "middle" | "middle-click" | "middle click" => Some("Middle-click"),
        "eraser" => Some("Eraser"),
        _ => None,
    };
    if let Some(m) = mouse {
        return vec![m.to_string()];
    }
    match crate::tablet::keys(&v) {
        Some(vks) => vks.iter().map(|&vk| cap_name(vk)).collect(),
        // Not a shortcut it can read: as it's written.
        None => vec![value.trim().to_string()],
    }
}

/// A key as its cap shows it.
fn cap_name(vk: u16) -> String {
    match vk {
        0x11 => "Ctrl".into(),
        0x10 => "Shift".into(),
        0x12 => "Alt".into(),
        0x5B => "Win".into(),
        0xBB => "=".into(),
        0xBD => "-".into(),
        _ => {
            let t = crate::tablet::keys_text(&[vk]).unwrap_or_else(|| format!("#{vk}"));
            let mut c = t.chars();
            match c.next() {
                Some(first) => first.to_uppercase().chain(c).collect(),
                None => t,
            }
        }
    }
}

/// The rows shown (see `shown`), their heights (descriptions wrap onto
/// more lines) and segmented-button widths, worked out for one section.
#[derive(Default)]
struct Fit {
    section: Option<usize>,
    keys: Vec<&'static str>,
    heights: Vec<f32>,
    segs: Vec<f32>,
    /// How many rows the closed fold is hiding.
    more: usize,
    /// The rows themselves, and how far down each starts (with the gap
    /// after it), so drawing and pointing needn't work them out again.
    rows: Vec<Row>,
    tops: Vec<f32>,
    total: f32,
}

impl Fit {
    /// Works out where each row starts from the heights.
    fn place(&mut self) {
        let mut at = 0.0;
        self.tops = self
            .heights
            .iter()
            .map(|h| {
                let top = at;
                at += h + ROW_GAP;
                top
            })
            .collect();
        self.total = at;
    }
}

/// A gallery row's looks (built in, or saved), out of `library::all_looks`.
struct LookList {
    all: Rc<Vec<library::AnyLook>>,
    from: usize,
    to: usize,
}

impl LookList {
    fn len(&self) -> usize {
        self.to - self.from
    }
    fn get(&self, k: usize) -> Option<&library::AnyLook> {
        (k < self.len()).then(|| &self.all[self.from + k])
    }
    fn iter(&self) -> impl Iterator<Item = &library::AnyLook> {
        self.all[self.from..self.to].iter()
    }
    /// Look `k`'s place in `library::all_looks`.
    fn index(&self, k: usize) -> usize {
        self.from + k
    }
}

fn edit_text(h: HWND) -> String {
    let mut buf = [0u16; 512];
    let n = unsafe { GetWindowTextW(h, &mut buf) } as usize;
    String::from_utf16_lossy(&buf[..n])
}

impl Settings {
    /// Opens the window (class `CascadeSettings`, registered by the app).
    /// Shows page `section`: one of `tree`'s, or an old page number (see
    /// `SECTIONS`, `tree::page_for`), or a step of setup.
    pub fn show_section(&mut self, section: usize) {
        if (SETUP..SETUP + SETUP_STEPS).contains(&section) {
            self.start_setup();
            self.go_to(section);
        } else if section < SECTIONS.len() || tree::get(section).is_some() {
            if self.in_setup() {
                self.place_search();
            }
            self.leave_search();
            self.go_to(tree::page_for(section));
        }
    }

    /// Bluetooth's devices changed: the Bluetooth page's list is laid out again.
    pub fn devices_changed(&mut self) {
        if self.rows().iter().any(|r| matches!(r.ctl, Ctl::Devices)) {
            if self.typing_pin() {
                // The PIN is typed straight into the list: keys come here, not to a text box
                // (unless the pairing was started from the notch, which then has them).
                unsafe {
                    if GetForegroundWindow() == self.hwnd {
                        let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(self.hwnd));
                    }
                }
            } else {
                self.bt_pin.clear();
            }
            self.fit.borrow_mut().section = None;
            self.invalidate();
        }
    }

    /// A button in the Bluetooth list was pressed.
    fn dev_press(&mut self, part: DevPart) {
        use crate::bt::{send, Cmd};
        let rep = crate::bt::report();
        if !matches!(part, DevPart::Remove(_)) {
            self.bt_remove = None;
        }
        match part {
            DevPart::Search => send(Cmd::Search(!rep.searching)),
            DevPart::Pair(k) => {
                if let (Some(f), None) = (rep.found.get(k), &rep.pairing) {
                    self.bt_pin.clear();
                    send(Cmd::Pair(f.id.clone()));
                }
            }
            DevPart::Yes => {
                let pin = match rep.prompt.as_ref().map(|p| &p.ask) {
                    Some(crate::bt::Ask::TypeHere) if self.bt_pin.is_empty() => return,
                    Some(crate::bt::Ask::TypeHere) => self.bt_pin.clone(),
                    _ => String::new(),
                };
                send(Cmd::Answer(Some(pin)));
            }
            DevPart::No => send(Cmd::Answer(None)),
            DevPart::Connect(k) => {
                if let Some(d) = rep.devices.get(k) {
                    send(Cmd::Set(d.name.clone(), !d.connected));
                }
            }
            DevPart::Remove(k) => {
                if let Some(d) = rep.devices.get(k) {
                    if self.bt_remove.as_deref() == Some(d.id.as_str()) {
                        self.bt_remove = None;
                        send(Cmd::Remove(d.id.clone()));
                    } else {
                        self.bt_remove = Some(d.id.clone());
                    }
                }
            }
        }
        self.fit.borrow_mut().section = None;
        self.invalidate();
    }

    /// A Bluetooth pairing wants a PIN typed here (keys go to it, not Back).
    pub fn typing_pin(&self) -> bool {
        self.rows().iter().any(|r| matches!(r.ctl, Ctl::Devices))
            && matches!(crate::bt::report().prompt.map(|p| p.ask), Some(crate::bt::Ask::TypeHere))
    }

    /// A key for the PIN: a letter or digit, Backspace, Enter (pair) or Escape (cancel).
    pub fn pin_key(&mut self, ch: Option<char>, vk: u32) {
        match (ch, vk) {
            (Some(c), _) if c.is_ascii_alphanumeric() && self.bt_pin.len() < 16 => self.bt_pin.push(c),
            (None, 0x08) => {
                self.bt_pin.pop();
            }
            (None, 0x0D) => self.dev_press(DevPart::Yes),
            (None, 0x1B) => self.dev_press(DevPart::No),
            _ => return,
        }
        self.invalidate();
    }

    /// Draws the Bluetooth list in `area`.
    fn paint_devices(&self, p: &Painter, f: &Fonts, i: usize, area: (f32, f32, f32, f32)) {
        use crate::bt::Ask;
        crate::bt::refresh();
        let rep = crate::bt::report();
        let (x, w) = (area.0, area.2);
        let mut y = area.1;
        let white = Color::white(0.95);
        let dim = Color::white(0.6);
        let accent = theme::accent();
        for b in dev_blocks(&rep) {
            let h = b.h();
            let lit = |part: DevPart| self.glow(Hit::Dev(i, part));
            match b {
                DevBlock::Label(t) => {
                    p.text(t, &f.label, x + 2.0, y + 10.0, w, 22.0, Align::Left, Color::white(0.9));
                }
                DevBlock::Note => {
                    let note = rep.note.as_deref().unwrap_or("");
                    p.text(note, &f.small, x + 4.0, y, w - 8.0, h, Align::Left, dim);
                }
                _ => {
                    self.card(p, x, y, w, h, 6.0, 0.0);
                    if !theme::layers() {
                        p.stroke_rrect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, 6.0, Color(0.0, 0.0, 0.0, 0.22), 1.0);
                    }
                }
            }
            let text_w = w - 18.0 - 52.0 - 2.0 * 128.0 - 16.0;
            let line2 = |p: &Painter, title: &str, sub: &str, c: Color| {
                p.text(title, &f.body, x + 56.0, y + 14.0, text_w, 20.0, Align::Left, white);
                p.text(sub, &f.small, x + 56.0, y + 35.0, text_w, 18.0, Align::Left, c);
            };
            match b {
                DevBlock::Add => {
                    crate::ui::fluent(p, f, 0xE710, x + 30.0, y + h / 2.0, 16.0, white, || {
                        p.line(x + 22.0, y + h / 2.0, x + 38.0, y + h / 2.0, white, 1.5);
                        p.line(x + 30.0, y + h / 2.0 - 8.0, x + 30.0, y + h / 2.0 + 8.0, white, 1.5);
                    });
                    let sub = if rep.searching {
                        "Looking nearby. Put the device in pairing mode, then pick it below."
                    } else {
                        "Headphones, speakers, mice, keyboards, controllers and phones."
                    };
                    line2(p, "Add a device", sub, dim);
                }
                DevBlock::Stopped => {
                    let amber = Color(1.0, 0.72, 0.28, 1.0);
                    crate::ui::fluent(p, f, 0xE7BA, x + 30.0, y + h / 2.0, 16.0, amber, || {
                        p.line(x + 30.0, y + h / 2.0 - 7.0, x + 30.0, y + h / 2.0 + 2.0, amber, 1.8);
                        p.circle(x + 30.0, y + h / 2.0 + 6.5, 1.3, amber);
                    });
                    let title = "The Bluetooth adapter has stopped working";
                    let sub = "Try restarting the PC. Cascade notices by itself when the adapter is back.";
                    p.text(title, &f.body, x + 56.0, y + 14.0, w - 72.0, 20.0, Align::Left, white);
                    p.text(sub, &f.small, x + 56.0, y + 35.0, w - 72.0, 18.0, Align::Left, dim);
                }
                DevBlock::Looking => {
                    let t = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(0.0, |d| d.as_secs_f32() % 60.0);
                    // Three dots, one lit after another: still looking.
                    for k in 0..3 {
                        let on = ((t * 2.5) as usize % 3) == k;
                        p.circle(x + 22.0 + k as f32 * 9.0, y + h / 2.0, 3.0, Color::white(if on { 0.9 } else { 0.3 }));
                    }
                    let text = if rep.found.is_empty() {
                        "Looking for devices\u{2026} Make sure yours is in pairing mode."
                    } else {
                        "Still looking\u{2026}"
                    };
                    p.text(text, &f.body, x + 56.0, y, w - 72.0, h, Align::Left, dim);
                }
                DevBlock::Found(k) => {
                    if let Some(d) = rep.found.get(k) {
                        crate::ui::device_glyph(p, f, x + 30.0, y + h / 2.0, d.kind, white);
                        p.text(&d.name, &f.body, x + 56.0, y + 10.0, text_w, 20.0, Align::Left, white);
                        p.text(d.kind.label(), &f.small, x + 56.0, y + 31.0, text_w, 18.0, Align::Left, dim);
                    }
                }
                DevBlock::Prompt => {
                    if let Some(pr) = &rep.prompt {
                        crate::ui::fluent(p, f, 0xE702, x + 30.0, y + 30.0, 16.0, accent, || {});
                        let title = format!("Pair with {}", pr.name);
                        p.text(&title, &f.body, x + 56.0, y + 14.0, w - 72.0, 20.0, Align::Left, white);
                        let body = match &pr.ask {
                            Ask::Compare(pin) => format!("Does {} show {pin}? Pair only if it does.", pr.name),
                            Ask::TypeThere(pin) => format!("Type {pin} on {}, then press Enter on it.", pr.name),
                            Ask::TypeHere => format!("Type the PIN for {} (often 0000, or shown on it).", pr.name),
                        };
                        p.text(&body, &f.small, x + 56.0, y + 36.0, w - 72.0, 18.0, Align::Left, dim);
                        if matches!(pr.ask, Ask::TypeHere) {
                            // The PIN as typed, in a box, with a caret.
                            let (bx, by, bw) = (x + 56.0, y + h - 48.0, 180.0);
                            p.rrect(bx, by, bw, 32.0, 5.0, Color::white(0.06));
                            p.rrect(bx + 1.0, by + 30.0, bw - 2.0, 2.0, 1.0, accent);
                            p.text(&self.bt_pin, &f.body, bx + 10.0, by, bw - 20.0, 32.0, Align::Left, white);
                            let tw = self.measure.as_ref().map_or(0.0, |m| m.width(&self.bt_pin, &m.body));
                            p.line(bx + 11.0 + tw, by + 8.0, bx + 11.0 + tw, by + 24.0, white, 1.0);
                        } else if let Ask::Compare(pin) | Ask::TypeThere(pin) = &pr.ask {
                            p.text(pin, &f.title, x + 56.0, y + h - 50.0, 200.0, 36.0, Align::Left, white);
                        }
                    }
                }
                DevBlock::Paired(k) => {
                    if let Some(d) = rep.devices.get(k) {
                        let c = if d.connected { accent } else { white };
                        crate::ui::device_glyph(p, f, x + 30.0, y + h / 2.0, d.kind, c);
                        let mut sub = if d.connected { "Connected".to_string() } else { "Paired".to_string() };
                        if let Some(b) = d.battery {
                            sub.push_str(&format!(" \u{b7} {b}% battery"));
                        }
                        line2(p, &d.name, &sub, if d.connected { accent } else { dim });
                    }
                }
                DevBlock::NonePaired => {
                    let text = if rep.stopped {
                        "They show again when the adapter is back."
                    } else if rep.loading {
                        "Reading your devices\u{2026}"
                    } else {
                        "Nothing is paired yet."
                    };
                    p.text(text, &f.body, x + 20.0, y, w - 40.0, h, Align::Left, dim);
                }
                _ => {}
            }
            for (part, (bx, by, bw, bh), label) in dev_buttons(b, &rep, self.bt_remove.as_deref(), x, y, w) {
                let held = self.pressed == Some(Hit::Dev(i, part));
                let primary = matches!(part, DevPart::Yes)
                    || (matches!(part, DevPart::Search) && !rep.searching)
                    || matches!(part, DevPart::Remove(k) if rep.devices.get(k).is_some_and(|d| self.bt_remove.as_deref() == Some(d.id.as_str())));
                let fill = if primary {
                    accent.alpha(if held { 0.8 } else { 0.9 + 0.1 * lit(part) })
                } else {
                    Color::white(if held { 0.035 } else { 0.06 + 0.035 * lit(part) })
                };
                p.rrect(bx, by, bw, bh, 5.0, fill);
                p.stroke_rrect(bx + 0.5, by + 0.5, bw - 1.0, bh - 1.0, 5.0, Color::white(0.08), 1.0);
                p.text(&label, &f.body, bx, by, bw, bh, Align::Center, white);
            }
            y += h + DEV_GAP;
        }
    }

    /// Shows setting `key` where it lives (page `section` if it isn't
    /// found), scrolled to and lit up for a moment.
    pub fn show_setting(&mut self, section: usize, key: &str, get: &dyn Fn(&str) -> String) {
        if in_clips(key) {
            open_in_clips(Some(key));
            return;
        }
        match tree::home_of(key).filter(|_| !key.is_empty()) {
            Some(page) => self.jump(page, key, get),
            None => {
                self.show_section(section);
                self.sync_edits(get);
            }
        }
    }

    /// Empties the search box (without going back to the page before it).
    fn leave_search(&mut self) {
        if !self.search.is_empty() {
            self.search.clear();
            unsafe {
                let _ = SetWindowTextW(self.search_edit, w!(""));
            }
        }
    }

    /// Opens page `page`, row `key` on it scrolled into view and lit up:
    /// a search result shown where it lives.
    fn jump(&mut self, page: usize, key: &str, get: &dyn Fn(&str) -> String) {
        self.leave_search();
        self.go_to(page);
        self.sync_edits(get);
        self.reveal(key, get);
        self.flash = self.rows().iter().find(|r| r.key == key).map(|r| (r.key, Instant::now()));
        self.redraw();
    }

    /// Goes into page `page` from the one open (it slides in from the
    /// right); Back comes out again to where this page was scrolled.
    fn open_page(&mut self, page: usize, get: &dyn Fn(&str) -> String) {
        self.scrolled.insert(self.section, self.scroll_to);
        self.go_to(page);
        self.page_dir = if self.motion.get() { 1.0 } else { 0.0 };
        self.sync_edits(get);
    }

    /// Back: up to the page this one is on (it slides in from the left,
    /// scrolled where it was left). True if there was somewhere to go.
    pub fn back(&mut self, get: &dyn Fn(&str) -> String) -> bool {
        if self.in_setup() || self.apply.is_some() {
            return false;
        }
        if self.sc_back(get) {
            return true;
        }
        let up = if self.section == SEARCH { None } else { tree::parent(self.section) };
        let Some(up) = up else { return false };
        let came_from = tree::get(self.section).map(|g| g.key);
        self.go_to(up);
        self.page_dir = if self.motion.get() { -1.0 } else { 0.0 };
        self.sync_edits(get);
        if let Some(y) = self.scrolled.remove(&up) {
            self.scroll_to = y.clamp(0.0, self.max_scroll());
            self.scroll = self.scroll_to;
        } else if let Some(k) = came_from {
            self.reveal(k, get);
        }
        true
    }

    /// Opens page `section`: it slides in, and the sidebar shows it.
    fn go_to(&mut self, section: usize) {
        if self.grab.take().is_some() {
            crate::keygrab::stop();
        }
        self.sc_leave(false);
        if section != self.section {
            self.page_since = Instant::now();
            // Setup's steps come in from the side they're on.
            self.page_dir = if self.in_setup() && (SETUP..SETUP + SETUP_STEPS).contains(&section) {
                if section > self.section {
                    1.0
                } else {
                    -1.0
                }
            } else {
                0.0
            };
            // A new page's rings and pills start where they are (setup's
            // step bars carry on over, stretching to the new step).
            self.fades.borrow_mut().retain(|(key, _), _| *key == "setup_dot");
            self.slides.borrow_mut().clear();
        }
        self.section = section;
        self.scroll = 0.0;
        self.scroll_to = 0.0;
        self.hovered = None;
        self.over = None;
        self.apply = None;
        // The sidebar scrolls to show the page.
        if let Some(pos) = nav_pos(section) {
            let y = nav_y(pos) - self.nav_scroll;
            let view = self.ch - 16.0;
            if y < NAV_TOP {
                self.nav_scroll -= NAV_TOP - y;
            } else if y + NAV_H > view {
                self.nav_scroll += y + NAV_H - view;
            }
            self.nav_scroll = self.nav_scroll.clamp(0.0, self.nav_max());
        }
        self.invalidate();
    }

    fn nav_max(&self) -> f32 {
        (NAV_TOP + nav_total() - self.ch).max(0.0)
    }

    /// How far in line `i` of the page is (0 the title, then its rows; 0
    /// to 1, eased): each a moment after the one above, as the page comes in.
    fn page_t(&self, i: usize) -> f32 {
        if !self.motion.get() {
            return 1.0;
        }
        let delay = i.min(STAGGER_MOST) as f32 * STAGGER_S;
        ease((self.page_since.elapsed().as_secs_f32() - delay) / PAGE_S)
    }

    /// Whether the page is still coming in.
    fn page_sliding(&self) -> bool {
        self.motion.get() && self.page_since.elapsed().as_secs_f32() < PAGE_S + STAGGER_MOST as f32 * STAGGER_S
    }

    /// How far down line `i` is while the page slides in (up from below;
    /// setup's steps come from the side instead, see `page_dx`).
    fn page_dy(&self, i: usize) -> f32 {
        if self.page_dir != 0.0 {
            return 0.0;
        }
        (1.0 - self.page_t(i)) * 22.0
    }

    /// How far across line `i` is while one of setup's steps slides in.
    fn page_dx(&self, i: usize) -> f32 {
        self.page_dir * (1.0 - self.page_t(i)) * 56.0
    }

    /// Where the sidebar's marker is going.
    fn nav_target(&self) -> f32 {
        nav_pos(self.section).map_or(self.nav_mark, nav_y)
    }

    /// How far on/off state `on` of item `k` of row `key` is drawn (0 to 1):
    /// it eases over when it changes (see `tick`), and starts where it is.
    fn fade(&self, key: &'static str, k: usize, on: bool) -> f32 {
        let to = on as u8 as f32;
        let mut fades = self.fades.borrow_mut();
        let e = fades.entry((key, k)).or_insert((to, to));
        e.1 = to;
        if !self.motion.get() {
            e.0 = to;
        }
        smooth(e.0)
    }

    /// Where row `key`'s segmented highlight is drawn, sliding to option `to`.
    fn slide(&self, key: &'static str, to: f32) -> f32 {
        let mut slides = self.slides.borrow_mut();
        let e = slides.entry(key).or_insert((to, to));
        e.1 = to;
        if !self.motion.get() {
            e.0 = to;
        }
        e.0
    }

    /// Something changed: values are read again, and the rows picked and
    /// sized again, on the next frame.
    fn stale(&self) {
        self.forget_values();
        self.ft.borrow_mut().stale();
        self.thumbs.borrow_mut().clear();
        self.fit_dirty.set(true);
    }

    /// Values (and live descriptions) are read again when next asked for.
    fn forget_values(&self) {
        self.values.borrow_mut().clear();
        self.descs.borrow_mut().clear();
        self.in_use.borrow_mut().clear();
        self.values_at.set(Instant::now());
    }

    /// `get`, remembering what it said (see `values`).
    fn cached<'a>(&'a self, get: &'a dyn Fn(&str) -> String) -> impl Fn(&str) -> String + 'a {
        move |k: &str| {
            if let Some(v) = self.values.borrow().get(k) {
                return v.clone();
            }
            let v = get(k);
            self.values.borrow_mut().insert(k.to_string(), v.clone());
            v
        }
    }

    /// Values read a while ago are read again (something outside may have
    /// changed them). Only the values: pictures and sizes stay (anything
    /// that changes them comes through `invalidate`), so this costs no
    /// hitch in the middle of scrolling.
    fn freshen(&self) {
        if self.values_at.get().elapsed().as_secs_f32() > VALUES_S {
            self.forget_values();
        }
    }

    /// A live description that takes a while to work out (Windows' own,
    /// the screens, what Cascade's using), kept as `values` are.
    fn slow_desc(&self, key: &'static str) -> Option<String> {
        if let Some(d) = self.descs.borrow().get(key) {
            return d.clone();
        }
        let d = match key {
            "screens_info" => Some(crate::mouseedge::info()),
            "resources" => Some(crate::usage::summary()),
            "start_remove_shortcut" => Some(crate::startlinks::summary()),
            k if k.starts_with("win_") => crate::winset::desc(k),
            _ => None,
        };
        self.descs.borrow_mut().insert(key, d.clone());
        d
    }

    /// Draws a picture (a look's desktop, a link's, a card's) from a bitmap
    /// of it made the first time, rather than drawing it all on every frame.
    /// `key` tells pictures apart; they're made again when anything changes.
    #[allow(clippy::too_many_arguments)]
    fn thumb(&self, p: &Painter, key: u64, x: f32, y: f32, w: f32, h: f32, draw: impl FnOnce(&Painter, f32, f32)) {
        let k = self.k;
        let (pw, ph) = ((w * k).round() as u32, (h * k).round() as u32);
        if pw == 0 || ph == 0 {
            return;
        }
        let key = hash_of((key, pw, ph, p.generation()));
        let found = self.thumbs.borrow().get(&key).cloned();
        let bmp = match found {
            Some(b) => b,
            None => {
                let Some(b) = p.snapshot(pw, ph, |q| draw(q, pw as f32 / k, ph as f32 / k)) else { return };
                let mut thumbs = self.thumbs.borrow_mut();
                if thumbs.len() >= 64 {
                    thumbs.clear();
                }
                thumbs.insert(key, b.clone());
                b
            }
        };
        p.image_px(&bmp, x, y, 1.0);
    }

    /// A card (see `card`): layered, its shadow and finish are drawn once
    /// for each size and copied after, as a picture is (four fills and a
    /// gradient edge a card, for every card on every frame of a scroll,
    /// were most of a frame's drawing). Lit by the pointer, a wash over it.
    #[allow(clippy::too_many_arguments)]
    fn card(&self, p: &Painter, x: f32, y: f32, w: f32, h: f32, r: f32, lit: f32) {
        if !theme::layers() {
            p.rrect(x, y, w, h, r, card_fill(lit));
            return;
        }
        // Room round the card for its shadow.
        const M: f32 = 6.0;
        let key = hash_of(("card", r.to_bits()));
        self.thumb(p, key, x - M, y - M, w + 2.0 * M, h + 2.0 * M, |q, _, _| {
            card(q, M, M, w, h, r, card_fill(0.0));
        });
        if lit > 0.0 {
            // The same step lighter as `card_fill(lit)`, laid over the fill.
            let c = theme::SURFACES_DARK.raised;
            let a = (0.03 * lit / (1.0 - c.0).max(0.05)).min(1.0);
            p.rrect(x, y, w, h, r, Color::white(a));
        }
    }

    /// Draws again: something's moving, nothing changed.
    fn redraw(&self) {
        self.moving.set(true);
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
            if !self.animating.replace(true) {
                SetTimer(Some(self.hwnd), ANIM_TIMER, 15, None);
            }
        }
    }

    /// How lit `h` is (0 to 1).
    fn glow(&self, h: Hit) -> f32 {
        self.glow.iter().find(|(g, _)| *g == h).map_or(0.0, |(_, a)| *a)
    }

    /// The client area changed size.
    pub fn on_size(&mut self) {
        let mut r = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut r);
        }
        let (w, h) = ((r.right - r.left) as f32 / self.k, (r.bottom - r.top) as f32 / self.k);
        if w > 0.0 && h > 0.0 && (w != self.cw || h != self.ch) {
            self.cw = w;
            self.ch = h;
            self.fit.borrow_mut().section = None;
            self.nav_scroll = self.nav_scroll.clamp(0.0, self.nav_max());
            self.invalidate();
        }
    }

    /// Whether the app's frame loop should step this window (`tick`) on
    /// each of the screen's frames: something's moving. Stepping it there,
    /// in time with the screen, rather than on a 15 ms timer (which Windows
    /// rounds to 64 a second, drifting against a 144 Hz screen) is what
    /// makes scrolling glide instead of stutter.
    pub fn wants_frame(&self) -> bool {
        self.moving.get()
    }

    /// The fallback timer: steps only when the frame loop hasn't lately
    /// (it can't while a window is dragged or resized, or for the pen page,
    /// which is watched without anything moving).
    pub fn on_timer(&mut self) {
        if self.last_tick.elapsed().as_secs_f32() >= 0.012 {
            self.tick();
        }
    }

    /// A frame of the animations; false once everything has settled (the timer stops).
    pub fn tick(&mut self) -> bool {
        self.pkg_poll();
        let dt = self.last_tick.elapsed().as_secs_f32().min(0.05);
        self.last_tick = Instant::now();
        // With animations off (here, or Windows' animation effects) everything jumps.
        let motion = self.motion.get();
        let follow = |v: &mut f32, to: f32, rate: f32| {
            *v += (to - *v) * (1.0 - (-dt * rate).exp());
            if !motion || (to - *v).abs() < 0.3 {
                *v = to;
            }
        };
        let before = self.scroll;
        let max = self.max_scroll();
        self.scroll_to = self.scroll_to.clamp(0.0, max);
        follow(&mut self.scroll, self.scroll_to, 20.0);
        let mark = self.nav_target();
        follow(&mut self.nav_mark, mark, 18.0);
        // Scrolling moves the cards under a still pointer.
        if before != self.scroll {
            self.over = self.card_at();
        }
        let hovered = self.hovered;
        let over = self.over.map(Hit::Over);
        let wanted = |g: Hit| Some(g) == hovered || Some(g) == over;
        for h in [hovered, over].into_iter().flatten() {
            if !self.glow.iter().any(|(g, _)| *g == h) {
                self.glow.push((h, 0.0));
            }
        }
        for (g, a) in &mut self.glow {
            let to = if wanted(*g) { 1.0 } else { 0.0 };
            *a = if !motion {
                to
            } else if to > *a {
                (*a + dt / 0.10).min(1.0)
            } else {
                (*a - dt / 0.18).max(0.0)
            };
        }
        self.glow.retain(|(g, a)| *a > 0.0 || wanted(*g));
        let step = |pos: &mut f32, to: f32, secs: f32| {
            *pos = if !motion {
                to
            } else if to > *pos {
                (*pos + dt / secs).min(to)
            } else {
                (*pos - dt / secs).max(to)
            };
        };
        for (pos, to) in self.knobs.borrow_mut().values_mut() {
            step(pos, *to, 0.16);
        }
        for (pos, to) in self.fades.borrow_mut().values_mut() {
            step(pos, *to, FADE_S);
        }
        for (pos, to) in self.slides.borrow_mut().values_mut() {
            *pos += (*to - *pos) * (1.0 - (-dt * 18.0).exp());
            if !motion || (*to - *pos).abs() < 0.004 {
                *pos = *to;
            }
        }
        for (pos, to) in self.wb_slides.borrow_mut().values_mut() {
            for (p, t) in pos.iter_mut().zip(to.iter()) {
                *p += (*t - *p) * (1.0 - (-dt * 16.0).exp());
                if !motion || (*t - *p).abs() < 0.3 {
                    *p = *t;
                }
            }
        }
        let sliding = self.page_sliding();
        let growing = motion && self.appear.borrow().values().any(|t| t.elapsed().as_secs_f32() < GROW_S);
        if !growing {
            // Settled: offsets come straight from the sizes again (see `offset`).
            self.appear.borrow_mut().clear();
        }
        if before != self.scroll || sliding || growing {
            self.place_edits();
        }
        // A setting shown from search stops being lit once it has faded.
        if self.flash.is_some_and(|(_, at)| at.elapsed().as_secs_f32() > FLASH_HOLD + FLASH_FADE) {
            self.flash = None;
            let _ = unsafe { InvalidateRect(Some(self.hwnd), None, false) };
        }
        if self.toast.as_ref().is_some_and(|t| t.at.elapsed().as_secs_f32() > TOAST_S) {
            self.toast = None;
            self.hovered = None;
            let _ = unsafe { InvalidateRect(Some(self.hwnd), None, false) };
        }
        // The Apply box opening, or fading away once closed.
        let apply_moving = motion && self.apply.is_some() && self.apply_since.elapsed().as_secs_f32() < APPLY_IN_S;
        if self.apply_closing.as_ref().is_some_and(|(_, at)| !motion || at.elapsed().as_secs_f32() > APPLY_OUT_S) {
            self.apply_closing = None;
            let _ = unsafe { InvalidateRect(Some(self.hwnd), None, false) };
        }
        // The Features page's panels opening and closing.
        let panels = self.ft_tick();
        // The toast fading in or out (it waits in between without redrawing).
        let toast = self.toast.as_ref().map(|t| t.at.elapsed().as_secs_f32());
        let fading = motion && toast.is_some_and(|a| !(0.25..=TOAST_S - 0.45).contains(&a));
        let busy = sliding
            || panels
            || self.pkg_moving()
            || fading
            || apply_moving
            || self.apply_closing.is_some()
            || self.playing.get()
            || self.scroll != self.scroll_to
            || self.nav_mark != mark
            || self.glow.iter().any(|(g, a)| *a < 1.0 && wanted(*g) || *a > 0.0 && !wanted(*g))
            || self.knobs.borrow().values().any(|(p, t)| p != t)
            || self.fades.borrow().values().any(|(p, t)| p != t)
            || self.slides.borrow().values().any(|(p, t)| p != t)
            || self.wb_slides.borrow().values().any(|(p, t)| p != t)
            || self.pen_drag.is_some()
            || self.flash.is_some()
            || growing;
        self.moving.set(busy);
        // With the pen's settings (or the tablet's buttons) showing, the pen
        // is followed (redrawn only as it moves).
        let watching = {
            let fit = self.fit.borrow();
            fit.section == Some(self.section)
                && fit.rows.iter().any(|r| {
                    matches!(r.ctl, Ctl::PenCurve | Ctl::PenPad) || crate::config::tablet_key_index(r.key).is_some()
                })
        };
        let mut pen_moved = false;
        if watching {
            let live = crate::tablet::live();
            if live.seq != self.pen_seq {
                self.pen_seq = live.seq;
                self.follow_pen(&live);
                self.follow_buttons(live.buttons);
                pen_moved = true;
            }
            // With the tablet's buttons showing (and Settings in front), a
            // press only picks its box: its shortcut isn't run.
            let buttons_page = self.fit.borrow().rows.iter().any(|r| crate::config::tablet_key_index(r.key).is_some());
            if buttons_page && unsafe { GetForegroundWindow() } == self.hwnd {
                crate::tablet::quiet_buttons();
            }
        }
        // With the Auto ducker's cutoff in view, the trigger app's level is followed.
        let listening = self.listen_ducker(dt);
        unsafe {
            if busy || pen_moved || listening == Some(true) {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
            if !busy && !watching && listening.is_none() && toast.is_none() {
                let _ = KillTimer(Some(self.hwnd), ANIM_TIMER);
                self.animating.set(false);
            }
        }
        busy || watching || listening.is_some() || toast.is_some()
    }

    /// Reads the trigger app's level while the Auto ducker's "Counts as sound
    /// above" slider is on screen (about 20 times a second; otherwise nothing
    /// is read). None: not watching; Some(whether the meter moved).
    fn listen_ducker(&mut self, dt: f32) -> Option<bool> {
        const EVERY: f32 = 0.05;
        const FLOOR: f32 = -90.0;
        let row = {
            let fit = self.fit.borrow();
            if fit.section != Some(self.section) {
                None
            } else {
                fit.rows.iter().position(|r| r.key == "ducker_threshold")
            }
        };
        let on_screen = row.is_some_and(|i| {
            let h = self.fit.borrow().heights.get(i).copied().unwrap_or(0.0);
            let y = self.row_y(i);
            y + h > 0.0 && y < self.view_h()
        });
        if !on_screen {
            self.duck_db = None;
            self.duck_apps_at = None;
            return None;
        }
        // The apps it listens to are read from the settings now and then (a pick closes with a reload).
        if self.duck_apps_at.is_none_or(|t| t.elapsed().as_secs_f32() > 1.0) {
            self.duck_apps = crate::ducker::parse_list(&crate::config::Config::load().get("ducker_trigger"));
            self.duck_apps_at = Some(Instant::now());
        }
        if self.duck_read.elapsed().as_secs_f32() < EVERY {
            return Some(false);
        }
        self.duck_read = Instant::now();
        let now = self.duck_meter.peak(&self.duck_apps).map(|p| if p > 0.0 { (20.0 * p.log10()).max(FLOOR) } else { FLOOR });
        let was = self.duck_db;
        // Up at once, down at about 60 dB a second.
        self.duck_db = match (was, now) {
            (_, None) => None,
            (Some(w), Some(n)) if n < w => Some((w - 60.0 * dt.max(EVERY)).max(n)),
            (_, n) => n,
        };
        Some(match (was, self.duck_db) {
            (Some(a), Some(b)) => (a - b).abs() > 0.2,
            (a, b) => a.is_some() != b.is_some(),
        })
    }

    /// The pen's latest reading: it draws on the test pad while it touches inside it.
    /// The tablet's own buttons held now: one just pressed, with its row in
    /// view, is the one set: its row is shown and lit, and its box waits for
    /// the keys (so there's no working out which number a button is).
    fn follow_buttons(&mut self, held: u16) {
        let pressed = held & !self.tablet_held;
        self.tablet_held = held;
        let in_front = unsafe { GetForegroundWindow() } == self.hwnd;
        if pressed == 0 || !in_front || self.grab.is_some() {
            return;
        }
        let rows = self.rows();
        let found = rows.iter().enumerate().find(|(_, r)| {
            crate::config::tablet_key_index(r.key).is_some_and(|b| pressed & (1 << b) != 0)
                && matches!(r.ctl, Ctl::Keys { .. })
        });
        let Some((i, r)) = found else { return };
        self.scroll_to = (self.offset(i) - 16.0).clamp(0.0, self.max_scroll());
        self.flash = Some((r.key, Instant::now()));
        self.grab = Some(KeyBox { key: r.key, held: Vec::new(), note: None });
        crate::keygrab::start(self.hwnd);
        self.invalidate();
    }

    fn follow_pen(&mut self, live: &crate::tablet::Live) {
        let rows = self.rows();
        let Some(i) = rows.iter().position(|r| matches!(r.ctl, Ctl::PenPad)) else { return };
        let (ax, ay, aw, ah) = self.ctl_rect(i, &rows[i].ctl);
        let mut pt = POINT { x: live.x, y: live.y };
        unsafe {
            let _ = ScreenToClient(self.hwnd, &mut pt);
        }
        let (lx, ly) = (pt.x as f32 / self.k - ax, pt.y as f32 / self.k - ay);
        let inside = lx >= 0.0 && ly >= 0.0 && lx < aw && ly < ah && ay + ly >= TOP - 8.0;
        if !(live.touching && inside) {
            self.pad_down = false;
            return;
        }
        let mut pad = self.pad.borrow_mut();
        if !self.pad_down || pad.is_empty() {
            // Only so much is kept: the oldest lines go first.
            if pad.len() > 400 {
                pad.remove(0);
            }
            pad.push(Vec::new());
        }
        if let Some(line) = pad.last_mut() {
            line.push((lx, ly, live.pressure));
        }
        self.pad_down = true;
    }

    pub fn create(instance: HINSTANCE) -> Result<Self> {
        unsafe {
            let style = WS_OVERLAPPEDWINDOW;
            let hwnd = CreateWindowExW(
                WS_EX_APPWINDOW,
                w!("CascadeSettings"),
                w!("Cascade Settings"),
                style,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                100,
                100,
                None,
                None,
                Some(instance),
                None,
            )?;
            let dark = BOOL(1);
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as *const _, 4);
            // Caption colour matching the content (Windows 11).
            let caption = COLORREF(0x001F1C1C);
            let _ = DwmSetWindowAttribute(hwnd, DWMWINDOWATTRIBUTE(35), &caption as *const _ as *const _, 4);
            let mut s = Self {
                hwnd,
                k: 1.0,
                section: tree::HOME,
                scroll: 0.0,
                hovered: None,
                pointer: None,
                over: None,
                tracking: false,
                drag: None,
                tile_drag: None,
                wb_drag: None,
                screen_drag: None,
                pen_drag: None,
                pad: RefCell::default(),
                pad_down: false,
                pen_seq: 0,
                tablet_held: 0,
                duck_meter: crate::ducker::Meter::default(),
                duck_db: None,
                duck_read: Instant::now(),
                duck_apps: Vec::new(),
                duck_apps_at: None,
                mica: RefCell::new(None),
                appear: RefCell::default(),
                edits: Vec::new(),
                font: HFONT::default(),
                brush: CreateSolidBrush(COLORREF(0x002B2B2B)),
                measure: Measure::new().ok(),
                fit: RefCell::default(),
                search_edit: HWND::default(),
                search: String::new(),
                before_search: tree::HOME,
                cw: DEF_W,
                ch: DEF_H,
                scroll_to: 0.0,
                nav_scroll: 0.0,
                nav_mark: nav_y(0),
                page_since: Instant::now(),
                glow: Vec::new(),
                knobs: RefCell::default(),
                last_tick: Instant::now(),
                animating: std::cell::Cell::new(false),
                moving: Cell::new(false),
                in_use: RefCell::default(),
                expanded: HashSet::new(),
                apply: None,
                toast: None,
                hover_since: Instant::now(),
                playing: std::cell::Cell::new(false),
                values: RefCell::default(),
                descs: RefCell::default(),
                values_at: Cell::new(Instant::now()),
                fit_dirty: Cell::new(true),
                backdrop_bmp: RefCell::new(None),
                thumbs: RefCell::default(),
                wall_bmp: RefCell::new(None),
                motion: Cell::new(true),
                fades: RefCell::default(),
                slides: RefCell::default(),
                wb_slides: RefCell::default(),
                wb_typing: Cell::new(None),
                wb_box: Cell::new(None),
                wb_tile: None,
                pressed: None,
                bt_pin: String::new(),
                bt_remove: None,
                ft: RefCell::default(),
                pkg: RefCell::default(),
                sc: RefCell::default(),
                page_dir: 0.0,
                apply_since: Instant::now(),
                apply_closing: None,
                flash: None,
                scrolled: HashMap::new(),
                grab: None,
            };
            s.apply_dpi(None);
            s.search_edit = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("EDIT"),
                w!(""),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(0x80), // ES_AUTOHSCROLL
                0,
                0,
                0,
                0,
                Some(hwnd),
                Some(HMENU(SEARCH_ID as *mut _)),
                Some(instance),
                None,
            )
            .unwrap_or_default();
            // EM_SETCUEBANNER: the grey hint while it is empty.
            let hint: Vec<u16> = "Search settings\0".encode_utf16().collect();
            SendMessageW(s.search_edit, 0x1501, Some(WPARAM(1)), Some(LPARAM(hint.as_ptr() as isize)));
            crate::editbox::adopt(s.search_edit);
            s.place_search();
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            Ok(s)
        }
    }

    /// Sizes the window for its DPI (centred, or at `suggested`).
    pub fn apply_dpi(&mut self, suggested: Option<RECT>) {
        unsafe {
            self.k = GetDpiForWindow(self.hwnd).max(96) as f32 / 96.0;
            match suggested {
                // Windows says where it goes on the new screen.
                Some(s) => {
                    let _ = SetWindowPos(
                        self.hwnd,
                        None,
                        s.left,
                        s.top,
                        s.right - s.left,
                        s.bottom - s.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                None => {
                    let mon = MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTOPRIMARY);
                    let mut mi =
                        MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
                    let _ = GetMonitorInfoW(mon, &mut mi);
                    let wa = mi.rcWork;
                    // As big as it's made to be, on a screen that has room for it.
                    let fit_w = ((wa.right - wa.left) as f32 * 0.92 / self.k).max(MIN_W);
                    let fit_h = ((wa.bottom - wa.top) as f32 * 0.92 / self.k).max(MIN_H);
                    let (cw, ch) = ((DEF_W.min(fit_w) * self.k) as i32, (DEF_H.min(fit_h) * self.k) as i32);
                    let mut r = RECT { left: 0, top: 0, right: cw, bottom: ch };
                    let _ = AdjustWindowRectEx(&mut r, WS_OVERLAPPEDWINDOW, false, WS_EX_APPWINDOW);
                    let (w, h) = (r.right - r.left, r.bottom - r.top);
                    let (x, y) = (wa.left + (wa.right - wa.left - w) / 2, wa.top + (wa.bottom - wa.top - h) / 2);
                    let _ = SetWindowPos(self.hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
                }
            }
            if !self.font.is_invalid() {
                let _ = DeleteObject(self.font.into());
            }
            self.font = crate::gfx::edit_font((14.0 * self.k) as i32, FW_NORMAL.0 as i32);
        }
        self.place_search();
        self.on_size();
    }

    /// Puts the search box in its place in the sidebar (and its font).
    fn place_search(&self) {
        if self.search_edit.is_invalid() {
            return;
        }
        let (x, y, w, h) = SEARCH_BOX;
        let k = self.k;
        unsafe {
            SendMessageW(self.search_edit, WM_SETFONT, Some(WPARAM(self.font.0 as usize)), Some(LPARAM(1)));
            let _ = SetWindowPos(
                self.search_edit,
                None,
                ((x + 32.0) * k) as i32,
                ((y + 6.0) * k) as i32,
                ((w - 32.0 - 12.0) * k) as i32,
                ((h - 12.0) * k) as i32,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    }

    /// The search box changed: list what matches, or (once it is emptied)
    /// go back to the section that was open.
    pub fn search_changed(&mut self, get: &dyn Fn(&str) -> String) {
        let text = edit_text(self.search_edit).trim().to_string();
        if text == self.search {
            return;
        }
        self.search = text;
        let was = self.section;
        if self.search.is_empty() {
            if self.section == SEARCH {
                self.section = self.before_search;
            }
        } else {
            if self.section != SEARCH {
                self.before_search = self.section;
                self.section = SEARCH;
            }
            search(&self.search);
        }
        self.scroll = 0.0;
        self.scroll_to = 0.0;
        // The results cascade in once, not again with every letter typed.
        if self.section != was {
            self.page_since = Instant::now();
            self.page_dir = 0.0;
        }
        self.hovered = None;
        self.sync_edits(get);
        self.invalidate();
    }

    /// Windows 11's Mica, drawn: the wallpaper of the screen the window is
    /// on, blurred away and darkened, lying still behind the window as it
    /// moves (see `moved`). The blurred picture is made on a thread of its
    /// own the first time; until then it's the plain background.
    fn backdrop(&self, p: &Painter, cw: f32, ch: f32) {
        let screen = unsafe {
            let mon = MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(mon, &mut mi);
            mi.rcMonitor
        };
        if !self.mica.borrow().as_ref().is_some_and(|m| m.0 == screen) {
            let done = MICA_DONE.lock().unwrap_or_else(|e| e.into_inner());
            if done.as_ref().is_some_and(|m| m.0 == screen) {
                *self.mica.borrow_mut() = done.clone();
            } else if !MICA_PENDING.swap(true, std::sync::atomic::Ordering::AcqRel) {
                let hwnd = self.hwnd.0 as isize;
                std::thread::spawn(move || {
                    let made = mica_picture(screen);
                    *MICA_DONE.lock().unwrap_or_else(|e| e.into_inner()) = made;
                    MICA_PENDING.store(false, std::sync::atomic::Ordering::Release);
                    unsafe {
                        let _ = InvalidateRect(Some(HWND(hwnd as *mut _)), None, false);
                    }
                });
            }
        }
        let mica = self.mica.borrow();
        let Some((_, w, h, px)) = mica.as_ref() else { return };
        let mut origin = POINT::default();
        unsafe {
            let _ = ClientToScreen(self.hwnd, &mut origin);
        }
        let k = self.k;
        // Stretching the picture over the window and tinting it is the
        // costliest part of a frame, so it's done once for where the window
        // is and how big, and the result is copied onto each frame.
        let (pw, ph) = ((cw * k).ceil() as u32, (ch * k).ceil() as u32);
        let key = hash_of((
            origin.x,
            origin.y,
            pw,
            ph,
            (screen.left, screen.top, screen.right, screen.bottom),
            theme::layers(),
            k.to_bits(),
            p.generation(),
        ));
        if let Some((_, bmp)) = self.backdrop_bmp.borrow().as_ref().filter(|(at, _)| *at == key) {
            p.image_px(bmp, 0.0, 0.0, 1.0);
            return;
        }
        let Some(src) = p.bitmap(*w, *h, px) else { return };
        let draw = |q: &Painter| {
            q.image(
                &src,
                (screen.left - origin.x) as f32 / k,
                (screen.top - origin.y) as f32 / k,
                (screen.right - screen.left) as f32 / k,
                (screen.bottom - screen.top) as f32 / k,
                1.0,
            );
            // Mica's tint: the picture's colour only just showing through.
            q.rrect(0.0, 0.0, cw, ch, 0.0, mica_tint());
        };
        match p.snapshot(pw, ph, draw) {
            Some(bmp) => {
                p.image_px(&bmp, 0.0, 0.0, 1.0);
                *self.backdrop_bmp.borrow_mut() = Some((key, bmp));
            }
            None => draw(p),
        }
    }

    /// The wallpaper as a bitmap for the pictures (made once, see `library::wall_bitmap`).
    fn wall(&self, p: &Painter) -> Option<ID2D1Bitmap> {
        if let Some((_, b)) = self.wall_bmp.borrow().as_ref().filter(|(g, _)| *g == p.generation()) {
            return Some(b.clone());
        }
        let b = library::wall_bitmap(p, self.hwnd)?;
        *self.wall_bmp.borrow_mut() = Some((p.generation(), b.clone()));
        Some(b)
    }

    /// The window moved: the backdrop stays where the wallpaper is.
    pub fn moved(&self) {
        if self.mica.borrow().is_some() {
            unsafe {
                let _ = RedrawWindow(Some(self.hwnd), None, None, RDW_INVALIDATE | RDW_ALLCHILDREN);
            }
        }
    }

    /// The page's title.
    fn title(&self) -> &'static str {
        if self.in_setup() {
            return SETUP_TITLES[self.section - SETUP];
        }
        tree::get(self.section).map_or("Search results", |g| g.title)
    }

    /// Something changed (a setting, the page): draws again with values
    /// read afresh (see `stale`); `redraw` is for movement only.
    pub fn invalidate(&self) {
        self.stale();
        self.redraw();
    }

    fn content_w(&self) -> f32 {
        let most = if self.in_setup() { 960.0 } else { MAX_CONTENT };
        (self.cw - self.side() - 64.0).clamp(300.0, most)
    }

    /// The cards' left edge (centred in a wide window).
    fn x0(&self) -> f32 {
        self.side() + ((self.cw - self.side() - self.content_w()) / 2.0).max(28.0)
    }

    fn max_scroll(&self) -> f32 {
        (TOP + self.offset(usize::MAX) + 24.0 - self.view_h()).max(0.0)
    }

    /// The current section's rows as shown: those that apply with the
    /// settings as they were when last painted.
    fn rows(&self) -> Vec<Row> {
        let fit = self.fit.borrow();
        if fit.section == Some(self.section) {
            return fit.rows.clone();
        }
        drop(fit);
        rows(self.section)
    }

    /// How far the page is scrolled, kept in range when rows above the end
    /// are left out.
    fn scroll(&self) -> f32 {
        self.scroll.min(self.max_scroll())
    }

    fn row_y(&self, i: usize) -> f32 {
        TOP + self.offset(i) - self.scroll() + self.page_dy(i + 1)
    }

    /// Height of row `i` of the current section.
    fn row_h(&self, i: usize) -> f32 {
        let fit = self.fit.borrow();
        match fit.heights.get(i) {
            Some(&h) if fit.section == Some(self.section) => h,
            _ => self.rows().get(i).map_or(ROW_H, row_h),
        }
    }

    /// How far open row `key` is (1: fully; less while it grows in).
    fn grown(&self, key: &str) -> f32 {
        if !self.motion.get() {
            return 1.0;
        }
        match self.appear.borrow().get(key) {
            Some(t) => ease(t.elapsed().as_secs_f32() / GROW_S),
            None => 1.0,
        }
    }

    /// Distance from the top of the first row to the top of row `i`.
    fn offset(&self, i: usize) -> f32 {
        let fit = self.fit.borrow();
        if fit.section == Some(self.section) {
            if !self.motion.get() || self.appear.borrow().is_empty() {
                return fit.tops.get(i).copied().unwrap_or(fit.total);
            }
            return fit.heights.iter().zip(&fit.keys).take(i).map(|(h, k)| (h + ROW_GAP) * self.grown(k)).sum();
        }
        drop(fit);
        self.rows().iter().take(i).map(|r| row_h(r) + ROW_GAP).sum()
    }

    /// Width of each segment of row `i`'s segmented buttons.
    fn seg_w(&self, i: usize) -> f32 {
        let fit = self.fit.borrow();
        match fit.segs.get(i) {
            Some(&w) if fit.section == Some(self.section) => w,
            _ => CHOICE_W,
        }
    }

    /// Room for row `i`'s title and description: up to its control (and the
    /// reset button beside it).
    fn text_w(&self, i: usize, r: &Row) -> f32 {
        let cw = self.content_w();
        match r.ctl {
            Ctl::Board(_)
            | Ctl::Gallery
            | Ctl::Arrange
            | Ctl::Accents(_)
            | Ctl::PenCurve
            | Ctl::PenPad
            | Ctl::Note
            | Ctl::Heading
            | Ctl::Tiles(_)
            | Ctl::Chips(_) => cw - 36.0,
            Ctl::Looks(_) | Ctl::Cards(_) | Ctl::Links(_) | Ctl::Preview(_) | Ctl::Pointers | Ctl::Devices | Ctl::Features | Ctl::Packages | Ctl::Scenes | Ctl::Widgets => cw,
            Ctl::More => cw - 36.0 - 120.0,
            Ctl::Open(_) => cw - OPEN_PAD - 48.0,
            _ => {
                let (rx, ..) = self.reset_rect(i, &r.ctl);
                rx - 8.0 - (self.x0() + 18.0)
            }
        }
    }

    /// A row's description as shown: live text for some rows, and for the
    /// weather location a note (with its colour and a tick or cross).
    fn desc(&self, r: &Row, get: &dyn Fn(&str) -> String, build: u32) -> (String, Color, Option<bool>) {
        // A shortcut box waiting: what to do (or why the keys weren't taken).
        if let Some(g) = self.grab.as_ref().filter(|g| g.key == r.key) {
            return match &g.note {
                Some(n) => (n.clone(), WARN, None),
                None => ("Press the keys. Esc stops; Backspace sets it to nothing.".to_string(), theme::accent(), None),
            };
        }
        let picked =
            matches!(r.ctl, Ctl::Gallery).then(|| theme::THEMES.iter().find(|t| t.key == get(r.key))).flatten();
        let desc = if let Some(t) = picked {
            t.about.to_string()
        } else if matches!(r.ctl, Ctl::Accents(_)) {
            // What's picked: one colour for Cascade and for Windows' own windows.
            match theme::parse_accent(&get(r.key)) {
                None => "Your Windows accent colour, followed when you change it.".to_string(),
                Some(c) => match theme::PALETTE.iter().find(|(p, _)| *p == c) {
                    Some((_, name)) => format!("{name}, for Cascade and for Windows' own windows."),
                    None => format!("#{c:06X}, your own colour, for Cascade and Windows (+ to pick another)."),
                },
            }
        } else if r.key == "about" && build > 0 {
            format!("{} Build {build}.", r.desc)
        } else if r.key == "screens_info"
            || r.key == "resources"
            || r.key == "start_remove_shortcut"
        {
            self.slow_desc(r.key).unwrap_or_default()
        } else if let Some(text) = r.key.starts_with("win_").then(|| self.slow_desc(r.key)).flatten() {
            text
        } else if let Some((text, warn)) = live_desc(r.key, get) {
            return (text.to_string(), if warn { WARN } else { Color::white(0.55) }, None);
        } else if let Some(i) = crate::config::tablet_key_index(r.key) {
            let held = crate::tablet::live().buttons & (1 << i) != 0;
            if held {
                return ("Pressed now".to_string(), theme::accent(), None);
            }
            String::new()
        } else if r.key == "profile_picture_clear" {
            get("profile_picture")
        } else if r.key == "update_check_now" && !crate::update::status().is_empty() {
            crate::update::status()
        } else if r.key == "update_now" && crate::update::waiting() > 0 {
            format!(
                "Build {} is downloaded and installs once the game stops recording. Update anyway restarts into it now (the recording stops; clips already saved stay).",
                crate::update::waiting()
            )
        } else if r.key == "update_now" && crate::update::available() > 0 {
            format!("Build {} is ready: it downloads, and Cascade restarts into it.", crate::update::available())
        } else if r.key == "quickshare" && get(r.key) == "true" && !crate::quickshare::status().is_empty() {
            crate::quickshare::status()
        } else if r.key == "tablet" && get(r.key) == "true" {
            crate::tablet::status()
        } else if r.key == "admin_helper" && get(r.key) == "true" {
            // Live status, so it's clear whether it's working.
            if crate::helper::running() {
                "Running.".to_string()
            } else {
                "Not running. Details in cascade.log in the data folder.".to_string()
            }
        } else {
            r.desc.to_string()
        };
        // Live feedback on the location: found (and where), or not.
        let note =
            if r.key == "weather_location" { location_note(&get(r.key), get("weather") == "true") } else { None };
        note.unwrap_or((desc, Color::white(0.55), None))
    }

    /// Picks the current section's rows that apply and sizes them to their
    /// text: segmented buttons wide enough for their labels, descriptions
    /// wrapped instead of cut off. Returns whether anything moved.
    fn refit(&self, get: &dyn Fn(&str) -> String, build: u32) -> bool {
        let mut rows = visible_rows(self.section, get);
        // A closed fold hides everything after it.
        let mut more = 0;
        if !self.expanded.contains(&self.section) {
            if let Some(f) = rows.iter().position(|r| matches!(r.ctl, Ctl::More)) {
                more = rows[f + 1..].iter().filter(|r| !matches!(r.ctl, Ctl::Heading | Ctl::Note)).count();
                rows.truncate(f + 1);
            }
        }
        let m = self.measure.as_ref();
        let segs: Vec<f32> = rows
            .iter()
            .map(|r| match (&r.ctl, m) {
                (Ctl::Choice(opts), Some(m)) => {
                    opts.iter().map(|(_, l)| (m.width(l, &m.body) + 28.0).ceil()).fold(CHOICE_W, f32::max)
                }
                _ => CHOICE_W,
            })
            .collect();
        let mut fresh_fit = Fit {
            section: Some(self.section),
            keys: rows.iter().map(|r| r.key).collect(),
            heights: rows.iter().map(row_h).collect(),
            segs,
            more,
            rows: rows.clone(),
            ..Fit::default()
        };
        fresh_fit.place();
        let before = std::mem::replace(&mut *self.fit.borrow_mut(), fresh_fit);
        // Rows new to the page as it was (not a page just opened) grow open.
        if before.section == Some(self.section) {
            let fit = self.fit.borrow();
            let fresh: Vec<&'static str> = fit.keys.iter().filter(|k| !before.keys.contains(k)).copied().collect();
            drop(fit);
            if !fresh.is_empty() {
                let now = Instant::now();
                let mut appear = self.appear.borrow_mut();
                appear.retain(|_, t| t.elapsed().as_secs_f32() < GROW_S);
                for k in fresh {
                    appear.insert(k, now);
                }
                drop(appear);
                self.redraw();
            }
        } else {
            self.appear.borrow_mut().clear();
        }
        let Some(m) = m else {
            let fit = self.fit.borrow();
            return before.section != fit.section || before.keys != fit.keys;
        };
        let heights: Vec<f32> = rows
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let base = row_h(r);
                if matches!(
                    r.ctl,
                    Ctl::Tiles(_)
                        | Ctl::Chips(_)
                        | Ctl::Looks(_)
                        | Ctl::Cards(_)
                        | Ctl::Links(_)
                        | Ctl::Preview(_) | Ctl::Pointers
                        | Ctl::Devices
                        | Ctl::Features
                        | Ctl::Packages
                        | Ctl::Scenes
                        | Ctl::Widgets
                ) {
                    return self.visual_row_h(r, get);
                }
                if let Ctl::Board(b) = r.ctl {
                    let counts: Vec<usize> = b.read(get).iter().map(Vec::len).collect();
                    let dragging = self.tile_drag.is_some_and(|d| d.moved && rows.get(d.row).is_some_and(|d| d.key == r.key));
                    let w = self.content_w() - 36.0;
                    return BOARD_HEAD + board::height(w, &counts, dragging) + 16.0;
                }
                if matches!(
                    r.ctl,
                    Ctl::Gallery
                        | Ctl::Arrange
                        | Ctl::Accents(_)
                        | Ctl::PenCurve
                        | Ctl::PenPad
                        | Ctl::Heading
                ) {
                    return base;
                }
                let (desc, _, mark) = self.desc(r, get, build);
                if desc.is_empty() {
                    return base;
                }
                let w = self.text_w(i, r) - if mark.is_some() { 15.0 } else { 0.0 };
                let lines = m.lines(&desc, &m.small, w).min(MAX_LINES);
                base + (lines - 1) as f32 * LINE_H
            })
            .collect();
        let mut fit = self.fit.borrow_mut();
        fit.heights = heights;
        fit.place();
        before.section != fit.section
            || before.keys != fit.keys
            || before.heights != fit.heights
            || before.segs != fit.segs
            || before.more != fit.more
    }

    /// Moves the text boxes onto their rows (after rows above changed height
    /// or were left out), hiding those whose rows are left out.
    fn place_edits(&self) {
        if self.edits.is_empty() {
            return;
        }
        let k = self.k;
        let pad = (6.0 * k) as i32;
        let rows = self.rows();
        for &(e, key, _) in &self.edits {
            unsafe {
                // (The Scenes page's row has two boxes.)
                let row_key = match key {
                    scenes::WORDS => scenes::ROW,
                    features::FIND => features::ROW,
                    widgetboard::TYPING => "widget_board",
                    k => k,
                };
                let Some(i) = rows.iter().position(|r| r.key == row_key) else {
                    let _ = ShowWindow(e, SW_HIDE);
                    continue;
                };
                let (x, y, w, h) = match rows[i].ctl {
                    Ctl::Features => match self.ft_find_rect(i) {
                        Some(r) => r,
                        None => {
                            let _ = ShowWindow(e, SW_HIDE);
                            continue;
                        }
                    },
                    Ctl::Packages => self.pkg_link_rect(i),
                    Ctl::Widgets => match self.wb_box.get().filter(|_| self.wb_typing.get().is_some()) {
                        Some(r) => r,
                        None => {
                            let _ = ShowWindow(e, SW_HIDE);
                            continue;
                        }
                    },
                    Ctl::Scenes => match self.sc_box(i, key) {
                        Some(r) => r,
                        None => {
                            let _ = ShowWindow(e, SW_HIDE);
                            continue;
                        }
                    },
                    _ => self.ctl_rect(i, &rows[i].ctl),
                };
                let _ = SetWindowPos(
                    e,
                    None,
                    (x * k) as i32 + pad,
                    (y * k) as i32 + pad,
                    (w * k) as i32 - pad * 2,
                    (h * k) as i32 - pad * 2,
                    SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
        }
    }

    /// Control rect (x, y, w, h) of row `i`.
    fn ctl_rect(&self, i: usize, ctl: &Ctl) -> (f32, f32, f32, f32) {
        let x1 = self.x0() + self.content_w() - 18.0;
        let y = self.row_y(i);
        let h = self.row_h(i);
        match ctl {
            Ctl::Toggle => (x1 - 40.0, y + (h - 20.0) / 2.0, 40.0, 20.0),
            Ctl::Slider { .. } => (x1 - 170.0, y + 14.0, 170.0, h - 28.0),
            Ctl::Text { .. } => (x1 - 250.0, y + (h - 30.0) / 2.0, 250.0, 30.0),
            Ctl::Keys { .. } => (x1 - 250.0, y + (h - 32.0) / 2.0, 250.0, 32.0),
            Ctl::Choice(opts) => {
                let w = opts.len() as f32 * self.seg_w(i);
                (x1 - w, y + (h - 32.0) / 2.0, w, 32.0)
            }
            Ctl::Button(_) => (x1 - 130.0, y + (h - 32.0) / 2.0, 130.0, 32.0),
            Ctl::Maker => (x1 - 104.0, y + (h - 24.0) / 2.0, 104.0, 24.0),
            Ctl::Pick => (x1 - 260.0, y + (h - 32.0) / 2.0, 260.0, 32.0),
            // The samples, under the title.
            Ctl::Gallery => (
                self.x0() + 18.0,
                y + BOARD_HEAD,
                self.content_w() - 36.0,
                gallery_rows() as f32 * (SWATCH_H + SWATCH_GAP) - SWATCH_GAP,
            ),
            // The dots, under the title.
            Ctl::Accents(_) => (
                self.x0() + 18.0,
                y + BOARD_HEAD,
                self.content_w() - 36.0,
                accent_rows() as f32 * (DOT + DOT_GAP) - DOT_GAP,
            ),
            // The lanes, under the title (as tall as `refit` made the row).
            Ctl::Board(_) => (self.x0() + 18.0, y + BOARD_HEAD, self.content_w() - 36.0, (h - BOARD_HEAD - 16.0).max(0.0)),
            // The screens, under the title.
            Ctl::Arrange => (self.x0() + 18.0, y + BOARD_HEAD, self.content_w() - 36.0, ARRANGE_H),
            Ctl::PenCurve => (self.x0() + 18.0, y + BOARD_HEAD, self.content_w() - 36.0, CURVE_H),
            Ctl::PenPad => (self.x0() + 18.0, y + BOARD_HEAD, self.content_w() - 36.0, PAD_H),
            Ctl::Note | Ctl::Heading => (x1, y, 0.0, 0.0),
            // The pictures or pills, under the title.
            Ctl::Tiles(_) | Ctl::Chips(_) => {
                (self.x0() + 18.0, y + BOARD_HEAD, self.content_w() - 36.0, (h - BOARD_HEAD - 16.0).max(0.0))
            }
            // Across the page, under the title (if it has one).
            Ctl::Looks(_) | Ctl::Cards(_) | Ctl::Links(_) | Ctl::Preview(_) | Ctl::Pointers | Ctl::Devices | Ctl::Features | Ctl::Packages | Ctl::Scenes | Ctl::Widgets => {
                let head = self.rows().get(i).map_or(0.0, bare_head);
                (self.x0(), y + head, self.content_w(), (h - head - 4.0).max(0.0))
            }
            // The chevron.
            Ctl::More => (x1 - 24.0, y + (h - 24.0) / 2.0, 24.0, 24.0),
            // The whole card.
            Ctl::Open(_) => (self.x0(), y, self.content_w(), h),
        }
    }

    /// The reset button of row `i` (x, y, size).
    fn reset_rect(&self, i: usize, ctl: &Ctl) -> (f32, f32, f32) {
        let (cx, _, _, _) = self.ctl_rect(i, ctl);
        let x = match ctl {
            Ctl::Slider { .. } => cx - 112.0,
            // Left of its On / Off.
            Ctl::Toggle => cx - 74.0,
            _ => cx - 36.0,
        };
        (x, self.row_y(i) + (self.row_h(i) - 26.0) / 2.0, 26.0)
    }

    /// Creates the text boxes for the current section.
    pub fn sync_edits(&mut self, get: &dyn Fn(&str) -> String) {
        self.sc_take_boxes();
        self.wb_typed(true);
        self.refit(get, crate::update::current());
        unsafe {
            for (h, _, _) in self.edits.drain(..) {
                let _ = DestroyWindow(h);
            }
            let instance = GetWindowLongPtrW(self.hwnd, GWLP_HINSTANCE);
            // One for every text row, shown or not, so a row coming back
            // finds its box; `place_edits` puts them on their rows.
            let mut boxes: Vec<(&'static str, bool, String)> = Vec::new();
            for r in rows(self.section) {
                match r.ctl {
                    Ctl::Text { secret } => boxes.push((r.key, secret, get(r.key))),
                    // The Features page's search box, Add your own's link box, and the
                    // Scenes page's name and words: kept out of the config (see each).
                    Ctl::Features => boxes.push((features::FIND, false, self.ft_query())),
                    Ctl::Packages => boxes.push((r.key, false, String::new())),
                    // A deck button's words, typed over its chip (hidden till then).
                    Ctl::Widgets => boxes.push((widgetboard::TYPING, false, String::new())),
                    Ctl::Scenes => {
                        boxes.push((scenes::ROW, false, self.sc_name()));
                        boxes.push((scenes::WORDS, false, String::new()));
                    }
                    _ => {}
                }
            }
            for (i, (key, secret, loaded)) in boxes.into_iter().enumerate() {
                let mut style = WS_CHILD | WS_TABSTOP | WINDOW_STYLE(0x80); // ES_AUTOHSCROLL
                if secret {
                    style |= WINDOW_STYLE(0x20); // ES_PASSWORD
                }
                let Ok(e) = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("EDIT"),
                    &windows::core::HSTRING::from(loaded.as_str()),
                    style,
                    0,
                    0,
                    0,
                    0,
                    Some(self.hwnd),
                    Some(HMENU((1000 + i) as *mut _)),
                    Some(HINSTANCE(instance as *mut _)),
                    None,
                ) else {
                    continue;
                };
                SendMessageW(e, WM_SETFONT, Some(WPARAM(self.font.0 as usize)), Some(LPARAM(1)));
                crate::editbox::adopt(e);
                if key == packages::ROW {
                    Self::pkg_adopt_edit(e);
                }
                if key == widgetboard::TYPING {
                    crate::editbox::tell_keys(e);
                }
                self.edits.push((e, key, loaded));
            }
        }
        self.place_edits();
    }

    /// Windows' settings were read again: boxes for them that haven't been
    /// touched show the new values (the hotspot's name arrives a moment after
    /// the page opens).
    pub fn refresh_edits(&mut self, get: &dyn Fn(&str) -> String) {
        let focus = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetFocus() };
        for (h, key, loaded) in &mut self.edits {
            if !key.starts_with("win_") || *h == focus {
                continue;
            }
            let (now, shown) = (get(key), edit_text(*h));
            // A value typed here that Windows now has: it's no longer a change to send.
            if shown == now {
                *loaded = now;
                continue;
            }
            if shown == *loaded && now != *loaded {
                unsafe {
                    let _ = SetWindowTextW(*h, &windows::core::HSTRING::from(now.as_str()));
                }
                *loaded = now;
            }
        }
    }

    /// The keys pressed into a shortcut box changed (`keygrab::message`):
    /// the shortcut, once they're let go of.
    pub fn grabbed(&mut self) -> Option<Change> {
        use crate::keygrab::{Grab, BACKSPACE};
        let news = crate::keygrab::take()?;
        self.invalidate();
        let g = self.grab.as_mut()?;
        match news {
            Grab::Held(keys) => {
                g.held = keys;
                g.note = None;
                None
            }
            Grab::Cancelled => {
                self.grab = None;
                None
            }
            Grab::Done(keys) => {
                let key = g.key;
                let hold = key == "annotate_key";
                let text = match hold {
                    true => crate::capture::keys::hold_text(&keys),
                    false if keys == [BACKSPACE] => Some("none".to_string()),
                    false => crate::tablet::keys_text(&keys),
                };
                match text {
                    Some(t) => {
                        self.grab = None;
                        Some(Change::Set(key, t))
                    }
                    None => {
                        g.held.clear();
                        g.note = Some(
                            if hold {
                                "That key types something. Add Ctrl, Alt or Win, or use a function key."
                            } else {
                                "A button can't press that key. Try another."
                            }
                            .to_string(),
                        );
                        crate::keygrab::start(self.hwnd);
                        None
                    }
                }
            }
        }
    }

    /// A tablet button's arrow was clicked: its mouse actions, to pick from
    /// (run once the window's handler has returned: the menu waits).
    pub fn pick_mouse_action(owner: HWND, key: &str) {
        let now = crate::config::Config::load().get(key).trim().to_ascii_lowercase();
        let names: Vec<String> = MOUSE_ACTIONS.iter().map(|(_, n)| n.to_string()).collect();
        let current = MOUSE_ACTIONS.iter().position(|(v, _)| *v == now);
        if let Some(i) = crate::winset::pick(owner, &names, current) {
            crate::config::Config::set(key, MOUSE_ACTIONS[i].0);
            crate::msg::post(crate::msg::RELOAD, 0, 0);
        }
    }

    /// A text box lost focus: returns its new value.
    pub fn commit_edit(&self, edit: HWND) -> Option<Change> {
        let (_, key, loaded) = self.edits.iter().find(|(h, key, _)| *h == edit && *key != packages::ROW)?;
        if *key == features::FIND {
            self.ft_left();
            return None;
        }
        if *key == widgetboard::TYPING {
            self.wb_typed(true);
            return None;
        }
        if self.sc_commit(key) {
            return None;
        }
        let text = edit_text(edit).trim().to_string();
        if text == loaded.trim() {
            return None;
        }
        Some(Change::Set(key, text))
    }

    /// Enter (`keep`) or Esc was pressed in a text box that asked to hear them.
    pub fn box_done(&self, edit: HWND, keep: bool) {
        if self.edits.iter().any(|(h, key, _)| *h == edit && *key == widgetboard::TYPING) {
            self.wb_typed(keep);
            unsafe {
                let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(self.hwnd));
            }
        }
    }

    /// All text boxes' values (when the window closes).
    pub fn commit_all(&self) -> Vec<Change> {
        self.sc_leave(false);
        self.edits.iter().filter_map(|(h, _, _)| self.commit_edit(*h)).collect()
    }

    /// The lanes' boxes of the board on row `i`, holding `lanes`.
    fn board_lanes(&self, i: usize, b: Board, lanes: &[Vec<&'static str>]) -> Vec<board::Rect> {
        let moving = self.tile_drag.is_some_and(|d| d.row == i && d.moved);
        self.board_lanes_as(i, b, lanes, moving)
    }

    /// The same, with room for a tile in each lane (`dragging`) or not.
    fn board_lanes_as(&self, i: usize, b: Board, lanes: &[Vec<&'static str>], dragging: bool) -> Vec<board::Rect> {
        let (x, y, w, _) = self.ctl_rect(i, &Ctl::Board(b));
        let counts: Vec<usize> = lanes.iter().map(Vec::len).collect();
        board::lanes((x, y, w), &counts, dragging)
    }

    fn hit(&self, x: i32, y: i32, get: &dyn Fn(&str) -> String) -> Option<Hit> {
        let (lx, ly) = (x as f32 / self.k, y as f32 / self.k);
        // The Apply box takes every click while it's open.
        if self.apply.is_some() {
            return Some(self.apply_hit(lx, ly));
        }
        if let Some((ux, uy, uw, uh)) = self.undo_rect() {
            if lx >= ux && lx < ux + uw && ly >= uy && ly < uy + uh {
                return Some(Hit::Undo);
            }
        }
        if self.in_setup() && ly >= self.view_h() {
            return self.setup_hit(lx, ly);
        }
        if lx < self.side() {
            if ly < NAV_TOP {
                return None;
            }
            let y = ly + self.nav_scroll;
            return (0..NAV.len()).find(|&p| y >= nav_y(p) && y < nav_y(p) + NAV_H).and_then(|p| match NAV[p] {
                Nav::Page(i) => Some(Hit::Nav(i)),
                Nav::Group(_) => None,
            });
        }
        if let Some(h) = self.title_hit(lx, ly) {
            return Some(h);
        }
        for (i, r) in self.rows().iter().enumerate() {
            let (rx, ry, rs) = self.reset_rect(i, &r.ctl);
            if lx >= rx && lx < rx + rs && ly >= ry && ly < ry + rs && changed(r, &get(r.key)).is_some() {
                return Some(Hit::Reset(i));
            }
        }
        for (i, r) in self.rows().iter().enumerate() {
            if matches!(
                r.ctl,
                Ctl::Tiles(_)
                    | Ctl::Chips(_)
                    | Ctl::Looks(_)
                    | Ctl::Cards(_)
                    | Ctl::Links(_)
                    | Ctl::Devices
                    | Ctl::Features
                    | Ctl::Packages
                    | Ctl::Scenes
                    | Ctl::Widgets
            ) {
                if ly < TOP - 8.0 {
                    continue;
                }
                if let Some(h) = self.visual_hit(i, r, lx, ly, get) {
                    return Some(h);
                }
                continue;
            }
            // The whole fold is its button.
            if let Ctl::More = r.ctl {
                let (y, h) = (self.row_y(i), self.row_h(i));
                let x0 = self.x0();
                if lx >= x0 && lx < x0 + self.content_w() && ly >= y && ly < y + h && ly >= TOP - 8.0 {
                    return Some(Hit::Row(i));
                }
                continue;
            }
            if let Ctl::Gallery = r.ctl {
                let area = self.ctl_rect(i, &r.ctl);
                for k in 0..theme::THEMES.len() {
                    let (sx, sy, sw) = swatch_rect(area, k);
                    if lx >= sx && lx < sx + sw && ly >= sy && ly < sy + SWATCH_H && ly >= TOP - 8.0 {
                        return Some(Hit::Swatch(i, k));
                    }
                }
                continue;
            }
            if let Ctl::Arrange = r.ctl {
                let rects: Vec<RECT> = crate::winset::display::arrangement().0.into_iter().map(|(_, r)| r).collect();
                let (_, boxes) = screen_boxes(self.ctl_rect(i, &r.ctl), &rects);
                for (j, (bx, by, bw, bh)) in boxes.into_iter().enumerate() {
                    if lx >= bx && lx < bx + bw && ly >= by && ly < by + bh && ly >= TOP - 8.0 {
                        return Some(Hit::Screen(i, j));
                    }
                }
                continue;
            }
            if let Ctl::Accents(_) = r.ctl {
                let area = self.ctl_rect(i, &r.ctl);
                for k in 0..=CUSTOM_DOT {
                    let (dx, dy) = dot_at(area, k);
                    let d = DOT / 2.0 + 3.0;
                    if (lx - dx).abs() < d && (ly - dy).abs() < d && ly >= TOP - 8.0 {
                        return Some(Hit::Accent(i, k));
                    }
                }
                continue;
            }
            if let Ctl::Board(b) = r.ctl {
                let lanes = b.read(get);
                for (j, rect) in self.board_lanes(i, b, &lanes).into_iter().enumerate() {
                    for k in 0..lanes[j].len() {
                        let (tx, ty) = board::tile_at(rect, k);
                        if lx >= tx && lx < tx + board::TILE_W && ly >= ty && ly < ty + board::TILE_H && ly >= TOP - 8.0 {
                            return Some(Hit::Tile(i, j, k));
                        }
                    }
                }
                continue;
            }
            let (cx, cy, cw, ch) = self.ctl_rect(i, &r.ctl);
            let (cx, cw) = if matches!(r.ctl, Ctl::Slider { .. }) { (cx - 8.0, cw + 16.0) } else { (cx, cw) };
            if lx >= cx && lx < cx + cw && ly >= cy && ly < cy + ch && ly >= TOP - 8.0 {
                return Some(Hit::Row(i));
            }
        }
        // Search results: a heading opens its page, and the rest of a
        // setting's card shows the setting where it lives.
        if self.section == SEARCH && ly >= TOP - 8.0 {
            let x0 = self.x0();
            if lx >= x0 && lx < x0 + self.content_w() {
                for (i, r) in self.rows().iter().enumerate() {
                    let (y, h) = (self.row_y(i), self.row_h(i));
                    if ly < y || ly >= y + h {
                        continue;
                    }
                    return match r.ctl {
                        Ctl::Heading if tree::by_key(r.key).is_some() => Some(Hit::Row(i)),
                        Ctl::Heading => None,
                        _ => Some(Hit::Jump(i)),
                    };
                }
            }
        }
        None
    }

    fn slider_value(&self, i: usize, x: i32) -> Option<f32> {
        let rs = self.rows();
        let Ctl::Slider { min, max, step, .. } = rs.get(i)?.ctl else { return None };
        let (cx, _, cw, _) = self.ctl_rect(i, &rs[i].ctl);
        let t = ((x as f32 / self.k - cx) / cw).clamp(0.0, 1.0);
        let v = min + (max - min) * t;
        Some(((v - min) / step).round() * step + min)
    }

    pub fn on_move(&mut self, x: i32, y: i32, get: &dyn Fn(&str) -> String) {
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
        if self.wb_drag.is_some() {
            self.wb_move(x, y);
            return;
        }
        if let Some(d) = &mut self.tile_drag {
            let at = (x as f32 / self.k, y as f32 / self.k);
            d.at = at;
            if !d.moved && (at.0 - d.start.0).hypot(at.1 - d.start.1) > 4.0 {
                // Picked up: each lane it could go to makes room for it.
                d.moved = true;
                self.fit_dirty.set(true);
            }
            self.redraw();
            return;
        }
        if let Some(d) = &mut self.screen_drag {
            let at = (x as f32 / self.k, y as f32 / self.k);
            d.at = at;
            if (at.0 - d.start.0).hypot(at.1 - d.start.1) > 4.0 {
                d.moved = true;
            }
            self.redraw();
            return;
        }
        if let Some((i, which, curve)) = self.pen_drag {
            let rows = self.rows();
            let Some(r) = rows.get(i) else { return };
            let (gx, gy, gw, gh) = curve_plot(self.ctl_rect(i, &r.ctl));
            let (lx, ly) = (x as f32 / self.k, y as f32 / self.k);
            let moved = curve.moved(which, (lx - gx) / gw, (gy + gh - ly) / gh);
            self.pen_drag = Some((i, which, moved));
            self.redraw();
            return;
        }
        if let Some((i, _)) = self.drag {
            if let Some(v) = self.slider_value(i, x) {
                self.drag = Some((i, v));
                self.redraw();
            }
            return;
        }
        self.pointer = Some((x as f32 / self.k, y as f32 / self.k));
        let over = self.card_at();
        if over != self.over {
            self.over = over;
            self.redraw();
        }
        // Pointing reads what drawing read (see `values`), not Windows afresh on every move.
        self.freshen();
        let h = {
            let get = self.cached(get);
            self.hit(x, y, &get)
        };
        if h != self.hovered {
            self.hovered = h;
            self.hover_since = Instant::now();
            self.redraw();
        }
    }

    /// The row whose card the pointer is on, for the rows that are one
    /// setting and its control.
    fn card_at(&self) -> Option<usize> {
        let (lx, ly) = self.pointer?;
        let x0 = self.x0();
        let off_page = lx < x0 || lx >= x0 + self.content_w() || ly < TOP - 8.0;
        if off_page || self.apply.is_some() || self.in_setup() && ly >= self.view_h() {
            return None;
        }
        let rows = self.rows();
        let i = (0..rows.len()).find(|&i| ly >= self.row_y(i) && ly < self.row_y(i) + self.row_h(i))?;
        let one = matches!(
            rows[i].ctl,
            Ctl::Toggle
                | Ctl::Slider { .. }
                | Ctl::Text { .. }
                | Ctl::Choice(_)
                | Ctl::Button(_)
                | Ctl::Pick
                | Ctl::More
                | Ctl::Open(_)
        );
        one.then_some(i)
    }

    pub fn on_leave(&mut self) {
        self.tracking = false;
        self.pointer = None;
        self.over = None;
        self.hovered = None;
        self.pressed = None;
        self.redraw();
    }

    pub fn on_down(&mut self, x: i32, y: i32, get: &dyn Fn(&str) -> String) -> Option<Change> {
        // A shortcut box waiting for keys stops at any click (a second click on it too).
        let waited = self.grab.take().map(|g| g.key);
        if waited.is_some() {
            crate::keygrab::stop();
            self.invalidate();
        }
        let hit = self.hit(x, y, get)?;
        self.pressed = Some(hit);
        match hit {
            Hit::Over(_) => None,
            Hit::Pick(..)
            | Hit::LookDel(..)
            | Hit::Card(..)
            | Hit::Ft(..)
            | Hit::ApplyPart(_)
            | Hit::ApplyOk
            | Hit::ApplyCancel
            | Hit::Undo
            | Hit::SetupBack
            | Hit::SetupSkip
            | Hit::SetupNext
            | Hit::Dev(..)
            | Hit::Pkg(..)
            | Hit::Scene(..) => self.visual_down(hit, get),
            Hit::ApplyBox => None,
            Hit::Wb(i, part) => self.wb_down(i, part, x, y, get),
            Hit::Reset(i) => {
                let r = self.rows().into_iter().nth(i)?;
                let d = changed(&r, &get(r.key))?;
                self.hovered = None;
                if matches!(r.ctl, Ctl::Text { .. }) {
                    // Show the default in the text box straight away.
                    let shown = d.clone();
                    if let Some((h, _, loaded)) = self.edits.iter_mut().find(|(_, key, _)| *key == r.key) {
                        unsafe {
                            let _ = SetWindowTextW(*h, &windows::core::HSTRING::from(shown.as_str()));
                        }
                        *loaded = shown;
                    }
                }
                self.invalidate();
                Some(Change::Set(r.key, d))
            }
            Hit::Swatch(i, k) => {
                let r = self.rows().into_iter().nth(i)?;
                let value = theme::THEMES.get(k)?.key;
                self.invalidate();
                (get(r.key) != value).then(|| Change::Set(r.key, value.to_string()))
            }
            Hit::Screen(i, j) => {
                let at = (x as f32 / self.k, y as f32 / self.k);
                self.screen_drag = Some(ScreenDrag { row: i, screen: j, start: at, at, moved: false });
                unsafe {
                    SetCapture(self.hwnd);
                }
                self.invalidate();
                None
            }
            Hit::Accent(_, CUSTOM_DOT) => {
                self.invalidate();
                Some(Change::Action("accent_custom"))
            }
            Hit::Accent(i, k) => {
                let r = self.rows().into_iter().nth(i)?;
                let value = accent_value(k)?;
                self.invalidate();
                (get(r.key) != value).then_some(Change::Set(r.key, value))
            }
            Hit::Tile(i, j, k) => {
                let r = self.rows().into_iter().nth(i)?;
                let Ctl::Board(b) = r.ctl else { return None };
                let lanes = b.read(get);
                let item = *lanes.get(j)?.get(k)?;
                let (tx, ty) = board::tile_at(*self.board_lanes(i, b, &lanes).get(j)?, k);
                let at = (x as f32 / self.k, y as f32 / self.k);
                self.tile_drag =
                    Some(TileDrag { row: i, item, lane: j, start: at, at, grab: (at.0 - tx, at.1 - ty), moved: false });
                unsafe {
                    SetCapture(self.hwnd);
                }
                self.invalidate();
                None
            }
            Hit::Back => {
                self.back(get);
                None
            }
            Hit::Crumb(p) => {
                // Up to one of the pages over this one, where it was scrolled.
                let y = self.scrolled.remove(&p);
                self.go_to(p);
                self.page_dir = if self.motion.get() { -1.0 } else { 0.0 };
                self.sync_edits(get);
                if let Some(y) = y {
                    self.scroll_to = y.clamp(0.0, self.max_scroll());
                    self.scroll = self.scroll_to;
                }
                None
            }
            Hit::Jump(i) => {
                let r = self.rows().into_iter().nth(i)?;
                if in_clips(r.key) {
                    open_in_clips(Some(r.key));
                    return None;
                }
                let page = FOUND.with(|f| f.borrow().from.iter().find(|(k, _)| *k == r.key).map(|&(_, s)| s))?;
                self.jump(page, r.key, get);
                None
            }
            Hit::Nav(i) => {
                if i != self.section || !self.search.is_empty() {
                    // Picking a section leaves the search.
                    if !self.search.is_empty() {
                        self.search.clear();
                        unsafe {
                            let _ = SetWindowTextW(self.search_edit, w!(""));
                        }
                    }
                    self.go_to(i);
                    self.sync_edits(get);
                }
                None
            }
            Hit::Row(i) => {
                let r = self.rows().into_iter().nth(i)?;
                match r.ctl {
                    Ctl::Toggle => {
                        let on = get(r.key) == "true";
                        self.invalidate();
                        Some(Change::Set(r.key, (!on).to_string()))
                    }
                    Ctl::Slider { .. } => {
                        self.drag = Some((i, self.slider_value(i, x)?));
                        unsafe {
                            SetCapture(self.hwnd);
                        }
                        self.invalidate();
                        None
                    }
                    Ctl::Choice(opts) => {
                        let (cx, ..) = self.ctl_rect(i, &r.ctl);
                        let j = ((x as f32 / self.k - cx) / self.seg_w(i)).floor().clamp(0.0, opts.len() as f32 - 1.0);
                        let value = opts[j as usize].0;
                        (get(r.key) != value).then(|| Change::Set(r.key, value.to_string()))
                    }
                    Ctl::Button(_) => match self.own_button(r.key, get) {
                        Some(done) => done,
                        None => Some(Change::Action(r.key)),
                    },
                    Ctl::Maker => Some(Change::Action("maker")),
                    Ctl::More => {
                        self.fold(get);
                        None
                    }
                    Ctl::Open(page) => {
                        // A search result that's a page opens it as if from where it is.
                        if self.section == SEARCH {
                            self.leave_search();
                            self.go_to(page);
                            self.sync_edits(get);
                            // One of Cascade's packages: its row among the features.
                            if let Some(id) = r.key.strip_prefix(packages::KEY) {
                                self.ft_light(id, get);
                            }
                        } else {
                            self.open_page(page, get);
                        }
                        None
                    }
                    // A search result's heading: the page its settings are on.
                    Ctl::Heading => {
                        let page = tree::by_key(r.key)?;
                        self.leave_search();
                        self.go_to(page);
                        self.sync_edits(get);
                        None
                    }
                    Ctl::PenCurve => {
                        let (gx, gy, gw, gh) = curve_plot(self.ctl_rect(i, &r.ctl));
                        let (lx, ly) = (x as f32 / self.k, y as f32 / self.k);
                        let curve = PenCurve::read(get);
                        // The nearest point, if the press is near one.
                        let (which, d) = curve
                            .points()
                            .iter()
                            .enumerate()
                            .map(|(j, &(u, v))| (j as u8, (gx + u * gw - lx).hypot(gy + gh - v * gh - ly)))
                            .fold((0u8, f32::MAX), |a, b| if b.1 < a.1 { b } else { a });
                        if d > 26.0 {
                            return None;
                        }
                        self.pen_drag = Some((i, which, curve));
                        unsafe {
                            SetCapture(self.hwnd);
                        }
                        self.invalidate();
                        None
                    }
                    Ctl::PenPad => {
                        let (bx, by, bw, bh) = pad_clear(self.ctl_rect(i, &r.ctl));
                        let (lx, ly) = (x as f32 / self.k, y as f32 / self.k);
                        if lx >= bx && lx < bx + bw && ly >= by && ly < by + bh {
                            self.pad.borrow_mut().clear();
                            self.invalidate();
                        }
                        None
                    }
                    Ctl::Keys { mouse } => {
                        let (cx, cy, cw, ch) = self.ctl_rect(i, &r.ctl);
                        if mouse && x as f32 / self.k >= cx + cw - KEYS_MENU_W {
                            // The arrow: the mouse actions drop down from the box.
                            let k = self.k;
                            let mut a = POINT { x: (cx * k) as i32, y: (cy * k) as i32 };
                            let mut b = POINT { x: ((cx + cw) * k) as i32, y: ((cy + ch) * k) as i32 };
                            unsafe {
                                let _ = ClientToScreen(self.hwnd, &mut a);
                                let _ = ClientToScreen(self.hwnd, &mut b);
                            }
                            crate::menu::set_anchor(RECT { left: a.x, top: a.y, right: b.x, bottom: b.y });
                            return Some(Change::Action(r.key));
                        }
                        if waited != Some(r.key) {
                            self.grab = Some(KeyBox { key: r.key, held: Vec::new(), note: None });
                            crate::keygrab::start(self.hwnd);
                        }
                        self.invalidate();
                        None
                    }
                    // The list drops down from the control.
                    Ctl::Pick => {
                        let (cx, cy, cw, ch) = self.ctl_rect(i, &r.ctl);
                        let k = self.k;
                        let mut a = POINT { x: (cx * k) as i32, y: (cy * k) as i32 };
                        let mut b = POINT { x: ((cx + cw) * k) as i32, y: ((cy + ch) * k) as i32 };
                        unsafe {
                            let _ = ClientToScreen(self.hwnd, &mut a);
                            let _ = ClientToScreen(self.hwnd, &mut b);
                        }
                        crate::menu::set_anchor(RECT { left: a.x, top: a.y, right: b.x, bottom: b.y });
                        Some(Change::Action(r.key))
                    }
                    _ => None,
                }
            }
        }
    }

    pub fn on_up(&mut self, x: i32, y: i32, get: &dyn Fn(&str) -> String) -> Option<Change> {
        if self.pressed.take().is_some() {
            self.redraw();
        }
        if let Some((_, _, curve)) = self.pen_drag.take() {
            unsafe {
                let _ = ReleaseCapture();
            }
            self.invalidate();
            return (curve != PenCurve::read(get)).then(|| curve.change());
        }
        if let Some(d) = self.screen_drag.take() {
            unsafe {
                let _ = ReleaseCapture();
            }
            self.invalidate();
            if !d.moved {
                // A click: the settings below are for that screen now.
                crate::winset::display::select(d.screen);
                return None;
            }
            let r = self.rows().into_iter().nth(d.row)?;
            let rects: Vec<RECT> = crate::winset::display::arrangement().0.into_iter().map(|(_, r)| r).collect();
            let (px, _) = screen_boxes(self.ctl_rect(d.row, &r.ctl), &rects);
            let me = rects.get(d.screen)?;
            let (nx, ny) = (x as f32 / self.k - d.start.0, y as f32 / self.k - d.start.1);
            let (left, top) = (me.left + (nx * px) as i32, me.top + (ny * px) as i32);
            let screen = d.screen;
            // Moving the screens tells every window (Cascade's too) as it
            // happens, so it's done away from this window's handler.
            std::thread::spawn(move || crate::winset::display::move_screen(screen, left, top));
            return None;
        }
        if let Some(d) = self.wb_drag.take() {
            return self.wb_up(d, get);
        }
        if let Some(d) = self.tile_drag.take() {
            unsafe {
                let _ = ReleaseCapture();
            }
            self.invalidate();
            let r = self.rows().into_iter().nth(d.row)?;
            let Ctl::Board(b) = r.ctl else { return None };
            let mut lanes = b.read(get);
            // Where the lanes were while it was carried (with room for it).
            let rects = self.board_lanes_as(d.row, b, &lanes, d.moved);
            for lane in &mut lanes {
                lane.retain(|&n| n != d.item);
            }
            let hidden = lanes.len() - 1;
            let (j, k) = if d.moved {
                board::drop_slot(&rects, &lanes, x as f32 / self.k, y as f32 / self.k)
            } else if d.lane == hidden {
                // A click shows a hidden one, at the end of the last lane...
                (hidden - 1, lanes[hidden - 1].len())
            } else {
                // ...and hides a shown one.
                (hidden, lanes[hidden].len())
            };
            let lane = &mut lanes[j];
            lane.insert(k.min(lane.len()), d.item);
            // The lanes change size: the rows under the board move.
            self.fit_dirty.set(true);
            return Some(Change::Many(b.changes(&lanes)));
        }
        let (i, v) = self.drag.take()?;
        unsafe {
            let _ = ReleaseCapture();
        }
        self.invalidate();
        let r = self.rows().into_iter().nth(i)?;
        Some(Change::Set(r.key, format!("{v}")))
    }

    /// The wheel: scrolls the sidebar or the page, whichever the pointer is over (easing there).
    pub fn on_wheel(&mut self, delta: i16, _get: &dyn Fn(&str) -> String) {
        let mut p = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut p);
            let _ = ScreenToClient(self.hwnd, &mut p);
        }
        if self.apply.is_some() {
            return;
        }
        let step = delta as f32 / 120.0 * 100.0;
        if (p.x as f32 / self.k) < self.side() {
            self.nav_scroll = (self.nav_scroll - step * 0.6).clamp(0.0, self.nav_max());
        } else {
            self.scroll_to = (self.scroll_to - step).clamp(0.0, self.max_scroll());
        }
        self.redraw();
    }

    pub fn paint(&self, gfx: &mut Gfx, get: &dyn Fn(&str) -> String, build: u32) -> Result<()> {
        let mut ps = PAINTSTRUCT::default();
        let hdc = unsafe { BeginPaint(self.hwnd, &mut ps) };
        let (pw, ph) = ((self.cw * self.k).ceil() as i32, (self.ch * self.k).ceil() as i32);
        // Values are read once and kept (see `values`); the rows are picked
        // and sized again only when something changed, not on every frame.
        self.freshen();
        let cached = self.cached(get);
        let get: &dyn Fn(&str) -> String = &cached;
        self.motion.set(get("animations") != "false" && windows_animates());
        if (self.fit_dirty.replace(false) || self.fit.borrow().section != Some(self.section)) && self.refit(get, build)
        {
            self.place_edits();
        }
        let (cwin, chin) = (self.cw, self.ch);
        let r = (|| {
            theme::set_layers(get("app_layers") == "true");
            gfx.begin_dc(hdc, pw, ph, self.k, bg())?;
            {
                let p = gfx.painter();
                let f = &gfx.fonts;
                // The backdrop: the wallpaper, blurred and darkened, as
                // Windows 11's Settings sits on Mica.
                self.backdrop(&p, cwin, chin);
                // Layered: the page is a layer a step forward of the sidebar.
                if theme::layers() && !self.in_setup() {
                    theme::settings_style().content(&p, SIDEBAR, 0.0, cwin - SIDEBAR, chin);
                }
                if !self.in_setup() {
                    // Sidebar: the search box, then each page with its icon.
                    let (bx, by, bw, bh) = SEARCH_BOX;
                    p.rrect(bx, by, bw, bh, 5.0, BOX_BG);
                    p.stroke_rrect(bx + 0.5, by + 0.5, bw - 1.0, bh - 1.0, 5.0, Color::white(0.06), 1.0);
                    p.rrect(bx + 1.0, by + bh - 1.0, bw - 2.0, 1.0, 0.5, Color::white(0.16));
                    p.stroke_circle(bx + 17.0, by + 15.0, 5.0, Color::white(0.55), 1.5);
                    p.line(bx + 20.5, by + 18.5, bx + 24.0, by + 22.0, Color::white(0.55), 1.5);
                    p.clip(0.0, NAV_TOP, SIDEBAR, chin - NAV_TOP);
                    let ns = self.nav_scroll;
                    for (pos, &n) in NAV.iter().enumerate() {
                        let y = nav_y(pos) - ns;
                        if y + NAV_H < NAV_TOP || y > chin {
                            continue;
                        }
                        let i = match n {
                            Nav::Page(i) => i,
                            Nav::Group(name) => {
                                p.text(
                                    name,
                                    &f.small,
                                    26.0,
                                    y + 12.0,
                                    SIDEBAR - 52.0,
                                    NAV_H - 12.0,
                                    Align::Left,
                                    Color::white(0.45),
                                );
                                continue;
                            }
                        };
                        let active = nav_pos(self.section) == Some(pos);
                        let lit = self.glow(Hit::Nav(i));
                        let a = if active { 0.06 + 0.02 * lit } else { 0.04 * lit };
                        if a > 0.0 {
                            p.rrect(12.0, y + 2.0, SIDEBAR - 24.0, NAV_H - 4.0, 5.0, Color::white(a));
                        }
                        let c = Color::white(if active { 0.96 } else { 0.80 + 0.12 * lit });
                        page_icon(&p, f, i, 34.0, y + NAV_H / 2.0, c);
                        let name = tree::get(i).map_or("", |g| g.title);
                        p.text(name, &f.body, 56.0, y, SIDEBAR - 68.0, NAV_H, Align::Left, c);
                    }
                    // The marker beside the open page, gliding to it.
                    if nav_pos(self.section).is_some() {
                        // It stretches as it travels, as Windows 11's does.
                        let my = self.nav_mark - ns + NAV_H / 2.0;
                        let mh = 16.0 + ((self.nav_target() - self.nav_mark).abs() * 0.4).min(20.0);
                        p.rrect(12.0, my - mh / 2.0, 3.0, mh, 1.5, theme::accent());
                    }
                    p.unclip();
                    let foot = nav_y(NAV.len()) - ns + 8.0;
                    if build > 0 && foot < chin - 30.0 {
                        p.text(
                            &format!("Build {build}"),
                            &f.small,
                            26.0,
                            foot,
                            160.0,
                            20.0,
                            Align::Left,
                            Color::white(0.35),
                        );
                    }
                }

                // Content: the title, then the cards.
                let side = self.side();
                let wall = self.wall(&p);
                let wall = wall.as_ref();
                p.clip(side, 0.0, cwin - side, self.view_h());
                self.paint_title(&p, f);
                for (i, r) in self.rows().iter().enumerate() {
                    let y = self.row_y(i);
                    let h = self.row_h(i);
                    if y + h < 0.0 || y > chin {
                        continue;
                    }
                    // A row growing open (brought in by another setting) shows
                    // only as much of itself as has opened.
                    let grow = self.grown(r.key);
                    if grow < 1.0 {
                        p.clip(side, y, cwin - side, (h + ROW_GAP) * grow);
                    }
                    // The page cascading in: each row fades and slides a moment after the one above.
                    let t = self.page_t(i + 1);
                    let dx = self.page_dx(i + 1);
                    if dx != 0.0 {
                        p.translate(dx, 0.0);
                    }
                    p.faded((t * 1.4).min(1.0), side, y - 6.0, cwin - side, h + 12.0, || {
                        self.paint_row(&p, f, i, r, y, h, get, wall, build)
                    });
                    if dx != 0.0 {
                        p.translate(0.0, 0.0);
                    }
                    if grow < 1.0 {
                        p.unclip();
                    }
                }
                p.unclip();
                if self.in_setup() {
                    self.paint_setup(&p, f);
                }
                self.paint_over(&p, f, get, wall);
                self.playing.set(self.playing(get));
            }
            gfx.end()
        })();
        unsafe {
            let _ = EndPaint(self.hwnd, &ps);
        }
        r
    }

    /// Draws row `i` (at `y`, `h` high): its card, title and description, and its control.
    #[allow(clippy::too_many_arguments)]
    fn paint_row(
        &self,
        p: &Painter,
        f: &Fonts,
        i: usize,
        r: &Row,
        y: f32,
        h: f32,
        get: &dyn Fn(&str) -> String,
        wall: Option<&ID2D1Bitmap>,
        build: u32,
    ) {
        let x0 = self.x0();
        let cw = self.content_w();
        if bare(&r.ctl) {
            self.paint_bare(p, f, i, r, get, wall);
            return;
        }
        if matches!(r.ctl, Ctl::Heading) {
            // In search results each heading says where its settings are, and opens that page.
            if self.section == SEARCH && tree::by_key(r.key).is_some() {
                let lit = self.glow(Hit::Row(i));
                let c = mix(Color::white(0.92), theme::accent(), 0.6 * lit);
                p.text(r.title, &f.title, x0 + 2.0, y + 16.0, cw - 120.0, 24.0, Align::Left, c);
                let hint = Color::white(0.5 + 0.35 * lit);
                p.text("Open page", &f.small, x0 + cw - 130.0, y + 16.0, 110.0, 24.0, Align::Right, hint);
                let (vx, vy) = (x0 + cw - 10.0 + 2.0 * lit, y + 28.0);
                p.line(vx - 2.0, vy - 4.0, vx + 2.0, vy, hint, 1.3);
                p.line(vx + 2.0, vy, vx - 2.0, vy + 4.0, hint, 1.3);
                return;
            }
            p.text(r.title, &f.title, x0 + 2.0, y + 16.0, cw, 24.0, Align::Left, Color::white(0.92));
            return;
        }
        let lit = self
            .glow(Hit::Row(i))
            .max(self.glow(Hit::Over(i)))
            .max(self.glow(Hit::Reset(i)) * 0.6)
            .max(self.glow(Hit::Jump(i)) * 0.7);
        // A card, as Windows 11's: a faint layer over the backdrop
        // with a hairline edge, a touch lighter under the pointer.
        if matches!(r.ctl, Ctl::More) {
            // The fold: a quieter card, as Windows' expanders.
            p.rrect(x0, y, cw, h, 6.0, Color::white(0.025 + 0.03 * lit));
            p.stroke_rrect(x0 + 0.5, y + 0.5, cw - 1.0, h - 1.0, 6.0, Color::white(0.06), 1.0);
        } else {
            self.card(p, x0, y, cw, h, 6.0, lit);
            if !theme::layers() {
                p.stroke_rrect(x0 + 0.5, y + 0.5, cw - 1.0, h - 1.0, 6.0, Color(0.0, 0.0, 0.0, 0.22), 1.0);
            }
        }
        // Shown from search: lit with the accent colour for a moment.
        if let Some((key, at)) = self.flash {
            let t = at.elapsed().as_secs_f32();
            let a = if t < FLASH_HOLD { 1.0 } else { (1.0 - (t - FLASH_HOLD) / FLASH_FADE).max(0.0) };
            if key == r.key && a > 0.0 {
                let c = theme::accent();
                p.rrect(x0, y, cw, h, 6.0, Color(c.0, c.1, c.2, 0.12 * a));
                p.stroke_rrect(x0 + 1.0, y + 1.0, cw - 2.0, h - 2.0, 6.0, Color(c.0, c.1, c.2, 0.9 * a), 2.0);
            }
        }
        let text_w = self.text_w(i, r);
        // A row that opens a page has the page's icon before its title.
        let tx = x0 + if matches!(r.ctl, Ctl::Open(_)) { OPEN_PAD } else { 18.0 };
        // The gallery's title and description are the picked theme's.
        let picked =
            matches!(r.ctl, Ctl::Gallery).then(|| theme::THEMES.iter().find(|t| t.key == get(r.key))).flatten();
        let title = picked.map_or(r.title, |t| t.name);
        let (desc, tone, mark) = self.desc(r, get, build);
        if desc.is_empty() {
            p.text(title, &f.body, tx, y + (h - 20.0) / 2.0, text_w, 20.0, Align::Left, Color::white(0.95));
        } else {
            p.text(title, &f.body, tx, y + 13.0, text_w, 20.0, Align::Left, Color::white(0.95));
            let mut dx = tx;
            if let Some(ok) = mark {
                let (mx, my) = (dx + 5.0, y + 43.0);
                if ok {
                    p.line(mx - 4.0, my, mx - 1.2, my + 3.0, tone, 1.6);
                    p.line(mx - 1.2, my + 3.0, mx + 4.5, my - 3.5, tone, 1.6);
                } else {
                    p.line(mx - 3.5, my - 3.5, mx + 3.5, my + 3.5, tone, 1.6);
                    p.line(mx - 3.5, my + 3.5, mx + 3.5, my - 3.5, tone, 1.6);
                }
                dx += 15.0;
            }
            let dw = text_w - (dx - tx);
            if matches!(
                r.ctl,
                Ctl::Board(_)
                    | Ctl::Gallery
                    | Ctl::Arrange
                    | Ctl::Accents(_)
                    | Ctl::PenCurve
                    | Ctl::PenPad
                    | Ctl::Tiles(_)
                    | Ctl::Chips(_)
            ) {
                p.text(&desc, &f.small, dx, y + 34.0, dw, 18.0, Align::Left, tone);
            } else {
                // Wrapped onto as many lines as the row was sized for.
                let lines = ((h - row_h(r)) / LINE_H).round() as usize + 1;
                p.text_wrap(&desc, &f.small, dx, y + 35.0, dw, lines as f32 * LINE_H + 2.0, tone);
            }
        }
        let (cx, cy, cwid, ch) = self.ctl_rect(i, &r.ctl);
        let hovered = self.hovered == Some(Hit::Row(i));
        match r.ctl {
            Ctl::Toggle => {
                let on = get(r.key) == "true";
                // The knob slides (see `tick`).
                let t = {
                    let mut knobs = self.knobs.borrow_mut();
                    let e = knobs.entry(r.key).or_insert((on as u8 as f32, on as u8 as f32));
                    e.1 = on as u8 as f32;
                    ease(e.0)
                };
                let lit = self.glow(Hit::Row(i));
                let held = self.fade(r.key, FADE_KNOB, self.pressed == Some(Hit::Row(i)));
                draw_switch(p, cx, cy, t, lit, held);
                let label = if on { "On" } else { "Off" };
                p.text(label, &f.body, cx - 40.0, cy - 4.0, 32.0, ch + 8.0, Align::Right, Color::white(0.85));
            }
            Ctl::Slider { min, max, unit, .. } => {
                let v = match self.drag {
                    Some((d, v)) if d == i => v,
                    _ => get(r.key).parse::<f32>().unwrap_or(min),
                };
                let t = ((v - min) / (max - min)).clamp(0.0, 1.0);
                let ty = cy + ch / 2.0;
                let held = self.fade(r.key, FADE_KNOB, hovered || self.drag.is_some_and(|(d, _)| d == i));
                if r.key == "ducker_threshold" {
                    // The trigger app's level now runs along the slider's
                    // own track, on the same scale.
                    let level = self.duck_db.map_or(0.0, |db| (db - min) / (max - min));
                    p.level_track(cx, ty, cwid, t, level, theme::accent(), 1.0);
                } else {
                    p.rrect(cx, ty - 2.0, cwid, 4.0, 2.0, Color::white(0.18));
                    p.rrect(cx, ty - 2.0, (cwid * t).max(4.0), 4.0, 2.0, theme::accent());
                }
                p.circle(cx + cwid * t, ty, 7.5 + 1.5 * held, Color::white(1.0));
                p.text(&fmt(v, unit), &f.num, cx - 84.0, y, 70.0, h, Align::Right, Color::white(0.8));
            }
            Ctl::Text { .. } => {
                p.rrect(cx, cy, cwid, ch, 6.0, Color(0.17, 0.17, 0.17, 1.0));
                p.stroke_rrect(cx + 0.5, cy + 0.5, cwid - 1.0, ch - 1.0, 6.0, Color::white(0.12), 1.0);
            }
            Ctl::Keys { mouse } => {
                let waiting = self.grab.as_ref().filter(|g| g.key == r.key);
                let lit = self.glow(Hit::Row(i));
                p.rrect(cx, cy, cwid, ch, 6.0, Color::white(if waiting.is_some() { 0.09 } else { 0.05 + 0.03 * lit }));
                let (edge, width) = if waiting.is_some() { (theme::accent(), 1.5) } else { (Color::white(0.12), 1.0) };
                p.stroke_rrect(cx + 0.5, cy + 0.5, cwid - 1.0, ch - 1.0, 6.0, edge, width);
                let end = if mouse { cx + cwid - KEYS_MENU_W } else { cx + cwid - 6.0 };
                let caps: Vec<String> = match waiting {
                    Some(g) => g.held.iter().map(|&vk| cap_name(vk)).collect(),
                    None => key_caps(&get(r.key)),
                };
                if waiting.is_some() && caps.is_empty() {
                    let c = Color::white(0.6);
                    p.text("Press the keys\u{2026}", &f.small, cx + 12.0, cy, end - cx - 12.0, ch, Align::Left, c);
                }
                // Each key a cap, as Windows' own shortcut boxes show them.
                let mut kx = cx + 7.0;
                for cap in &caps {
                    let kw = p.measure(cap, &f.small) + 16.0;
                    if kx + kw > end {
                        break;
                    }
                    p.rrect(kx, cy + 5.0, kw, ch - 10.0, 4.0, Color::white(0.10));
                    p.stroke_rrect(kx + 0.5, cy + 5.5, kw - 1.0, ch - 11.0, 4.0, Color::white(0.14), 1.0);
                    p.text(cap, &f.small, kx, cy + 5.0, kw, ch - 10.0, Align::Center, Color::white(0.92));
                    kx += kw + 5.0;
                }
                if mouse {
                    // The arrow: right-click, middle-click, the eraser or nothing.
                    let ax = cx + cwid - KEYS_MENU_W;
                    p.line(ax, cy + 7.0, ax, cy + ch - 7.0, Color::white(0.10), 1.0);
                    let (vx, vy) = (ax + KEYS_MENU_W / 2.0, cy + ch / 2.0);
                    p.line(vx - 4.0, vy - 2.0, vx, vy + 2.0, Color::white(0.6), 1.5);
                    p.line(vx, vy + 2.0, vx + 4.0, vy - 2.0, Color::white(0.6), 1.5);
                }
            }
            Ctl::Choice(opts) => {
                let current = get(r.key);
                p.rrect(cx, cy, cwid, ch, 6.0, Color::white(0.06));
                p.stroke_rrect(cx + 0.5, cy + 0.5, cwid - 1.0, ch - 1.0, 6.0, Color::white(0.10), 1.0);
                let seg = self.seg_w(i);
                // The highlight slides to the option picked.
                let picked = opts.iter().position(|(v, _)| current == *v);
                if let Some(j) = picked {
                    let at = self.slide(r.key, j as f32);
                    p.rrect(cx + at * seg + 3.0, cy + 3.0, seg - 6.0, ch - 6.0, 4.0, theme::accent());
                }
                for (j, (value, label)) in opts.iter().enumerate() {
                    let sx = cx + j as f32 * seg;
                    let on = current == *value;
                    let c = Color::white(if on { 1.0 } else { 0.75 });
                    p.text(label, &f.body, sx, cy, seg, ch, Align::Center, c);
                }
            }
            Ctl::Button(label) => {
                // A downloaded build waiting for a recording to end: the button installs it anyway.
                let label = if r.key == "update_now" && crate::update::waiting() > 0 { "Update anyway" } else { label };
                // As Windows' buttons: neutral, lighter under the pointer, dimmer held down.
                let lit = self.glow(Hit::Row(i));
                let held = self.pressed == Some(Hit::Row(i));
                let fill = if held { 0.035 } else { 0.06 + 0.035 * lit };
                p.rrect(cx, cy, cwid, ch, 5.0, Color::white(fill));
                p.stroke_rrect(cx + 0.5, cy + 0.5, cwid - 1.0, ch - 1.0, 5.0, Color::white(0.08), 1.0);
                p.text(label, &f.body, cx, cy, cwid, ch, Align::Center, Color::white(if held { 0.75 } else { 0.95 }));
            }
            Ctl::Maker => {
                let c = Color::white(0.45 + 0.35 * self.glow(Hit::Row(i)));
                crate::maker::draw(p, cx, cy + (ch - crate::maker::height(20.0)) / 2.0, 20.0, c);
                p.text("by CornyBirdy", &f.small, cx + 24.0, cy, cwid - 24.0, ch, Align::Right, c);
            }
            Ctl::Pick => {
                // As Windows' drop-down boxes.
                let lit = self.glow(Hit::Row(i));
                let held = self.pressed == Some(Hit::Row(i));
                p.rrect(cx, cy, cwid, ch, 5.0, Color::white(if held { 0.035 } else { 0.06 + 0.035 * lit }));
                p.stroke_rrect(cx + 0.5, cy + 0.5, cwid - 1.0, ch - 1.0, 5.0, Color::white(0.08), 1.0);
                let value = get(r.key);
                let value = if value.is_empty() { "Choose\u{2026}".to_string() } else { value };
                p.text(&value, &f.label, cx + 12.0, cy, cwid - 36.0, ch, Align::Left, Color::white(0.9));
                // A small chevron: the list opens on a click.
                let (vx, vy) = (cx + cwid - 18.0, cy + ch / 2.0);
                p.line(vx - 4.0, vy - 2.0, vx, vy + 2.0, Color::white(0.6), 1.5);
                p.line(vx, vy + 2.0, vx + 4.0, vy - 2.0, Color::white(0.6), 1.5);
            }
            Ctl::Gallery => {
                let picked = get(r.key);
                for (k, t) in theme::THEMES.iter().enumerate() {
                    let (sx, sy, sw) = swatch_rect((cx, cy, cwid, ch), k);
                    let on = t.key == picked;
                    let over = self.hovered == Some(Hit::Swatch(i, k));
                    let ring = self.fade(r.key, k, on);
                    let hover = self.glow(Hit::Swatch(i, k)) * (1.0 - ring);
                    // A sample of the glass over a colourful backdrop,
                    // in the colour settings below (drawn once, see `thumb`).
                    self.thumb(p, hash_of((r.key, k)), sx, sy, sw, SWATCH_PREVIEW, |q, tw, th| {
                        theme::preview(q, &theme::resolve(*t), 0.0, 0.0, tw, th, 10.0)
                    });
                    if ring > 0.0 {
                        // The ring closes in round the one picked.
                        let g = 3.0 + 3.0 * (1.0 - ring);
                        p.stroke_rrect(
                            sx - g,
                            sy - g,
                            sw + g * 2.0,
                            SWATCH_PREVIEW + g * 2.0,
                            10.0 + g,
                            theme::accent().alpha(ring),
                            2.0,
                        );
                    }
                    if hover > 0.0 {
                        p.stroke_rrect(
                            sx - 2.5,
                            sy - 2.5,
                            sw + 5.0,
                            SWATCH_PREVIEW + 5.0,
                            12.5,
                            Color::white(0.35 * hover),
                            1.0,
                        );
                    }
                    let a = if on {
                        0.95
                    } else if over {
                        0.85
                    } else {
                        0.65
                    };
                    p.text(
                        t.name,
                        &f.small,
                        sx - 4.0,
                        sy + SWATCH_PREVIEW + 4.0,
                        sw + 8.0,
                        18.0,
                        Align::Center,
                        Color::white(a),
                    );
                }
            }
            Ctl::Accents(windows) => {
                let picked = if windows { win_accent_index(&get(r.key)) } else { accent_index(&get(r.key)) };
                let area = (cx, cy, cwid, ch);
                let custom = if windows {
                    theme::parse_accent(&get(r.key)).filter(|_| picked == Some(CUSTOM_DOT))
                } else {
                    custom_accent(&get(r.key))
                };
                for k in 0..=CUSTOM_DOT {
                    let (dx, dy) = dot_at(area, k);
                    let colour = match k {
                        0 if windows => theme::accent(),
                        0 => theme::windows_accent(),
                        CUSTOM_DOT => match custom {
                            Some(c) => {
                                let f = |s: u32| ((c >> s) & 0xFF) as f32 / 255.0;
                                Color(f(16), f(8), f(0), 1.0)
                            }
                            None => Color::white(0.10),
                        },
                        k => {
                            let c = theme::PALETTE[k - 1].0;
                            let f = |s: u32| ((c >> s) & 0xFF) as f32 / 255.0;
                            Color(f(16), f(8), f(0), 1.0)
                        }
                    };
                    let on = picked == Some(k);
                    // The picked dot shrinks into its ring; one pointed at swells a little.
                    let ring = self.fade(r.key, k, on);
                    let over = self.glow(Hit::Accent(i, k)) * (1.0 - ring);
                    let rad = DOT / 2.0 - 3.0 * ring + over;
                    p.circle(dx, dy, rad, colour);
                    if ring > 0.0 {
                        p.stroke_circle(dx, dy, DOT / 2.0 + 1.0, Color::white(0.95 * ring), 2.0);
                        // A tick in the middle.
                        let ink = Color(0.0, 0.0, 0.0, 0.75 * ring);
                        p.line(dx - 5.0, dy, dx - 1.5, dy + 3.5, ink, 2.0);
                        p.line(dx - 1.5, dy + 3.5, dx + 5.5, dy - 4.0, ink, 2.0);
                    }
                    if on {
                        // The tick says it's picked.
                    } else if k == CUSTOM_DOT {
                        // Any colour: a plus, opening the picker.
                        p.stroke_circle(dx, dy, DOT / 2.0 - 0.5, Color::white(0.35), 1.0);
                        let ink = Color::white(0.9);
                        p.line(dx - 6.0, dy, dx + 6.0, dy, ink, 1.6);
                        p.line(dx, dy - 6.0, dx, dy + 6.0, ink, 1.6);
                    } else if k == 0 && windows {
                        // Cascade's accent: a notch on it.
                        p.rrect(dx - 6.0, dy - 2.5, 12.0, 5.0, 2.5, Color::white(0.9));
                    } else if k == 0 {
                        // The Windows accent: Windows' four panes on it.
                        let ink = Color::white(0.9);
                        for (ox, oy) in [(-5.0, -5.0), (0.5, -5.0), (-5.0, 0.5), (0.5, 0.5)] {
                            p.rrect(dx + ox, dy + oy, 4.5, 4.5, 0.5, ink);
                        }
                    }
                }
            }
            Ctl::Board(b) => {
                let mut lanes = b.read(get);
                let drag = self.tile_drag.filter(|d| d.row == i && d.moved);
                let rects = self.board_lanes_as(i, b, &lanes, drag.is_some());
                // While a tile is dragged, the others make room where it would land.
                let target = drag.map(|d| {
                    for lane in &mut lanes {
                        lane.retain(|&n| n != d.item);
                    }
                    board::drop_slot(&rects, &lanes, d.at.0, d.at.1)
                });
                let add = lanes.len() - 1;
                for (j, lane) in lanes.iter().enumerate() {
                    let lr = rects[j];
                    board::draw_lane(p, f, lr, b.lanes()[j], b.hint(j, lane.is_empty() && target.is_none_or(|t| t.0 != j)), j == add);
                    let mut slot = 0;
                    for (k, &item) in lane.iter().enumerate() {
                        if target == Some((j, k)) {
                            slot += 1;
                        }
                        let (tx, ty) = board::tile_at(lr, slot);
                        let hot = drag.is_none() && self.hovered == Some(Hit::Tile(i, j, k));
                        let drawn = |p: &Painter, x: f32, y: f32, c: Color| tile_icon(p, item, x, y, c);
                        board::draw_tile(p, f, tx, ty, b.label(item), b.glyph(item), &drawn, j == add, hot, false);
                        slot += 1;
                    }
                    if let Some((_, tk)) = target.filter(|&(tj, _)| tj == j) {
                        let (tx, ty) = board::tile_at(lr, tk);
                        board::draw_slot(p, tx, ty);
                    }
                }
                // The dragged tile follows the pointer, lifted a little.
                if let Some(d) = drag {
                    let (tx, ty) = (d.at.0 - d.grab.0, d.at.1 - d.grab.1);
                    let item = d.item;
                    let drawn = |p: &Painter, x: f32, y: f32, c: Color| tile_icon(p, item, x, y, c);
                    board::draw_tile(p, f, tx, ty, b.label(item), b.glyph(item), &drawn, false, false, true);
                }
            }
            Ctl::Arrange => {
                let area = (cx, cy, cwid, ch);
                p.rrect(cx, cy, cwid, ch, 10.0, Color::white(0.025));
                p.stroke_rrect(cx + 0.5, cy + 0.5, cwid - 1.0, ch - 1.0, 10.0, Color::white(0.06), 1.0);
                let (list, chosen) = crate::winset::display::arrangement();
                let rects: Vec<RECT> = list.iter().map(|(_, r)| *r).collect();
                let (px, boxes) = screen_boxes(area, &rects);
                let drag = self.screen_drag.filter(|d| d.row == i && d.moved);
                let screen = |p: &Painter, j: usize, (bx, by, bw, bh): (f32, f32, f32, f32), lifted: bool| {
                    let picked = j == chosen;
                    let hovered = self.hovered == Some(Hit::Screen(i, j));
                    let fill = if lifted {
                        Color(0.22, 0.22, 0.25, 1.0)
                    } else if picked {
                        theme::accent().alpha(0.30)
                    } else {
                        Color::white(if hovered { 0.12 } else { 0.08 })
                    };
                    if lifted {
                        p.rrect(bx + 3.0, by + 5.0, bw, bh, 6.0, Color(0.0, 0.0, 0.0, 0.35));
                    }
                    p.rrect(bx, by, bw, bh, 6.0, fill);
                    let (edge, thick) =
                        if picked || lifted { (theme::accent(), 2.0) } else { (Color::white(0.22), 1.0) };
                    p.stroke_rrect(bx + 0.5, by + 0.5, bw - 1.0, bh - 1.0, 6.0, edge, thick);
                    p.text(&(j + 1).to_string(), &f.big, bx, by, bw, bh - 6.0, Align::Center, Color::white(0.95));
                    if bh > 70.0 {
                        let name = if j == 0 { format!("{} (main)", list[j].0) } else { list[j].0.clone() };
                        p.text(
                            &name,
                            &f.small,
                            bx + 6.0,
                            by + bh - 24.0,
                            bw - 12.0,
                            18.0,
                            Align::Center,
                            Color::white(0.7),
                        );
                    }
                };
                for (j, b) in boxes.iter().enumerate() {
                    if drag.is_some_and(|d| d.screen == j) {
                        continue;
                    }
                    screen(p, j, *b, false);
                }
                if let Some(d) = drag {
                    let (dx, dy) = (d.at.0 - d.start.0, d.at.1 - d.start.1);
                    if let (Some(b), Some(me)) = (boxes.get(d.screen), rects.get(d.screen)) {
                        // Where it will land, outlined, under the one being dragged.
                        let (left, top) = (me.left + (dx * px) as i32, me.top + (dy * px) as i32);
                        if let Some((sx, sy)) = crate::winset::display::snap(&rects, d.screen, left, top) {
                            let (gx, gy) = (b.0 + (sx - me.left) as f32 / px, b.1 + (sy - me.top) as f32 / px);
                            p.rrect(gx, gy, b.2, b.3, 6.0, theme::accent().alpha(0.12));
                            p.stroke_rrect(
                                gx + 0.75,
                                gy + 0.75,
                                b.2 - 1.5,
                                b.3 - 1.5,
                                6.0,
                                theme::accent().alpha(0.7),
                                1.5,
                            );
                        }
                        screen(p, d.screen, (b.0 + dx, b.1 + dy, b.2, b.3), true);
                    }
                }
            }
            Ctl::PenCurve => {
                let curve = match self.pen_drag {
                    Some((d, _, c)) if d == i => c,
                    _ => PenCurve::read(get),
                };
                let dragging = self.pen_drag.map(|(d, w, _)| (d == i).then_some(w)).unwrap_or(None);
                let (gx, gy, gw, gh) = curve_plot((cx, cy, cwid, ch));
                let at = |u: f32, v: f32| (gx + u * gw, gy + gh - v * gh);
                p.rrect(gx, gy, gw, gh, 6.0, Color::white(0.03));
                p.stroke_rrect(gx + 0.5, gy + 0.5, gw - 1.0, gh - 1.0, 6.0, Color::white(0.07), 1.0);
                for q in 1..4 {
                    let t = q as f32 / 4.0;
                    p.line(gx + gw * t, gy + 1.0, gx + gw * t, gy + gh - 1.0, Color::white(0.04), 1.0);
                    p.line(gx + 1.0, gy + gh * t, gx + gw - 1.0, gy + gh * t, Color::white(0.04), 1.0);
                }
                // Straight through, for comparison.
                let (ax, ay) = at(0.0, 0.0);
                let (bx, by) = at(1.0, 1.0);
                p.line(ax, ay, bx, by, Color::white(0.10), 1.0);
                // The curve.
                let accent = theme::accent();
                let n = 64;
                let mut last = at(0.0, curve.at(0.0));
                for q in 1..=n {
                    let u = q as f32 / n as f32;
                    let next = at(u, curve.at(u));
                    p.line(last.0, last.1, next.0, next.1, accent, 2.2);
                    last = next;
                }
                // The pen now.
                let live = crate::tablet::live();
                if live.near {
                    let (lx, ly) = at(live.level.clamp(0.0, 1.0), live.pressure);
                    p.line(lx, gy + 2.0, lx, gy + gh - 2.0, accent.alpha(0.35), 1.0);
                    p.circle(lx, ly, 5.0, if live.touching { accent } else { Color::white(0.6) });
                }
                // The points to drag.
                for (j, &(u, v)) in curve.points().iter().enumerate() {
                    let (px, py) = at(u, v);
                    let big = dragging == Some(j as u8);
                    p.circle(px, py, if big { 8.0 } else { 6.5 }, Color::white(0.95));
                    p.stroke_circle(px, py, if big { 8.0 } else { 6.5 }, accent, 2.0);
                }
                p.text("Lighter", &f.small, gx, gy + gh + 1.0, 80.0, 15.0, Align::Left, Color::white(0.4));
                p.text("Harder", &f.small, gx + gw - 80.0, gy + gh + 1.0, 80.0, 15.0, Align::Right, Color::white(0.4));
                // What it's set to, and what the pen's doing.
                let tx = gx + gw + 24.0;
                let tw = (cx + cwid - tx).max(0.0);
                let feel = match curve.firmness {
                    v if v < 0.75 => "Soft",
                    v if v > 1.35 => "Firm",
                    _ => "Even",
                };
                let lines = [
                    ("Starts drawing at", format!("{:.0}%", curve.tip * 100.0)),
                    ("Feel", format!("{feel} ({:.1}\u{d7})", curve.firmness)),
                    ("Full pressure at", format!("{:.0}%", curve.full * 100.0)),
                ];
                for (k, (name, value)) in lines.iter().enumerate() {
                    let ly = gy + 4.0 + k as f32 * 40.0;
                    p.text(name, &f.small, tx, ly, tw, 16.0, Align::Left, Color::white(0.55));
                    p.text(value, &f.body, tx, ly + 16.0, tw, 20.0, Align::Left, Color::white(0.92));
                }
                let now = if !live.near {
                    "Bring the pen to the tablet to see its pressure.".to_string()
                } else if live.touching {
                    format!("Pen: {:.0}% pressed, {:.0}% to apps", live.level * 100.0, live.pressure * 100.0)
                } else {
                    format!("Pen: hovering ({:.0}%)", live.level * 100.0)
                };
                p.text_wrap(&now, &f.small, tx, gy + 128.0, tw, 40.0, accent);
            }
            Ctl::PenPad => {
                p.rrect(cx, cy, cwid, ch, 8.0, Color(0.0, 0.0, 0.0, 0.16));
                p.stroke_rrect(cx + 0.5, cy + 0.5, cwid - 1.0, ch - 1.0, 8.0, Color::white(0.08), 1.0);
                p.clip(cx, cy.max(TOP - 8.0), cwid, ch);
                let pad = self.pad.borrow();
                if pad.is_empty() {
                    p.text("Draw here with the pen", &f.body, cx, cy, cwid, ch, Align::Center, Color::white(0.3));
                }
                let ink = Color::white(0.92);
                for line in pad.iter() {
                    for w in line.windows(2) {
                        let ((x1, y1, p1), (x2, y2, p2)) = (w[0], w[1]);
                        let width = 0.8 + 9.0 * (p1 + p2) / 2.0;
                        p.line(cx + x1, cy + y1, cx + x2, cy + y2, ink, width);
                        p.circle(cx + x2, cy + y2, width / 2.0, ink);
                    }
                    if let Some(&(x1, y1, p1)) = line.first() {
                        p.circle(cx + x1, cy + y1, (0.8 + 9.0 * p1) / 2.0, ink);
                    }
                }
                // Where the pen is over the pad.
                let live = crate::tablet::live();
                if live.near {
                    let mut pt = POINT { x: live.x, y: live.y };
                    unsafe {
                        let _ = ScreenToClient(self.hwnd, &mut pt);
                    }
                    let (lx, ly) = (pt.x as f32 / self.k, pt.y as f32 / self.k);
                    if lx >= cx && lx < cx + cwid && ly >= cy && ly < cy + ch {
                        p.stroke_circle(lx, ly, 3.0 + 6.0 * live.pressure, theme::accent(), 1.5);
                    }
                }
                p.unclip();
                let (bx, by, bw, bh) = pad_clear((cx, cy, cwid, ch));
                let lit = self.glow(Hit::Row(i));
                p.rrect(bx, by, bw, bh, 5.0, Color::white(0.06 + 0.03 * lit));
                p.stroke_rrect(bx + 0.5, by + 0.5, bw - 1.0, bh - 1.0, 5.0, Color::white(0.08), 1.0);
                p.text("Clear", &f.body, bx, by, bw, bh, Align::Center, Color::white(0.9));
            }
            Ctl::Tiles(_) | Ctl::Chips(_) => self.paint_picks(p, f, i, r, get, wall),
            Ctl::More => {
                let open = self.expanded.contains(&self.section);
                let label = if open {
                    "Show fewer".to_string()
                } else {
                    let n = self.fit.borrow().more;
                    if n == 1 {
                        "1 more setting".to_string()
                    } else {
                        format!("{n} more settings")
                    }
                };
                let lit = self.glow(Hit::Row(i));
                p.text(&label, &f.small, cx - 150.0, y, 140.0, h, Align::Right, Color::white(0.55 + 0.25 * lit));
                let (vx, vy) = (cx + cwid / 2.0, cy + ch / 2.0);
                let c = Color::white(0.7 + 0.25 * lit);
                // The chevron turns over as the fold opens and closes.
                let turn = self.fade(r.key, 0, open) * 180.0;
                p.rotated(turn, vx, vy, || {
                    p.line(vx - 5.0, vy - 2.5, vx, vy + 2.5, c, 1.5);
                    p.line(vx, vy + 2.5, vx + 5.0, vy - 2.5, c, 1.5);
                });
            }
            Ctl::Open(page) => {
                let lit = self.glow(Hit::Row(i));
                let c = Color::white(0.85 + 0.1 * lit);
                page_icon(p, f, page, x0 + 30.0, y + h / 2.0, c);
                // The chevron, nudged right under the pointer.
                let (vx, vy) = (x0 + cw - 26.0 + 2.0 * lit, y + h / 2.0);
                let c = Color::white(0.6 + 0.3 * lit);
                p.line(vx - 2.5, vy - 5.0, vx + 2.5, vy, c, 1.5);
                p.line(vx + 2.5, vy, vx - 2.5, vy + 5.0, c, 1.5);
            }
            Ctl::Note
            | Ctl::Heading
            | Ctl::Looks(_)
            | Ctl::Cards(_)
            | Ctl::Links(_)
            | Ctl::Preview(_) | Ctl::Pointers
            | Ctl::Devices
            | Ctl::Features
            | Ctl::Packages
            | Ctl::Scenes
            | Ctl::Widgets => {}
        }
        let value = match self.drag {
            Some((d, v)) if d == i => format!("{v}"),
            _ => get(r.key),
        };
        // The reset button fades in once the setting is off its default, and out when back.
        let shown = self.fade(r.key, FADE_RESET, changed(r, &value).is_some());
        if shown > 0.0 {
            let (rx, ry, rs) = self.reset_rect(i, &r.ctl);
            let (cx, cy) = (rx + rs / 2.0, ry + rs / 2.0);
            let lit = self.glow(Hit::Reset(i));
            if lit > 0.0 {
                p.circle(cx, cy, rs / 2.0, Color::white(0.10 * lit * shown));
            }
            // A circular "undo" arrow.
            let c = Color::white(0.75 * shown);
            p.arc(cx, cy, 6.0, -0.6, 4.1, c, 1.5);
            let (ax, ay) = (cx + 6.0 * (-0.6f32).cos(), cy + 6.0 * (-0.6f32).sin());
            p.polygon(&[(ax - 3.5, ay - 2.0), (ax + 2.5, ay - 3.5), (ax + 1.0, ay + 2.5)], c);
        }
    }
}

/// Rows drawn without a card of their own (they hold cards).
fn bare(ctl: &Ctl) -> bool {
    matches!(ctl, Ctl::Looks(_) | Ctl::Cards(_) | Ctl::Links(_) | Ctl::Preview(_) | Ctl::Pointers | Ctl::Devices | Ctl::Features | Ctl::Packages | Ctl::Scenes | Ctl::Widgets)
}

/// Room above a bare row's content for its title and description.
fn bare_head(r: &Row) -> f32 {
    if r.title.is_empty() && r.desc.is_empty() {
        0.0
    } else {
        56.0
    }
}

/// Gap between cards and tiles.
const GRID_GAP: f32 = 12.0;
/// A pill of `Ctl::Chips`, and the tags over the features.
const CHIP_H: f32 = 32.0;
/// The Apply box's size.
const APPLY_W: f32 = 660.0;
const APPLY_PART_H: f32 = 44.0;
/// How long a look's Undo is offered.
const TOAST_S: f32 = 20.0;
/// How long the Apply box takes to open, and to fade away.
const APPLY_IN_S: f32 = 0.22;
const APPLY_OUT_S: f32 = 0.14;
/// How long a moving card's picture takes to play once.
pub(crate) const PLAY_S: f32 = 2.4;

/// The setup steps' titles.
const SETUP_TITLES: [&str; SETUP_STEPS] = [
    "Welcome to Cascade",
    "Pick a look",
    "Your taskbar and Start",
    "Pick your extras",
    "Alongside Windows, or instead of it?",
];

/// First-run setup's pages.
fn setup_rows(step: usize) -> Vec<Row> {
    use Ctl::*;
    match step {
        0 => vec![
            row(
                "setup_hello",
                "Cascade takes over the taskbar and Start menu, and adds a notch, widgets and more.",
                "This takes about a minute, and everything can be changed later in Settings.",
                Note,
            ),
            row(
                "setup_quick",
                "Use the recommended setup",
                "Cascade's default look and the usual extras, then straight to the last step.",
                Button("Use it"),
            ),
            row(
                "setup_choose",
                "Let me choose",
                "Pick a look, your taskbar and Start layout, and which extras to have.",
                Button("Choose"),
            ),
        ],
        1 => vec![row(
            "setup_looks",
            "Click one to try it",
            "Your desktop changes behind this window as you pick, so you can see it for real.",
            Looks(true),
        )],
        2 => vec![
            row("setup_preview", "", "", Preview(true)),
            row(
                "taskbar_layout",
                "Taskbar",
                "Its style, alignment and where the Start button sits.",
                Tiles(Picker::TaskbarLayout),
            ),
            row(
                "start_layout",
                "Start menu",
                "What it shows: the sidebar, pinned apps, recent files and every app.",
                Tiles(Picker::StartLayout),
            ),
        ],
        3 => vec![row(
            "setup_extras",
            "Switch on what you'd like",
            "Each card says what it costs. All of these are in Settings later, with more besides.",
            Cards(Shelf::Setup),
        )],
        _ => vec![
            row(
                "shell_mode",
                "Run as the Windows shell",
                "Cascade in Explorer's place, so the Windows taskbar and Start menu never exist. Turning it on offers to switch now, without signing out.",
                Toggle,
            ),
            row(
                "setup_shell_note",
                "Off is the safe choice: Cascade runs alongside Explorer.",
                "As the shell it replaces Explorer outright. Store apps and Windows' Settings need Explorer. You can switch either way any time in Cascade > General.",
                Note,
            ),
            row(
                "setup_done",
                "That's everything",
                "Press Finish. The Win key opens Start, and Cascade Settings is in Start whenever you want to change something.",
                Note,
            ),
        ],
    }
}

/// Where item `k` of a grid goes: `cols` across, each `w` × `h`.
fn cell(area: (f32, f32, f32, f32), cols: usize, w: f32, h: f32, k: usize) -> (f32, f32) {
    let (c, r) = (k % cols.max(1), k / cols.max(1));
    (area.0 + c as f32 * (w + GRID_GAP), area.1 + r as f32 * (h + GRID_GAP))
}

/// How many columns of at least `min` fit across `w` (at most `most`), and
/// how wide each is.
fn columns(w: f32, min: f32, most: usize) -> (usize, f32) {
    let cols = (((w + GRID_GAP) / (min + GRID_GAP)).floor() as usize).clamp(1, most.max(1));
    (cols, (w - GRID_GAP * (cols - 1) as f32) / cols as f32)
}

/// How tall a shortcut card is.
const LINK_H: f32 = 56.0;

/// How tall "Your looks" is with none saved.
const LOOKS_EMPTY_H: f32 = 56.0;

/// The small looks on Home: narrowest a card gets, the gap round its
/// picture, and room for its name under it.
const LOOK_MIN: f32 = 150.0;
const LOOK_PAD: f32 = 6.0;
const LOOK_NAME_H: f32 = 32.0;

/// A small look's picture height, on a card `w` wide.
fn look_pic_h(w: f32) -> f32 {
    ((w - 2.0 * LOOK_PAD) * 0.56).round()
}

/// Between colours `a` and `b`, `t` of the way.
fn mix(a: Color, b: Color, t: f32) -> Color {
    Color(a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t, a.2 + (b.2 - a.2) * t, a.3 + (b.3 - a.3) * t)
}

/// A saved look's delete button, in the corner of its card at (x, y), `w` wide: (x, y, size).
fn look_del_rect(x: f32, y: f32, w: f32) -> (f32, f32, f32) {
    (x + w - 40.0, y + 14.0, 26.0)
}

/// The Apply box: a look clicked in the gallery, and which of its parts to take.
struct ApplyBox {
    look: usize,
    parts: [bool; 6],
}

/// A deleted look, to write back: its file's name, its name, its values.
type SavedLook = (String, String, Vec<(&'static str, String)>);

/// "Applied …", with what Undo puts back.
struct Toast {
    text: String,
    undo: Vec<(&'static str, String)>,
    /// A deleted look to write back (its file's name, its name, its values).
    restore: Option<SavedLook>,
    at: Instant,
}

/// Draws a switch, `t` of the way on (eased), `lit` under the pointer and
/// `held` down. As Windows 11's: the knob stretches as it travels, and
/// while it's held.
fn draw_switch(p: &Painter, x: f32, y: f32, t: f32, lit: f32, held: f32) {
    let (w, h) = (40.0, 20.0);
    p.rrect(x, y, w, h, h / 2.0, theme::accent().alpha(t * (0.9 + 0.1 * lit)));
    p.stroke_rrect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, h / 2.0, Color::white((0.6 + 0.2 * lit) * (1.0 - t)), 1.0);
    let kr = 5.0 + t + 0.8 * lit;
    let stretch = 4.0 * t * (1.0 - t) * 4.0 + 3.0 * held;
    // Stretched towards the side it's going to.
    let kx = x + h / 2.0 + (w - h) * t - stretch * t;
    p.rrect(kx - kr, y + h / 2.0 - kr, kr * 2.0 + stretch, kr * 2.0, kr, Color::white(0.8 + 0.2 * t));
}

/// The back arrow before the breadcrumbs: its size, and the room it takes.
const BACK: f32 = 34.0;
const BACK_W: f32 = BACK + 12.0;
/// The room between breadcrumbs, for the chevron.
const CRUMB_GAP: f32 = 30.0;
/// A breadcrumb: the page it opens (none for "…"), its text, x and width.
type Crumb = (Option<usize>, &'static str, f32, f32);

impl Settings {
    /// Where the page's title is drawn (it scrolls with the page): its top.
    fn title_y(&self) -> f32 {
        30.0 - self.scroll() + self.page_dy(0)
    }

    /// The page's title, as breadcrumbs from its category down to it
    /// ("System › Display › Night light"): whether there's a back arrow,
    /// and each crumb's page (none for "…", standing in for those left
    /// out when they don't fit), text, x and width.
    fn crumbs(&self) -> (bool, Vec<Crumb>) {
        let x0 = self.x0() + self.page_dx(0);
        if tree::get(self.section).is_none() {
            return (false, vec![(None, self.title(), x0, self.content_w())]);
        }
        let path = tree::path(self.section);
        let back = path.len() > 1;
        let m = self.measure.as_ref();
        let width = |t: &str| m.map_or(t.len() as f32 * 16.0, |m| m.width(t, &m.big)).ceil() + 2.0;
        let names: Vec<(Option<usize>, &'static str)> =
            path.iter().map(|&p| (Some(p), tree::get(p).map_or("", |g| g.title))).collect();
        let room = self.content_w() - if back { BACK_W } else { 0.0 };
        let total = |c: &[(Option<usize>, &'static str)]| -> f32 {
            c.iter().map(|(_, t)| width(t)).sum::<f32>() + CRUMB_GAP * (c.len().saturating_sub(1)) as f32
        };
        // The first crumbs give way to "…" (which opens the last of them) until the rest fit.
        let mut shown = names.clone();
        let mut cut = 0;
        while total(&shown) > room && cut + 1 < names.len() {
            cut += 1;
            shown = std::iter::once((Some(path[cut - 1]), "\u{2026}")).chain(names[cut..].iter().copied()).collect();
        }
        let mut x = x0 + if back { BACK_W } else { 0.0 };
        let mut out = Vec::new();
        for (k, (p, t)) in shown.iter().enumerate() {
            let w = if k + 1 == shown.len() { (x0 + self.content_w() - x).max(width(t)) } else { width(t) };
            out.push((*p, *t, x, w));
            x += w + CRUMB_GAP;
        }
        (back, out)
    }

    /// The back arrow or a breadcrumb under (lx, ly).
    fn title_hit(&self, lx: f32, ly: f32) -> Option<Hit> {
        if self.in_setup() {
            return None;
        }
        let ty = self.title_y();
        if ly < ty || ly >= ty + 48.0 || ly < 0.0 {
            return None;
        }
        let (back, crumbs) = self.crumbs();
        let x0 = self.x0() + self.page_dx(0);
        if back && lx >= x0 && lx < x0 + BACK && ly >= ty + 7.0 && ly < ty + 7.0 + BACK {
            return Some(Hit::Back);
        }
        let last = crumbs.len().saturating_sub(1);
        crumbs
            .iter()
            .take(last)
            .find(|(_, _, x, w)| lx >= *x && lx < x + w)
            .and_then(|(p, ..)| p.map(Hit::Crumb))
    }

    /// Draws the page's title: the back arrow and breadcrumbs on a page
    /// under another, the earlier crumbs dimmer and lighting up under the pointer.
    fn paint_title(&self, p: &Painter, f: &Fonts) {
        let fade = self.page_t(0).max(0.2);
        let ty = self.title_y();
        let (back, crumbs) = self.crumbs();
        if back {
            let x0 = self.x0() + self.page_dx(0);
            let lit = self.glow(Hit::Back);
            let held = self.pressed == Some(Hit::Back);
            let (bx, by) = (x0, ty + 7.0);
            p.rrect(bx, by, BACK, BACK, 6.0, Color::white((0.05 + 0.06 * lit + if held { 0.03 } else { 0.0 }) * fade));
            // An arrow pointing left.
            let (cx, cy) = (bx + BACK / 2.0 - 1.0 * lit, by + BACK / 2.0);
            let c = Color::white((0.8 + 0.15 * lit) * fade);
            p.line(cx - 6.0, cy, cx + 6.0, cy, c, 1.5);
            p.line(cx - 6.0, cy, cx - 1.0, cy - 5.0, c, 1.5);
            p.line(cx - 6.0, cy, cx - 1.0, cy + 5.0, c, 1.5);
        }
        let last = crumbs.len().saturating_sub(1);
        for (k, (page, text, x, w)) in crumbs.iter().enumerate() {
            let tone = if k == last {
                0.96
            } else {
                0.55 + 0.35 * page.map_or(0.0, |pg| self.glow(Hit::Crumb(pg)))
            };
            p.text(text, &f.big, *x, ty, *w + 4.0, 48.0, Align::Left, Color::white(tone * fade));
            if k < last {
                // The chevron between this crumb and the next.
                let (vx, vy) = (x + w + CRUMB_GAP / 2.0, ty + 25.0);
                let c = Color::white(0.5 * fade);
                p.line(vx - 3.0, vy - 6.0, vx + 3.0, vy, c, 1.6);
                p.line(vx + 3.0, vy, vx - 3.0, vy + 6.0, c, 1.6);
            }
        }
    }

    /// Looks are drawn small (picture and name) outside first-run setup,
    /// where picking one is the whole step and they keep their big cards.
    fn compact_looks(&self) -> bool {
        !self.in_setup()
    }

    fn in_setup(&self) -> bool {
        (SETUP..SETUP + SETUP_STEPS).contains(&self.section)
    }

    /// The sidebar's width (none during setup).
    fn side(&self) -> f32 {
        if self.in_setup() {
            0.0
        } else {
            SIDEBAR
        }
    }

    /// How much of the window the page has (setup's bar takes the bottom).
    fn view_h(&self) -> f32 {
        self.ch - if self.in_setup() { SETUP_BAR } else { 0.0 }
    }

    /// Opens first-run setup (from the first start, or General's button).
    pub fn start_setup(&mut self) {
        self.go_to(SETUP);
        unsafe {
            let _ = ShowWindow(self.search_edit, SW_HIDE);
        }
    }

    /// Leaves setup for Home.
    fn end_setup(&mut self, get: &dyn Fn(&str) -> String) {
        self.go_to(tree::HOME);
        self.place_search();
        self.sync_edits(get);
    }

    /// The cards a `Ctl::Cards` row shows now.
    fn shelf(&self, shelf: Shelf, get: &dyn Fn(&str) -> String) -> Vec<&'static library::Card> {
        match shelf {
            Shelf::Motion => library::MOTION.iter().collect(),
            Shelf::Setup => library::SETUP_FEATURES
                .iter()
                .filter_map(|k| library::feature(k))
                .filter(|c| shown(c.page, c.key, get))
                .collect(),
        }
    }

    /// Pills laid out across `w` from (x, y): each one's (x, y, w).
    fn pills(&self, labels: &[&str], x: f32, y: f32, w: f32) -> Vec<(f32, f32, f32)> {
        let m = self.measure.as_ref();
        let (mut px, mut py) = (x, y);
        let mut out = Vec::new();
        for l in labels {
            let lw = m.map_or(l.len() as f32 * 7.0, |m| m.width(l, &m.body)) + 40.0;
            if px > x && px + lw > x + w {
                px = x;
                py += CHIP_H + 8.0;
            }
            out.push((px, py, lw));
            px += lw + 8.0;
        }
        out
    }

    /// The chips a `Ctl::Chips` row shows (those whose settings apply here).
    fn chips(
        &self,
        chips: &'static [(&'static str, &'static str)],
        get: &dyn Fn(&str) -> String,
    ) -> Vec<(&'static str, &'static str)> {
        chips.iter().filter(|(k, _)| shown(self.section, k, get)).copied().collect()
    }

    /// Looks for a gallery row: the built-in ones, or those saved.
    fn looks(&self, builtin: bool) -> LookList {
        let all = library::all_looks();
        let n = library::LOOKS.len().min(all.len());
        let (from, to) = if builtin { (0, n) } else { (n, all.len()) };
        LookList { all, from, to }
    }

    /// Grid of a row's items: (columns, item width, item height).
    fn grid(&self, r: &Row, get: &dyn Fn(&str) -> String) -> (usize, f32, f32) {
        let w = self.ctl_w(&r.ctl);
        match r.ctl {
            Ctl::Tiles(p) => {
                let (cols, cw) = columns(w, 116.0, p.options().len());
                (cols, cw, cw * p.aspect() + 30.0)
            }
            // Three across: the six on Home make two even rows.
            Ctl::Links(l) => {
                let (cols, cw) = columns(w, 180.0, l.len().min(3));
                (cols, cw, LINK_H)
            }
            Ctl::Looks(_) if self.compact_looks() => {
                // Small: the picture and the name, all six in a row when there's room.
                let (cols, cw) = columns(w, LOOK_MIN, 6);
                (cols, cw, look_pic_h(cw) + LOOK_PAD + LOOK_NAME_H)
            }
            Ctl::Looks(_) => {
                let (cols, cw) = columns(w, 230.0, 3);
                (cols, cw, cw * 0.56 + 76.0)
            }
            Ctl::Cards(s) => {
                let most = if s == Shelf::Motion { 2 } else { 3 };
                let (cols, cw) = columns(w, 230.0, most);
                let pic = (cw * 0.44).clamp(96.0, 150.0);
                let badges = if self.shelf(s, get).iter().any(|c| !c.badges.is_empty()) { 26.0 } else { 0.0 };
                (cols, cw, pic + 84.0 + badges + 44.0)
            }
            _ => (1, w, 0.0),
        }
    }

    /// The width a wide row's control has.
    fn ctl_w(&self, ctl: &Ctl) -> f32 {
        if bare(ctl) {
            self.content_w()
        } else {
            self.content_w() - 36.0
        }
    }

    /// The height of a new kind of row's control (its content, under the title).
    fn visual_h(&self, r: &Row, get: &dyn Fn(&str) -> String) -> f32 {
        let n = match r.ctl {
            Ctl::Tiles(p) => p.options().len(),
            Ctl::Links(l) => l.len(),
            Ctl::Looks(b) => self.looks(b).len(),
            Ctl::Cards(s) => self.shelf(s, get).len(),
            Ctl::Chips(c) => {
                let labels: Vec<&str> = self.chips(c, get).iter().map(|(_, l)| *l).collect();
                return self.pills(&labels, 0.0, 0.0, self.ctl_w(&r.ctl)).last().map_or(0.0, |&(_, y, _)| y + CHIP_H);
            }
            Ctl::Preview(start) => {
                let w = self.ctl_w(&r.ctl);
                return if start { (w * 0.34).clamp(150.0, 300.0) } else { (w * 0.28).clamp(130.0, 260.0) };
            }
            Ctl::Pointers => return 2.0 * self.pointer_cell(),
            Ctl::Devices => {
                let blocks = dev_blocks(&crate::bt::report());
                return blocks.iter().map(|b| b.h() + DEV_GAP).sum::<f32>() - DEV_GAP;
            }
            Ctl::Features => return self.ft_height(get),
            Ctl::Packages => return self.pkg_height(),
            Ctl::Scenes => return self.sc_height(),
            Ctl::Widgets => return self.wb_height(get),
            _ => return 0.0,
        };
        let (cols, _, h) = self.grid(r, get);
        let rows = n.div_ceil(cols.max(1));
        if n == 0 {
            return if matches!(r.ctl, Ctl::Looks(_)) { LOOKS_EMPTY_H } else { 40.0 };
        }
        rows as f32 * (h + GRID_GAP) - GRID_GAP
    }

    /// The size of each pointer's cell in `Ctl::Pointers` (all of them in a row).
    fn pointer_cell(&self) -> f32 {
        (self.ctl_w(&Ctl::Pointers) / crate::cursors::draw::ROLES.len() as f32).max(20.0)
    }

    /// A new kind of row's whole height.
    fn visual_row_h(&self, r: &Row, get: &dyn Fn(&str) -> String) -> f32 {
        if bare(&r.ctl) {
            bare_head(r) + self.visual_h(r, get) + 4.0
        } else {
            BOARD_HEAD + self.visual_h(r, get) + 16.0
        }
    }

    /// What the pointer's on, in a new kind of row.
    fn visual_hit(&self, i: usize, r: &Row, lx: f32, ly: f32, get: &dyn Fn(&str) -> String) -> Option<Hit> {
        let area = self.ctl_rect(i, &r.ctl);
        let inside = |x: f32, y: f32, w: f32, h: f32| lx >= x && lx < x + w && ly >= y && ly < y + h;
        match r.ctl {
            Ctl::Features => self.ft_hit(i, area, lx, ly, get),
            Ctl::Packages => self.pkg_hit(i, area, lx, ly),
            Ctl::Scenes => self.sc_hit(i, area, lx, ly),
            Ctl::Widgets => self.wb_hit(i, area, lx, ly, get),
            Ctl::Devices => {
                let rep = crate::bt::report();
                let mut y = area.1;
                for b in dev_blocks(&rep) {
                    for (part, (bx, by, bw, bh), _) in
                        dev_buttons(b, &rep, self.bt_remove.as_deref(), area.0, y, area.2)
                    {
                        if inside(bx, by, bw, bh) {
                            return Some(Hit::Dev(i, part));
                        }
                    }
                    y += b.h() + DEV_GAP;
                }
                None
            }
            Ctl::Chips(c) => {
                let labels: Vec<&str> = self.chips(c, get).iter().map(|(_, l)| *l).collect();
                let pills = self.pills(&labels, area.0, area.1, area.2);
                pills.iter().position(|&(x, y, w)| inside(x, y, w, CHIP_H)).map(|k| Hit::Pick(i, k))
            }
            Ctl::Tiles(_) | Ctl::Links(_) | Ctl::Looks(_) => {
                let n = match r.ctl {
                    Ctl::Tiles(p) => p.options().len(),
                    Ctl::Links(l) => l.len(),
                    Ctl::Looks(b) => self.looks(b).len(),
                    _ => 0,
                };
                let (cols, w, h) = self.grid(r, get);
                for k in 0..n {
                    let (x, y) = cell(area, cols, w, h, k);
                    if inside(x, y, w, h) {
                        if let Ctl::Looks(false) = r.ctl {
                            let (dx, dy, ds) = look_del_rect(x, y, w);
                            if inside(dx, dy, ds, ds) {
                                return Some(Hit::LookDel(i, k));
                            }
                        }
                        return Some(Hit::Pick(i, k));
                    }
                }
                None
            }
            Ctl::Cards(s) => {
                let (cols, w, h) = self.grid(r, get);
                (0..self.shelf(s, get).len()).find_map(|k| {
                    let (x, y) = cell(area, cols, w, h, k);
                    inside(x, y, w, h).then_some(Hit::Card(i, k))
                })
            }
            _ => None,
        }
    }

    /// A click on a new kind of row: what to change.
    fn visual_down(&mut self, hit: Hit, get: &dyn Fn(&str) -> String) -> Option<Change> {
        match hit {
            Hit::Pick(i, k) => {
                let r = self.rows().into_iter().nth(i)?;
                match r.ctl {
                    Ctl::Tiles(p) => {
                        self.invalidate();
                        (p.picked(get) != Some(k))
                            .then(|| Change::Many(p.options()[k].1.iter().map(|&(k, v)| (k, v.to_string())).collect()))
                    }
                    Ctl::Chips(c) => {
                        let (key, _) = *self.chips(c, get).get(k)?;
                        self.invalidate();
                        Some(Change::Set(key, (get(key) != "true").to_string()))
                    }
                    Ctl::Links(l) => {
                        let (_, page) = *l.get(k)?;
                        self.open_page(page, get);
                        None
                    }
                    Ctl::Looks(builtin) => {
                        let looks = self.looks(builtin);
                        let look = looks.get(k)?;
                        if self.in_setup() {
                            // Setup tries each look on the spot.
                            self.invalidate();
                            return (!library::in_use(&look.values, get)).then(|| Change::Many(look.values.clone()));
                        }
                        let mut parts = [true; 6];
                        for (p, on) in parts.iter_mut().enumerate() {
                            *on = !library::part_hand_set(p, get) || library::part_matches(p, &look.values, get);
                        }
                        self.apply = Some(ApplyBox { look: looks.index(k), parts });
                        self.apply_since = Instant::now();
                        self.apply_closing = None;
                        self.hovered = None;
                        self.invalidate();
                        None
                    }
                    _ => None,
                }
            }
            Hit::LookDel(i, k) => {
                let r = self.rows().into_iter().nth(i)?;
                let Ctl::Looks(b) = r.ctl else { return None };
                let looks = self.looks(b);
                let look = looks.get(k)?;
                let file = look.file.clone()?;
                // Kept for the toast's Undo, which writes it back.
                let restore = file
                    .file_stem()
                    .map(|stem| (stem.to_string_lossy().into_owned(), look.name.clone(), look.values.clone()));
                let text = format!("Deleted {}", look.name);
                drop(looks);
                library::delete(&file);
                self.toast = Some(Toast { text, undo: Vec::new(), restore, at: Instant::now() });
                self.fit.borrow_mut().section = None;
                self.hovered = None;
                self.invalidate();
                None
            }
            Hit::Card(i, k) => {
                let r = self.rows().into_iter().nth(i)?;
                let Ctl::Cards(s) = r.ctl else { return None };
                let c = *self.shelf(s, get).get(k)?;
                self.invalidate();
                match c.flipped(get) {
                    Some(v) => Some(Change::Set(c.key, v)),
                    None => Some(Change::Action(c.key)),
                }
            }
            Hit::Dev(_, part) => {
                self.dev_press(part);
                None
            }
            Hit::Ft(i, part) => self.ft_press(i, part, get),
            Hit::Pkg(_, part) => self.pkg_press(part, get),
            Hit::Scene(i, part) => {
                self.sc_press(i, part, get);
                None
            }
            Hit::ApplyPart(p) => {
                if let Some(b) = &mut self.apply {
                    b.parts[p] = !b.parts[p];
                }
                self.invalidate();
                None
            }
            Hit::ApplyCancel => {
                self.apply_closing = self.apply.take().map(|b| (b, Instant::now()));
                self.invalidate();
                None
            }
            Hit::ApplyOk => {
                let b = self.apply.take()?;
                self.apply_closing = Some((ApplyBox { look: b.look, parts: b.parts }, Instant::now()));
                self.invalidate();
                let looks = library::all_looks();
                let look = looks.get(b.look)?;
                let keys: Vec<&'static str> = b
                    .parts
                    .iter()
                    .enumerate()
                    .filter(|(_, on)| **on)
                    .flat_map(|(p, _)| library::PARTS[p].1.iter().copied())
                    .collect();
                let values: Vec<(&'static str, String)> =
                    look.values.iter().filter(|(k, _)| keys.contains(k)).cloned().collect();
                let undo: Vec<(&'static str, String)> =
                    values.iter().filter(|(k, v)| !library::same(&get(k), v)).map(|(k, _)| (*k, get(k))).collect();
                if undo.is_empty() {
                    return None;
                }
                // Keep how things were as a look of its own (not when going back to it).
                if look.file.as_ref().is_none_or(|f| f.file_stem().is_none_or(|s| s != "before")) {
                    let before: Vec<_> = library::look_keys().map(|k| (k, get(k))).collect();
                    library::save("before", &format!("Before {}", look.name), &before);
                    // Saved looks are listed afresh: the fading box keeps showing this one.
                    let (name, file) = (look.name.clone(), look.file.clone());
                    if let Some((closing, _)) = &mut self.apply_closing {
                        let all = library::all_looks();
                        if let Some(j) = all.iter().position(|l| l.name == name && l.file == file) {
                            closing.look = j;
                        }
                    }
                }
                self.fit.borrow_mut().section = None;
                self.toast =
                    Some(Toast { text: format!("Applied {}", look.name), undo, restore: None, at: Instant::now() });
                Some(Change::Many(values))
            }
            Hit::Undo => {
                let t = self.toast.take()?;
                self.invalidate();
                if let Some((file, name, values)) = t.restore {
                    library::save(&file, &name, &values);
                    self.fit.borrow_mut().section = None;
                    return None;
                }
                Some(Change::Many(t.undo))
            }
            Hit::SetupBack => {
                if self.section > SETUP {
                    self.go_to(self.section - 1);
                }
                None
            }
            Hit::SetupSkip => {
                self.end_setup(get);
                None
            }
            Hit::SetupNext => {
                if self.section + 1 < SETUP + SETUP_STEPS {
                    self.go_to(self.section + 1);
                } else {
                    self.end_setup(get);
                }
                None
            }
            _ => None,
        }
    }

    /// Scrolls the open page to row `key` (opening the fold if it's under it).
    fn reveal(&mut self, key: &str, get: &dyn Fn(&str) -> String) {
        if !self.rows().iter().any(|r| r.key == key) && rows(self.section).iter().any(|r| r.key == key) {
            self.expanded.insert(self.section);
            self.refit(get, crate::update::current());
            self.place_edits();
        }
        if let Some(i) = self.rows().iter().position(|r| r.key == key) {
            self.scroll_to = (self.offset(i) - 16.0).clamp(0.0, self.max_scroll());
            self.invalidate();
        }
    }

    /// Opens or closes the open page's "More options" fold.
    fn fold(&mut self, get: &dyn Fn(&str) -> String) {
        if !self.expanded.remove(&self.section) {
            self.expanded.insert(self.section);
        }
        self.hovered = None;
        self.refit(get, crate::update::current());
        self.place_edits();
        self.invalidate();
    }

    /// Buttons that act inside the window: true if `key` was one.
    fn own_button(&mut self, key: &str, get: &dyn Fn(&str) -> String) -> Option<Option<Change>> {
        match key {
            "look_save" => {
                let name = library::save_current(get);
                self.fit.borrow_mut().section = None;
                self.toast = Some(Toast {
                    text: format!("Saved as {name}"),
                    undo: Vec::new(),
                    restore: None,
                    at: Instant::now(),
                });
                self.invalidate();
                Some(None)
            }
            "setup_run" | "setup_again" => {
                self.start_setup();
                Some(None)
            }
            "login_try" => {
                crate::intro::play_now(&get("login_style"));
                Some(None)
            }
            // Game clips' settings are in Clips: the button, and those found by search.
            "clips_app" => {
                open_in_clips(None);
                Some(None)
            }
            k if in_clips(k) => {
                open_in_clips(Some(k));
                Some(None)
            }
            "lock_try" => {
                crate::shell::power(crate::shell::Power::Lock);
                Some(None)
            }
            "setup_choose" => {
                self.go_to(SETUP + 1);
                Some(None)
            }
            "setup_quick" => {
                self.go_to(SETUP + SETUP_STEPS - 1);
                let d = library::all_looks();
                Some(d.first().filter(|l| !library::in_use(&l.values, get)).map(|l| Change::Many(l.values.clone())))
            }
            _ => None,
        }
    }

    /// The Apply box's place: (x, y, w, h).
    fn apply_rect(&self) -> (f32, f32, f32, f32) {
        let w = APPLY_W.min(self.cw - 48.0);
        let h = 120.0 + 6.0 * APPLY_PART_H + 70.0;
        ((self.cw - w) / 2.0, ((self.ch - h) / 2.0).max(16.0), w, h)
    }

    fn apply_hit(&self, lx: f32, ly: f32) -> Hit {
        let (x, y, w, h) = self.apply_rect();
        if lx < x || lx >= x + w || ly < y || ly >= y + h {
            return Hit::ApplyCancel;
        }
        let px = x + 24.0 + 240.0;
        for p in 0..6 {
            let py = y + 108.0 + p as f32 * APPLY_PART_H;
            if lx >= px && lx < x + w - 20.0 && ly >= py && ly < py + APPLY_PART_H - 4.0 {
                return Hit::ApplyPart(p);
            }
        }
        let by = y + h - 50.0;
        if ly >= by && ly < by + 34.0 {
            if lx >= x + w - 120.0 && lx < x + w - 20.0 {
                return Hit::ApplyOk;
            }
            if lx >= x + w - 232.0 && lx < x + w - 128.0 {
                return Hit::ApplyCancel;
            }
        }
        Hit::ApplyBox
    }

    /// The toast's Undo button (x, y, w, h), if there's one showing.
    fn undo_rect(&self) -> Option<(f32, f32, f32, f32)> {
        let t = self.toast.as_ref()?;
        if t.undo.is_empty() && t.restore.is_none() {
            return None;
        }
        let (x, y, w, h) = self.toast_rect();
        Some((x + w - 88.0, y + 8.0, 78.0, h - 16.0))
    }

    fn toast_rect(&self) -> (f32, f32, f32, f32) {
        let w = 380.0_f32.min(self.cw - self.side() - 40.0);
        let side = self.side();
        (side + (self.cw - side - w) / 2.0, self.view_h() - 70.0, w, 50.0)
    }

    /// Setup's buttons along the bottom: Back, Skip, Next (x, y, w, h).
    fn setup_buttons(&self) -> [(f32, f32, f32, f32); 3] {
        let y = self.ch - SETUP_BAR + 16.0;
        let x0 = self.x0();
        let x1 = x0 + self.content_w();
        [(x0, y, 100.0, 36.0), ((self.cw - 180.0) / 2.0, y, 180.0, 36.0), (x1 - 120.0, y, 120.0, 36.0)]
    }

    fn setup_hit(&self, lx: f32, ly: f32) -> Option<Hit> {
        let b = self.setup_buttons();
        let inside = |(x, y, w, h): (f32, f32, f32, f32)| lx >= x && lx < x + w && ly >= y && ly < y + h;
        if inside(b[0]) && self.section > SETUP {
            Some(Hit::SetupBack)
        } else if inside(b[1]) {
            Some(Hit::SetupSkip)
        } else if inside(b[2]) && self.section > SETUP {
            Some(Hit::SetupNext)
        } else {
            None
        }
    }

    /// How far through its animation a card's picture is (0: still).
    fn play(&self, h: Hit) -> f32 {
        if self.hovered != Some(h) {
            return 0.0;
        }
        (self.hover_since.elapsed().as_secs_f32() / PLAY_S).fract().max(0.001)
    }

    /// Whether a card's picture is playing (the window keeps drawing then).
    fn playing(&self, get: &dyn Fn(&str) -> String) -> bool {
        // The Bluetooth list's dots while it looks for devices.
        if crate::bt::report().searching && self.rows().iter().any(|r| matches!(r.ctl, Ctl::Devices)) {
            return true;
        }
        // The Features page while a job runs, a row is outlined, Remove waits or a picture plays.
        if self.pkg_moving() || self.sc_moving() || self.ft_playing(get) {
            return true;
        }
        if let Some(Hit::Pick(i, _)) = self.hovered {
            return matches!(self.rows().get(i).map(|r| r.ctl.clone()), Some(Ctl::Tiles(p)) if p.moves());
        }
        let Some(Hit::Card(i, k)) = self.hovered else { return false };
        let rows = self.rows();
        let Some(Ctl::Cards(s)) = rows.get(i).map(|r| r.ctl.clone()) else { return false };
        self.shelf(s, get).get(k).is_some_and(|c| library::moves(c.art))
    }

    /// Draws a bare row: its title, then its content.
    fn paint_bare(
        &self,
        p: &Painter,
        f: &Fonts,
        i: usize,
        r: &Row,
        get: &dyn Fn(&str) -> String,
        wall: Option<&ID2D1Bitmap>,
    ) {
        let (x0, y) = (self.x0(), self.row_y(i));
        if bare_head(r) > 0.0 {
            // Small looks have no room for what each is: the one under the
            // pointer says it here instead.
            let about = match (&r.ctl, self.hovered) {
                (&Ctl::Looks(b), Some(Hit::Pick(hi, k) | Hit::LookDel(hi, k))) if hi == i && self.compact_looks() => {
                    self.looks(b).get(k).map(|l| l.about.clone()).filter(|a| !a.is_empty())
                }
                _ => None,
            };
            let (desc, tone) = match &about {
                Some(a) => (a.as_str(), Color::white(0.8)),
                None => (r.desc, Color::white(0.6)),
            };
            p.text(r.title, &f.title, x0 + 2.0, y + 4.0, self.content_w(), 22.0, Align::Left, Color::white(0.94));
            p.text(desc, &f.small, x0 + 2.0, y + 28.0, self.content_w(), 18.0, Align::Left, tone);
        }
        let area = self.ctl_rect(i, &r.ctl);
        match r.ctl {
            Ctl::Preview(start) => {
                let (x, y, w, h) = area;
                self.thumb(p, hash_of((r.key, start, wall.is_some())), x, y, w, h, |q, tw, th| {
                    library::desk(
                        q,
                        0.0,
                        0.0,
                        tw,
                        th,
                        get,
                        &library::Desk { wall, start, bar: 1.3, ..library::Desk::default() },
                    );
                });
                p.stroke_rrect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, 6.0, Color::white(0.10), 1.0);
                p.text("Live preview", &f.small, x + 10.0, y + 8.0, 200.0, 16.0, Align::Left, Color::white(0.75));
            }
            Ctl::Pointers => {
                let (x, y, w, h) = area;
                let cell = self.pointer_cell();
                self.thumb(p, hash_of(r.key), x, y, w, h, |q, tw, th| {
                    q.rrect(0.0, 0.0, tw, th, 8.0, Color(0.13, 0.13, 0.14, 1.0));
                    q.clip(0.0, 0.0, tw, th / 2.0);
                    q.rrect(0.0, 0.0, tw, th, 8.0, Color(0.95, 0.95, 0.96, 1.0));
                    q.unclip();
                    for (k, role) in crate::cursors::draw::ROLES.into_iter().enumerate() {
                        let x = (k as f32 + 0.5) * cell;
                        library::pointer(q, role, &[(x, cell * 0.5), (x, cell * 1.5)], (cell - 6.0).min(36.0), get);
                    }
                });
                p.stroke_rrect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, 8.0, Color::white(0.10), 1.0);
            }
            Ctl::Links(links) => {
                let (cols, w, h) = self.grid(r, get);
                for (k, (label, page)) in links.iter().enumerate() {
                    let (x, y) = cell(area, cols, w, h, k);
                    let lit = self.glow(Hit::Pick(i, k));
                    let held = self.pressed == Some(Hit::Pick(i, k));
                    // Lifts a little under the pointer, and settles back when pressed.
                    let y = y - 2.0 * lit + if held { 2.0 } else { 0.0 };
                    self.card(p, x, y, w, h, 7.0, if held { lit * 0.4 } else { lit });
                    let c = Color::white(0.85 + 0.1 * lit);
                    page_icon(p, f, *page, x + 28.0, y + h / 2.0, c);
                    p.text(label, &f.body, x + OPEN_PAD, y, w - OPEN_PAD - 12.0, h, Align::Left, c);
                }
            }
            Ctl::Looks(builtin) => {
                let (cols, w, h) = self.grid(r, get);
                let looks = self.looks(builtin);
                if looks.len() == 0 {
                    let (ax, ay, aw, _) = area;
                    p.stroke_rrect(ax + 0.5, ay + 0.5, aw - 1.0, LOOKS_EMPTY_H - 1.0, 8.0, Color::white(0.10), 1.0);
                    p.text(
                        "Nothing saved yet. Save my current look, below, keeps how Cascade looks now.",
                        &f.body,
                        ax + 18.0,
                        ay,
                        aw - 36.0,
                        LOOKS_EMPTY_H,
                        Align::Left,
                        Color::white(0.55),
                    );
                }
                for (k, look) in looks.iter().enumerate() {
                    let (x, y) = cell(area, cols, w, h, k);
                    let lit = self.glow(Hit::Pick(i, k)).max(self.glow(Hit::LookDel(i, k)));
                    let held = self.pressed == Some(Hit::Pick(i, k));
                    let y = y - 2.0 * lit + if held { 2.0 } else { 0.0 };
                    // "In use" eases over to the look just applied.
                    let used = *self
                        .in_use
                        .borrow_mut()
                        .entry((builtin, k))
                        .or_insert_with(|| library::in_use(&look.values, get));
                    let on = self.fade(r.key, k, used);
                    self.card(p, x, y, w, h, 8.0, if held { lit * 0.4 } else { lit });
                    p.stroke_rrect(
                        x + 0.5,
                        y + 0.5,
                        w - 1.0,
                        h - 1.0,
                        8.0,
                        Color::white((0.04 + 0.1 * lit) * (1.0 - on)),
                        1.0,
                    );
                    if on > 0.0 {
                        p.stroke_rrect(x + 0.75, y + 0.75, w - 1.5, h - 1.5, 8.0, theme::accent().alpha(on), 1.5);
                    }
                    let small = self.compact_looks();
                    let (px, py, pw, ph) = if small {
                        (x + LOOK_PAD, y + LOOK_PAD, w - 2.0 * LOOK_PAD, look_pic_h(w))
                    } else {
                        (x + 8.0, y + 8.0, w - 16.0, w * 0.56 - 8.0)
                    };
                    let tone = looks.index(k);
                    let over = |key: &str| {
                        look.values.iter().find(|(s, _)| *s == key).map_or_else(|| get(key), |(_, v)| v.clone())
                    };
                    self.thumb(p, hash_of((r.key, tone, &look.name, wall.is_some())), px, py, pw, ph, |q, tw, th| {
                        library::desk(
                            q,
                            0.0,
                            0.0,
                            tw,
                            th,
                            &over,
                            &library::Desk { wall, tone, ..library::Desk::default() },
                        );
                    });
                    if on > 0.0 {
                        let label = if self.in_setup() { "Picked" } else { "In use" };
                        let (bw, bh, inset) = if small { (52.0, 18.0, 6.0) } else { (64.0, 20.0, 8.0) };
                        p.rrect(px + inset, py + inset, bw, bh, bh / 2.0, Color(0.04, 0.06, 0.09, 0.78 * on));
                        p.text(
                            label,
                            &f.label,
                            px + inset,
                            py + inset,
                            bw,
                            bh,
                            Align::Center,
                            theme::accent().alpha(on),
                        );
                    }
                    if small {
                        // Just the name (what it is shows over the row, under the pointer).
                        let ty = py + ph;
                        p.text(
                            &look.name,
                            &f.body,
                            x + 10.0,
                            ty,
                            w - 20.0,
                            LOOK_NAME_H,
                            Align::Left,
                            Color::white(0.95),
                        );
                    } else {
                        let ty = py + ph + 10.0;
                        p.text(&look.name, &f.title, x + 12.0, ty, w - 24.0, 20.0, Align::Left, Color::white(0.95));
                        p.text_wrap(&look.about, &f.small, x + 12.0, ty + 22.0, w - 24.0, 32.0, Color::white(0.6));
                    }
                    if !builtin {
                        // Delete, always there on your own looks (Undo in the toast brings one back).
                        let (dx, dy, ds) = look_del_rect(x, y, w);
                        let hot = self.glow(Hit::LookDel(i, k));
                        p.rrect(dx, dy, ds, ds, 6.0, Color(0.0, 0.0, 0.0, 0.55));
                        if hot > 0.0 {
                            p.rrect(dx, dy, ds, ds, 6.0, Color(0.77, 0.17, 0.16, 0.9 * hot));
                        }
                        p.stroke_rrect(dx + 0.5, dy + 0.5, ds - 1.0, ds - 1.0, 6.0, Color::white(0.12), 1.0);
                        match &f.icons {
                            Some(font) => p.text("\u{E74D}", font, dx, dy, ds, ds, Align::Center, Color::white(0.92)),
                            None => {
                                let (cx, cy) = (dx + ds / 2.0, dy + ds / 2.0);
                                p.line(cx - 4.0, cy - 4.0, cx + 4.0, cy + 4.0, Color::white(0.9), 1.4);
                                p.line(cx + 4.0, cy - 4.0, cx - 4.0, cy + 4.0, Color::white(0.9), 1.4);
                            }
                        }
                    }
                }
            }
            Ctl::Cards(s) => {
                let cards = self.shelf(s, get);
                if cards.is_empty() {
                    p.text(
                        "Nothing here yet.",
                        &f.body,
                        area.0 + 2.0,
                        area.1,
                        area.2,
                        30.0,
                        Align::Left,
                        Color::white(0.55),
                    );
                }
                let (cols, w, h) = self.grid(r, get);
                for (k, c) in cards.iter().enumerate() {
                    let (x, y) = cell(area, cols, w, h, k);
                    let lit = self.glow(Hit::Card(i, k));
                    let y = y - 2.0 * lit;
                    self.card(p, x, y, w, h, 8.0, lit);
                    p.stroke_rrect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, 8.0, Color::white(0.04 + 0.06 * lit), 1.0);
                    let pic = (w * 0.44).clamp(96.0, 150.0);
                    let t = self.play(Hit::Card(i, k));
                    if t > 0.0 {
                        library::art(p, f, c.art, x + 1.0, y + 1.0, w - 2.0, pic, t, get, wall);
                    } else {
                        // Still: drawn once (see `thumb`).
                        self.thumb(
                            p,
                            hash_of((r.key, c.key, wall.is_some())),
                            x + 1.0,
                            y + 1.0,
                            w - 2.0,
                            pic,
                            |q, tw, th| library::art(q, f, c.art, 0.0, 0.0, tw, th, 0.0, get, wall),
                        );
                    }
                    let ty = y + pic + 12.0;
                    p.text(c.name, &f.title, x + 14.0, ty, w - 28.0, 20.0, Align::Left, Color::white(0.95));
                    p.text_wrap(c.desc, &f.small, x + 14.0, ty + 24.0, w - 28.0, 46.0, Color::white(0.62));
                    let mut bx = x + 14.0;
                    for b in c.badges {
                        let bw = self.measure.as_ref().map_or(b.len() as f32 * 6.0, |m| m.width(b, &m.small)) + 16.0;
                        if bx + bw > x + w - 10.0 {
                            break;
                        }
                        let costly = b.contains("MB") || b.contains("permission") || b.contains("Wi-Fi");
                        let (fill, ink) = if costly {
                            (Color(0.94, 0.70, 0.35, 0.14), Color(0.96, 0.78, 0.5, 1.0))
                        } else {
                            (Color::white(0.07), Color::white(0.62))
                        };
                        p.rrect(bx, ty + 76.0, bw, 20.0, 10.0, fill);
                        p.text(b, &f.small, bx, ty + 76.0, bw, 20.0, Align::Center, ink);
                        bx += bw + 6.0;
                    }
                    let fy = y + h - 44.0;
                    p.line(x + 1.0, fy, x + w - 1.0, fy, Color::white(0.06), 1.0);
                    if c.on.is_empty() {
                        let (bx, by) = (x + w - 94.0, fy + 8.0);
                        p.rrect(bx, by, 80.0, 28.0, 5.0, Color::white(0.06 + 0.035 * lit));
                        p.text("Open", &f.body, bx, by, 80.0, 28.0, Align::Center, Color::white(0.95));
                    } else {
                        let on = c.is_on(get);
                        let tt = {
                            let mut knobs = self.knobs.borrow_mut();
                            let e = knobs.entry(c.key).or_insert((on as u8 as f32, on as u8 as f32));
                            e.1 = on as u8 as f32;
                            ease(e.0)
                        };
                        let held = self.fade(c.key, FADE_KNOB, self.pressed == Some(Hit::Card(i, k)));
                        draw_switch(p, x + w - 54.0, fy + 12.0, tt, self.glow(Hit::Card(i, k)), held);
                    }
                }
            }
            Ctl::Devices => self.paint_devices(p, f, i, area),
            Ctl::Features => self.paint_features(p, f, i, area, get, wall),
            Ctl::Packages => self.paint_packages(p, f, i, area),
            Ctl::Scenes => self.paint_scenes(p, f, i, area),
            Ctl::Widgets => self.wb_paint(p, f, i, area, get),
            _ => {}
        }
    }

    /// Draws a carded row's pictures or pills, in its control's area.
    fn paint_picks(
        &self,
        p: &Painter,
        f: &Fonts,
        i: usize,
        r: &Row,
        get: &dyn Fn(&str) -> String,
        wall: Option<&ID2D1Bitmap>,
    ) {
        let area = self.ctl_rect(i, &r.ctl);
        match r.ctl {
            Ctl::Tiles(picker) => {
                let (cols, w, h) = self.grid(r, get);
                let picked = picker.picked(get);
                for (k, (label, _)) in picker.options().iter().enumerate() {
                    let (x, y) = cell(area, cols, w, h, k);
                    let lit = self.glow(Hit::Pick(i, k));
                    let held = self.pressed == Some(Hit::Pick(i, k));
                    // The ring moves over to the picture picked.
                    let on = self.fade(r.key, k, picked == Some(k));
                    p.rrect(x, y, w, h, 7.0, Color::white(if held { 0.02 } else { 0.03 + 0.03 * lit }));
                    let (px, py, pw, ph) = (x + 6.0, y + 6.0, w - 12.0, h - 36.0);
                    // A picture that moves is drawn live; the rest come from a kept bitmap.
                    if picker.moves() {
                        p.clip(px, py, pw, ph);
                        let t = self.play(Hit::Pick(i, k));
                        picker.draw(p, k, px, py, pw, ph, t, get, wall);
                        p.unclip();
                    } else {
                        self.thumb(p, hash_of((r.key, k, wall.is_some())), px, py, pw, ph, |q, tw, th| {
                            picker.draw(q, k, 0.0, 0.0, tw, th, 0.0, get, wall)
                        });
                    }
                    p.stroke_rrect(
                        x + 0.5,
                        y + 0.5,
                        w - 1.0,
                        h - 1.0,
                        7.0,
                        Color::white((0.06 + 0.25 * lit) * (1.0 - on)),
                        1.0,
                    );
                    if on > 0.0 {
                        p.stroke_rrect(x + 1.0, y + 1.0, w - 2.0, h - 2.0, 7.0, theme::accent().alpha(on), 2.0);
                    }
                    let c = Color::white(0.7 + 0.2 * lit + (0.28 - 0.2 * lit) * on);
                    p.text(label, &f.body, x + 4.0, y + h - 30.0, w - 8.0, 26.0, Align::Center, c);
                }
            }
            Ctl::Chips(c) => {
                let chips = self.chips(c, get);
                let labels: Vec<&str> = chips.iter().map(|(_, l)| *l).collect();
                for (k, (x, y, w)) in self.pills(&labels, area.0, area.1, area.2).into_iter().enumerate() {
                    let lit = self.glow(Hit::Pick(i, k));
                    let a = theme::accent();
                    // Fills with the accent as it's switched on, and empties as it's switched off.
                    let on = self.fade(chips[k].0, 0, get(chips[k].0) == "true");
                    p.rrect(x, y, w, CHIP_H, CHIP_H / 2.0, Color::white((0.05 + 0.04 * lit) * (1.0 - on)));
                    p.stroke_rrect(
                        x + 0.5,
                        y + 0.5,
                        w - 1.0,
                        CHIP_H - 1.0,
                        CHIP_H / 2.0,
                        Color::white(0.12 * (1.0 - on)),
                        1.0,
                    );
                    if on > 0.0 {
                        p.rrect(x, y, w, CHIP_H, CHIP_H / 2.0, Color(a.0, a.1, a.2, (0.18 + 0.06 * lit) * on));
                        p.stroke_rrect(x + 0.5, y + 0.5, w - 1.0, CHIP_H - 1.0, CHIP_H / 2.0, a.alpha(on), 1.0);
                        let (mx, my) = (x + 16.0, y + CHIP_H / 2.0);
                        let tick = Color::white(0.95 * on);
                        p.line(mx - 4.0, my, mx - 1.2, my + 3.0, tick, 1.6);
                        p.line(mx - 1.2, my + 3.0, mx + 4.5, my - 3.5, tick, 1.6);
                    }
                    let ink = Color::white(0.68 + 0.3 * on);
                    p.text(labels[k], &f.body, x + 12.0, y, w - 12.0, CHIP_H, Align::Center, ink);
                }
            }
            _ => {}
        }
    }

    /// Setup's step dots, and its bar of buttons.
    fn paint_setup(&self, p: &Painter, f: &Fonts) {
        let step = self.section - SETUP;
        // The step you're on is a longer bar; it stretches over as you go.
        let widths: Vec<f32> = (0..SETUP_STEPS).map(|k| 24.0 + 18.0 * self.fade("setup_dot", k, k == step)).collect();
        let total = widths.iter().sum::<f32>() + (SETUP_STEPS - 1) as f32 * 6.0;
        let mut x = (self.cw - total) / 2.0;
        for (k, w) in widths.iter().enumerate() {
            let now = (w - 24.0) / 18.0;
            let done = if k < step { theme::accent().alpha(0.5) } else { Color::white(0.18) };
            p.rrect(x, 14.0, *w, 4.0, 2.0, mix(done, theme::accent(), now));
            x += w + 6.0;
        }
        let y = self.ch - SETUP_BAR;
        p.rrect(0.0, y, self.cw, SETUP_BAR, 0.0, Color(0.0, 0.0, 0.0, 0.18));
        p.line(0.0, y, self.cw, y, Color::white(0.08), 1.0);
        let [back, skip, next] = self.setup_buttons();
        if step > 0 {
            let lit = self.glow(Hit::SetupBack);
            p.rrect(back.0, back.1, back.2, back.3, 5.0, Color::white(0.06 + 0.035 * lit));
            p.text("Back", &f.body, back.0, back.1, back.2, back.3, Align::Center, Color::white(0.95));
            let lit = self.glow(Hit::SetupNext);
            p.rrect(next.0, next.1, next.2, next.3, 5.0, theme::accent().alpha(0.88 + 0.12 * lit));
            let label = if step + 1 == SETUP_STEPS { "Finish" } else { "Next" };
            p.text(label, &f.label, next.0, next.1, next.2, next.3, Align::Center, Color(0.03, 0.08, 0.14, 1.0));
        }
        let lit = self.glow(Hit::SetupSkip);
        let label = if step + 1 == SETUP_STEPS { "" } else { "Skip setup and keep the defaults" };
        p.text(
            label,
            &f.small,
            skip.0 - 40.0,
            skip.1,
            skip.2 + 80.0,
            skip.3,
            Align::Center,
            Color::white(0.55 + 0.3 * lit),
        );
    }

    /// The toast, and the Apply box over everything.
    fn paint_over(&self, p: &Painter, f: &Fonts, get: &dyn Fn(&str) -> String, wall: Option<&ID2D1Bitmap>) {
        if let Some(t) = &self.toast {
            let age = t.at.elapsed().as_secs_f32();
            let a = if self.motion.get() {
                ease(age / 0.2) * (1.0 - ((age - TOAST_S + 0.4) / 0.4).clamp(0.0, 1.0))
            } else {
                1.0
            };
            // It rises into place as it fades in, and sinks as it goes.
            let (x, y, w, h) = self.toast_rect();
            let y = y + (1.0 - a) * 12.0;
            p.rrect(x, y, w, h, 8.0, Color(0.18, 0.18, 0.21, 0.98 * a));
            p.stroke_rrect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, 8.0, Color::white(0.1 * a), 1.0);
            p.text(&t.text, &f.body, x + 16.0, y, w - 120.0, h, Align::Left, Color::white(0.95 * a));
            if let Some((ux, uy, uw, uh)) = self.undo_rect() {
                let uy = uy + (1.0 - a) * 12.0;
                let lit = self.glow(Hit::Undo);
                p.rrect(ux, uy, uw, uh, 5.0, Color::white((0.08 + 0.05 * lit) * a));
                p.text("Undo", &f.body, ux, uy, uw, uh, Align::Center, Color::white(0.95 * a));
            }
        }
        // The Apply box: it grows into place over a darkening window, and
        // fades away once closed.
        let motion = self.motion.get();
        let (b, t) = match (&self.apply, &self.apply_closing) {
            (Some(b), _) => (b, if motion { ease(self.apply_since.elapsed().as_secs_f32() / APPLY_IN_S) } else { 1.0 }),
            (None, Some((b, at))) if motion => (b, 1.0 - ease(at.elapsed().as_secs_f32() / APPLY_OUT_S)),
            _ => return,
        };
        if t <= 0.0 {
            return;
        }
        p.rrect(0.0, 0.0, self.cw, self.ch, 0.0, Color(0.0, 0.0, 0.0, 0.5 * t));
        let (x, y, w, h) = self.apply_rect();
        let s = 0.94 + 0.06 * t;
        p.faded(t, x - 4.0, y - 4.0, w + 8.0, h + 8.0, || {
            p.scaled(s, x + w / 2.0, y + h / 2.0, || self.paint_apply(p, f, get, wall, b));
        });
    }

    /// The Apply box's contents.
    fn paint_apply(
        &self,
        p: &Painter,
        f: &Fonts,
        get: &dyn Fn(&str) -> String,
        wall: Option<&ID2D1Bitmap>,
        b: &ApplyBox,
    ) {
        let looks = library::all_looks();
        let Some(look) = looks.get(b.look) else { return };
        let (x, y, w, h) = self.apply_rect();
        p.rrect(x, y, w, h, 9.0, Color(0.165, 0.17, 0.19, 1.0));
        p.stroke_rrect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, 9.0, Color::white(0.1), 1.0);
        p.text(
            &format!("Apply {}?", look.name),
            &f.title,
            x + 24.0,
            y + 20.0,
            w - 48.0,
            24.0,
            Align::Left,
            Color::white(0.96),
        );
        p.text_wrap(&look.about, &f.small, x + 24.0, y + 50.0, w - 48.0, 34.0, Color::white(0.62));
        // The look as it would be with the ticked parts taken.
        let take =
            |key: &str| library::PARTS.iter().enumerate().any(|(pi, (_, keys))| b.parts[pi] && keys.contains(&key));
        let over = |key: &str| {
            if take(key) {
                look.values.iter().find(|(s, _)| *s == key).map_or_else(|| get(key), |(_, v)| v.clone())
            } else {
                get(key)
            }
        };
        let (px, py, pw) = (x + 24.0, y + 108.0, 220.0);
        library::desk(p, px, py, pw, pw * 0.62, &over, &library::Desk { wall, ..library::Desk::default() });
        p.stroke_rrect(px + 0.5, py + 0.5, pw - 1.0, pw * 0.62 - 1.0, 4.0, Color::white(0.1), 1.0);
        p.text_wrap(
            "Shown as it will look. Your wallpaper and accent colour stay as they are.",
            &f.small,
            px,
            py + pw * 0.62 + 10.0,
            pw,
            40.0,
            Color::white(0.55),
        );
        for (k, (name, _)) in library::PARTS.iter().enumerate() {
            let (rx, ry, rw) = (x + 24.0 + 240.0, y + 108.0 + k as f32 * APPLY_PART_H, w - 24.0 - 240.0 - 20.0);
            let lit = self.glow(Hit::ApplyPart(k));
            p.rrect(rx, ry, rw, APPLY_PART_H - 4.0, 5.0, Color::white(0.03 + 0.03 * lit));
            let (cx, cy) = (rx + 10.0, ry + 12.0);
            // The box fills and its tick draws in as it's ticked.
            let on = self.fade("apply_part", k, b.parts[k]);
            p.stroke_rrect(cx + 0.5, cy + 0.5, 15.0, 15.0, 3.0, Color::white(0.55 * (1.0 - on)), 1.0);
            if on > 0.0 {
                p.rrect(cx, cy, 16.0, 16.0, 3.0, theme::accent().alpha(on));
                let ink = Color(0.03, 0.08, 0.14, on);
                let a = (on * 2.0).min(1.0);
                p.line(cx + 4.0, cy + 8.0, cx + 4.0 + 3.0 * a, cy + 8.0 + 3.0 * a, ink, 1.8);
                let b2 = (on * 2.0 - 1.0).max(0.0);
                if b2 > 0.0 {
                    p.line(cx + 7.0, cy + 11.0, cx + 7.0 + 5.5 * b2, cy + 11.0 - 6.5 * b2, ink, 1.8);
                }
            }
            let desc = if b.parts[k] { library::describe(k, &look.values) } else { "Keep yours".to_string() };
            p.text(name, &f.body, rx + 36.0, ry + 3.0, rw - 44.0, 18.0, Align::Left, Color::white(0.94));
            p.text(&desc, &f.small, rx + 36.0, ry + 20.0, rw - 44.0, 16.0, Align::Left, Color::white(0.58));
        }
        let fy = y + h - 64.0;
        p.rrect(x, fy, w, 64.0, 0.0, Color(0.0, 0.0, 0.0, 0.16));
        let note = if look.file.as_ref().is_some_and(|f| f.file_stem().is_some_and(|s| s == "before")) {
            "Puts things back as they were.".to_string()
        } else {
            format!("What you have now is kept as \u{201c}Before {}\u{201d}.", look.name)
        };
        p.text(&note, &f.small, x + 24.0, fy, w - 280.0, 64.0, Align::Left, Color::white(0.55));
        let by = y + h - 50.0;
        let lit = self.glow(Hit::ApplyCancel);
        p.rrect(x + w - 232.0, by, 104.0, 34.0, 5.0, Color::white(0.07 + 0.04 * lit));
        p.text("Cancel", &f.body, x + w - 232.0, by, 104.0, 34.0, Align::Center, Color::white(0.95));
        let lit = self.glow(Hit::ApplyOk);
        let any = b.parts.iter().any(|on| *on);
        p.rrect(x + w - 120.0, by, 100.0, 34.0, 5.0, theme::accent().alpha(if any { 0.88 + 0.12 * lit } else { 0.35 }));
        p.text("Apply", &f.label, x + w - 120.0, by, 100.0, 34.0, Align::Center, Color(0.03, 0.08, 0.14, 1.0));
    }
}

impl Drop for Settings {
    fn drop(&mut self) {
        if self.grab.is_some() {
            crate::keygrab::stop();
        }
        unsafe {
            if !self.font.is_invalid() {
                let _ = DeleteObject(self.font.into());
            }
            let _ = DeleteObject(self.brush.into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_board_orders_and_hides_the_left_column() {
        let get = |set: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                set.iter().find(|(s, _)| *s == k).map_or_else(|| Config::default().get(k), |(_, v)| v.to_string())
            }
        };
        // The defaults: Pinned and Recent shown, Tools behind its button.
        assert_eq!(Board::Start.read(&get(&[])), vec![vec!["pinned", "recent"], vec!["tools"]]);
        // Tools in the column, first, and Recent off.
        let set = &[
            ("start_order", "tools,pinned"),
            ("start_tools_place", "column"),
            ("start_show_tools", "true"),
            ("start_show_recent", "false"),
        ];
        let lanes = Board::Start.read(&get(set));
        assert_eq!(lanes, vec![vec!["tools", "pinned"], vec!["recent"]]);
        // Writing it back keeps the order and turns each part on or off.
        let out = Board::Start.changes(&lanes);
        let v = |k: &str| out.iter().find(|(s, _)| *s == k).map(|(_, v)| v.as_str());
        assert_eq!(v("start_order"), Some("tools,pinned,recent"));
        assert_eq!(v("start_show_pinned"), Some("true"));
        assert_eq!(v("start_show_recent"), Some("false"));
        assert_eq!(v("start_tools_place"), Some("column"));
        assert_eq!(v("start_show_tools"), Some("true"));
        // Left out, the tools go back behind their button (still on).
        let out = Board::Start.changes(&[vec!["pinned"], vec!["recent", "tools"]]);
        assert!(out.contains(&("start_tools_place", "button".to_string())));
        assert!(!out.iter().any(|(k, _)| *k == "start_show_tools"));
    }

    #[test]
    fn start_order_is_tidied() {
        assert_eq!(crate::config::start_order(""), "pinned,recent,tools");
        assert_eq!(crate::config::start_order(" Tools, bogus,recent,tools"), "tools,recent,pinned");
    }

    fn keys(section: usize, set: &[(&str, &str)]) -> Vec<&'static str> {
        let get = |k: &str| {
            set.iter().find(|(s, _)| *s == k).map_or_else(|| Config::default().get(k), |(_, v)| v.to_string())
        };
        visible_rows(section, &get).iter().map(|r| r.key).collect()
    }

    #[test]
    fn rows_follow_other_settings() {
        // The lip's own settings only in Lip style, the notch's only in Notch.
        let lip = keys(2, &[("notch_style", "lip"), ("notch_edge", "top")]);
        assert!(lip.contains(&"lip_width") && lip.contains(&"lip_visualizer") && !lip.contains(&"idle_width"));
        let notch = keys(2, &[("notch_style", "notch"), ("notch_edge", "top")]);
        assert!(notch.contains(&"idle_width") && !notch.contains(&"lip_width") && !notch.contains(&"lip_visualizer"));
        // ...except that a notch on a side edge rests as a line too.
        assert!(keys(2, &[("notch_style", "notch"), ("notch_edge", "left")]).contains(&"lip_visualizer"));
        assert!(!keys(2, &[("notch_style", "lip"), ("live_activity", "false")]).contains(&"lip_visualizer"));
        // The notch off: only the switch, and no headings left on their own.
        assert_eq!(keys(2, &[("notch", "false")]), vec!["notch"]);
        // The Start menu off: its switch, and the admin helper (under the fold), which serves more than Start.
        assert_eq!(keys(4, &[("launcher", "false")]), vec!["launcher", "more_start", "h_admin", "admin_helper"]);
        // A sidebar that's off takes its buttons, and their headings, with it.
        // The Start layout's parts are out in the open, not under the fold.
        let start = keys(4, &[]);
        let fold = start.iter().position(|k| *k == "more_start").unwrap();
        for k in ["start_board", "start_show_all_apps", "start_show_sidebar", "start_show_tools", "start_height"] {
            assert!(start.iter().position(|x| *x == k).unwrap() < fold, "{k} is folded away");
        }
        // Where the tools sit only with the tools on.
        assert!(!keys(4, &[("start_show_tools", "false")]).contains(&"start_tools_place"));
        // Pinned columns also size the tools in the column.
        let set = &[("start_show_pinned", "false"), ("start_tools_place", "column")];
        assert!(keys(4, set).contains(&"start_columns") && !keys(4, set).contains(&"start_pinned_rows"));
        let start = keys(4, &[("start_show_sidebar", "false")]);
        assert!(!start.iter().any(|k| k.starts_with("start_place_") || *k == "h_side" || *k == "h_places"));
        assert!(keys(6, &[("weather", "true"), ("weather_click", "custom")]).contains(&"weather_url"));
        assert!(!keys(6, &[("weather", "true"), ("weather_click", "google")]).contains(&"weather_url"));
        assert!(!keys(6, &[("weather", "false"), ("weather_click", "custom")]).contains(&"weather_location"));
        // The animations' cards and wobble's sliders go with the master switch.
        assert!(!keys(page::MOTION, &[("animations", "false")])
            .iter()
            .any(|k| *k == "motion_cards" || *k == "wobbly_strength"));
        assert!(keys(page::MOTION, &[("animations", "true"), ("wobbly", "true")]).contains(&"wobbly_strength"));
        assert!(keys(page::LOOK, &[("theme", "liquid_glass")]).contains(&"accent"));
        // The tablet's settings go with the driver.
        assert!(keys(page::DEVICES, &[("tablet", "true")]).contains(&"tablet_curve"));
        assert!(!keys(page::DEVICES, &[("tablet", "false")]).iter().any(|k| k.starts_with("tablet_")));
        assert_eq!(accent_index("windows"), Some(0));
        assert_eq!(accent_value(accent_index("#0078D4").unwrap()).as_deref(), Some("#0078D4"));
        // Widget settings follow where the widgets are.
        assert!(!keys(6, &[("taskbar_left", ""), ("taskbar_right", ""), ("widgets_panel", "calendar")])
            .contains(&"widget_visualizer"));
        assert!(keys(6, &[("taskbar_left", "music"), ("taskbar_right", "")]).contains(&"widget_visualizer"));
    }

    #[test]
    fn search_finds_settings_across_sections() {
        search("battery");
        let found = rows(SEARCH);
        let keys: Vec<_> = found.iter().map(|r| r.key).collect();
        assert!(keys.contains(&"battery_saver") && keys.contains(&"battery_percent"));
        // Each group starts with a heading saying where it is, which opens that page.
        assert!(matches!(found[0].ctl, Ctl::Heading));
        assert!(found
            .iter()
            .filter(|r| matches!(r.ctl, Ctl::Heading))
            .all(|r| tree::by_key(r.key).is_some_and(|p| tree::trail(p) == r.title)));
        // Every word has to match, in any order and any case.
        search("SAVER battery");
        assert!(rows(SEARCH).iter().any(|r| r.key == "battery_saver"));
        search("battery zzzzqq");
        assert_eq!(rows(SEARCH).iter().map(|r| r.key).collect::<Vec<_>>(), vec!["search-none"]);
        // Nothing typed, nothing listed.
        search("   ");
        assert!(rows(SEARCH).is_empty());
    }

    #[test]
    fn search_finds_settings_by_their_other_names() {
        for q in ["mouse acceleration", "acceleration", "pointer precision", "sensitivity"] {
            search(q);
            assert!(rows(SEARCH).iter().any(|r| r.key == "win_mouse_precision"), "{q} should find mouse acceleration");
        }
        let found = find("mouse acceleration");
        assert!(found.iter().any(|(t, ..)| t == "Mouse acceleration"));
        // The Start menu's answer opens the Mouse page, at the setting.
        assert!(found.iter().any(|&(_, _, p, k)| p == tree::MOUSE && k == "win_mouse_precision"));
    }

    #[test]
    fn search_finds_clips_settings_in_clips() {
        let on = |k: &str| if k == "clips" { "true".to_string() } else { Config::default().get(k) };
        // Game clips' settings are set in Clips: search still finds them, as buttons that open it there.
        search_in("bitrate", &on);
        let found = rows(SEARCH);
        let r = found.iter().find(|r| r.key == "clips_quality").expect("bitrate finds clips' bitrate");
        assert!(matches!(r.ctl, Ctl::Button(_)) && in_clips(r.key));
        assert!(shown(SEARCH, "clips_quality", &on));
        assert!(find_in("clip length", &on).iter().any(|&(_, _, _, k)| k == "clips_seconds"));
        // Clipping's switch stays in Settings too (and is in Clips' settings).
        assert!(!in_clips("clips_capture") && tree::home_of("clips_capture").is_some());
        assert!(crate::apps::clipset::has("clips_capture"));
    }

    #[test]
    fn a_package_thats_off_is_gone() {
        let off = |k: &str| if k == "clips" { "false".to_string() } else { Config::default().get(k) };
        let on = |k: &str| if k == "clips" { "true".to_string() } else { Config::default().get(k) };
        // Search doesn't find Clips or its settings, in Settings or in Start.
        search_in("clips", &off);
        assert!(!rows(SEARCH).iter().any(|r| r.key.starts_with("clips")));
        assert!(find_in("clip length", &off).is_empty());
        assert!(!find_in("game clips", &off).iter().any(|&(_, _, _, k)| k.starts_with("clips")));
        // Apps & gaming has no Game clips page (nor its switch) until it's on again...
        let clips = tree::by_key("pg_clips").unwrap();
        assert!(visible_rows(clips, &off).is_empty() && !shown(tree::APPS, "pg_clips", &off));
        assert!(visible_rows(clips, &on).iter().any(|r| r.key == "clips_capture") && shown(tree::APPS, "pg_clips", &on));
        // ...and the Features page doesn't offer it either.
        assert!(!shown(page::GAMING, "clips_capture", &off) && shown(page::GAMING, "clips_capture", &on));
        // Clipping off is a feature off, not the package: the page stays, with its switch.
        let off_clipping = |k: &str| match k {
            "clips" => "true".to_string(),
            "clips_capture" => "false".to_string(),
            _ => Config::default().get(k),
        };
        assert!(visible_rows(clips, &off_clipping).iter().any(|r| r.key == "clips_capture"));
        assert!(shown(tree::APPS, "pg_clips", &off_clipping));
        // The Features page has the package's row still, and is found by search.
        assert!(rows(tree::FEATURES).iter().any(|r| matches!(r.ctl, Ctl::Features)));
        for q in ["packages", "add-ons", "features"] {
            search_in(q, &off);
            assert!(rows(SEARCH).iter().any(|r| matches!(r.ctl, Ctl::Open(p) if p == tree::FEATURES)), "{q}");
        }
        // So are Cascade's own packages, by name, installed or not.
        search_in("discord", &off);
        assert!(rows(SEARCH).iter().any(|r| r.key == "package:discord"));
    }

    #[test]
    fn search_results_keep_their_own_sections_conditions() {
        search("battery percentage");
        let get = |set: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                set.iter().find(|(s, _)| *s == k).map_or_else(|| Config::default().get(k), |(_, v)| v.to_string())
            }
        };
        // On a laptop with the status icons showing, the percentage row is there...
        assert!(shown(SEARCH, "battery_percent", &get(&[("battery", "true"), ("show_status", "true")])));
        // ...and not without the icons, or without a battery.
        assert!(!shown(SEARCH, "battery_percent", &get(&[("battery", "true"), ("show_status", "false")])));
        assert!(!shown(SEARCH, "battery_percent", &get(&[("battery", "false"), ("show_status", "true")])));
        // The "nothing matches" note always shows.
        assert!(shown(SEARCH, "search-none", &get(&[])));
    }

    #[test]
    fn folds_have_rows_under_them() {
        // One fold at most per page, never last, and never a whole page.
        for (s, name) in SECTIONS.iter().enumerate() {
            let rs = rows(s);
            let folds: Vec<usize> =
                rs.iter().enumerate().filter(|(_, r)| matches!(r.ctl, Ctl::More)).map(|(i, _)| i).collect();
            assert!(folds.len() <= 1, "{name}: more than one fold");
            if let Some(&f) = folds.first() {
                assert!(f > 0 && f + 1 < rs.len(), "{name}: fold with nothing around it");
                assert!(rs[f].key.starts_with("more_"));
            }
        }
        // Search lists folded rows, but not the folds themselves.
        search("start height");
        assert!(rows(SEARCH).iter().any(|r| r.key == "start_height"));
        search("more options");
        assert!(!rows(SEARCH).iter().any(|r| matches!(r.ctl, Ctl::More)));
    }

    #[test]
    fn every_setting_is_on_one_page_of_the_tree() {
        // Every row of the old pages (but their headings and folds) is on
        // exactly one page of the tree, so nothing was lost in moving them.
        let mut on: HashMap<&str, Vec<usize>> = HashMap::new();
        for p in tree::TREE..tree::TREE + tree::PAGES.len() {
            for r in rows(p) {
                if !matches!(r.ctl, Ctl::Heading | Ctl::Open(_)) {
                    on.entry(r.key).or_default().push(p);
                }
            }
        }
        for (s, name) in SECTIONS.iter().enumerate() {
            for r in rows(s) {
                if matches!(r.ctl, Ctl::Heading | Ctl::More) {
                    continue;
                }
                let pages = on.get(r.key).cloned().unwrap_or_default();
                assert_eq!(pages.len(), 1, "{} ({name}) is on {} pages of the tree", r.key, pages.len());
                assert_eq!(tree::home_of(r.key), Some(pages[0]));
            }
        }
        // ...and every row a page names is a real one.
        for (i, g) in tree::PAGES.iter().enumerate() {
            if let tree::Body::Rows(keys) = g.body {
                let named = keys.iter().filter(|k| **k != "@").count();
                let found = rows(tree::TREE + i).iter().filter(|r| !matches!(r.ctl, Ctl::Open(_))).count();
                assert_eq!(named, found, "{} names a row that isn't there", g.key);
            }
        }
    }

    #[test]
    fn every_page_is_reached_from_the_sidebar() {
        let side: Vec<usize> = NAV.iter().filter_map(|n| if let Nav::Page(p) = n { Some(*p) } else { None }).collect();
        assert_eq!(side, tree::sidebar().collect::<Vec<_>>());
        assert!(side.len() <= 9, "the sidebar should stay short");
        for p in tree::TREE..tree::TREE + tree::PAGES.len() {
            let g = tree::get(p).unwrap();
            // Its parent is a page, and lists it.
            if !g.parent.is_empty() {
                let up = tree::parent(p).unwrap_or_else(|| panic!("{}: no page {}", g.key, g.parent));
                assert!(rows(up).iter().any(|r| matches!(r.ctl, Ctl::Open(q) if q == p)), "{} isn't listed", g.key);
            }
            assert!(side.contains(&tree::top(p)));
            assert!(!rows(p).is_empty(), "{} is empty", g.key);
            assert!(!rows(p).iter().any(|r| matches!(r.ctl, Ctl::More)), "{} has a fold", g.key);
            assert_eq!(tree::by_key(g.key), Some(p));
        }
        // Breadcrumbs, and old page numbers (from other code) land on the right pages.
        assert_eq!(tree::trail(tree::NIGHT), "System \u{203a} Display \u{203a} Night light");
        assert_eq!(tree::path(tree::NIGHT), vec![tree::SYSTEM, tree::DISPLAY, tree::NIGHT]);
        assert_eq!(tree::page_for(page::DISPLAY), tree::DISPLAY);
        assert_eq!(tree::page_for(3), tree::TASKBAR);
        assert_eq!(tree::page_for(tree::MOUSE), tree::MOUSE);
        assert_eq!(crate::winset::page_for("ms-settings:mousetouchpad"), Some(tree::MOUSE));
    }

    #[test]
    fn pages_of_the_tree_follow_other_settings() {
        // The taskbar off: only its switch, and no page under it to open.
        assert_eq!(keys(tree::TASKBAR, &[("dock", "false")]), vec!["dock"]);
        assert!(keys(tree::TASKBAR, &[("dock", "true")]).contains(&"pg_taskbar_screens"));
        // Start's sidebar off: nothing to set on the Sidebar page, so no row opens it.
        assert!(!keys(tree::START, &[("start_show_sidebar", "false")]).contains(&"pg_start_sidebar"));
        assert!(keys(tree::START, &[("start_show_sidebar", "true")]).contains(&"pg_start_sidebar"));
        // A switch in a row of pills goes by its own page's conditions.
        let get = |k: &str| if k == "dock" { "false".to_string() } else { Config::default().get(k) };
        assert!(!shown(tree::TASKBAR, "show_clock", &get));
    }

    #[test]
    fn search_results_say_where_they_are() {
        search("lip thickness");
        let found = rows(SEARCH);
        // Listed under where it lives, and that's where clicking it goes.
        assert!(found.iter().any(|r| r.key == "pg_notch_shape" && matches!(r.ctl, Ctl::Heading)));
        let from = FOUND.with(|f| f.borrow().from.iter().find(|(k, _)| *k == "lip_height").map(|&(_, s)| s));
        assert_eq!(from, tree::by_key("pg_notch_shape"));
        // A page's name finds the row that opens it.
        search("other screens");
        assert!(rows(SEARCH).iter().any(|r| matches!(r.ctl, Ctl::Open(p) if Some(p) == tree::by_key("pg_taskbar_screens"))));
    }

    #[test]
    fn setup_has_every_step() {
        for step in 0..SETUP_STEPS {
            assert!(!rows(SETUP + step).is_empty(), "setup step {step} is empty");
        }
        assert!(rows(SETUP).iter().any(|r| r.key == "setup_quick"));
        assert!(rows(SETUP + SETUP_STEPS - 1).iter().any(|r| r.key == "shell_mode"));
        // Every extra it offers is a real feature card.
        for k in library::SETUP_FEATURES {
            assert!(library::feature(k).is_some(), "{k} has no card");
        }
    }

    #[test]
    fn rows_are_placed_one_under_another() {
        let mut fit = Fit { heights: vec![68.0, 46.0, 52.0], ..Fit::default() };
        fit.place();
        assert_eq!(fit.tops, vec![0.0, 68.0 + ROW_GAP, 68.0 + 46.0 + 2.0 * ROW_GAP]);
        assert_eq!(fit.total, 68.0 + 46.0 + 52.0 + 3.0 * ROW_GAP);
    }

    #[test]
    fn home_shows_saved_looks_not_the_built_in_ones() {
        let home = rows(page::HOME);
        assert!(!home.iter().any(|r| matches!(r.ctl, Ctl::Looks(true) | Ctl::Cards(_))));
        assert!(home.iter().any(|r| matches!(r.ctl, Ctl::Looks(false))));
        assert!(home.iter().any(|r| r.key == "setup_again"));
        // The pages come first, the looks after them, not at the top.
        let at = |k: &str| home.iter().position(|r| r.key == k).unwrap();
        assert!(at("home_links") < at("my_looks"));
        // Small looks: six in one row across the widest page.
        let (cols, w) = columns(MAX_CONTENT, LOOK_MIN, 6);
        assert_eq!(cols, library::LOOKS.len());
        assert!(look_pic_h(w) + LOOK_PAD + LOOK_NAME_H < 140.0);
        assert_eq!(mix(Color::white(0.0), Color::white(1.0), 0.5).3, 0.5);
        assert_eq!(smooth(0.0), 0.0);
        assert_eq!(smooth(1.0), 1.0);
    }
}
