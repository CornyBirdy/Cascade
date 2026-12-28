//! The widgets panel: cards for Windows' notifications, what's playing,
//! system stats with graphs, the weather and a calendar, timers, world
//! clocks, storage, the Recycle Bin, recent files and notes (see `more`), in
//! the order set in Settings. It opens above the taskbar's right side and
//! closes when you click away.

pub mod grid;
mod more;
mod pkg;

pub use more::CLOCKS_MAX;
pub use pkg::{board_items, PkgClick, Resolved};

use grid::{Cells, Limits, CELL_H, CELL_W, GAP};

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use windows::core::Result;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::audio::BANDS;
use crate::backdrop::Backdrop;
use crate::clipboard::{self, Clips};
use crate::gfx::{Align, Color, Fonts, Gfx, Layer, Painter};
use crate::ics::{self, Event, DAY};
use crate::media::MediaInfo;
use crate::notifications::{Access, Snapshot};
use crate::panelinfo::Info;
use crate::pomodoro::{Pomodoro, QuickTimer};
use crate::spring::Spring;
use crate::sysmon::{self, Readings, HISTORY};
use crate::theme;
use crate::weather::Weather;

const PAD: f32 = 12.0;
const HEADER: f32 = 40.0;
const GREEN: Color = Color(0.40, 0.85, 0.50, 1.0);
const ORANGE: Color = Color(1.0, 0.65, 0.30, 1.0);
const NOTIF_ROW: f32 = 52.0;
/// Notifications an unsized card lists at once (the newest); a resized one lists as many as fit.
const NOTIF_MAX: usize = 5;
/// Clipboard items an unsized card lists at once (the newest), and a row's height.
const CLIP_MAX: usize = 5;
const CLIP_ROW: f32 = 30.0;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Card {
    Notifications,
    Media,
    System,
    Weather,
    Calendar,
    /// Windows' clipboard history: click an item to copy it again.
    Clipboard,
    /// Your Android phone through Phone Link: what it's notified you of, and
    /// a way into Phone Link.
    Phone,
    /// The focus timer (Pomodoro).
    Focus,
    /// A quick countdown.
    Timer,
    /// The time in other places.
    Clocks,
    /// The drives and their free space.
    Storage,
    /// The Recycle Bin's fill, Open and Empty.
    Recycle,
    /// The newest files in Downloads and Screenshots.
    Files,
    /// To-dos and a quick note.
    /// A package's widget (see `pkg`), by its place in `pkg`'s table.
    Pkg(u16),
}

/// The name a card has in the `widgets_panel` setting.
/// Lowest tint the Widgets panel is drawn with (the Tint slider can't go under it).
const READABLE_TINT: f32 = 0.82;
/// How opaque the dim backing under each card is.
const CARD_BACKING: f32 = 0.55;

fn card_name(card: Card) -> &'static str {
    match card {
        Card::Notifications => "notifications",
        Card::Media => "media",
        Card::System => "system",
        Card::Weather => "weather",
        Card::Calendar => "calendar",
        Card::Clipboard => "clipboard",
        Card::Phone => "phone",
        Card::Focus => "focus",
        Card::Timer => "timer",
        Card::Clocks => "clocks",
        Card::Storage => "storage",
        Card::Recycle => "recycle",
        Card::Files => "files",
        Card::Pkg(n) => pkg::slot(n).map_or("", |s| s.name),
    }
}

/// A card picked up to move it about the panel.
struct Drag {
    card: Card,
    /// Where the button went down, and where the pointer is now (px).
    from: (i32, i32),
    at: (i32, i32),
    /// Where in the card it was picked up (layout units).
    grab: (f32, f32),
    /// Past the wobble of a click: the card is carried along.
    live: bool,
}
/// How far (px) the pointer goes before a press on a card is a drag.
const DRAG_FROM: i32 = 6;

/// A card's corner being dragged to make it bigger or smaller, a cell at a
/// time (edit mode): dragging the corner outward adds cells across and down
/// together, inward takes them away.
struct Resize {
    card: Card,
    /// Which corner: on the card's left or right, and top or bottom.
    left: bool,
    top: bool,
    /// Where the pointer went down (screen px), and the card's size then (cells).
    from: (i32, i32),
    cells: Cells,
}

/// The panel's own free corner being dragged (edit mode): wider or narrower
/// a column at a time, and shorter or taller (its cards scroll when they
/// don't fit). `from` is where the pointer went down (screen px); `size` the
/// panel's columns and height (layout units) then.
struct PanelResize {
    from: (i32, i32),
    columns: usize,
    height: f32,
}

/// A corner handle's grab area, how far in from the card's corner its
/// bracket sits, and how long each of its arms is.
const HANDLE_HIT: f32 = 30.0;
const HANDLE_IN: f32 = 4.0;
const HANDLE_ARM: f32 = 14.0;

/// The size (cells) a card that was `cells` becomes when its corner (on its
/// left or right, top or bottom) has been dragged `dx`, `dy` layout units:
/// whole cells outward add to it, inward take away, across and down at once.
fn corner_cells(cells: Cells, left: bool, top: bool, dx: f32, dy: f32) -> (i32, i32) {
    let step = |d: f32, cell: f32| (d / (cell + GAP)).round() as i32;
    let (w, h) = (cells.0 as i32, cells.1 as i32);
    (
        w + if left { -step(dx, CELL_W) } else { step(dx, CELL_W) },
        h + if top { -step(dy, CELL_H) } else { step(dy, CELL_H) },
    )
}

/// A corner handle: a bracket hugging the corner at `at` (its point, on the
/// card's `left` or right and `top` or bottom), round by `rad` like the
/// corner it sits in, outlined dark so it shows on any card.
fn bracket(p: &Painter, at: (f32, f32), corner: (bool, bool), rad: f32, big: bool, colour: Color) {
    let ((kx, ky), (left, top)) = (at, corner);
    let (sx, sy) = (if left { -1.0 } else { 1.0 }, if top { -1.0 } else { 1.0 });
    let arm = HANDLE_ARM + if big { 4.0 } else { 0.0 };
    let a0 = match (left, top) {
        (true, true) => std::f32::consts::PI,
        (false, true) => std::f32::consts::PI * 1.5,
        (false, false) => 0.0,
        (true, false) => std::f32::consts::FRAC_PI_2,
    };
    let (acx, acy) = (kx - sx * rad, ky - sy * rad);
    let dark = Color(0.08, 0.08, 0.09, 0.92);
    for (c, width) in [(dark, if big { 7.0 } else { 6.0 }), (colour, if big { 4.0 } else { 3.0 })] {
        if rad > 0.5 {
            p.arc(acx, acy, rad, a0, a0 + std::f32::consts::FRAC_PI_2, c, width);
        }
        p.line(kx, ky - sy * rad, kx, ky - sy * (rad + arm), c, width);
        p.line(kx - sx * rad, ky, kx - sx * (rad + arm), ky, c, width);
    }
}

/// The spring cards and the panel's size move on (the same as panels
/// opening, so it all feels of a piece), for values in layout units.
fn glide_spring(v: f32) -> Spring {
    Spring::reveal(v).pixels()
}

/// Where a card is drawn while it eases to its place and size, and how far
/// it has come in (0 to 1: a card just added grows in). Its place is kept
/// from the side the panel is anchored on (see `Widgets::render`), so cards
/// stay put on the screen while the panel grows from the taskbar.
struct Slot {
    card: Card,
    x: Spring,
    y: Spring,
    w: Spring,
    h: Spring,
    life: Spring,
}

impl Slot {
    fn springs(&mut self) -> [&mut Spring; 5] {
        [&mut self.x, &mut self.y, &mut self.w, &mut self.h, &mut self.life]
    }

    fn settled(&self) -> bool {
        [&self.x, &self.y, &self.w, &self.h, &self.life].iter().all(|s| s.settled())
    }
}

/// A card that was just removed, shrinking and fading where it was while
/// the others close the gap: (card, x, y, width, height) as anchored, and
/// how much of it is left.
struct Leaving {
    card: Card,
    at: (f32, f32, f32, f32),
    life: Spring,
}

/// Eases `s` to `to`, or puts it there at once.
fn ease(s: &mut Spring, to: f32, animate: bool) {
    if animate {
        s.set(to);
    } else {
        s.snap(to);
    }
}

/// Each card as the Add widget sheet lists it: its name, a line on what it
/// shows, and its picture in Windows' icon font.
fn card_info(card: Card) -> (&'static str, &'static str, u32) {
    match card {
        Card::Notifications => ("Notifications", "Windows' notifications", 0xEA8F),
        Card::Media => ("Media", "What's playing", 0xE8D6),
        Card::System => ("System", "CPU, memory, GPU, disk", 0xE9D9),
        Card::Weather => ("Weather", "Today and the days ahead", 0xE753),
        Card::Calendar => ("Calendar", "The month and your events", 0xE787),
        Card::Clipboard => ("Clipboard", "Copy something again", 0xE77F),
        Card::Phone => ("Phone", "Your phone's notifications", 0xE8EA),
        Card::Focus => ("Focus", "The focus timer", 0xE916),
        Card::Timer => ("Timer", "A quick countdown", 0xE121),
        Card::Clocks => ("World clocks", "The time elsewhere", 0xE774),
        Card::Storage => ("Storage", "Drives and free space", 0xEDA2),
        Card::Recycle => ("Recycle Bin", "Open or empty it", 0xE74D),
        Card::Files => ("Recent files", "Downloads, screenshots", 0xE8A5),
        Card::Pkg(n) => pkg::slot(n).map_or(("", "", crate::packages::BOX), |s| (s.title, s.desc, s.glyph)),
    }
}

/// Every card of Cascade's own, in the order the Add widget sheet lists them.
const ALL_CARDS: [Card; 13] = [
    Card::Notifications,
    Card::Media,
    Card::System,
    Card::Weather,
    Card::Calendar,
    Card::Clipboard,
    Card::Phone,
    Card::Focus,
    Card::Timer,
    Card::Clocks,
    Card::Storage,
    Card::Recycle,
    Card::Files,
];

/// Every card the panel can show now: Cascade's own, then the widgets of
/// packages that are on.
fn all_cards() -> Vec<Card> {
    let mut out = ALL_CARDS.to_vec();
    out.extend(pkg::installed());
    out
}

/// The Add widget sheet: its title row, and a tile's height.
const SHEET_TITLE: f32 = 34.0;
const TILE_H: f32 = 52.0;

/// A card as drawn: its size and how many cells that is. Cards draw
/// themselves to suit it (a small music card is the art and a play button, a
/// big one adds the progress bar and the visualiser).
#[derive(Clone, Copy)]
struct Sz {
    w: f32,
    h: f32,
    /// Cells wide and tall.
    cw: u8,
    ch: u8,
}

impl Sz {
    fn new(w: f32, h: f32) -> Self {
        Sz { w, h, cw: grid::cells_for(w, CELL_W), ch: grid::cells_for(h, CELL_H) }
    }

    /// One row tall (no room for a title), one cell wide.
    fn short(self) -> bool {
        self.ch < 2
    }

    fn narrow(self) -> bool {
        self.cw < 2
    }
}

/// What a card can be resized to (cells wide, tall): small tiles can shrink
/// to one cell, lists keep two cells of width so a row stays readable.
fn limits(card: Card) -> Limits {
    let (min, max) = match card {
        Card::Media | Card::Weather | Card::Focus | Card::Timer | Card::Recycle => ((1, 1), (4, 6)),
        Card::Calendar => ((1, 1), (4, 8)),
        Card::System => ((1, 1), (4, 9)),
        Card::Notifications | Card::Clipboard | Card::Storage | Card::Files | Card::Clocks => {
            ((2, 1), (4, 9))
        }
        Card::Phone => ((2, 1), (4, 6)),
        Card::Pkg(n) => return pkg::slot(n).map_or(Limits { min: (2, 1), max: (4, 6) }, |s| s.limits),
    };
    Limits { min, max }
}

/// How many of the phone's notifications the Phone card lists.
const PHONE_MAX: usize = 3;

/// Whether a notification came from your phone, through Phone Link.
pub fn from_phone(aumid: &str) -> bool {
    crate::media::is_phone(aumid)
}

/// A card's look, set in edit mode: its size in cells (None: as big as its
/// content, as cards were before they could be resized) and its corners
/// (0 rounded, 1 square, 2 round).
#[derive(Clone, Copy, PartialEq, Debug, Default)]
struct Style {
    size: Option<Cells>,
    shape: u8,
}

impl Style {
    fn radius(self) -> f32 {
        [10.0, 3.0, 20.0][self.shape as usize % 3]
    }
}

/// "media:2x3:1,system:auto:0" -> each card's look. (An older setting's
/// scale, such as "media:1.15:1", is left behind: that card is its own size.)
fn parse_styles(list: &str) -> Vec<(Card, Style)> {
    list.split(',')
        .filter_map(|part| {
            let mut p = part.trim().split(':');
            let card = parse_cards(p.next()?).into_iter().next()?;
            let size = p.next().and_then(grid::parse_cells).map(|c| limits(card).clamp(c, 4));
            let shape = p.next().and_then(|v| v.parse::<u8>().ok()).unwrap_or(0) % 3;
            Some((card, Style { size, shape }))
        })
        .collect()
}

/// A card's size in cells for the picture of the panel on Settings' Widgets
/// page: as set in edit mode (`widgets_style`), or else about the room it
/// takes at its content's size.
pub fn board_cells(name: &str, styles: &str) -> Cells {
    let Some(card) = parse_cards(name).into_iter().next() else { return (2, 2) };
    if let Some(size) = parse_styles(styles).into_iter().find(|s| s.0 == card).and_then(|s| s.1.size) {
        return size;
    }
    let content = match card {
        Card::Recycle => (2, 1),
        Card::Media | Card::Weather | Card::Focus | Card::Timer | Card::Clocks | Card::Storage | Card::Pkg(_) => (2, 2),
        Card::Notifications | Card::System | Card::Clipboard | Card::Phone | Card::Files => (2, 3),
        Card::Calendar => (2, 4),
    };
    limits(card).clamp(content, 4)
}

/// What a card can be resized to on Settings' Widgets page, the same as in edit mode.
pub fn board_limits(name: &str) -> Limits {
    parse_cards(name).into_iter().next().map_or(Limits { min: (1, 1), max: (4, 6) }, limits)
}

/// The `widgets_style` setting with card `name` made `size`: its corners,
/// and the other cards (those of packages that are off too), stay as they are.
pub fn board_resized(name: &str, styles: &str, size: Cells) -> String {
    let card = parse_cards(name).into_iter().next();
    let mut shape = 0;
    let mut out: Vec<String> = Vec::new();
    for part in styles.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let of = part.split(':').next().unwrap_or("");
        if of == name || (card.is_some() && parse_cards(of).into_iter().next() == card) {
            shape = parse_styles(part).first().map_or(0, |s| s.1.shape);
        } else {
            out.push(part.to_string());
        }
    }
    out.push(format!("{name}:{}x{}:{shape}", size.0, size.1));
    out.join(",")
}

/// "media,system" -> the cards, in that order (unknown names and repeats ignored).
fn parse_cards(list: &str) -> Vec<Card> {
    let mut out = Vec::new();
    for name in list.split(',') {
        let card = match name.trim().to_ascii_lowercase().as_str() {
            "notifications" | "notification" => Card::Notifications,
            "media" | "music" => Card::Media,
            "system" | "stats" => Card::System,
            "weather" => Card::Weather,
            "calendar" => Card::Calendar,
            "clipboard" => Card::Clipboard,
            "phone" => Card::Phone,
            "focus" | "pomodoro" => Card::Focus,
            "timer" | "timers" => Card::Timer,
            "clocks" | "clock" | "world_clocks" => Card::Clocks,
            "storage" | "drives" => Card::Storage,
            "recycle" | "recycle_bin" | "bin" => Card::Recycle,
            "files" | "recent" | "downloads" => Card::Files,
            // The Notes card (to-dos and a note) went: Sticky notes, a
            // package, does notes now. Its files stay where they were.
            // A package's widget: only while that package is on.
            n if n.contains('.') => match pkg::by_name(n) {
                Some(c) => c,
                None => continue,
            },
            _ => continue,
        };
        if !out.contains(&card) {
            out.push(card);
        }
    }
    out
}

