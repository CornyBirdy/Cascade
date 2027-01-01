//! The visual side of Cascade's settings: looks (whole setups to apply in
//! one go, built in or saved), the picture pickers (taskbar layout, Start
//! layout, notch, Alt+Tab, corners), the feature cards, and the miniature
//! desktops all of them are drawn with. Everything here only reads settings
//! and returns the `config.ini` values to write: the settings window writes
//! them the same way its switches do.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;

use crate::config::Config;
use crate::cursors::draw::Role;
use crate::gfx::{Align, Color, Fonts, Painter};
use crate::intromath;
use crate::minmath;
use crate::theme;

/// Reads a setting (the settings window's `get`, possibly with a look or a
/// picker's option laid over it).
pub type Get<'a> = &'a dyn Fn(&str) -> String;

// ---------------------------------------------------------------------------
// Looks
// ---------------------------------------------------------------------------

/// The parts a look is made of: applying one, each part can be taken or left.
pub const PARTS: [(&str, &[&str]); 6] = [
    (
        "Glass & colour",
        &[
            "theme",
            "refraction",
            "acrylic",
            "taskbar_corners",
            "taskbar_opacity",
            "start_opacity",
            "theme_edge",
            "accent_glass",
        ],
    ),
    (
        "Taskbar",
        &[
            "taskbar_style",
            "taskbar_align",
            "taskbar_start",
            "dock_autohide",
            "dock_magnify",
            "dock_icon_size",
            "show_search",
            "taskbar_peek",
        ],
    ),
    (
        "Start",
        &[
            "start_position",
            "start_show_pinned",
            "start_show_recent",
            "start_show_all_apps",
            "start_show_sidebar",
            "start_sidebar_compact",
            "start_tools_place",
            "start_order",
        ],
    ),
    (
        "Notch",
        &["notch", "notch_style", "notch_edge", "live_activity", "visualizer", "lip_visualizer", "notch_fullscreen"],
    ),
    // The panel's cards and their sizes too, so a saved look is a widget
    // layout to switch back to.
    (
        "Widgets",
        &["taskbar_left", "taskbar_right", "gpu_temp", "widgets_panel", "widgets_style", "widgets_columns", "world_clocks"],
    ),
    (
        "Windows & motion",
        &[
            "animations",
            "min_animation",
            "min_style",
            "restore_style",
            "snap_animation",
            "popup_animation",
            "task_view_animation",
            "menu_animation",
            "files_animation",
            "wobbly",
            "alt_tab_style",
            "login_animation",
            "login_style",
        ],
    ),
];

/// Every key a look sets, once.
pub fn look_keys() -> impl Iterator<Item = &'static str> {
    PARTS.iter().flat_map(|(_, keys)| keys.iter().copied())
}

/// The `'static` name of a look key (saved looks are read from files).
fn static_key(key: &str) -> Option<&'static str> {
    look_keys().find(|k| *k == key)
}

pub struct Look {
    pub name: &'static str,
    pub about: &'static str,
    /// What it changes from Cascade's defaults; every other look key is its default.
    pub set: &'static [(&'static str, &'static str)],
}

pub const LOOKS: [Look; 6] = [
    Look { name: "Cascade", about: "Acrylic glass, a full-width taskbar and the lip notch. The default.", set: &[] },
    Look {
        name: "Glass dock",
        about: "Liquid Glass, a floating taskbar that magnifies, and a notch that shows what's playing.",
        set: &[
            ("theme", "liquid_glass"),
            ("refraction", "true"),
            ("taskbar_style", "floating"),
            ("dock_magnify", "0.4"),
            ("dock_icon_size", "28"),
            ("start_position", "center"),
            ("start_show_sidebar", "false"),
            ("notch_style", "notch"),
            ("min_style", "mac"),
            ("restore_style", "mac"),
            ("login_style", "lift"),
        ],
    },
    Look {
        name: "Quiet",
        about: "A taskbar that hides until you need it, no widgets, no notch, and less moving about.",
        set: &[
            ("taskbar_corners", "small"),
            ("dock_autohide", "true"),
            ("show_search", "false"),
            ("start_show_recent", "false"),
            ("notch", "false"),
            ("taskbar_left", ""),
            ("taskbar_right", ""),
            ("min_animation", "false"),
            ("login_style", "fade"),
        ],
    },
    Look {
        name: "Classic left",
        about: "Everything on the left as Windows 10 had it, square corners, and Alt+Tab as a list.",
        set: &[
            ("taskbar_corners", "square"),
            ("taskbar_align", "left"),
            ("start_sidebar_compact", "false"),
            ("notch", "false"),
            ("alt_tab_style", "list"),
        ],
    },
    Look {
        name: "Gaming rig",
        about: "CPU, GPU, memory and network on the taskbar, with temperatures, and no notch over games.",
        set: &[
            ("taskbar_left", "weather"),
            ("taskbar_right", "music,cpu,gpu,ram,net,widgets"),
            ("gpu_temp", "true"),
            ("notch_fullscreen", "false"),
            ("wobbly", "false"),
        ],
    },
    Look {
        name: "Playful",
        about: "Glass tinted with your accent colour, a floating dock, a moving lip line and wobbly windows.",
        set: &[
            ("theme", "liquid_glass"),
            ("accent_glass", "true"),
            ("taskbar_style", "floating"),
            ("taskbar_start", "left"),
            ("dock_magnify", "0.6"),
            ("lip_visualizer", "true"),
            ("wobbly", "true"),
            ("login_style", "focus"),
        ],
    },
];

