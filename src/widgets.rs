//! The widgets panel: cards for Windows' notifications, what's playing,
//! system stats with graphs, the weather and a calendar, timers, world
//! clocks, storage, the Recycle Bin, recent files and notes (see `more`), in
//! the order set in Settings. It opens above the taskbar's right side and
//! closes when you click away.

mod more;

pub use more::CLOCKS_MAX;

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
use crate::notes::Todo;
use crate::notifications::{Access, Snapshot};
use crate::panelinfo::Info;
use crate::pomodoro::{Pomodoro, QuickTimer};
use crate::spring::Spring;
use crate::sysmon::{self, Readings, HISTORY};
use crate::theme;
use crate::weather::Weather;

const CARD_W: f32 = 330.0;
const PAD: f32 = 12.0;
const GAP: f32 = 10.0;
const HEADER: f32 = 40.0;
const GREEN: Color = Color(0.40, 0.85, 0.50, 1.0);
const ORANGE: Color = Color(1.0, 0.65, 0.30, 1.0);
const NOTIF_ROW: f32 = 52.0;
/// Notifications listed at once (the newest).
const NOTIF_MAX: usize = 5;
/// Clipboard items listed at once (the newest), and a row's height.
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
    Notes,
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
        Card::Notes => "notes",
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

/// A card's corner being dragged to make it bigger or smaller (edit mode).
struct Resize {
    card: Card,
    /// Where the pointer went down (window px), and the card's size then
    /// (layout units): its scale and its width and height at that scale.
    from: (i32, i32),
    scale: f32,
    size: (f32, f32),
}

/// The smallest and biggest a card can be drawn (see `Style`).
const SCALE_MIN: f32 = 0.7;
const SCALE_MAX: f32 = 1.3;
/// The resize handle on a card's corner: how far its centre is in from the
/// corner, and how big the grab area is.
const HANDLE_IN: f32 = 4.0;
const HANDLE_HIT: f32 = 30.0;

/// How many of the phone's notifications the Phone card lists.
const PHONE_MAX: usize = 3;

/// Whether a notification came from your phone, through Phone Link.
pub fn from_phone(aumid: &str) -> bool {
    crate::media::is_phone(aumid)
}

/// A card's look, set in edit mode: how big it's drawn and its corners
/// (0 rounded, 1 square, 2 round).
#[derive(Clone, Copy, PartialEq, Debug)]
struct Style {
    scale: f32,
    shape: u8,
}

impl Default for Style {
    fn default() -> Self {
        Style { scale: 1.0, shape: 0 }
    }
}

impl Style {
    fn radius(self) -> f32 {
        [10.0, 3.0, 20.0][self.shape as usize % 3]
    }
}

/// "media:1.15:1,system:0.9:0" -> each card's look.
fn parse_styles(list: &str) -> Vec<(Card, Style)> {
    list.split(',')
        .filter_map(|part| {
            let mut p = part.trim().split(':');
            let card = parse_cards(p.next()?).into_iter().next()?;
            let scale = p.next().and_then(|v| v.parse::<f32>().ok()).unwrap_or(1.0).clamp(SCALE_MIN, SCALE_MAX);
            let shape = p.next().and_then(|v| v.parse::<u8>().ok()).unwrap_or(0) % 3;
            Some((card, Style { scale, shape }))
        })
        .collect()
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
            "notes" | "todos" | "todo" => Card::Notes,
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
    /// Edit mode's button on a card (the next shape), and the corner that's
    /// dragged to resize it.
    Shape(Card),
    Handle(Card),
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
    /// The Notes card: its tabs (0 to-dos, 1 note), a to-do (by its place in
    /// the list) and its ×, Clear done, the new to-do box and the note.
    NotesTab(u8),
    TodoToggle(usize),
    TodoRemove(usize),
    TodoClearDone,
    TodoInput,
    NoteArea,
}