#[derive(Clone, Copy, PartialEq)]
enum Target {
    /// Edit mode on and off (the header's pencil, or Done).
    Edit,
    /// Edit mode's buttons on a card: the next shape, and take it off the
    /// panel; and its corner handles (left or right, top or bottom), dragged
    /// to resize it.
    Shape(Card),
    Remove(Card),
    Corner(Card, bool, bool),
    /// Edit mode's handle on the panel's own free corner (see `PanelResize`).
    PanelCorner,
    /// Edit mode's Add widget (opens and closes the sheet), and a card on the sheet.
    AddOpen,
    AddCard(Card),
    Prev,
    Play,
    Next,
    Gear,
    NotifClear,
    NotifOpen(u32),
    NotifRemove(u32),
    NotifSettings,
    OpenPhoneLink,
    /// A clipboard item (by its place in the list), and the card's Clear.
    ClipItem(usize),
    ClipClear,
    /// The System card (opens Task Manager).
    System,
    /// The calendar card's month arrows (-1, +1), its title (back to this
    /// month) and a day (days since 1970).
    CalMonth(i32),
    CalToday,
    CalDay(i64),
    /// The Timers card: the focus timer's buttons, a quick timer's length
    /// (minutes), the running one's pause, +1 and cancel, and Open Clock.
    PomoToggle,
    PomoReset,
    PomoSkip,
    Quick(u32),
    QuickToggle,
    QuickMore,
    QuickCancel,
    OpenClock,
    /// Something to open in Files or its app: a recent file (its place in
    /// the list), its folder (1000), or a drive (2000 and its place).
    Open(usize),
    /// The Recycle Bin card's Open and Empty.
    BinOpen,
    BinEmpty,
    /// The Recent files card's tabs (0 Downloads, 1 Screenshots).
    FilesTab(u8),
    /// A package's card (see `pkg`): a row (by its place), its title, its
    /// Set up button and its refresh.
    PkgRow(Card, u8),
    PkgHead(Card),
    PkgSetup(Card),
    PkgRefresh(Card),
}

pub enum Action {
    /// A card's size or shape changed in edit mode: the `widgets_style` setting.
    Style(String),
    /// A card was added or removed in edit mode: the `widgets_panel` setting,
    /// and `widgets_notifications` when it was the Notifications card.
    Cards(String, Option<bool>),
    Previous,
    PlayPause,
    Next,
    Customise,
    ClearNotifications,
    /// A notification was clicked: open its app.
    OpenNotification(u32),
    RemoveNotification(u32),
    NotificationSettings,
    OpenPhoneLink,
    TaskManager,
    /// A clipboard item was clicked: copy it again (by its place in the list).
    CopyClip(usize),
    ClearClips,
    PomoToggle,
    PomoReset,
    PomoSkip,
    /// Start a quick timer of this many minutes.
    QuickStart(u32),
    QuickToggle,
    QuickMore,
    QuickCancel,
    OpenClock,
    /// Open a recent file, its folder or a drive (see `Widgets::open_target`).
    Open(usize),
    OpenRecycleBin,
    EmptyRecycleBin,
    /// A package's card was clicked (see `pkg::PkgClick`).
    Pkg(PkgClick),
}

/// What the cards show.
pub struct Ctx<'a> {
    /// The music visualizer's bands and colour, if the music card shows it.
    pub bars: Option<([f32; BANDS], Color)>,
    pub sampler: &'a Readings,
    pub media: Option<&'a MediaInfo>,
    pub art: Option<ID2D1Bitmap>,
    pub weather: Option<&'a Weather>,
    pub notifs: &'a Snapshot,
    /// Your calendar's events (see `calendar`).
    pub events: &'a [Event],
    /// The clipboard history (see `clipboard`).
    pub clips: &'a Clips,
    /// The focus timer (the notch's own) and the quick timer, if one is set.
    pub pomo: &'a Pomodoro,
    pub quick: Option<&'a QuickTimer>,
    /// The Recycle Bin, recent files, drives and battery (see `panelinfo`).
    pub info: &'a Info,
    /// What packages' cards show (see `packages::cards`).
    pub pkgs: &'a crate::packages::cards::Store,
}

pub struct Widgets {
    pub hwnd: HWND,
    layer: Layer,
    backdrop: Backdrop,
    pub open: bool,
    visible: bool,
    reveal: Spring,
    cards: Vec<Card>,
    columns: usize,
    /// Tallest the panel may be (layout units) before it goes to two columns.
    max_h: f32,
    /// When the panel last opened, and whether it had gone to two columns by
    /// itself (one would have been too tall) once its data was in.
    opened_at: Instant,
    last_wide: bool,
    /// How tall the panel was in one column, the last time its data had
    /// come in: what the next opening goes by until its own data arrives.
    known_h: f32,
    /// The clipboard item that was just copied again.
    copied: Option<String>,
    /// Where each card was drawn last (card, x, y, width, height), for picking one up.
    rects: Vec<(Card, f32, f32, f32, f32)>,
    /// Each card's size and shape (see `Style`), and whether they're being edited.
    styles: Vec<(Card, Style)>,
    editing: bool,
    drag: Option<Drag>,
    /// A card's corner being dragged (see `Resize`).
    resize: Option<Resize>,
    /// The panel's own corner being dragged, and the tallest it was asked to
    /// be (layout units; 0: as tall as its cards, up to the screen).
    panel_resize: Option<PanelResize>,
    height_cap: f32,
    /// How far its cards are scrolled when they don't all fit (layout units),
    /// and how much further they could go.
    scroll: Spring,
    scroll_max: f32,
    /// How tall its cards are, and the panel (layout units), as last laid out.
    content_h: f32,
    shown_h: f32,
    /// Edit mode's Add widget sheet: open, and how far it has come in.
    picker: bool,
    picker_in: Spring,
    /// The World clocks setting, for a Clocks card added in edit mode.
    clocks_cfg: String,
    /// Whether cards move, grow and fade (Cascade's animations and
    /// Windows' Animation effects both on), and whether the next frame is
    /// the first since it opened (everything is simply put in place then).
    motion: bool,
    fresh: bool,
    /// The panel's grid as last laid out: cells across and down.
    grid: (usize, usize),
    /// Whether the panel grows upward when it gets taller (it sits above a
    /// bottom bar, say), and leftward when it gets wider: its cards are kept
    /// from that side, and their corners there are the ones that resize them.
    grows_up: bool,
    grows_left: bool,
    /// The panel's size (layout units), easing to the layout's.
    size_w: Spring,
    size_h: Spring,
    /// Where each card is drawn, easing to its place and size in the layout
    /// as cards are moved, resized, added and removed (see `Slot`).
    slots: Vec<Slot>,
    leaving: Vec<Leaving>,
    hovered: Option<Target>,
    tracking: bool,
    hits: Vec<(Target, f32, f32, f32, f32)>,
    /// Where it opens: off the taskbar's inner side, its far end lined up
    /// with the bar's (its right edge, or bottom on an upright taskbar).
    anchor: crate::edges::Anchor,
    k: f32,
    acrylic: bool,
    /// The Tint slider.
    opacity: f32,
    radius: f32,
    pub dirty: bool,
    /// The calendar card's month, as months from this one, and the day
    /// picked on it (None: today).
    cal_month: i32,
    cal_day: Option<i64>,
    /// 0 to 1 as the calendar card's month comes in (its title, weekdays and
    /// days one after another), and as the picked day's events do: they
    /// replay when the panel opens, and when the month or the day changes.
    cal_in: Spring,
    cal_ev: Spring,
    /// Which way the month went (-1 earlier, 1 later), so its days slide in from that side.
    cal_dir: f32,
    /// The Notifications and Clipboard cards scroll (the mouse wheel over
    /// them): the row at their top, easing to where the wheel sent it, and
    /// how many rows they had when last drawn.
    notif_top: Spring,
    clip_top: Spring,
    notif_count: usize,
    clip_count: usize,
    /// How many rows the two lists show at their sizes.
    notif_shown: usize,
    clip_shown: usize,
    /// The World clocks card's places (from `world_clocks`).
    clocks: Vec<crate::worldclock::Clock>,
    /// The tab picked on the Recent files card.
    files_tab: u8,
    /// When the Recycle Bin's Empty was clicked once (a second click empties).
    bin_armed: Option<Instant>,
}

/// How long after opening the cards' data is still arriving.
const SETTLE: Duration = Duration::from_millis(1500);

/// The calendar card's events listed for a day at most.
const CAL_EVENTS: usize = 4;
const CAL_ROW: f32 = 22.0;

fn fmt_time(d: Duration) -> String {
    let s = d.as_secs();
    format!("{}:{:02}", s / 60, s % 60)
}

fn days_in_month(year: u16, month: u16) -> u16 {
    match month {
        4 | 6 | 9 | 11 => 30,
        2 if (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400) => 29,
        2 => 28,
        _ => 31,
    }
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// A filled line graph of `hist` filling the box, newest on the right.
fn spark(p: &Painter, hist: &VecDeque<f32>, x: f32, y: f32, w: f32, h: f32, max: f32, c: Color) {
    if hist.len() < 2 {
        return;
    }
    let step = w / (HISTORY - 1) as f32;
    let skip = HISTORY - hist.len();
    let pts: Vec<(f32, f32)> = hist
        .iter()
        .enumerate()
        .map(|(i, &v)| (x + (skip + i) as f32 * step, y + h - (v / max).clamp(0.0, 1.0) * h))
        .collect();
    let mut area = Vec::with_capacity(pts.len() + 2);
    area.push((pts[0].0, y + h));
    area.extend_from_slice(&pts);
    area.push((pts[pts.len() - 1].0, y + h));
    p.polygon(&area, c.alpha(0.18));
    for w in pts.windows(2) {
        p.line(w[0].0, w[0].1, w[1].0, w[1].1, c, 1.3);
    }
}

/// A thin scroll thumb at `x` down a list `h` tall, showing `shown` of
/// `count` rows from row `top`; nothing when they all fit.
fn scrollbar(p: &Painter, x: f32, y: f32, h: f32, top: f32, shown: usize, count: usize) {
    if count <= shown {
        return;
    }
    let thumb = (h * shown as f32 / count as f32).max(16.0);
    let at = y + (h - thumb) * top / (count - shown) as f32;
    p.rrect(x - 1.5, at, 3.0, thumb, 1.5, Color::white(0.28));
}

fn card_height(card: Card, ctx: &Ctx, cal_rows: usize, clocks: usize) -> f32 {
    match card {
        Card::Notifications => {
            // Cascade's own notifications list even where Windows' can't be read.
            let rows = if ctx.notifs.access == Access::Allowed || !ctx.notifs.items.is_empty() {
                ctx.notifs.items.len().clamp(1, NOTIF_MAX)
            } else {
                1
            };
            34.0 + rows as f32 * NOTIF_ROW + 6.0
        }
        Card::Media => 128.0,
        Card::System => {
            let s = &ctx.sampler.stats;
            let gpus = match ctx.sampler.gpus.len() {
                0 => s.gpu.is_some() as usize,
                n => n,
            };
            let rows = 3 + gpus + s.disk.is_some() as usize + ctx.info.battery.is_some() as usize;
            34.0 + rows as f32 * 44.0 + 6.0
        }
        Card::Clipboard => {
            let rows = match ctx.clips.state {
                clipboard::State::Ready => ctx.clips.items.len().clamp(1, CLIP_MAX),
                _ => 1,
            };
            34.0 + rows as f32 * CLIP_ROW + 6.0
        }
        Card::Weather => 112.0,
        Card::Calendar => 256.0 + if cal_rows > 0 { 12.0 + cal_rows as f32 * CAL_ROW } else { 0.0 },
        Card::Phone => {
            let rows = phone_items(ctx).count().clamp(1, PHONE_MAX);
            34.0 + rows as f32 * NOTIF_ROW + 40.0
        }
        Card::Focus => more::FOCUS_H,
        Card::Timer => more::TIMER_H,
        Card::Clocks => 34.0 + clocks.max(1) as f32 * more::CLOCK_ROW + 6.0,
        Card::Storage => 34.0 + ctx.info.drives.len().max(1) as f32 * more::DRIVE_ROW + 6.0,
        Card::Recycle => more::RECYCLE_H,
        Card::Files => {
            let rows = ctx.info.downloads.len().max(ctx.info.screenshots.len()).clamp(1, crate::panelinfo::RECENT_MAX);
            36.0 + rows as f32 * more::FILE_ROW + 40.0
        }
        Card::Pkg(n) => pkg::height(ctx, n),
    }
}

/// The notifications your phone sent through Phone Link, newest first.
fn phone_items<'a>(ctx: &'a Ctx) -> impl Iterator<Item = &'a crate::notifications::Notif> {
    ctx.notifs.items.iter().filter(|n| from_phone(&n.aumid)).take(PHONE_MAX)
}

/// Each card's place (card, x, y, width, height) and the panel's size.
struct Layout {
    cards: Vec<(Card, f32, f32, f32, f32)>,
    w: f32,
    h: f32,
    /// The grid the cards sit in: its cells across and down.
    grid: (usize, usize),
    /// How tall it would be in one column.
    one_h: f32,
}

impl Widgets {
    pub fn new(hwnd: HWND, backdrop: Backdrop) -> Self {
        Self {
            hwnd,
            layer: Layer::default(),
            backdrop,
            open: false,
            visible: false,
            reveal: Spring::reveal(0.0),
            cards: Vec::new(),
            columns: 1,
            max_h: f32::MAX,
            opened_at: Instant::now(),
            last_wide: false,
            known_h: 0.0,
            copied: None,
            rects: Vec::new(),
            styles: Vec::new(),
            editing: false,
            drag: None,
            resize: None,
            picker: false,
            picker_in: Spring::reveal(0.0),
            clocks_cfg: String::new(),
            motion: true,
            fresh: true,
            grid: (2, 0),
            grows_up: true,
            grows_left: true,
            size_w: glide_spring(0.0),
            size_h: glide_spring(0.0),
            slots: Vec::new(),
            leaving: Vec::new(),
            panel_resize: None,
            height_cap: 0.0,
            scroll: Spring::new(0.0, 420.0, 40.0),
            scroll_max: 0.0,
            content_h: 0.0,
            shown_h: 0.0,
            hovered: None,
            tracking: false,
            hits: Vec::new(),
            anchor: crate::edges::Anchor::default(),
            k: 1.0,
            acrylic: true,
            opacity: 0.55,
            radius: 8.0,
            dirty: false,
            cal_month: 0,
            cal_day: None,
            cal_in: Spring::new(1.0, 110.0, 21.0),
            cal_ev: Spring::new(1.0, 130.0, 22.0),
            cal_dir: 0.0,
            notif_top: Spring::new(0.0, 420.0, 40.0),
            clip_top: Spring::new(0.0, 420.0, 40.0),
            notif_count: 0,
            clip_count: 0,
            notif_shown: NOTIF_MAX,
            clip_shown: CLIP_MAX,
            clocks: Vec::new(),
            files_tab: 0,
            bin_armed: None,
        }
    }

    pub fn configure(&mut self, acrylic: bool, opacity: f32, radius: f32) {
        // The panel is full of small text and sits over whatever window is
        // behind it, so its tint never goes below READABLE_TINT whatever the
        // Tint slider says (otherwise a chat behind it shows straight through).
        let opacity = opacity.clamp(READABLE_TINT, 1.0);
        self.acrylic = theme::style_backdrop(&self.backdrop, acrylic, opacity, radius);
        self.opacity = opacity;
        self.radius = radius;
        self.dirty = true;
    }

