//! Personalisation > Widgets (`Ctl::Widgets`): every widget is put where it
//! shows from one place. A picture of the PC (the screen with its taskbar
//! and the widgets panel open over it, and the Desk dashboard's phone beside
//! it when that package is on) holds what's placed now; under it, the
//! widget bank holds every widget there is. Drag one from the bank onto the
//! taskbar (either side of the apps), the panel or the phone; drag a placed
//! one to move it, or off the picture to take it away. Clicking one in the
//! bank puts it in the first place it can go that doesn't have it yet;
//! clicking a placed one opens its settings, and its × takes it off. A
//! panel card or a dashboard tile is resized by dragging its corner.
//!
//! The dashboard is set up here completely: by the phone are its
//! orientation, theme and clock, and clicking one of its tiles shows that
//! tile's settings between the picture and the bank (`Inspect`).
//!
//! The picture is drawn here rather than the real taskbar and panel being
//! dragged onto, so everything is in one window, nothing on the desktop
//! moves while you're arranging, and the dashboard (on a phone) can be
//! arranged at all.
//!
//! What's placed is the same settings as before: `taskbar_left`,
//! `taskbar_right`, `widgets_panel` (with `widgets_notifications`), and the
//! dashboard's layout.json (see `deskdash`). The layout sums are pure, so
//! they're tested without a window.

use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};

use super::deskdash::{self, Tile};
use super::{tile_glyph, tile_icon, tree, wbpreview, Change, Hit, Settings};
use crate::gfx::{Align, Color, Fonts, Painter};
use crate::theme;
use crate::widgets::grid;

/// Where a widget can go.
pub const TASKBAR: u8 = 1;
pub const PANEL: u8 = 2;
pub const DASH: u8 = 4;

/// A place on the picture.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Dest {
    /// The taskbar, left of the apps.
    Left,
    /// The taskbar, right of the apps.
    Right,
    Panel,
    Dash,
}

impl Dest {
    pub const ALL: [Dest; 4] = [Dest::Left, Dest::Right, Dest::Panel, Dest::Dash];

    fn home(self) -> u8 {
        match self {
            Dest::Left | Dest::Right => TASKBAR,
            Dest::Panel => PANEL,
            Dest::Dash => DASH,
        }
    }

    fn n(self) -> usize {
        self as usize
    }

    fn name(self) -> &'static str {
        match self {
            Dest::Left | Dest::Right => "the taskbar",
            Dest::Panel => "the widgets panel",
            Dest::Dash => "the desk dashboard",
        }
    }
}

/// A widget in the bank.
#[derive(Clone, Debug, PartialEq)]
pub struct Widget {
    /// "music", "weather", "system"... or a package's "<package>.<widget>".
    pub id: String,
    pub label: String,
    /// A package widget's own glyph; Cascade's are drawn (`tile_glyph`, `tile_icon`).
    pub glyph: Option<u32>,
    /// Where it can go (`TASKBAR`, `PANEL`, `DASH`).
    pub homes: u8,
    pub package: bool,
}

/// Cascade's own widgets, in the bank's order: (id, label, where it can go).
const BUILT_IN: &[(&str, &str, u8)] = &[
    ("music", "Music", TASKBAR | PANEL | DASH),
    ("weather", "Weather", TASKBAR | PANEL | DASH),
    ("system", "PC stats", PANEL | DASH),
    ("cpu", "CPU", TASKBAR | DASH),
    ("ram", "Memory", TASKBAR | DASH),
    ("gpu", "GPU", TASKBAR | DASH),
    ("net", "Network", TASKBAR | DASH),
    ("clock", "Clock", DASH),
    ("notifications", "Notifications", PANEL | DASH),
    ("calendar", "Calendar", PANEL | DASH),
    ("focus", "Focus", PANEL | DASH),
    ("timer", "Timer", PANEL | DASH),
    ("clocks", "World clocks", PANEL | DASH),
    ("clipboard", "Clipboard", PANEL | DASH),
    ("phone", "Phone", PANEL | DASH),
    ("storage", "Storage", PANEL | DASH),
    ("recycle", "Recycle Bin", PANEL | DASH),
    ("files", "Recent files", PANEL | DASH),
    ("printer", "3D printer", DASH),
    ("deck", "Button deck", DASH),
    ("desktops", "Desktops", TASKBAR),
    ("lang", "Language", TASKBAR),
    ("widgets", "Widgets button", TASKBAR),
    ("blank", "Empty space", DASH),
];

/// The bank: Cascade's widgets, then those of packages that are on (`pkgs`:
/// id, label, glyph). The dashboard only takes other packages' cards, and
/// with no dashboard its places (and its own widgets) aren't offered.
pub fn bank(dash: bool, pkgs: &[(&str, &str, u32)]) -> Vec<Widget> {
    let open = TASKBAR | PANEL | if dash { DASH } else { 0 };
    let mut out: Vec<Widget> = BUILT_IN
        .iter()
        .filter(|(_, _, h)| h & open != 0)
        .map(|&(id, label, homes)| Widget {
            id: id.into(),
            label: label.into(),
            glyph: None,
            homes: homes & open,
            package: false,
        })
        .collect();
    for &(id, label, glyph) in pkgs {
        let own = id.split('.').next() == Some(deskdash::ID);
        let homes = PANEL | if dash && !own { DASH } else { 0 };
        out.push(Widget { id: id.into(), label: label.into(), glyph: Some(glyph), homes, package: true });
    }
    out
}

/// A placed widget, and its size in its place's cells (the panel's and the
/// dashboard's; the taskbar's are 1x1).
#[derive(Clone, Debug, PartialEq)]
pub struct Slot {
    pub id: String,
    pub w: u8,
    pub h: u8,
    /// What else the dashboard keeps on its tile (see `deskdash::Tile`).
    pub extra: Option<serde_json::Value>,
}

fn slot(id: &str, (w, h): (u8, u8)) -> Slot {
    Slot { id: id.into(), w, h, extra: None }
}

/// What's placed where.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Placed {
    lists: [Vec<Slot>; 4],
    /// The panel setting's names the bank doesn't have (cards of packages
    /// that are off), with their places: kept where they were.
    kept_panel: Vec<(usize, String)>,
    /// The same for the dashboard's tiles.
    kept_dash: Vec<(usize, Tile)>,
    /// The Desk dashboard is there to place on.
    pub dash: bool,
}

/// A name in the taskbar's or panel's settings as the bank's id.
fn bank_id(name: &str) -> String {
    match name.trim().to_ascii_lowercase().as_str() {
        "memory" => "ram".into(),
        "network" => "net".into(),
        "media" => "music".into(),
        "stats" => "system".into(),
        "notification" => "notifications".into(),
        n => n.into(),
    }
}

/// The bank's id as the panel's setting names it.
fn panel_name(id: &str) -> &str {
    match id {
        "music" => "media",
        n => n,
    }
}

/// Whether widget `id` (the bank's name) is on the taskbar, either side.
pub fn on_taskbar(get: &dyn Fn(&str) -> String, id: &str) -> bool {
    ["taskbar_left", "taskbar_right"].iter().any(|k| get(k).split(',').any(|n| bank_id(n) == id))
}

/// Whether card `id` (the bank's name) is in the widgets panel.
pub fn on_panel(get: &dyn Fn(&str) -> String, id: &str) -> bool {
    get("widgets_panel").split(',').any(|n| bank_id(n) == id)
}

/// How many cards the widgets panel has (Notifications counted when it's on).
pub fn panel_count(get: &dyn Fn(&str) -> String) -> usize {
    let names = get("widgets_panel");
    let mut n = names.split(',').filter(|n| !n.trim().is_empty() && bank_id(n) != "notifications").count();
    if get("widgets_notifications") == "true" {
        n += 1;
    }
    n
}

impl Placed {
    /// What's placed now: `get` reads settings, `bank` is what can be shown,
    /// `dash` the dashboard's tiles (None: no dashboard), and `cells` a panel
    /// card's size.
    pub fn read(
        get: &dyn Fn(&str) -> String,
        bank: &[Widget],
        dash: Option<Vec<Tile>>,
        cells: &dyn Fn(&str) -> (u8, u8),
    ) -> Placed {
        let known = |id: &str, home: u8| bank.iter().any(|w| w.id == id && w.homes & home != 0);
        let mut p = Placed { dash: dash.is_some(), ..Placed::default() };
        for (d, key) in [(Dest::Left, "taskbar_left"), (Dest::Right, "taskbar_right")] {
            for name in get(key).split(',') {
                let id = bank_id(name);
                if known(&id, TASKBAR) && !p.has(Dest::Left, &id) && !p.has(Dest::Right, &id) {
                    p.lists[d.n()].push(slot(&id, (1, 1)));
                }
            }
        }
        let mut seen = 0;
        for name in get("widgets_panel").split(',').map(str::trim).filter(|n| !n.is_empty()) {
            let id = bank_id(name);
            if id == "notifications" && get("widgets_notifications") != "true" {
                continue;
            }
            if known(&id, PANEL) {
                if !p.has(Dest::Panel, &id) {
                    p.lists[Dest::Panel.n()].push(slot(&id, cells(&id)));
                }
            } else if id.contains('.') {
                p.kept_panel.push((seen, name.to_string()));
            }
            seen += 1;
        }
        // The panel shows Notifications first when it's on but was never placed.
        if get("widgets_notifications") == "true"
            && !p.has(Dest::Panel, "notifications")
            && known("notifications", PANEL)
        {
            p.lists[Dest::Panel.n()].insert(0, slot("notifications", cells("notifications")));
            for k in &mut p.kept_panel {
                k.0 += 1;
            }
        }
        for (at, t) in dash.into_iter().flatten().enumerate() {
            if known(&t.id, DASH) {
                if t.id == "blank" || !p.has(Dest::Dash, &t.id) {
                    p.lists[Dest::Dash.n()].push(Slot { id: t.id, w: t.w, h: t.h, extra: t.extra });
                }
            } else {
                p.kept_dash.push((at, t));
            }
        }
        p
    }

    pub fn list(&self, d: Dest) -> &[Slot] {
        &self.lists[d.n()]
    }

    pub fn has(&self, d: Dest, id: &str) -> bool {
        self.lists[d.n()].iter().any(|s| s.id == id)
    }

    /// Where a widget is: on the taskbar (either side), the panel, the dashboard.
    pub fn homes_of(&self, id: &str) -> u8 {
        Dest::ALL.iter().filter(|d| self.has(**d, id)).fold(0, |a, d| a | d.home())
    }

    /// The slot at `at` made `size` cells.
    pub fn resized(&self, at: (Dest, usize), size: (u8, u8)) -> Placed {
        let mut p = self.clone();
        if let Some(s) = p.lists[at.0.n()].get_mut(at.1) {
            (s.w, s.h) = size;
        }
        p
    }

    /// The slot at `from` taken out.
    pub fn without(&self, from: (Dest, usize)) -> (Placed, Option<Slot>) {
        let mut p = self.clone();
        let l = &mut p.lists[from.0.n()];
        let s = (from.1 < l.len()).then(|| l.remove(from.1));
        (p, s)
    }

    /// `s` put at place `at` of `d`. A widget shows once in a place (on the
    /// taskbar once, either side), so one already there moves; the
    /// dashboard can have as much empty space as you like.
    /// Also says which place of `d` it took.
    pub fn with(&self, d: Dest, at: usize, s: Slot) -> (Placed, usize) {
        let mut p = self.clone();
        let mut at = at;
        if s.id != "blank" {
            let same: &[Dest] = match d {
                Dest::Left | Dest::Right => &[Dest::Left, Dest::Right],
                _ => std::slice::from_ref(&d),
            };
            for &o in same {
                let l = &mut p.lists[o.n()];
                if let Some(k) = l.iter().position(|x| x.id == s.id) {
                    l.remove(k);
                    if o == d && k < at {
                        at -= 1;
                    }
                }
            }
        }
        let l = &mut p.lists[d.n()];
        let at = at.min(l.len());
        l.insert(at, s);
        (p, at)
    }

    /// The first place `w` can go that doesn't have it yet (a click in the
    /// bank): the panel, the taskbar's right side, the dashboard.
    pub fn first_free(&self, w: &Widget) -> Option<Dest> {
        let taskbar = self.has(Dest::Left, &w.id) || self.has(Dest::Right, &w.id);
        [Dest::Panel, Dest::Right, Dest::Dash].into_iter().find(|&d| {
            w.homes & d.home() != 0
                && match d {
                    Dest::Right => !taskbar,
                    Dest::Dash => self.dash && !self.has(d, &w.id),
                    _ => !self.has(d, &w.id),
                }
        })
    }

    /// The settings for what's placed (the dashboard is `dash_tiles`).
    pub fn changes(&self, get: &dyn Fn(&str) -> String) -> Vec<(&'static str, String)> {
        let join = |d: Dest| self.list(d).iter().map(|s| s.id.as_str()).collect::<Vec<_>>().join(",");
        let mut panel: Vec<String> = self.list(Dest::Panel).iter().map(|s| panel_name(&s.id).to_string()).collect();
        for (at, name) in &self.kept_panel {
            panel.insert((*at).min(panel.len()), name.clone());
        }
        let notifications = self.has(Dest::Panel, "notifications");
        let mut out = vec![
            ("taskbar_left", join(Dest::Left)),
            ("taskbar_right", join(Dest::Right)),
            ("widgets_panel", panel.join(",")),
            ("widgets_notifications", notifications.to_string()),
        ];
        // Weather on the taskbar turns the weather on (it shows nothing otherwise).
        let weather = self.has(Dest::Left, "weather") || self.has(Dest::Right, "weather");
        if weather && get("weather") != "true" {
            out.push(("weather", "true".into()));
        }
        out.retain(|(k, v)| get(k) != *v);
        out
    }

    /// The dashboard's tiles for what's placed, those kept put back.
    pub fn dash_tiles(&self) -> Vec<Tile> {
        let mut out: Vec<Tile> = self
            .list(Dest::Dash)
            .iter()
            .map(|s| Tile { id: s.id.clone(), w: s.w, h: s.h, extra: s.extra.clone() })
            .collect();
        for (at, t) in &self.kept_dash {
            out.insert((*at).min(out.len()), t.clone());
        }
        out
    }
}

/// x, y, width, height (layout units).
pub type Rect = (f32, f32, f32, f32);

/// Each placed widget's box as drawn and as aimed at (see `Settings::wb_ease`).
pub type Slides = std::collections::HashMap<String, ([f32; 4], [f32; 4])>;

fn inside(r: Rect, x: f32, y: f32, grow: f32) -> bool {
    x >= r.0 - grow && x < r.0 + r.2 + grow && y >= r.1 - grow && y < r.1 + r.3 + grow
}

/// The screen's frame, the room round what's on it, and the stand under it.
const BEZEL: f32 = 7.0;
const DESK_PAD: f32 = 14.0;
const STAND: f32 = 22.0;
/// The taskbar: its height with one row of widgets, a widget's height, and
/// the gap between them.
const BAR_H: f32 = 38.0;
const PILL_H: f32 = 26.0;
const PILL_GAP: f32 = 5.0;
/// The taskbar's Start button and its clock, at its ends; its apps, in the middle.
const START_W: f32 = 38.0;
const CLOCK_W: f32 = 70.0;
const APPS_W: f32 = 64.0;
/// The panel: a cell (scaled from the real panel's 160 x 60), the gap
/// between cells, its padding and its title.
const CELL_W: f32 = 58.0;
const CELL_H: f32 = 24.0;
const CELL_GAP: f32 = 5.0;
const PANEL_PAD: f32 = 8.0;
const PANEL_HEAD: f32 = 20.0;
/// The phone: its frame, the room round the tiles, and between them.
const PHONE_BEZEL: f32 = 6.0;
const DASH_PAD: f32 = 5.0;
const DASH_GAP: f32 = 4.0;
/// The phone's name, under it.
const CAPTION_H: f32 = 24.0;
/// The dashboard's own settings by the phone: a choice's height, the gap
/// between two kinds, and how wide they are beside an upright phone.
const LOOK_H: f32 = 24.0;
const LOOK_GAP: f32 = 6.0;
const LOOK_W: f32 = 84.0;
/// A tile's settings: the box's padding, its title line, and a chip.
const INSPECT_PAD: f32 = 12.0;
const INSPECT_HEAD: f32 = 30.0;
const CHIP_H: f32 = 26.0;
const CHIP_GAP: f32 = 6.0;
/// Room for a typed setting's name, before its text box.
const TYPE_NAME_W: f32 = 84.0;
/// How big the corner that resizes a placed widget is.
const GRIP: f32 = 13.0;
/// The bank: its title, a tile (a picture of the widget over its name),
/// the gap between tiles, a group's name and the line under the tiles
/// saying what's pointed at. A widget being carried shrinks to a pill
/// `TILE_W` x `TILE_H`, small enough to drop on the taskbar's picture.
const BANK_HEAD: f32 = 30.0;
const BANK_W: f32 = 150.0;
const BANK_H: f32 = 92.0;
/// The name line at the bottom of a bank tile.
const BANK_NAME_H: f32 = 28.0;
pub const TILE_W: f32 = 124.0;
pub const TILE_H: f32 = 32.0;
const TILE_GAP: f32 = 8.0;
const GROUP_H: f32 = 24.0;
const HINT_H: f32 = 30.0;

