//! Game clips' settings, inside Clips: the gear in its header, or
//! `cascade.exe --clips --settings [key]` (Cascade Settings' search and the
//! notch's problem pop-ups open it at a setting). Everything about clips is
//! set here; Cascade Settings keeps only the switch that turns them on.
//!
//! The values are the `clips` and `clips_*` lines of the config file (see
//! `capture::settings`). Each change is written there at once and the
//! running Cascade is told to read the file again, so it takes effect while
//! Clips is still open. `ROWS` is also what Cascade Settings' search lists.

use std::time::{Instant, SystemTime};

use windows::core::{w, HSTRING};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::applist::{self, Of, Picked};
use super::{Kit, Look, Mouse};
use crate::capture::settings::{self as cs, MAX_SECONDS, MAX_TIMELINE, MIN_SECONDS, MIN_TIMELINE};
use crate::config::Config;
use crate::gfx::{Align, Color, Fonts, Painter};
use crate::spring::Spring;
use crate::theme::Depth;

/// The header (back, the title).
const TOP: f32 = 64.0;
/// The widest the rows get (a wide window centres them).
const MOST_W: f32 = 880.0;
/// Room under the rows' layer, at the window's foot.
const FOOT_GAP: f32 = 8.0;
const ROW_GAP: f32 = 4.0;
const HEAD_H: f32 = 44.0;
/// A control's height, and the gap above one that sits under its text.
const CTL_H: f32 = 32.0;
const UNDER: f32 = 10.0;
/// The Browse button beside the folder box.
const BROWSE_W: f32 = 90.0;
/// A row's way in from the edges of its card, and its text's line height.
const PAD: f32 = 16.0;
const LINE: f32 = 17.0;
/// The gap above a row's live note.
const LIVE_GAP: f32 = 4.0;
/// A calculator row (labels, then the boxes), without its note; Advanced settings' row.
const CALC_H: f32 = 82.0;
const EXPAND_H: f32 = 52.0;
/// How long a setting shown from search stays lit.
const FLASH_S: f32 = 1.8;
/// After a shortcut is taken, keys still on their way belong to the box.
const LET_GO_S: f32 = 1.5;

/// The ids this view's buttons are drawn with (well clear of Clips' own).
const BACK: u32 = 29_999;
const ROW_ID: u32 = 30_000;
/// A row's parts: its control, then a choice's options from 1.
const PARTS: u32 = 16;
/// The boxes of a list of apps: each row's, two ids a box (it, and its ×).
const LIST_ID: u32 = 40_000;
const LIST_PARTS: u32 = 256;
/// The most boxes a list shows, and the gap between them.
const MOST_BOXES: usize = LIST_PARTS as usize / 2;
const BOX_GAP: f32 = 6.0;
/// The room a box's × (or its chevron) takes at its end.
const BOX_END: f32 = 32.0;
/// The text boxes' control ids.
const EDIT_ID: usize = 2000;
const EN_KILLFOCUS: u16 = 0x0200;