    /// Opens at `anchor` (off the taskbar, wherever that is), at most
    /// `max_h` screen pixels tall (two columns if one is too tall).
    /// `notifications` puts the Notifications card first.
    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        cards: &str,
        styles: &str,
        clocks: &str,
        notifications: bool,
        columns: u32,
        height: u32,
        anchor: crate::edges::Anchor,
        max_h: i32,
        k: f32,
    ) {
        self.cards = parse_cards(cards);
        self.styles = parse_styles(styles);
        self.clocks_cfg = clocks.to_string();
        self.clocks =
            if self.cards.contains(&Card::Clocks) { crate::worldclock::clocks(clocks, CLOCKS_MAX) } else { Vec::new() };
        self.notif_top.snap(0.0);
        self.clip_top.snap(0.0);
        // Notifications go wherever they were put (first, if never moved).
        if !notifications {
            self.cards.retain(|&c| c != Card::Notifications);
        } else if !self.cards.contains(&Card::Notifications) {
            self.cards.insert(0, Card::Notifications);
        }
        self.columns = columns.clamp(1, 4) as usize;
        self.height_cap = height as f32;
        self.panel_resize = None;
        self.max_h = max_h as f32 / k;
        self.anchor = anchor;
        self.k = k;
        self.open = true;
        self.hovered = None;
        self.copied = None;
        self.drag = None;
        self.resize = None;
        self.slots.clear();
        self.leaving.clear();
        self.fresh = true;
        if !self.visible {
            self.scroll.snap(0.0);
            self.editing = false;
            self.picker = false;
            self.picker_in.snap(0.0);
            self.bin_armed = None;
            // Opened afresh: back to today on the calendar.
            self.cal_month = 0;
            self.cal_day = None;
            self.replay_month(0.0);
            self.opened_at = Instant::now();
            self.visible = true;
            self.reveal.snap(0.0);
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOW);
            }
        }
        crate::launcher::force_foreground(self.hwnd);
        self.reveal.set(1.0);
        self.dirty = true;
    }

    pub fn hide(&mut self) {
        crate::mousehook::set_rect(2, None);
        if self.open {
            self.open = false;
            self.reveal.set(0.0);
            self.backdrop.hide();
            self.dirty = true;
        }
    }

    fn style(&self, card: Card) -> Style {
        self.styles.iter().find(|s| s.0 == card).map(|s| s.1).unwrap_or_default()
    }

    /// The `widgets_style` setting for the looks as they are.
    fn styles_text(&self) -> String {
        Self::text_of(&self.styles)
    }

    fn text_of(styles: &[(Card, Style)]) -> String {
        styles
            .iter()
            .filter(|(_, s)| *s != Style::default())
            .map(|(c, s)| match s.size {
                Some((w, h)) => format!("{}:{w}x{h}:{}", card_name(*c), s.shape),
                None => format!("{}:auto:{}", card_name(*c), s.shape),
            })
            .collect::<Vec<_>>()
            .join(",")
    }

    fn restyle(&mut self, card: Card, f: impl FnOnce(&mut Style)) -> Option<Action> {
        let mut st = self.style(card);
        f(&mut st);
        self.styles.retain(|s| s.0 != card);
        self.styles.push((card, st));
        self.dirty = true;
        Some(Action::Style(self.styles_text()))
    }

    /// The pointer at window px (`x`, `y`) as screen px.
    fn screen_at(&self, x: i32, y: i32) -> (i32, i32) {
        let mut pt = POINT { x, y };
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::ClientToScreen(self.hwnd, &mut pt);
        }
        (pt.x, pt.y)
    }

    /// Whether cards move, grow and fade: Cascade's animations on, and
    /// Windows' Animation effects too. Off, they're simply in their places.
    pub fn set_motion(&mut self, on: bool) {
        self.motion = on;
    }

    /// The card being resized takes the size the pointer has dragged its
    /// corner to: the cells it started with, plus the whole cells the pointer
    /// has gone outward since, across and down at once. It's measured on the screen from where the
    /// button went down, because the panel moves as it grows (it hangs from
    /// the taskbar) and window coordinates would shift under the pointer.
    fn resize_to(&mut self, x: i32, y: i32) {
        let Some(r) = &self.resize else { return };
        let (card, left, top, cells) = (r.card, r.left, r.top, r.cells);
        let (sx, sy) = self.screen_at(x, y);
        let (dx, dy) = ((sx - r.from.0) as f32 / self.k, (sy - r.from.1) as f32 / self.k);
        let (w, h) = corner_cells(cells, left, top, dx, dy);
        let want = limits(card).clamp((w.clamp(1, 250) as u8, h.clamp(1, 250) as u8), (self.grid.0 as u8).max(1));
        let now = self
            .rects
            .iter()
            .find(|r| r.0 == card)
            .map(|r| (grid::cells_for(r.3, CELL_W), grid::cells_for(r.4, CELL_H)));
        if now != Some(want) {
            let _ = self.restyle(card, |s| s.size = Some(want));
        }
    }

    /// The panel takes the size its free corner has been dragged to: a column
    /// (two cells) wider or narrower at a time, as wide as the screen allows,
    /// and any height from one row of cards to the screen's. Measured on the
    /// screen, since the panel moves as it grows (see `resize_to`).
    fn panel_resize_to(&mut self, x: i32, y: i32) {
        let Some(r) = &self.panel_resize else { return };
        let (columns, height) = (r.columns, r.height);
        let (sx, sy) = self.screen_at(x, y);
        let (dx, dy) = ((sx - r.from.0) as f32 / self.k, (sy - r.from.1) as f32 / self.k);
        let (dx, dy) = (if self.grows_left { -dx } else { dx }, if self.grows_up { -dy } else { dy });
        let column = 2.0 * (CELL_W + GAP);
        let b = self.anchor.bounds;
        let room = ((b.right - b.left) as f32 / self.k - 2.0 * PAD - 16.0 + GAP) / column;
        let most = (room.floor() as usize).clamp(1, 4);
        let cols = ((columns as f32 + dx / column).round().max(1.0) as usize).min(most);
        let tall = (height + dy).clamp(HEADER + CELL_H + PAD, self.max_h.max(HEADER + CELL_H + PAD));
        if cols != self.columns || (tall - self.height_cap).abs() >= 1.0 {
            self.columns = cols;
            self.height_cap = tall;
            self.dirty = true;
        }
    }

    /// The panel's corner was let go: its columns and height for the
    /// `widgets_columns` and `widgets_height` settings (0: as tall as its
    /// cards, when it was pulled out to fit them all).
    pub fn finish_panel_resize(&mut self) -> Option<(u32, u32)> {
        self.panel_resize.take()?;
        self.dirty = true;
        if self.height_cap >= self.content_h - 2.0 || self.height_cap >= self.max_h - 2.0 {
            self.height_cap = 0.0;
        }
        Some((self.columns as u32, self.height_cap.round() as u32))
    }

    /// The corner was let go: the card's new size for the `widgets_style` setting.
    pub fn finish_resize(&mut self) -> Option<String> {
        self.resize.take().map(|_| {
            self.dirty = true;
            self.styles_text()
        })
    }

    fn hit(&self, x: i32, y: i32) -> Option<Target> {
        let (lx, ly) = (x as f32 / self.k, y as f32 / self.k);
        self.hits
            .iter()
            .find(|(_, hx, hy, hw, hh)| lx >= *hx && lx < hx + hw && ly >= *hy && ly < hy + hh)
            .map(|(t, ..)| *t)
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
        if self.resize.is_some() {
            self.resize_to(x, y);
            self.hovered = None;
            return;
        }
        if self.panel_resize.is_some() {
            self.panel_resize_to(x, y);
            self.hovered = None;
            return;
        }
        if let Some(d) = &mut self.drag {
            d.at = (x, y);
            if !d.live && (x - d.from.0).abs().max((y - d.from.1).abs()) >= DRAG_FROM {
                d.live = true;
            }
            if d.live {
                // Over another card: the carried one takes its place there and
                // the cards in between make room.
                let (lx, ly) = (x as f32 / self.k, y as f32 / self.k);
                let carried = d.card;
                let over = self
                    .rects
                    .iter()
                    .find(|(c, cx, cy, cw, ch)| *c != carried && lx >= *cx && lx < cx + cw && ly >= *cy && ly < cy + ch)
                    .map(|r| r.0);
                if let (Some(over), Some(from)) = (over, self.cards.iter().position(|&c| c == carried)) {
                    if let Some(to) = self.cards.iter().position(|&c| c == over) {
                        let card = self.cards.remove(from);
                        self.cards.insert(to, card);
                    }
                }
                self.hovered = None;
                self.dirty = true;
                return;
            }
        }
        let h = self.hit(x, y);
        if h != self.hovered {
            self.hovered = h;
            self.dirty = true;
        }
    }

    /// The button went down. True when it picked up a card or a corner (it
    /// might turn into a drag), so the mouse should be captured. Cards only
    /// move in edit mode: picked up anywhere but their own buttons, or
    /// resized by a corner handle. Outside edit mode a press is only a click.
    pub fn on_down(&mut self, x: i32, y: i32) -> bool {
        self.drag = None;
        self.resize = None;
        self.panel_resize = None;
        if !self.editing || self.picker {
            return false;
        }
        let hit = self.hit(x, y);
        // The panel's own corner: dragged to make it wider, narrower, shorter.
        if hit == Some(Target::PanelCorner) {
            self.panel_resize = Some(PanelResize { from: self.screen_at(x, y), columns: self.columns, height: self.shown_h });
            return true;
        }
        // A card's corner: dragged to resize it.
        if let Some(Target::Corner(card, left, top)) = hit {
            if let Some(&(_, _, _, w, h)) = self.rects.iter().find(|r| r.0 == card) {
                let cells = (grid::cells_for(w, CELL_W), grid::cells_for(h, CELL_H));
                self.resize = Some(Resize { card, left, top, from: self.screen_at(x, y), cells });
                return true;
            }
        }
        if let Some(
            Target::Edit
            | Target::Gear
            | Target::AddOpen
            | Target::AddCard(_)
            | Target::Shape(_)
            | Target::Remove(_)
            | Target::Corner(..)
            | Target::PanelCorner,
        ) = hit
        {
            return false;
        }
        let (lx, ly) = (x as f32 / self.k, y as f32 / self.k);
        let Some(&(card, cx, cy, _, _)) =
            self.rects.iter().find(|(_, cx, cy, cw, ch)| lx >= *cx && lx < cx + cw && ly >= *cy && ly < cy + ch)
        else {
            return false;
        };
        self.drag = Some(Drag { card, from: (x, y), at: (x, y), grab: (lx - cx, ly - cy), live: false });
        true
    }

    /// The cards the Add widget sheet offers: every one not on the panel.
    fn addable(&self) -> Vec<Card> {
        all_cards().into_iter().filter(|c| !self.cards.contains(c)).collect()
    }

    /// The `widgets_panel` setting for the cards as they are.
    fn order_text(&self) -> String {
        self.cards.iter().map(|&c| card_name(c)).collect::<Vec<_>>().join(",")
    }

    /// Puts `card` at the end of the panel (it grows in there) and closes the sheet.
    fn add_card(&mut self, card: Card) -> Option<Action> {
        if self.cards.contains(&card) {
            return None;
        }
        self.cards.push(card);
        if card == Card::Clocks {
            self.clocks = crate::worldclock::clocks(&self.clocks_cfg, CLOCKS_MAX);
        }
        self.picker = false;
        self.picker_in.set(0.0);
        self.hovered = None;
        self.dirty = true;
        Some(Action::Cards(self.order_text(), (card == Card::Notifications).then_some(true)))
    }

    /// Takes `card` off the panel: it shrinks away where it was while the
    /// others close the gap. (Its size and shape are kept for if it comes back.)
    fn remove_card(&mut self, card: Card) -> Option<Action> {
        let at = self.cards.iter().position(|&c| c == card)?;
        self.cards.remove(at);
        if self.motion {
            if let Some(s) = self.slots.iter().find(|s| s.card == card) {
                let mut life = Spring::reveal(s.life.value.min(1.0));
                life.set(0.0);
                self.leaving.push(Leaving { card, at: (s.x.value, s.y.value, s.w.value, s.h.value), life });
            }
        }
        self.slots.retain(|s| s.card != card);
        self.hovered = None;
        self.dirty = true;
        Some(Action::Cards(self.order_text(), (card == Card::Notifications).then_some(false)))
    }

    /// Edit mode on or off (the sheet closes with it).
    fn set_editing(&mut self, on: bool) {
        self.editing = on;
        if !on {
            self.picker = false;
            self.picker_in.set(0.0);
        }
        self.hovered = None;
        self.dirty = true;
    }

    /// Escape: closes the Add widget sheet, or else leaves edit mode. False
    /// when neither was open (Escape then closes the panel).
    pub fn on_escape(&mut self) -> bool {
        if self.picker {
            self.picker = false;
            self.picker_in.set(0.0);
            self.hovered = None;
            self.dirty = true;
            true
        } else if self.editing {
            self.set_editing(false);
            true
        } else {
            false
        }
    }

    /// The button came up. If a card was being carried, it's put down: the
    /// panel's new order for the `widgets_panel` setting. Otherwise it was
    /// only a click.
    pub fn on_up(&mut self) -> Option<String> {
        let d = self.drag.take()?;
        self.dirty = true;
        d.live.then(|| self.order_text())
    }

    /// The package cards on the panel ("<package>.<widget>"), for the
    /// packages that feed them (see `packages::host`).
    pub fn package_cards(&self) -> Vec<String> {
        self.cards.iter().filter(|c| matches!(c, Card::Pkg(_))).map(|&c| card_name(c).to_string()).collect()
    }

    /// The package cards that would be on the panel with the `widgets_panel` setting `list`.
    pub fn package_cards_in(list: &str) -> Vec<String> {
        parse_cards(list).into_iter().filter(|c| matches!(c, Card::Pkg(_))).map(|c| card_name(c).to_string()).collect()
    }

    /// Whether a card is being carried.
    pub fn carrying(&self) -> bool {
        self.drag.as_ref().is_some_and(|d| d.live) || self.resize.is_some() || self.panel_resize.is_some()
    }

    /// Forgets the hovered button (its item just went away).
    pub fn hovered_clear(&mut self) {
        self.hovered = None;
        self.dirty = true;
    }

    pub fn on_leave(&mut self) {
        self.tracking = false;
        self.hovered = None;
        self.dirty = true;
    }

    pub fn on_click(&mut self, x: i32, y: i32) -> Option<Action> {
        // Edit mode: its own buttons; the cards' own are asleep.
        match self.hit(x, y)? {
            Target::Edit => {
                self.set_editing(!self.editing);
                return None;
            }
            Target::AddOpen => {
                self.picker = !self.picker;
                self.picker_in.set(if self.picker { 1.0 } else { 0.0 });
                self.hovered = None;
                self.dirty = true;
                return None;
            }
            Target::AddCard(c) => return self.add_card(c),
            Target::Remove(c) => return self.remove_card(c),
            Target::Shape(c) => return self.restyle(c, |s| s.shape = (s.shape + 1) % 3),
            _ if self.editing => return None,
            _ => {}
        }
        // A package's card (see `pkg`).
        let t = self.hit(x, y);
        if let Some(a) = t.and_then(|t| self.pkg_click(t)) {
            return Some(a);
        }
        // The newer cards' own clicks (see `more`).
        if let Some(done) = t.and_then(|t| self.click_more(t)) {
            return done;
        }
        // The calendar card works by itself.
        match self.hit(x, y)? {
            Target::CalMonth(d) => {
                self.cal_month += d;
                self.cal_day = None;
                self.replay_month(d as f32);
                self.dirty = true;
                return None;
            }
            Target::CalToday => {
                if self.cal_month != 0 || self.cal_day.is_some() {
                    let dir = if self.cal_month > 0 { -1.0 } else { 1.0 };
                    self.cal_month = 0;
                    self.cal_day = None;
                    self.replay_month(dir);
                }
                self.dirty = true;
                return None;
            }
            Target::CalDay(d) => {
                // A second click on the picked day goes back to today.
                self.cal_day = if self.cal_day == Some(d) { None } else { Some(d) };
                self.replay_day();
                self.dirty = true;
                return None;
            }
            _ => {}
        }
        Some(match self.hit(x, y)? {
            Target::Prev => Action::Previous,
            Target::Play => Action::PlayPause,
            Target::Next => Action::Next,
            Target::Gear => Action::Customise,
            Target::NotifClear => Action::ClearNotifications,
            Target::NotifOpen(id) => Action::OpenNotification(id),
            Target::NotifRemove(id) => Action::RemoveNotification(id),
            Target::NotifSettings => Action::NotificationSettings,
            Target::OpenPhoneLink => Action::OpenPhoneLink,
            Target::ClipItem(i) => Action::CopyClip(i),
            Target::ClipClear => Action::ClearClips,
            Target::System => Action::TaskManager,
            _ => return None,
        })
    }

    /// Something changed that the panel shows.
    pub fn dirty(&mut self) {
        self.dirty = true;
    }

    pub fn wants_frame(&self) -> bool {
        self.visible
            && (self.dirty
                || !self.reveal.settled()
                || !self.cal_in.settled()
                || !self.cal_ev.settled()
                || !self.notif_top.settled()
                || !self.clip_top.settled()
                || !self.scroll.settled()
                || !self.picker_in.settled()
                || !self.size_w.settled()
                || !self.size_h.settled()
                || !self.leaving.is_empty()
                || self.slots.iter().any(|s| !s.settled()))
    }

    pub fn step(&mut self, dt: f32) -> bool {
        let calendar = self.cal_in.step(dt) | self.cal_ev.step(dt);
        let lists = self.notif_top.step(dt) | self.clip_top.step(dt) | self.scroll.step(dt);
        let mut moving = self.picker_in.step(dt) | self.size_w.step(dt) | self.size_h.step(dt);
        for s in &mut self.slots {
            for sp in s.springs() {
                moving |= sp.step(dt);
            }
        }
        for l in &mut self.leaving {
            moving |= l.life.step(dt);
        }
        self.leaving.retain(|l| l.life.value > 0.02);
        self.reveal.step(dt) | calendar | lists | moving
    }

    /// The mouse wheel at (x, y) (window pixels): scrolls the Notifications
    /// or Clipboard card under it, a row per notch, or else the panel's
    /// cards when there are more than fit.
    pub fn on_wheel(&mut self, x: i32, y: i32, delta: i16) {
        let (lx, ly) = (x as f32 / self.k, y as f32 / self.k);
        let card = self
            .rects
            .iter()
            .find(|(_, cx, cy, cw, ch)| lx >= *cx && lx < cx + cw && ly >= *cy && ly < cy + ch)
            .map(|r| r.0);
        let rows = -(delta as f32) / 120.0;
        let list = match card {
            Some(Card::Notifications) => Some((&mut self.notif_top, self.notif_count, self.notif_shown)),
            Some(Card::Clipboard) => Some((&mut self.clip_top, self.clip_count, self.clip_shown)),
            _ => None,
        };
        if let Some((top, count, shown)) = list {
            let last = count.saturating_sub(shown) as f32;
            let to = (top.target.round() + rows.signum() * rows.abs().max(1.0).round()).clamp(0.0, last);
            if to != top.target {
                top.set(to);
                self.hovered = None;
                self.dirty = true;
                return;
            }
        }
        // Anywhere else (or a list already at its end): the panel's cards
        // scroll, when there are more than fit.
        if self.scroll_max > 0.5 {
            let to = (self.scroll.target + rows * 60.0).clamp(0.0, self.scroll_max);
            if to != self.scroll.target {
                self.scroll.set(to);
                self.hovered = None;
                self.dirty = true;
            }
        }
    }

    /// The calendar card's month comes in again (`dir`: which way it moved).
    fn replay_month(&mut self, dir: f32) {
        self.cal_dir = dir;
        self.cal_in.snap(0.0);
        self.cal_in.set(1.0);
        self.replay_day();
    }

    /// The picked day's events come in again.
    fn replay_day(&mut self) {
        self.cal_ev.snap(0.0);
        self.cal_ev.set(1.0);
    }

    fn layout(&self, ctx: &Ctx) -> Layout {
        let mut one = self.layout_in(ctx, self.columns.max(1));
        one.one_h = one.h;
        if self.columns == 1 && self.cards.len() > 1 {
            // Its stats and notifications arrive a moment after it opens and
            // make the cards taller (before then they're whatever was read
            // last, which can be long ago). So until they're in, it goes by
            // how tall it was the last time they were: opening narrow and
            // snapping wide a moment later is what that avoids. It only goes
            // back to one column once that clearly fits.
            let need = if self.settling() { one.h.max(self.known_h) } else { one.h };
            let carry = self.last_wide && need > self.max_h * 0.8;
            if need > self.max_h || carry {
                let mut two = self.layout_in(ctx, 2);
                two.one_h = one.h;
                return two;
            }
        }
        one
    }

    /// Still within the first moments after opening, when data is on its way.
    fn settling(&self) -> bool {
        self.opened_at.elapsed() < SETTLE
    }

    /// How many cells `card` takes in a panel `across` cells wide: the size
    /// it was given, or else as many as its content needs (two wide).
    fn cells(&self, card: Card, ctx: &Ctx, across: u8) -> Cells {
        let size = self.style(card).size.unwrap_or_else(|| {
            let rows = if card == Card::Calendar { self.cal_rows(ctx) } else { 0 };
            (2, grid::cells_fit(card_height(card, ctx, rows, self.clocks.len()), CELL_H))
        });
        limits(card).clamp(size, across)
    }

    fn layout_in(&self, ctx: &Ctx, cols: usize) -> Layout {
        let across = cols * 2;
        let sizes: Vec<Cells> = self.cards.iter().map(|&c| self.cells(c, ctx, across as u8)).collect();
        let places = grid::pack(&sizes, across);
        let rows = grid::rows_used(&sizes, &places);
        let out = self
            .cards
            .iter()
            .zip(sizes.iter().zip(&places))
            .map(|(&card, (&(cw, ch), &(col, row)))| {
                let x = PAD + col as f32 * (CELL_W + GAP);
                let y = HEADER + row as f32 * (CELL_H + GAP);
                (card, x, y, grid::span(cw, CELL_W), grid::span(ch, CELL_H))
            })
            .collect();
        let w = PAD * 2.0 + grid::span(across as u8, CELL_W);
        let h = if self.cards.is_empty() { HEADER + 50.0 } else { HEADER + grid::span(rows as u8, CELL_H) + PAD };
        Layout { cards: out, w, h, grid: (across, rows), one_h: h }
    }

    pub fn render(&mut self, gfx: &mut Gfx, ctx: &Ctx) -> Result<()> {
        self.dirty = false;
        if !self.visible {
            return Ok(());
        }
        if !self.open && self.reveal.value < 0.01 {
            self.visible = false;
            self.layer.release();
            self.backdrop.hide();
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            return Ok(());
        }
        let k = self.k;
        let Layout { cards, w, h, one_h, grid } = self.layout(ctx);
        self.grid = grid;
        if self.open && !self.settling() {
            self.last_wide = self.columns == 1 && cards.iter().map(|c| c.1).fold(0.0, f32::max) > PAD + 1.0;
            self.known_h = one_h;
        }
        // The Add widget sheet needs its room (the panel grows to hold it).
        let addable = self.addable();
        let sheet_h = self.sheet_height(addable.len(), grid.0);
        let h = if self.picker { h.max(HEADER + sheet_h + PAD) } else { h };
        // No taller than the screen leaves room for (or than it was sized
        // to): cards that don't fit scroll under the header.
        let floor = HEADER + CELL_H + PAD;
        let mut cap = self.max_h.max(floor);
        if self.height_cap > 0.0 && !self.picker {
            cap = cap.min(self.height_cap.max(floor));
        }
        let shown = h.min(cap);
        self.content_h = h;
        self.shown_h = shown;
        self.scroll_max = (h - shown).max(0.0);
        if self.scroll.target > self.scroll_max {
            self.scroll.set(self.scroll_max);
        }
        // Things ease into place once it's open (not as it first comes in,
        // when its data is still arriving and cards would wobble about).
        let animate = self.motion && !self.fresh && (self.editing || !self.settling());
        self.fresh = false;
        ease(&mut self.size_w, w, animate);
        ease(&mut self.size_h, shown, animate);
        let (aw, ah) = (self.size_w.value.max(1.0), self.size_h.value.max(1.0));
        let (pw, ph) = ((aw * k).ceil() as i32, (ah * k).ceil() as i32);
        let slide = ((1.0 - self.reveal.value.clamp(0.0, 1.0)) * 16.0 * k) as i32;
        let POINT { x, y } = self.anchor.place(pw, ph, 0);
        // Which way it grows when it gets taller or wider: its cards are kept
        // from that side, and the corners there resize them.
        let (up, left) = self.anchor.grows(pw, ph, ((CELL_W * k) as i32, (CELL_H * k) as i32));
        let turned = (up, left) != (self.grows_up, self.grows_left);
        (self.grows_up, self.grows_left) = (up, left);
        let (dx, dy) = self.anchor.slide(slide);
        let pos = POINT { x: x + dx, y: y + dy };
        if self.open {
            crate::mousehook::set_rect(2, Some(RECT { left: x, top: y, right: x + pw, bottom: y + ph }));
        }
        // Glass while it slides in and out too (placed once the frame is out).
        let glass = self.acrylic && self.reveal.value > theme::GLASS_FROM;
        let screen = RECT { left: pos.x, top: pos.y, right: pos.x + pw, bottom: pos.y + ph };
        // A place in the layout as kept from the anchored side, and back to
        // the window as it is this frame (see `Slot`).
        let (ox, oy) = (if left { w } else { 0.0 }, if up { h } else { 0.0 });
        let (bx, by) = (if left { aw } else { 0.0 }, if up { ah } else { 0.0 });
        // Scrolled: the cards move up under the header (one that grows up
        // keeps its bottom in place, so the hidden part starts at the top).
        let scroll = self.scroll.value.clamp(0.0, self.scroll_max);
        let by = by + if up { self.scroll_max - scroll } else { -scroll };

        self.hits.clear();
        gfx.begin(&mut self.layer, pw, ph, k)?;
        {
            let p = gfx.painter();
            let f = &gfx.fonts;
            theme::panel(&p, 0.0, 0.0, aw, ah, self.radius, glass, self.opacity, 0.97, 1.0);
            self.header(&p, f, aw);

            if cards.is_empty() && !self.picker {
                let hint = if self.editing {
                    "No widgets. Press Add widget to pick some."
                } else {
                    "No widgets. Press the pencil to add some."
                };
                p.text(hint, &f.small, PAD + 4.0, HEADER, aw - 2.0 * PAD, 40.0, Align::Left, Color::white(0.5));
            }
            // The cards stay below the header (they scroll under it).
            p.clip(0.0, HEADER - 4.0, aw, (ah - HEADER + 4.0).max(0.0));
            // While a card is resized the grid shows, so each corner has cells to snap to.
            if self.resize.is_some() {
                let r = 6.0;
                for row in 0..grid.1 {
                    for col in 0..grid.0 {
                        let gx = PAD + col as f32 * (CELL_W + GAP) - ox + bx;
                        let gy = HEADER + row as f32 * (CELL_H + GAP) - oy + by;
                        p.rrect(gx, gy, CELL_W, CELL_H, r, Color::white(0.04));
                        p.stroke_rrect(gx + 0.5, gy + 0.5, CELL_W - 1.0, CELL_H - 1.0, r, Color::white(0.08), 1.0);
                    }
                }
            }
            // Where each card will be, in the window as it is now (for picking
            // one up and for the wheel: the places cards are going to, so a
            // card gliding under the pointer doesn't swap straight back).
            self.rects = cards.iter().map(|&(c, cx, cy, cw, ch)| (c, cx - ox + bx, cy - oy + by, cw, ch)).collect();
            // Cards ease to their places and sizes; one just added grows in.
            for &(card, cx, cy, cw, ch) in &cards {
                let (ax, ay) = (cx - ox, cy - oy);
                match self.slots.iter_mut().find(|s| s.card == card) {
                    Some(s) => {
                        let go = animate && !turned;
                        ease(&mut s.x, ax, go);
                        ease(&mut s.y, ay, go);
                        ease(&mut s.w, cw, go);
                        ease(&mut s.h, ch, go);
                    }
                    None => {
                        let mut life = Spring::reveal(if animate { 0.0 } else { 1.0 });
                        life.set(1.0);
                        self.slots.push(Slot {
                            card,
                            x: glide_spring(ax),
                            y: glide_spring(ay),
                            w: glide_spring(cw),
                            h: glide_spring(ch),
                            life,
                        });
                    }
                }
            }
            self.slots.retain(|s| cards.iter().any(|c| c.0 == s.card));
            // Cards just taken off shrink away where they were, under the rest.
            let keep = self.hits.len();
            let leaving: Vec<_> = self.leaving.iter().map(|l| (l.card, l.at, l.life.value.clamp(0.0, 1.0))).collect();
            for (card, (lx, ly, lw, lh), life) in leaving {
                let (cx, cy) = (lx + bx, ly + by);
                p.faded(life, cx, cy, lw, lh, || {
                    p.scaled(0.85 + 0.15 * life, cx + lw / 2.0, cy + lh / 2.0, || {
                        self.draw_card(&p, f, ctx, card, cx, cy, Sz::new(lw, lh), 1.0);
                    });
                });
            }
            self.hits.truncate(keep);
            let carried = self.drag.as_ref().filter(|d| d.live).map(|d| (d.card, d.at, d.grab));
            let mut lifted = None;
            for (card, cx, cy, cw, ch) in cards {
                let r = self.style(card).radius();
                if let Some((c, at, grab)) = carried {
                    if c == card {
                        // Its place stays marked while it's carried.
                        let (mx, my) = (cx - ox + bx, cy - oy + by);
                        p.stroke_rrect(mx + 0.5, my + 0.5, cw - 1.0, ch - 1.0, r, Color::white(0.18), 1.0);
                        lifted = Some((card, at.0 as f32 / k - grab.0, at.1 as f32 / k - grab.1, cw, ch));
                        continue;
                    }
                }
                let (dx, dy, dw, dh, life) =
                    self.slots.iter().find(|s| s.card == card).map_or((cx - ox + bx, cy - oy + by, cw, ch, 1.0), |s| {
                        (s.x.value + bx, s.y.value + by, s.w.value, s.h.value, s.life.value.clamp(0.0, 1.0))
                    });
                let cells = (grid::cells_for(cw, CELL_W), grid::cells_for(ch, CELL_H));
                let editing = self.editing;
                p.faded(life, dx, dy, dw, dh, || {
                    p.scaled(0.9 + 0.1 * life, dx + dw / 2.0, dy + dh / 2.0, || {
                        self.draw_card(&p, f, ctx, card, dx, dy, Sz::new(dw, dh), 1.0);
                        if editing {
                            self.edit_tools(&p, f, card, dx, dy, dw, dh, cells);
                        }
                    });
                });
            }
            p.unclip();
            // Only what's in view can be clicked or picked up.
            let body = (HEADER, ah);
            self.hits.retain(|&(t, _, hy, _, hh)| {
                matches!(t, Target::Edit | Target::Gear | Target::AddOpen) || (hy + hh > body.0 && hy < body.1)
            });
            self.rects.retain(|&(_, _, ry, _, rh)| ry + rh > body.0 && ry < body.1);
            if self.scroll_max > 0.5 {
                // Where in its cards it is.
                let (ty, tl) = (HEADER + 2.0, (ah - HEADER - 10.0).max(10.0));
                let thumb = (tl * (ah - HEADER) / (self.content_h - HEADER).max(1.0)).clamp(24.0, tl);
                let at = ty + (tl - thumb) * scroll / self.scroll_max;
                p.rrect(aw - 6.0, at, 3.0, thumb, 1.5, Color::white(0.28));
            }
            if self.editing && !self.picker {
                self.panel_corner(&p, f, aw, ah, up, left);
            }
            // The card being carried follows the pointer, over the others.
            if let Some((card, cx, cy, cw, ch)) = lifted {
                let keep = self.hits.len();
                let r = self.style(card).radius();
                p.rrect(cx + 1.0, cy + 4.0, cw, ch, r, Color(0.0, 0.0, 0.0, 0.25));
                self.draw_card(&p, f, ctx, card, cx, cy, Sz::new(cw, ch), 0.97);
                // Nothing in it can be clicked while it's carried.
                self.hits.truncate(keep);
            }
            // The Add widget sheet, over the cards.
            let sheet = self.picker_in.value.clamp(0.0, 1.0);
            if sheet > 0.005 {
                if self.picker {
                    // Only the header and the sheet can be clicked while it's open.
                    self.hits.retain(|t| matches!(t.0, Target::Edit | Target::Gear | Target::AddOpen));
                }
                self.sheet(&p, f, &addable, aw, ah, sheet);
            }
        }
        let alpha = (self.reveal.value.clamp(0.0, 1.0) * 255.0) as u8;
        let shown = gfx.present(&self.layer, self.hwnd, pos, pw, ph, alpha);
        if !glass {
            self.backdrop.hold(screen);
        } else if self.backdrop.track(screen, None, self.hwnd) {
            self.dirty = true;
        }
        shown
    }

    /// The header: the title, then edit mode's pencil (Add widget and Done
    /// while editing) and the customise button, in a panel `w` wide.
    fn header(&mut self, p: &Painter, f: &Fonts, w: f32) {
        let title = if self.editing { "Edit widgets" } else { "Widgets" };
        p.text(title, &f.title, PAD + 4.0, 0.0, 200.0, HEADER, Align::Left, Color::white(0.95));
        let (ex, ey) = (w - PAD - 16.0 - 38.0, HEADER / 2.0);
        if self.editing {
            let (bx, bw) = (ex - 34.0, 60.0);
            let lit = self.hovered == Some(Target::Edit);
            p.rrect(bx, ey - 13.0, bw, 26.0, 13.0, theme::accent().alpha(if lit { 1.0 } else { 0.85 }));
            p.text("Done", &f.body, bx, ey - 13.0, bw, 26.0, Align::Center, Color::white(1.0));
            self.hits.push((Target::Edit, bx, ey - 13.0, bw, 26.0));
            // Add widget (Close while its sheet is open), left of Done.
            let (aw, label) = if self.picker { (70.0, "Close") } else { (116.0, "Add widget") };
            let ax = bx - 8.0 - aw;
            let lit = self.hovered == Some(Target::AddOpen);
            p.rrect(ax, ey - 13.0, aw, 26.0, 13.0, Color::white(if lit { 0.16 } else { 0.09 }));
            let glyph = if self.picker { 0xE711 } else { 0xE710 };
            if let (Some(font), Some(ch)) = (&f.icons, char::from_u32(glyph)) {
                p.text(&ch.to_string(), font, ax + 9.0, ey - 8.0, 16.0, 16.0, Align::Center, Color::white(0.9));
            }
            p.text(label, &f.body, ax + 29.0, ey - 13.0, aw - 33.0, 26.0, Align::Left, Color::white(0.95));
            self.hits.push((Target::AddOpen, ax, ey - 13.0, aw, 26.0));
        } else {
            if self.hovered == Some(Target::Edit) {
                p.circle(ex, ey, 15.0, Color::white(0.10));
            }
            if let (Some(font), Some(ch)) = (&f.icons, char::from_u32(0xE70F)) {
                p.text(&ch.to_string(), font, ex - 8.0, ey - 8.0, 16.0, 16.0, Align::Center, Color::white(0.8));
            }
            self.hits.push((Target::Edit, ex - 15.0, ey - 15.0, 30.0, 30.0));
        }
        let (gx, gy) = (w - PAD - 16.0, HEADER / 2.0);
        if self.hovered == Some(Target::Gear) {
            p.circle(gx, gy, 15.0, Color::white(0.10));
        }
        let c = Color::white(0.8);
        p.stroke_circle(gx, gy, 3.0, c, 1.3);
        for j in 0..8 {
            let a = j as f32 * std::f32::consts::FRAC_PI_4;
            p.line(gx + a.cos() * 6.0, gy + a.sin() * 6.0, gx + a.cos() * 8.0, gy + a.sin() * 8.0, c, 2.0);
        }
        self.hits.push((Target::Gear, gx - 15.0, gy - 15.0, 30.0, 30.0));
    }

    /// How tall the Add widget sheet is with `n` cards to offer, in a panel
    /// `across` cells wide (a tile is a cell wide).
    fn sheet_height(&self, n: usize, across: usize) -> f32 {
        let rows = n.max(1).div_ceil(across.max(1));
        SHEET_TITLE + rows as f32 * (TILE_H + GAP)
    }

    /// The Add widget sheet: the cards not on the panel, a tile each, over
    /// the cards in a panel `w` by `h`; `t` is how far it has come in.
    #[allow(clippy::too_many_arguments)]
    fn sheet(&mut self, p: &Painter, f: &Fonts, cards: &[Card], w: f32, h: f32, t: f32) {
        let (x, y, sw, sh) = (PAD, HEADER + (1.0 - t) * 14.0, w - 2.0 * PAD, (h - HEADER - PAD).max(0.0));
        let live = self.picker;
        p.faded(t, x, y, sw, sh, || {
            p.rrect(x, y, sw, sh, 12.0, Color(0.09, 0.10, 0.12, 0.97));
            p.stroke_rrect(x + 0.5, y + 0.5, sw - 1.0, sh - 1.0, 12.0, Color::white(0.08), 1.0);
            p.text("Add a widget", &f.label, x + 12.0, y, sw - 24.0, SHEET_TITLE, Align::Left, Color::white(0.7));
            if cards.is_empty() {
                let none = "Every widget is already on the panel.";
                p.text(none, &f.small, x + 12.0, y + SHEET_TITLE, sw - 24.0, TILE_H, Align::Left, Color::white(0.5));
                return;
            }
            let across = (((sw + GAP) / (CELL_W + GAP)).floor() as usize).max(1);
            let tw = (sw - 24.0 - (across as f32 - 1.0) * GAP) / across as f32;
            p.clip(x, y, sw, sh);
            for (i, &card) in cards.iter().enumerate() {
                let (col, row) = (i % across, i / across);
                // Tiles come in one after another as the sheet opens.
                let own = ((t - 0.04 * i as f32) / 0.6).clamp(0.0, 1.0);
                let tx = x + 12.0 + col as f32 * (tw + GAP);
                let ty = y + SHEET_TITLE + row as f32 * (TILE_H + GAP) + (1.0 - own) * 8.0;
                let target = Target::AddCard(card);
                let lit = self.hovered == Some(target);
                p.rrect(tx, ty, tw, TILE_H, 10.0, Color::white(if lit { 0.13 } else { 0.06 } * own));
                let (name, about, glyph) = card_info(card);
                if let (Some(font), Some(ch)) = (&f.icons, char::from_u32(glyph)) {
                    let c = theme::accent().alpha(own);
                    p.text(&ch.to_string(), font, tx + 12.0, ty + TILE_H / 2.0 - 8.0, 16.0, 16.0, Align::Center, c);
                }
                let (lx, lw) = (tx + 38.0, tw - 44.0);
                p.text(name, &f.body, lx, ty + 8.0, lw, 18.0, Align::Left, Color::white(0.95 * own));
                p.text(about, &f.small, lx, ty + 26.0, lw, 16.0, Align::Left, Color::white(0.55 * own));
                if live {
                    self.hits.push((target, tx, ty, tw, TILE_H));
                }
            }
            p.unclip();
        });
    }

    /// Edit mode on a card drawn at (`cx`, `cy`), `cw` by `ch` (as it eases;
    /// `cells` is the size it's going to): its outline, its buttons (the next
    /// shape, and take it off the panel) and the handles on the two corners
    /// that move outward as it grows, each dragged to change its width and
    /// height at once. It snaps to whole cells; the size shows while it's dragged.
    #[allow(clippy::too_many_arguments)]
    fn edit_tools(&mut self, p: &Painter, f: &Fonts, card: Card, cx: f32, cy: f32, cw: f32, ch: f32, cells: Cells) {
        let st = self.style(card);
        let accent = theme::accent();
        let resizing = self.resize.as_ref().is_some_and(|r| r.card == card);
        // Its own buttons are asleep in edit mode, so it dims a little under the tools.
        p.rrect(cx, cy, cw, ch, st.radius(), Color(0.0, 0.0, 0.0, 0.22));
        p.stroke_rrect(
            cx + 1.0,
            cy + 1.0,
            cw - 2.0,
            ch - 2.0,
            st.radius(),
            accent.alpha(if resizing { 1.0 } else { 0.55 }),
            if resizing { 2.0 } else { 1.5 },
        );
        let dark = Color(0.08, 0.08, 0.09, 0.92);
        let (mx, my) = (cx + cw / 2.0, cy + ch / 2.0);
        if resizing {
            // How many cells it is, while it's dragged.
            let label = format!("{} \u{d7} {}", cells.0, cells.1);
            let (lw, lh) = (60.0, 28.0);
            p.rrect(mx - lw / 2.0, my - lh / 2.0, lw, lh, lh / 2.0, dark);
            p.text(&label, &f.label, mx - lw / 2.0, my - lh / 2.0, lw, lh, Align::Center, Color::white(0.95));
        } else {
            // Its buttons in a pill in the middle: shape, then remove.
            let (size, gap) = (26.0, 6.0);
            let (pw, ph) = (size * 2.0 + gap + 8.0, size + 8.0);
            p.rrect(mx - pw / 2.0, my - ph / 2.0, pw, ph, ph / 2.0, dark);
            let shapes = [0xE71A_u32, 0xE739, 0xEA3A];
            let buttons = [
                (Target::Shape(card), shapes[st.shape as usize % 3], Color::white(0.14), Color::white(0.9)),
                (Target::Remove(card), 0xE74D, Color(0.90, 0.30, 0.28, 0.85), Color::white(0.95)),
            ];
            for (i, (target, glyph, lit_bg, fg)) in buttons.into_iter().enumerate() {
                let bx = mx - pw / 2.0 + 4.0 + i as f32 * (size + gap);
                let by = my - size / 2.0;
                if self.hovered == Some(target) {
                    p.circle(bx + size / 2.0, by + size / 2.0, size / 2.0, lit_bg);
                }
                if let (Some(font), Some(c)) = (&f.icons, char::from_u32(glyph)) {
                    p.text(&c.to_string(), font, bx, by, size, size, Align::Center, fg);
                }
                self.hits.insert(0, (target, bx, by, size, size));
            }
        }
        // The corner handles: a bracket hugging each of its four corners,
        // bigger when the pointer is on one or it's being dragged.
        let rad = st.radius().min(12.0);
        for (left, top) in [(true, true), (false, true), (true, false), (false, false)] {
            let handle = Target::Corner(card, left, top);
            let held = self.resize.as_ref().is_some_and(|r| r.card == card && r.left == left && r.top == top);
            let big = held || self.hovered == Some(handle);
            let kx = if left { cx + HANDLE_IN } else { cx + cw - HANDLE_IN };
            let ky = if top { cy + HANDLE_IN } else { cy + ch - HANDLE_IN };
            bracket(p, (kx, ky), (left, top), rad, big, accent);
            let (sx, sy) = (if left { -1.0 } else { 1.0 }, if top { -1.0 } else { 1.0 });
            let (hx, hy) = (kx - sx * 6.0 - HANDLE_HIT / 2.0, ky - sy * 6.0 - HANDLE_HIT / 2.0);
            self.hits.insert(0, (handle, hx, hy, HANDLE_HIT, HANDLE_HIT));
        }
    }

    /// Edit mode's handle on the panel's own free corner (the one away from
    /// the taskbar), dragged to make the whole panel wider or narrower and
    /// shorter or taller (see `PanelResize`).
    fn panel_corner(&mut self, p: &Painter, f: &Fonts, aw: f32, ah: f32, top: bool, left: bool) {
        let handle = Target::PanelCorner;
        let big = self.panel_resize.is_some() || self.hovered == Some(handle);
        let kx = if left { HANDLE_IN + 1.0 } else { aw - HANDLE_IN - 1.0 };
        let ky = if top { HANDLE_IN + 1.0 } else { ah - HANDLE_IN - 1.0 };
        bracket(p, (kx, ky), (left, top), self.radius.clamp(4.0, 14.0), big, Color::white(0.85));
        let (sx, sy) = (if left { -1.0 } else { 1.0 }, if top { -1.0 } else { 1.0 });
        let (hx, hy) = (kx - sx * 6.0 - HANDLE_HIT / 2.0, ky - sy * 6.0 - HANDLE_HIT / 2.0);
        self.hits.insert(0, (handle, hx, hy, HANDLE_HIT, HANDLE_HIT));
        if self.panel_resize.is_some() {
            // What it's being made, while it's dragged.
            let label = format!("{} column{}", self.columns, if self.columns == 1 { "" } else { "s" });
            let (lw, lh) = (96.0, 26.0);
            let (lx, ly) = (if left { 14.0 } else { aw - 14.0 - lw }, if top { HEADER + 4.0 } else { ah - 14.0 - lh });
            p.rrect(lx, ly, lw, lh, lh / 2.0, Color(0.08, 0.08, 0.09, 0.92));
            p.text(&label, &f.label, lx, ly, lw, lh, Align::Center, Color::white(0.95));
        }
    }

    /// Draws `card` with its top-left corner at (`cx`, `cy`) at size `s`;
    /// `solid` is how opaque its backing is (1 for a card in place).
    #[allow(clippy::too_many_arguments)]
    fn draw_card(&mut self, p: &Painter, f: &Fonts, ctx: &Ctx, card: Card, cx: f32, cy: f32, s: Sz, solid: f32) {
        let r = self.style(card).radius();
        let ch = s.h;
        // Cards always sit on a dim backing, so text behind the panel can't
        // cross their own text; `solid` takes it fully opaque while dragging.
        p.rrect(cx, cy, s.w, ch, r, Color(0.10, 0.11, 0.13, if solid < 1.0 { solid } else { CARD_BACKING }));
        p.rrect(cx, cy, s.w, ch, r, Color::white(0.05));
        p.stroke_rrect(cx + 0.5, cy + 0.5, s.w - 1.0, ch - 1.0, r, Color::white(0.07), 1.0);
        // Clipped to the card, so a card too small for something it draws
        // never spills onto its neighbours.
        p.clip(cx, cy, s.w, ch);
        match card {
            Card::Notifications => self.notifications_card(p, f, ctx, cx, cy, s),
            Card::Media => self.media_card(p, f, ctx, cx, cy, s),
            Card::System => {
                // The whole card opens Task Manager.
                if self.hovered == Some(Target::System) {
                    p.rrect(cx, cy, s.w, ch, r, Color::white(0.04));
                }
                system_card(p, f, ctx, cx, cy, s);
                self.hits.push((Target::System, cx, cy, s.w, ch));
            }
            Card::Weather => weather_card(p, f, ctx, cx, cy, s),
            Card::Calendar => self.calendar_card(p, f, ctx, cx, cy, s),
            Card::Clipboard => self.clipboard_card(p, f, ctx, cx, cy, s),
            Card::Phone => self.phone_card(p, f, ctx, cx, cy, s),
            Card::Focus => self.focus_card(p, f, ctx, cx, cy, s),
            Card::Timer => self.timer_card(p, f, ctx, cx, cy, s),
            Card::Clocks => self.clocks_card(p, f, cx, cy, s),
            Card::Storage => self.storage_card(p, f, ctx, cx, cy, s),
            Card::Recycle => self.recycle_card(p, f, ctx, cx, cy, s),
            Card::Files => self.files_card(p, f, ctx, cx, cy, s),
            Card::Pkg(_) => self.pkg_card(p, f, ctx, card, cx, cy, s),
        }
        p.unclip();
    }

    fn notifications_card(&mut self, p: &Painter, f: &Fonts, ctx: &Ctx, x: f32, y: f32, s: Sz) {
        let n = ctx.notifs;
        let wd = s.w;
        // A card one row tall has no title: just the newest notification.
        let head = if s.short() { 0.0 } else { 34.0 };
        if head > 0.0 {
            p.text("Notifications", &f.label, x + 14.0, y + 6.0, 200.0, 26.0, Align::Left, Color::white(0.9));
        }
        let rows = (((s.h - head - 6.0) / NOTIF_ROW).floor() as usize).max(1);
        self.notif_shown = rows;
        let top = if s.short() { y + (s.h - NOTIF_ROW) / 2.0 } else { y + head };
        let none = n.items.is_empty();
        match n.access {
            Access::Unknown if none => {
                p.text("Loading\u{2026}", &f.body, x, top, wd, NOTIF_ROW, Align::Center, Color::white(0.5));
            }
            Access::Denied if none => {
                let msg = "Cascade isn't allowed to read notifications.";
                p.text(msg, &f.small, x + 14.0, top, wd - 28.0, 18.0, Align::Left, Color::white(0.6));
                let (bx, by, bw, bh) = (x + 14.0, top + 22.0, 170.0, 24.0);
                let a = if self.hovered == Some(Target::NotifSettings) { 0.16 } else { 0.09 };
                p.rrect(bx, by, bw, bh, 6.0, Color::white(a));
                p.text("Open privacy settings", &f.small, bx, by, bw, bh, Align::Center, Color::white(0.9));
                self.hits.push((Target::NotifSettings, bx, by, bw, bh));
            }
            _ if none => {
                p.text("No new notifications", &f.body, x, top, wd, NOTIF_ROW, Align::Center, Color::white(0.5));
            }
            _ => {
                if head > 0.0 {
                    let (cw, ch) = (70.0, 22.0);
                    let (bx, by) = (x + wd - 10.0 - cw, y + 8.0);
                    if self.hovered == Some(Target::NotifClear) {
                        p.rrect(bx, by, cw, ch, 6.0, Color::white(0.10));
                    }
                    p.text("Clear all", &f.small, bx, by, cw, ch, Align::Center, Color::white(0.75));
                    self.hits.push((Target::NotifClear, bx, by, cw, ch));
                }
                let tw = wd - 28.0 - 30.0;
                self.notif_count = n.items.len();
                let last = n.items.len().saturating_sub(rows) as f32;
                if self.notif_top.target > last {
                    self.notif_top.set(last);
                }
                let scroll = self.notif_top.value.clamp(0.0, last.max(0.0));
                let view = rows as f32 * NOTIF_ROW;
                if n.items.len() > rows && head > 0.0 {
                    // How many there are, by the title.
                    let count = format!("{}", n.items.len());
                    p.text(&count, &f.small, x + 108.0, y + 6.0, 40.0, 26.0, Align::Left, Color::white(0.45));
                }
                p.clip(x, top, wd, view);
                for (i, item) in n.items.iter().enumerate() {
                    let ry = top + (i as f32 - scroll) * NOTIF_ROW;
                    if ry + NOTIF_ROW <= top || ry >= top + view {
                        continue;
                    }
                    // Only rows that are (nearly) all showing take clicks.
                    let whole = ry >= top - 4.0 && ry + NOTIF_ROW <= top + view + 4.0;
                    let open = Target::NotifOpen(item.id);
                    let remove = Target::NotifRemove(item.id);
                    if matches!(self.hovered, Some(t) if t == open || t == remove) {
                        p.rrect(x + 6.0, ry + 1.0, wd - 12.0, NOTIF_ROW - 2.0, 8.0, Color::white(0.06));
                    } else if i > 0 {
                        p.rrect(x + 14.0, ry, wd - 28.0, 1.0, 0.0, Color::white(0.06));
                    }
                    p.text(&item.app, &f.small, x + 14.0, ry + 4.0, tw, 15.0, Align::Left, Color::white(0.5));
                    p.text(&item.title, &f.label, x + 14.0, ry + 18.0, tw, 16.0, Align::Left, Color::white(0.95));
                    p.text(&item.body, &f.small, x + 14.0, ry + 34.0, tw, 15.0, Align::Left, Color::white(0.65));
                    // Dismiss (before the row, so it wins the click).
                    let (cx, cy) = (x + wd - 26.0, ry + NOTIF_ROW / 2.0);
                    if self.hovered == Some(remove) {
                        p.circle(cx, cy, 11.0, Color::white(0.10));
                    }
                    let c = Color::white(0.7);
                    p.line(cx - 4.0, cy - 4.0, cx + 4.0, cy + 4.0, c, 1.3);
                    p.line(cx - 4.0, cy + 4.0, cx + 4.0, cy - 4.0, c, 1.3);
                    if whole {
                        self.hits.push((remove, cx - 12.0, cy - 12.0, 24.0, 24.0));
                        // The rest of the row opens it.
                        self.hits.push((open, x + 6.0, ry + 1.0, wd - 12.0, NOTIF_ROW - 2.0));
                    }
                }
                p.unclip();
                scrollbar(p, x + wd - 5.0, top + 2.0, view - 4.0, scroll, rows, n.items.len());
            }
        }
    }

    /// The clipboard history: the newest few, click one to copy it again.
    fn clipboard_card(&mut self, p: &Painter, f: &Fonts, ctx: &Ctx, x: f32, y: f32, s: Sz) {
        use clipboard::State;
        let wd = s.w;
        // One row tall: no title, just the newest items.
        let head = if s.short() { 0.0 } else { 34.0 };
        if head > 0.0 {
            p.text("Clipboard", &f.label, x + 14.0, y + 6.0, 200.0, 26.0, Align::Left, Color::white(0.9));
        }
        let rows = (((s.h - head - 6.0) / CLIP_ROW).floor() as usize).max(1);
        self.clip_shown = rows;
        let top = if s.short() { y + (s.h - rows as f32 * CLIP_ROW) / 2.0 } else { y + head };
        let note = |text: &str| p.text(text, &f.body, x, top, wd, CLIP_ROW, Align::Center, Color::white(0.5));
        match ctx.clips.state {
            State::Loading => note("Loading\u{2026}"),
            State::Off => note("Clipboard history is off in Windows"),
            State::Unavailable => note("Clipboard history isn't available"),
            State::Ready if ctx.clips.items.is_empty() => note("Nothing copied yet"),
            State::Ready => {
                if head > 0.0 {
                    let (cw, ch) = (50.0, 22.0);
                    let (bx, by) = (x + wd - 10.0 - cw, y + 8.0);
                    if self.hovered == Some(Target::ClipClear) {
                        p.rrect(bx, by, cw, ch, 6.0, Color::white(0.10));
                    }
                    p.text("Clear", &f.small, bx, by, cw, ch, Align::Center, Color::white(0.75));
                    self.hits.push((Target::ClipClear, bx, by, cw, ch));
                }
                let items = &ctx.clips.items;
                self.clip_count = items.len();
                let last = items.len().saturating_sub(rows) as f32;
                if self.clip_top.target > last {
                    self.clip_top.set(last);
                }
                let scroll = self.clip_top.value.clamp(0.0, last.max(0.0));
                let view = rows as f32 * CLIP_ROW;
                p.clip(x, top, wd, view);
                for (i, item) in items.iter().enumerate() {
                    let ry = top + (i as f32 - scroll) * CLIP_ROW;
                    if ry + CLIP_ROW <= top || ry >= top + view {
                        continue;
                    }
                    let target = Target::ClipItem(i);
                    if self.hovered == Some(target) {
                        p.rrect(x + 6.0, ry + 1.0, wd - 12.0, CLIP_ROW - 2.0, 8.0, Color::white(0.08));
                    } else if i > 0 {
                        p.rrect(x + 14.0, ry, wd - 28.0, 1.0, 0.0, Color::white(0.06));
                    }
                    let copied = self.copied.as_deref() == Some(item.id.as_str());
                    let tw = wd - 28.0 - if copied { 56.0 } else { 0.0 };
                    p.text(&item.text, &f.small, x + 14.0, ry, tw, CLIP_ROW, Align::Left, Color::white(0.9));
                    if copied {
                        p.text("Copied", &f.small, x + wd - 66.0, ry, 52.0, CLIP_ROW, Align::Right, GREEN);
                    }
                    if ry >= top - 3.0 && ry + CLIP_ROW <= top + view + 3.0 {
                        self.hits.push((target, x + 6.0, ry + 1.0, wd - 12.0, CLIP_ROW - 2.0));
                    }
                }
                p.unclip();
                scrollbar(p, x + wd - 5.0, top + 2.0, view - 4.0, scroll, rows, items.len());
            }
        }
    }

    /// Whether the Clipboard card is in the panel (it reads the history).
    pub fn shows_clipboard(&self) -> bool {
        self.cards.contains(&Card::Clipboard)
    }

    /// Item `id` was copied again: its row says so until the panel closes.
    pub fn set_copied(&mut self, id: Option<String>) {
        self.copied = id;
        self.dirty = true;
    }

    /// Your phone through Phone Link: the notifications it mirrored here
    /// (click one to open it there, × to dismiss it), and Open Phone Link.
    /// Its music shows on the Media card, marked as from the phone.
    fn phone_card(&mut self, p: &Painter, f: &Fonts, ctx: &Ctx, x: f32, y: f32, s: Sz) {
        let (wd, h) = (s.w, s.h);
        // A phone outline beside the title.
        let (px, py) = (x + wd - 26.0, y + 19.0);
        // One row tall: the phone and its way into Phone Link, no list.
        if s.short() {
            let (px, py) = (x + 24.0, y + h / 2.0);
            p.stroke_rrect(px - 6.0, py - 10.0, 12.0, 20.0, 3.0, Color::white(0.6), 1.3);
            p.line(px - 2.0, py + 6.0, px + 2.0, py + 6.0, Color::white(0.6), 1.3);
            let count = phone_items(ctx).count();
            let line = match (ctx.notifs.access == Access::Allowed, count) {
                (false, _) => "Phone Link".to_string(),
                (true, 0) => "Nothing from your phone".to_string(),
                (true, 1) => "1 notification".to_string(),
                (true, n) => format!("{n} notifications"),
            };
            p.text(&line, &f.label, x + 46.0, y + 8.0, wd - 46.0 - 160.0, 22.0, Align::Left, Color::white(0.9));
            let (bw, bh) = (140.0, 26.0);
            let (bx, by) = (x + wd - bw - 12.0, y + (h - bh) / 2.0);
            let a = if self.hovered == Some(Target::OpenPhoneLink) { 0.16 } else { 0.09 };
            p.rrect(bx, by, bw, bh, 7.0, Color::white(a));
            p.text("Open Phone Link", &f.small, bx, by, bw, bh, Align::Center, Color::white(0.9));
            self.hits.push((Target::OpenPhoneLink, bx, by, bw, bh));
            return;
        }
        p.text("Phone", &f.label, x + 14.0, y + 6.0, 200.0, 26.0, Align::Left, Color::white(0.9));
        p.stroke_rrect(px - 5.0, py - 8.0, 10.0, 16.0, 2.5, Color::white(0.6), 1.2);
        p.line(px - 1.5, py + 5.0, px + 1.5, py + 5.0, Color::white(0.6), 1.2);
        let top = y + 34.0;
        // As many of its notifications as there's room for above the button.
        let room = (((h - 34.0 - 40.0) / NOTIF_ROW).floor() as usize).max(1);
        let items: Vec<&crate::notifications::Notif> =
            ctx.notifs.items.iter().filter(|n| from_phone(&n.aumid)).take(room).collect();
        let tw = wd - 28.0 - 30.0;
        if ctx.notifs.access != Access::Allowed {
            let msg = "Phone Link's notifications show here once Cascade can read notifications.";
            p.text_wrap(msg, &f.small, x + 14.0, top, wd - 28.0, NOTIF_ROW, Color::white(0.55));
        } else if items.is_empty() {
            p.text("Nothing from your phone", &f.body, x, top, wd, NOTIF_ROW, Align::Center, Color::white(0.5));
        }
        for (i, item) in items.iter().enumerate() {
            let ry = top + i as f32 * NOTIF_ROW;
            let open = Target::NotifOpen(item.id);
            let remove = Target::NotifRemove(item.id);
            if matches!(self.hovered, Some(t) if t == open || t == remove) {
                p.rrect(x + 6.0, ry + 1.0, wd - 12.0, NOTIF_ROW - 2.0, 8.0, Color::white(0.06));
            } else if i > 0 {
                p.rrect(x + 14.0, ry, wd - 28.0, 1.0, 0.0, Color::white(0.06));
            }
            p.text(&item.title, &f.label, x + 14.0, ry + 8.0, tw, 16.0, Align::Left, Color::white(0.95));
            p.text(&item.body, &f.small, x + 14.0, ry + 26.0, tw, 15.0, Align::Left, Color::white(0.65));
            let (cx, cy) = (x + wd - 26.0, ry + NOTIF_ROW / 2.0);
            if self.hovered == Some(remove) {
                p.circle(cx, cy, 11.0, Color::white(0.10));
            }
            let c = Color::white(0.7);
            p.line(cx - 4.0, cy - 4.0, cx + 4.0, cy + 4.0, c, 1.3);
            p.line(cx - 4.0, cy + 4.0, cx + 4.0, cy - 4.0, c, 1.3);
            self.hits.push((remove, cx - 12.0, cy - 12.0, 24.0, 24.0));
            self.hits.push((open, x + 6.0, ry + 1.0, wd - 12.0, NOTIF_ROW - 2.0));
        }
        let (bw, bh) = (150.0, 26.0);
        let (bx, by) = (x + 14.0, y + h - bh - 10.0);
        let a = if self.hovered == Some(Target::OpenPhoneLink) { 0.16 } else { 0.09 };
        p.rrect(bx, by, bw, bh, 7.0, Color::white(a));
        p.text("Open Phone Link", &f.small, bx, by, bw, bh, Align::Center, Color::white(0.9));
        self.hits.push((Target::OpenPhoneLink, bx, by, bw, bh));
    }

    /// Whether the Phone card is in the panel (it reads notifications too).
    pub fn shows_phone(&self) -> bool {
        self.cards.contains(&Card::Phone)
    }

    /// What's playing, to suit its size: one row is the art with play/pause
    /// (and the title and skip buttons from two cells wide); two rows the
    /// art, title, progress and controls; taller adds a bigger picture and
    /// the visualiser under it. One cell wide stacks it all in a column.
    fn media_card(&mut self, p: &Painter, f: &Fonts, ctx: &Ctx, x: f32, y: f32, s: Sz) {
        let (wd, h) = (s.w, s.h);
        let Some(m) = ctx.media else {
            p.text("Nothing playing", &f.body, x, y, wd, h, Align::Center, Color::white(0.5));
            return;
        };
        let art_at = |p: &Painter, ax: f32, ay: f32, size: f32| match &ctx.art {
            Some(b) => p.image(b, ax, ay, size, size, 1.0),
            None => p.rrect(ax, ay, size, size, (size * 0.13).min(10.0), Color::white(0.10)),
        };
        if s.short() {
            // A single row.
            let art = h - 16.0;
            art_at(p, x + 8.0, y + 8.0, art);
            let cy = y + h / 2.0;
            if s.narrow() {
                self.media_button(p, Target::Play, x + wd - 8.0 - 18.0, cy, m.playing, 18.0);
                return;
            }
            let controls = 3.0 * 34.0 + 6.0;
            let tx = x + 8.0 + art + 12.0;
            let tw = (wd - (tx - x) - controls - 8.0).max(40.0);
            p.text(&m.title, &f.label, tx, y + 8.0, tw, 22.0, Align::Left, Color::white(0.95));
            p.text(&m.artist, &f.small, tx, y + 30.0, tw, 18.0, Align::Left, Color::white(0.6));
            let mid = x + wd - 8.0 - controls / 2.0;
            for (t, dx) in [(Target::Prev, -34.0), (Target::Play, 0.0), (Target::Next, 34.0)] {
                self.media_button(p, t, mid + dx, cy, m.playing, 15.0);
            }
            return;
        }
        if s.narrow() {
            // One cell wide: a column of art, title, (progress,) controls.
            let art = (wd - 28.0).min(h * 0.4).max(40.0);
            art_at(p, x + (wd - art) / 2.0, y + 10.0, art);
            let mut ty = y + 10.0 + art + 6.0;
            p.text(&m.title, &f.label, x + 8.0, ty, wd - 16.0, 18.0, Align::Center, Color::white(0.95));
            ty += 18.0;
            let roomy = h >= 190.0;
            if roomy {
                p.text(&m.artist, &f.small, x + 8.0, ty, wd - 16.0, 16.0, Align::Center, Color::white(0.6));
            }
            let cy = y + h - 24.0;
            if roomy {
                self.media_progress(p, f, m, x + 14.0, cy - 38.0, wd - 28.0);
            }
            let mid = x + wd / 2.0;
            for (t, dx) in [(Target::Prev, -36.0), (Target::Play, 0.0), (Target::Next, 36.0)] {
                self.media_button(p, t, mid + dx, cy, m.playing, 15.0);
            }
            return;
        }
        // Two cells wide and at least two tall: the art on the left, with
        // the visualiser under it, the rest on the right.
        let art = (h - 50.0).clamp(76.0, 130.0);
        art_at(p, x + 14.0, y + 14.0, art);
        if let Some((levels, c)) = &ctx.bars {
            let bars_h = (h - 14.0 - art - 18.0).clamp(22.0, 70.0);
            crate::ui::spectrum(p, levels, x + 14.0, y + h - 10.0, art, 12, bars_h, c.alpha(0.95));
        }
        let tx = x + 14.0 + art + 14.0;
        let tw = wd - (tx - x) - 14.0;
        let mut text_w = tw;
        if m.phone {
            // Playing on your phone (Phone Link): a phone in the corner.
            let (px, py) = (x + wd - 22.0, y + 22.0);
            p.stroke_rrect(px - 5.0, py - 8.0, 10.0, 16.0, 2.5, Color::white(0.6), 1.2);
            p.line(px - 1.5, py + 5.0, px + 1.5, py + 5.0, Color::white(0.6), 1.2);
            text_w -= 22.0;
        }
        p.text(&m.title, &f.title, tx, y + 12.0, text_w, 24.0, Align::Left, Color::white(0.95));
        p.text(&m.artist, &f.body, tx, y + 36.0, text_w, 20.0, Align::Left, Color::white(0.6));
        let cy = y + h - 22.0;
        self.media_progress(p, f, m, tx, cy - 42.0, tw);
        let mid = tx + tw / 2.0;
        for (t, dx) in [(Target::Prev, -48.0), (Target::Play, 0.0), (Target::Next, 48.0)] {
            self.media_button(p, t, mid + dx, cy, m.playing, 15.0);
        }
    }

    /// The progress bar at (x, y) `w` wide, with the time gone and the length under it.
    fn media_progress(&self, p: &Painter, f: &Fonts, m: &MediaInfo, x: f32, y: f32, w: f32) {
        let (pos, dur) = (m.position_now(), m.duration);
        p.rrect(x, y, w, 4.0, 2.0, Color::white(0.15));
        if dur > Duration::ZERO {
            let t = (pos.as_secs_f32() / dur.as_secs_f32()).clamp(0.0, 1.0);
            p.rrect(x, y, (w * t).max(4.0), 4.0, 2.0, theme::accent());
            p.text(&fmt_time(pos), &f.small, x, y + 6.0, 60.0, 14.0, Align::Left, Color::white(0.5));
            p.text(&fmt_time(dur), &f.small, x + w - 60.0, y + 6.0, 60.0, 14.0, Align::Right, Color::white(0.5));
        }
    }

    /// One of the media buttons (previous, play/pause, next), centred on (cx, cy).
    fn media_button(&mut self, p: &Painter, t: Target, cx: f32, cy: f32, playing: bool, r: f32) {
        if self.hovered == Some(t) {
            p.circle(cx, cy, r, Color::white(0.10));
        }
        let c = Color::white(0.92);
        match t {
            Target::Prev => {
                p.polygon(&[(cx + 5.0, cy - 6.0), (cx + 5.0, cy + 6.0), (cx - 4.0, cy)], c);
                p.rrect(cx - 7.0, cy - 6.0, 2.0, 12.0, 1.0, c);
            }
            Target::Next => {
                p.polygon(&[(cx - 5.0, cy - 6.0), (cx - 5.0, cy + 6.0), (cx + 4.0, cy)], c);
                p.rrect(cx + 5.0, cy - 6.0, 2.0, 12.0, 1.0, c);
            }
            _ if playing => {
                p.rrect(cx - 5.5, cy - 7.0, 4.0, 14.0, 1.2, c);
                p.rrect(cx + 1.5, cy - 7.0, 4.0, 14.0, 1.2, c);
            }
            _ => p.polygon(&[(cx - 5.0, cy - 8.0), (cx - 5.0, cy + 8.0), (cx + 7.0, cy)], c),
        }
        self.hits.push((t, cx - r, cy - r, r * 2.0, r * 2.0));
    }
}