pub enum Action {
    /// A card's size or shape changed in edit mode: the `widgets_style` setting.
    Style(String),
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
    /// Where each card is drawn, easing to its place in the layout as cards
    /// are moved about in edit mode: (card, x, y).
    slots: Vec<(Card, Spring, Spring)>,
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
    /// The World clocks card's places (from `world_clocks`).
    clocks: Vec<crate::worldclock::Clock>,
    /// The tab picked on the Recent files and Notes cards.
    files_tab: u8,
    notes_tab: u8,
    /// The Notes card's to-dos and note, what's being typed and where,
    /// and the to-do being written.
    todos: Vec<Todo>,
    note: String,
    typing: Option<more::Typing>,
    draft: String,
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
        Card::Notes => more::NOTES_H,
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
            slots: Vec::new(),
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
            clocks: Vec::new(),
            files_tab: 0,
            notes_tab: 0,
            todos: Vec::new(),
            note: String::new(),
            typing: None,
            draft: String::new(),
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
        anchor: crate::edges::Anchor,
        max_h: i32,
        k: f32,
    ) {
        self.cards = parse_cards(cards);
        self.styles = parse_styles(styles);
        self.clocks = if self.cards.contains(&Card::Clocks) {
            crate::worldclock::clocks(clocks, CLOCKS_MAX)
        } else {
            Vec::new()
        };
        self.notif_top.snap(0.0);
        self.clip_top.snap(0.0);
        // Notifications go wherever they were put (first, if never moved).
        if !notifications {
            self.cards.retain(|&c| c != Card::Notifications);
        } else if !self.cards.contains(&Card::Notifications) {
            self.cards.insert(0, Card::Notifications);
        }
        self.columns = columns.clamp(1, 2) as usize;
        self.max_h = max_h as f32 / k;
        self.anchor = anchor;
        self.k = k;
        self.open = true;
        self.hovered = None;
        self.copied = None;
        self.drag = None;
        self.resize = None;
        self.slots.clear();
        if !self.visible {
            self.editing = false;
            self.bin_armed = None;
            self.load_notes();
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
        if self.typing.is_some() {
            self.stop_typing();
        }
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
        self.styles
            .iter()
            .filter(|(_, s)| *s != Style::default())
            .map(|(c, s)| format!("{}:{}:{}", card_name(*c), s.scale, s.shape))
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

    /// The card being resized takes the size the pointer (at window px `x`,
    /// `y`) has dragged its corner to. The panel hangs from its bottom right,
    /// so a card grows up and to the left: the corner dragged is its top left,
    /// and the pointer moving up and left makes it bigger.
    fn resize_to(&mut self, x: i32, y: i32) {
        let Some(r) = &self.resize else { return };
        let (dx, dy) = ((x - r.from.0) as f32 / self.k, (y - r.from.1) as f32 / self.k);
        let grown = ((-dx / r.size.0) + (-dy / r.size.1)) / 2.0;
        // Steps of 5%, so it settles on tidy sizes.
        let scale = ((r.scale * (1.0 + grown)).clamp(SCALE_MIN, SCALE_MAX) * 20.0).round() / 20.0;
        let card = r.card;
        if (scale - self.style(card).scale).abs() > 1e-3 {
            let _ = self.restyle(card, |s| s.scale = scale);
        }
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

    /// The button went down. True when it picked up a card (it might turn
    /// into a drag), so the mouse should be captured. A card is picked up
    /// anywhere that isn't a button (anywhere at all in edit mode but its
    /// own buttons).
    pub fn on_down(&mut self, x: i32, y: i32) -> bool {
        self.drag = None;
        self.resize = None;
        // A card's corner in edit mode: dragged to resize it.
        if let Some(Target::Handle(card)) = self.hit(x, y) {
            if let Some(&(_, _, _, w, h)) = self.rects.iter().find(|r| r.0 == card) {
                self.resize = Some(Resize { card, from: (x, y), scale: self.style(card).scale, size: (w, h) });
                return true;
            }
        }
        let free = match self.hit(x, y) {
            None | Some(Target::System) => true,
            Some(Target::Edit | Target::Shape(_) | Target::Handle(_)) => false,
            Some(_) => self.editing,
        };
        if !free {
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

    /// The button came up. If a card was being carried, it's put down: the
    /// panel's new order for the `widgets_panel` setting. Otherwise it was
    /// only a click.
    pub fn on_up(&mut self) -> Option<String> {
        let d = self.drag.take()?;
        self.dirty = true;
        d.live.then(|| self.cards.iter().map(|&c| card_name(c)).collect::<Vec<_>>().join(","))
    }

    /// Whether a card is being carried.
    pub fn carrying(&self) -> bool {
        self.drag.as_ref().is_some_and(|d| d.live) || self.resize.is_some()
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
                self.editing = !self.editing;
                self.hovered = None;
                self.dirty = true;
                return None;
            }
            Target::Shape(c) => return self.restyle(c, |s| s.shape = (s.shape + 1) % 3),
            _ if self.editing => return None,
            _ => {}
        }
        // The newer cards' own clicks (see `more`).
        let t = self.hit(x, y);
        if let Some(done) = t.and_then(|t| self.click_more(t)) {
            return done;
        }
        if t.is_none() && self.typing.is_some() {
            self.stop_typing();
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
                || self.slots.iter().any(|s| !s.1.settled() || !s.2.settled()))
    }

    pub fn step(&mut self, dt: f32) -> bool {
        let calendar = self.cal_in.step(dt) | self.cal_ev.step(dt);
        let lists = self.notif_top.step(dt) | self.clip_top.step(dt);
        let moving = self.slots.iter_mut().fold(false, |m, s| s.1.step(dt) | s.2.step(dt) | m);
        self.reveal.step(dt) | calendar | lists | moving
    }

    /// The mouse wheel at (x, y) (window pixels): scrolls the Notifications
    /// or Clipboard card under it, a row per notch.
    pub fn on_wheel(&mut self, x: i32, y: i32, delta: i16) {
        let (lx, ly) = (x as f32 / self.k, y as f32 / self.k);
        let Some(card) = self
            .rects
            .iter()
            .find(|(_, cx, cy, cw, ch)| lx >= *cx && lx < cx + cw && ly >= *cy && ly < cy + ch)
            .map(|r| r.0)
        else {
            return;
        };
        let rows = -(delta as f32) / 120.0;
        let (top, count, shown) = match card {
            Card::Notifications => (&mut self.notif_top, self.notif_count, NOTIF_MAX),
            Card::Clipboard => (&mut self.clip_top, self.clip_count, CLIP_MAX),
            _ => return,
        };
        let last = count.saturating_sub(shown) as f32;
        let to = (top.target.round() + rows.signum() * rows.abs().max(1.0).round()).clamp(0.0, last);
        if to != top.target {
            top.set(to);
            self.hovered = None;
            self.dirty = true;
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

    fn layout_in(&self, ctx: &Ctx, cols: usize) -> Layout {
        let mut col_y = vec![HEADER; cols];
        let mut col_w = vec![0.0f32; cols];
        let mut placed = Vec::new();
        for &card in &self.cards {
            // The shorter column takes the next card, drawn at its own size.
            let c = (0..cols).min_by(|&a, &b| col_y[a].total_cmp(&col_y[b])).unwrap_or(0);
            let rows = if card == Card::Calendar { self.cal_rows(ctx) } else { 0 };
            let s = self.style(card).scale;
            let (cw, h) = (CARD_W * s, card_height(card, ctx, rows, self.clocks.len()) * s);
            placed.push((card, c, col_y[c], cw, h));
            col_y[c] += h + GAP;
            col_w[c] = col_w[c].max(cw);
        }
        let col_x: Vec<f32> =
            (0..cols).map(|c| PAD + col_w[..c].iter().map(|w| w.max(CARD_W * 0.5) + GAP).sum::<f32>()).collect();
        let out = placed.into_iter().map(|(card, c, y, cw, h)| (card, col_x[c], y, cw, h)).collect();
        let w = PAD * 2.0 + col_w.iter().map(|w| w.max(CARD_W * 0.5)).sum::<f32>() + (cols - 1) as f32 * GAP;
        let tallest = col_y.iter().copied().fold(HEADER, f32::max);
        let h = if self.cards.is_empty() { HEADER + 50.0 } else { tallest - GAP + PAD };
        Layout { cards: out, w, h, one_h: h }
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
        let Layout { cards, w, h, one_h } = self.layout(ctx);
        if self.open && !self.settling() {
            self.last_wide = self.columns == 1 && cards.iter().map(|c| c.1).fold(0.0, f32::max) > PAD + 1.0;
            self.known_h = one_h;
        }
        let (pw, ph) = ((w * k).ceil() as i32, (h * k).ceil() as i32);
        let slide = ((1.0 - self.reveal.value.clamp(0.0, 1.0)) * 16.0 * k) as i32;
        let POINT { x, y } = self.anchor.place(pw, ph, 0);
        let (dx, dy) = self.anchor.slide(slide);
        let pos = POINT { x: x + dx, y: y + dy };
        if self.open {
            crate::mousehook::set_rect(2, Some(RECT { left: x, top: y, right: x + pw, bottom: y + ph }));
        }
        // Glass while it slides in and out too (placed once the frame is out).
        let glass = self.acrylic && self.reveal.value > theme::GLASS_FROM;
        let screen = RECT { left: pos.x, top: pos.y, right: pos.x + pw, bottom: pos.y + ph };

        self.hits.clear();
        gfx.begin(&mut self.layer, pw, ph, k)?;
        {
            let p = gfx.painter();
            let f = &gfx.fonts;
            theme::panel(&p, 0.0, 0.0, w, h, self.radius, glass, self.opacity, 0.97, 1.0);

            // Header: the title, edit mode's pencil (Done while editing) and the customise button.
            let title = if self.editing { "Edit widgets" } else { "Widgets" };
            p.text(title, &f.title, PAD + 4.0, 0.0, 200.0, HEADER, Align::Left, Color::white(0.95));
            let (ex, ey) = (w - PAD - 16.0 - 38.0, HEADER / 2.0);
            if self.editing {
                let (bx, bw) = (ex - 34.0, 60.0);
                let lit = self.hovered == Some(Target::Edit);
                p.rrect(bx, ey - 13.0, bw, 26.0, 13.0, theme::accent().alpha(if lit { 1.0 } else { 0.85 }));
                p.text("Done", &f.body, bx, ey - 13.0, bw, 26.0, Align::Center, Color::white(1.0));
                self.hits.push((Target::Edit, bx, ey - 13.0, bw, 26.0));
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

            if cards.is_empty() {
                let hint = "No cards. Add some in Settings > Desktop > Widgets.";
                p.text(hint, &f.small, PAD + 4.0, HEADER, w - 2.0 * PAD, 40.0, Align::Left, Color::white(0.5));
            }
            self.rects = cards.clone();
            // Cards glide to their places as they're moved about in edit mode
            // (and are simply there otherwise, and while one is resized).
            let glide = self.editing && self.resize.is_none();
            for &(card, cx, cy, _, _) in &cards {
                match self.slots.iter_mut().find(|s| s.0 == card) {
                    Some(s) if glide => {
                        s.1.set(cx);
                        s.2.set(cy);
                    }
                    Some(s) => {
                        s.1.snap(cx);
                        s.2.snap(cy);
                    }
                    None => self.slots.push((
                        card,
                        Spring::new(cx, 600.0, 44.0).pixels(),
                        Spring::new(cy, 600.0, 44.0).pixels(),
                    )),
                }
            }
            self.slots.retain(|s| cards.iter().any(|c| c.0 == s.0));
            let carried = self.drag.as_ref().filter(|d| d.live).map(|d| (d.card, d.at, d.grab));
            let mut lifted = None;
            for (card, cx, cy, cw, ch) in cards {
                let r = self.style(card).radius();
                if let Some((c, at, grab)) = carried {
                    if c == card {
                        // Its place stays marked while it's carried.
                        p.stroke_rrect(cx + 0.5, cy + 0.5, cw - 1.0, ch - 1.0, r, Color::white(0.18), 1.0);
                        lifted = Some((card, at.0 as f32 / k - grab.0, at.1 as f32 / k - grab.1, cw, ch));
                        continue;
                    }
                }
                let (dx, dy) = self.slots.iter().find(|s| s.0 == card).map_or((cx, cy), |s| (s.1.value, s.2.value));
                self.draw_scaled(&p, f, ctx, card, dx, dy, ch, 1.0);
                if self.editing {
                    self.edit_tools(&p, f, card, dx, dy, cw, ch);
                }
            }
            // The card being carried follows the pointer, over the others.
            if let Some((card, cx, cy, cw, ch)) = lifted {
                let keep = self.hits.len();
                let r = self.style(card).radius();
                p.rrect(cx + 1.0, cy + 4.0, cw, ch, r, Color(0.0, 0.0, 0.0, 0.25));
                self.draw_scaled(&p, f, ctx, card, cx, cy, ch, 0.97);
                // Nothing in it can be clicked while it's carried.
                self.hits.truncate(keep);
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

    /// `draw_card` at the card's own size (its height `ch` is as drawn): its
    /// buttons' places scaled to match.
    #[allow(clippy::too_many_arguments)]
    fn draw_scaled(&mut self, p: &Painter, f: &Fonts, ctx: &Ctx, card: Card, cx: f32, cy: f32, ch: f32, solid: f32) {
        let s = self.style(card).scale;
        if (s - 1.0).abs() < 1e-3 {
            self.draw_card(p, f, ctx, card, cx, cy, ch, solid);
            return;
        }
        let first = self.hits.len();
        p.scaled(s, cx, cy, || self.draw_card(p, f, ctx, card, cx, cy, ch / s, solid));
        for h in &mut self.hits[first..] {
            h.1 = cx + (h.1 - cx) * s;
            h.2 = cy + (h.2 - cy) * s;
            h.3 *= s;
            h.4 *= s;
        }
    }

    /// Edit mode's outline on a card, its shape button, and the grip on its
    /// top left corner that's dragged to resize it.
    #[allow(clippy::too_many_arguments)]
    fn edit_tools(&mut self, p: &Painter, f: &Fonts, card: Card, cx: f32, cy: f32, cw: f32, ch: f32) {
        let st = self.style(card);
        let accent = theme::accent();
        let resizing = self.resize.as_ref().is_some_and(|r| r.card == card);
        p.stroke_rrect(
            cx + 1.0,
            cy + 1.0,
            cw - 2.0,
            ch - 2.0,
            st.radius(),
            accent.alpha(if resizing { 1.0 } else { 0.7 }),
            2.0,
        );
        // The shape button, top right.
        let size = 26.0;
        let (bx, by) = (cx + cw - size - 8.0, cy + 6.0);
        let shape = Target::Shape(card);
        p.circle(bx + size / 2.0, by + size / 2.0, size / 2.0 + 2.0, Color(0.08, 0.08, 0.09, 0.9));
        if self.hovered == Some(shape) {
            p.circle(bx + size / 2.0, by + size / 2.0, size / 2.0, Color::white(0.14));
        }
        let shapes = [0xE71A_u32, 0xE739, 0xEA3A];
        if let (Some(font), Some(c)) = (&f.icons, char::from_u32(shapes[st.shape as usize % 3])) {
            p.text(&c.to_string(), font, bx, by, size, size, Align::Center, Color::white(0.9));
        }
        self.hits.insert(0, (shape, bx, by, size, size));
        // The grip: a dot on the corner, drawn over the outline, bigger when
        // the pointer is on it or it's being dragged.
        let handle = Target::Handle(card);
        let (gx, gy) = (cx + HANDLE_IN, cy + HANDLE_IN);
        let lit = resizing || self.hovered == Some(handle);
        let rad = if lit { 8.0 } else { 6.5 };
        p.circle(gx, gy, rad + 2.0, Color(0.08, 0.08, 0.09, 0.9));
        p.circle(gx, gy, rad, accent);
        p.circle(gx, gy, rad - 3.5, Color::white(0.95));
        self.hits.insert(0, (handle, gx - HANDLE_HIT / 2.0, gy - HANDLE_HIT / 2.0, HANDLE_HIT, HANDLE_HIT));
    }

    /// Draws `card` with its top-left corner at (`cx`, `cy`); `solid` is how
    /// opaque its backing is (1 for a card in place).
    #[allow(clippy::too_many_arguments)]
    fn draw_card(&mut self, p: &Painter, f: &Fonts, ctx: &Ctx, card: Card, cx: f32, cy: f32, ch: f32, solid: f32) {
        let r = self.style(card).radius();
        // Cards always sit on a dim backing, so text behind the panel can't
        // cross their own text; `solid` takes it fully opaque while dragging.
        p.rrect(cx, cy, CARD_W, ch, r, Color(0.10, 0.11, 0.13, if solid < 1.0 { solid } else { CARD_BACKING }));
        p.rrect(cx, cy, CARD_W, ch, r, Color::white(0.05));
        p.stroke_rrect(cx + 0.5, cy + 0.5, CARD_W - 1.0, ch - 1.0, r, Color::white(0.07), 1.0);
        match card {
            Card::Notifications => self.notifications_card(p, f, ctx, cx, cy),
            Card::Media => self.media_card(p, f, ctx, cx, cy),
            Card::System => {
                // The whole card opens Task Manager.
                if self.hovered == Some(Target::System) {
                    p.rrect(cx, cy, CARD_W, ch, r, Color::white(0.04));
                }
                system_card(p, f, ctx, cx, cy);
                self.hits.push((Target::System, cx, cy, CARD_W, ch));
            }
            Card::Weather => weather_card(p, f, ctx, cx, cy),
            Card::Calendar => self.calendar_card(p, f, ctx, cx, cy),
            Card::Clipboard => self.clipboard_card(p, f, ctx, cx, cy),
            Card::Phone => self.phone_card(p, f, ctx, cx, cy, ch),
            Card::Focus => self.focus_card(p, f, ctx, cx, cy),
            Card::Timer => self.timer_card(p, f, ctx, cx, cy),
            Card::Clocks => self.clocks_card(p, f, cx, cy),
            Card::Storage => self.storage_card(p, f, ctx, cx, cy),
            Card::Recycle => self.recycle_card(p, f, ctx, cx, cy),
            Card::Files => self.files_card(p, f, ctx, cx, cy, ch),
            Card::Notes => self.notes_card(p, f, cx, cy, ch),
        }
    }

    fn notifications_card(&mut self, p: &Painter, f: &Fonts, ctx: &Ctx, x: f32, y: f32) {
        let n = ctx.notifs;
        p.text("Notifications", &f.label, x + 14.0, y + 6.0, 200.0, 26.0, Align::Left, Color::white(0.9));
        let top = y + 34.0;
        let none = n.items.is_empty();
        match n.access {
            Access::Unknown if none => {
                p.text("Loading\u{2026}", &f.body, x, top, CARD_W, NOTIF_ROW, Align::Center, Color::white(0.5));
            }
            Access::Denied if none => {
                let msg = "Cascade isn't allowed to read notifications.";
                p.text(msg, &f.small, x + 14.0, top, CARD_W - 28.0, 18.0, Align::Left, Color::white(0.6));
                let (bx, by, bw, bh) = (x + 14.0, top + 22.0, 170.0, 24.0);
                let a = if self.hovered == Some(Target::NotifSettings) { 0.16 } else { 0.09 };
                p.rrect(bx, by, bw, bh, 6.0, Color::white(a));
                p.text("Open privacy settings", &f.small, bx, by, bw, bh, Align::Center, Color::white(0.9));
                self.hits.push((Target::NotifSettings, bx, by, bw, bh));
            }
            _ if none => {
                p.text("No new notifications", &f.body, x, top, CARD_W, NOTIF_ROW, Align::Center, Color::white(0.5));
            }
            _ => {
                let (cw, ch) = (70.0, 22.0);
                let (bx, by) = (x + CARD_W - 10.0 - cw, y + 8.0);
                if self.hovered == Some(Target::NotifClear) {
                    p.rrect(bx, by, cw, ch, 6.0, Color::white(0.10));
                }
                p.text("Clear all", &f.small, bx, by, cw, ch, Align::Center, Color::white(0.75));
                self.hits.push((Target::NotifClear, bx, by, cw, ch));
                let tw = CARD_W - 28.0 - 30.0;
                self.notif_count = n.items.len();
                let last = n.items.len().saturating_sub(NOTIF_MAX) as f32;
                if self.notif_top.target > last {
                    self.notif_top.set(last);
                }
                let scroll = self.notif_top.value.clamp(0.0, last.max(0.0));
                let view = NOTIF_MAX as f32 * NOTIF_ROW;
                if n.items.len() > NOTIF_MAX {
                    // How many there are, by the title.
                    let count = format!("{}", n.items.len());
                    p.text(&count, &f.small, x + 108.0, y + 6.0, 40.0, 26.0, Align::Left, Color::white(0.45));
                }
                p.clip(x, top, CARD_W, view);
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
                        p.rrect(x + 6.0, ry + 1.0, CARD_W - 12.0, NOTIF_ROW - 2.0, 8.0, Color::white(0.06));
                    } else if i > 0 {
                        p.rrect(x + 14.0, ry, CARD_W - 28.0, 1.0, 0.0, Color::white(0.06));
                    }
                    p.text(&item.app, &f.small, x + 14.0, ry + 4.0, tw, 15.0, Align::Left, Color::white(0.5));
                    p.text(&item.title, &f.label, x + 14.0, ry + 18.0, tw, 16.0, Align::Left, Color::white(0.95));
                    p.text(&item.body, &f.small, x + 14.0, ry + 34.0, tw, 15.0, Align::Left, Color::white(0.65));
                    // Dismiss (before the row, so it wins the click).
                    let (cx, cy) = (x + CARD_W - 26.0, ry + NOTIF_ROW / 2.0);
                    if self.hovered == Some(remove) {
                        p.circle(cx, cy, 11.0, Color::white(0.10));
                    }
                    let c = Color::white(0.7);
                    p.line(cx - 4.0, cy - 4.0, cx + 4.0, cy + 4.0, c, 1.3);
                    p.line(cx - 4.0, cy + 4.0, cx + 4.0, cy - 4.0, c, 1.3);
                    if whole {
                        self.hits.push((remove, cx - 12.0, cy - 12.0, 24.0, 24.0));
                        // The rest of the row opens it.
                        self.hits.push((open, x + 6.0, ry + 1.0, CARD_W - 12.0, NOTIF_ROW - 2.0));
                    }
                }
                p.unclip();
                scrollbar(p, x + CARD_W - 5.0, top + 2.0, view - 4.0, scroll, NOTIF_MAX, n.items.len());
            }
        }
    }

    /// The clipboard history: the newest few, click one to copy it again.
    fn clipboard_card(&mut self, p: &Painter, f: &Fonts, ctx: &Ctx, x: f32, y: f32) {
        use clipboard::State;
        p.text("Clipboard", &f.label, x + 14.0, y + 6.0, 200.0, 26.0, Align::Left, Color::white(0.9));
        let top = y + 34.0;
        let note = |text: &str| p.text(text, &f.body, x, top, CARD_W, CLIP_ROW, Align::Center, Color::white(0.5));
        match ctx.clips.state {
            State::Loading => note("Loading\u{2026}"),
            State::Off => note("Clipboard history is off in Windows"),
            State::Unavailable => note("Clipboard history isn't available"),
            State::Ready if ctx.clips.items.is_empty() => note("Nothing copied yet"),
            State::Ready => {
                let (cw, ch) = (50.0, 22.0);
                let (bx, by) = (x + CARD_W - 10.0 - cw, y + 8.0);
                if self.hovered == Some(Target::ClipClear) {
                    p.rrect(bx, by, cw, ch, 6.0, Color::white(0.10));
                }
                p.text("Clear", &f.small, bx, by, cw, ch, Align::Center, Color::white(0.75));
                self.hits.push((Target::ClipClear, bx, by, cw, ch));
                let items = &ctx.clips.items;
                self.clip_count = items.len();
                let last = items.len().saturating_sub(CLIP_MAX) as f32;
                if self.clip_top.target > last {
                    self.clip_top.set(last);
                }
                let scroll = self.clip_top.value.clamp(0.0, last.max(0.0));
                let view = CLIP_MAX as f32 * CLIP_ROW;
                p.clip(x, top, CARD_W, view);
                for (i, item) in items.iter().enumerate() {
                    let ry = top + (i as f32 - scroll) * CLIP_ROW;
                    if ry + CLIP_ROW <= top || ry >= top + view {
                        continue;
                    }
                    let target = Target::ClipItem(i);
                    if self.hovered == Some(target) {
                        p.rrect(x + 6.0, ry + 1.0, CARD_W - 12.0, CLIP_ROW - 2.0, 8.0, Color::white(0.08));
                    } else if i > 0 {
                        p.rrect(x + 14.0, ry, CARD_W - 28.0, 1.0, 0.0, Color::white(0.06));
                    }
                    let copied = self.copied.as_deref() == Some(item.id.as_str());
                    let tw = CARD_W - 28.0 - if copied { 56.0 } else { 0.0 };
                    p.text(&item.text, &f.small, x + 14.0, ry, tw, CLIP_ROW, Align::Left, Color::white(0.9));
                    if copied {
                        p.text("Copied", &f.small, x + CARD_W - 66.0, ry, 52.0, CLIP_ROW, Align::Right, GREEN);
                    }
                    if ry >= top - 3.0 && ry + CLIP_ROW <= top + view + 3.0 {
                        self.hits.push((target, x + 6.0, ry + 1.0, CARD_W - 12.0, CLIP_ROW - 2.0));
                    }
                }
                p.unclip();
                scrollbar(p, x + CARD_W - 5.0, top + 2.0, view - 4.0, scroll, CLIP_MAX, items.len());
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
    fn phone_card(&mut self, p: &Painter, f: &Fonts, ctx: &Ctx, x: f32, y: f32, h: f32) {
        p.text("Phone", &f.label, x + 14.0, y + 6.0, 200.0, 26.0, Align::Left, Color::white(0.9));
        // A phone outline beside the title.
        let (px, py) = (x + CARD_W - 26.0, y + 19.0);
        p.stroke_rrect(px - 5.0, py - 8.0, 10.0, 16.0, 2.5, Color::white(0.6), 1.2);
        p.line(px - 1.5, py + 5.0, px + 1.5, py + 5.0, Color::white(0.6), 1.2);
        let top = y + 34.0;
        let items: Vec<&crate::notifications::Notif> = phone_items(ctx).collect();
        let tw = CARD_W - 28.0 - 30.0;
        if ctx.notifs.access != Access::Allowed {
            let msg = "Phone Link's notifications show here once Cascade can read notifications.";
            p.text_wrap(msg, &f.small, x + 14.0, top, CARD_W - 28.0, NOTIF_ROW, Color::white(0.55));
        } else if items.is_empty() {
            p.text("Nothing from your phone", &f.body, x, top, CARD_W, NOTIF_ROW, Align::Center, Color::white(0.5));
        }
        for (i, item) in items.iter().enumerate() {
            let ry = top + i as f32 * NOTIF_ROW;
            let open = Target::NotifOpen(item.id);
            let remove = Target::NotifRemove(item.id);
            if matches!(self.hovered, Some(t) if t == open || t == remove) {
                p.rrect(x + 6.0, ry + 1.0, CARD_W - 12.0, NOTIF_ROW - 2.0, 8.0, Color::white(0.06));
            } else if i > 0 {
                p.rrect(x + 14.0, ry, CARD_W - 28.0, 1.0, 0.0, Color::white(0.06));
            }
            p.text(&item.title, &f.label, x + 14.0, ry + 8.0, tw, 16.0, Align::Left, Color::white(0.95));
            p.text(&item.body, &f.small, x + 14.0, ry + 26.0, tw, 15.0, Align::Left, Color::white(0.65));
            let (cx, cy) = (x + CARD_W - 26.0, ry + NOTIF_ROW / 2.0);
            if self.hovered == Some(remove) {
                p.circle(cx, cy, 11.0, Color::white(0.10));
            }
            let c = Color::white(0.7);
            p.line(cx - 4.0, cy - 4.0, cx + 4.0, cy + 4.0, c, 1.3);
            p.line(cx - 4.0, cy + 4.0, cx + 4.0, cy - 4.0, c, 1.3);
            self.hits.push((remove, cx - 12.0, cy - 12.0, 24.0, 24.0));
            self.hits.push((open, x + 6.0, ry + 1.0, CARD_W - 12.0, NOTIF_ROW - 2.0));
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

    fn media_card(&mut self, p: &Painter, f: &Fonts, ctx: &Ctx, x: f32, y: f32) {
        let Some(m) = ctx.media else {
            p.text("Nothing playing", &f.body, x, y, CARD_W, 128.0, Align::Center, Color::white(0.5));
            return;
        };
        let art = 76.0;
        match &ctx.art {
            Some(b) => p.image(b, x + 14.0, y + 14.0, art, art, 1.0),
            None => p.rrect(x + 14.0, y + 14.0, art, art, 10.0, Color::white(0.10)),
        }
        // Bars moving with the music, under the art.
        if let Some((levels, c)) = &ctx.bars {
            crate::ui::spectrum(p, levels, x + 14.0, y + 118.0, art, 12, 22.0, c.alpha(0.95));
        }
        let tx = x + 14.0 + art + 14.0;
        let tw = CARD_W - (tx - x) - 14.0;
        let mut text_w = tw;
        if m.phone {
            // Playing on your phone (Phone Link): a phone in the corner.
            let (px, py) = (x + CARD_W - 22.0, y + 22.0);
            p.stroke_rrect(px - 5.0, py - 8.0, 10.0, 16.0, 2.5, Color::white(0.6), 1.2);
            p.line(px - 1.5, py + 5.0, px + 1.5, py + 5.0, Color::white(0.6), 1.2);
            text_w -= 22.0;
        }
        p.text(&m.title, &f.title, tx, y + 12.0, text_w, 24.0, Align::Left, Color::white(0.95));
        p.text(&m.artist, &f.body, tx, y + 36.0, text_w, 20.0, Align::Left, Color::white(0.6));
        // Progress.
        let (pos, dur) = (m.position_now(), m.duration);
        let by = y + 66.0;
        p.rrect(tx, by, tw, 4.0, 2.0, Color::white(0.15));
        if dur > Duration::ZERO {
            let t = (pos.as_secs_f32() / dur.as_secs_f32()).clamp(0.0, 1.0);
            p.rrect(tx, by, (tw * t).max(4.0), 4.0, 2.0, theme::accent());
            p.text(&fmt_time(pos), &f.small, tx, by + 6.0, 60.0, 14.0, Align::Left, Color::white(0.5));
            p.text(&fmt_time(dur), &f.small, tx + tw - 60.0, by + 6.0, 60.0, 14.0, Align::Right, Color::white(0.5));
        }
        // Controls.
        let cy = y + 108.0;
        let mid = tx + tw / 2.0;
        for (t, dx) in [(Target::Prev, -48.0), (Target::Play, 0.0), (Target::Next, 48.0)] {
            let cx = mid + dx;
            if self.hovered == Some(t) {
                p.circle(cx, cy, 15.0, Color::white(0.10));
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
                _ if m.playing => {
                    p.rrect(cx - 5.5, cy - 7.0, 4.0, 14.0, 1.2, c);
                    p.rrect(cx + 1.5, cy - 7.0, 4.0, 14.0, 1.2, c);
                }
                _ => p.polygon(&[(cx - 5.0, cy - 8.0), (cx - 5.0, cy + 8.0), (cx + 7.0, cy)], c),
            }
            self.hits.push((t, cx - 15.0, cy - 15.0, 30.0, 30.0));
        }
    }
}

fn system_card(p: &Painter, f: &Fonts, ctx: &Ctx, x: f32, y: f32) {
    let (s, h) = (&ctx.sampler.stats, &ctx.sampler.hist);
    p.text("System", &f.label, x + 14.0, y + 6.0, 200.0, 26.0, Align::Left, Color::white(0.9));
    let net_max = h.down.iter().copied().fold(100.0 * 1024.0, f32::max);
    let mut rows: Vec<(&str, String, &VecDeque<f32>, f32, Color)> = vec![
        ("CPU", format!("{:.0}%", s.cpu), &h.cpu, 100.0, theme::accent()),
        (
            "Memory",
            format!("{:.1} / {:.0} GB   {:.0}%", s.ram_used, s.ram_total, s.ram),
            &h.ram,
            100.0,
            Color(0.70, 0.55, 1.0, 1.0),
        ),
    ];
    // Each NVIDIA card on a row of its own (see `gpu_rows`), or Windows' figure.
    let gpus = &ctx.sampler.gpus;
    if gpus.is_empty() {
        if let Some(g) = s.gpu {
            rows.push(("GPU", format!("{g:.0}%"), &h.gpu, 100.0, GREEN));
        }
    }
    let gpu_at = rows.len();
    if let Some(d) = s.disk {
        rows.push(("Disk", format!("{d:.0}%"), &h.disk, 100.0, ORANGE));
    }
    rows.push((
        "Network",
        format!("\u{2193} {}   \u{2191} {}", sysmon::speed(s.down), sysmon::speed(s.up)),
        &h.down,
        net_max,
        Color(0.40, 0.80, 0.90, 1.0),
    ));
    let w = CARD_W - 28.0;
    let row_y = |i: usize| y + 34.0 + i as f32 * 44.0;
    let rows_n = rows.len();
    for (i, (label, value, hist, max, color)) in rows.into_iter().enumerate() {
        // The cards' rows go in after CPU and memory.
        let i = if i >= gpu_at { i + gpus.len() } else { i };
        let ry = row_y(i);
        p.text(label, &f.small, x + 14.0, ry, 120.0, 16.0, Align::Left, Color::white(0.6));
        p.text(&value, &f.label, x + 14.0, ry, w, 16.0, Align::Right, Color::white(0.95));
        spark(p, hist, x + 14.0, ry + 20.0, w, 20.0, max, color);
    }
    let empty = VecDeque::new();
    for (i, g) in gpus.iter().enumerate() {
        let ry = row_y(gpu_at + i);
        let (left, right) = gpu_row(g);
        p.text(&left, &f.small, x + 14.0, ry, w - 76.0, 16.0, Align::Left, Color::white(0.6));
        p.text(&right, &f.label, x + 14.0, ry, w, 16.0, Align::Right, Color::white(0.95));
        let hist = ctx.sampler.hist.gpus.get(i).unwrap_or(&empty);
        spark(p, hist, x + 14.0, ry + 20.0, w, 20.0, 100.0, GREEN);
    }
    // Laptops: the battery, last.
    if let Some(b) = ctx.info.battery {
        let ry = row_y(rows_n + gpus.len());
        let state = if b.plugged { "   plugged in" } else { "" };
        p.text("Battery", &f.small, x + 14.0, ry, 120.0, 16.0, Align::Left, Color::white(0.6));
        let value = format!("{}%{state}", b.percent);
        p.text(&value, &f.label, x + 14.0, ry, w, 16.0, Align::Right, Color::white(0.95));
        let c = if b.percent <= 20 && !b.plugged { ORANGE } else { GREEN };
        p.rrect(x + 14.0, ry + 26.0, w, 6.0, 3.0, Color::white(0.12));
        p.rrect(x + 14.0, ry + 26.0, (w * b.percent as f32 / 100.0).max(6.0), 6.0, 3.0, c);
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

fn weather_card(p: &Painter, f: &Fonts, ctx: &Ctx, x: f32, y: f32) {
    let Some(wx) = ctx.weather else {
        p.text("Weather isn't available", &f.body, x, y, CARD_W, 112.0, Align::Center, Color::white(0.5));
        return;
    };
    crate::ui::weather_icon(p, x + 44.0, y + 50.0, 56.0, wx.code, wx.day, 1.0);
    let unit = if wx.fahrenheit { "F" } else { "C" };
    p.text(
        &format!("{:.0}\u{b0}{unit}", wx.temp),
        &f.big,
        x + 90.0,
        y + 12.0,
        130.0,
        48.0,
        Align::Left,
        Color::white(0.95),
    );
    p.text(wx.describe(), &f.body, x + 90.0, y + 60.0, 220.0, 20.0, Align::Left, Color::white(0.7));
    let hl = format!("High {:.0}\u{b0}   Low {:.0}\u{b0}", wx.high, wx.low);
    p.text(&hl, &f.small, x + 90.0, y + 82.0, 220.0, 18.0, Align::Left, Color::white(0.55));
    p.text(&wx.place, &f.small, x + 14.0, y + 8.0, CARD_W - 28.0, 16.0, Align::Right, Color::white(0.55));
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

    /// The month (arrows to step through months, the title back to this one),
    /// a dot on days with events, and the picked day's events under it.
    fn calendar_card(&mut self, p: &Painter, f: &Fonts, ctx: &Ctx, x: f32, y: f32) {
        // The month comes in one item after another as `cal_in` goes from 0
        // to 1 (see `ui::stagger`), the picked day's events as `cal_ev` does.
        let stag = |delay: f32| crate::ui::stagger(self.cal_in.value, delay);
        let ev_stag = |delay: f32| crate::ui::stagger(self.cal_ev.value, delay);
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
            let (bx, bw) = (x + CARD_W - 14.0 - 56.0 - 64.0, 56.0);
            let a = if self.hovered == Some(Target::CalToday) { 0.16 } else { 0.09 };
            p.rrect(bx, y + 8.0, bw, 22.0, 6.0, Color::white(a * head));
            p.text(back, &f.small, bx, y + 8.0, bw, 22.0, Align::Center, Color::white(0.85 * head));
            self.hits.push((Target::CalToday, bx, y + 8.0, bw, 22.0));
        }
        // Month arrows.
        for (d, cx) in [(-1, x + CARD_W - 52.0), (1, x + CARD_W - 24.0)] {
            let t = Target::CalMonth(d);
            let cy = y + 19.0;
            if self.hovered == Some(t) {
                p.circle(cx, cy, 12.0, Color::white(0.10));
            }
            let s = d as f32 * 3.0;
            let c = Color::white(0.8);
            p.line(cx - s, cy - 5.0, cx + s, cy, c, 1.5);
            p.line(cx + s, cy, cx - s, cy + 5.0, c, 1.5);
            self.hits.push((t, cx - 13.0, cy - 13.0, 26.0, 26.0));
        }

        // Weeks start on Monday.
        let first_day = ics::days_from_civil(year, month, 1);
        let first = ics::weekday(first_day) as i32;
        let today = crate::calendar::now().div_euclid(DAY);
        let picked = self.cal_day;
        let busy: Vec<i64> = ctx.events.iter().flat_map(event_days).collect();
        let (cell, top) = ((CARD_W - 28.0) / 7.0, y + 36.0);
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

        // The picked day's events (or today's): the divider draws across, then each one slides in.
        let rows = self.cal_rows(ctx);
        if rows == 0 {
            return;
        }
        let sel = self.cal_selected();
        let ly = y + 256.0;
        p.rrect(x + 14.0, ly - 4.0, (CARD_W - 28.0) * ease(ev_stag(0.0)), 1.0, 0.0, Color::white(0.08));
        let on = events_on(ctx.events, sel);
        if on.is_empty() {
            let a = ease(ev_stag(0.15));
            let label = if sel == today { "Nothing on today".to_string() } else { "Nothing on".to_string() };
            p.text(
                &label,
                &f.small,
                x + 14.0 - (1.0 - a) * 12.0,
                ly + 2.0,
                CARD_W - 28.0,
                CAL_ROW,
                Align::Left,
                Color::white(0.5 * a),
            );
            return;
        }
        let now_t = crate::calendar::now();
        for (i, e) in on.iter().take(CAL_EVENTS).enumerate() {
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
            p.text(&when, &f.small, x + 14.0 - off, ry, 76.0, CAL_ROW, Align::Left, c.alpha(a));
            let what =
                if e.location.is_empty() { e.title.clone() } else { format!("{} \u{b7} {}", e.title, e.location) };
            p.text(&what, &f.small, x + 92.0 - off, ry, CARD_W - 106.0, CAL_ROW, Align::Left, Color::white(0.92 * a));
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