/// What a row is.
#[derive(Clone, Copy, Debug)]
pub enum Kind {
    /// A group title.
    Head,
    Toggle,
    /// Segmented buttons: (config value, label).
    Choice(&'static [(&'static str, &'static str)]),
    /// A shortcut: click the box, then press the keys (see `capture::keys`).
    Keys,
    /// As Steam shows it: a length typed in a box, in seconds ("90", "2 min",
    /// "1:30", kept between `min` and `max`, see `capture::settings::read_secs`), times the
    /// quality preset (a drop-down), equals the memory it takes (or the
    /// disk, for the timeline).
    Calc {
        min: u32,
        max: u32,
        disk: bool,
    },
    /// Opens and closes the rows under it (Advanced settings).
    Expand,
    /// A number dragged along a track, in MB or GB.
    Slider {
        min: f32,
        max: f32,
        step: f32,
        unit: &'static str,
    },
    Text,
    /// A list of apps: a box for each, picked from a menu, and an empty one
    /// after the last to add another (see `applist`).
    Apps(Of),
    /// A device chosen from a list (the microphone): a button with its name.
    Pick,
    Button(&'static str),
}

pub struct Row {
    pub key: &'static str,
    pub title: &'static str,
    pub desc: &'static str,
    pub kind: Kind,
}

const fn row(key: &'static str, title: &'static str, desc: &'static str, kind: Kind) -> Row {
    Row { key, title, desc, kind }
}

const fn head(key: &'static str, title: &'static str) -> Row {
    row(key, title, "", Kind::Head)
}

/// Every setting of game clips, in the order Clips shows them.
pub const ROWS: &[Row] = &[
    head("h_clips", "Recording"),
    // Clipping, a feature of the Clips package. The package's own switch
    // (`clips`) is in Cascade's Settings > Features, not here.
    row(
        "clips_capture",
        "Clipping",
        "Records games so a key can save the last moments. Off, nothing records; your clips and the screenshot key stay.",
        Kind::Toggle,
    ),
    row(
        "clips_target",
        "What to record",
        "Everything records your whole main screen, the desktop included.",
        Kind::Choice(&[("games", "Games"), ("fullscreen", "Fullscreen apps"), ("everything", "Everything")]),
    ),
    row(
        "clips_mode",
        "Record",
        "By hand: only recordings you start.",
        Kind::Choice(&[("background", "In the background"), ("manual", "By hand")]),
    ),
    row(
        "clips_two_games",
        "With two games open",
        "The notch's pop-up can switch, and so can the Record this window key.",
        Kind::Choice(&[("front", "Follow the one in front"), ("first", "Stay on the first")]),
    ),
    row("clips_seconds", "Clip length", "", Kind::Calc { min: MIN_SECONDS, max: MAX_SECONDS, disk: false }),
    row(
        "clips_highlights",
        "Highlights",
        "Marks your kills, deaths and round wins on the timeline. Counter-Strike 2 only for now; restart it after turning this on.",
        Kind::Toggle,
    ),
    head("h_clips_timeline", "Timeline"),
    row(
        "clips_timeline",
        "Keep a timeline on disk",
        "Go back to any moment you played on the Timeline tab, as Steam does.",
        Kind::Toggle,
    ),
    row(
        "clips_timeline_seconds",
        "Timeline length",
        "",
        Kind::Calc { min: MIN_TIMELINE, max: MAX_TIMELINE, disk: true },
    ),
    row("clips_timeline_clear", "Delete the timeline", "Clips you saved stay.", Kind::Button("Delete")),
    head("h_clips_keys", "Shortcuts"),
    row("clips_key", "Save a clip", "", Kind::Keys),
    row("clips_record_key", "Start or stop a recording", "", Kind::Keys),
    row("clips_mark_key", "Add a bookmark", "", Kind::Keys),
    row("clips_this_key", "Record this window", "For a game that isn't found by itself.", Kind::Keys),
    row("clips_shot_key", "Take a screenshot", "Of the game, or of the window in front.", Kind::Keys),
    head("h_clips_quality", "Quality"),
    row(
        "clips_preset",
        "Quality preset",
        "",
        Kind::Choice(&[
            ("low", "Low"),
            ("balanced", "Balanced"),
            ("high", "High"),
            ("ultra", "Ultra"),
            ("custom", "Custom"),
        ]),
    ),
    row("clips_cursor", "Show the pointer", "", Kind::Toggle),
    row("clips_advanced", "Advanced settings", "", Kind::Expand),
    row(
        "clips_quality",
        "Bitrate",
        "",
        Kind::Choice(&[("small", "Small"), ("balanced", "Balanced"), ("high", "High"), ("ultra", "Ultra")]),
    ),
    row(
        "clips_codec",
        "Video format",
        "Falls back if the graphics card can't.",
        Kind::Choice(&[("h264", "H.264"), ("hevc", "HEVC"), ("av1", "AV1")]),
    ),
    row("clips_fps", "Frame rate", "", Kind::Choice(&[("30", "30"), ("60", "60"), ("120", "120")])),
    row(
        "clips_resolution",
        "Resolution",
        "",
        Kind::Choice(&[("game", "Game's"), ("1440", "1440p"), ("1080", "1080p"), ("720", "720p")]),
    ),
    row("clips_limits", "Memory for clips", "", Kind::Choice(&[("auto", "Automatic"), ("manual", "Set my own")])),
    row(
        "clips_ram_mb",
        "Memory limit",
        "",
        Kind::Slider { min: 256.0, max: cs::MAX_RAM_MB as f32, step: 256.0, unit: "MB" },
    ),
    head("h_clips_sound", "Sound"),
    row(
        "clips_audio",
        "Record sound from",
        "Every app gets a track of its own, to keep or mute later.",
        Kind::Choice(&[("all", "Every app"), ("game_mic", "Game and mic"), ("picked", "Picked apps")]),
    ),
    row("clips_mic", "Microphone", "", Kind::Toggle),
    row("clips_mic_device", "Which microphone", "", Kind::Pick),
    row(
        "clips_mic_gain",
        "Microphone loudness",
        "",
        Kind::Slider { min: cs::MIN_GAIN as f32, max: cs::MAX_GAIN as f32, step: 5.0, unit: "%" },
    ),
    row("clips_cues", "Sound cues", "Short sounds for saves, recordings and problems. Not recorded.", Kind::Toggle),
    row("clips_cue_volume", "Cue volume", "", Kind::Slider { min: 0.0, max: 100.0, step: 5.0, unit: "%" }),
    row("clips_cue_test", "Try the cues", "", Kind::Button("Play")),
    row("clips_audio_include", "Apps to record", "Only these get a track, besides the game.", Kind::Apps(Of::Sound)),
    row("clips_audio_exclude", "Never record", "Their sound stays out of your clips.", Kind::Apps(Of::Sound)),
    head("h_clips_games", "Games"),
    row(
        "clips_launchers",
        "Find games by themselves",
        "Steam, Epic, GOG, EA, Ubisoft, Xbox and games Windows knows.",
        Kind::Toggle,
    ),
    row("clips_games", "More games", "For ones that aren't found by themselves.", Kind::Apps(Of::Games)),
    row("clips_blocked", "Never record these", "Programs that aren't games, or ones to leave alone.", Kind::Apps(Of::Programs)),
    head("h_clips_saving", "Saving and pop-ups"),
    row("clips_folder", "Save clips to", "Empty: Videos\\Cascade Clips.", Kind::Text),
    row(
        "clips_shot_copy",
        "Copy screenshots",
        "Each one goes on the clipboard too, ready to paste.",
        Kind::Toggle,
    ),
    row("clips_open", "Clips folder", "", Kind::Button("Open")),
    row(
        "clips_import",
        "Import clips and screenshots",
        "From Steam, Medal, Game Bar or any folder.",
        Kind::Button("Import\u{2026}"),
    ),
    row(
        "clips_popups",
        "Notch pop-ups",
        "",
        Kind::Choice(&[("all", "All"), ("clips", "Clips only"), ("none", "None")]),
    ),
];

/// The rows under Advanced settings (hidden until it's opened).
const ADVANCED: [&str; 6] =
    ["clips_quality", "clips_codec", "clips_fps", "clips_resolution", "clips_limits", "clips_ram_mb"];

fn advanced(key: &str) -> bool {
    ADVANCED.contains(&key)
}

/// The shortcut rows, to warn about one used twice.
/// The rows that stay with clipping off (`clips_capture`).
const WITHOUT_CLIPPING: &[&str] = &[
    "clips_capture",
    "clips_shot_key",
    "clips_shot_copy",
    "clips_timeline_clear",
    "clips_folder",
    "clips_open",
    "clips_import",
    "clips_popups",
    "clips_cues",
    "clips_cue_volume",
    "clips_cue_test",
];

const KEYS: [&str; 5] = ["clips_key", "clips_record_key", "clips_mark_key", "clips_this_key", "clips_shot_key"];

/// Whether `key` is one of the settings shown here.
pub fn has(key: &str) -> bool {
    ROWS.iter().any(|r| r.key == key && !matches!(r.kind, Kind::Head | Kind::Expand))
}

/// Whether row `key` shows, given the other settings: rows that do nothing
/// as things are set now step out of the way.
pub fn shown(key: &str, get: &dyn Fn(&str) -> String) -> bool {
    // Clipping off: only what still does something stays (screenshots,
    // where clips go, importing, the cues and pop-ups).
    if get("clips_capture") == "false" && !WITHOUT_CLIPPING.contains(&key) {
        return false;
    }
    let manual = get("clips_mode") == "manual";
    match key {
        "clips_mic_device" | "clips_mic_gain" => get("clips_mic") == "true",
        "clips_cue_volume" | "clips_cue_test" => get("clips_cues") == "true",
        "clips_audio_include" => get("clips_audio") == "picked",
        "clips_audio_exclude" => get("clips_audio") != "game_mic",
        // Everything's recorded: no window to pick, no games to find.
        "clips_two_games" | "clips_this_key" | "clips_launchers" | "clips_games" | "clips_blocked" => {
            get("clips_target") != "everything"
        }
        // By hand, nothing is kept to save: no clip key, no length, no timeline.
        "clips_key" | "clips_seconds" | "clips_timeline" | "clips_timeline_clear" => !manual,
        "clips_timeline_seconds" => !manual && get("clips_timeline") == "true",
        // The memory limit only matters while moments are kept; set by hand, it shows.
        "clips_limits" => !manual,
        "clips_ram_mb" => !manual && get("clips_limits") == "manual",
        _ => true,
    }
}

/// The rows showing now: a heading only while something under it shows,
/// and Advanced settings' rows only while it's `open`.
fn visible(get: &dyn Fn(&str) -> String, open: bool) -> Vec<usize> {
    let mut out = Vec::new();
    let mut head = None;
    for (i, r) in ROWS.iter().enumerate() {
        if matches!(r.kind, Kind::Head) {
            head = Some(i);
            continue;
        }
        if !shown(r.key, get) || (!open && advanced(r.key)) {
            continue;
        }
        if let Some(h) = head.take() {
            out.push(h);
        }
        out.push(i);
    }
    out
}

/// Keys pressed (as `keygrab` gives them) as `capture::keys`' modifiers and
/// key: the key None while only modifiers are held.
fn split_keys(vks: &[u16]) -> (u32, Option<u32>) {
    use crate::capture::keys::{ALT, CTRL, SHIFT, WIN};
    use crate::keygrab as kg;
    let mut mods = 0;
    let mut key = None;
    for &vk in vks {
        match vk {
            kg::CTRL => mods |= CTRL,
            kg::ALT => mods |= ALT,
            kg::SHIFT => mods |= SHIFT,
            kg::WIN => mods |= WIN,
            k => key = Some(k as u32),
        }
    }
    (mods, key)
}

/// Keys held in a waiting box, as it shows them ("Ctrl+Alt+\u{2026}", "Ctrl+F9").
fn held_text(vks: &[u16]) -> String {
    use crate::capture::keys;
    let (mods, key) = split_keys(vks);
    match key.and_then(keys::key_name) {
        Some(k) => format!("{}{k}", keys::mods_text(mods)),
        None if mods == 0 => "Press the keys\u{2026}".to_string(),
        None => format!("{}\u{2026}", keys::mods_text(mods)),
    }
}

/// A slider's value as it's shown ("1.5 GB", "512 MB", "20 GB").
fn amount(v: f32, unit: &str) -> String {
    if unit == "MB" && v >= 1024.0 {
        let gb = v / 1024.0;
        return if (gb - gb.round()).abs() < 0.05 { format!("{gb:.0} GB") } else { format!("{gb:.1} GB") };
    }
    if unit == "%" {
        return format!("{v:.0}%");
    }
    format!("{v:.0} {unit}")
}

/// A line under a row's text that says what its setting really gives at the
/// quality chosen: the memory and space limits are caps, so what they keep
/// depends on how big the picture is. `warn` when it's less than was asked for.
#[derive(Clone, Debug, PartialEq)]
struct Live {
    text: String,
    warn: bool,
}

/// The disk the timeline could have in `clips`: the drive's free space plus
/// what the timeline already takes. Read at most every few seconds (notes
/// are made on every paint).
fn timeline_room(clips: &std::path::Path) -> Option<f64> {
    use std::cell::RefCell;
    use std::time::{Duration, Instant};
    thread_local! {
        static LAST: RefCell<Option<(std::path::PathBuf, Instant, Option<f64>)>> = const { RefCell::new(None) };
    }
    LAST.with(|last| {
        let mut last = last.borrow_mut();
        if let Some((dir, at, room)) = last.as_ref() {
            if dir == clips && at.elapsed() < Duration::from_secs(5) {
                return *room;
            }
        }
        let room = crate::clips::drive_space(clips).map(|(free, _)| {
            free as f64 + crate::clips::sessions(clips).iter().map(|(_, t)| t.bytes()).sum::<u64>() as f64
        });
        *last = Some((clips.to_path_buf(), Instant::now(), room));
        room
    })
}

/// The note under row `key` for settings `s`, if it has one.
fn live(key: &str, s: &cs::Settings, (sw, sh): (u32, u32)) -> Option<Live> {
    // What the preset records: the picture, plainly.
    if key == "clips_preset" {
        let (w, h, fps, _) = s.picture(sw, sh);
        let from = if s.preset == "custom" { "From Advanced settings: " } else { "" };
        return Some(Live { text: format!("{from}{w}\u{00D7}{h} at {fps} fps"), warn: false });
    }
    if !s.background() {
        return None;
    }
    let auto = s.auto_limits();
    match key {
        // Only when the limit keeps less than the length asked for.
        "clips_seconds" | "clips_ram_mb" => {
            let held = s.memory_holds(sw, sh);
            (held < s.seconds as f64).then(|| Live {
                text: if auto {
                    format!("Too much to keep in memory at this quality: clips will be about {}.", cs::about_len(held))
                } else {
                    format!(
                        "The memory limit keeps only about {} at this quality, so clips will be that long.",
                        cs::about_len(held)
                    )
                },
                warn: true,
            })
        }
        "clips_timeline_seconds" if s.timeline => {
            // The drive can't hold the whole length: it keeps less till there's room.
            let needs = s.disk_for(s.timeline_seconds as f64, sw, sh);
            let room = timeline_room(&s.folder())?;
            (room < needs).then(|| Live {
                text: format!(
                    "The drive only has about {} free for it, so the timeline keeps less until there's room.",
                    cs::about_size(room)
                ),
                warn: true,
            })
        }
        _ => None,
    }
}

/// A calculator row's answer: about how much memory (or disk) its length takes at the quality set.
fn calc_answer(s: &cs::Settings, disk: bool, (sw, sh): (u32, u32)) -> String {
    let bytes =
        if disk { s.disk_for(s.timeline_seconds as f64, sw, sh) } else { s.memory_for(s.seconds as f64, sw, sh) };
    format!("about {}", cs::about_size(bytes))
}

/// The presets as the calculators' drop-down lists them: (value, name, what it records).
const PRESETS: [(&str, &str, &str); 5] = [
    ("low", "Low", "720p, 30 fps"),
    ("balanced", "Balanced", "1080p, 60 fps"),
    ("high", "High", "the game's size, 60 fps"),
    ("ultra", "Ultra", "the game's size, 120 fps"),
    ("custom", "Custom", "from Advanced settings"),
];

/// What a text box shows for a value: a length as "90 s" or "2 min".
fn box_text(kind: Kind, value: &str) -> String {
    match (kind, value.parse::<u32>()) {
        (Kind::Calc { .. }, Ok(n)) => cs::show_secs(n),
        _ => value.to_string(),
    }
}

fn edit_text(h: HWND) -> String {
    unsafe {
        let n = GetWindowTextLengthW(h).max(0) as usize;
        let mut buf = vec![0u16; n + 1];
        let got = GetWindowTextW(h, &mut buf).max(0) as usize;
        String::from_utf16_lossy(&buf[..got.min(n)])
    }
}

/// The config file's time, to notice a change made elsewhere (Cascade Settings).
fn stamp() -> Option<SystemTime> {
    std::fs::metadata(crate::config::path()).and_then(|m| m.modified()).ok()
}

/// A shortcut box that was clicked and is waiting for keys.
struct Capture {
    key: &'static str,
    /// The keys held now, shown as they're pressed (see `keygrab`).
    held: Vec<u16>,
    /// Why the last keys weren't taken.
    note: Option<String>,
}

/// A text box: its window, its row, the text it was loaded with (only a
/// box that was actually edited is written back) and where it was put.
struct Edit {
    hwnd: HWND,
    row: usize,
    loaded: String,
    at: Option<RECT>,
}

/// A list's box: its row, its place in the list, and its rect in logical units.
type BoxSpot = (usize, usize, (f32, f32, f32, f32));

/// Game clips' settings, drawn over Clips' gallery.
pub struct View {
    hwnd: HWND,
    vals: cs::Settings,
    /// Where clips are saved, as the header says it (read once per change).
    folder: String,
    stamp: Option<SystemTime>,
    /// When the config file's time was last looked at (not every frame).
    looked: Instant,
    /// Comes in (0 to 1) and goes out again (see `close`).
    reveal: Spring,
    closing: bool,
    motion: bool,
    scroll: Spring,
    max_scroll: f32,
    last: Instant,
    edits: Vec<Edit>,
    font: HFONT,
    brush: HBRUSH,
    /// Where each text box goes this frame (row, rect in logical units), and
    /// each slider's track (row, x, y, w).
    places: Vec<(usize, (f32, f32, f32, f32))>,
    tracks: Vec<(usize, (f32, f32, f32))>,
    /// A slider being dragged: its row and the value it's at.
    drag: Option<(usize, f32)>,
    capture: Option<Capture>,
    /// When a shortcut was last taken (the keys let go of after it are its too).
    taken: Option<Instant>,
    /// A setting to scroll to once the rows are laid out, and one lit up.
    pending: Option<usize>,
    flash: Option<(usize, Instant)>,
    /// Each toggle's knob, sliding (by row).
    knobs: Vec<(usize, Spring)>,
    /// The microphones Windows has: (endpoint id, name).
    mics: Vec<(String, String)>,
    /// Advanced settings open, and how far (its rows unroll from under it).
    open: bool,
    unroll: Spring,
    /// How many boxes each list of apps shows, growing as one pops out (by row).
    grow: Vec<(usize, Spring)>,
    /// Where each list's boxes were drawn: (row, box, rect in logical units).
    boxes: Vec<BoxSpot>,
    /// The box of a list being typed in (row, box), and whether it's still to get the keyboard.
    typing: Option<(usize, usize)>,
    focus: bool,
    /// Rows being drawn only as pictures (unrolling): no clicks, no text boxes, no sliders.
    inert: bool,
}

impl View {
    /// Opens the settings in Clips' window `hwnd`, at row `key` if there's one.
    pub fn new(hwnd: HWND, key: Option<&str>) -> Self {
        let motion = crate::snapanim::windows_animates();
        let mut reveal = Spring::reveal(0.0);
        if motion {
            reveal.set(1.0);
        } else {
            reveal.snap(1.0);
        }
        let mut v = View {
            hwnd,
            vals: Config::load().clips,
            folder: String::new(),
            stamp: stamp(),
            looked: Instant::now(),
            reveal,
            closing: false,
            motion,
            scroll: Spring::new(0.0, 520.0, 46.0).pixels(),
            max_scroll: 0.0,
            last: Instant::now(),
            edits: Vec::new(),
            font: HFONT::default(),
            brush: HBRUSH::default(),
            places: Vec::new(),
            tracks: Vec::new(),
            drag: None,
            capture: None,
            taken: None,
            pending: None,
            flash: None,
            knobs: Vec::new(),
            mics: crate::winset::audio::devices(true),
            open: false,
            unroll: Spring::reveal(0.0),
            grow: Vec::new(),
            boxes: Vec::new(),
            typing: None,
            focus: false,
            inert: false,
        };
        applist::look(hwnd);
        v.folder = v.vals.folder().display().to_string();
        v.restyled();
        v.make_edits();
        v.go_to(key);
        v
    }

    /// Scrolls to setting `key` and lights it up for a moment.
    pub fn go_to(&mut self, key: Option<&str>) {
        let Some(i) = key.and_then(|k| ROWS.iter().position(|r| r.key == k)) else { return };
        // A setting under Advanced settings: open, at once.
        if advanced(ROWS[i].key) {
            self.open = true;
            self.unroll.snap(1.0);
        }
        self.pending = Some(i);
        self.flash = Some((i, Instant::now()));
        appwin_redraw(self.hwnd);
    }

    /// Goes out (Back): the boxes' text is kept first.
    pub fn close(&mut self) {
        self.commit_all();
        if self.capture.take().is_some() {
            crate::keygrab::stop();
        }
        self.closing = true;
        self.hide_edits();
        if self.motion {
            self.reveal.set(0.0);
        } else {
            self.reveal.snap(0.0);
        }
    }

    /// Gone: Clips can drop it.
    pub fn done(&self) -> bool {
        self.closing && self.reveal.value <= 0.01
    }

    /// How far in it is (Clips fades its gallery out by it).
    pub fn shown_by(&self) -> f32 {
        self.reveal.value.clamp(0.0, 1.0)
    }

    /// Something's moving: Clips' timer runs at the screen's pace.
    pub fn busy(&self) -> bool {
        !self.reveal.settled()
            || !self.scroll.settled()
            || !self.unroll.settled()
            || self.knobs.iter().chain(&self.grow).any(|(_, s)| !s.settled())
            || self.flash.is_some()
            || self.capture.is_some()
    }

    /// Steps what's moving; true to draw again.
    pub fn tick(&mut self) -> bool {
        let now = Instant::now();
        let dt = now.duration_since(self.last).as_secs_f32().min(0.05);
        self.last = now;
        let mut moved = self.reveal.step(dt);
        moved |= self.scroll.step(dt);
        moved |= self.unroll.step(dt);
        for (_, s) in self.knobs.iter_mut().chain(&mut self.grow) {
            moved |= s.step(dt);
        }
        if self.flash.is_some_and(|(_, t)| t.elapsed().as_secs_f32() > FLASH_S) {
            self.flash = None;
            moved = true;
        }
        moved || self.flash.is_some()
    }

    fn get(&self, key: &str) -> String {
        self.vals.get(key)
    }

    /// Writes one setting, and has the running Cascade read it.
    fn set(&mut self, key: &str, value: &str) {
        if self.vals.get(key) == value {
            return;
        }
        Config::set(key, value);
        self.vals.set(key, value);
        // Advanced picture settings: changing one makes Quality Custom.
        if matches!(key, "clips_quality" | "clips_fps" | "clips_resolution") && self.vals.preset != "custom" {
            Config::set("clips_preset", "custom");
            self.vals.set("clips_preset", "custom");
        }
        if key == "clips_folder" {
            self.folder = self.vals.folder().display().to_string();
        }
        self.stamp = stamp();
        tell_cascade();
        appwin_redraw(self.hwnd);
    }

    /// The config file changed elsewhere (Cascade Settings' switch): read it
    /// again, and boxes not being typed in show the new values.
    fn reread(&mut self) {
        if self.looked.elapsed().as_millis() < 500 {
            return;
        }
        self.looked = Instant::now();
        let now = stamp();
        if now == self.stamp {
            return;
        }
        self.stamp = now;
        self.vals = Config::load().clips;
        self.folder = self.vals.folder().display().to_string();
        let focus = unsafe { GetFocus() };
        for e in &mut self.edits {
            let r = &ROWS[e.row];
            if matches!(r.kind, Kind::Apps(_)) {
                continue;
            }
            let now = box_text(r.kind, &self.vals.get(r.key));
            if e.hwnd != focus && now != e.loaded {
                unsafe {
                    let _ = SetWindowTextW(e.hwnd, &HSTRING::from(now.as_str()));
                }
                e.loaded = now;
            }
        }
    }

    // ------------------------------------------------------------ text boxes --

    fn make_edits(&mut self) {
        for (i, r) in ROWS.iter().enumerate() {
            // A list of apps has one, for the box being typed in.
            let list = matches!(r.kind, Kind::Apps(_));
            if !list && !matches!(r.kind, Kind::Text | Kind::Calc { .. }) {
                continue;
            }
            let loaded = if list { String::new() } else { box_text(r.kind, &self.vals.get(r.key)) };
            let style = WS_CHILD | WS_TABSTOP | WINDOW_STYLE(0x80); // ES_AUTOHSCROLL
            let Ok(h) = (unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("EDIT"),
                    &HSTRING::from(loaded.as_str()),
                    style,
                    0,
                    0,
                    0,
                    0,
                    Some(self.hwnd),
                    Some(HMENU((EDIT_ID + i) as *mut _)),
                    Some(crate::appwin::instance()),
                    None,
                )
            }) else {
                continue;
            };
            unsafe {
                SendMessageW(h, WM_SETFONT, Some(WPARAM(self.font.0 as usize)), Some(LPARAM(1)));
            }
            crate::editbox::adopt(h);
            if list {
                crate::editbox::tell_keys(h);
            }
            self.edits.push(Edit { hwnd: h, row: i, loaded, at: None });
        }
    }