/// One line of the System card: its label, value, history (or a fill bar) and colour.
struct SysRow<'a> {
    label: String,
    value: String,
    hist: Option<&'a VecDeque<f32>>,
    max: f32,
    color: Color,
    /// A bar filled this far instead of a graph (the battery).
    bar: Option<f32>,
}

/// System stats, to suit its size: one row is a few numbers side by side,
/// each over its graph, and a taller card has a row of each (CPU, memory, each
/// graphics card, disk, network, then the battery).
fn system_card(p: &Painter, f: &Fonts, ctx: &Ctx, x: f32, y: f32, s: Sz) {
    let (st, h) = (&ctx.sampler.stats, &ctx.sampler.hist);
    let wd = s.w;
    let gpus = &ctx.sampler.gpus;
    let net_max = h.down.iter().copied().fold(100.0 * 1024.0, f32::max);
    let empty = VecDeque::new();
    let mut rows: Vec<SysRow> = vec![SysRow {
        label: "CPU".into(),
        value: format!("{:.0}%", st.cpu),
        hist: Some(&h.cpu),
        max: 100.0,
        color: theme::accent(),
        bar: None,
    }];
    rows.push(SysRow {
        label: "Memory".into(),
        value: if s.narrow() {
            format!("{:.0}%", st.ram)
        } else {
            format!("{:.1} / {:.0} GB   {:.0}%", st.ram_used, st.ram_total, st.ram)
        },
        hist: Some(&h.ram),
        max: 100.0,
        color: Color(0.70, 0.55, 1.0, 1.0),
        bar: None,
    });
    // Each graphics card on a row of its own (see `gpu_rows`), or Windows' figure.
    if gpus.is_empty() {
        if let Some(g) = st.gpu {
            rows.push(SysRow {
                label: "GPU".into(),
                value: format!("{g:.0}%"),
                hist: Some(&h.gpu),
                max: 100.0,
                color: GREEN,
                bar: None,
            });
        }
    }
    for (i, g) in gpus.iter().enumerate() {
        let (left, right) = gpu_row(g);
        rows.push(SysRow {
            label: if s.narrow() { "GPU".into() } else { left },
            value: if s.narrow() { right.split("  ").next().unwrap_or_default().to_string() } else { right },
            hist: Some(h.gpus.get(i).unwrap_or(&empty)),
            max: 100.0,
            color: GREEN,
            bar: None,
        });
    }
    if let Some(d) = st.disk {
        rows.push(SysRow {
            label: "Disk".into(),
            value: format!("{d:.0}%"),
            hist: Some(&h.disk),
            max: 100.0,
            color: ORANGE,
            bar: None,
        });
    }
    rows.push(SysRow {
        label: "Network".into(),
        value: if s.narrow() {
            format!("\u{2193} {}", sysmon::speed(st.down))
        } else {
            format!("\u{2193} {}   \u{2191} {}", sysmon::speed(st.down), sysmon::speed(st.up))
        },
        hist: Some(&h.down),
        max: net_max,
        color: Color(0.40, 0.80, 0.90, 1.0),
        bar: None,
    });
    // Laptops: the battery, last.
    if let Some(b) = ctx.info.battery {
        let state = if b.plugged && !s.narrow() { "   plugged in" } else { "" };
        rows.push(SysRow {
            label: "Battery".into(),
            value: format!("{}%{state}", b.percent),
            hist: None,
            max: 100.0,
            color: if b.percent <= 20 && !b.plugged { ORANGE } else { GREEN },
            bar: Some(b.percent as f32 / 100.0),
        });
    }

    if s.short() {
        // A few numbers side by side: as many as fit 80 wide.
        let n = ((wd / 80.0).floor() as usize).clamp(1, rows.len());
        let col = (wd - 12.0) / n as f32;
        for (i, r) in rows.iter().take(n).enumerate() {
            let cx = x + 6.0 + i as f32 * col;
            // Just the figure that matters (the load, the speed).
            let value = r.value.split("  ").next().unwrap_or(&r.value).to_string();
            p.text(&r.label, &f.small, cx, y + 4.0, col, 15.0, Align::Center, Color::white(0.55));
            p.text(&value, &f.title, cx, y + 18.0, col, 21.0, Align::Center, Color::white(0.95));
            // Its graph (or the battery's bar) under the figure.
            let (gx, gw, gy, gh) = (cx + 7.0, col - 14.0, y + 41.0, (s.h - 41.0 - 6.0).max(4.0));
            match (r.hist, r.bar) {
                (Some(hist), _) => spark(p, hist, gx, gy, gw, gh, r.max, r.color),
                (None, Some(fill)) => {
                    p.rrect(gx, gy + gh / 2.0 - 2.0, gw, 4.0, 2.0, Color::white(0.12));
                    p.rrect(gx, gy + gh / 2.0 - 2.0, (gw * fill).max(4.0), 4.0, 2.0, r.color);
                }
                _ => {}
            }
        }
        return;
    }
    p.text("System", &f.label, x + 14.0, y + 6.0, 200.0, 26.0, Align::Left, Color::white(0.9));
    let w = wd - 28.0;
    let fit = (((s.h - 34.0 - 6.0) / 44.0).floor() as usize).max(1);
    for (i, r) in rows.iter().take(fit).enumerate() {
        let ry = y + 34.0 + i as f32 * 44.0;
        p.text(&r.label, &f.small, x + 14.0, ry, (w - 70.0).max(40.0), 16.0, Align::Left, Color::white(0.6));
        p.text(&r.value, &f.label, x + 14.0, ry, w, 16.0, Align::Right, Color::white(0.95));
        match (r.hist, r.bar) {
            (Some(hist), _) => spark(p, hist, x + 14.0, ry + 20.0, w, 20.0, r.max, r.color),
            (None, Some(fill)) => {
                p.rrect(x + 14.0, ry + 26.0, w, 6.0, 3.0, Color::white(0.12));
                p.rrect(x + 14.0, ry + 26.0, (w * fill).max(6.0), 6.0, 3.0, r.color);
            }
            _ => {}
        }
    }
}