/// The panel's look and the dashboard's orientation, for the picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    /// The panel's columns (each two cells).
    pub columns: usize,
    pub dash: deskdash::Look,
    /// How much room a tile's settings take under the picture (0: none shown).
    pub inspect: f32,
}

/// The dashboard's settings by the phone, a group a row: each choice's name
/// and what it makes of the look.
type LookChoice = (&'static str, fn(&mut deskdash::Look));
const LOOKS: [&[LookChoice]; 3] = [
    &[("Lying down", |l| l.portrait = false), ("Standing up", |l| l.portrait = true)],
    &[("Dark", |l| l.theme = 0), ("Black", |l| l.theme = 1), ("Light", |l| l.theme = 2)],
    &[("12-hour", |l| l.clock24 = false), ("24-hour", |l| l.clock24 = true)],
];

/// What a chip in a tile's settings does.
#[derive(Clone, Debug, PartialEq)]
enum Do {
    /// Nothing: it names the choices after it.
    Name,
    Set(&'static str, serde_json::Value),
    /// The widget's settings elsewhere in Settings (or its package's).
    More,
    /// A drop-down of one of many (`key`, its choices and which it is now).
    Menu(&'static str, &'static [(i64, &'static str)], i64),
    /// What deck button `n` (1 to 12) works on: picked from a list, or typed.
    Value(usize, deskdash::DeckAsk),
}

/// The text box (one of Settings' `edits`) that a deck button's address,
/// keys, command or path is typed in, over its chip.
pub const TYPING: &str = "widgets_typing";

/// The queued action (`winset::queue`) that opens a tile setting's
/// drop-down: a menu waits for its answer, so it opens once this window's
/// handler has returned.
pub const OPT_PICK: &str = "widgets_opt_pick";

/// The drop-down to open, from the box it drops from (screen pixels).
enum Asked {
    /// Items, the setting, and the value each item stands for.
    Pick(Vec<crate::menu::Entry>, RECT, &'static str, Vec<i64>),
    /// What deck button `n` works on, as it is now (the tile's `extra`).
    Value(usize, deskdash::DeckAsk, RECT, Option<serde_json::Value>),
}
static ASKED: std::sync::Mutex<Option<Asked>> = std::sync::Mutex::new(None);
/// A file or folder picked in Windows' box (on a thread of its own), for
/// the next `pick_opt`.
static BROWSED: std::sync::Mutex<Option<Picked>> = std::sync::Mutex::new(None);

/// What came of a tile setting's drop-down.
#[derive(Clone, Debug, PartialEq)]
pub enum Picked {
    /// Settings of the tile, set.
    Set(Vec<(&'static str, serde_json::Value)>),
    /// Deck button `n`'s path, to be typed.
    Type(usize),
    /// Deck button `n`'s file (or folder, true), to be picked in Windows' box.
    Browse(usize, bool),
}

/// Opens the drop-down asked for: what was picked. `apps` are Start's
/// (name, target), for a deck button that opens one.
pub fn pick_opt(owner: windows::Win32::Foundation::HWND, apps: &[(String, String)]) -> Option<Picked> {
    if let Some(p) = BROWSED.lock().unwrap_or_else(|e| e.into_inner()).take() {
        return Some(p);
    }
    let asked = ASKED.lock().unwrap_or_else(|e| e.into_inner()).take()?;
    let (list, at, picks) = match asked {
        Asked::Pick(list, at, key, values) => {
            (list, at, values.into_iter().map(|v| Picked::Set(vec![(key, v.into())])).collect())
        }
        Asked::Value(n, ask, at, extra) => {
            let (list, picks) = value_menu(n, ask, &extra, apps);
            (list, at, picks)
        }
    };
    crate::menu::set_anchor(at);
    let id = crate::menu::show(owner, list, crate::menu::Place::Cursor);
    picks.into_iter().nth(id.checked_sub(1)?)
}

/// A file or folder for deck button `n`, asked for in Windows' box on a
/// thread of its own (it's slow to load without Explorer); it comes back
/// through `pick_opt`.
pub fn browse(n: usize, folder: bool) {
    crate::shell::off_thread(move || {
        let path = if folder {
            crate::shell::choose_folder("Choose the folder the button opens")
        } else {
            crate::shell::choose_file("Choose what the button opens", &[("Programs and files", "*.*")])
        };
        let Some(path) = path else { return };
        let path = path.to_string_lossy().into_owned();
        let name = deskdash::deck_value_name(10, &path);
        *BROWSED.lock().unwrap_or_else(|e| e.into_inner()) = Some(Picked::Set(vec![
            (deskdash::DECK_B[n - 1], 10.into()),
            (deskdash::DECK_P[n - 1], path.into()),
            (deskdash::DECK_L[n - 1], name.into()),
        ]));
        crate::winset::queue(OPT_PICK);
    });
}

/// A pick has more choices than fit as chips: it drops down instead.
const MANY: usize = 6;

/// The drop-down's items for `choices` with `is` ticked.
fn opt_menu(choices: &[(i64, &str)], is: i64) -> Vec<crate::menu::Entry> {
    use crate::menu::{Entry, Item};
    choices
        .iter()
        .enumerate()
        .map(|(k, &(v, l))| Entry::Item(Item { id: k + 1, text: l.into(), checked: v == is, enabled: true, ..Default::default() }))
        .collect()
}

/// A deck button's setting `key` as words (trimmed).
fn deck_str(extra: &Option<serde_json::Value>, key: &str) -> String {
    deskdash::opt(extra, key).and_then(|v| v.as_str()).unwrap_or("").trim().to_string()
}

/// The menu of what deck button `n` can work on (`ask`), and what each item
/// does: the games found, Start's apps, the layouts or the macros.
fn value_menu(
    n: usize,
    ask: deskdash::DeckAsk,
    extra: &Option<serde_json::Value>,
    apps: &[(String, String)],
) -> (Vec<crate::menu::Entry>, Vec<Picked>) {
    use crate::menu::{Entry, Item};
    use deskdash::DeckAsk;
    let (pk, gk, lk) = (deskdash::DECK_P[n - 1], deskdash::DECK_G[n - 1], deskdash::DECK_L[n - 1]);
    let p = deck_str(extra, pk);
    let mut list = Vec::new();
    let mut picks = Vec::new();
    let mut add = |list: &mut Vec<Entry>, text: &str, icon: u32, checked: bool, pick: Picked| {
        picks.push(pick);
        list.push(Entry::Item(Item { id: picks.len(), text: text.into(), icon, checked, enabled: true, ..Default::default() }));
    };
    let none = |list: &mut Vec<Entry>, text: &str| {
        list.push(Entry::Item(Item { id: 0, text: text.into(), enabled: false, ..Default::default() }));
    };
    let set = |k: &'static str, v: &str| Picked::Set(vec![(k, v.into())]);
    match ask {
        DeckAsk::Layout => {
            for name in deskdash::layout_names() {
                let shown = deskdash::deck_value_name(16, &name);
                add(&mut list, &shown, 0, name == p, set(pk, &name));
            }
        }
        DeckAsk::Macro => {
            let names = deskdash::macro_names();
            if names.is_empty() {
                none(&mut list, "No macros yet: make one in Start > Edit macros");
            }
            for name in &names {
                add(&mut list, name, 0, *name == p, set(pk, name));
            }
        }
        DeckAsk::App => {
            let bk = deskdash::DECK_B[n - 1];
            let is = deskdash::opt(extra, bk).and_then(serde_json::Value::as_i64).unwrap_or(0);
            add(&mut list, "Browse for a program or file\u{2026}", 0xE838, false, Picked::Browse(n, false));
            add(&mut list, "Choose a folder\u{2026}", 0xE8B7, false, Picked::Browse(n, true));
            add(&mut list, "Type a path\u{2026}", 0xE70F, false, Picked::Type(n));
            // The games the dashboard found, started by their own launchers.
            let g = deck_str(extra, gk);
            let games = deskdash::games();
            if !games.is_empty() {
                list.push(Entry::Separator);
                list.push(Entry::Header("Games".into()));
            }
            for (key, name) in &games {
                let sets = vec![(bk, 9.into()), (gk, key.as_str().into())];
                add(&mut list, name, 0, is == 9 && *key == g, Picked::Set(sets));
            }
            // Only what Windows can open (not Cascade's own apps).
            let mut apps: Vec<&(String, String)> = apps
                .iter()
                .filter(|(_, t)| t.starts_with("shell:") || std::path::Path::new(t).is_absolute())
                .collect();
            apps.sort_by_key(|(n, _)| n.to_lowercase());
            // The button's own name follows the app, unless it was given another.
            let l = deck_str(extra, lk);
            let auto = l.is_empty() || l == deskdash::deck_value_name(10, &p) || apps.iter().any(|(n, t)| *t == p && *n == l);
            if !apps.is_empty() {
                list.push(Entry::Separator);
                list.push(Entry::Header("Start's apps".into()));
            }
            for (name, target) in apps {
                let mut sets = vec![(bk, 10.into()), (pk, target.as_str().into())];
                if auto {
                    sets.push((lk, name.as_str().into()));
                }
                add(&mut list, name, 0, is == 10 && *target == p, Picked::Set(sets));
            }
        }
        DeckAsk::Text(..) => add(&mut list, "Type\u{2026}", 0xE70F, false, Picked::Type(n)),
    }
    (list, picks)
}

/// What deck button `n` (doing `code`) works on, for its chip: the value
/// shortly, or what to do to give it one.
fn deck_value_label(extra: &Option<serde_json::Value>, n: usize, code: i64, ask: deskdash::DeckAsk) -> String {
    use deskdash::DeckAsk;
    let p = deck_str(extra, deskdash::DECK_P[n - 1]);
    let shown = match ask {
        DeckAsk::App if code == 9 => {
            let g = deck_str(extra, deskdash::DECK_G[n - 1]);
            if g.is_empty() {
                g
            } else {
                deskdash::games().into_iter().find(|(k, _)| *k == g).map_or(g, |(_, name)| name)
            }
        }
        DeckAsk::App if !p.is_empty() => {
            let l = deck_str(extra, deskdash::DECK_L[n - 1]);
            if l.is_empty() {
                deskdash::deck_value_name(code, &p)
            } else {
                l
            }
        }
        _ => deskdash::deck_value_name(code, &p),
    };
    let shown = if shown.chars().count() > 40 { format!("{}\u{2026}", shown.chars().take(39).collect::<String>()) } else { shown };
    match ask {
        DeckAsk::Text(what, _) if shown.is_empty() => format!("Type the {}\u{2026}", what.to_lowercase()),
        DeckAsk::Text(..) => shown,
        _ if shown.is_empty() => {
            let what = match ask {
                DeckAsk::App => "a game or app",
                DeckAsk::Layout => "a layout",
                _ => "a macro",
            };
            format!("Choose {what}\u{2026}  \u{25BE}")
        }
        _ => format!("{shown}  \u{25BE}"),
    }
}

/// One thing in a tile's settings: its words, whether it's on (None: a
/// button), what it does, and its box from the settings' corner.
#[derive(Clone, Debug)]
struct Chip {
    label: String,
    on: Option<bool>,
    act: Do,
    at: Rect,
    /// The rest of its row (a deck button's words being typed).
    full: bool,
    /// Starts a row: each setting with a name has one of its own, so they
    /// read down the box instead of running on across it.
    row: bool,
}

/// The settings of the dashboard tile that was clicked.
#[derive(Clone, Debug)]
struct Inspect {
    /// Its place on the dashboard.
    tile: usize,
    chips: Vec<Chip>,
    h: f32,
}

/// The chips for a tile of widget `s`: its settings as they are, then a
/// button. `gpus` are the graphics cards' names; `more` says it has
/// settings elsewhere too; `typing`, the deck button whose words are being typed.
fn chips_for(s: &Slot, gpus: &[String], more: bool, typing: Option<usize>) -> Vec<Chip> {
    let chip = |label: &str, on: Option<bool>, act: Do| {
        let row = act == Do::Name || act == Do::More;
        Chip { label: label.into(), on, act, at: Rect::default(), full: false, row }
    };
    let mut out: Vec<Chip> = Vec::new();
    // Switches share a row, started after a named setting's.
    let mut switches = false;
    let deck = s.id == "deck";
    let keys = if deck { deskdash::deck_shown(&s.extra) } else { 0 };
    for &(key, label, kind) in deskdash::options(&s.id) {
        let now = deskdash::opt(&s.extra, key);
        // A deck's buttons past the last in use and one more stay out of the way.
        if deck && key.strip_prefix('b').and_then(|n| n.parse::<usize>().ok()).is_some_and(|n| n > keys) {
            continue;
        }
        match kind {
            deskdash::Kind::Switch(def) => {
                let on = now.and_then(|v| v.as_bool()).or(def).unwrap_or(s.w > 1 || s.h > 1);
                let mut c = chip(label, Some(on), Do::Set(key, (!on).into()));
                c.row = !switches && !out.is_empty();
                out.push(c);
                switches = true;
                continue;
            }
            deskdash::Kind::Pick(choices, def) if choices.len() > MANY => {
                let is = now.and_then(|v| v.as_i64()).unwrap_or(def);
                let shown = if deck { deskdash::deck_shown_as(is) } else { is };
                let name = choices.iter().find(|c| c.0 == shown).map_or("Other", |c| c.1);
                out.push(chip(label, None, Do::Name));
                out.push(chip(&format!("{name}  \u{25BE}"), None, Do::Menu(key, choices, is)));
                // What a deck button works on, after what it does.
                let n = key.strip_prefix('b').and_then(|n| n.parse::<usize>().ok()).filter(|n| (1..=12).contains(n));
                if let (true, Some(n), Some(ask)) = (deck, n, deskdash::deck_ask(is)) {
                    let mut c = chip(&deck_value_label(&s.extra, n, is, ask), None, Do::Value(n, ask));
                    c.full = typing == Some(n);
                    out.push(c);
                }
            }
            deskdash::Kind::Pick(choices, def) => {
                let is = now.and_then(|v| v.as_i64()).unwrap_or(def);
                out.push(chip(label, None, Do::Name));
                out.extend(choices.iter().map(|&(v, l)| chip(l, Some(v == is), Do::Set(key, v.into()))));
            }
            deskdash::Kind::Gpu if gpus.len() > 1 => {
                let is = now.and_then(|v| v.as_u64()).unwrap_or(0).min(gpus.len() as u64 - 1);
                out.push(chip(label, None, Do::Name));
                out.extend(gpus.iter().zip(0u64..).map(|(g, k)| chip(g, Some(k == is), Do::Set(key, k.into()))));
            }
            deskdash::Kind::Gpu => {}
        }
        switches = false;
    }
    if more {
        out.push(chip("More settings\u{2026}", None, Do::More));
    }
    out
}

/// Puts `chips` in rows `w` wide (`text_w` is a label's width), and says
/// how tall they are. A named setting starts a row, with its name in a
/// column and its drop-downs lined up after it; its choices wrap under
/// themselves, not under the name.
fn place_chips(chips: &mut [Chip], w: f32, text_w: &dyn Fn(&str) -> f32) -> f32 {
    let own = |c: &Chip| text_w(&c.label) + if c.act == Do::Name { 4.0 } else { 22.0 };
    let column = |of: &dyn Fn(&Do) -> bool| chips.iter().filter(|c| of(&c.act)).map(own).fold(0.0, f32::max).min(w * 0.4);
    let name_w = column(&|d| *d == Do::Name);
    let menu_w = column(&|d| matches!(d, Do::Menu(..)));
    let (mut x, mut y, mut indent) = (0.0, 0.0, 0.0);
    for c in chips.iter_mut() {
        let mut cw = match c.act {
            Do::Name => name_w,
            Do::Menu(..) => own(c).max(menu_w).min(w),
            _ => own(c).min(w),
        };
        if c.row && x > 0.0 {
            (x, indent) = (0.0, 0.0);
            y += CHIP_H + CHIP_GAP;
        }
        if c.full {
            // The rest of the row, if there's room enough to type in.
            cw = w - x;
            if cw < 200.0 && x > indent {
                x = indent;
                y += CHIP_H + CHIP_GAP;
                cw = w - x;
            }
        } else if x > indent && x + cw > w {
            x = indent;
            y += CHIP_H + CHIP_GAP;
        }
        c.at = (x, y, cw, CHIP_H);
        x += cw + CHIP_GAP;
        if c.act == Do::Name {
            indent = x;
        }
    }
    if chips.is_empty() {
        0.0
    } else {
        y + CHIP_H
    }
}

/// Where everything on the picture is.
#[derive(Clone, Debug, Default)]
pub struct Layout {
    pub monitor: Rect,
    pub desk: Rect,
    pub bar: Rect,
    pub apps: Rect,
    pub clock: Rect,
    pub panel: Rect,
    pub phone: Option<Rect>,
    /// The phone's screen, and its cell count across and down (pages of four).
    pub screen: Rect,
    pub dash_grid: (usize, usize),
    /// The dashboard's settings by the phone: (group, choice) of `LOOKS` and its box.
    pub looks: Vec<((usize, usize), Rect)>,
    /// How far apart two cells start, on the panel and on the phone, and how
    /// many cells across the panel is.
    pub panel_pitch: (f32, f32),
    pub dash_pitch: (f32, f32),
    pub panel_cells: u8,
    /// Where a tile's settings go (no height: none shown).
    pub inspect: Rect,
    /// Each placed widget: its place, its index there, its box, and whether
    /// it's only its glyph (a crowded taskbar, a small card).
    pub items: Vec<(Dest, usize, Rect, bool)>,
    /// The bank's title line, each widget's tile (by its index in the bank),
    /// where "From packages" goes, and the line saying what's pointed at.
    pub bank_top: f32,
    pub bank: Vec<(usize, Rect)>,
    pub packages_at: Option<f32>,
    pub hint: Rect,
    pub h: f32,
}

impl Layout {
    /// The place a widget dropped at (x, y) goes, if `homes` lets it.
    pub fn dest_at(&self, x: f32, y: f32, homes: u8) -> Option<Dest> {
        if homes & TASKBAR != 0 && inside(self.bar, x, y, 8.0) {
            let mid = self.apps.0 + self.apps.2 / 2.0;
            return Some(if x < mid { Dest::Left } else { Dest::Right });
        }
        if homes & PANEL != 0 && inside(self.panel, x, y, 10.0) {
            return Some(Dest::Panel);
        }
        // The phone is small: near it counts (its caption under it too).
        if homes & DASH != 0 && self.phone.is_some_and(|r| inside(r, x, y, 18.0)) {
            return Some(Dest::Dash);
        }
        None
    }

    /// The place in `d`'s list a widget dropped at (x, y) takes.
    pub fn insert_at(&self, d: Dest, x: f32, y: f32) -> usize {
        let mine: Vec<(usize, Rect)> = self.items.iter().filter(|it| it.0 == d).map(|it| (it.1, it.2)).collect();
        if mine.is_empty() {
            return 0;
        }
        if matches!(d, Dest::Left | Dest::Right) {
            // Rows, left to right: the ones before the pointer.
            return mine
                .iter()
                .filter(|(_, r)| {
                    let cy = r.1 + r.3 / 2.0;
                    cy + r.3 / 2.0 + PILL_GAP / 2.0 < y
                        || ((cy - y).abs() <= (r.3 + PILL_GAP) / 2.0 && r.0 + r.2 / 2.0 < x)
                })
                .count();
        }
        // Cards and tiles: before or after the nearest one.
        let centre = |r: &Rect| (r.0 + r.2 / 2.0, r.1 + r.3 / 2.0);
        let dist = |r: &Rect| {
            let dx = (r.0 - x).max(x - (r.0 + r.2)).max(0.0);
            let dy = (r.1 - y).max(y - (r.1 + r.3)).max(0.0);
            dx * dx + dy * dy
        };
        let &(k, r) = mine.iter().min_by(|a, b| dist(&a.1).total_cmp(&dist(&b.1))).unwrap();
        let (cx, cy) = centre(&r);
        let after = if (x - cx).abs() < r.2 / 4.0 { y > cy } else { x > cx };
        k + after as usize
    }
}

/// Taskbar widgets laid out in a zone `w` wide: (x offset, row, width) of
/// each, and whether they're glyphs only. With their names if they fit in
/// one row, else glyphs, in as many rows as that takes.
fn pills(labels: &[f32], w: f32) -> (Vec<(f32, usize, f32)>, bool, usize) {
    let full: f32 = labels.iter().sum::<f32>() + PILL_GAP * labels.len().saturating_sub(1) as f32;
    let compact = full > w;
    let mut out = Vec::new();
    let (mut x, mut row) = (0.0, 0);
    for &lw in labels {
        let pw = if compact { PILL_H + 2.0 } else { lw };
        if x > 0.0 && x + pw > w {
            x = 0.0;
            row += 1;
        }
        out.push((x, row, pw));
        x += pw + PILL_GAP;
    }
    let rows = if labels.is_empty() { 1 } else { row + 1 };
    (out, compact, rows)
}

/// The dashboard's tiles packed as its page packs them: two rows across
/// (landscape, columns of pages four wide) or two columns down (portrait).
/// Each tile's (column, row) and the columns and rows used.
pub fn dash_pack(tiles: &[Slot], portrait: bool) -> (Vec<(usize, usize)>, usize, usize) {
    // A tile put in a cell of its own ("at": [column, row]) stays there,
    // as on the phone (`fixedOf` in dash.html).
    let fixed: Vec<Option<(usize, usize)>> = tiles.iter().map(|t| dash_at(&t.extra)).collect();
    if portrait {
        let sizes: Vec<grid::Cells> = tiles.iter().map(|t| (t.w.min(2), t.h)).collect();
        let at = grid::pack_around(&sizes, &fixed, 2);
        let rows = grid::rows_used(&sizes, &at);
        (at, 2, rows)
    } else {
        // Across is down, turned: pack the tiles on their sides into two "columns".
        let sizes: Vec<grid::Cells> = tiles.iter().map(|t| (t.h.min(2), t.w)).collect();
        let turned: Vec<Option<(usize, usize)>> = fixed.iter().map(|a| a.map(|(c, r)| (r, c))).collect();
        let at = grid::pack_around(&sizes, &turned, 2);
        let cols = grid::rows_used(&sizes, &at);
        (at.into_iter().map(|(r, c)| (c, r)).collect(), cols, 2)
    }
}

/// A dashboard tile's cell of its own, if it has one: (column, row).
pub fn dash_at(extra: &Option<serde_json::Value>) -> Option<(usize, usize)> {
    let a = extra.as_ref()?.get("at")?.as_array()?;
    let n = |k: usize| a.get(k)?.as_u64().filter(|n| *n < 64).map(|n| n as usize);
    (a.len() == 2).then_some((n(0)?, n(1)?))
}

/// A dashboard tile's extra fields with its cell set (None: it flows).
fn with_at(extra: &Option<serde_json::Value>, at: Option<(usize, usize)>) -> Option<serde_json::Value> {
    let mut e = extra.clone().filter(serde_json::Value::is_object).unwrap_or_else(|| serde_json::json!({}));
    let map = e.as_object_mut()?;
    match at {
        Some((c, r)) => {
            map.insert("at".into(), serde_json::json!([c, r]));
        }
        None => {
            map.remove("at");
        }
    }
    (!map.is_empty()).then_some(e)
}

/// Where the dashboard's tiles go on the phone's `screen`: each one's box,
/// and the cells across and down (whole pages of four).
pub fn dash_rects(screen: Rect, tiles: &[Slot], portrait: bool) -> (Vec<Rect>, (usize, usize)) {
    let (at, cols, rows) = dash_pack(tiles, portrait);
    let (cols, rows) = if portrait { (2, rows.max(4)) } else { (cols.max(4), 2) };
    let (sx, sy, sw, sh) = screen;
    let cell_w = (sw - 2.0 * DASH_PAD - (cols - 1) as f32 * DASH_GAP) / cols as f32;
    let cell_h = (sh - 2.0 * DASH_PAD - (rows - 1) as f32 * DASH_GAP) / rows as f32;
    let rects = tiles
        .iter()
        .zip(&at)
        .map(|(t, &(c, r))| {
            let (tw, th) = if portrait { (t.w.min(2), t.h) } else { (t.w, t.h.min(2)) };
            (
                sx + DASH_PAD + c as f32 * (cell_w + DASH_GAP),
                sy + DASH_PAD + r as f32 * (cell_h + DASH_GAP),
                tw as f32 * cell_w + (tw - 1) as f32 * DASH_GAP,
                th as f32 * cell_h + (th - 1) as f32 * DASH_GAP,
            )
        })
        .collect();
    (rects, (cols, rows))
}

/// The cell of the phone's `screen` at (x, y), as `dash_rects` lays
/// `tiles` out (None: not on the screen).
pub fn dash_cell_at(screen: Rect, tiles: &[Slot], portrait: bool, x: f32, y: f32) -> Option<(usize, usize)> {
    let (_, (cols, rows)) = dash_rects(screen, tiles, portrait);
    let (sx, sy, sw, sh) = screen;
    if !inside(screen, x, y, 0.0) {
        return None;
    }
    let pitch_w = (sw - 2.0 * DASH_PAD + DASH_GAP) / cols as f32;
    let pitch_h = (sh - 2.0 * DASH_PAD + DASH_GAP) / rows as f32;
    let c = ((x - sx - DASH_PAD) / pitch_w).floor().clamp(0.0, cols as f32 - 1.0) as usize;
    let r = ((y - sy - DASH_PAD) / pitch_h).floor().clamp(0.0, rows as f32 - 1.0) as usize;
    Some((c, r))
}

/// `s` put in cell `at` of the dashboard (made to fit across), and any of
/// `others` there let go of their cells.
fn dash_put(s: &mut Slot, others: &mut [Slot], at: (usize, usize), portrait: bool) {
    let (w, h) = (s.w.max(1) as usize, s.h.max(1) as usize);
    let at = if portrait { (at.0.min(2usize.saturating_sub(w)), at.1) } else { (at.0, at.1.min(2usize.saturating_sub(h))) };
    s.extra = with_at(&s.extra, Some(at));
    for o in others {
        if let Some(b) = dash_at(&o.extra) {
            let (ow, oh) = (o.w.max(1) as usize, o.h.max(1) as usize);
            if b.0 < at.0 + w && at.0 < b.0 + ow && b.1 < at.1 + h && at.1 < b.1 + oh {
                o.extra = with_at(&o.extra, None);
            }
        }
    }
}

/// Where in the dashboard's `tiles` a tile `s` dropped at (x, y) goes: the
/// place that packs it nearest the pointer, so it lands where it's let go
/// and the others make room (the page packs tiles into gaps, so the nearest
/// neighbour alone doesn't say).
pub fn dash_insert_at(screen: Rect, tiles: &[Slot], s: &Slot, portrait: bool, x: f32, y: f32) -> usize {
    let score = |k: usize| {
        let mut with = tiles.to_vec();
        with.insert(k, s.clone());
        let (rects, _) = dash_rects(screen, &with, portrait);
        let r = rects[k];
        let dx = (r.0 - x).max(x - (r.0 + r.2)).max(0.0);
        let dy = (r.1 - y).max(y - (r.1 + r.3)).max(0.0);
        let (cx, cy) = (r.0 + r.2 / 2.0, r.1 + r.3 / 2.0);
        // Inside the box beats near it; then the nearer centre.
        (dx * dx + dy * dy) * 100.0 + (cx - x).powi(2) + (cy - y).powi(2)
    };
    (0..=tiles.len()).min_by(|&a, &b| score(a).total_cmp(&score(b))).unwrap_or(0)
}

/// The whole picture and the bank, at (x, y), `w` wide. `label_w` is a
/// taskbar widget's width with its name.
pub fn layout(
    x: f32,
    y: f32,
    w: f32,
    placed: &Placed,
    bank: &[Widget],
    look: Look,
    label_w: &dyn Fn(&str) -> f32,
) -> Layout {
    let mut l = Layout::default();
    let label = |id: &str| bank.iter().find(|b| b.id == id).map_or(id, |b| b.label.as_str()).to_string();
    // The phone beside the screen when there's room, under it when not.
    let side = placed.dash && w >= 620.0;
    let phone_col = if side { (w * 0.32).clamp(210.0, 340.0) } else { 0.0 };
    let mon_w = if side { w - phone_col - 28.0 } else { w };
    let desk_w = mon_w - 2.0 * BEZEL;

    // The panel: its columns of two cells, narrower cells if it'd fill the
    // screen. Like the real one, a single column too tall for the screen goes
    // to two, and the picture's cells get shorter before the screen grows.
    let span = |n: u8, cell: f32| n.max(1) as f32 * cell + (n.max(1) - 1) as f32 * CELL_GAP;
    let cards = placed.list(Dest::Panel);
    let natural_h = desk_w * 0.5625;
    let room_h = natural_h - BAR_H - 6.0 - 10.0 - DESK_PAD - PANEL_HEAD - 2.0 * PANEL_PAD;
    let pack_in = |cells: u8| {
        let sizes: Vec<grid::Cells> = cards.iter().map(|s| (s.w.min(cells).max(1), s.h.max(1))).collect();
        let at = grid::pack(&sizes, cells as usize);
        let rows = grid::rows_used(&sizes, &at).max(2) as u8;
        (sizes, at, rows)
    };
    let mut cells = (look.columns.clamp(1, 4) * 2) as u8;
    let (mut sizes, mut at, mut rows) = pack_in(cells);
    if cells == 2 && cards.len() > 1 && span(rows, CELL_H) > room_h {
        cells = 4;
        (sizes, at, rows) = pack_in(cells);
    }
    let ch = ((room_h - (rows - 1) as f32 * CELL_GAP) / rows as f32).clamp(14.0, CELL_H);
    let room = desk_w * 0.62 - 2.0 * PANEL_PAD;
    let natural = grid::span(cells, CELL_W);
    let cw = if natural > room { ((room - (cells - 1) as f32 * CELL_GAP) / cells as f32).max(26.0) } else { CELL_W };
    let panel_w = 2.0 * PANEL_PAD + span(cells, cw);
    let panel_h = PANEL_HEAD + PANEL_PAD + span(rows, ch) + PANEL_PAD;

    // The taskbar's zones, either side of the apps.
    let zone_w = ((desk_w - 12.0 - START_W - CLOCK_W - APPS_W) / 2.0 - 12.0).max(PILL_H + 2.0);
    let left: Vec<f32> = placed.list(Dest::Left).iter().map(|s| label_w(&label(&s.id))).collect();
    let right: Vec<f32> = placed.list(Dest::Right).iter().map(|s| label_w(&label(&s.id))).collect();
    let (lp, lc, lr) = pills(&left, zone_w);
    let (rp, rc, rr) = pills(&right, zone_w);
    let bar_rows = lr.max(rr);
    let bar_h = BAR_H + (bar_rows - 1) as f32 * (PILL_H + PILL_GAP);

    let desk_h = (panel_h + 10.0 + bar_h + 6.0 + DESK_PAD).max(natural_h).max(210.0);
    l.monitor = (x, y, mon_w, desk_h + 2.0 * BEZEL);
    l.desk = (x + BEZEL, y + BEZEL, desk_w, desk_h);
    let (dx, dy) = (l.desk.0, l.desk.1);
    // A floating taskbar, off the screen's bottom edge.
    l.bar = (dx + 6.0, dy + desk_h - bar_h - 6.0, desk_w - 12.0, bar_h);
    let (bx, by, bw) = (l.bar.0, l.bar.1, l.bar.2);
    l.apps = (bx + (bw - APPS_W) / 2.0, by, APPS_W, BAR_H);
    l.clock = (bx + bw - CLOCK_W, by, CLOCK_W, BAR_H);
    let lx0 = bx + START_W + 6.0;
    for (k, &(ox, row, pw)) in lp.iter().enumerate() {
        let r = (lx0 + ox, by + (BAR_H - PILL_H) / 2.0 + row as f32 * (PILL_H + PILL_GAP), pw, PILL_H);
        l.items.push((Dest::Left, k, r, lc));
    }
    // The right side's widgets sit against the clock, each row to the right.
    let rx1 = l.clock.0 - 6.0;
    for (k, &(ox, row, pw)) in rp.iter().enumerate() {
        let row_w = rp.iter().filter(|p| p.1 == row).map(|p| p.0 + p.2).fold(0.0, f32::max);
        let r = (rx1 - row_w + ox, by + (BAR_H - PILL_H) / 2.0 + row as f32 * (PILL_H + PILL_GAP), pw, PILL_H);
        l.items.push((Dest::Right, k, r, rc));
    }
    // The panel opens off the bar's far end.
    l.panel = (dx + desk_w - DESK_PAD - panel_w, by - 10.0 - panel_h, panel_w, panel_h);
    l.panel_pitch = (cw + CELL_GAP, ch + CELL_GAP);
    l.panel_cells = cells;
    let (gx, gy) = (l.panel.0 + PANEL_PAD, l.panel.1 + PANEL_HEAD + PANEL_PAD);
    for (k, (&(c, r), &(sw, sh))) in at.iter().zip(&sizes).enumerate() {
        let rect = (gx + c as f32 * (cw + CELL_GAP), gy + r as f32 * (ch + CELL_GAP), span(sw, cw), span(sh, ch));
        l.items.push((Dest::Panel, k, rect, rect.2 < 84.0 || rect.3 < 18.0));
    }
    let mut bottom = l.monitor.1 + l.monitor.3 + STAND;

    if placed.dash {
        // Its settings go under it lying down, and beside it standing up.
        let portrait = look.dash.portrait;
        let looks_h = LOOKS.len() as f32 * (LOOK_H + LOOK_GAP);
        let (pw, ph) = if portrait {
            let ph = if side { (l.monitor.3 - CAPTION_H).min((phone_col - LOOK_W - 10.0) * 20.0 / 9.0) } else { 300.0 };
            (ph * 9.0 / 20.0, ph)
        } else {
            let pw = if side { phone_col } else { w.min(340.0) };
            (pw, pw * 9.0 / 20.0)
        };
        let (group_w, group_h) =
            if portrait { (pw + 10.0 + LOOK_W, ph + CAPTION_H) } else { (pw, ph + CAPTION_H + looks_h) };
        let (px, py) = if side {
            // Level with the screen's middle.
            (x + w - phone_col + (phone_col - group_w) / 2.0, l.monitor.1 + ((l.monitor.3 - group_h) / 2.0).max(0.0))
        } else {
            (x + (w - group_w) / 2.0, bottom + 14.0)
        };
        let phone = (px, py, pw, ph);
        l.phone = Some(phone);
        l.screen = (px + PHONE_BEZEL, py + PHONE_BEZEL, pw - 2.0 * PHONE_BEZEL, ph - 2.0 * PHONE_BEZEL);
        let (rects, grid) = dash_rects(l.screen, placed.list(Dest::Dash), portrait);
        l.dash_grid = grid;
        l.dash_pitch = (
            (l.screen.2 - 2.0 * DASH_PAD + DASH_GAP) / grid.0 as f32,
            (l.screen.3 - 2.0 * DASH_PAD + DASH_GAP) / grid.1 as f32,
        );
        for (k, rect) in rects.into_iter().enumerate() {
            l.items.push((Dest::Dash, k, rect, rect.2 < 70.0 || rect.3 < 30.0));
        }
        if portrait {
            // A column of choices beside the phone, a gap between kinds.
            let count = LOOKS.iter().map(|g| g.len()).sum::<usize>() as f32;
            let tall = count * LOOK_H + (LOOKS.len() - 1) as f32 * LOOK_GAP * 2.0;
            let mut ly = py + ((ph - tall) / 2.0).max(0.0);
            for (g, group) in LOOKS.iter().enumerate() {
                for k in 0..group.len() {
                    l.looks.push(((g, k), (px + pw + 10.0, ly, LOOK_W, LOOK_H)));
                    ly += LOOK_H;
                }
                ly += LOOK_GAP * 2.0;
            }
            bottom = bottom.max(ly);
        } else {
            for (g, group) in LOOKS.iter().enumerate() {
                let each = pw / group.len() as f32;
                let ly = py + ph + CAPTION_H + LOOK_GAP + g as f32 * (LOOK_H + LOOK_GAP);
                for k in 0..group.len() {
                    l.looks.push(((g, k), (px + k as f32 * each, ly, each, LOOK_H)));
                }
            }
        }
        bottom = bottom.max(py + group_h);
    }

    l.inspect = (x, bottom + 14.0, w, look.inspect);
    if look.inspect > 0.0 {
        bottom += 14.0 + look.inspect;
    }

    // The bank, wrapping; packages' widgets after Cascade's, under their own name.
    l.bank_top = bottom + 16.0;
    let per = (((w + TILE_GAP) / (BANK_W + TILE_GAP)).floor() as usize).max(1);
    let mut ty = l.bank_top + BANK_HEAD;
    let mut col = 0;
    let mut in_packages = false;
    for (k, b) in bank.iter().enumerate() {
        if b.package && !in_packages {
            in_packages = true;
            if col > 0 {
                ty += BANK_H + TILE_GAP;
                col = 0;
            }
            l.packages_at = Some(ty);
            ty += GROUP_H;
        }
        if col == per {
            col = 0;
            ty += BANK_H + TILE_GAP;
        }
        l.bank.push((k, (x + col as f32 * (BANK_W + TILE_GAP), ty, BANK_W, BANK_H)));
        col += 1;
    }
    let end = if l.bank.is_empty() { ty } else { ty + BANK_H };
    l.hint = (x, end + 4.0, w, HINT_H);
    l.h = l.hint.1 + l.hint.3 - y;
    l
}

/// A part of the widgets row the pointer can be on.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum WPart {
    /// A widget in the bank, by its index there.
    Bank(usize),
    /// A placed widget.
    Placed(Dest, usize),
    /// A placed widget's ×.
    Remove(Dest, usize),
    /// A placed widget's corner, dragged to resize it (true: its top-left one).
    Size(Dest, usize, bool),
    /// One of the dashboard's settings by the phone (see `LOOKS`).
    Look(usize, usize),
    /// Something in the clicked tile's settings, by its place there, and
    /// the button that puts them away.
    Chip(usize),
    Close,
}

/// A placed widget being resized: its size when its corner was picked up,
/// how far apart cells are there, and what it can be.
#[derive(Clone, Copy, Debug)]
struct Sizing {
    cells: grid::Cells,
    pitch: (f32, f32),
    limits: grid::Limits,
    /// How many cells across its place is.
    across: u8,
    /// Held by its top-left corner (that grows up and left).
    tl: bool,
    /// On the phone: the cell past its bottom-right corner (column, row),
    /// and which way up the phone is.
    br: Option<(usize, usize)>,
    portrait: bool,
}

impl Sizing {
    /// The size once the corner has gone (`dx`, `dy`): whole cells.
    fn at(&self, dx: f32, dy: f32) -> grid::Cells {
        let to = |n: u8, d: f32, pitch: f32| (n as f32 + (d / pitch.max(1.0)).round()).clamp(1.0, 24.0) as u8;
        let size = (to(self.cells.0, dx, self.pitch.0), to(self.cells.1, dy, self.pitch.1));
        self.limits.clamp(size, self.across)
    }
}

/// A widget being dragged: where from, which, where the pointer is and
/// where in the tile it was picked up (layout units).
#[derive(Clone, Debug)]
pub struct WbDrag {
    pub row: usize,
    from: Option<(Dest, usize)>,
    bank: usize,
    start: (f32, f32),
    at: (f32, f32),
    grab: (f32, f32),
    moved: bool,
    /// Its corner is what's held: it's resized, not carried.
    sizing: Option<Sizing>,
}

/// Where a placed widget's × is: (centre x, centre y, radius).
fn remove_dot(r: Rect) -> (f32, f32, f32) {
    (r.0 + r.2 - 3.0, r.1 + 3.0, 7.0)
}

/// The corner of a placed widget that resizes it.
fn grip(r: Rect) -> Rect {
    let (w, h) = (GRIP.min(r.2 * 0.45), GRIP.min(r.3 * 0.6));
    (r.0 + r.2 - w, r.1 + r.3 - h, w, h)
}

/// Its top-left corner, which resizes it too (growing up and left).
fn grip_tl(r: Rect) -> Rect {
    let (w, h) = (GRIP.min(r.2 * 0.45), GRIP.min(r.3 * 0.4));
    (r.0, r.1, w, h)
}

/// The setting a placed widget's click opens: a page ("pg_…") or a row.
fn settings_of(id: &str, d: Dest) -> Option<&'static str> {
    Some(match (id, d) {
        ("weather", _) => "pg_weather",
        ("calendar" | "focus", _) => "pg_calendar",
        ("clocks", _) => "pg_clocks",
        ("gpu", Dest::Left | Dest::Right) => "pg_gpu",
        ("system", Dest::Panel) => "gpu_cards",
        ("music", Dest::Left | Dest::Right | Dest::Panel) => "widget_visualizer",
        ("cpu" | "ram" | "net", Dest::Left | Dest::Right) => "stats_seconds",
        ("desktops", _) => "desktops_style",
        _ => return None,
    })
}

/// Whether `w` has settings outside this row: a page or row of Settings, or
/// its package's own.
fn has_more(w: &Widget, d: Dest) -> bool {
    if w.package {
        let pkg = w.id.split('.').next().unwrap_or("");
        crate::packages::get(pkg).is_some_and(|p| !p.m.settings.is_empty() || !p.m.options.is_empty())
    } else {
        settings_of(&w.id, d).is_some()
    }
}

/// The button that puts a tile's settings (in `r`) away.
fn close_box(r: Rect) -> Rect {
    (r.0 + r.2 - INSPECT_HEAD, r.1, INSPECT_HEAD, INSPECT_HEAD)
}

impl Settings {
    /// The bank and what's placed, as the settings and the dashboard's file say now.
    fn wb_state(&self, get: &dyn Fn(&str) -> String) -> (Vec<Widget>, Placed, Look) {
        let dash = deskdash::present();
        let pkgs = crate::widgets::board_items();
        let bank = bank(dash, &pkgs);
        let style = get("widgets_style");
        let cells = |id: &str| crate::widgets::board_cells(panel_name(id), &style);
        let placed = Placed::read(get, &bank, dash.then(deskdash::tiles), &cells);
        let columns = get("widgets_columns").trim().parse::<usize>().unwrap_or(1).clamp(1, 4);
        let mut look = Look { columns, dash: if dash { deskdash::look() } else { Default::default() }, inspect: 0.0 };
        if let Some(n) = self.wb_inspect(&bank, &placed) {
            look.inspect = n.h;
        }
        (bank, placed, look)
    }

    /// The clicked tile's settings, laid out (None: no tile was clicked, or it's gone).
    fn wb_inspect(&self, bank: &[Widget], placed: &Placed) -> Option<Inspect> {
        let (at, id) = self.wb_tile.as_ref()?;
        let tiles = placed.list(Dest::Dash);
        // Where it was, or where it's gone since.
        let tile = match tiles.get(*at) {
            Some(s) if &s.id == id => *at,
            _ => tiles.iter().position(|s| &s.id == id)?,
        };
        let w = bank.iter().find(|w| &w.id == id)?;
        let mut chips = chips_for(&tiles[tile], &crate::sysmon::gpu_names(), has_more(w, Dest::Dash), self.wb_typing.get());
        if chips.is_empty() {
            return None;
        }
        let text_w = |s: &str| self.measure.as_ref().map_or(s.len() as f32 * 6.5, |m| m.width(s, &m.small));
        let h = place_chips(&mut chips, self.content_w() - 2.0 * INSPECT_PAD, &text_w);
        Some(Inspect { tile, chips, h: INSPECT_HEAD + h + INSPECT_PAD })
    }

    fn wb_label_w(&self, label: &str) -> f32 {
        let m = self.measure.as_ref();
        34.0 + m.map_or(label.len() as f32 * 6.5, |m| m.width(label, &m.small)) + 10.0
    }

    fn wb_layout_at(&self, area: (f32, f32, f32), placed: &Placed, bank: &[Widget], look: Look) -> Layout {
        layout(area.0, area.1, area.2, placed, bank, look, &|s| self.wb_label_w(s))
    }

    /// The row's content height for a page `content_w()` wide.
    pub(super) fn wb_height(&self, get: &dyn Fn(&str) -> String) -> f32 {
        let (bank, placed, look) = self.wb_state(get);
        self.wb_layout_at((0.0, 0.0, self.content_w()), &placed, &bank, look).h
    }

    pub(super) fn wb_hit(
        &self,
        i: usize,
        area: (f32, f32, f32, f32),
        lx: f32,
        ly: f32,
        get: &dyn Fn(&str) -> String,
    ) -> Option<Hit> {
        let (bank, placed, look) = self.wb_state(get);
        let l = self.wb_layout_at((area.0, area.1, area.2), &placed, &bank, look);
        if let Some(&((g, k), _)) = l.looks.iter().find(|(_, r)| inside(*r, lx, ly, 0.0)) {
            return Some(Hit::Wb(i, WPart::Look(g, k)));
        }
        if inside(l.inspect, lx, ly, 0.0) {
            if inside(close_box(l.inspect), lx, ly, 0.0) {
                return Some(Hit::Wb(i, WPart::Close));
            }
            let n = self.wb_inspect(&bank, &placed)?;
            let (cx, cy) = (l.inspect.0 + INSPECT_PAD, l.inspect.1 + INSPECT_HEAD);
            return n
                .chips
                .iter()
                .position(|c| c.act != Do::Name && inside((cx + c.at.0, cy + c.at.1, c.at.2, c.at.3), lx, ly, 0.0))
                .map(|k| Hit::Wb(i, WPart::Chip(k)));
        }
        let on = |d: Dest, k: usize| {
            [WPart::Placed(d, k), WPart::Remove(d, k), WPart::Size(d, k, false), WPart::Size(d, k, true)]
                .iter()
                .any(|&part| self.hovered == Some(Hit::Wb(i, part)))
        };
        for &(d, k, r, _) in &l.items {
            let (cx, cy, rad) = remove_dot(r);
            if (lx - cx).hypot(ly - cy) <= rad && on(d, k) {
                return Some(Hit::Wb(i, WPart::Remove(d, k)));
            }
        }
        for &(d, k, r, _) in &l.items {
            if inside(r, lx, ly, 0.0) {
                let sizes = matches!(d, Dest::Panel | Dest::Dash);
                if sizes && inside(grip(r), lx, ly, 0.0) {
                    return Some(Hit::Wb(i, WPart::Size(d, k, false)));
                }
                if sizes && inside(grip_tl(r), lx, ly, 0.0) {
                    return Some(Hit::Wb(i, WPart::Size(d, k, true)));
                }
                return Some(Hit::Wb(i, WPart::Placed(d, k)));
            }
        }
        l.bank.iter().find(|(_, r)| inside(*r, lx, ly, 0.0)).map(|&(k, _)| Hit::Wb(i, WPart::Bank(k)))
    }

    /// The button went down on the widgets row.
    pub(super) fn wb_down(
        &mut self,
        i: usize,
        part: WPart,
        x: i32,
        y: i32,
        get: &dyn Fn(&str) -> String,
    ) -> Option<Change> {
        let (bank, placed, look) = self.wb_state(get);
        let area = self.ctl_rect(i, &super::Ctl::Widgets);
        let l = self.wb_layout_at((area.0, area.1, area.2), &placed, &bank, look);
        let at = (x as f32 / self.k, y as f32 / self.k);
        match part {
            WPart::Look(g, k) => {
                let mut look = look.dash;
                (LOOKS.get(g)?.get(k)?.1)(&mut look);
                deskdash::set_look(look);
                // An upright phone takes more room.
                self.fit_dirty.set(true);
                self.invalidate();
                None
            }
            WPart::Close => {
                self.wb_tile = None;
                self.hovered = None;
                self.fit_dirty.set(true);
                self.invalidate();
                None
            }
            WPart::Chip(k) => {
                let n = self.wb_inspect(&bank, &placed)?;
                let mut now = placed.clone();
                match &n.chips.get(k)?.act {
                    Do::Name => return None,
                    Do::Set(key, v) => {
                        let s = &mut now.lists[Dest::Dash.n()][n.tile];
                        s.extra = deskdash::with_opt(&s.extra, key, v.clone());
                    }
                    Do::More => {
                        let id = &placed.list(Dest::Dash)[n.tile].id;
                        let w = bank.iter().find(|w| &w.id == id)?.clone();
                        self.wb_open(&w, Dest::Dash, get);
                        return None;
                    }
                    &Do::Menu(key, choices, is) => {
                        // Drops down from the chip, once this click's handler is done.
                        let at = self.wb_chip_screen(&l, &n.chips[k]);
                        let asked = if placed.list(Dest::Dash)[n.tile].id == "deck" {
                            // Run a macro only with Macros on; a game shows as Open a game or app
                            // (picking that again keeps the game).
                            let list = deskdash::deck_choices(is);
                            let shown = deskdash::deck_shown_as(is);
                            let values = list.iter().map(|c| if c.0 == shown { is } else { c.0 }).collect();
                            Asked::Pick(opt_menu(&list, shown), at, key, values)
                        } else {
                            Asked::Pick(opt_menu(choices, is), at, key, choices.iter().map(|c| c.0).collect())
                        };
                        *ASKED.lock().unwrap_or_else(|e| e.into_inner()) = Some(asked);
                        crate::winset::queue(OPT_PICK);
                        return None;
                    }
                    &Do::Value(b, ask) => {
                        let extra = placed.list(Dest::Dash)[n.tile].extra.clone();
                        if matches!(ask, deskdash::DeckAsk::Text(..)) {
                            self.wb_type(b, &extra);
                        } else {
                            let at = self.wb_chip_screen(&l, &n.chips[k]);
                            *ASKED.lock().unwrap_or_else(|e| e.into_inner()) = Some(Asked::Value(b, ask, at, extra));
                            crate::winset::queue(OPT_PICK);
                        }
                        return None;
                    }
                }
                self.wb_commit(&placed, &now, get)
            }
            WPart::Size(d, k, tl) => {
                let s = placed.list(d).get(k)?;
                let b = bank.iter().position(|w| w.id == s.id)?;
                let (pitch, limits, across) = match d {
                    Dest::Panel => (l.panel_pitch, crate::widgets::board_limits(panel_name(&s.id)), l.panel_cells),
                    _ => {
                        let max = deskdash::max_size(look.dash.portrait);
                        (l.dash_pitch, grid::Limits { min: (1, 1), max }, max.0)
                    }
                };
                // As it's drawn: no bigger than its place.
                let cells = limits.clamp((s.w, s.h), across);
                // On the phone, the corner across from the one held stays put.
                let br = (d == Dest::Dash).then(|| {
                    let (at, _, _) = dash_pack(placed.list(Dest::Dash), look.dash.portrait);
                    let (c, r) = at.get(k).copied().unwrap_or_default();
                    (c + cells.0 as usize, r + cells.1 as usize)
                });
                let sizing = Some(Sizing { cells, pitch, limits, across, tl, br, portrait: look.dash.portrait });
                self.wb_start(WbDrag {
                    row: i,
                    from: Some((d, k)),
                    bank: b,
                    start: at,
                    at,
                    grab: (0.0, 0.0),
                    moved: false,
                    sizing,
                });
                None
            }
            WPart::Remove(d, k) => {
                self.hovered = None;
                let (now, _) = placed.without((d, k));
                self.wb_commit(&placed, &now, get)
            }
            WPart::Bank(k) => {
                let r = l.bank.iter().find(|b| b.0 == k)?.1;
                self.wb_start(WbDrag {
                    row: i,
                    from: None,
                    bank: k,
                    start: at,
                    at,
                    // Held by where it was picked up, scaled to the pill it shrinks to.
                    grab: (((at.0 - r.0) / r.2.max(1.0)) * TILE_W, ((at.1 - r.1) / r.3.max(1.0)) * TILE_H),
                    moved: false,
                    sizing: None,
                });
                None
            }
            WPart::Placed(d, k) => {
                let id = &placed.list(d).get(k)?.id;
                let b = bank.iter().position(|w| &w.id == id)?;
                let r = l.items.iter().find(|it| it.0 == d && it.1 == k)?.2;
                // Held by where it was picked up, scaled to a bank tile.
                let grab = (((at.0 - r.0) / r.2.max(1.0)) * TILE_W, ((at.1 - r.1) / r.3.max(1.0)) * TILE_H);
                self.wb_start(WbDrag {
                    row: i,
                    from: Some((d, k)),
                    bank: b,
                    start: at,
                    at,
                    grab,
                    moved: false,
                    sizing: None,
                });
                None
            }
        }
    }

    fn wb_start(&mut self, d: WbDrag) {
        self.wb_drag = Some(d);
        unsafe {
            SetCapture(self.hwnd);
        }
        self.invalidate();
    }

    /// The pointer moved while a widget is held.
    pub(super) fn wb_move(&mut self, x: i32, y: i32) {
        if let Some(d) = &mut self.wb_drag {
            let at = (x as f32 / self.k, y as f32 / self.k);
            d.at = at;
            if !d.moved && (at.0 - d.start.0).hypot(at.1 - d.start.1) > 4.0 {
                d.moved = true;
            }
            self.redraw();
        }
    }

    /// What the held widget would make of what's placed, dropped where the
    /// pointer is: (placed then, and where it went) or None if nothing changes.
    fn wb_outcome(
        &self,
        d: &WbDrag,
        bank: &[Widget],
        placed: &Placed,
        look: Look,
        get: &dyn Fn(&str) -> String,
    ) -> (Placed, Option<(Dest, usize)>) {
        if let (Some(s), Some(from)) = (d.sizing, d.from) {
            let (dx, dy) = (d.at.0 - d.start.0, d.at.1 - d.start.1);
            let mut size = if s.tl { s.at(-dx, -dy) } else { s.at(dx, dy) };
            let list = &placed.list(from.0);
            let fixed = list.get(from.1).and_then(|t| dash_at(&t.extra));
            // Where it goes on the phone: grown from the top-left, its
            // bottom-right stays; a tile in a cell of its own keeps it.
            let cell = match (s.br, s.tl) {
                (Some((bx, by)), true) => {
                    size = (size.0.min(bx.max(1) as u8), size.1.min(by.max(1) as u8));
                    Some((bx - size.0 as usize, by - size.1 as usize))
                }
                (Some(_), false) => fixed,
                _ => None,
            };
            let mut now = placed.resized(from, size);
            if let Some(cell) = cell {
                let tiles = &mut now.lists[Dest::Dash.n()];
                if let Some(mut me) = tiles.get(from.1).cloned() {
                    dash_put(&mut me, tiles, cell, s.portrait);
                    tiles[from.1] = me;
                }
            }
            return (now, Some(from));
        }
        let w = &bank[d.bank];
        let area = self.ctl_rect(d.row, &super::Ctl::Widgets);
        // Where it lands is found on the picture without it (so nothing
        // shifts under the pointer as it's carried).
        let (base, held) = match d.from {
            Some(f) => placed.without(f),
            None => (placed.clone(), None),
        };
        let l = self.wb_layout_at((area.0, area.1, area.2), &base, bank, look);
        let Some(dest) = l.dest_at(d.at.0, d.at.1, w.homes) else {
            // Off the picture: a placed one is taken off, one from the bank stays there.
            return (if d.from.is_some() { base } else { placed.clone() }, None);
        };
        let moved = match (held, d.from) {
            // Moved within the panel or the dashboard: it keeps its size (and its own settings).
            (Some(s), Some((f, _))) if f == dest => s,
            _ => {
                let size = match dest {
                    Dest::Panel => crate::widgets::board_cells(panel_name(&w.id), &get("widgets_style")),
                    Dest::Dash => deskdash::first_size(&w.id),
                    _ => (1, 1),
                };
                slot(&w.id, size)
            }
        };
        let mut moved = moved;
        let mut base = base;
        let k = match dest {
            Dest::Dash => {
                let portrait = look.dash.portrait;
                let tiles = base.list(Dest::Dash).to_vec();
                let (rects, _) = dash_rects(l.screen, &tiles, portrait);
                let over = rects.iter().position(|r| inside(*r, d.at.0, d.at.1, 0.0));
                let empty = over.is_none().then(|| dash_cell_at(l.screen, &tiles, portrait, d.at.0, d.at.1)).flatten();
                let list = &mut base.lists[Dest::Dash.n()];
                match (over, empty) {
                    // On an empty cell, at the edges too: it stays there (last in the list).
                    (None, Some(cell)) => {
                        dash_put(&mut moved, list, cell, portrait);
                        let n = list.len();
                        let (now, k) = base.with(dest, n, moved);
                        return (now, Some((dest, k)));
                    }
                    // On a tile in a cell of its own: it takes that cell.
                    (Some(o), _) if dash_at(&list[o].extra).is_some() => {
                        let cell = dash_at(&list[o].extra).unwrap_or_default();
                        list[o].extra = with_at(&list[o].extra, None);
                        dash_put(&mut moved, list, cell, portrait);
                        let n = list.len();
                        let (now, k) = base.with(dest, n, moved);
                        return (now, Some((dest, k)));
                    }
                    // Otherwise it flows with the rest.
                    _ => moved.extra = with_at(&moved.extra, None),
                }
                // A widget already there moves: it's placed among the others.
                let others: Vec<Slot> =
                    base.list(Dest::Dash).iter().filter(|t| t.id != moved.id || t.id == "blank").cloned().collect();
                let k = dash_insert_at(l.screen, &others, &moved, look.dash.portrait, d.at.0, d.at.1);
                // Back to an index in the full list (`with` takes the old one out).
                let mut seen = 0;
                let mut full = base.list(Dest::Dash).len();
                for (i, t) in base.list(Dest::Dash).iter().enumerate() {
                    if t.id == moved.id && t.id != "blank" {
                        continue;
                    }
                    if seen == k {
                        full = i;
                        break;
                    }
                    seen += 1;
                }
                full
            }
            _ => l.insert_at(dest, d.at.0, d.at.1),
        };
        let (now, k) = base.with(dest, k, moved);
        (now, Some((dest, k)))
    }

    /// The button came up while a widget was held: dropped, or clicked.
    pub(super) fn wb_up(&mut self, d: WbDrag, get: &dyn Fn(&str) -> String) -> Option<Change> {
        unsafe {
            let _ = ReleaseCapture();
        }
        self.invalidate();
        let (bank, placed, look) = self.wb_state(get);
        let w = bank.get(d.bank)?.clone();
        if !d.moved && d.sizing.is_some() {
            return None;
        }
        if !d.moved {
            return match d.from {
                // A click in the bank: into the first place that hasn't got it.
                None => {
                    let dest = placed.first_free(&w)?;
                    let size = match dest {
                        Dest::Panel => crate::widgets::board_cells(panel_name(&w.id), &get("widgets_style")),
                        Dest::Dash => deskdash::first_size(&w.id),
                        _ => (1, 1),
                    };
                    let at = placed.list(dest).len();
                    let (now, _) = placed.with(dest, at, slot(&w.id, size));
                    self.wb_commit(&placed, &now, get)
                }
                // A click on the dashboard's: its settings there, under the
                // picture (or put away, if they were showing).
                Some((Dest::Dash, k)) => {
                    let shown = self.wb_inspect(&bank, &placed).is_some_and(|n| n.tile == k);
                    self.wb_tile = (!shown).then_some((k, w.id));
                    self.fit_dirty.set(true);
                    None
                }
                // A click on another placed one: its settings.
                Some((dest, _)) => {
                    self.wb_open(&w, dest, get);
                    None
                }
            };
        }
        let (now, at) = self.wb_outcome(&d, &bank, &placed, look, get);
        if let (Some(_), Some((Dest::Panel, k))) = (d.sizing, d.from) {
            // A panel card's size is in the panel's own setting, with its look.
            let s = &now.list(Dest::Panel)[k];
            if placed.list(Dest::Panel)[k] == *s {
                return None;
            }
            self.fit_dirty.set(true);
            let style = crate::widgets::board_resized(panel_name(&s.id), &get("widgets_style"), (s.w, s.h));
            return Some(Change::Many(vec![("widgets_style", style)]));
        }
        // The tile whose settings show may have moved (an empty space is
        // only known by its place).
        if let (Some((Dest::Dash, from)), Some((Dest::Dash, to))) = (d.from, at) {
            if self.wb_tile.as_ref().is_some_and(|t| t.0 == from) {
                self.wb_tile = Some((to, w.id));
            }
        }
        self.wb_commit(&placed, &now, get)
    }

    /// Opens the settings of `w`, placed at `dest`: its page or row here, or
    /// its package's own.
    fn wb_open(&mut self, w: &Widget, dest: Dest, get: &dyn Fn(&str) -> String) {
        if w.package {
            let pkg = w.id.split('.').next().unwrap_or("");
            if has_more(w, dest) {
                crate::packages::open_settings(pkg);
            } else {
                self.open_page(tree::PACKAGES, get);
            }
        } else if let Some(key) = settings_of(&w.id, dest) {
            match tree::by_key(key) {
                Some(page) => self.open_page(page, get),
                None => {
                    let page = tree::home_of(key).unwrap_or(self.section);
                    self.scrolled.insert(self.section, self.scroll_to);
                    self.jump(page, key, get);
                }
            }
        }
    }

    /// Keeps `now`: the settings that changed, and the dashboard's tiles
    /// (sent to the package) if they did.
    /// `p` came of the drop-down of one of the clicked tile's settings.
    pub fn opt_picked(&mut self, p: Picked, get: &dyn Fn(&str) -> String) -> Option<Change> {
        let sets = match p {
            Picked::Set(sets) => sets,
            Picked::Type(n) => {
                let (bank, placed, _) = self.wb_state(get);
                let n_at = self.wb_inspect(&bank, &placed)?;
                let extra = placed.list(Dest::Dash).get(n_at.tile)?.extra.clone();
                self.wb_type(n, &extra);
                return None;
            }
            Picked::Browse(n, folder) => {
                browse(n, folder);
                return None;
            }
        };
        let (bank, placed, _) = self.wb_state(get);
        let Some(n) = self.wb_inspect(&bank, &placed) else {
            // A file picked after the deck's settings were closed: kept all the same.
            deskdash::set_deck(&sets);
            self.fit_dirty.set(true);
            self.invalidate();
            return None;
        };
        let mut now = placed.clone();
        let s = now.lists[Dest::Dash.n()].get_mut(n.tile)?;
        for (key, v) in sets {
            s.extra = deskdash::with_opt(&s.extra, key, v);
        }
        self.hovered = None;
        self.wb_commit(&placed, &now, get)
    }

    /// A chip's box on the screen, in pixels (for a menu to drop from).
    fn wb_chip_screen(&self, l: &Layout, c: &Chip) -> RECT {
        let (cx, cy) = (l.inspect.0 + INSPECT_PAD + c.at.0, l.inspect.1 + INSPECT_HEAD + c.at.1);
        let kk = self.k;
        let mut a = POINT { x: (cx * kk) as i32, y: (cy * kk) as i32 };
        let mut b = POINT { x: ((cx + c.at.2) * kk) as i32, y: ((cy + c.at.3) * kk) as i32 };
        unsafe {
            let _ = ClientToScreen(self.hwnd, &mut a);
            let _ = ClientToScreen(self.hwnd, &mut b);
        }
        RECT { left: a.x, top: a.y, right: b.x, bottom: b.y }
    }

    fn wb_typing_box(&self) -> Option<windows::Win32::Foundation::HWND> {
        self.edits.iter().find(|(_, k, _)| *k == TYPING).map(|(h, ..)| *h)
    }

    /// Starts typing what deck button `n` works on, in a box over its chip
    /// (put there when the chip is next drawn).
    fn wb_type(&self, n: usize, extra: &Option<serde_json::Value>) {
        use windows::Win32::UI::WindowsAndMessaging::{SendMessageW, SetWindowTextW};
        let Some(h) = self.wb_typing_box() else { return };
        let text = deck_str(extra, deskdash::DECK_P[n - 1]);
        self.wb_typing.set(Some(n));
        self.wb_box.set(None);
        self.fit_dirty.set(true);
        self.invalidate();
        unsafe {
            let _ = SetWindowTextW(h, &windows::core::HSTRING::from(text.as_str()));
            let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(h));
            SendMessageW(h, 0x00B1, Some(windows::Win32::Foundation::WPARAM(0)), Some(windows::Win32::Foundation::LPARAM(-1)));
        }
    }

    /// Stops typing a deck button's words, keeping them (`keep`) or not.
    pub(super) fn wb_typed(&self, keep: bool) {
        use windows::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE};
        let Some(n) = self.wb_typing.take() else { return };
        self.wb_box.set(None);
        let Some(h) = self.wb_typing_box() else { return };
        if keep {
            let text = super::edit_text(h).trim().to_string();
            // A path typed for an app names the button after it, as one picked does.
            let opens = deskdash::tiles().iter().find(|t| t.id == "deck").and_then(|t| {
                deskdash::opt(&t.extra, &format!("b{n}")).and_then(serde_json::Value::as_i64)
            });
            let opens = matches!(opens, Some(9 | 10));
            let mut sets = vec![(deskdash::DECK_P[n - 1], serde_json::Value::from(text.as_str()))];
            if opens {
                // (A game's button becomes one that opens what was typed.)
                sets.push((deskdash::DECK_B[n - 1], 10.into()));
                sets.push((deskdash::DECK_L[n - 1], deskdash::deck_value_name(10, &text).into()));
            }
            deskdash::set_deck(&sets);
        }
        // (Hiding it takes the focus from it, which comes back to `commit_edit`: done by then.)
        unsafe {
            let _ = ShowWindow(h, SW_HIDE);
        }
        self.fit_dirty.set(true);
        self.invalidate();
    }

    fn wb_commit(&mut self, was: &Placed, now: &Placed, get: &dyn Fn(&str) -> String) -> Option<Change> {
        if now.dash && now.dash_tiles() != was.dash_tiles() {
            deskdash::save(&now.dash_tiles());
        }
        // The picture changes size: the rows under it move.
        self.fit_dirty.set(true);
        self.invalidate();
        let changes = now.changes(get);
        (!changes.is_empty()).then_some(Change::Many(changes))
    }

    /// Where each of `l.items` is drawn this frame: easing to its place from
    /// where it was drawn last (kept from the row's corner, so scrolling the
    /// page moves nothing). A widget new to its place starts there.
    fn wb_ease(&self, area: (f32, f32, f32, f32), l: &Layout, shown: &Placed) -> Vec<Rect> {
        let mut slides = self.wb_slides.borrow_mut();
        let mut seen: Vec<String> = Vec::with_capacity(l.items.len());
        let mut moving = false;
        let out = l
            .items
            .iter()
            .map(|&(d, k, r, _)| {
                let id = shown.list(d).get(k).map_or("", |s| s.id.as_str());
                // The taskbar's two sides are one place; a blank is told
                // apart from the others by how many come before it.
                let place = match d {
                    Dest::Left | Dest::Right => 0,
                    d => d.n(),
                };
                let nth = shown.list(d)[..k.min(shown.list(d).len())].iter().filter(|s| s.id == id).count();
                let key = format!("{place}/{id}/{nth}");
                let to = [r.0 - area.0, r.1 - area.1, r.2, r.3];
                let e = slides.entry(key.clone()).or_insert((to, to));
                if e.1 != to {
                    e.1 = to;
                    moving = true;
                }
                seen.push(key);
                (e.0[0] + area.0, e.0[1] + area.1, e.0[2], e.0[3])
            })
            .collect();
        slides.retain(|k, _| seen.contains(k));
        drop(slides);
        if moving {
            self.redraw();
        }
        out
    }

    /// Draws the widgets row.
    pub(super) fn wb_paint(
        &self,
        p: &Painter,
        f: &Fonts,
        i: usize,
        area: (f32, f32, f32, f32),
        get: &dyn Fn(&str) -> String,
    ) {
        let (bank, placed, look) = self.wb_state(get);
        let drag = self.wb_drag.as_ref().filter(|d| d.row == i && d.moved);
        let light = look.dash.theme == 2;
        // While one is carried, the picture shows where it would land.
        let (shown, ghost) = match drag {
            Some(d) => self.wb_outcome(d, &bank, &placed, look, get),
            None => (placed.clone(), None),
        };
        let l = self.wb_layout_at((area.0, area.1, area.2), &shown, &bank, look);
        // The one whose corner is being dragged, and what's only being carried.
        let sizing = drag.is_some_and(|d| d.sizing.is_some());
        let homes = drag.filter(|_| !sizing).map_or(0, |d| bank[d.bank].homes);
        let target = ghost.map(|g| g.0);
        let label = |id: &str| bank.iter().find(|b| b.id == id).map_or(String::new(), |b| b.label.clone());
        let glyph = |id: &str| bank.iter().find(|b| b.id == id).and_then(|b| b.glyph);
        let icon = |p: &Painter, id: &str, cx: f32, cy: f32, c: Color| match glyph(id) {
            Some(g) => p.glyph_at(g, cx, cy, 13.0, c),
            None => match tile_glyph(id) {
                Some(g) => p.glyph_at(g as u32, cx, cy, 13.0, c),
                None => tile_icon(p, id, cx, cy, c),
            },
        };
        let accent = theme::accent();
        // How a place looks while something's carried: lit if it can take it.
        let zone = |p: &Painter, r: Rect, radius: f32, d: Dest| {
            if drag.is_none() {
                return;
            }
            let ok = homes & d.home() != 0;
            if !ok {
                return;
            }
            let on = target.is_some_and(|t| t == d || (d.home() == TASKBAR && t.home() == TASKBAR));
            p.rrect(r.0, r.1, r.2, r.3, radius, accent.alpha(if on { 0.16 } else { 0.07 }));
            p.stroke_rrect(
                r.0 + 0.75,
                r.1 + 0.75,
                r.2 - 1.5,
                r.3 - 1.5,
                radius,
                accent.alpha(if on { 0.9 } else { 0.45 }),
                1.5,
            );
        };
        let hovered = |part: WPart| drag.is_none() && self.hovered == Some(Hit::Wb(i, part));
        let is_ghost = |d: Dest, k: usize| ghost == Some((d, k));

        // The screen, its stand, and the desktop on it.
        let (mx, my, mw, mh) = l.monitor;
        let neck = (mx + mw / 2.0 - 26.0, my + mh, 52.0, STAND - 6.0);
        p.rrect(neck.0, neck.1, neck.2, neck.3, 2.0, Color::white(0.07));
        p.rrect(mx + mw / 2.0 - 80.0, my + mh + STAND - 7.0, 160.0, 6.0, 3.0, Color::white(0.09));
        p.rrect(mx, my, mw, mh, 12.0, Color(0.06, 0.06, 0.07, 1.0));
        p.stroke_rrect(mx + 0.5, my + 0.5, mw - 1.0, mh - 1.0, 12.0, Color::white(0.12), 1.0);
        let (dx, dy, dw, dh) = l.desk;
        let tint = accent;
        p.gradient_rrect(
            dx,
            dy,
            dw,
            dh,
            6.0,
            &[
                (0.0, Color(0.10 + tint.0 * 0.10, 0.11 + tint.1 * 0.10, 0.15 + tint.2 * 0.12, 1.0)),
                (1.0, Color(0.05, 0.05, 0.07, 1.0)),
            ],
        );

        // The taskbar: Start, the widgets either side of the apps, the clock.
        let (bx, by, bw, bh) = l.bar;
        p.rrect(bx, by, bw, bh, 9.0, Color(0.0, 0.0, 0.0, 0.42));
        p.stroke_rrect(bx + 0.5, by + 0.5, bw - 1.0, bh - 1.0, 9.0, Color::white(0.08), 1.0);
        let mid = l.apps.0 + l.apps.2 / 2.0;
        zone(p, (bx + 2.0, by + 2.0, mid - bx - 6.0, bh - 4.0), 7.0, Dest::Left);
        zone(p, (mid + 4.0, by + 2.0, bx + bw - mid - 6.0, bh - 4.0), 7.0, Dest::Right);
        let (sx, sy) = (bx + START_W / 2.0, by + BAR_H / 2.0);
        for (ox, oy) in [(-6.0, -6.0), (0.5, -6.0), (-6.0, 0.5), (0.5, 0.5)] {
            p.rrect(sx + ox, sy + oy, 5.5, 5.5, 1.0, accent.alpha(0.9));
        }
        for k in 0..3 {
            let ax = l.apps.0 + 6.0 + k as f32 * 19.0;
            p.rrect(ax, by + (BAR_H - 16.0) / 2.0, 16.0, 16.0, 4.0, Color::white(if k == 1 { 0.16 } else { 0.09 }));
        }
        p.text("12:30", &f.small, l.clock.0, by, l.clock.2 - 8.0, BAR_H, Align::Right, Color::white(0.75));

        // The panel, opened over the desktop.
        let (px, py, pw, ph) = l.panel;
        p.rrect(px, py, pw, ph, 10.0, Color(0.12, 0.12, 0.14, 0.92));
        p.stroke_rrect(px + 0.5, py + 0.5, pw - 1.0, ph - 1.0, 10.0, Color::white(0.12), 1.0);
        zone(p, (px, py, pw, ph), 10.0, Dest::Panel);
        p.text(
            "Widgets",
            &f.small,
            px + PANEL_PAD + 2.0,
            py + 3.0,
            pw - 2.0 * PANEL_PAD,
            PANEL_HEAD,
            Align::Left,
            Color::white(0.55),
        );
        if shown.list(Dest::Panel).is_empty() {
            p.text("No cards", &f.small, px, py + PANEL_HEAD, pw, ph - PANEL_HEAD, Align::Center, Color::white(0.35));
        }

        // The phone, beside the screen.
        if let Some((fx, fy, fw, fh)) = l.phone {
            p.rrect(fx, fy, fw, fh, 14.0, Color(0.02, 0.02, 0.025, 1.0));
            p.stroke_rrect(fx + 0.5, fy + 0.5, fw - 1.0, fh - 1.0, 14.0, Color::white(0.16), 1.0);
            let (sx, sy, sw, sh) = l.screen;
            // In the dashboard's own colours.
            let back = [Color(0.07, 0.07, 0.08, 1.0), Color(0.0, 0.0, 0.0, 1.0), Color(0.88, 0.89, 0.91, 1.0)];
            p.rrect(sx, sy, sw, sh, 9.0, back[look.dash.theme as usize % 3]);
            let rule = if light { Color(0.0, 0.0, 0.0, 0.14) } else { Color::white(0.10) };
            // Where its pages break (four columns, or four rows, a page).
            let (cols, rows) = l.dash_grid;
            if look.dash.portrait && rows > 4 {
                let step = (sh - 2.0 * DASH_PAD + DASH_GAP) / rows as f32;
                for b in (4..rows).step_by(4) {
                    let ly = sy + DASH_PAD + b as f32 * step - DASH_GAP / 2.0;
                    p.line(sx + 4.0, ly, sx + sw - 4.0, ly, rule, 1.0);
                }
            } else if !look.dash.portrait && cols > 4 {
                let step = (sw - 2.0 * DASH_PAD + DASH_GAP) / cols as f32;
                for b in (4..cols).step_by(4) {
                    let lx = sx + DASH_PAD + b as f32 * step - DASH_GAP / 2.0;
                    p.line(lx, sy + 4.0, lx, sy + sh - 4.0, rule, 1.0);
                }
            }
            zone(p, (fx, fy, fw, fh), 14.0, Dest::Dash);
            if shown.list(Dest::Dash).is_empty() {
                let c = if light { Color(0.0, 0.0, 0.0, 0.5) } else { Color::white(0.35) };
                p.text("Empty", &f.small, sx, sy, sw, sh, Align::Center, c);
            }
            let cap = fy + fh + 4.0;
            p.text("Desk dashboard", &f.small, fx - 40.0, cap, fw + 80.0, CAPTION_H, Align::Center, Color::white(0.6));
            // How it's set: a strip of choices a kind, the one it has filled in.
            for (g, group) in LOOKS.iter().enumerate() {
                let boxes: Vec<Rect> = l.looks.iter().filter(|b| b.0 .0 == g).map(|b| b.1).collect();
                let (Some(a), Some(z)) = (boxes.first(), boxes.last()) else { continue };
                p.rrect(a.0, a.1, z.0 + z.2 - a.0, z.1 + z.3 - a.1, 6.0, Color::white(0.06));
                for (k, (&(name, set), r)) in group.iter().zip(&boxes).enumerate() {
                    let mut with = look.dash;
                    set(&mut with);
                    let on = with == look.dash;
                    if on {
                        p.rrect(r.0 + 2.0, r.1 + 2.0, r.2 - 4.0, r.3 - 4.0, 4.5, accent.alpha(0.30));
                    } else if hovered(WPart::Look(g, k)) {
                        p.rrect(r.0 + 2.0, r.1 + 2.0, r.2 - 4.0, r.3 - 4.0, 4.5, Color::white(0.08));
                    }
                    let ink = Color::white(if on { 0.95 } else { 0.62 });
                    p.text(name, &f.small, r.0, r.1, r.2, r.3, Align::Center, ink);
                }
            }
        }

        // The placed widgets, each sliding from where it was to where it is
        // now (so the others move aside as one is carried in).
        let eased = self.wb_ease(area, &l, &shown);
        let inspect = self.wb_inspect(&bank, &placed);
        for (&(d, k, _, compact), &r) in l.items.iter().zip(&eased) {
            let Some(s) = shown.list(d).get(k) else { continue };
            let ghosted = is_ghost(d, k);
            let hot = hovered(WPart::Placed(d, k))
                || hovered(WPart::Remove(d, k))
                || hovered(WPart::Size(d, k, false))
                || hovered(WPart::Size(d, k, true));
            // On a light dashboard, white tiles with dark writing.
            let paper = light && d == Dest::Dash;
            let (fill, radius) = match d {
                Dest::Left | Dest::Right => (0.12, PILL_H / 2.0),
                Dest::Panel => (0.085, 5.0),
                Dest::Dash => (0.10, 6.0),
            };
            if ghosted {
                p.rrect(r.0, r.1, r.2, r.3, radius, accent.alpha(0.20));
                p.stroke_rrect(r.0 + 0.75, r.1 + 0.75, r.2 - 1.5, r.3 - 1.5, radius, accent, 1.5);
            } else {
                let c = if paper { 1.0 - if hot { 0.12 } else { 0.0 } } else { fill + if hot { 0.06 } else { 0.0 } };
                p.rrect(r.0, r.1, r.2, r.3, radius, Color::white(c));
                // The one whose settings show under the picture.
                if d == Dest::Dash && drag.is_none() && inspect.as_ref().is_some_and(|n| n.tile == k) {
                    p.stroke_rrect(r.0 + 0.75, r.1 + 0.75, r.2 - 1.5, r.3 - 1.5, radius, accent, 1.5);
                }
            }
            let shade = |a: f32| if paper { Color(0.08, 0.08, 0.10, a) } else { Color::white(a) };
            let ink = shade(if ghosted { 0.95 } else { 0.88 });
            // Widgets that are graphs show one wherever there's room, as they do there.
            let off = deskdash::opt(&s.extra, "graph").is_some_and(|v| v == false);
            let graphs = matches!(d, Dest::Panel | Dest::Dash) && wbpreview::has_graph(&s.id) && !off;
            if s.id == "blank" {
                p.stroke_rrect(r.0 + 3.5, r.1 + 3.5, r.2 - 7.0, r.3 - 7.0, radius.min(4.0), shade(0.14), 1.0);
            } else if (compact || r.2 < 60.0) && graphs && r.3 >= 30.0 {
                icon(p, &s.id, r.0 + r.2 / 2.0, r.1 + r.3 * 0.34, ink);
                wbpreview::graph(p, &s.id, (r.0 + 6.0, r.1 + r.3 * 0.62, r.2 - 12.0, r.3 * 0.38 - 5.0), 0.9, accent);
            } else if compact || r.2 < 60.0 {
                icon(p, &s.id, r.0 + r.2 / 2.0, r.1 + r.3 / 2.0, ink);
            } else {
                if graphs && r.3 > 40.0 {
                    wbpreview::graph(p, &s.id, (r.0 + 8.0, r.1 + 25.0, r.2 - 16.0, r.3 - 31.0), 0.9, accent);
                } else if graphs && r.2 > 100.0 {
                    let half = r.2 * 0.42;
                    wbpreview::graph(p, &s.id, (r.0 + r.2 - half - 8.0, r.1 + 5.0, half, r.3 - 10.0), 0.9, accent);
                }
                let (gx, gy) = match d {
                    // Bigger cards and tiles: the glyph at the top, the name beside it.
                    Dest::Panel | Dest::Dash if r.3 > 40.0 => (r.0 + 13.0, r.1 + 13.0),
                    _ => (r.0 + 14.0, r.1 + r.3 / 2.0),
                };
                icon(p, &s.id, gx, gy, ink);
                p.text(
                    &label(&s.id),
                    &f.small,
                    gx + 11.0,
                    gy - 10.0,
                    (r.0 + r.2 - gx - 14.0).max(0.0),
                    20.0,
                    Align::Left,
                    shade(0.82),
                );
            }
            // Its corner, to drag: hugging it, inside.
            if (hot || (ghosted && sizing)) && matches!(d, Dest::Panel | Dest::Dash) {
                let held_tl = self.wb_drag.as_ref().and_then(|w| w.sizing).is_some_and(|z| z.tl);
                for tl in [false, true] {
                    let on = (sizing && held_tl == tl) || hovered(WPart::Size(d, k, tl));
                    let (arm, c) = if on { (9.0_f32, accent) } else { (7.0, shade(0.65)) };
                    let (ax, ay) = (arm.min(r.2 / 2.0), arm.min(r.3 / 2.0));
                    if tl {
                        let (gx, gy) = (r.0 + 3.0, r.1 + 3.0);
                        p.polyline(&[(gx + ax, gy), (gx + 1.0, gy), (gx, gy + 1.0), (gx, gy + ay)], false, c, 2.0);
                    } else {
                        let (gx, gy) = (r.0 + r.2 - 3.0, r.1 + r.3 - 3.0);
                        p.polyline(&[(gx - ax, gy), (gx - 1.0, gy), (gx, gy - 1.0), (gx, gy - ay)], false, c, 2.0);
                    }
                }
            }
            if ghosted && sizing {
                // How big it'd be.
                let text = format!("{} \u{d7} {}", s.w, s.h);
                let (bw, bh) = (38.0, 18.0);
                let (bx, by) = (r.0 + (r.2 - bw) / 2.0, r.1 + (r.3 - bh) / 2.0);
                p.rrect(bx, by, bw, bh, bh / 2.0, Color(0.08, 0.08, 0.10, 0.94));
                p.text(&text, &f.small, bx, by, bw, bh, Align::Center, Color::white(0.95));
            }
            if hot && !ghosted {
                let (cx, cy, rad) = remove_dot(r);
                let on = self.hovered == Some(Hit::Wb(i, WPart::Remove(d, k)));
                p.circle(cx, cy, rad, if on { Color(0.85, 0.28, 0.25, 1.0) } else { Color(0.25, 0.25, 0.27, 1.0) });
                p.glyph_at(0xE711, cx, cy, 8.0, Color::white(0.92));
            }
        }

        // The clicked tile's settings.
        if let Some(n) = inspect.as_ref().filter(|_| l.inspect.3 > 0.0) {
            let (nx, ny, nw, nh) = l.inspect;
            let s = &placed.list(Dest::Dash)[n.tile];
            p.rrect(nx, ny, nw, nh, 8.0, Color::white(0.05));
            p.stroke_rrect(nx + 0.5, ny + 0.5, nw - 1.0, nh - 1.0, 8.0, Color::white(0.08), 1.0);
            icon(p, &s.id, nx + INSPECT_PAD + 8.0, ny + INSPECT_HEAD / 2.0, Color::white(0.9));
            let title = format!("{} on the desk dashboard", label(&s.id));
            let tx = nx + INSPECT_PAD + 22.0;
            p.text(&title, &f.body, tx, ny, nw - 80.0, INSPECT_HEAD, Align::Left, Color::white(0.9));
            let x = close_box(l.inspect);
            let c = Color::white(if hovered(WPart::Close) { 0.95 } else { 0.55 });
            p.glyph_at(0xE711, x.0 + x.2 / 2.0, x.1 + x.3 / 2.0, 10.0, c);
            for (k, c) in n.chips.iter().enumerate() {
                let r = (nx + INSPECT_PAD + c.at.0, ny + INSPECT_HEAD + c.at.1, c.at.2, c.at.3);
                if c.full {
                    // Being typed: its name, then the text box (one of Settings' own).
                    p.rrect(r.0, r.1, r.2, r.3, CHIP_H / 2.0, Color::white(0.10));
                    p.stroke_rrect(r.0 + 0.5, r.1 + 0.5, r.2 - 1.0, r.3 - 1.0, CHIP_H / 2.0, accent.alpha(0.7), 1.0);
                    let what = match c.act {
                        Do::Value(_, deskdash::DeckAsk::Text(w, _)) => w,
                        _ => "Path",
                    };
                    p.text(what, &f.small, r.0 + 12.0, r.1, TYPE_NAME_W - 12.0, r.3, Align::Left, Color::white(0.6));
                    let b = (r.0 + TYPE_NAME_W, r.1 - 2.0, r.2 - TYPE_NAME_W - 6.0, CHIP_H + 4.0);
                    if self.wb_box.get() != Some(b) {
                        self.wb_box.set(Some(b));
                        self.place_edits();
                    }
                    continue;
                }
                if c.act == Do::Name {
                    p.text(&c.label, &f.small, r.0, r.1, r.2, r.3, Align::Left, Color::white(0.55));
                    continue;
                }
                let on = c.on == Some(true);
                let hot = hovered(WPart::Chip(k));
                let fill = if on {
                    accent.alpha(if hot { 0.42 } else { 0.30 })
                } else {
                    Color::white(if hot { 0.12 } else { 0.06 })
                };
                p.rrect(r.0, r.1, r.2, r.3, CHIP_H / 2.0, fill);
                if c.on == Some(false) {
                    let edge = Color::white(0.12);
                    p.stroke_rrect(r.0 + 0.5, r.1 + 0.5, r.2 - 1.0, r.3 - 1.0, CHIP_H / 2.0, edge, 1.0);
                }
                let ink = Color::white(if c.on == Some(false) { 0.6 } else { 0.92 });
                p.text(&c.label, &f.small, r.0, r.1, r.2, r.3, Align::Center, ink);
            }
        }

        // The bank.
        let (wx, _, ww, _) = area;
        p.text("Widget bank", &f.body, wx, l.bank_top, ww, BANK_HEAD - 6.0, Align::Left, Color::white(0.9));
        if let Some(gy) = l.packages_at {
            p.text("From packages", &f.small, wx, gy, ww, GROUP_H - 4.0, Align::Left, Color::white(0.5));
        }
        for &(k, r) in &l.bank {
            let b = &bank[k];
            let hot = hovered(WPart::Bank(k));
            let held = drag.is_some_and(|d| d.bank == k && d.sizing.is_none());
            let lit = homes != 0 && !held;
            p.rrect(r.0, r.1, r.2, r.3, 10.0, Color::white(if hot { 0.12 } else { 0.06 }));
            let a = if lit { 0.45 } else { 1.0 };
            // What it looks like, over its name.
            let pic = (r.0 + 6.0, r.1 + 6.0, r.2 - 12.0, r.3 - 6.0 - BANK_NAME_H);
            wbpreview::draw(p, f, &b.id, b.glyph, pic, a, accent);
            let ny = r.1 + r.3 - BANK_NAME_H;
            icon(p, &b.id, r.0 + 16.0, ny + BANK_NAME_H / 2.0, Color::white(0.9 * a));
            p.text(
                &b.label,
                &f.small,
                r.0 + 30.0,
                ny,
                r.2 - 30.0 - 30.0,
                BANK_NAME_H,
                Align::Left,
                Color::white(0.86 * a),
            );
            // Where it can go, as dots: filled where it is, rings where it could be.
            let mut dx = r.0 + r.2 - 12.0;
            let on = placed.homes_of(&b.id);
            for home in [DASH, PANEL, TASKBAR] {
                if b.homes & home == 0 {
                    continue;
                }
                let cy = ny + BANK_NAME_H / 2.0;
                if on & home != 0 {
                    p.circle(dx, cy, 3.0, accent.alpha(a));
                } else {
                    p.stroke_circle(dx, cy, 2.6, Color::white(0.32 * a), 1.0);
                }
                dx -= 9.0;
            }
        }

        // What the pointer's on, under the bank.
        let hint = self.wb_hint(i, drag, target, &bank, &placed, get);
        let (hx, hy, hw, hh) = l.hint;
        p.text(&hint, &f.small, hx, hy, hw, hh, Align::Left, Color::white(0.5));

        // The held widget follows the pointer, as a bank tile, lifted.
        if let Some(d) = drag.filter(|_| !sizing) {
            let b = &bank[d.bank];
            let (tx, ty) = (d.at.0 - d.grab.0, d.at.1 - d.grab.1);
            let off = target.is_none() && d.from.is_some();
            p.rrect(tx + 2.0, ty + 5.0, TILE_W, TILE_H, TILE_H / 2.0, Color(0.0, 0.0, 0.0, 0.35));
            p.rrect(tx, ty, TILE_W, TILE_H, TILE_H / 2.0, Color(0.20, 0.20, 0.22, 1.0));
            let edge = if off { Color(0.92, 0.36, 0.32, 1.0) } else { accent };
            p.stroke_rrect(tx + 0.75, ty + 0.75, TILE_W - 1.5, TILE_H - 1.5, TILE_H / 2.0, edge, 1.5);
            icon(p, &b.id, tx + 17.0, ty + TILE_H / 2.0, Color::white(0.95));
            p.text(&b.label, &f.small, tx + 32.0, ty, TILE_W - 32.0 - 22.0, TILE_H, Align::Left, Color::white(0.9));
            if off {
                p.glyph_at(0xE711, tx + TILE_W - 15.0, ty + TILE_H / 2.0, 9.0, edge);
            }
        }
    }

    /// The line under the bank: what the pointer's on, or what dropping the
    /// held widget does.
    #[allow(clippy::too_many_arguments)]
    fn wb_hint(
        &self,
        i: usize,
        drag: Option<&WbDrag>,
        target: Option<Dest>,
        bank: &[Widget],
        placed: &Placed,
        get: &dyn Fn(&str) -> String,
    ) -> String {
        let places = |homes: u8| {
            let names: Vec<&str> = [(TASKBAR, "the taskbar"), (PANEL, "the panel"), (DASH, "the desk dashboard")]
                .iter()
                .filter(|(h, _)| homes & h != 0)
                .map(|(_, n)| *n)
                .collect();
            match names.len() {
                0 => String::new(),
                1 => names[0].to_string(),
                n => format!("{} or {}", names[..n - 1].join(", "), names[n - 1]),
            }
        };
        if let Some(d) = drag {
            let b = &bank[d.bank];
            if let Some(s) = d.sizing {
                let (w, h) = s.at(d.at.0 - d.start.0, d.at.1 - d.start.1);
                return format!("Let go to make {} {w} \u{d7} {h}.", b.label);
            }
            return match (target, d.from) {
                (Some(t), _) => format!("Let go to put {} on {}.", b.label, t.name()),
                (None, Some(_)) => format!("Let go to take {} off.", b.label),
                (None, None) => format!("{} goes on {}.", b.label, places(b.homes)),
            };
        }
        match self.hovered {
            Some(Hit::Wb(row, WPart::Bank(k))) if row == i => {
                let Some(b) = bank.get(k) else { return String::new() };
                let on = placed.homes_of(&b.id);
                let left = b.homes & !on;
                match (on, left) {
                    (0, _) => format!("{}: drag it onto {}, or click to add it.", b.label, places(b.homes)),
                    (_, 0) => format!("{} is on {}.", b.label, places(on)),
                    _ => format!("{} is on {}. It can go on {} too.", b.label, places(on), places(left)),
                }
            }
            Some(Hit::Wb(row, WPart::Size(..))) if row == i => "Drag a corner to resize it.".into(),
            Some(Hit::Wb(row, WPart::Placed(d, k) | WPart::Remove(d, k))) if row == i => {
                let id = placed.list(d).get(k).map_or("", |s| s.id.as_str());
                let opens = d == Dest::Dash && !deskdash::options(id).is_empty()
                    || bank.iter().any(|b| b.id == id && b.package)
                    || settings_of(id, d).is_some();
                let sized = matches!(d, Dest::Panel | Dest::Dash);
                format!(
                    "{}Drag to move it{}, or off the picture to take it away.",
                    if opens { "Click for its settings. " } else { "" },
                    if sized { ", by its corner to resize it" } else { "" },
                )
            }
            // Cascade's taskbar (and with it the panel) is off: nothing placed shows.
            _ if get("dock") != "true" => {
                "Cascade's taskbar is off, so the taskbar's widgets and the panel don't show: turn it on in Desktop > Taskbar.".into()
            }
            _ => "Drag widgets from the bank onto the taskbar, the widgets panel or the desk dashboard, and resize them by their corner. The dots show where each one is.".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dashboard_drops_land_under_the_pointer() {
        let screen = (0.0, 0.0, 400.0, 180.0);
        let tiles = vec![slot("clock", (2, 1)), slot("cpu", (1, 1)), slot("ram", (1, 1))];
        let new = slot("gpu", (1, 1));
        // Top left: first, the rest move along.
        assert_eq!(dash_insert_at(screen, &tiles, &new, false, 10.0, 10.0), 0);
        // Bottom right of the first page: after the others.
        assert_eq!(dash_insert_at(screen, &tiles, &new, false, 390.0, 170.0), 3);
        // Wherever it goes, it's drawn where it's put.
        let k = dash_insert_at(screen, &tiles, &new, false, 250.0, 40.0);
        let mut with = tiles.clone();
        with.insert(k, new.clone());
        let r = dash_rects(screen, &with, false).0[k];
        assert!(inside(r, 250.0, 40.0, 0.0), "{r:?}");
    }

    fn get(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> String {
        move |k: &str| pairs.iter().find(|(n, _)| *n == k).map_or(String::new(), |(_, v)| v.to_string())
    }

    fn ids(l: &[Slot]) -> Vec<&str> {
        l.iter().map(|s| s.id.as_str()).collect()
    }

    const PKGS: &[(&str, &str, u32)] =
        &[("discord.call", "Discord call", 0xE8BD), ("desk-dashboard.phone", "Desk dashboard", 0xE8EA)];

    #[test]
    fn the_bank_offers_what_can_go_somewhere() {
        let without = bank(false, PKGS);
        // No dashboard: its own widgets aren't offered, and nothing says it can go there.
        assert!(!without.iter().any(|w| w.id == "clock" || w.id == "blank"));
        assert!(without.iter().all(|w| w.homes & DASH == 0));
        let with = bank(true, PKGS);
        let homes = |id: &str| with.iter().find(|w| w.id == id).unwrap().homes;
        assert_eq!(homes("music"), TASKBAR | PANEL | DASH);
        assert_eq!(homes("discord.call"), PANEL | DASH);
        // The dashboard's own card goes in the panel, not on the dashboard.
        assert_eq!(homes("desk-dashboard.phone"), PANEL);
        // Packages last.
        assert!(with.iter().skip_while(|w| !w.package).all(|w| w.package));
    }

    #[test]
    fn reading_keeps_what_it_cant_show() {
        let b = bank(true, PKGS);
        let g = get(&[
            ("taskbar_left", "memory,desktops"),
            ("taskbar_right", "weather,ram,network"),
            ("widgets_panel", "stats,steam.friends,music,calendar"),
            ("widgets_notifications", "true"),
        ]);
        let dash = vec![
            Tile { id: "music".into(), w: 2, h: 2, extra: None },
            Tile { id: "off.card".into(), w: 2, h: 1, extra: None },
            Tile { id: "blank".into(), w: 1, h: 1, extra: None },
            Tile { id: "blank".into(), w: 1, h: 1, extra: None },
        ];
        let p = Placed::read(&g, &b, Some(dash), &|_| (2, 2));
        // Other spellings, and a repeat across the taskbar's sides, dropped.
        assert_eq!(ids(p.list(Dest::Left)), ["ram", "desktops"]);
        assert_eq!(ids(p.list(Dest::Right)), ["weather", "net"]);
        // Notifications on but never placed: first.
        assert_eq!(ids(p.list(Dest::Panel)), ["notifications", "system", "music", "calendar"]);
        assert_eq!(ids(p.list(Dest::Dash)), ["music", "blank", "blank"]);
        // Writing back puts an off package's card where it was.
        let out = p.changes(&get(&[]));
        let v = |k: &str| out.iter().find(|(n, _)| *n == k).map(|(_, v)| v.as_str());
        assert_eq!(v("widgets_panel"), Some("notifications,system,steam.friends,media,calendar"));
        assert_eq!(v("widgets_notifications"), Some("true"));
        assert_eq!(v("weather"), Some("true"));
        let t: Vec<String> = p.dash_tiles().into_iter().map(|t| t.id).collect();
        assert_eq!(t, ["music", "off.card", "blank", "blank"]);
    }

    #[test]
    fn a_widget_shows_once_in_a_place() {
        let b = bank(true, &[]);
        let p =
            Placed::read(&get(&[("taskbar_left", "cpu"), ("taskbar_right", "net")]), &b, Some(Vec::new()), &|_| (2, 2));
        // Onto the other side: it moves.
        let (q, at) = p.with(Dest::Right, 0, slot("cpu", (1, 1)));
        assert_eq!(at, 0);
        assert!(q.list(Dest::Left).is_empty());
        assert_eq!(ids(q.list(Dest::Right)), ["cpu", "net"]);
        // Later in its own place: it moves along.
        let (q, at) = q.with(Dest::Right, 2, slot("cpu", (1, 1)));
        assert_eq!(at, 1);
        assert_eq!(ids(q.list(Dest::Right)), ["net", "cpu"]);
        // But the dashboard can have empty space twice, and music on the dashboard too.
        let q = q.with(Dest::Dash, 0, slot("blank", (1, 1))).0.with(Dest::Dash, 0, slot("blank", (1, 1))).0;
        assert_eq!(q.list(Dest::Dash).len(), 2);
        let w = b.iter().find(|w| w.id == "music").unwrap();
        assert_eq!(q.first_free(w), Some(Dest::Panel));
        let q = q.with(Dest::Panel, 0, slot("music", (2, 2))).0;
        assert_eq!(q.first_free(w), Some(Dest::Right));
        let q = q.with(Dest::Left, 0, slot("music", (1, 1))).0;
        assert_eq!(q.first_free(w), Some(Dest::Dash));
        assert_eq!(q.homes_of("music"), TASKBAR | PANEL);
        // Taking one off.
        let (r, s) = q.without((Dest::Panel, 0));
        assert_eq!(s.map(|s| s.id), Some("music".into()));
        assert!(!r.has(Dest::Panel, "music"));
    }

    #[test]
    fn notifications_off_the_panel_turn_its_switch_off() {
        let b = bank(false, &[]);
        let g = get(&[("widgets_panel", "notifications,media"), ("widgets_notifications", "true")]);
        let p = Placed::read(&g, &b, None, &|_| (2, 2));
        let (q, _) = p.without((Dest::Panel, 0));
        let out = q.changes(&g);
        assert!(out.contains(&("widgets_notifications", "false".into())));
        assert!(out.contains(&("widgets_panel", "media".into())));
        // Nothing changed, nothing written.
        assert!(p.changes(&g).iter().all(|(k, _)| *k == "taskbar_left" || *k == "taskbar_right"));
    }

    #[test]
    fn dashboards_pack_like_their_page() {
        let t = |w, h| slot("x", (w, h));
        // Landscape: down two rows, then across.
        let (at, cols, rows) = dash_pack(&[t(2, 2), t(2, 1), t(1, 1), t(1, 1), t(1, 1)], false);
        assert_eq!(at, vec![(0, 0), (2, 0), (2, 1), (3, 1), (4, 0)]);
        assert_eq!((cols, rows), (5, 2));
        // Portrait: across two columns, then down.
        let (at, cols, rows) = dash_pack(&[t(2, 1), t(1, 2), t(1, 1)], true);
        assert_eq!(at, vec![(0, 0), (0, 1), (1, 1)]);
        assert_eq!((cols, rows), (2, 3));
    }

    fn sample(dash: bool) -> (Vec<Widget>, Placed) {
        let b = bank(dash, &[]);
        let g = get(&[
            ("taskbar_left", "desktops"),
            ("taskbar_right", "cpu,ram"),
            ("widgets_panel", "media,system,weather"),
        ]);
        let p = Placed::read(&g, &b, dash.then(Vec::new), &|_| (2, 2));
        (b, p)
    }

    #[test]
    fn the_picture_has_room_for_everything() {
        let look = Look { columns: 1, dash: Default::default(), inspect: 0.0 };
        let (b, p) = sample(true);
        let l = layout(0.0, 0.0, 900.0, &p, &b, look, &|s| 40.0 + s.len() as f32 * 7.0);
        // The phone beside the screen, the panel over the taskbar, the bank under both.
        let phone = l.phone.unwrap();
        assert!(phone.0 >= l.monitor.0 + l.monitor.2);
        assert!(l.panel.1 + l.panel.3 <= l.bar.1);
        assert!(l.bank_top >= l.monitor.1 + l.monitor.3);
        assert!(l.bank.iter().all(|(_, r)| r.0 + r.2 <= 900.0 + 0.5));
        assert_eq!(l.items.iter().filter(|it| it.0 == Dest::Panel).count(), 3);
        // Narrow: the phone goes under the screen.
        let l = layout(0.0, 0.0, 500.0, &p, &b, look, &|s| 40.0 + s.len() as f32 * 7.0);
        assert!(l.phone.unwrap().1 > l.monitor.1 + l.monitor.3);
        // No dashboard, no phone.
        let (b, p) = sample(false);
        assert!(layout(0.0, 0.0, 900.0, &p, &b, look, &|_| 80.0).phone.is_none());
    }

    #[test]
    fn the_phones_settings_have_room() {
        let (b, p) = sample(true);
        for portrait in [false, true] {
            for w in [420.0, 640.0, 900.0] {
                let dash = deskdash::Look { portrait, ..Default::default() };
                let l = layout(0.0, 0.0, w, &p, &b, Look { columns: 1, dash, inspect: 80.0 }, &|_| 80.0);
                let phone = l.phone.unwrap();
                assert_eq!(l.looks.len(), 7);
                for &(_, r) in &l.looks {
                    // On the page, off the phone, above the tile's settings.
                    assert!(r.0 >= 0.0 && r.0 + r.2 <= w + 0.5, "{w} {portrait} {r:?}");
                    assert!(r.1 >= phone.1 + phone.3 || r.0 >= phone.0 + phone.2);
                    assert!(r.1 + r.3 <= l.inspect.1);
                }
                assert!(l.bank_top >= l.inspect.1 + 80.0);
            }
        }
    }

    #[test]
    fn dash_tiles_can_have_cells_of_their_own() {
        // Landscape: a clock put in the last column of the first page, the
        // others filling in from the left.
        let mut clock = slot("clock", (1, 1));
        clock.extra = with_at(&None, Some((3, 0)));
        let tiles = vec![slot("cpu", (1, 1)), clock, slot("ram", (2, 1))];
        let (at, cols, rows) = dash_pack(&tiles, false);
        assert_eq!(at, vec![(0, 0), (3, 0), (0, 1)]);
        assert_eq!((cols, rows), (4, 2));
        assert_eq!(dash_at(&tiles[1].extra), Some((3, 0)));
        assert_eq!(dash_at(&with_at(&tiles[1].extra, None)), None);
        // The cell under a point of the picture.
        let screen = (0.0, 0.0, 400.0 + 2.0 * DASH_PAD + 3.0 * DASH_GAP, 200.0 + 2.0 * DASH_PAD + DASH_GAP);
        assert_eq!(dash_cell_at(screen, &tiles, false, screen.2 - 2.0, 2.0), Some((3, 0)));
        // Put over it, the other gives its cell up.
        let mut ram = tiles[2].clone();
        let mut others = tiles.clone();
        dash_put(&mut ram, &mut others, (3, 0), false);
        assert_eq!(dash_at(&ram.extra), Some((3, 0)));
        assert_eq!(dash_at(&others[1].extra), None);
    }

    #[test]
    fn a_dragged_corner_resizes_in_whole_cells() {
        let s =
            Sizing { cells: (2, 1), pitch: (50.0, 40.0), limits: grid::Limits { min: (1, 1), max: (4, 2) }, across: 4, tl: false, br: None, portrait: false };
        assert_eq!(s.at(10.0, 10.0), (2, 1));
        assert_eq!(s.at(55.0, 38.0), (3, 2));
        assert_eq!(s.at(-300.0, 900.0), (1, 2));
        let p = Placed::default().with(Dest::Dash, 0, slot("cpu", (1, 1))).0;
        let q = p.resized((Dest::Dash, 0), (2, 2));
        assert_eq!((q.list(Dest::Dash)[0].w, q.list(Dest::Dash)[0].h), (2, 2));
    }

    #[test]
    fn a_tiles_settings_say_how_they_are() {
        let mut s = slot("system", (1, 1));
        s.extra = deskdash::with_opt(&None, "graph", false.into());
        let gpus = ["RTX 5070 Ti".to_string(), "GTX 1660 SUPER".to_string()];
        let mut chips = chips_for(&s, &gpus, false, None);
        let on = |chips: &[Chip], l: &str| chips.iter().find(|c| c.label == l).unwrap().on;
        assert_eq!(on(&chips, "Graphs"), Some(false));
        assert_eq!(on(&chips, "CPU"), Some(true));
        // Network is for tiles bigger than one cell, until it's set.
        assert_eq!(on(&chips, "Network"), Some(false));
        assert_eq!(on(&chips_for(&slot("system", (2, 1)), &[], false, None), "Network"), Some(true));
        assert_eq!(on(&chips, "RTX 5070 Ti"), Some(true));
        // Nothing to set on an empty space.
        assert!(chips_for(&slot("blank", (1, 1)), &gpus, false, None).is_empty());
        // One graphics card: nothing to choose.
        assert!(!chips_for(&s, &gpus[..1], false, None).iter().any(|c| c.label == "Graphics card"));
        // They wrap, inside the width.
        let h = place_chips(&mut chips, 300.0, &|t| t.len() as f32 * 7.0);
        assert!(h > CHIP_H);
        assert!(chips.iter().all(|c| c.at.0 + c.at.2 <= 300.0 && c.at.1 + c.at.3 <= h));
    }

    #[test]
    fn every_deck_button_is_set_here() {
        let mut s = slot("deck", (2, 1));
        for (k, v) in [("b5", serde_json::json!(11)), ("p5", serde_json::json!("https://www.example.com/x")), ("b6", serde_json::json!(10)), ("b7", serde_json::json!(17))] {
            s.extra = deskdash::with_opt(&s.extra, k, v);
        }
        let chips = chips_for(&s, &[], false, None);
        let value = |n: usize| chips.iter().find(|c| matches!(c.act, Do::Value(b, _) if b == n)).map(|c| c.label.clone());
        // Nothing greyed out: what the button works on follows what it does.
        assert_eq!(value(5).as_deref(), Some("example.com"));
        assert_eq!(value(6).as_deref(), Some("Choose a game or app\u{2026}  \u{25BE}"));
        assert_eq!(value(7).as_deref(), Some("Type the command\u{2026}"));
        // Clip, screenshot and the rest need nothing more.
        assert_eq!(value(1), None);
        // Typing takes a row of its own.
        let mut typing = chips_for(&s, &[], false, Some(7));
        assert!(typing.iter().any(|c| c.full && c.act == Do::Value(7, deskdash::deck_ask(17).unwrap())));
        place_chips(&mut typing, 300.0, &|t| t.len() as f32 * 7.0);
        let row = typing.iter().find(|c| c.full).unwrap();
        assert_eq!(row.at.0 + row.at.2, 300.0);
        assert!(row.at.2 >= 200.0);
        // One button a row: each name starts a line, under the one before.
        let mut chips = chips;
        place_chips(&mut chips, 900.0, &|t| t.len() as f32 * 7.0);
        let names: Vec<Rect> = chips.iter().filter(|c| c.act == Do::Name).map(|c| c.at).collect();
        assert!(names.len() >= 6);
        assert!(names.windows(2).all(|p| p[0].0 == 0.0 && p[1].0 == 0.0 && p[1].1 > p[0].1));
        // What the buttons do lines up, and so does what they work on.
        let menus: Vec<f32> = chips.iter().filter(|c| matches!(c.act, Do::Menu(..))).map(|c| c.at.0).collect();
        assert!(menus.windows(2).all(|p| p[0] == p[1]));
        let values: Vec<f32> = chips.iter().filter(|c| matches!(c.act, Do::Value(..))).map(|c| c.at.0).collect();
        assert!(values.windows(2).all(|p| p[0] == p[1]));
    }

    #[test]
    fn a_crowded_taskbar_shows_glyphs() {
        let (lay, compact, rows) = pills(&[80.0, 80.0, 80.0], 300.0);
        assert!(!compact);
        assert_eq!(rows, 1);
        assert_eq!(lay[1].0, 85.0);
        let (lay, compact, rows) = pills(&[80.0; 8], 200.0);
        assert!(compact);
        assert_eq!(rows, 2);
        assert_eq!(lay[6].1, 1);
    }

    #[test]
    fn drops_land_where_pointed() {
        let look = Look { columns: 1, dash: Default::default(), inspect: 0.0 };
        let (b, p) = sample(true);
        let l = layout(0.0, 0.0, 900.0, &p, &b, look, &|s| 40.0 + s.len() as f32 * 7.0);
        let all = TASKBAR | PANEL | DASH;
        // Either side of the apps.
        let (bx, by, bw, bh) = l.bar;
        assert_eq!(l.dest_at(bx + 10.0, by + bh / 2.0, all), Some(Dest::Left));
        assert_eq!(l.dest_at(bx + bw - 10.0, by + bh / 2.0, all), Some(Dest::Right));
        // Somewhere it can't go: nowhere.
        assert_eq!(l.dest_at(bx + 10.0, by + bh / 2.0, PANEL), None);
        let (px, py, pw, ph) = l.panel;
        assert_eq!(l.dest_at(px + pw / 2.0, py + ph / 2.0, all), Some(Dest::Panel));
        let (fx, fy, fw, fh) = l.phone.unwrap();
        assert_eq!(l.dest_at(fx + fw / 2.0, fy + fh / 2.0, DASH), Some(Dest::Dash));
        // Before the first card, after the last.
        let first = l.items.iter().find(|it| it.0 == Dest::Panel && it.1 == 0).unwrap().2;
        assert_eq!(l.insert_at(Dest::Panel, first.0 + 2.0, first.1 + 2.0), 0);
        let last = l.items.iter().find(|it| it.0 == Dest::Panel && it.1 == 2).unwrap().2;
        assert_eq!(l.insert_at(Dest::Panel, last.0 + last.2 - 2.0, last.1 + last.3 - 2.0), 3);
        // Between the right side's two.
        let r0 = l.items.iter().find(|it| it.0 == Dest::Right && it.1 == 0).unwrap().2;
        assert_eq!(l.insert_at(Dest::Right, r0.0 + r0.2 - 2.0, r0.1 + 5.0), 1);
        assert_eq!(l.insert_at(Dest::Right, r0.0 + 2.0, r0.1 + 5.0), 0);
        // An empty dashboard takes it first.
        assert_eq!(l.insert_at(Dest::Dash, fx + 5.0, fy + 5.0), 0);
    }
}