    fn hide_edits(&mut self) {
        for e in &mut self.edits {
            if e.at.take().is_some() {
                unsafe {
                    let _ = ShowWindow(e.hwnd, SW_HIDE);
                }
            }
        }
    }

    /// Puts each box where its row drew its field this frame (hidden when
    /// its row isn't showing or isn't wholly in view).
    fn place_edits(&mut self, view_h: f32) {
        let k = crate::appwin::scale(self.hwnd);
        let settled = !self.closing && self.reveal.value > 0.99;
        for e in &mut self.edits {
            let spot = self.places.iter().find(|(r, _)| *r == e.row).map(|&(_, r)| r);
            let want = spot.filter(|&(_, y, _, h)| settled && y >= TOP && y + h <= view_h).map(|(x, y, w, h)| {
                // Inside the drawn field, the text centred in it.
                let inner = (20.0 * k).round() as i32;
                let top = ((y + h / 2.0) * k).round() as i32 - inner / 2;
                RECT {
                    left: ((x + 10.0) * k).round() as i32,
                    top,
                    right: ((x + w - 10.0) * k).round() as i32,
                    bottom: top + inner,
                }
            });
            if want == e.at {
                continue;
            }
            unsafe {
                match want {
                    Some(r) => {
                        let _ = SetWindowPos(
                            e.hwnd,
                            None,
                            r.left,
                            r.top,
                            r.right - r.left,
                            r.bottom - r.top,
                            SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                        );
                    }
                    None => {
                        let _ = ShowWindow(e.hwnd, SW_HIDE);
                    }
                }
            }
            e.at = want;
        }
        // A box just opened to type in gets the keyboard once it's there.
        if self.focus {
            if let Some(e) = self.edits.iter().find(|e| e.at.is_some() && self.typing.is_some_and(|(r, _)| r == e.row))
            {
                self.focus = false;
                unsafe {
                    let _ = SetFocus(Some(e.hwnd));
                }
            }
        }
    }