/// A card's row: its name with memory, power and clock on the left, its load
/// and temperature on the right.
fn gpu_row(g: &crate::nvml::Gpu) -> (String, String) {
    let mut left = g.name.clone();
    if let (Some(u), Some(t)) = (g.vram_used, g.vram_total) {
        left += &format!("   {u:.1} / {t:.0} GB");
    }
    if let Some(pw) = g.power {
        left += &format!("   {pw:.0} W");
    }
    let mut right = g.load.map_or_else(|| "\u{2014}".to_string(), |l| format!("{l:.0}%"));
    if let Some(t) = g.temp {
        right += &format!("  {t:.0}\u{b0}C");
    }
    (left, right)
}

const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

/// The weather, to suit its size: the temperature with its icon in one cell,
/// the conditions and the day's high and low in more, and from three rows
/// tall the next few days as well.
fn weather_card(p: &Painter, f: &Fonts, ctx: &Ctx, x: f32, y: f32, s: Sz) {
    let (wd, h) = (s.w, s.h);
    let Some(wx) = ctx.weather else {
        p.text("Weather isn't available", &f.body, x, y, wd, h, Align::Center, Color::white(0.5));
        return;
    };
    let unit = if wx.fahrenheit { "F" } else { "C" };
    let temp = format!("{:.0}\u{b0}{unit}", wx.temp);
    let hl = format!("High {:.0}\u{b0}   Low {:.0}\u{b0}", wx.high, wx.low);
    let white = Color::white(0.95);
    if s.short() {
        crate::ui::weather_icon(p, x + 32.0, y + h / 2.0, 38.0, wx.code, wx.day, 1.0);
        if s.narrow() {
            p.text(&temp, &f.title, x + 58.0, y, wd - 62.0, h, Align::Left, white);
        } else {
            p.text(&temp, &f.big, x + 62.0, y + 4.0, 110.0, h - 8.0, Align::Left, white);
            let tx = x + 170.0;
            let tw = (wd - 170.0 - 12.0).max(40.0);
            p.text(wx.describe(), &f.body, tx, y + 9.0, tw, 20.0, Align::Left, Color::white(0.7));
            p.text(&hl, &f.small, tx, y + 31.0, tw, 18.0, Align::Left, Color::white(0.55));
        }
        return;
    }
    // The current weather, at the top.
    let base = if s.narrow() {
        crate::ui::weather_icon(p, x + wd / 2.0, y + 32.0, 40.0, wx.code, wx.day, 1.0);
        p.text(&temp, &f.title, x + 6.0, y + 52.0, wd - 12.0, 30.0, Align::Center, white);
        p.text(wx.describe(), &f.small, x + 6.0, y + 82.0, wd - 12.0, 16.0, Align::Center, Color::white(0.7));
        let mut bottom = y + 100.0;
        if h >= 170.0 {
            let short_hl = format!("{:.0}\u{b0} / {:.0}\u{b0}", wx.high, wx.low);
            p.text(&short_hl, &f.small, x + 6.0, y + 100.0, wd - 12.0, 16.0, Align::Center, Color::white(0.55));
            bottom = y + 122.0;
        }
        bottom - y
    } else {
        let oy = y + ((h.min(130.0) - 112.0) / 2.0).max(0.0);
        crate::ui::weather_icon(p, x + 44.0, oy + 50.0, 56.0, wx.code, wx.day, 1.0);
        p.text(&temp, &f.big, x + 90.0, oy + 12.0, 130.0, 48.0, Align::Left, white);
        p.text(wx.describe(), &f.body, x + 90.0, oy + 60.0, 220.0, 20.0, Align::Left, Color::white(0.7));
        p.text(&hl, &f.small, x + 90.0, oy + 82.0, 220.0, 18.0, Align::Left, Color::white(0.55));
        p.text(&wx.place, &f.small, x + 14.0, oy + 8.0, wd - 28.0, 16.0, Align::Right, Color::white(0.55));
        (oy - y) + 112.0 + 6.0
    };
    // The days after today: a strip of columns when there's one row of room
    // under the current weather, a list when there's more.
    let days: Vec<&crate::weather::Day> = wx.days.iter().skip(1).collect();
    let room = h - base;
    if days.is_empty() || room < 56.0 {
        return;
    }
    let fy = y + base;
    p.rrect(x + 14.0, fy - 3.0, wd - 28.0, 1.0, 0.0, Color::white(0.08));
    if !s.narrow() && room < 84.0 {
        let n = days.len().min(((wd - 28.0) / 62.0).floor() as usize).max(1);
        let col = (wd - 28.0) / n as f32;
        for (i, d) in days.iter().take(n).enumerate() {
            let cx = x + 14.0 + col * (i as f32 + 0.5);
            p.text(
                WEEKDAYS[d.weekday as usize % 7],
                &f.small,
                cx - col / 2.0,
                fy + 2.0,
                col,
                16.0,
                Align::Center,
                Color::white(0.6),
            );
            crate::ui::weather_icon(p, cx, fy + 31.0, 22.0, d.code, true, 1.0);
            let line = format!("{:.0}\u{b0} {:.0}\u{b0}", d.high, d.low);
            p.text(&line, &f.small, cx - col / 2.0, fy + 44.0, col, 16.0, Align::Center, Color::white(0.85));
        }
        return;
    }
    let rows = (((room - 4.0) / 26.0).floor() as usize).min(days.len());
    for (i, d) in days.iter().take(rows).enumerate() {
        let ry = fy + 2.0 + i as f32 * 26.0;
        p.text(WEEKDAYS[d.weekday as usize % 7], &f.small, x + 14.0, ry, 50.0, 24.0, Align::Left, Color::white(0.6));
        crate::ui::weather_icon(p, x + 14.0 + (wd - 28.0) * 0.4, ry + 12.0, 20.0, d.code, true, 1.0);
        let line = if s.narrow() {
            format!("{:.0}\u{b0} {:.0}\u{b0}", d.high, d.low)
        } else {
            format!("{:.0}\u{b0}  /  {:.0}\u{b0}", d.high, d.low)
        };
        p.text(&line, &f.small, x + 14.0, ry, wd - 28.0, 24.0, Align::Right, Color::white(0.85));
    }
}