/// Every look key with the value `set` gives it (its default where `set` leaves it).
fn with_defaults(set: &[(&'static str, String)]) -> Vec<(&'static str, String)> {
    let d = Config::default();
    look_keys().map(|k| (k, set.iter().find(|(s, _)| *s == k).map_or_else(|| d.get(k), |(_, v)| v.clone()))).collect()
}

/// A look, built in or saved: its name, what it's about, every look key's value.
pub struct AnyLook {
    pub name: String,
    pub about: String,
    pub values: Vec<(&'static str, String)>,
    /// The file a saved look lives in (none for the built-in ones).
    pub file: Option<PathBuf>,
}

thread_local! {
    static SAVED: RefCell<Option<Vec<AnyLook>>> = const { RefCell::new(None) };
    static ALL: RefCell<Option<Rc<Vec<AnyLook>>>> = const { RefCell::new(None) };
}

fn looks_dir() -> PathBuf {
    crate::config::dir().join("looks")
}

/// The looks saved in the data folder, newest first ("Before …" first of all).
fn read_saved() -> Vec<AnyLook> {
    let mut out: Vec<(std::time::SystemTime, AnyLook)> = Vec::new();
    let Ok(dir) = std::fs::read_dir(looks_dir()) else { return Vec::new() };
    for e in dir.flatten() {
        let path = e.path();
        if path.extension().is_none_or(|x| x != "ini") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        let mut name = String::new();
        let mut set = Vec::new();
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim());
            if k == "name" {
                name = v.to_string();
            } else if let Some(k) = static_key(k) {
                set.push((k, v.to_string()));
            }
        }
        if name.is_empty() || set.is_empty() {
            continue;
        }
        let when = e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
        let before = path.file_stem().is_some_and(|s| s == "before");
        let about =
            if before { "How things were before you last applied a look." } else { "A look you saved." }.to_string();
        out.push((
            if before { std::time::SystemTime::now() } else { when },
            AnyLook { name, about, values: with_defaults(&set), file: Some(path) },
        ));
    }
    out.sort_by_key(|b| std::cmp::Reverse(b.0));
    out.into_iter().map(|(_, l)| l).collect()
}

/// Built-in looks, then saved ones. Kept until the saved ones change (see
/// `forget_saved`): it's asked for on every frame and every pointer move.
pub fn all_looks() -> Rc<Vec<AnyLook>> {
    ALL.with(|a| {
        if let Some(all) = a.borrow().as_ref() {
            return all.clone();
        }
        let mut out: Vec<AnyLook> = LOOKS
            .iter()
            .map(|l| AnyLook {
                name: l.name.to_string(),
                about: l.about.to_string(),
                values: with_defaults(&l.set.iter().map(|&(k, v)| (k, v.to_string())).collect::<Vec<_>>()),
                file: None,
            })
            .collect();
        SAVED.with(|s| {
            let mut s = s.borrow_mut();
            let saved = s.get_or_insert_with(read_saved);
            out.extend(saved.iter().map(|l| AnyLook {
                name: l.name.clone(),
                about: l.about.clone(),
                values: l.values.clone(),
                file: l.file.clone(),
            }));
        });
        let all = Rc::new(out);
        *a.borrow_mut() = Some(all.clone());
        all
    })
}

/// The saved looks changed on disk: read them again next time.
pub fn forget_saved() {
    SAVED.with(|s| *s.borrow_mut() = None);
    ALL.with(|a| *a.borrow_mut() = None);
}

/// Whether two values are the same setting (numbers compare as numbers).
pub fn same(a: &str, b: &str) -> bool {
    match (a.parse::<f32>(), b.parse::<f32>()) {
        (Ok(x), Ok(y)) => (x - y).abs() < 0.001,
        _ => a.trim() == b.trim(),
    }
}

/// Whether the look's values are what's set now.
pub fn in_use(values: &[(&'static str, String)], get: Get) -> bool {
    values.iter().all(|(k, v)| same(&get(k), v))
}

/// Whether part `part` of the look is what's set now.
pub fn part_matches(part: usize, values: &[(&'static str, String)], get: Get) -> bool {
    PARTS[part].1.iter().all(|k| values.iter().find(|(s, _)| s == k).is_none_or(|(_, v)| same(&get(k), v)))
}

/// Whether part `part` was set by hand: it matches neither the defaults nor
/// any built-in look (the Apply box leaves such a part unticked).
pub fn part_hand_set(part: usize, get: Get) -> bool {
    !all_looks().iter().filter(|l| l.file.is_none()).any(|l| part_matches(part, &l.values, get))
}

/// Saves `values` as a look called `name` (in `file`, a name without
/// extension), replacing one there already.
pub fn save(file: &str, name: &str, values: &[(&'static str, String)]) {
    let dir = looks_dir();
    let _ = std::fs::create_dir_all(&dir);
    let mut text = format!("name = {name}\r\n");
    for (k, v) in values {
        text.push_str(&format!("{k} = {v}\r\n"));
    }
    let _ = std::fs::write(dir.join(format!("{file}.ini")), text);
    forget_saved();
}

/// The current setup saved as a new look of your own ("My look 2").
pub fn save_current(get: Get) -> String {
    let saved = SAVED.with(|s| s.borrow_mut().get_or_insert_with(read_saved).len());
    let n = (1..).find(|n| !looks_dir().join(format!("look{n}.ini")).exists()).unwrap_or(saved + 1);
    let name = format!("My look {n}");
    let values: Vec<_> = look_keys().map(|k| (k, get(k))).collect();
    save(&format!("look{n}"), &name, &values);
    name
}

pub fn delete(file: &std::path::Path) {
    let _ = std::fs::remove_file(file);
    forget_saved();
}

/// A few words on what a look does in one part, for the Apply box.
pub fn describe(part: usize, values: &[(&'static str, String)]) -> String {
    let v = |k: &str| values.iter().find(|(s, _)| *s == k).map(|(_, v)| v.as_str()).unwrap_or("");
    let on = |k: &str| v(k) == "true";
    let mut out: Vec<String> = Vec::new();
    match part {
        0 => {
            out.push(if v("theme") == "liquid_glass" { "Liquid Glass" } else { "Acrylic" }.into());
            out.push(format!("{} corners", v("taskbar_corners")));
            if on("accent_glass") {
                out.push("tinted with your accent".into());
            }
        }
        1 => {
            out.push(if v("taskbar_style") == "floating" { "Floating" } else { "Full width" }.into());
            out.push(if v("taskbar_align") == "left" { "left" } else { "centred" }.into());
            if v("taskbar_start") == "left" {
                out.push("Start on its own".into());
            }
            if on("dock_autohide") {
                out.push("hides".into());
            }
            if v("dock_magnify").parse::<f32>().unwrap_or(0.0) > 0.0 {
                out.push("magnifies".into());
            }
            if !on("show_search") {
                out.push("no search box".into());
            }
        }
        2 => {
            out.push(
                match v("start_position") {
                    "center" => "Centred",
                    "left" => "On the left",
                    _ => "Follows the taskbar",
                }
                .into(),
            );
            if !on("start_show_sidebar") {
                out.push("no sidebar".into());
            } else if !on("start_sidebar_compact") {
                out.push("full sidebar".into());
            }
            if !on("start_show_recent") {
                out.push("no recent files".into());
            }
            if !on("start_show_all_apps") {
                out.push("no app list".into());
            }
        }
        3 => {
            if !on("notch") {
                out.push("No notch".into());
            } else {
                out.push(if v("notch_style") == "lip" { "The lip" } else { "Notch" }.into());
                if v("notch_edge") != "top" {
                    out.push(format!("on the {}", v("notch_edge")));
                }
                if on("live_activity") {
                    out.push("live activity".into());
                }
                if on("lip_visualizer") && v("notch_style") == "lip" {
                    out.push("moving line".into());
                }
            }
        }
        4 => {
            let names: Vec<String> = format!("{},{}", v("taskbar_left"), v("taskbar_right"))
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "widgets")
                .map(|s| match s {
                    "ram" => "memory".to_string(),
                    "net" => "network".to_string(),
                    "cpu" | "gpu" => s.to_uppercase(),
                    _ => s.to_string(),
                })
                .collect();
            out.push(if names.is_empty() { "No widgets".to_string() } else { names.join(", ") });
            let cards = v("widgets_panel").split(',').filter(|c| !c.trim().is_empty()).count();
            out.push(match cards {
                0 => "an empty panel".to_string(),
                1 => "1 panel card".to_string(),
                n => format!("{n} panel cards"),
            });
        }
        _ => {
            if !on("animations") {
                out.push("No animations".into());
            } else {
                let off: Vec<&str> = [
                    ("min_animation", "minimise"),
                    ("snap_animation", "snap"),
                    ("popup_animation", "pop-ups"),
                    ("task_view_animation", "Task View"),
                    ("menu_animation", "menus"),
                    ("files_animation", "Files"),
                ]
                .iter()
                .filter(|(k, _)| !on(k))
                .map(|(_, n)| *n)
                .collect();
                out.push(if off.is_empty() {
                    "All animations".to_string()
                } else {
                    format!("No {} animation", off.join(" or "))
                });
            }
            if on("animations") && on("min_animation") {
                match (v("min_style") == "mac", v("restore_style") == "mac") {
                    (true, true) => out.push("Mac genie".into()),
                    (true, false) => out.push("Mac genie minimise".into()),
                    (false, true) => out.push("Mac genie restore".into()),
                    _ => {}
                }
            }
            if on("wobbly") {
                out.push("wobbly windows".into());
            }
            if on("animations") && on("login_animation") && v("login_style") != "rise" {
                out.push(format!("signs in with {}", v("login_style")));
            }
            out.push(format!("Alt+Tab as {}", v("alt_tab_style")));
        }
    }
    let mut s = out.join(", ");
    if let Some(c) = s.get(0..1) {
        s = c.to_uppercase() + &s[1..];
    }
    s
}

// ---------------------------------------------------------------------------
// Picture pickers
// ---------------------------------------------------------------------------

/// A choice made from drawn pictures. Each option is the values it sets;
/// the one whose values are all set now is shown picked.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Picker {
    TaskbarLayout,
    StartLayout,
    NotchShape,
    AltTab,
    Corners,
    /// How windows minimise: Windows' or the Mac's (see `minmath`).
    MinStyle,
    /// How they come back.
    RestoreStyle,
    /// How Cascade comes in after signing in (see `intromath`).
    LoginStyle,
    /// The clock on Cascade's lock.
    LockClock,
    /// The mouse pointer's shape (see `cursors`), and its colour.
    Pointer,
    PointerColour,
}

pub type Opt = (&'static str, &'static [(&'static str, &'static str)]);

impl Picker {
    pub fn options(self) -> &'static [Opt] {
        match self {
            Picker::TaskbarLayout => &[
                (
                    "Full, centred",
                    &[("taskbar_style", "full"), ("taskbar_align", "center"), ("taskbar_start", "with_apps")],
                ),
                ("Full, left", &[("taskbar_style", "full"), ("taskbar_align", "left"), ("taskbar_start", "with_apps")]),
                (
                    "Full, Start alone",
                    &[("taskbar_style", "full"), ("taskbar_align", "center"), ("taskbar_start", "left")],
                ),
                (
                    "Floating",
                    &[("taskbar_style", "floating"), ("taskbar_align", "center"), ("taskbar_start", "with_apps")],
                ),
                (
                    "Floating, Start alone",
                    &[("taskbar_style", "floating"), ("taskbar_align", "center"), ("taskbar_start", "left")],
                ),
            ],
            Picker::StartLayout => &[
                (
                    "Slim sidebar",
                    &[
                        ("start_show_pinned", "true"),
                        ("start_show_recent", "true"),
                        ("start_show_all_apps", "true"),
                        ("start_show_sidebar", "true"),
                        ("start_sidebar_compact", "true"),
                    ],
                ),
                (
                    "Full sidebar",
                    &[
                        ("start_show_pinned", "true"),
                        ("start_show_recent", "true"),
                        ("start_show_all_apps", "true"),
                        ("start_show_sidebar", "true"),
                        ("start_sidebar_compact", "false"),
                    ],
                ),
                (
                    "No sidebar",
                    &[
                        ("start_show_pinned", "true"),
                        ("start_show_recent", "true"),
                        ("start_show_all_apps", "true"),
                        ("start_show_sidebar", "false"),
                    ],
                ),
                (
                    "Pinned only",
                    &[
                        ("start_show_pinned", "true"),
                        ("start_show_recent", "false"),
                        ("start_show_all_apps", "false"),
                        ("start_show_sidebar", "false"),
                    ],
                ),
                (
                    "App list",
                    &[
                        ("start_show_pinned", "false"),
                        ("start_show_recent", "false"),
                        ("start_show_all_apps", "true"),
                        ("start_show_sidebar", "false"),
                    ],
                ),
            ],
            Picker::NotchShape => &[
                ("Lip, top", &[("notch_style", "lip"), ("notch_edge", "top")]),
                ("Notch, top", &[("notch_style", "notch"), ("notch_edge", "top")]),
                ("Lip, bottom", &[("notch_style", "lip"), ("notch_edge", "bottom")]),
                ("Notch, bottom", &[("notch_style", "notch"), ("notch_edge", "bottom")]),
                ("Lip, left", &[("notch_style", "lip"), ("notch_edge", "left")]),
            ],
            Picker::AltTab => &[
                ("Cards", &[("alt_tab_style", "cards")]),
                ("Large", &[("alt_tab_style", "large")]),
                ("Icons", &[("alt_tab_style", "icons")]),
                ("List", &[("alt_tab_style", "list")]),
            ],
            Picker::Corners => &[
                ("Round", &[("taskbar_corners", "round")]),
                ("Small", &[("taskbar_corners", "small")]),
                ("Square", &[("taskbar_corners", "square")]),
            ],
            Picker::MinStyle => &[("Windows", &[("min_style", "windows")]), ("Mac", &[("min_style", "mac")])],
            Picker::RestoreStyle => {
                &[("Windows", &[("restore_style", "windows")]), ("Mac", &[("restore_style", "mac")])]
            }
            Picker::LoginStyle => &[
                ("Rise", &[("login_style", "rise")]),
                ("Focus", &[("login_style", "focus")]),
                ("Lift", &[("login_style", "lift")]),
                ("Fade", &[("login_style", "fade")]),
            ],
            Picker::LockClock => &[
                ("Centre", &[("lock_clock", "centre")]),
                ("Stacked", &[("lock_clock", "stacked")]),
                ("Corner", &[("lock_clock", "corner")]),
                ("No clock", &[("lock_clock", "off")]),
            ],
            Picker::Pointer => &[
                ("Windows", &[("cursor_style", "windows")]),
                ("Rounded", &[("cursor_style", "rounded")]),
                ("Soft", &[("cursor_style", "soft")]),
                ("Sharp", &[("cursor_style", "sharp")]),
                ("Dot", &[("cursor_style", "dot")]),
            ],
            Picker::PointerColour => &[
                ("Dark", &[("cursor_colour", "dark")]),
                ("Light", &[("cursor_colour", "light")]),
                ("Accent", &[("cursor_colour", "accent")]),
                ("Your own", &[("cursor_colour", "custom")]),
            ],
        }
    }

    /// The tiles' height for their width (wide pictures for the taskbar).
    pub fn aspect(self) -> f32 {
        match self {
            Picker::TaskbarLayout => 0.42,
            Picker::StartLayout => 0.78,
            _ => 0.62,
        }
    }

    /// The option set now, if one is.
    pub fn picked(self, get: Get) -> Option<usize> {
        self.options().iter().position(|(_, set)| set.iter().all(|(k, v)| same(&get(k), v)))
    }

    /// Whether its pictures move (and are played while the pointer's on one).
    pub fn moves(self) -> bool {
        matches!(self, Picker::MinStyle | Picker::RestoreStyle | Picker::LoginStyle)
    }

    /// Draws option `k` in (x, y, w, h), `t` (0 to 1) through its
    /// animation if it has one (0: still).
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        self,
        p: &Painter,
        k: usize,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        t: f32,
        get: Get,
        wall: Option<&ID2D1Bitmap>,
    ) {
        let set = self.options()[k].1;
        let over = |key: &str| set.iter().find(|(s, _)| *s == key).map_or_else(|| get(key), |(_, v)| v.to_string());
        match self {
            Picker::TaskbarLayout => {
                desk(p, x, y, w, h, &over, &Desk { wall, windows: false, start: false, bar: 2.2, ..Desk::default() })
            }
            Picker::StartLayout => {
                wallpaper(p, x, y, w, h, wall, 2);
                let (pw, ph) = (w * 0.62, h * 0.8);
                start_panel(p, x + (w - pw) / 2.0, y + (h - ph) / 2.0, pw, ph, &over);
            }
            Picker::NotchShape => {
                wallpaper(p, x, y, w, h, wall, 4);
                notch(p, x, y, w, h, &over, 2.2);
            }
            Picker::AltTab => {
                wallpaper(p, x, y, w, h, wall, 3);
                switcher(p, x, y, w, h, &over);
            }
            Picker::Corners => {
                wallpaper(p, x, y, w, h, wall, 1);
                let r = match over("taskbar_corners").as_str() {
                    "square" => 0.0,
                    "small" => 3.0,
                    _ => 9.0,
                };
                glass_panel(p, x + w * 0.18, y + h * 0.2, w * 0.64, h * 0.6, r, &over);
            }
            Picker::MinStyle | Picker::RestoreStyle => {
                let into = self == Picker::MinStyle;
                let style = minmath::Style::parse(&over(if into { "min_style" } else { "restore_style" }));
                // Still: caught part way, so the two tell apart at a glance.
                let k = if t == 0.0 { 0.45 } else { minimise_demo_k(t, into) };
                minimise_scene(p, x, y, w, h, get, wall, 5, style, into, k);
            }
            Picker::LoginStyle => {
                let style = intromath::Style::parse(&over("login_style"));
                login_scene(p, x, y, w, h, get, wall, 2, style, login_demo_secs(t));
            }
            Picker::LockClock => {
                let clock = intromath::Clock::parse(&over("lock_clock"));
                lock_scene(p, x, y, w, h, wall, 2, clock, 0.0);
            }
            Picker::Pointer | Picker::PointerColour => {
                wallpaper(p, x, y, w, h, wall, 2);
                let s = (h * 0.52).min(44.0);
                pointer(p, Role::Arrow, &[(x + w * 0.33, y + h / 2.0)], s, &over);
                pointer(p, Role::Hand, &[(x + w * 0.67, y + h / 2.0)], s, &over);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Cards (features, motion)
// ---------------------------------------------------------------------------

/// The picture on a card.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Art {
    Drag,
    Snap,
    Wobble,
    Minimise,
    Menu,
    Switcher,
    Desktops,
    Clipboard,
    Taskbar,
    Start,
    Search,
    Peek,
    Notch,
    Live,
    Mixer,
    Weather,
    Panel,
    Folder,
    Duck,
    Share,
    Pen,
    Screens,
    Popup,
    /// Signing in: the taskbar, notch and icons coming in.
    Login,
    /// Files: a row lighting up under the pointer, and the list scrolling.
    Files,
    /// Task View: the windows flying into their cards, and back.
    TaskView,
    /// Draw on screen: a window with a circle and an arrow drawn over it.
    Draw,
    /// Game clips: a game's picture with a clip being saved off it.
    Clips,
}

pub struct Card {
    /// The setting it switches (or, with `on` empty, the button it presses).
    pub key: &'static str,
    pub on: &'static str,
    pub off: &'static str,
    pub name: &'static str,
    pub desc: &'static str,
    /// What a feature is filed under (a place in `cascade_manifest::TAGS`).
    pub tag: usize,
    pub badges: &'static [&'static str],
    /// The page with its settings (Options).
    pub page: usize,
    pub art: Art,
}

const fn card(
    key: &'static str,
    name: &'static str,
    desc: &'static str,
    tag: usize,
    badges: &'static [&'static str],
    page: usize,
    art: Art,
) -> Card {
    Card { key, on: "true", off: "false", name, desc, tag, badges, page, art }
}

use crate::settings::page;

pub const FEATURES: [Card; 22] = [
    card(
        "super_drag",
        "Super drag",
        "Hold the Win key and drag a window by any part of it.",
        0,
        &[],
        page::KEYS,
        Art::Drag,
    ),
    card(
        "snap_drag",
        "Snap by dragging",
        "Drag a window to an edge for a half, a corner for a quarter, the top to maximise.",
        0,
        &[],
        page::KEYS,
        Art::Snap,
    ),
    card("wobbly", "Wobbly windows", "Windows bend like jelly while you drag them.", 0, &[], page::MOTION, Art::Wobble),
    card(
        "alt_tab",
        "Alt+Tab switcher",
        "Cascade's own, with live previews of every window.",
        0,
        &[],
        page::KEYS,
        Art::Switcher,
    ),
    card(
        "shortcut_win_tab",
        "Task View",
        "Win+Tab shows this desktop's windows and your virtual desktops.",
        0,
        &[],
        page::KEYS,
        Art::Desktops,
    ),
    card(
        "desktop_osd",
        "Desktop switch pop-up",
        "Your desktops pop out of the notch as you switch between them.",
        0,
        &[],
        page::MOTION,
        Art::Popup,
    ),
    card("dock", "Cascade taskbar", "Cascade's own taskbar in place of Windows' one.", 1, &[], 3, Art::Taskbar),
    card(
        "launcher",
        "Cascade Start menu",
        "Pinned apps, recent files and every app, on the Win key.",
        1,
        &[],
        4,
        Art::Start,
    ),
    card(
        "file_index",
        "Instant file search",
        "Any file or folder on your drives, found as you type in Start.",
        1,
        &["About 45 MB per million files", "Asks permission once"],
        4,
        Art::Search,
    ),
    card(
        "taskbar_peek",
        "Peek at windows",
        "Rest on a window's preview and the other windows turn to glass.",
        1,
        &[],
        3,
        Art::Peek,
    ),
    card(
        "notch",
        "The notch",
        "An island at the top of the screen for music, timers and pop-ups.",
        2,
        &[],
        2,
        Art::Notch,
    ),
    card(
        "live_activity",
        "Live activity",
        "The closed notch shows the album art, or the focus timer, while they run.",
        2,
        &[],
        2,
        Art::Live,
    ),
    card(
        "controls_mixer",
        "Volume mixer",
        "Each app playing sound gets its own volume in the notch's Controls.",
        2,
        &[],
        2,
        Art::Mixer,
    ),
    card("weather", "Weather", "On the taskbar, and in the notch when nothing is playing.", 3, &[], 6, Art::Weather),
    card(
        "shortcut_win_n",
        "Widgets panel",
        "Win+N opens your notifications, calendar, music and the PC's stats.",
        3,
        &[],
        page::KEYS,
        Art::Panel,
    ),
    card(
        "shortcut_win_v",
        "Clipboard history",
        "Win+V shows what you copied, by the text cursor. Pins and all.",
        3,
        &[],
        page::KEYS,
        Art::Clipboard,
    ),
    card(
        "annotate",
        "Draw on screen",
        "Hold Alt+Q and draw over anything with the mouse. Let go and it's gone.",
        3,
        &[],
        page::KEYS,
        Art::Draw,
    ),
    Card {
        key: "file_manager",
        on: "cascade",
        off: "explorer",
        name: "Cascade Files",
        desc: "Folders open in Files: tabs, instant search, no Explorer needed.",
        tag: 3,
        badges: &[],
        page: page::APPS,
        art: Art::Folder,
    },
    card(
        "ducker",
        "Auto ducker",
        "While one app is talking (Discord, say), the others turn down.",
        4,
        &[],
        page::SOUND,
        Art::Duck,
    ),
    card(
        "quickshare",
        "Quick Share",
        "Send files to and from Android phones and PCs nearby.",
        6,
        &["Uses your Wi-Fi"],
        page::DEVICES,
        Art::Share,
    ),
    card(
        "tablet",
        "Pen tablet driver",
        "A driver for 10moon, Vinsa and similar tablets, with pressure.",
        4,
        &[],
        page::DEVICES,
        Art::Pen,
    ),
    card(
        "mouse_match",
        "Pointer across screens",
        "The pointer keeps its height when it crosses screens of different sizes.",
        4,
        &[],
        page::DISPLAY,
        Art::Screens,
    ),
];

/// The animations, as cards on the Motion page.
pub const MOTION: [Card; 8] = [
    card(
        "min_animation",
        "Minimise",
        "Windows go into their taskbar button, and come back out of it.",
        0,
        &[],
        page::MOTION,
        Art::Minimise,
    ),
    card(
        "snap_animation",
        "Snap",
        "Snapped windows glide into place, by dragging or with Win+arrows.",
        0,
        &[],
        page::MOTION,
        Art::Snap,
    ),
    card(
        "popup_animation",
        "Pop-ups",
        "Snap layouts, notifications and the desktop switch grow out like the notch's pop-ups.",
        0,
        &[],
        page::MOTION,
        Art::Notch,
    ),
    card(
        "task_view_animation",
        "Task View",
        "Win+Tab: the windows fly out of their places into Task View, and back when you pick one.",
        0,
        &[],
        page::MOTION,
        Art::TaskView,
    ),
    card(
        "menu_animation",
        "Menus",
        "Menus fade and slide in, and their highlight glides.",
        0,
        &[],
        page::MOTION,
        Art::Menu,
    ),
    card(
        "files_animation",
        "Files",
        "Rows and tiles light up gently under the pointer, and the list scrolls smoothly.",
        0,
        &[],
        page::MOTION,
        Art::Files,
    ),
    card("wobbly", "Wobbly windows", "Windows bend like jelly while you drag them.", 0, &[], page::MOTION, Art::Wobble),
    card(
        "login_animation",
        "Signing in",
        "The taskbar, notch and desktop icons come in when you sign in or unlock.",
        0,
        &[],
        page::MOTION,
        Art::Login,
    ),
];

/// A feature's glyph in Settings' Features, by its picture (0: the drawn
/// one of the page its settings are on, as the taskbar's, Start's and the notch's are).
pub fn glyph(a: Art) -> u32 {
    match a {
        Art::Taskbar | Art::Start | Art::Notch => 0,
        Art::Drag => 0xE7C2,
        Art::Snap => 0xE740,
        Art::Switcher => 0xE8AB,
        Art::Desktops | Art::TaskView => 0xE7C4,
        Art::Popup => 0xE8A7,
        Art::Search => 0xE721,
        Art::Peek => 0xE7B3,
        Art::Live => 0xE8D6,
        Art::Mixer => 0xE9E9,
        Art::Weather => 0xE753,
        Art::Panel => 0xE8A9,
        Art::Clipboard => 0xE77F,
        Art::Folder => 0xE8B7,
        Art::Duck => 0xE767,
        Art::Share => 0xE72D,
        Art::Pen => 0xEDC6,
        Art::Draw => 0xE70F,
        Art::Screens => 0xE7F4,
        _ => 0xE768,
    }
}

/// The features first-run setup offers.
pub const SETUP_FEATURES: [&str; 8] =
    ["notch", "shortcut_win_n", "alt_tab", "super_drag", "snap_drag", "shortcut_win_v", "file_manager", "file_index"];

impl Card {
    pub fn is_on(&self, get: Get) -> bool {
        !self.on.is_empty() && get(self.key) == self.on
    }

    /// The value a click sets (none for a button card).
    pub fn flipped(&self, get: Get) -> Option<String> {
        (!self.on.is_empty()).then(|| if self.is_on(get) { self.off } else { self.on }.to_string())
    }
}

pub fn feature(key: &str) -> Option<&'static Card> {
    FEATURES.iter().find(|c| c.key == key)
}

// ---------------------------------------------------------------------------
// Drawing
// ---------------------------------------------------------------------------

/// The wallpaper, small, for the miniatures: made on a thread the first
/// time it's asked for.
type Wall = (u32, u32, Vec<u8>);
static WALL: std::sync::Mutex<Option<Wall>> = std::sync::Mutex::new(None);
static WALL_PENDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The wallpaper as a bitmap for `p` (none until it has been read; `redraw`
/// is then sent a repaint).
pub fn wall_bitmap(p: &Painter, redraw: windows::Win32::Foundation::HWND) -> Option<ID2D1Bitmap> {
    let done = WALL.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((w, h, px)) = done.as_ref() {
        return p.bitmap(*w, *h, px);
    }
    drop(done);
    if !WALL_PENDING.swap(true, std::sync::atomic::Ordering::AcqRel) {
        let hwnd = redraw.0 as isize;
        std::thread::spawn(move || {
            let (w, h) = (256, 144);
            if let Some(px) = crate::wallpaper::thumbnail(w, h) {
                *WALL.lock().unwrap_or_else(|e| e.into_inner()) = Some((w as u32, h as u32, px));
            }
            unsafe {
                let _ = windows::Win32::Graphics::Gdi::InvalidateRect(
                    Some(windows::Win32::Foundation::HWND(hwnd as *mut _)),
                    None,
                    false,
                );
            }
        });
    }
    None
}

/// What a miniature desktop shows.
pub struct Desk<'a> {
    pub wall: Option<&'a ID2D1Bitmap>,
    pub windows: bool,
    /// The Start menu, open.
    pub start: bool,
    /// How much taller than life the taskbar is drawn (so it reads in a small picture).
    pub bar: f32,
    /// Colours for the wallpaper while the real one isn't there.
    pub tone: usize,
    /// Wobbling windows: how far through a wobble (0 still).
    pub wobble: f32,
}

impl Default for Desk<'_> {
    fn default() -> Self {
        Desk { wall: None, windows: true, start: false, bar: 1.0, tone: 0, wobble: 0.0 }
    }
}

const TONES: [[(f32, f32, f32); 2]; 6] = [
    [(0.29, 0.50, 0.71), (0.05, 0.09, 0.15)],
    [(0.91, 0.66, 0.42), (0.23, 0.12, 0.17)],
    [(0.31, 0.64, 0.56), (0.04, 0.13, 0.14)],
    [(0.24, 0.26, 0.31), (0.08, 0.09, 0.11)],
    [(0.61, 0.75, 0.85), (0.11, 0.18, 0.25)],
    [(0.85, 0.44, 0.55), (0.11, 0.08, 0.19)],
];

/// A wallpaper filling (x, y, w, h): the real one if it's there, else a soft glow.
pub fn wallpaper(p: &Painter, x: f32, y: f32, w: f32, h: f32, wall: Option<&ID2D1Bitmap>, tone: usize) {
    if let Some(b) = wall {
        p.clip(x, y, w, h);
        // Cover the box, keeping the picture's shape (16:9).
        let s = (w / 256.0).max(h / 144.0);
        let (bw, bh) = (256.0 * s, 144.0 * s);
        p.image(b, x + (w - bw) / 2.0, y + (h - bh) / 2.0, bw, bh, 1.0);
        p.unclip();
        return;
    }
    let [(r0, g0, b0), (r1, g1, b1)] = TONES[tone % TONES.len()];
    p.rrect(x, y, w, h, 0.0, Color(r1, g1, b1, 1.0));
    if let Some(b) = p.elliptic(
        x + w * 0.3,
        y + h * 0.25,
        w * 0.9,
        h * 1.1,
        &[(0.0, Color(r0, g0, b0, 1.0)), (1.0, Color(r1, g1, b1, 0.0))],
    ) {
        p.fill_rrect_with(x, y, w, h, 0.0, &b);
    }
}

/// A mouse pointer as the settings `get` gives have it, in a box of `s` round each of `at`.
pub fn pointer(p: &Painter, role: Role, at: &[(f32, f32)], s: f32, get: Get) {
    // Drawn at the size it's shown, so it's as sharp as the real one.
    let n = (s * p.scale()).round().max(1.0) as usize;
    let Some(px) = crate::cursors::preview(role, n, get) else { return };
    let Some(b) = p.bitmap(n as u32, n as u32, &px) else { return };
    for (cx, cy) in at {
        p.image_px(&b, cx - s / 2.0, cy - s / 2.0, 1.0);
    }
}

/// The glass as the setting `get` gives it, over (x, y, w, h).
pub fn glass_panel(p: &Painter, x: f32, y: f32, w: f32, h: f32, r: f32, get: Get) {
    let accent = theme::accent();
    if get("theme") == "liquid_glass" {
        let fill = if get("accent_glass") == "true" { accent.alpha(0.30) } else { Color::white(0.15) };
        p.rrect(x, y, w, h, r, fill);
        p.stroke_rrect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, r, Color::white(0.42), 1.0);
        p.line(x + r.max(2.0), y + 1.2, x + w * 0.5, y + 1.2, Color::white(0.55), 1.0);
    } else {
        let fill = if get("accent_glass") == "true" {
            Color(accent.0 * 0.35 + 0.08, accent.1 * 0.35 + 0.08, accent.2 * 0.35 + 0.08, 0.92)
        } else {
            Color(0.13, 0.13, 0.14, 0.92)
        };
        p.rrect(x, y, w, h, r, fill);
        p.stroke_rrect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, r, Color::white(0.08), 1.0);
        p.line(x + r.max(1.0), y + 0.8, x + w - r.max(1.0), y + 0.8, Color::white(0.14), 1.0);
    }
}

/// The corner radius the setting gives, for a shape `size` high.
fn corner(get: Get, size: f32) -> f32 {
    match get("taskbar_corners").as_str() {
        "square" => 0.0,
        "small" => (size * 0.18).min(3.0),
        _ => (size * 0.42).min(8.0),
    }
}

const ICONS: [Color; 6] = [
    Color(0.36, 0.66, 0.94, 1.0),
    Color(0.95, 0.70, 0.24, 1.0),
    Color(0.42, 0.81, 0.50, 1.0),
    Color(0.89, 0.42, 0.42, 1.0),
    Color(0.70, 0.55, 0.95, 1.0),
    Color(0.87, 0.89, 0.92, 1.0),
];

/// A window in a miniature: a dark body with a title bar.
/// How far into its button a demo window is (0 out, 1 in), `t` through a
/// demo of going in (`into`) or coming out: still a moment, then the move.
fn minimise_demo_k(t: f32, into: bool) -> f32 {
    let m = ((t - 0.15) / 0.6).clamp(0.0, 1.0);
    if into {
        m
    } else {
        1.0 - m
    }
}

/// A desktop with one window `k` of the way into its taskbar button (0 out,
/// 1 in), going in (`into`) or coming out, in `style`: the very shapes the
/// real animation draws (`minmath`), so the picture can't promise one thing
/// and the screen do another.
#[allow(clippy::too_many_arguments)]
fn minimise_scene(
    p: &Painter,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    get: Get,
    wall: Option<&ID2D1Bitmap>,
    tone: usize,
    style: minmath::Style,
    into: bool,
    k: f32,
) {
    let over = |key: &str| match key {
        "dock_autohide" => "false".to_string(),
        "dock" => "false".to_string(),
        _ => get(key),
    };
    desk(p, x, y, w, h, &over, &Desk { wall, tone, windows: false, ..Desk::default() });
    let shown = |key: &str| if key == "dock_autohide" { "false".to_string() } else { get(key) };
    let icon = taskbar(p, x, y, w, h, &shown, 1.6);
    let place = minmath::Rect::new(x + w * 0.24, y + h * 0.1, x + w * 0.76, y + h * 0.66);
    let button = icon.map_or_else(
        || minmath::Rect::new(x + w * 0.47, y + h * 0.9, x + w * 0.53, y + h * 0.98),
        |(ix, iy, s)| minmath::Rect::new(ix, iy, ix + s, iy + s),
    );
    if k >= 1.0 {
        return;
    }
    match style {
        minmath::Style::Windows => {
            // Its time runs from where it starts: the window going in, the button coming out.
            let t = if into { k } else { 1.0 - k };
            let (r, o) = minmath::windows(place, button, into, t);
            window(p, r.l, r.t, r.w(), r.h(), o);
        }
        minmath::Style::Mac => {
            let (strips, o) = minmath::genie(place, button, minmath::Edge::Bottom, k, 48);
            genie_window(p, &strips, o);
        }
    }
}

/// A window drawn slice by slice (the genie): `window`'s look, bent.
fn genie_window(p: &Painter, strips: &[minmath::Strip], alpha: f32) {
    let body = Color(0.12, 0.12, 0.14, 0.95 * alpha);
    let title = Color(0.2, 0.2, 0.23, alpha);
    let ink = Color::white(0.12 * alpha);
    // The title bar's share of the window, and its lines of text (as `window` draws them).
    let lines: [(f32, f32); 3] = [(0.24, 0.70), (0.38, 0.55), (0.52, 0.40)];
    for s in strips {
        let d = s.dst;
        p.rrect(d.l, d.t, d.w(), d.h() + 0.6, 0.0, if s.from < 0.1 { title } else { body });
        let span = (s.to - s.from).max(1e-4);
        for (at, len) in lines {
            let (a, b) = (at, at + 0.05);
            let (lo, hi) = (a.max(s.from), b.min(s.to));
            if hi > lo {
                let y0 = d.t + d.h() * (lo - s.from) / span;
                let y1 = d.t + d.h() * (hi - s.from) / span;
                p.rrect(d.l + d.w() * 0.08, y0, d.w() * len, (y1 - y0).max(0.5), 0.0, ink);
            }
        }
    }
}

fn window(p: &Painter, x: f32, y: f32, w: f32, h: f32, alpha: f32) {
    let r = (h * 0.04).clamp(1.0, 4.0);
    p.rrect(x, y, w, h, r, Color(0.12, 0.12, 0.14, 0.95 * alpha));
    p.rrect(x, y, w, (h * 0.1).max(3.0), r, Color(0.2, 0.2, 0.23, alpha));
    p.stroke_rrect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, r, Color::white(0.07 * alpha), 1.0);
    for i in 0..3 {
        let ly = y + h * (0.24 + 0.14 * i as f32);
        p.rrect(x + w * 0.08, ly, w * (0.7 - 0.15 * i as f32), (h * 0.05).max(1.5), 1.0, Color::white(0.12 * alpha));
    }
}

/// The Start button: Cascade's accent, four panes.
fn start_button(p: &Painter, cx: f32, cy: f32, s: f32) {
    let a = theme::accent();
    let g = s * 0.1;
    let q = (s - g) / 2.0;
    for (ox, oy) in [(0.0, 0.0), (q + g, 0.0), (0.0, q + g), (q + g, q + g)] {
        p.rrect(cx - s / 2.0 + ox, cy - s / 2.0 + oy, q, q, q * 0.25, a);
    }
}

/// A miniature desktop with Cascade set up as `get` says.
pub fn desk(p: &Painter, x: f32, y: f32, w: f32, h: f32, get: Get, o: &Desk) {
    p.clip(x, y, w, h);
    wallpaper(p, x, y, w, h, o.wall, o.tone);
    if o.windows {
        let lean = (o.wobble * std::f32::consts::TAU * 2.0).sin() * (1.0 - o.wobble) * w * 0.03;
        window(p, x + w * 0.12 + lean * 0.5, y + h * 0.12, w * 0.44, h * 0.56, 1.0);
        window(p, x + w * 0.44, y + h * 0.24, w * 0.40, h * 0.46, 0.96);
    }
    if get("notch") == "true" {
        notch(p, x, y, w, h, get, 1.0);
    }
    taskbar(p, x, y, w, h, get, o.bar);
    if o.start && get("launcher") == "true" {
        let (pw, ph) = (w * 0.36, h * 0.58);
        let left = match get("start_position").as_str() {
            "left" => true,
            "center" => false,
            _ => get("taskbar_align") == "left" || get("taskbar_start") == "left",
        };
        let px = if left { x + w * 0.02 } else { x + (w - pw) / 2.0 };
        start_panel(p, px, y + h - ph - h * 0.14, pw, ph, get);
    }
    p.unclip();
}

/// The taskbar of a miniature desktop, as `get` sets it up. Where its first
/// app's icon is (x, y, size), the one with a window open, if it's shown.
pub fn taskbar(p: &Painter, x: f32, y: f32, w: f32, h: f32, get: Get, scale: f32) -> Option<(f32, f32, f32)> {
    if get("dock") == "false" {
        return None;
    }
    if get("dock_autohide") == "true" {
        // Hidden: only a hint of where it comes from.
        p.rrect(x + w * 0.3, y + h - 2.0, w * 0.4, 2.0, 1.0, Color::white(0.4));
        return None;
    }
    let bh = (h * 0.085 * scale).max(8.0);
    let icon = bh * 0.56 * (get("dock_icon_size").parse::<f32>().unwrap_or(24.0) / 24.0).clamp(0.75, 1.4);
    let gap = icon * 0.42;
    let floating = get("taskbar_style") == "floating";
    let start_alone = get("taskbar_start") == "left";
    let left = get("taskbar_align") == "left";
    let search = get("show_search") == "true";
    let magnify = get("dock_magnify").parse::<f32>().unwrap_or(0.0);
    let widgets = |k: &str| get(k).split(',').filter(|s| !s.trim().is_empty() && s.trim() != "widgets").count();
    let (wl, wr) = (widgets("taskbar_left"), widgets("taskbar_right"));
    let apps = 5;
    let search_w = if search { icon * 3.2 } else { 0.0 };
    let group = |with_start: bool| {
        (if with_start { icon + gap } else { 0.0 })
            + search_w
            + if search { gap } else { 0.0 }
            + apps as f32 * (icon + gap)
            - gap
    };
    let draw_group = |gx: f32, cy: f32, with_start: bool| {
        let mut first = None;
        let mut ix = gx;
        if with_start {
            start_button(p, ix + icon / 2.0, cy, icon * 0.86);
            ix += icon + gap;
        }
        if search {
            p.rrect(ix, cy - icon * 0.36, search_w, icon * 0.72, icon * 0.36, Color::white(0.14));
            ix += search_w + gap;
        }
        for (k, c) in ICONS.iter().take(apps).enumerate() {
            let grow = if k == 2 { 1.0 + magnify * 0.5 } else { 1.0 };
            let s = icon * grow;
            p.rrect(ix + (icon - s) / 2.0, cy - s / 2.0 - (s - icon) * 0.5, s, s, s * 0.24, *c);
            if k == 0 {
                p.rrect(ix + icon * 0.3, cy + icon * 0.62, icon * 0.4, (bh * 0.05).max(1.2), 1.0, theme::accent());
                first = Some((ix, cy - icon / 2.0, icon));
            }
            ix += icon + gap;
        }
        first
    };
    let pill = |px: f32, cy: f32| p.rrect(px, cy - icon * 0.3, icon * 1.4, icon * 0.6, icon * 0.15, Color::white(0.2));
    let clock = |px: f32, cy: f32| {
        p.rrect(px, cy - icon * 0.32, icon * 1.3, icon * 0.22, 1.0, Color::white(0.6));
        p.rrect(px + icon * 0.2, cy + icon * 0.08, icon * 0.9, icon * 0.18, 1.0, Color::white(0.35));
    };
    let r = corner(get, bh);
    if floating {
        let margin = bh * 0.3;
        let by = y + h - bh - margin;
        let cy = by + bh / 2.0;
        let gw = group(!start_alone) + bh * 0.5;
        let gx = if left {
            x + margin + if start_alone || wl > 0 { bh * 1.3 + wl as f32 * icon * 1.6 } else { 0.0 }
        } else {
            x + (w - gw) / 2.0
        };
        glass_panel(p, gx, by, gw, bh, r, get);
        let first = draw_group(gx + bh * 0.25, cy, !start_alone);
        if start_alone || wl > 0 {
            let lw = (if start_alone { bh } else { 0.0 }) + wl as f32 * icon * 1.6 + bh * 0.2;
            glass_panel(p, x + margin, by, lw.max(bh), bh, r, get);
            let mut lx = x + margin + bh * 0.1;
            if start_alone {
                start_button(p, lx + bh * 0.4, cy, icon * 0.86);
                lx += bh * 0.9;
            }
            for _ in 0..wl {
                pill(lx, cy);
                lx += icon * 1.6;
            }
        }
        let rw = wr as f32 * icon * 1.6 + icon * 1.7 + bh * 0.2;
        let rx = x + w - margin - rw;
        glass_panel(p, rx, by, rw, bh, r, get);
        let mut px = rx + bh * 0.15;
        for _ in 0..wr {
            pill(px, cy);
            px += icon * 1.6;
        }
        clock(px, cy);
        first
    } else {
        let by = y + h - bh;
        let cy = by + bh / 2.0;
        glass_panel(p, x - 2.0, by, w + 4.0, bh + 4.0, 0.0, get);
        let pad = bh * 0.3;
        let mut lx = x + pad;
        if start_alone {
            start_button(p, lx + icon / 2.0, cy, icon * 0.86);
            lx += icon + gap * 2.0;
        }
        for _ in 0..wl {
            pill(lx, cy);
            lx += icon * 1.6;
        }
        let gw = group(!start_alone);
        let gx = if left { lx.max(x + pad) } else { x + (w - gw) / 2.0 };
        let first = draw_group(gx, cy, !start_alone);
        let mut rx = x + w - pad - icon * 1.3;
        clock(rx, cy);
        for _ in 0..wr {
            rx -= icon * 1.6;
            pill(rx, cy);
        }
        first
    }
}

/// The notch or lip on a miniature, `scale` times bigger than life.
pub fn notch(p: &Painter, x: f32, y: f32, w: f32, h: f32, get: Get, scale: f32) {
    let edge = get("notch_edge");
    let pos = get("notch_position").parse::<f32>().unwrap_or(0.5).clamp(0.1, 0.9);
    let lip = get("notch_style") == "lip";
    let side = matches!(edge.as_str(), "left" | "right");
    let black = Color(0.0, 0.0, 0.0, 0.94);
    let accent = theme::accent();
    let line = get("live_activity") == "true" && get("lip_visualizer") == "true";
    let (len, depth) = if lip {
        (w * 0.2 * scale.min(1.6), (h * 0.016 * scale).max(2.0))
    } else {
        (w * 0.15 * scale, h * 0.07 * scale)
    };
    let (bx, by, bw, bh) = match edge.as_str() {
        "bottom" => (x + w * pos - len / 2.0, y + h - depth - if lip { 0.0 } else { h * 0.02 }, len, depth),
        "left" => (x, y + h * pos - len / 2.0, depth, len),
        "right" => (x + w - depth, y + h * pos - len / 2.0, depth, len),
        _ => (x + w * pos - len / 2.0, y + if lip { 0.0 } else { h * 0.02 }, len, depth),
    };
    if lip {
        p.rrect(bx, by, bw, bh, bh.min(bw) * 0.5, black);
        if line {
            if side {
                p.rrect(bx + bw * 0.35, by + bh * 0.3, bw * 0.3, bh * 0.4, 1.0, accent);
            } else {
                p.rrect(bx + bw * 0.3, by + bh * 0.35, bw * 0.4, bh * 0.3, 1.0, accent);
            }
        }
        return;
    }
    p.rrect(bx, by, bw, bh, bh.min(bw) * 0.5, black);
    if !side && get("live_activity") == "true" {
        let s = bh * 0.56;
        p.rrect(bx + bh * 0.25, by + (bh - s) / 2.0, s, s, s * 0.2, Color(0.95, 0.62, 0.3, 1.0));
        for i in 0..4 {
            let bar = s * (0.35 + 0.15 * ((i * 3) % 4) as f32);
            p.rrect(bx + bw - bh * 0.3 - i as f32 * s * 0.32, by + (bh - bar) / 2.0, s * 0.16, bar, 1.0, accent);
        }
    }
}

/// The Start menu, as `get` lays it out.
pub fn start_panel(p: &Painter, x: f32, y: f32, w: f32, h: f32, get: Get) {
    let on = |k: &str| get(k) == "true";
    glass_panel(p, x, y, w, h, corner(get, h * 0.2), get);
    let pad = w * 0.06;
    let (mut ix, iy, mut iw, ih) = (x + pad, y + pad, w - pad * 2.0, h - pad * 2.0);
    let line = |lx: f32, ly: f32, lw: f32, a: f32| p.rrect(lx, ly, lw, (h * 0.022).max(1.5), 1.0, Color::white(a));
    if on("start_show_sidebar") {
        let compact = on("start_sidebar_compact");
        let sw = if compact { w * 0.08 } else { w * 0.24 };
        p.rrect(ix, iy, sw, ih, 2.0, Color::white(0.05));
        for i in 0..5 {
            let cy = iy + ih * (0.1 + 0.11 * i as f32);
            if compact {
                p.circle(ix + sw / 2.0, cy, sw * 0.22, Color::white(0.32));
            } else {
                p.circle(ix + sw * 0.16, cy, sw * 0.06, Color::white(0.32));
                line(ix + sw * 0.3, cy - h * 0.01, sw * 0.55, 0.25);
            }
        }
        p.circle(ix + sw / 2.0, iy + ih * 0.92, (sw * 0.22).min(w * 0.03), Color::white(0.4));
        ix += sw + pad;
        iw -= sw + pad;
    }
    let all = on("start_show_all_apps");
    let tools_col = on("start_show_tools") && get("start_tools_place") == "column";
    let mid = on("start_show_pinned") || on("start_show_recent") || tools_col;
    let main_w = if all && mid { iw * 0.62 } else { iw };
    let mut cy = iy;
    // The left column's sections in their order (see `config::start_order`).
    for part in crate::config::start_order(&get("start_order")).split(',') {
        match part {
            "pinned" if on("start_show_pinned") => {
                let cols = get("start_columns").parse::<usize>().unwrap_or(4).clamp(3, 6);
                let rows = get("start_pinned_rows").parse::<usize>().unwrap_or(2).clamp(1, 4);
                let cell = main_w / cols as f32;
                let s = (cell * 0.56).min(ih / (rows as f32 + 2.0));
                for r in 0..rows {
                    for c in 0..cols {
                        let k = (r * cols + c) % ICONS.len();
                        p.rrect(ix + c as f32 * cell + (cell - s) / 2.0, cy, s, s, s * 0.24, ICONS[k]);
                    }
                    cy += s * 1.5;
                }
                cy += s * 0.3;
            }
            "recent" if on("start_show_recent") => {
                let n = if tools_col { 2 } else { 4 };
                for i in 0..n {
                    let ly = cy + i as f32 * h * 0.07;
                    if ly > iy + ih - h * 0.04 {
                        break;
                    }
                    p.rrect(ix, ly, h * 0.04, h * 0.04, 1.0, Color::white(0.3));
                    line(ix + h * 0.06, ly + h * 0.01, main_w * 0.6, 0.22);
                }
                cy += n as f32 * h * 0.07 + h * 0.02;
            }
            "tools" if tools_col => {
                // Small tinted squares, like the tools' tiles.
                let cols = get("start_columns").parse::<usize>().unwrap_or(4).clamp(3, 6);
                let cell = main_w / cols as f32;
                let s = (cell * 0.42).min(h * 0.07);
                let tints = [
                    Color(0.25, 0.55, 0.95, 0.45),
                    Color(0.95, 0.68, 0.2, 0.45),
                    Color(0.6, 0.45, 0.95, 0.45),
                    Color(0.93, 0.38, 0.6, 0.45),
                    Color(0.35, 0.75, 0.4, 0.45),
                ];
                for r in 0..2 {
                    if cy + s > iy + ih {
                        break;
                    }
                    for c in 0..cols {
                        let tint = tints[(r * cols + c) % tints.len()];
                        p.rrect(ix + c as f32 * cell + (cell - s) / 2.0, cy, s, s, s * 0.28, tint);
                    }
                    cy += s * 1.6;
                }
            }
            _ => {}
        }
    }
    if all {
        let ax = if main_w < iw { ix + main_w + pad * 0.6 } else { ix };
        let aw = if main_w < iw { iw - main_w - pad * 0.6 } else { iw };
        let start = if main_w < iw { iy } else { cy };
        let n = ((iy + ih - start) / (h * 0.075)).floor().max(0.0) as usize;
        for i in 0..n.min(10) {
            let ly = start + i as f32 * h * 0.075;
            p.rrect(ax, ly, h * 0.045, h * 0.045, h * 0.012, ICONS[i % ICONS.len()]);
            line(ax + h * 0.065, ly + h * 0.015, aw * 0.6, 0.25);
        }
    }
}

/// The Alt+Tab switcher in its style, over a miniature.
pub fn switcher(p: &Painter, x: f32, y: f32, w: f32, h: f32, get: Get) {
    let style = get("alt_tab_style");
    let (px, py, pw, ph) = (x + w * 0.06, y + h * 0.2, w * 0.88, h * 0.6);
    glass_panel(p, px, py, pw, ph, corner(get, ph * 0.3), get);
    let accent = theme::accent();
    let thumbs = [
        Color(0.23, 0.29, 0.39, 1.0),
        Color(0.29, 0.23, 0.32, 1.0),
        Color(0.18, 0.31, 0.29, 1.0),
        Color(0.32, 0.27, 0.2, 1.0),
    ];
    match style.as_str() {
        "large" => {
            let tw = pw * 0.4;
            for (i, c) in thumbs.iter().take(2).enumerate() {
                let tx = px + pw * 0.07 + i as f32 * (tw + pw * 0.06);
                p.rrect(tx, py + ph * 0.18, tw, ph * 0.64, 3.0, *c);
                if i == 1 {
                    p.stroke_rrect(tx - 1.5, py + ph * 0.18 - 1.5, tw + 3.0, ph * 0.64 + 3.0, 4.0, accent, 1.5);
                }
            }
        }
        "icons" => {
            let s = pw * 0.12;
            for (i, c) in ICONS.iter().take(5).enumerate() {
                let ix = px + pw * 0.08 + i as f32 * (s + pw * 0.05);
                p.rrect(ix, py + (ph - s) / 2.0, s, s, s * 0.24, *c);
                if i == 1 {
                    p.stroke_rrect(ix - 3.0, py + (ph - s) / 2.0 - 3.0, s + 6.0, s + 6.0, s * 0.3, accent, 1.5);
                }
            }
        }
        "list" => {
            for (i, &icon) in ICONS.iter().take(4).enumerate() {
                let ly = py + ph * (0.14 + 0.2 * i as f32);
                if i == 1 {
                    p.rrect(px + pw * 0.05, ly - ph * 0.04, pw * 0.9, ph * 0.16, 2.0, accent.alpha(0.35));
                }
                p.rrect(px + pw * 0.08, ly, ph * 0.08, ph * 0.08, 1.0, icon);
                p.rrect(px + pw * 0.08 + ph * 0.13, ly + ph * 0.02, pw * 0.5, ph * 0.04, 1.0, Color::white(0.5));
            }
        }
        _ => {
            let tw = pw * 0.19;
            for (i, c) in thumbs.iter().enumerate() {
                let tx = px + pw * 0.05 + i as f32 * (tw + pw * 0.045);
                p.rrect(tx, py + ph * 0.28, tw, ph * 0.44, 2.0, *c);
                if i == 1 {
                    p.stroke_rrect(tx - 1.5, py + ph * 0.28 - 1.5, tw + 3.0, ph * 0.44 + 3.0, 3.0, accent, 1.5);
                }
            }
        }
    }
}

/// A card's picture, `t` (0 to 1) through its animation (0 when still).
pub fn art(
    p: &Painter,
    f: &Fonts,
    a: Art,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    t: f32,
    get: Get,
    wall: Option<&ID2D1Bitmap>,
) {
    let accent = theme::accent();
    let tone = a as usize;
    p.clip(x, y, w, h);
    let wobble_t = if a == Art::Wobble { t } else { 0.0 };
    match a {
        Art::Taskbar | Art::Peek | Art::Notch | Art::Live | Art::Wobble => {
            let mut o = Desk { wall, tone, bar: 1.6, wobble: wobble_t, ..Desk::default() };
            o.windows = a != Art::Taskbar;
            desk(p, x, y, w, h, get, &o);
            if a == Art::Peek {
                p.rrect(x + w * 0.44, y + h * 0.24, w * 0.4, h * 0.46, 2.0, Color::white(0.12));
                p.rrect(x + w * 0.3, y + h * 0.42, w * 0.18, h * 0.28, 2.0, Color(0.1, 0.1, 0.12, 0.95));
                p.stroke_rrect(x + w * 0.3, y + h * 0.42, w * 0.18, h * 0.28, 2.0, accent, 1.0);
            }
        }
        Art::Start | Art::Search => {
            let over = |k: &str| if k == "launcher" { "true".to_string() } else { get(k) };
            desk(p, x, y, w, h, &over, &Desk { wall, tone, windows: false, start: a == Art::Start, ..Desk::default() });
            if a == Art::Search {
                glass_panel(p, x + w * 0.14, y + h * 0.14, w * 0.72, h * 0.2, 5.0, get);
                p.text(
                    "invoice 2026",
                    &f.small,
                    x + w * 0.18,
                    y + h * 0.14,
                    w * 0.6,
                    h * 0.2,
                    Align::Left,
                    Color::white(0.7),
                );
                glass_panel(p, x + w * 0.14, y + h * 0.38, w * 0.72, h * 0.4, 5.0, get);
                for (i, &icon) in ICONS.iter().take(3).enumerate() {
                    let ly = y + h * (0.46 + 0.1 * i as f32);
                    p.rrect(x + w * 0.18, ly, h * 0.06, h * 0.06, 1.0, icon);
                    p.rrect(x + w * 0.18 + h * 0.1, ly + h * 0.015, w * 0.4, h * 0.03, 1.0, Color::white(0.35));
                }
            }
        }
        Art::Drag => {
            wallpaper(p, x, y, w, h, wall, tone);
            let dx = (t * std::f32::consts::TAU).sin() * w * 0.06;
            window(p, x + w * 0.22 + dx, y + h * 0.16, w * 0.46, h * 0.62, 1.0);
            let (kx, ky) = (x + w * 0.46 + dx, y + h * 0.42);
            p.rrect(kx, ky, w * 0.26, h * 0.18, 3.0, Color(0.0, 0.0, 0.0, 0.6));
            p.text("Win + drag", &f.small, kx, ky, w * 0.26, h * 0.18, Align::Center, Color::white(0.95));
        }
        Art::Snap => {
            wallpaper(p, x, y, w, h, wall, tone);
            p.stroke_rrect(x + w * 0.03, y + h * 0.06, w * 0.46, h * 0.86, 4.0, Color::white(0.5), 1.0);
            let k = smooth(((t * 3.0) - 0.6).clamp(0.0, 1.0)) * (1.0 - smooth(((t * 3.0) - 2.2).clamp(0.0, 1.0)));
            let lerp = |a: f32, b: f32| a + (b - a) * k;
            window(
                p,
                x + w * lerp(0.3, 0.03),
                y + h * lerp(0.2, 0.06),
                w * lerp(0.38, 0.46),
                h * lerp(0.52, 0.86),
                1.0,
            );
        }
        Art::Minimise => {
            // Minimises as `min_style` says, then comes back as `restore_style` says.
            let (into, k) = if t < 0.5 {
                (true, minimise_demo_k(t * 2.0, true))
            } else {
                (false, minimise_demo_k(t * 2.0 - 1.0, false))
            };
            let key = if into { "min_style" } else { "restore_style" };
            let style = minmath::Style::parse(&get(key));
            minimise_scene(p, x, y, w, h, get, wall, tone, style, into, if t == 0.0 { 0.0 } else { k });
        }
        Art::Menu => {
            wallpaper(p, x, y, w, h, wall, tone);
            window(p, x + w * 0.08, y + h * 0.1, w * 0.6, h * 0.72, 1.0);
            let k = if t == 0.0 { 1.0 } else { smooth((t * 3.0).clamp(0.0, 1.0)) };
            let (mx, my) = (x + w * 0.36, y + h * 0.26 + (1.0 - k) * 6.0);
            p.rrect(mx, my, w * 0.3, h * 0.5, 4.0, Color(0.17, 0.17, 0.19, 0.97 * k));
            p.stroke_rrect(mx + 0.5, my + 0.5, w * 0.3 - 1.0, h * 0.5 - 1.0, 4.0, Color::white(0.1 * k), 1.0);
            let hi = (((t * 3.0).max(1.0) - 1.0) * 2.0).floor().min(3.0);
            p.rrect(mx + 3.0, my + 4.0 + hi * h * 0.11, w * 0.3 - 6.0, h * 0.09, 2.0, Color::white(0.09 * k));
            for i in 0..4 {
                p.rrect(
                    mx + w * 0.04,
                    my + h * (0.06 + 0.11 * i as f32),
                    w * 0.18,
                    h * 0.03,
                    1.0,
                    Color::white(0.4 * k),
                );
            }
        }
        Art::Files => {
            wallpaper(p, x, y, w, h, wall, tone);
            let (wx, wy, ww, wh) = (x + w * 0.12, y + h * 0.08, w * 0.76, h * 0.84);
            p.rrect(wx, wy, ww, wh, 4.0, Color(0.12, 0.12, 0.14, 0.97));
            p.rrect(wx, wy, ww, wh * 0.12, 4.0, Color(0.2, 0.2, 0.23, 1.0));
            p.stroke_rrect(wx + 0.5, wy + 0.5, ww - 1.0, wh - 1.0, 4.0, Color::white(0.07), 1.0);
            // The list drifts up a little while a highlight glides down it
            // (still, it rests on the second row with its icon lifted).
            let k = if t == 0.0 { 0.35 } else { smooth(((t * 0.8) % 1.0).clamp(0.0, 1.0)) };
            let (rh, top) = (wh * 0.16, wy + wh * 0.2);
            let drift = if t == 0.0 { 0.0 } else { k * rh * 0.5 };
            p.clip(wx, top - 2.0, ww, wh * 0.8);
            let at = k * 2.0 + 1.0 - (if t == 0.0 { 0.3 } else { 0.0 });
            p.rrect(wx + ww * 0.04, top + rh * at - drift, ww * 0.92, rh * 0.9, 3.0, accent.alpha(0.28));
            for i in 0..6 {
                let ry = top + rh * i as f32 - drift;
                let lift = (1.0 - (i as f32 - at).abs()).max(0.0) * 1.5;
                p.rrect(wx + ww * 0.08, ry + rh * 0.2 - lift, rh * 0.5, rh * 0.5, 2.0, Color(0.9, 0.75, 0.3, 0.9));
                p.rrect(wx + ww * 0.08 + rh * 0.8, ry + rh * 0.38, ww * (0.5 - 0.06 * (i % 3) as f32), (rh * 0.14).max(1.5), 1.0, Color::white(0.4));
            }
            p.unclip();
        }
        Art::Switcher => {
            wallpaper(p, x, y, w, h, wall, tone);
            switcher(p, x, y, w, h, get);
        }
        Art::TaskView => {
            wallpaper(p, x, y, w, h, wall, tone);
            // Into the cards, a moment there, and back out to their places
            // (still, they're in the cards).
            let k = if t == 0.0 {
                1.0
            } else {
                smooth(((t * 3.0) - 0.4).clamp(0.0, 1.0)) * (1.0 - smooth(((t * 3.0) - 2.2).clamp(0.0, 1.0)))
            };
            // The dim behind, and the panel with its two cards.
            p.rrect(x, y, w, h, 0.0, Color(0.0, 0.0, 0.0, 0.32 * k));
            let (px, py, pw, ph) = (x + w * 0.14, y + h * 0.24, w * 0.72, h * 0.5);
            p.rrect(px, py, pw, ph, 5.0, Color(0.16, 0.17, 0.2, 0.88 * k));
            p.stroke_rrect(px + 0.5, py + 0.5, pw - 1.0, ph - 1.0, 5.0, Color::white(0.12 * k), 1.0);
            let cards = [(px + pw * 0.06, py + ph * 0.1), (px + pw * 0.52, py + ph * 0.1)];
            let (cw, ch) = (pw * 0.42, ph * 0.8);
            for (i, &(cx, cy)) in cards.iter().enumerate() {
                p.rrect(cx, cy, cw, ch, 3.0, Color::white(0.07 * k));
                if i == 0 {
                    p.stroke_rrect(cx + 0.5, cy + 0.5, cw - 1.0, ch - 1.0, 3.0, accent.alpha(k), 1.2);
                }
            }
            // Each window from its place on the screen to its card's picture.
            let places = [(0.05, 0.07, 0.52, 0.62), (0.4, 0.28, 0.54, 0.6)];
            let lerp = |a: f32, b: f32| a + (b - a) * k;
            for i in [1usize, 0] {
                let (wx, wy, ww, wh) = places[i];
                let (cx, cy) = cards[i];
                let (tx, ty, tw, th) = (cx + cw * 0.06, cy + ch * 0.2, cw * 0.88, ch * 0.72);
                window(p, lerp(x + w * wx, tx), lerp(y + h * wy, ty), lerp(w * ww, tw), lerp(h * wh, th), 1.0);
            }
        }
        Art::Login => {
            let style = intromath::Style::parse(&get("login_style"));
            login_scene(p, x, y, w, h, get, wall, tone, style, login_demo_secs(t));
        }
        Art::Desktops | Art::Popup => {
            wallpaper(p, x, y, w, h, wall, tone);
            let n = 3;
            let dw = w * 0.24;
            let total = n as f32 * dw + (n - 1) as f32 * w * 0.04;
            let dy = if a == Art::Popup { y + h * 0.32 } else { y + h * 0.56 };
            if a == Art::Desktops {
                for i in 0..3 {
                    window(p, x + w * (0.1 + 0.28 * i as f32), y + h * 0.1, w * 0.24, h * 0.36, 1.0);
                }
            } else {
                glass_panel(
                    p,
                    x + (w - total) / 2.0 - w * 0.03,
                    dy - h * 0.06,
                    total + w * 0.06,
                    dw * 0.62 + h * 0.12,
                    6.0,
                    get,
                );
            }
            for i in 0..n {
                let dx = x + (w - total) / 2.0 + i as f32 * (dw + w * 0.04);
                p.rrect(dx, dy, dw, dw * 0.62, 3.0, Color::white(0.12));
                window(p, dx + dw * 0.15, dy + dw * 0.1, dw * 0.5, dw * 0.38, 0.9);
                if i == 1 {
                    p.stroke_rrect(dx - 1.5, dy - 1.5, dw + 3.0, dw * 0.62 + 3.0, 4.0, accent, 1.5);
                }
            }
        }
        Art::Clipboard => {
            wallpaper(p, x, y, w, h, wall, tone);
            window(p, x + w * 0.06, y + h * 0.1, w * 0.52, h * 0.66, 1.0);
            let (mx, my, mw) = (x + w * 0.46, y + h * 0.16, w * 0.44);
            let n = 3;
            let rh = h * 0.17;
            glass_panel(p, mx, my, mw, rh * n as f32 + h * 0.06, 5.0, get);
            for i in 0..n {
                let ry = my + h * 0.03 + i as f32 * rh;
                p.rrect(mx + w * 0.02, ry + 1.0, mw - w * 0.04, rh - 3.0, 3.0, Color::white(0.07));
                p.rrect(mx + w * 0.04, ry + rh * 0.3, mw * 0.6, rh * 0.14, 1.0, Color::white(0.45));
                p.rrect(mx + w * 0.04, ry + rh * 0.56, mw * 0.4, rh * 0.12, 1.0, Color::white(0.25));
            }
        }
        Art::Mixer | Art::Duck => {
            wallpaper(p, x, y, w, h, wall, tone);
            glass_panel(p, x + w * 0.08, y + h * 0.12, w * 0.84, h * 0.76, 6.0, get);
            let ducked = 0.3;
            let names = if a == Art::Duck { ["Discord", "Spotify", "Game"] } else { ["Spotify", "Browser", "Game"] };
            for (i, name) in names.iter().enumerate() {
                let ly = y + h * (0.24 + 0.2 * i as f32);
                p.text(
                    name,
                    &f.small,
                    x + w * 0.12,
                    ly - h * 0.06,
                    w * 0.28,
                    h * 0.14,
                    Align::Left,
                    Color::white(0.85),
                );
                let v = if a == Art::Duck {
                    if i == 0 {
                        0.9
                    } else {
                        ducked
                    }
                } else {
                    [0.8, 0.45, 0.62][i]
                };
                let (sx, sw) = (x + w * 0.4, w * 0.44);
                p.rrect(sx, ly - 1.5, sw, 3.0, 1.5, Color::white(0.2));
                p.rrect(sx, ly - 1.5, sw * v, 3.0, 1.5, accent);
                p.circle(sx + sw * v, ly, 4.0, Color::white(0.95));
            }
        }
        Art::Weather | Art::Panel => {
            wallpaper(p, x, y, w, h, wall, tone);
            if a == Art::Weather {
                p.circle(x + w * 0.32, y + h * 0.4, h * 0.16, Color(1.0, 0.8, 0.35, 1.0));
                p.rrect(x + w * 0.3, y + h * 0.42, w * 0.32, h * 0.2, h * 0.1, Color::white(0.9));
                p.rrect(x + w * 0.4, y + h * 0.36, w * 0.18, h * 0.16, h * 0.08, Color::white(0.9));
                p.text(
                    "24\u{b0}",
                    &f.title,
                    x + w * 0.64,
                    y + h * 0.3,
                    w * 0.3,
                    h * 0.3,
                    Align::Left,
                    Color::white(0.95),
                );
            } else {
                let (px, py, pw, ph) = (x + w * 0.5, y + h * 0.06, w * 0.46, h * 0.88);
                glass_panel(p, px, py, pw, ph, 6.0, get);
                for i in 0..3 {
                    p.rrect(
                        px + pw * 0.08,
                        py + ph * (0.06 + 0.31 * i as f32),
                        pw * 0.84,
                        ph * 0.26,
                        4.0,
                        Color::white(0.08),
                    );
                }
                p.rrect(px + pw * 0.14, py + ph * 0.12, pw * 0.5, ph * 0.04, 1.0, Color::white(0.5));
                p.circle(px + pw * 0.24, py + ph * 0.5, ph * 0.06, accent);
            }
        }
        Art::Folder => {
            wallpaper(p, x, y, w, h, wall, tone);
            let (fx, fy, fw, fh) = (x + w * 0.1, y + h * 0.1, w * 0.8, h * 0.8);
            p.rrect(fx, fy, fw, fh, 4.0, Color(0.13, 0.13, 0.15, 0.97));
            for i in 0..3 {
                p.rrect(
                    fx + fw * (0.02 + 0.2 * i as f32),
                    fy + fh * 0.03,
                    fw * 0.18,
                    fh * 0.1,
                    2.0,
                    Color::white(if i == 0 { 0.12 } else { 0.05 }),
                );
            }
            for r in 0..2 {
                for c in 0..4 {
                    let (ix, iy) = (fx + fw * (0.08 + 0.22 * c as f32), fy + fh * (0.24 + 0.36 * r as f32));
                    p.rrect(ix, iy + fh * 0.04, fw * 0.14, fh * 0.2, 2.0, Color(0.96, 0.76, 0.3, 1.0));
                    p.rrect(ix, iy, fw * 0.07, fh * 0.06, 1.0, Color(0.96, 0.76, 0.3, 1.0));
                }
            }
        }
        Art::Share => {
            wallpaper(p, x, y, w, h, wall, tone);
            window(p, x + w * 0.1, y + h * 0.24, w * 0.32, h * 0.46, 1.0);
            p.rrect(x + w * 0.68, y + h * 0.14, w * 0.16, h * 0.7, 6.0, Color(0.05, 0.05, 0.06, 1.0));
            p.stroke_rrect(x + w * 0.68, y + h * 0.14, w * 0.16, h * 0.7, 6.0, Color::white(0.3), 1.0);
            for i in 0..5 {
                p.circle(x + w * (0.46 + 0.04 * i as f32), y + h * 0.48, 1.6, accent);
            }
        }
        Art::Pen => {
            wallpaper(p, x, y, w, h, wall, tone);
            p.rrect(x + w * 0.14, y + h * 0.2, w * 0.72, h * 0.6, 6.0, Color(0.08, 0.08, 0.09, 1.0));
            p.rrect(x + w * 0.2, y + h * 0.28, w * 0.5, h * 0.44, 3.0, Color(0.14, 0.14, 0.16, 1.0));
            let mut prev = (x + w * 0.24, y + h * 0.62);
            for i in 1..12 {
                let u = i as f32 / 11.0;
                let pt = (x + w * (0.24 + 0.42 * u), y + h * (0.62 - 0.26 * (u * 3.2).sin().abs()));
                p.line(prev.0, prev.1, pt.0, pt.1, accent, 1.0 + 2.5 * (u * 3.0).sin().abs());
                prev = pt;
            }
            for i in 0..4 {
                p.rrect(x + w * 0.76, y + h * (0.3 + 0.1 * i as f32), w * 0.05, h * 0.06, 1.0, Color::white(0.25));
            }
        }
        Art::Draw => {
            wallpaper(p, x, y, w, h, wall, tone);
            window(p, x + w * 0.12, y + h * 0.26, w * 0.5, h * 0.56, 1.0);
            // The strip out of the notch, and what's drawn.
            p.rrect(x + w * 0.34, y - 4.0, w * 0.32, h * 0.12 + 4.0, 4.0, Color(0.02, 0.02, 0.03, 1.0));
            for i in 0..4 {
                let c = Color::white(if i == 0 { 0.9 } else { 0.35 });
                p.circle(x + w * (0.395 + 0.07 * i as f32), y + h * 0.06, h * 0.02, c);
            }
            let red = crate::marks::COLOURS[0];
            p.stroke_ellipse(x + w * 0.2, y + h * 0.42, w * 0.26, h * 0.26, red, 2.0);
            p.polyline(&[(x + w * 0.84, y + h * 0.3), (x + w * 0.52, y + h * 0.52)], false, red, 2.0);
            p.polyline(
                &[(x + w * 0.6, y + h * 0.37), (x + w * 0.52, y + h * 0.52), (x + w * 0.62, y + h * 0.53)],
                false,
                red,
                2.0,
            );
        }
        Art::Clips => {
            wallpaper(p, x, y, w, h, wall, tone);
            // The game, and the notch saying a clip was saved.
            p.rrect(x + w * 0.12, y + h * 0.2, w * 0.76, h * 0.62, 4.0, Color(0.1, 0.12, 0.16, 1.0));
            p.polygon(
                &[(x + w * 0.12, y + h * 0.82), (x + w * 0.38, y + h * 0.5), (x + w * 0.56, y + h * 0.66), (x + w * 0.88, y + h * 0.42), (x + w * 0.88, y + h * 0.82)],
                Color::white(0.12),
            );
            p.rrect(x + w * 0.34, y + h * 0.06, w * 0.32, h * 0.12, h * 0.06, Color(0.02, 0.02, 0.03, 1.0));
            p.circle(x + w * 0.39, y + h * 0.12, h * 0.025, Color(1.0, 0.27, 0.23, 1.0));
            p.rrect(x + w * 0.43, y + h * 0.105, w * 0.18, h * 0.03, 1.0, Color::white(0.6));
            for i in 0..4 {
                p.rrect(x + w * (0.2 + 0.16 * i as f32), y + h * 0.86, w * 0.12, h * 0.06, 2.0, if i == 3 { accent } else { Color::white(0.25) });
            }
        }
        Art::Screens => {
            wallpaper(p, x, y, w, h, wall, tone);
            p.rrect(x + w * 0.08, y + h * 0.18, w * 0.5, h * 0.56, 3.0, Color::white(0.16));
            p.rrect(x + w * 0.6, y + h * 0.3, w * 0.32, h * 0.36, 3.0, Color::white(0.16));
            p.line(x + w * 0.4, y + h * 0.46, x + w * 0.74, y + h * 0.46, accent, 1.5);
            p.polygon(
                &[(x + w * 0.76, y + h * 0.46), (x + w * 0.72, y + h * 0.42), (x + w * 0.72, y + h * 0.5)],
                accent,
            );
        }
    }
    p.unclip();
}

/// Eases 0..1 in and out.
fn smooth(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

/// Whether a card's picture moves (and is played while the pointer's on it).
pub fn moves(a: Art) -> bool {
    matches!(
        a,
        Art::Drag | Art::Snap | Art::Wobble | Art::Minimise | Art::Menu | Art::Login | Art::Files | Art::TaskView
    )
}

/// How far into the sign-in animation a picture `t` through its demo is
/// (seconds): a still moment first, then the animation at its real pace.
/// Still (`t` 0), it's caught part way, so the styles tell apart.
fn login_demo_secs(t: f32) -> f32 {
    if t == 0.0 {
        0.3
    } else {
        t * crate::settings::PLAY_S - 0.35
    }
}

/// The wallpaper, softened (several faint copies a little apart: the
/// miniatures' stand-in for the real cover's blur).
fn soft_wallpaper(p: &Painter, x: f32, y: f32, w: f32, h: f32, wall: Option<&ID2D1Bitmap>, tone: usize) {
    wallpaper(p, x, y, w, h, wall, tone);
    let Some(b) = wall else { return };
    p.clip(x, y, w, h);
    let s = (w / 256.0).max(h / 144.0) * 1.08;
    let (bw, bh) = (256.0 * s, 144.0 * s);
    let d = w * 0.025;
    for (ox, oy) in [(-d, 0.0), (d, 0.0), (0.0, -d), (0.0, d), (-d, -d), (d, d), (-d, d), (d, -d)] {
        p.image(b, x + (w - bw) / 2.0 + ox, y + (h - bh) / 2.0 + oy, bw, bh, 0.22);
    }
    p.unclip();
}

/// Cascade's lock in miniature: the soft wallpaper, darker, with the clock
/// as `clock` sets it, `lift` of the way up (the Lift style's cover going).
#[allow(clippy::too_many_arguments)]
fn lock_scene(
    p: &Painter,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    wall: Option<&ID2D1Bitmap>,
    tone: usize,
    clock: intromath::Clock,
    lift: f32,
) {
    let y = y - lift * h;
    soft_wallpaper(p, x, y, w, h, wall, tone);
    p.rrect(x, y, w, h, 0.0, Color(0.0, 0.0, 0.0, 0.3));
    crate::intro::draw_clock(p, clock, "10:30", "Wednesday 2 December", x, y, w, h);
}

/// A desktop signing in, `secs` seconds into the animation in `style`: the
/// very timing the screen uses (`intromath`), so the picture plays what
/// signing in will do.
#[allow(clippy::too_many_arguments)]
fn login_scene(
    p: &Painter,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    get: Get,
    wall: Option<&ID2D1Bitmap>,
    tone: usize,
    style: intromath::Style,
    secs: f32,
) {
    use intromath::Part;
    p.clip(x, y, w, h);
    wallpaper(p, x, y, w, h, wall, tone);
    // The desktop's icons, two columns of three.
    let s = h * 0.085;
    for c in 0..2 {
        let q = intromath::pose(style, Part::DeskIcons(c), secs);
        for r in 0..3 {
            let ix = x + w * 0.035 + c as f32 * s * 1.7;
            let iy = y + h * 0.07 + r as f32 * s * 1.7 + q.lift * h * 0.04;
            p.rrect(ix, iy, s, s, s * 0.24, ICONS[(c * 3 + r) % ICONS.len()].alpha(0.92 * q.alpha));
        }
    }
    let shown = |key: &str| if key == "dock_autohide" { "false".to_string() } else { get(key) };
    if get("notch") == "true" {
        let q = intromath::pose(style, Part::Notch, secs);
        p.faded(q.alpha, x, y, w, h, || notch(p, x, y - q.lift * h * 0.1, w, h, &shown, 1.4));
    }
    let q = intromath::pose(style, Part::Taskbar, secs);
    p.faded(q.alpha, x, y, w, h, || {
        taskbar(p, x, y + q.lift * h * 0.16, w, h, &shown, 1.6);
    });
    let (a, lift) = intromath::cover(style, secs);
    if a > 0.0 {
        p.faded(a, x, y, w, h, || match style {
            intromath::Style::Focus => {
                soft_wallpaper(p, x, y, w, h, wall, tone);
                p.rrect(x, y, w, h, 0.0, Color(0.0, 0.0, 0.0, 0.12));
            }
            intromath::Style::Lift => {
                let clock = intromath::Clock::parse(&get("lock_clock"));
                lock_scene(p, x, y, w, h, wall, tone, clock, lift);
            }
            _ => p.rrect(x, y, w, h, 0.0, Color(0.0, 0.0, 0.0, 1.0)),
        });
    }
    p.unclip();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looks_only_set_their_parts() {
        for l in &LOOKS {
            for (k, _) in l.set {
                assert!(static_key(k).is_some(), "{} sets {k}, which isn't in a part", l.name);
            }
        }
        // Every key is in one part only.
        let keys: Vec<_> = look_keys().collect();
        for (i, k) in keys.iter().enumerate() {
            assert!(!keys[i + 1..].contains(k), "{k} is in two parts");
        }
    }

    #[test]
    fn the_default_look_is_the_defaults() {
        let d = Config::default();
        let get = |k: &str| d.get(k);
        let looks = all_looks();
        assert!(in_use(&looks[0].values, &get));
        assert!(!in_use(&looks[1].values, &get));
        // Each picker's options are told apart.
        for p in [
            Picker::TaskbarLayout,
            Picker::StartLayout,
            Picker::NotchShape,
            Picker::AltTab,
            Picker::Corners,
            Picker::MinStyle,
            Picker::RestoreStyle,
            Picker::LoginStyle,
            Picker::LockClock,
            Picker::Pointer,
            Picker::PointerColour,
        ] {
            assert!(p.picked(&get).is_some(), "{p:?} has no option for the defaults");
        }
    }

    #[test]
    fn numbers_compare_as_numbers() {
        assert!(same("0.4", "0.40000001"));
        assert!(same("28", "28.0"));
        assert!(!same("full", "floating"));
    }

    #[test]
    fn describes_parts() {
        let looks = all_looks();
        assert!(describe(1, &looks[1].values).starts_with("Floating"));
        assert_eq!(describe(3, &looks[2].values), "No notch");
    }
}