    /// A text box lost the focus: its value, written if it changed.
    fn commit(&mut self, h: HWND) {
        let Some(e) = self.edits.iter().find(|e| e.hwnd == h) else { return };
        let (row, loaded) = (e.row, e.loaded.clone());
        let r = &ROWS[row];
        let text = edit_text(h).trim().to_string();
        if matches!(r.kind, Kind::Apps(_)) {
            if let Some((_, at)) = self.typing.take_if(|(t, _)| *t == row) {
                self.fill(row, at, &text);
            }
            return;
        }
        if text == loaded.trim() {
            return;
        }
        let value = match r.kind {
            // A length: read in seconds or minutes, kept in range, and shown as it's kept.
            Kind::Calc { min, max, .. } => {
                let secs = cs::read_secs(&text).map(|n| n.clamp(min, max));
                let shown = secs.map_or(loaded.clone(), cs::show_secs);
                unsafe {
                    let _ = SetWindowTextW(h, &HSTRING::from(shown.as_str()));
                }
                if let Some(e) = self.edits.iter_mut().find(|e| e.hwnd == h) {
                    e.loaded = shown;
                }
                match secs {
                    Some(n) => n.to_string(),
                    None => return,
                }
            }
            _ => {
                if let Some(e) = self.edits.iter_mut().find(|e| e.hwnd == h) {
                    e.loaded = text.clone();
                }
                text
            }
        };
        self.set(r.key, &value);
    }

    fn commit_all(&mut self) {
        let boxes: Vec<HWND> = self.edits.iter().map(|e| e.hwnd).collect();
        for h in boxes {
            self.commit(h);
        }
    }

    /// A text box's notification (from Clips' WM_COMMAND).
    pub fn command(&mut self, id: u16, code: u16) {
        use crate::editbox::{ENTERED, ESCAPED};
        if !matches!(code, EN_KILLFOCUS | ENTERED | ESCAPED) {
            return;
        }
        let Some(row) = (id as usize).checked_sub(EDIT_ID) else { return };
        let Some(h) = self.edits.iter().find(|e| e.row == row).map(|e| e.hwnd) else { return };
        if code == ESCAPED {
            self.typing = None;
        } else {
            self.commit(h);
        }
        if matches!(code, ENTERED | ESCAPED) {
            unsafe {
                let _ = SetFocus(Some(self.hwnd));
            }
            appwin_redraw(self.hwnd);
        }
    }

    // -------------------------------------------------------- lists of apps --

    /// The apps in row `i`'s list.
    fn apps(&self, i: usize) -> Vec<String> {
        applist::split(&self.vals.get(ROWS[i].key))
    }

    /// Puts `text` in box `at` of row `i`'s list (nothing takes the box away).
    fn fill(&mut self, i: usize, at: usize, text: &str) {
        let list = applist::put(&self.apps(i), at, text);
        self.last = Instant::now();
        self.set(ROWS[i].key, &list);
        appwin_redraw(self.hwnd);
    }

    /// Box `at` of row `i`'s list was clicked: its menu, under it.
    fn pick_app(&mut self, i: usize, at: usize) {
        let Kind::Apps(of) = ROWS[i].kind else { return };
        if let Some(&(_, _, (x, y, w, h))) = self.boxes.iter().find(|(r, b, _)| (*r, *b) == (i, at)) {
            let k = crate::appwin::scale(self.hwnd);
            let mut o = POINT::default();
            unsafe {
                let _ = ClientToScreen(self.hwnd, &mut o);
            }
            crate::menu::set_anchor(RECT {
                left: o.x + (x * k).round() as i32,
                top: o.y + (y * k).round() as i32,
                right: o.x + ((x + w) * k).round() as i32,
                bottom: o.y + ((y + h) * k).round() as i32,
            });
        }
        let list = self.apps(i);
        match applist::pick(self.hwnd, of, &list, at) {
            Some(Picked::App(app)) => self.fill(i, at, &app),
            Some(Picked::File) => {
                if let Some(app) = applist::choose() {
                    self.fill(i, at, &app);
                }
            }
            Some(Picked::Type) => {
                let text = list.get(at).cloned().unwrap_or_default();
                if let Some(e) = self.edits.iter().find(|e| e.row == i) {
                    unsafe {
                        let _ = SetWindowTextW(e.hwnd, &HSTRING::from(text.as_str()));
                        // What's there is picked, to type over (EM_SETSEL).
                        SendMessageW(e.hwnd, 0x00B1, Some(WPARAM(0)), Some(LPARAM(-1)));
                    }
                    self.typing = Some((i, at));
                    self.focus = true;
                }
            }
            None => {}
        }
        self.last = Instant::now();
    }

    /// How many boxes row `i` shows now (part of one while it pops out), and
    /// the height they take.
    fn boxes_h(&self, i: usize) -> (f32, f32) {
        let n = self.grow.iter().find(|(r, _)| *r == i).map_or(1.0, |(_, s)| s.value.max(1.0));
        (n, n * (CTL_H + BOX_GAP) - BOX_GAP)
    }

    /// A list's boxes, one under another from (x, y). The one after the last
    /// app is empty; a new one comes out from under the box above it.
    #[allow(clippy::too_many_arguments)]
    fn draw_apps(
        &mut self,
        p: &Painter,
        f: &Fonts,
        kit: &mut Kit,
        i: usize,
        of: Of,
        (x, y, w): (f32, f32, f32),
        view_h: f32,
    ) {
        let st = super::style();
        let h = CTL_H;
        let list = self.apps(i);
        let (n, _) = self.boxes_h(i);
        for at in 0..(n.ceil() as usize).min(MOST_BOXES) {
            let out = (n - at as f32).clamp(0.0, 1.0);
            let top = y + at as f32 * (h + BOX_GAP);
            if out <= 0.01 || top > view_h || top + h < TOP {
                continue;
            }
            let there = out > 0.98 && at <= list.len();
            if there && self.typing == Some((i, at)) {
                self.field(p, i, x, top, w);
                continue;
            }
            let id = LIST_ID + i as u32 * LIST_PARTS + at as u32 * 2;
            let (hot, down) = kit.lit(id);
            let (end_hot, _) = kit.lit(id + 1);
            let by = if there { top } else { top - (1.0 - out) * h };
            if !there {
                p.clip(x - 1.0, top - 1.0, w + 2.0, h * out + 2.0);
            }
            let rad = st.r(h, 6.0);
            p.rrect(
                x,
                by,
                w,
                h,
                rad,
                st.wash(if down {
                    0.03
                } else if hot {
                    0.09
                } else {
                    0.05
                }),
            );
            p.stroke_rrect(x + 0.5, by + 0.5, w - 1.0, h - 1.0, rad, st.line(), 1.0);
            let (text, ink, glyph) = match list.get(at) {
                Some(app) => (applist::shown(app), st.ink(0.92), 0xE711),
                None => (of.hint().to_string(), st.ink(0.55), 0xE70D),
            };
            p.text(&text, &f.body, x + 12.0, by, w - 12.0 - BOX_END, h, Align::Left, ink);
            let ex = x + w - BOX_END;
            if end_hot {
                p.rrect(ex + 4.0, by + 4.0, BOX_END - 8.0, h - 8.0, (rad - 2.0).max(0.0), st.wash(0.10));
            }
            if let (Some(font), Some(c)) = (&f.icons, char::from_u32(glyph)) {
                let ink = st.ink(if end_hot { 0.95 } else { 0.65 });
                p.text(&c.to_string(), font, ex + 8.0, by + 8.0, 16.0, 16.0, Align::Center, ink);
            }
            if !there {
                p.unclip();
            } else if !self.inert && top >= TOP && top + h <= view_h {
                self.boxes.push((i, at, (x, top, w, h)));
                kit.hit(x, top, w, h, id);
                if at < list.len() {
                    kit.hit(ex, top, BOX_END, h, id + 1);
                }
            }
        }
    }

    /// The boxes' background, for WM_CTLCOLOREDIT.
    pub fn brush(&self) -> HBRUSH {
        self.brush
    }

    /// The apps' look changed (or the window moved to a screen of another scale).
    pub fn restyled(&mut self) {
        unsafe {
            let old = std::mem::replace(&mut self.brush, CreateSolidBrush(COLORREF(super::edit_colours().1)));
            if !old.is_invalid() {
                let _ = DeleteObject(old.into());
            }
            let k = crate::appwin::scale(self.hwnd);
            let old = std::mem::replace(&mut self.font, crate::gfx::edit_font((14.0 * k).round() as i32, 400));
            for e in &self.edits {
                SendMessageW(e.hwnd, WM_SETFONT, Some(WPARAM(self.font.0 as usize)), Some(LPARAM(1)));
                let _ = InvalidateRect(Some(e.hwnd), None, true);
            }
            if !old.is_invalid() {
                let _ = DeleteObject(old.into());
            }
        }
    }

    // ---------------------------------------------------------------- input --