/// The (year, month) `offset` months from the one `now` is in.
fn month_from(now: &windows::Win32::Foundation::SYSTEMTIME, offset: i32) -> (i32, u32) {
    let n = now.wYear as i32 * 12 + now.wMonth.clamp(1, 12) as i32 - 1 + offset;
    (n.div_euclid(12), (n.rem_euclid(12) + 1) as u32)
}

/// The days (since 1970) `e` takes up.
fn event_days(e: &Event) -> std::ops::RangeInclusive<i64> {
    let last = if e.end > e.start { (e.end - 1).div_euclid(DAY) } else { e.start.div_euclid(DAY) };
    e.start.div_euclid(DAY)..=last
}

/// What's on `day`, in order.
fn events_on(events: &[Event], day: i64) -> Vec<&Event> {
    let mut on: Vec<&Event> = events.iter().filter(|e| event_days(e).contains(&day)).collect();
    on.sort_by_key(|e| (!e.all_day, e.start));
    on
}

impl Widgets {
    /// The day the calendar card lists events for: the one picked, else today.
    fn cal_selected(&self) -> i64 {
        self.cal_day.unwrap_or_else(|| crate::calendar::now().div_euclid(DAY))
    }

    /// Rows of events under the calendar card's month: the picked day's
    /// (a "nothing on" row if it has none), or today's while it has some.
    fn cal_rows(&self, ctx: &Ctx) -> usize {
        let n = events_on(ctx.events, self.cal_selected()).len().min(CAL_EVENTS);
        if self.cal_day.is_some() {
            n.max(1)
        } else {
            n
        }
    }

    /// The calendar, to suit its size: one cell wide is today's date; a
    /// card two or more cells wide shows the week (the days to pick from, and
    /// that day's events if there's room) until it's four rows tall, when it
    /// opens out to the whole month (month arrows, a dot on days with events)
    /// with the events under it.
    fn calendar_card(&mut self, p: &Painter, f: &Fonts, ctx: &Ctx, x: f32, y: f32, s: Sz) {
        if s.narrow() {
            return self.calendar_tile(p, f, ctx, x, y, s);
        }
        if s.ch < 4 {
            return self.calendar_week(p, f, ctx, x, y, s);
        }
        let wd = s.w;
        // The month comes in one item after another as `cal_in` goes from 0
        // to 1 (see `ui::stagger`), the picked day's events as `cal_ev` does.
        let stag = |delay: f32| crate::ui::stagger(self.cal_in.value, delay);
        let (ease, pop) = (crate::ui::ease_out, crate::ui::pop_out);
        let now = unsafe { GetLocalTime() };
        let (year, month) = month_from(&now, self.cal_month);
        let title = format!("{} {}", MONTHS[(month - 1) as usize], year);
        let tw = 200.0;
        let head = ease(stag(0.0));
        if self.hovered == Some(Target::CalToday) && self.cal_month != 0 {
            p.rrect(x + 8.0, y + 6.0, tw - 40.0, 26.0, 6.0, Color::white(0.08));
        }
        let slide = self.cal_dir * (1.0 - head) * 14.0;
        p.text(&title, &f.label, x + 14.0 + slide, y + 6.0, tw, 26.0, Align::Left, Color::white(0.9 * head));
        self.hits.push((Target::CalToday, x + 8.0, y + 6.0, tw - 40.0, 26.0));
        if self.cal_month != 0 {
            let back = "Today";
            let (bx, bw) = (x + wd - 14.0 - 56.0 - 64.0, 56.0);
            let a = if self.hovered == Some(Target::CalToday) { 0.16 } else { 0.09 };
            p.rrect(bx, y + 8.0, bw, 22.0, 6.0, Color::white(a * head));
            p.text(back, &f.small, bx, y + 8.0, bw, 22.0, Align::Center, Color::white(0.85 * head));
            self.hits.push((Target::CalToday, bx, y + 8.0, bw, 22.0));
        }
        // Month arrows.
        for (d, cx) in [(-1, x + wd - 52.0), (1, x + wd - 24.0)] {
            let t = Target::CalMonth(d);
            let cy = y + 19.0;
            if self.hovered == Some(t) {
                p.circle(cx, cy, 12.0, Color::white(0.10));
            }
            let sx = d as f32 * 3.0;
            let c = Color::white(0.8);
            p.line(cx - sx, cy - 5.0, cx + sx, cy, c, 1.5);
            p.line(cx + sx, cy, cx - sx, cy + 5.0, c, 1.5);
            self.hits.push((t, cx - 13.0, cy - 13.0, 26.0, 26.0));
        }

        // Weeks start on Monday.
        let first_day = ics::days_from_civil(year, month, 1);
        let first = ics::weekday(first_day) as i32;
        let today = crate::calendar::now().div_euclid(DAY);
        let picked = self.cal_day;
        let busy: Vec<i64> = ctx.events.iter().flat_map(event_days).collect();
        let (cell, top) = ((wd - 28.0) / 7.0, y + 36.0);
        for (i, d) in ["M", "T", "W", "T", "F", "S", "S"].iter().enumerate() {
            let a = ease(stag(0.05 + i as f32 * 0.03));
            let c = Color::white(0.45 * a);
            p.text(d, &f.small, x + 14.0 + i as f32 * cell, top - (1.0 - a) * 4.0, cell, 20.0, Align::Center, c);
        }
        for day in 1..=days_in_month(year as u16, month as u16) {
            let slot = first + day as i32 - 1;
            let (col, row) = ((slot % 7) as f32, (slot / 7) as f32);
            // Each day rises into place (from the side the month came from) a moment after the one before it.
            let rise = ease(stag(0.12 + slot as f32 * 0.016));
            let (cx, cy) = (
                x + 14.0 + col * cell + cell / 2.0 + self.cal_dir * (1.0 - rise) * 10.0,
                top + 30.0 + row * 31.0 + (1.0 - rise) * 6.0,
            );
            let date = first_day + day as i64 - 1;
            let t = Target::CalDay(date);
            let ev_stag = |delay: f32| crate::ui::stagger(self.cal_ev.value, delay);
            let is_today = date == today;
            if is_today {
                // Today's circle pops in after the days, with a little overshoot.
                let grow = pop(stag(0.5 + slot as f32 * 0.008));
                p.circle(cx, cy, 13.0 * grow, theme::accent().alpha(rise));
            } else if picked == Some(date) {
                // A picked day's circle grows as its events come in.
                let grow = pop(ev_stag(0.0).min(stag(0.5)));
                p.circle(cx, cy, 13.0 * grow, Color::white(0.14));
            } else if self.hovered == Some(t) {
                p.circle(cx, cy, 13.0, Color::white(0.08));
            }
            if is_today && picked.is_some_and(|d| d != today) {
                // Today stays marked while another day is picked.
                p.stroke_circle(cx, cy, 13.0, Color::white(0.5 * rise), 1.0);
            }
            let weekend = col >= 5.0;
            let c = match (is_today, weekend) {
                (true, _) => Color::white(1.0),
                (false, true) => Color::white(0.55),
                _ => Color::white(0.85),
            };
            let c = Color(c.0, c.1, c.2, c.3 * rise);
            p.text(&day.to_string(), &f.body, cx - cell / 2.0, cy - 12.0, cell, 24.0, Align::Center, c);
            if busy.contains(&date) {
                let dot = if is_today { Color::white(1.0) } else { theme::accent() };
                p.circle(cx, cy + 9.0, 1.7 * pop(stag(0.7 + slot as f32 * 0.01)), dot);
            }
            self.hits.push((t, cx - cell / 2.0 - self.cal_dir * (1.0 - rise) * 10.0, cy - 14.0, cell, 28.0));
        }

        // The picked day's events (or today's) under the month, as many as fit.
        let ly = y + 256.0;
        let fit = (((s.h - 256.0 - 6.0) / CAL_ROW).floor() as isize).max(0) as usize;
        self.cal_events(p, f, ctx, x, ly, wd, fit, false);
    }