    /// A button of this view was clicked: true if it was one.
    pub fn press(&mut self, id: u32) -> bool {
        if id == BACK {
            self.close();
            return true;
        }
        if (LIST_ID..LIST_ID + ROWS.len() as u32 * LIST_PARTS).contains(&id) {
            if self.capture.take().is_some() {
                crate::keygrab::stop();
            }
            self.commit_all();
            let (i, part) = (((id - LIST_ID) / LIST_PARTS) as usize, (id - LIST_ID) % LIST_PARTS);
            let at = part as usize / 2;
            if part % 2 == 1 {
                self.fill(i, at, "");
            } else {
                self.pick_app(i, at);
            }
            appwin_redraw(self.hwnd);
            return true;
        }
        if id < ROW_ID || id >= ROW_ID + ROWS.len() as u32 * PARTS {
            return false;
        }
        let (i, part) = (((id - ROW_ID) / PARTS) as usize, (id - ROW_ID) % PARTS);
        let r = &ROWS[i];
        if !matches!(r.kind, Kind::Keys) && self.capture.take().is_some() {
            crate::keygrab::stop();
        }
        match r.kind {
            Kind::Toggle => {
                let on = self.get(r.key) == "true";
                self.set(r.key, if on { "false" } else { "true" });
            }
            Kind::Choice(opts) if part >= 1 => {
                if let Some((v, _)) = opts.get(part as usize - 1) {
                    self.set(r.key, v);
                }
            }
            Kind::Keys => {
                // A second click on the box waiting leaves it.
                if self.capture.as_ref().is_some_and(|c| c.key == r.key) {
                    self.capture = None;
                    crate::keygrab::stop();
                } else {
                    self.capture = Some(Capture { key: r.key, held: Vec::new(), note: None });
                    crate::keygrab::start(self.hwnd);
                }
                self.last = Instant::now();
            }
            Kind::Button(_) => self.button(r.key),
            Kind::Pick => self.pick_mic(),
            Kind::Expand => {
                self.open = !self.open;
                let to = if self.open { 1.0 } else { 0.0 };
                if self.motion {
                    self.unroll.set(to);
                } else {
                    self.unroll.snap(to);
                }
                self.last = Instant::now();
            }
            Kind::Calc { .. } if part == 1 => self.pick_preset(),
            Kind::Text if part == 1 && r.key == "clips_folder" => self.browse(),
            _ => {}
        }
        appwin_redraw(self.hwnd);
        true
    }

    /// The microphone's name for its button.
    fn mic_label(&self) -> String {
        let id = &self.vals.mic_device;
        if id.is_empty() {
            return "Default microphone".into();
        }
        match self.mics.iter().find(|(d, _)| d == id) {
            Some((_, name)) => name.clone(),
            None => "Not plugged in".into(),
        }
    }

    /// Lists the microphones and has one picked (the first entry is the default).
    fn pick_mic(&mut self) {
        self.mics = crate::winset::audio::devices(true);
        let mut names = vec!["Default microphone".to_string()];
        names.extend(self.mics.iter().map(|(_, n)| n.clone()));
        let cur = match self.mics.iter().position(|(d, _)| *d == self.vals.mic_device) {
            Some(i) => i + 1,
            None => 0,
        };
        let Some(i) = crate::winset::pick(self.hwnd, &names, Some(cur)) else { return };
        let id = if i == 0 { String::new() } else { self.mics[i - 1].0.clone() };
        self.set("clips_mic_device", &id);
    }

    /// The quality preset, from a calculator's drop-down.
    fn pick_preset(&mut self) {
        let names: Vec<String> = PRESETS.iter().map(|(_, n, what)| format!("{n}   \u{00B7}   {what}")).collect();
        let cur = PRESETS.iter().position(|(v, _, _)| *v == self.vals.preset);
        let Some(i) = crate::winset::pick(self.hwnd, &names, cur) else { return };
        self.set("clips_preset", PRESETS[i].0);
    }

    /// Windows' folder picker, for where clips are saved.
    fn browse(&mut self) {
        let Some(dir) = pick_folder(&self.vals.folder()) else { return };
        let text = dir.to_string_lossy().to_string();
        self.set("clips_folder", &text);
        if let Some(e) = self.edits.iter_mut().find(|e| ROWS[e.row].key == "clips_folder") {
            unsafe {
                let _ = SetWindowTextW(e.hwnd, &HSTRING::from(text.as_str()));
            }
            e.loaded = text;
        }
    }

    fn button(&mut self, key: &str) {
        match key {
            "clips_open" => crate::shell::open_file(&self.vals.folder()),
            "clips_import" => crate::clipimport::open_window(),
            "clips_cue_test" => {
                use crate::capture::cue::{play, Cue};
                // Both, one after the other (each is a sound of its own).
                let volume = self.vals.cue_volume;
                crate::named("clip cue test", move || {
                    play(Cue::Saved, volume);
                    std::thread::sleep(std::time::Duration::from_millis(900));
                    play(Cue::Problem, volume);
                });
            }
            "clips_timeline_clear" => {
                if !crate::winset::confirm(self.hwnd, "Delete the timeline? Clips you saved stay.") {
                    return;
                }
                let root = crate::clips::timeline_root(&self.vals.folder());
                // Pieces being written now stay (the game's still playing); the rest go.
                crate::named("clips timeline clear", move || {
                    for e in std::fs::read_dir(&root).into_iter().flatten().flatten() {
                        let _ = std::fs::remove_dir_all(e.path());
                    }
                });
            }
            _ => {}
        }
    }

    /// The pointer, outside any button (sliders); true if it was used.
    pub fn mouse(&mut self, ev: Mouse, x: f32, y: f32) -> bool {
        // The value under the pointer, on the slider's steps.
        let value_at = |(tx, _, tw): (f32, f32, f32), kind: Kind, x: f32| {
            let Kind::Slider { min, max, step, .. } = kind else { return 0.0 };
            let t = ((x - tx) / tw).clamp(0.0, 1.0);
            (((min + (max - min) * t) / step).round() * step).clamp(min, max)
        };
        match ev {
            Mouse::Down => {
                if self.capture.take().is_some() {
                    crate::keygrab::stop();
                }
                let hit = self
                    .tracks
                    .iter()
                    .find(|&&(_, (tx, ty, tw))| x >= tx - 8.0 && x <= tx + tw + 8.0 && (y - ty).abs() <= 14.0);
                let Some(&(i, track)) = hit else { return false };
                self.drag = Some((i, value_at(track, ROWS[i].kind, x)));
                true
            }
            Mouse::Move => {
                let Some((i, _)) = self.drag else { return false };
                let Some(&(_, track)) = self.tracks.iter().find(|(r, _)| *r == i) else { return false };
                self.drag = Some((i, value_at(track, ROWS[i].kind, x)));
                true
            }
            Mouse::Up => {
                let Some((i, v)) = self.drag.take() else { return false };
                self.set(ROWS[i].key, &format!("{v:.0}"));
                true
            }
            _ => false,
        }
    }

    pub fn wheel(&mut self, delta: i32) -> bool {
        let to = (self.scroll.target - delta as f32 * 0.6).clamp(0.0, self.max_scroll);
        if self.motion {
            self.scroll.set(to);
        } else {
            self.scroll.snap(to);
        }
        self.last = Instant::now();
        true
    }

    /// Keys are being read for a shortcut box (or let go of after one).
    pub fn capturing(&self) -> bool {
        self.capture.is_some() || self.taken.is_some_and(|t| t.elapsed().as_secs_f32() < LET_GO_S)
    }

    /// A key went down; true if it was used.
    pub fn key(&mut self, vk: u16) -> bool {
        // A shortcut box reads its keys itself (see `grabbed`).
        if self.capture.is_some() {
            return true;
        }
        match VIRTUAL_KEY(vk) {
            VK_ESCAPE | VK_BROWSER_BACK => {
                self.close();
                true
            }
            VK_PRIOR | VK_NEXT => self.wheel(if VIRTUAL_KEY(vk) == VK_PRIOR { 600 } else { -600 }),
            VK_HOME => self.wheel(i32::MAX / 2),
            VK_END => self.wheel(-(i32::MAX / 2)),
            _ => false,
        }
    }

    /// The keys pressed into a shortcut box changed (`keygrab::message`):
    /// the shortcut, once they're let go of (Esc stops, Backspace or Delete
    /// alone clears it).
    pub fn grabbed(&mut self) {
        use crate::keygrab::Grab;
        let Some(news) = crate::keygrab::take() else { return };
        appwin_redraw(self.hwnd);
        let Some(cap) = &mut self.capture else { return };
        match news {
            Grab::Held(keys) => {
                cap.held = keys;
                cap.note = None;
            }
            Grab::Cancelled => self.capture = None,
            Grab::Done(keys) => self.capture_keys(&keys),
        }
    }

    /// Keys pressed and let go of in the waiting box: its shortcut, or why
    /// not (and the box waits on).
    fn capture_keys(&mut self, vks: &[u16]) {
        use crate::capture::keys;
        let Some(cap) = &mut self.capture else { return };
        let key = cap.key;
        let (mods, vk) = split_keys(vks);
        if mods == 0 && matches!(vk, Some(0x08 | 0x2E)) {
            self.capture = None;
            self.set(key, "");
            return;
        }
        let note = match vk {
            None => Some("Add a key to that, like F9".to_string()),
            Some(vk) => match keys::text(mods, vk) {
                None if keys::key_name(vk).is_some() => Some("Add Ctrl, Alt or Shift to that key".to_string()),
                None => Some("That key can't be used; try an F key".to_string()),
                Some(text) => match KEYS.iter().find(|k| **k != key && keys::same(&self.vals.get(k), &text)) {
                    Some(k) => {
                        let what = ROWS.iter().find(|r| r.key == *k).map_or("", |r| r.title);
                        Some(format!("{text} is {what}"))
                    }
                    None => {
                        self.capture = None;
                        self.taken = Some(Instant::now());
                        self.set(key, &text);
                        return;
                    }
                },
            },
        };
        if let Some(cap) = &mut self.capture {
            cap.held.clear();
            cap.note = note;
        }
        crate::keygrab::start(self.hwnd);
    }

    // -------------------------------------------------------------- drawing --