    /// The picked day's events (or today's) from (x, `ly`): the divider draws
    /// across, then each one slides in. Nothing when there's no room for a
    /// row (`fit`), or when it's today with nothing on.
    #[allow(clippy::too_many_arguments)]
    fn cal_events(&mut self, p: &Painter, f: &Fonts, ctx: &Ctx, x: f32, ly: f32, wd: f32, fit: usize, tight: bool) {
        let ev_stag = |delay: f32| crate::ui::stagger(self.cal_ev.value, delay);
        let ease = crate::ui::ease_out;
        let sel = self.cal_selected();
        let on = events_on(ctx.events, sel);
        if fit == 0 || (on.is_empty() && self.cal_day.is_none()) {
            return;
        }
        let today = crate::calendar::now().div_euclid(DAY);
        p.rrect(x + 14.0, ly - 4.0, (wd - 28.0) * ease(ev_stag(0.0)), 1.0, 0.0, Color::white(0.08));
        if on.is_empty() {
            let a = ease(ev_stag(0.15));
            let label = if sel == today { "Nothing on today".to_string() } else { "Nothing on".to_string() };
            p.text(
                &label,
                &f.small,
                x + 14.0 - (1.0 - a) * 12.0,
                ly + 2.0,
                wd - 28.0,
                CAL_ROW,
                Align::Left,
                Color::white(0.5 * a),
            );
            return;
        }
        // One cell wide there's less room for the time.
        let when_w = if tight { 50.0 } else { 76.0 };
        let now_t = crate::calendar::now();
        let shown = on.len().min(fit);
        for (i, e) in on.iter().take(shown).enumerate() {
            let a = ease(ev_stag(0.15 + i as f32 * 0.12));
            let ry = ly + 2.0 + i as f32 * CAL_ROW;
            let live = e.start <= now_t && e.end > now_t;
            let when = if e.all_day {
                "All day".to_string()
            } else if e.start.div_euclid(DAY) < sel {
                "Continues".to_string()
            } else {
                crate::ui::time_at(e.start)
            };
            let c = if live { theme::accent() } else { Color::white(0.6) };
            let off = (1.0 - a) * 12.0;
            p.text(&when, &f.small, x + 14.0 - off, ry, when_w, CAL_ROW, Align::Left, c.alpha(a));
            let what = if e.location.is_empty() || tight {
                e.title.clone()
            } else {
                format!("{} \u{b7} {}", e.title, e.location)
            };
            let wx = x + 14.0 + when_w + 2.0;
            p.text(&what, &f.small, wx - off, ry, wd - (wx - x) - 14.0, CAL_ROW, Align::Left, Color::white(0.92 * a));
        }
        // Events that didn't fit.
        if on.len() > shown && shown > 0 {
            let more = format!("+{}", on.len() - shown);
            let ry = ly + 2.0 + (shown - 1) as f32 * CAL_ROW;
            p.text(&more, &f.small, x + wd - 14.0 - 30.0, ry, 30.0, CAL_ROW, Align::Right, Color::white(0.45));
        }
    }

    /// The week the picked day (or today) is in as a strip of days, then that
    /// day's events as far as there's room. Used from two cells wide and one
    /// row tall; click a day to see what's on.
    fn calendar_week(&mut self, p: &Painter, f: &Fonts, ctx: &Ctx, x: f32, y: f32, s: Sz) {
        let (wd, h) = (s.w, s.h);
        let stag = |delay: f32| crate::ui::stagger(self.cal_in.value, delay);
        let (ease, pop) = (crate::ui::ease_out, crate::ui::pop_out);
        let sel = self.cal_selected();
        let today = crate::calendar::now().div_euclid(DAY);
        let start = sel - ics::weekday(sel) as i64;
        let (year, month, _) = ics::civil_from_days(sel);
        let strip = 54.0;
        let top = if s.short() {
            y + (h - strip) / 2.0
        } else {
            let title = format!("{} {}", MONTHS[(month - 1) as usize], year);
            p.text(&title, &f.label, x + 14.0, y + 6.0, 200.0, 26.0, Align::Left, Color::white(0.9));
            // Back to today, when another day is picked.
            if self.cal_day.is_some_and(|d| d != today) {
                let (bx, bw) = (x + wd - 14.0 - 56.0, 56.0);
                let a = if self.hovered == Some(Target::CalToday) { 0.16 } else { 0.09 };
                p.rrect(bx, y + 8.0, bw, 22.0, 6.0, Color::white(a));
                p.text("Today", &f.small, bx, y + 8.0, bw, 22.0, Align::Center, Color::white(0.85));
                self.hits.push((Target::CalToday, bx, y + 8.0, bw, 22.0));
            }
            y + 34.0
        };
        let busy: Vec<i64> = ctx.events.iter().flat_map(event_days).collect();
        let cell = (wd - 28.0) / 7.0;
        let ev_stag = |delay: f32| crate::ui::stagger(self.cal_ev.value, delay);
        for i in 0..7i64 {
            let date = start + i;
            let t = Target::CalDay(date);
            let a = ease(stag(0.05 + i as f32 * 0.04));
            let cx = x + 14.0 + cell * (i as f32 + 0.5);
            let cy = top + 34.0;
            let letter = ["M", "T", "W", "T", "F", "S", "S"][i as usize];
            p.text(letter, &f.small, cx - cell / 2.0, top, cell, 16.0, Align::Center, Color::white(0.45 * a));
            let is_today = date == today;
            if is_today {
                p.circle(cx, cy, 14.0 * pop(stag(0.3 + i as f32 * 0.03)), theme::accent().alpha(a));
            } else if self.cal_day == Some(date) {
                p.circle(cx, cy, 14.0 * pop(ev_stag(0.0).min(stag(0.3))), Color::white(0.14));
            } else if self.hovered == Some(t) {
                p.circle(cx, cy, 14.0, Color::white(0.08));
            }
            if is_today && self.cal_day.is_some_and(|d| d != today) {
                p.stroke_circle(cx, cy, 14.0, Color::white(0.5 * a), 1.0);
            }
            let c = match (is_today, i >= 5) {
                (true, _) => Color::white(1.0),
                (false, true) => Color::white(0.55),
                _ => Color::white(0.85),
            };
            let c = Color(c.0, c.1, c.2, c.3 * a);
            let day = ics::civil_from_days(date).2;
            p.text(&day.to_string(), &f.body, cx - cell / 2.0, cy - 12.0, cell, 24.0, Align::Center, c);
            if busy.contains(&date) {
                let dot = if is_today { Color::white(1.0) } else { theme::accent() };
                p.circle(cx, cy + 10.0, 1.7, dot);
            }
            self.hits.push((t, cx - cell / 2.0, top, cell, strip));
        }
        if !s.short() {
            let ly = top + strip + 8.0;
            let fit = (((y + h - ly - 4.0) / CAL_ROW).floor() as isize).max(0) as usize;
            self.cal_events(p, f, ctx, x, ly, wd, fit, false);
        }
    }

    /// One cell wide: the day (the picked one, or today) as a date, with
    /// what's on it below if there's more than a row of room.
    fn calendar_tile(&mut self, p: &Painter, f: &Fonts, ctx: &Ctx, x: f32, y: f32, s: Sz) {
        let (wd, h) = (s.w, s.h);
        let sel = self.cal_selected();
        let (_, month, day) = ics::civil_from_days(sel);
        let ease = crate::ui::ease_out;
        let a = ease(crate::ui::stagger(self.cal_in.value, 0.0));
        p.text(&day.to_string(), &f.big, x + 10.0, y + 5.0, 64.0, 50.0, Align::Center, Color::white(0.95 * a));
        let weekday = WEEKDAYS[ics::weekday(sel) as usize % 7];
        p.text(weekday, &f.label, x + 76.0, y + 10.0, wd - 84.0, 20.0, Align::Left, Color::white(0.9 * a));
        p.text(
            &MONTHS[(month - 1) as usize][..3],
            &f.small,
            x + 76.0,
            y + 30.0,
            wd - 84.0,
            18.0,
            Align::Left,
            Color::white(0.55 * a),
        );
        if !s.short() {
            let ly = y + 68.0;
            let fit = (((y + h - ly - 4.0) / CAL_ROW).floor() as isize).max(0) as usize;
            self.cal_events(p, f, ctx, x, ly, wd, fit, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_card_list() {
        assert!(parse_cards("media, system,Weather,bogus,media") == [Card::Media, Card::System, Card::Weather]);
        assert!(parse_cards("").is_empty());
        assert!(parse_cards("calendar,notifications") == [Card::Calendar, Card::Notifications]);
    }

    #[test]
    fn styles_keep_their_sizes() {
        let styles = parse_styles("media:2x1:1,weather:auto:2,calendar:3x9:0");
        let media = styles.iter().find(|s| s.0 == Card::Media).unwrap().1;
        assert_eq!((media.size, media.shape), (Some((2, 1)), 1));
        let weather = styles.iter().find(|s| s.0 == Card::Weather).unwrap().1;
        assert_eq!((weather.size, weather.shape), (None, 2));
        // Cards can't be wider than the panel allows (four cells), nor taller than their limit.
        let calendar = styles.iter().find(|s| s.0 == Card::Calendar).unwrap().1;
        assert_eq!(calendar.size, Some((3, 8)));
        // The older scale setting has no size: the card is as big as its content.
        let old = parse_styles("media:1.15:1");
        assert_eq!(old[0].1, Style { size: None, shape: 1 });
        // What's saved reads back the same.
        let w = Widgets::text_of(&styles);
        assert_eq!(
            parse_styles(&w),
            styles.iter().filter(|(_, s)| *s != Style::default()).cloned().collect::<Vec<_>>()
        );
    }

    #[test]
    fn settings_resizes_a_card_and_keeps_the_rest() {
        assert_eq!(board_resized("system", "", (2, 3)), "system:2x3:0");
        // Its corners stay, and so do other cards (a package's that is off too).
        assert_eq!(
            board_resized("media", "media:2x2:1,off.card:3x2:2,system:auto:2", (4, 1)),
            "off.card:3x2:2,system:auto:2,media:4x1:1"
        );
        assert_eq!(board_cells("media", "media:4x1:1"), (4, 1));
        assert_eq!(board_limits("clipboard").min, (2, 1));
    }

    #[test]
    fn a_corner_resizes_both_ways_at_once() {
        // The top-right corner dragged up and right by about a cell each way.
        assert_eq!(corner_cells((2, 2), false, true, CELL_W + 5.0, -(CELL_H + 3.0)), (3, 3));
        // The top-left corner dragged right and down: smaller both ways.
        assert_eq!(corner_cells((2, 3), true, true, CELL_W, CELL_H), (1, 2));
        // A wobble short of half a cell changes nothing.
        assert_eq!(corner_cells((2, 2), true, false, -40.0, 20.0), (2, 2));
        // The bottom-right corner, for a panel that grows downward.
        assert_eq!(corner_cells((1, 1), false, false, 2.0 * (CELL_W + GAP), CELL_H + GAP), (3, 2));
    }

    #[test]
    fn every_card_can_be_added() {
        for card in ALL_CARDS {
            assert_eq!(parse_cards(card_name(card)), vec![card]);
            assert!(!card_info(card).0.is_empty());
        }
        assert_eq!(ALL_CARDS.len(), parse_cards(&ALL_CARDS.map(card_name).join(",")).len());
    }

    #[test]
    fn months_step_across_years() {
        let now = windows::Win32::Foundation::SYSTEMTIME { wYear: 2026, wMonth: 1, wDay: 15, ..Default::default() };
        assert_eq!(month_from(&now, 0), (2026, 1));
        assert_eq!(month_from(&now, -1), (2025, 12));
        assert_eq!(month_from(&now, 12), (2027, 1));
        assert_eq!(month_from(&now, -13), (2024, 12));
    }

    #[test]
    fn month_lengths() {
        assert_eq!(days_in_month(2024, 2), 29);
        assert_eq!(days_in_month(2026, 2), 28);
        assert_eq!(days_in_month(2026, 10), 31);
    }
}