    /// The control's width, and whether it sits under the row's text (too wide beside it).
    fn ctl_w(p: &Painter, f: &Fonts, r: &Row, card_w: f32) -> (f32, bool) {
        let w = match r.kind {
            Kind::Toggle => 92.0,
            Kind::Choice(opts) => opts.iter().map(|(_, l)| (p.measure(l, &f.body) + 28.0).max(64.0)).sum(),
            Kind::Keys => 200.0,
            Kind::Text if r.key == "clips_folder" => 320.0 + BROWSE_W + 8.0,
            Kind::Text | Kind::Apps(_) => 260.0,
            Kind::Slider { .. } => 280.0,
            Kind::Pick => 300.0,
            Kind::Button(label) => (p.measure(label, &f.body) + 40.0).max(110.0),
            Kind::Head | Kind::Calc { .. } | Kind::Expand => 0.0,
        };
        (w, w > card_w * 0.5)
    }

    /// A row's height: its text (the description wrapped) and, under it or beside it, its control.
    fn row_h(&self, p: &Painter, f: &Fonts, i: usize, card_w: f32, live: Option<&Live>) -> f32 {
        let r = &ROWS[i];
        match r.kind {
            Kind::Head => return HEAD_H,
            Kind::Expand => return EXPAND_H,
            Kind::Calc { .. } => {
                let note = live.map_or(0.0, |l| LIVE_GAP + Self::lines(p, f, &l.text, card_w - 2.0 * PAD) * LINE);
                return CALC_H + note;
            }
            _ => {}
        }
        let (cw, under) = Self::ctl_w(p, f, r, card_w);
        let text_w = if under { card_w - 2.0 * PAD } else { card_w - 3.0 * PAD - cw };
        let text = Self::text_h(p, f, r, text_w, live);
        // A list grows down from beside (or under) its text.
        let more = if matches!(r.kind, Kind::Apps(_)) { self.boxes_h(i).1 - CTL_H } else { 0.0 };
        let h = if under { 14.0 + text + UNDER + CTL_H + 14.0 } else { (text + 28.0).max(CTL_H + 28.0) };
        h.max(56.0) + more
    }

    /// Draws the settings page; `w` by `h` is the window.
    pub fn draw(&mut self, p: &Painter, f: &Fonts, w: f32, h: f32, kit: &mut Kit) {
        self.reread();
        let st = super::style();
        let t = self.reveal.value.clamp(0.0, 1.0);
        let lift = (1.0 - t) * 28.0;
        let unrolled = self.unroll.value.clamp(0.0, 1.0);
        let get = |k: &str| self.vals.get(k);
        let rows = visible(&get, unrolled > 0.001);
        // Each list's boxes: its apps and an empty one, the last popping out as it's needed.
        for &i in &rows {
            if !matches!(ROWS[i].kind, Kind::Apps(_)) {
                continue;
            }
            let n = (self.apps(i).len() + 1).min(MOST_BOXES) as f32;
            match self.grow.iter_mut().find(|(r, _)| *r == i) {
                Some((_, s)) if self.motion => s.set(n),
                Some((_, s)) => s.snap(n),
                None => self.grow.push((i, Spring::reveal(n))),
            }
        }
        // Scrolled by whole pixels, so text (drawn on whole pixels) and the
        // boxes around it move as one instead of a pixel apart now and then.
        let k = crate::appwin::scale(self.hwnd).max(0.5);

        p.faded(t, 0.0, 0.0, w, h, || {
            p.translate(0.0, lift);
            // The header: back, the title, and whether clips are on.
            kit.round(p, f, 32.0, 32.0, 16.0, 0xE72B, Look::Plain, BACK);
            p.text("Clips settings", &f.title, 60.0, 8.0, w - 84.0, 30.0, Align::Left, st.ink(0.95));
            let sub = if self.vals.on {
                format!("Game clips is on \u{00B7} saved to {}", self.folder)
            } else {
                "Game clips is off: nothing records until you turn it on".to_string()
            };
            p.text(&sub, &f.small, 60.0, 38.0, w - 84.0, 18.0, Align::Left, st.ink(0.6));

            // The rows, in a column (centred in a wide window), scrolled.
            let card_w = (w - 48.0).min(MOST_W);
            let x0 = (w - card_w) / 2.0;
            // What the limits really keep at this quality; heights follow the
            // committed values, so a slider being dragged doesn't shift the rows.
            let screen = cs::main_screen();
            let notes = |s: &cs::Settings| rows.iter().map(|&i| live(ROWS[i].key, s, screen)).collect::<Vec<_>>();
            let sized = notes(&self.vals);
            let drawn = match self.drag {
                Some((d, v)) => {
                    let mut s = self.vals.clone();
                    s.set(ROWS[d].key, &v.to_string());
                    notes(&s)
                }
                None => sized.clone(),
            };
            let heights: Vec<f32> =
                rows.iter().zip(&sized).map(|(&i, l)| self.row_h(p, f, i, card_w, l.as_ref())).collect();
            // Advanced settings' rows take their room as they unroll.
            let room = |n: usize| {
                let full = heights[n] + ROW_GAP;
                if advanced(ROWS[rows[n]].key) {
                    full * unrolled
                } else {
                    full
                }
            };
            let total: f32 = (0..rows.len()).map(room).sum::<f32>() + 24.0;
            // The rows sit on one layer over the window, down to just above its foot.
            let foot = h - FOOT_GAP;
            self.max_scroll = (total - (foot - TOP)).max(0.0);
            // A setting asked for: scrolled to, once its place is known.
            if let Some(want) = self.pending.take() {
                let at = rows.iter().position(|&i| i == want);
                if let Some(n) = at {
                    let y: f32 = (0..n).map(room).sum();
                    let to = (y - 24.0).clamp(0.0, self.max_scroll);
                    if self.motion && t > 0.5 {
                        self.scroll.set(to);
                    } else {
                        self.scroll.snap(to);
                    }
                }
            }
            if self.scroll.target > self.max_scroll {
                self.scroll.snap(self.max_scroll);
            }
            self.places.clear();
            self.tracks.clear();
            self.boxes.clear();
            st.sheet(p, x0 - 12.0, TOP - 4.0, card_w + 24.0, foot - TOP + 4.0);
            p.clip(x0 - 12.0, TOP - 3.0, card_w + 24.0, foot - TOP + 2.0);
            let scroll = (self.scroll.value * k).round() / k;
            let mut y = TOP + 4.0 - scroll;
            let mut n = 0;
            while n < rows.len() {
                if !advanced(ROWS[rows[n]].key) {
                    let rh = heights[n];
                    if y + rh >= TOP && y <= foot {
                        self.draw_row(
                            p,
                            f,
                            kit,
                            rows[n],
                            x0,
                            y,
                            card_w,
                            rh,
                            foot,
                            drawn[n].as_ref(),
                            sized[n].as_ref(),
                        );
                    }
                    y += rh + ROW_GAP;
                    n += 1;
                    continue;
                }
                // Advanced settings' rows, unrolling from under it: drawn in
                // place and shown as far as it's open (only pictures till it's there).
                let end = (n..rows.len()).find(|&m| !advanced(ROWS[rows[m]].key)).unwrap_or(rows.len());
                let shown: f32 = (n..end).map(room).sum();
                let (top, bottom) = (y.max(TOP), (y + shown).min(foot));
                if bottom > top + 0.5 {
                    self.inert = unrolled < 0.999;
                    kit.quiet(self.inert);
                    p.clip(x0 - 12.0, top, card_w + 24.0, bottom - top);
                    let mut ry = y;
                    for m in n..end {
                        let rh = heights[m];
                        if ry + rh >= top && ry <= bottom {
                            self.draw_row(
                                p,
                                f,
                                kit,
                                rows[m],
                                x0,
                                ry,
                                card_w,
                                rh,
                                foot,
                                drawn[m].as_ref(),
                                sized[m].as_ref(),
                            );
                        }
                        ry += rh + ROW_GAP;
                    }
                    p.unclip();
                    kit.quiet(false);
                    self.inert = false;
                }
                y += shown;
                n = end;
            }
            p.unclip();
            p.translate(0.0, 0.0);
        });
        self.place_edits(h - FOOT_GAP);
        // Toggles' knobs going where they're set.
        let motion = self.motion;
        for (i, r) in ROWS.iter().enumerate() {
            if !matches!(r.kind, Kind::Toggle) {
                continue;
            }
            let on = if self.vals.get(r.key) == "true" { 1.0 } else { 0.0 };
            match self.knobs.iter_mut().find(|(k, _)| *k == i) {
                Some((_, s)) if motion => s.set(on),
                Some((_, s)) => s.snap(on),
                None => self.knobs.push((i, Spring::new(on, 700.0, 48.0))),
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_row(
        &mut self,
        p: &Painter,
        f: &Fonts,
        kit: &mut Kit,
        i: usize,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        view_h: f32,
        live: Option<&Live>,
        sized: Option<&Live>,
    ) {
        let st = super::style();
        let r = &ROWS[i];
        match r.kind {
            Kind::Head => {
                p.text(r.title, &f.body, x + 4.0, y + h - 30.0, w, 24.0, Align::Left, st.ink(0.95));
                return;
            }
            Kind::Calc { .. } => {
                self.draw_calc(p, f, kit, i, (x, y, w, h), view_h, live);
                return;
            }
            _ => {}
        }
        let id = ROW_ID + i as u32 * PARTS;
        let rad = st.r(h, 8.0);
        st.surface(p, x, y, w, h, rad, Depth::Raised);
        // A whole toggle row is its switch (and Advanced settings' its button).
        let (hot, down) = kit.lit(id);
        if matches!(r.kind, Kind::Toggle | Kind::Expand) && hot {
            p.rrect(x, y, w, h, rad, st.wash(if down { 0.03 } else { 0.05 }));
        }
        self.flash_ring(p, i, (x, y, w, h), rad);
        if matches!(r.kind, Kind::Expand) {
            p.text(r.title, &f.body, x + PAD, y, w - 2.0 * PAD - 40.0, h, Align::Left, st.ink(0.94));
            // The chevron turns over as the rows under it unroll.
            let (cx, cy) = (x + w - PAD - 8.0, y + h / 2.0);
            if let (Some(font), Some(c)) = (&f.icons, char::from_u32(0xE70D)) {
                p.rotated(180.0 * self.unroll.value.clamp(0.0, 1.0), cx, cy, || {
                    p.text(&c.to_string(), font, cx - 8.0, cy - 8.0, 16.0, 16.0, Align::Center, st.ink(0.75));
                });
            }
            let top = y.max(TOP);
            if !self.inert && y + h > top && top < view_h {
                kit.hit(x, top, w, (y + h).min(view_h) - top, id);
            }
            return;
        }
        let (cw, under) = Self::ctl_w(p, f, r, w);
        let text_w = if under { w - 2.0 * PAD } else { w - 3.0 * PAD - cw };
        // A list's text stays by its first box.
        let more = if matches!(r.kind, Kind::Apps(_)) { self.boxes_h(i).1 - CTL_H } else { 0.0 };
        let first = h - more;
        let ty = if under { y + 14.0 } else { y + (first - Self::text_h(p, f, r, text_w, sized)) / 2.0 };
        p.text(r.title, &f.body, x + PAD, ty, text_w, 22.0, Align::Left, st.ink(0.94));
        // While a shortcut box waits, its row says what to do (or why the keys weren't taken).
        let waiting = self.capture.as_ref().filter(|c| c.key == r.key);
        let (desc, tone) = match waiting {
            Some(Capture { note: Some(n), .. }) => (n.as_str(), Color(0.98, 0.76, 0.36, 1.0)),
            Some(_) => ("Press the keys. Esc stops; Backspace clears it.", st.ink(0.7)),
            None => (r.desc, st.ink(0.6)),
        };
        if !desc.is_empty() {
            p.text_wrap(desc, &f.small, x + PAD, ty + 22.0, text_w, h - (ty - y) - 22.0, tone);
        }
        if let Some(l) = live {
            let at = ty + 22.0 + Self::lines(p, f, desc, text_w) * LINE + LIVE_GAP;
            let tone = if l.warn { Color(0.98, 0.76, 0.36, 1.0) } else { st.ink(0.8) };
            p.text_wrap(&l.text, &f.small, x + PAD, at, text_w, (y + h - at).max(LINE), tone);
        }
        let (cx, cy) =
            if under { (x + PAD, y + first - 14.0 - CTL_H) } else { (x + w - PAD - cw, y + (first - CTL_H) / 2.0) };
        self.draw_ctl(p, f, kit, i, (cx, cy, cw), (x, y, w, h), view_h);
    }

    /// How many lines `text` wraps to in `w` (a little over what the words
    /// measure, for where lines break).
    fn lines(p: &Painter, f: &Fonts, text: &str, w: f32) -> f32 {
        if text.is_empty() {
            0.0
        } else {
            ((p.measure(text, &f.small) * 1.08) / w.max(80.0)).ceil()
        }
    }

    fn text_h(p: &Painter, f: &Fonts, r: &Row, text_w: f32, live: Option<&Live>) -> f32 {
        let desc = 22.0 + Self::lines(p, f, r.desc, text_w) * LINE;
        match live {
            Some(l) => desc + LIVE_GAP + Self::lines(p, f, &l.text, text_w) * LINE,
            None => desc,
        }
    }

    /// Shown from search: outlined in the accent colour for a moment.
    fn flash_ring(&self, p: &Painter, i: usize, (x, y, w, h): (f32, f32, f32, f32), rad: f32) {
        if let Some((_, at)) = self.flash.filter(|(k, _)| *k == i) {
            let a = (1.0 - (at.elapsed().as_secs_f32() - FLASH_S + 0.6).max(0.0) / 0.6).clamp(0.0, 1.0);
            p.stroke_rrect(x + 1.0, y + 1.0, w - 2.0, h - 2.0, rad, super::style().accent.alpha(a), 2.0);
        }
    }

    /// A text box's field, in its colour: the native box is put in it (see `place_edits`).
    fn field(&mut self, p: &Painter, i: usize, x: f32, y: f32, w: f32) {
        let st = super::style();
        let h = CTL_H;
        let (_, back) = super::edit_colours();
        let fill = Color(
            (back & 0xFF) as f32 / 255.0,
            ((back >> 8) & 0xFF) as f32 / 255.0,
            ((back >> 16) & 0xFF) as f32 / 255.0,
            1.0,
        );
        let rad = st.r(h, 6.0);
        p.rrect(x, y, w, h, rad, fill);
        p.stroke_rrect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, rad, st.line(), 1.0);
        let focused = self.edits.iter().any(|e| e.row == i && e.hwnd == unsafe { GetFocus() });
        if focused {
            p.rrect(x + rad / 2.0, y + h - 2.0, w - rad, 2.0, 1.0, st.accent);
        }
        if !self.inert {
            self.places.push((i, (x, y, w, h)));
        }
    }

    /// A calculator row, as Steam's: the length (a box) times the quality
    /// preset (a drop-down) equals about how much memory (or disk) it takes.
    #[allow(clippy::too_many_arguments)]
    fn draw_calc(
        &mut self,
        p: &Painter,
        f: &Fonts,
        kit: &mut Kit,
        i: usize,
        (x, y, w, h): (f32, f32, f32, f32),
        view_h: f32,
        live: Option<&Live>,
    ) {
        let st = super::style();
        let r = &ROWS[i];
        let Kind::Calc { disk, .. } = r.kind else { return };
        let rad = st.r(h, 8.0);
        st.surface(p, x, y, w, h, rad, Depth::Raised);
        self.flash_ring(p, i, (x, y, w, h), rad);
        // Three columns, a sign between each: length, preset, what it takes.
        let inner = w - 2.0 * PAD;
        let sign = 36.0;
        let len_w = (inner * 0.26).clamp(120.0, 180.0);
        let pick_w = (inner * 0.32).clamp(150.0, 240.0);
        let lx = x + PAD;
        let px = lx + len_w + sign;
        let ax = px + pick_w + sign;
        let aw = (x + w - PAD - ax).max(0.0);
        let (ly, fy) = (y + 12.0, y + 34.0);
        let label = st.ink(0.6);
        p.text(r.title, &f.small, lx, ly, len_w, 18.0, Align::Left, label);
        p.text("Quality preset", &f.small, px, ly, pick_w, 18.0, Align::Left, label);
        p.text(if disk { "Disk space" } else { "Memory" }, &f.small, ax, ly, aw, 18.0, Align::Right, label);
        self.field(p, i, lx, fy, len_w);
        let sign_ink = st.ink(0.45);
        p.text("\u{00D7}", &f.title, lx + len_w, fy, sign, CTL_H, Align::Center, sign_ink);
        p.text("=", &f.title, px + pick_w, fy, sign, CTL_H, Align::Center, sign_ink);
        // The preset's drop-down (the same setting as Quality preset's buttons).
        let clickable = !self.inert && fy >= TOP && fy + CTL_H <= view_h;
        let was = kit.quiet_now();
        kit.quiet(was || !clickable);
        kit.button(p, f, px, fy, pick_w, CTL_H, "", None, Look::Soft, ROW_ID + i as u32 * PARTS + 1);
        kit.quiet(was);
        let name = PRESETS.iter().find(|(v, _, _)| *v == self.vals.preset).map_or("Custom", |(_, n, _)| n);
        p.text(name, &f.body, px + 12.0, fy, pick_w - 44.0, CTL_H, Align::Left, st.ink(0.92));
        if let (Some(font), Some(c)) = (&f.icons, char::from_u32(0xE70D)) {
            p.text(&c.to_string(), font, px + pick_w - 28.0, fy + 8.0, 16.0, 16.0, Align::Center, st.ink(0.7));
        }
        let answer = calc_answer(&self.vals, disk, cs::main_screen());
        p.text(&answer, &f.title, ax, fy, aw, CTL_H, Align::Right, st.ink(0.95));
        // Less than asked for: why, in amber.
        if let Some(l) = live {
            let at = y + CALC_H - 8.0 + LIVE_GAP;
            p.text_wrap(&l.text, &f.small, lx, at, inner, (y + h - at).max(LINE), Color(0.98, 0.76, 0.36, 1.0));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_ctl(
        &mut self,
        p: &Painter,
        f: &Fonts,
        kit: &mut Kit,
        i: usize,
        (x, y, w): (f32, f32, f32),
        card: (f32, f32, f32, f32),
        view_h: f32,
    ) {
        let st = super::style();
        let r = &ROWS[i];
        let id = ROW_ID + i as u32 * PARTS;
        let h = CTL_H;
        let value = self.vals.get(r.key);
        // Only what's in view takes clicks (the header covers the rest).
        let clickable = !self.inert && y >= TOP && y + h <= view_h;
        match r.kind {
            Kind::Toggle => {
                let t = self
                    .knobs
                    .iter()
                    .find(|(k, _)| *k == i)
                    .map_or(if value == "true" { 1.0 } else { 0.0 }, |(_, s)| s.value.clamp(0.0, 1.0));
                let (sw, sh) = (40.0, 20.0);
                let (sx, sy) = (x + w - sw, y + (h - sh) / 2.0);
                p.text(
                    if value == "true" { "On" } else { "Off" },
                    &f.body,
                    x,
                    y,
                    w - sw - 12.0,
                    h,
                    Align::Right,
                    st.ink(0.8),
                );
                if t > 0.01 {
                    p.rrect(sx, sy, sw, sh, sh / 2.0, st.accent.alpha(t));
                }
                p.stroke_rrect(sx + 0.5, sy + 0.5, sw - 1.0, sh - 1.0, sh / 2.0, st.ink(0.6 * (1.0 - t)), 1.0);
                let kr = 5.0 + t;
                let kx = sx + sh / 2.0 + (sw - sh) * t;
                let knob = if t > 0.5 { st.on_accent } else { st.ink(0.8) };
                p.circle(kx, sy + sh / 2.0, kr, knob);
                // The whole card is the switch (registered under the rest, so other parts win).
                let (cx, cy, cw, ch) = card;
                let top = cy.max(TOP);
                if !self.inert && cy + ch > top && top < view_h {
                    kit.hit(cx, top, cw, (cy + ch).min(view_h) - top, id);
                }
            }
            Kind::Choice(opts) => {
                let seg: Vec<f32> = opts.iter().map(|(_, l)| (p.measure(l, &f.body) + 28.0).max(64.0)).collect();
                let rad = st.r(h, 8.0);
                p.rrect(x, y, w, h, rad, st.wash(0.04));
                p.stroke_rrect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, rad, st.line(), 1.0);
                let mut sx = x;
                for (j, ((v, label), sw)) in opts.iter().zip(&seg).enumerate() {
                    let pid = id + 1 + j as u32;
                    let picked = *v == value;
                    let (hot, down) = kit.lit(pid);
                    if picked {
                        p.rrect(sx + 2.0, y + 2.0, sw - 4.0, h - 4.0, (rad - 2.0).max(0.0), st.accent);
                    } else if hot {
                        p.rrect(
                            sx + 2.0,
                            y + 2.0,
                            sw - 4.0,
                            h - 4.0,
                            (rad - 2.0).max(0.0),
                            st.wash(if down { 0.04 } else { 0.08 }),
                        );
                    }
                    let ink = if picked { st.on_accent } else { st.ink(0.88) };
                    p.text(label, &f.body, sx, y, *sw, h, Align::Center, ink);
                    if clickable {
                        kit.hit(sx, y, *sw, h, pid);
                    }
                    sx += sw;
                }
            }
            Kind::Keys => {
                let waiting = self.capture.as_ref().filter(|c| c.key == r.key);
                let (hot, _) = kit.lit(id);
                let rad = st.r(h, 6.0);
                p.rrect(x, y, w, h, rad, st.wash(if hot || waiting.is_some() { 0.09 } else { 0.05 }));
                let (edge, width) = if waiting.is_some() { (st.accent, 1.5) } else { (st.line(), 1.0) };
                p.stroke_rrect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, rad, edge, width);
                match waiting {
                    Some(c) => {
                        let text = held_text(&c.held);
                        p.text(&text, &f.small, x + 10.0, y, w - 20.0, h, Align::Left, st.ink(0.75));
                    }
                    None if value.trim().is_empty() => {
                        p.text("None", &f.body, x + 12.0, y, w - 24.0, h, Align::Left, st.ink(0.5));
                    }
                    // Each key a cap, as Windows' own shortcut boxes show them.
                    None => {
                        let mut kx = x + 8.0;
                        for part in value.split('+').map(str::trim).filter(|s| !s.is_empty()) {
                            let kw = p.measure(part, &f.small) + 16.0;
                            if kx + kw > x + w - 6.0 {
                                break;
                            }
                            p.rrect(kx, y + 5.0, kw, h - 10.0, 4.0, st.wash(0.10));
                            p.stroke_rrect(kx + 0.5, y + 5.5, kw - 1.0, h - 11.0, 4.0, st.line(), 1.0);
                            p.text(part, &f.small, kx, y + 5.0, kw, h - 10.0, Align::Center, st.ink(0.92));
                            kx += kw + 6.0;
                        }
                    }
                }
                if clickable {
                    kit.hit(x, y, w, h, id);
                }
            }
            Kind::Text => {
                // A folder's box leaves room for Browse beside it.
                let browse = r.key == "clips_folder";
                let (bx, w) = if browse { (x + w - BROWSE_W, w - BROWSE_W - 8.0) } else { (x, w) };
                if browse && clickable {
                    kit.button(p, f, bx, y, BROWSE_W, h, "Browse\u{2026}", None, Look::Soft, id + 1);
                }
                self.field(p, i, x, y, w);
            }
            Kind::Apps(of) => self.draw_apps(p, f, kit, i, of, (x, y, w), view_h),
            Kind::Slider { min, max, unit, .. } => {
                let v = match self.drag {
                    Some((d, v)) if d == i => v,
                    _ => value.parse::<f32>().unwrap_or(min),
                };
                let t = ((v - min) / (max - min)).clamp(0.0, 1.0);
                let (tx, tw) = (x + 86.0, w - 96.0);
                let ty = y + h / 2.0;
                p.text(&amount(v, unit), &f.body, x, y, 76.0, h, Align::Right, st.ink(0.85));
                p.rrect(tx, ty - 2.0, tw, 4.0, 2.0, st.wash(0.18));
                p.rrect(tx, ty - 2.0, tw * t, 4.0, 2.0, st.accent);
                let held = self.drag.is_some_and(|(d, _)| d == i);
                p.circle(tx + tw * t, ty, if held { 9.0 } else { 8.0 }, st.ink(0.95));
                p.circle(tx + tw * t, ty, if held { 4.0 } else { 5.0 }, st.accent);
                if clickable {
                    self.tracks.push((i, (tx, ty, tw)));
                }
            }
            Kind::Pick => {
                let name = self.mic_label();
                if clickable {
                    kit.button(p, f, x, y, w, h, &name, None, Look::Soft, id);
                }
            }
            Kind::Button(label) => {
                let look = if r.key == "clips_timeline_clear" { Look::Danger } else { Look::Soft };
                if clickable {
                    kit.button(p, f, x, y, w, h, label, None, look, id);
                }
            }
            Kind::Head | Kind::Calc { .. } | Kind::Expand => {}
        }
    }
}

/// Windows' folder picker, opened at `start`.
fn pick_folder(start: &std::path::Path) -> Option<std::path::PathBuf> {
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Shell::*;
    let start = start.to_path_buf();
    std::thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = dlg.GetOptions().ok()?;
        dlg.SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).ok()?;
        let _ = dlg.SetTitle(w!("Where to save clips"));
        if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(start.as_os_str()), None) {
            let _ = dlg.SetFolder(&item);
        }
        dlg.Show(None).ok()?;
        let item = dlg.GetResult().ok()?;
        let s = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = s.to_string().ok();
        CoTaskMemFree(Some(s.0 as *const _));
        path.map(std::path::PathBuf::from)
    })
    .join()
    .ok()
    .flatten()
}

/// Clips' window, drawn again.
fn appwin_redraw(hwnd: HWND) {
    crate::appwin::redraw(hwnd);
}

/// Has the running Cascade read the config file again (its game clips pick up
/// the change at once). With no Cascade running there's nothing to tell.
fn tell_cascade() {
    if let Some(main) = crate::helper::main_window() {
        unsafe {
            let _ = PostMessageW(Some(main), crate::msg::RELOAD, WPARAM(0), LPARAM(0));
        }
    }
}

impl Drop for View {
    fn drop(&mut self) {
        unsafe {
            for e in self.edits.drain(..) {
                let _ = DestroyWindow(e.hwnd);
            }
            if !self.brush.is_invalid() {
                let _ = DeleteObject(self.brush.into());
            }
            if !self.font.is_invalid() {
                let _ = DeleteObject(self.font.into());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(set: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> String {
        move |k: &str| {
            set.iter().find(|(s, _)| *s == k).map_or_else(|| cs::Settings::default().get(k), |(_, v)| v.to_string())
        }
    }

    #[test]
    fn every_setting_has_a_row() {
        // Every clips line of the config file is set here (nothing was lost moving them out of Settings).
        // (`clips` itself is the package's switch, in Cascade's Settings > Features.)
        for line in crate::config::DEFAULT.lines().filter(|l| l.starts_with("clips")) {
            let key = line.split_once('=').unwrap().0.trim();
            assert!(key == "clips" || has(key), "{key} has no row in Clips' settings");
        }
        assert!(!has("clips"), "the package's switch isn't one of Clips' own settings");
        // The rows kept with clipping off are real rows.
        assert!(WITHOUT_CLIPPING.iter().all(|k| has(k)));
        // Keys are unique.
        let mut keys: Vec<_> = ROWS.iter().map(|r| r.key).collect();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), ROWS.len());
    }

    #[test]
    fn clipping_off_leaves_what_still_works() {
        let keys = |g: &dyn Fn(&str) -> String| visible(g, false).into_iter().map(|i| ROWS[i].key).collect::<Vec<_>>();
        let off = keys(&with(&[("clips_capture", "false")]));
        // The switch stays (to turn it back on), with screenshots and saving...
        assert!(off.contains(&"clips_capture") && off.contains(&"clips_shot_key") && off.contains(&"clips_folder"));
        // ...but nothing about recording does.
        assert!(!off.contains(&"clips_key") && !off.contains(&"clips_seconds") && !off.contains(&"clips_preset"));
        let on = keys(&with(&[]));
        assert!(on.contains(&"clips_capture") && on.contains(&"clips_key"));
    }

    #[test]
    fn rows_follow_other_settings() {
        let keys = |g: &dyn Fn(&str) -> String| visible(g, false).into_iter().map(|i| ROWS[i].key).collect::<Vec<_>>();
        let normal = keys(&with(&[]));
        assert!(
            normal.contains(&"clips_key")
                && normal.contains(&"clips_seconds")
                && normal.contains(&"clips_timeline_seconds")
        );
        // Advanced settings hide their rows until opened; limits set by hand show theirs.
        assert!(!normal.contains(&"clips_quality") && normal.contains(&"clips_advanced"));
        let open = |g: &dyn Fn(&str) -> String| visible(g, true).into_iter().map(|i| ROWS[i].key).collect::<Vec<_>>();
        assert!(open(&with(&[])).contains(&"clips_quality") && !open(&with(&[])).contains(&"clips_ram_mb"));
        assert!(open(&with(&[("clips_limits", "manual")])).contains(&"clips_ram_mb"));
        assert!(!normal.contains(&"clips_audio_include"));
        // By hand: no clip key, length or timeline, and the Timeline heading goes with them.
        let manual = keys(&with(&[("clips_mode", "manual")]));
        assert!(!manual.contains(&"clips_key") && !manual.contains(&"clips_timeline"));
        assert!(!manual.contains(&"h_clips_timeline"));
        let everything = keys(&with(&[("clips_target", "everything")]));
        assert!(!everything.contains(&"clips_games") && !everything.contains(&"h_clips_games"));
        assert!(keys(&with(&[("clips_audio", "picked")])).contains(&"clips_audio_include"));
    }

    #[test]
    fn amounts_read_well() {
        assert_eq!(amount(1024.0, "MB"), "1 GB");
        assert_eq!(amount(1536.0, "MB"), "1.5 GB");
        assert_eq!(amount(512.0, "MB"), "512 MB");
        assert_eq!(amount(20.0, "GB"), "20 GB");
    }
}
