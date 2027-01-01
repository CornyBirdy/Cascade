//! Clips (`cascade.exe --clips [clip]`): the game clips and recordings that
//! game capture saved (see `capture`) and its screenshots (`shots`), as a
//! gallery of thumbnails: both or either, all of them or a game's, grouped by
//! game or time (`pick`), and several can be picked to copy, favourite or
//! delete together (`select`). A clip (or a timeline session) opens in a viewer: play it, move along
//! its timeline (with the bookmarks set while playing on it, and what the game
//! said happened: `moments`, and a small picture of wherever the pointer is
//! over it: `peek`), rename it, show
//! it in its folder or send it to the Recycle Bin. Its Edit button brings in
//! the editing tools: pick a part and save it as a clip of its own or cut the
//! clip down to it, bookmark more, and choose which sound tracks to keep.
//!
//! Cutting copies the picture and sound as they are (see `crate::clips::cut`),
//! from the keyframe at or before the start (one comes every second).
//!
//! Share (in a clip's header, or by Clip on the timeline) slides a panel in at the right: copy the clip or the
//! frame showing, save the frame as a screenshot, or export an MP4 that fits
//! a size limit (`share`).
//!
//! The same editor opens a screen recording (`cascade.exe --edit-recording
//! <file>`, from the pop-up after one) in a window of its own (`Clips::solo`):
//! no gallery behind it, always editing, and without what belongs to game
//! clips (bookmarks, favourites, the Sound mixer, the side file). Its parts
//! start exactly where they're picked (see `clipexport::Job::exact`).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

mod draw;
mod eyes;
mod mix;
mod mixer;
mod moments;
mod part;
mod peek;
mod pick;
mod rail;
mod select;
mod share;
mod shots;
mod step;
mod thumbs;
mod zoom;

use super::playback::{self, Said, Video};
use super::{App, Ctx, Kit, Look, Mouse, FRAME};
use crate::clips::{Clip, Item, Session, Shot, Side};
use crate::gfx::{Align, Color, Fonts, Painter};
use crate::spring::Spring;
use crate::theme::Depth;
use self::select::items_words;
use crate::undelete::{After, Back, Deletes, Undo};

/// The header, the game filter's row, and the panel under the picture: for
/// watching (the timeline and one row of grouped controls), and taller for
/// editing (a second row: the part picked, the sound tracks, saving).
const TOP: f32 = 64.0;
const CHIPS: f32 = 44.0;
const PANEL: f32 = 136.0;
const PANEL_EDIT: f32 = 188.0;
/// Where the panel's rows of control groups ("wells") are, from its top, and
/// how tall a well is.
const ROW: f32 = 68.0;
const ROW2: f32 = 120.0;
const WELL: f32 = 44.0;
/// The panel's side margin, and the gap between wells.
const SIDE: f32 = 24.0;
const WELL_GAP: f32 = 8.0;
/// The volume slider inside the playback well: where it starts and how long.
const VOL_X: f32 = SIDE + 4.0 + SKIP_W + 2.0 + 36.0 + 2.0 + SKIP_W + 8.0 + 32.0 + 2.0;
/// The skip back and forward buttons either side of play: how wide, and how far they go.
const SKIP_W: f32 = 52.0;
const SKIP_SECS: f64 = 5.0;
const VOL_W: f32 = 96.0;
/// The playback speeds on offer (1x is the clip as it was).
const SPEEDS: [f32; 5] = [0.25, 0.5, 1.0, 1.5, 2.0];
/// Under this the sound is turned off: stretched that far it's only noise.
const SOUND_MIN_SPEED: f32 = 0.5;
/// How long after a new speed is asked for the player is asked what it's at.
const SPEED_CHECK: Duration = Duration::from_millis(500);
/// The gallery's cards: their least width and the gaps between them.
const GAP: f32 = 16.0;
/// Thumbnails are fetched this big (square, the picture fitted inside).
const THUMB_PX: u32 = 384;
/// How long what just happened is said for (seconds), and when it's something to undo.
const SAY: f32 = 6.0;
const SAY_UNDO: f32 = 12.0;

/// From the picture: repaint it (what the mouse does on it: see `zoom`).
const VIDEO_PAINT: u32 = WM_APP + 5;
/// A thumbnail (and length) arrived.
pub(super) const LOADED: u32 = WM_APP + 10;
/// A cut finished (lparam: a boxed `Done`).
const CUT_DONE: u32 = WM_APP + 11;
/// A delete has finished, and what was deleted is back (lparam: a boxed `Back`).
const DELETED: u32 = WM_APP + 22;
const RESTORED: u32 = WM_APP + 23;
/// The clips folder has been read (lparam: a `Read`).
const READ_DONE: u32 = WM_APP + 18;
/// Open the settings (from `--clips --settings` while Clips is open; wparam:
/// the row of `clipset::ROWS` to show, plus one, or 0).
const OPEN_SETTINGS: u32 = WM_APP + 12;

// Buttons.
const BACK: u32 = 1;
const OPEN_FOLDER: u32 = 2;
const REFRESH: u32 = 3;
const PLAY: u32 = 4;
const SET_START: u32 = 5;
const SET_END: u32 = 6;
const MARK: u32 = 7;
const PREV_MARK: u32 = 8;
const NEXT_MARK: u32 = 9;
const SAVE_NEW: u32 = 10;
const TRIM: u32 = 11;
const RENAME: u32 = 12;
const SHOW: u32 = 13;
const DELETE: u32 = 14;
const WHOLE: u32 = 15;
const SETTINGS: u32 = 16;
/// Star the clip open (a favourite), or not.
const FAVORITE: u32 = 19;
/// Skip back and forward (`SKIP_SECS`), either side of play.
const SKIP_BACK: u32 = 17;
const SKIP_FWD: u32 = 18;
const TAB_CLIPS: u32 = 20;
const TAB_TIMELINE: u32 = 21;
/// Into editing.
const EDIT: u32 = 24;
/// Back to watching, with the part picked put back as it was before.
const CANCEL: u32 = 27;
/// Shows the highlights on the timeline, or hides them.
const HIGHLIGHTS: u32 = 28;
/// How loud, muted, and which track to hear (the speaker button).
const VOLUME: u32 = 26;
/// The playback speed chips (`SPEED + n`, `n` the place in `SPEEDS`).
const SPEED: u32 = 33;
/// The gallery's Favourites chip.
const FAV_CHIP: u32 = 98;
/// What the gallery shows: both, clips or screenshots (`View::ALL`, by place).
const VIEW: u32 = 90;
const CARD: u32 = 10_000;
/// The Timeline tab's row: jump to a game (by its place in `tl_games`), or to the latest moment.
const JUMP: u32 = 5000;
/// Beside the games in that row, where they scroll out of sight: a click there does nothing.
const JUMP_EDGE: u32 = 4998;
/// Where the row's games start.
const JUMP_X: f32 = 88.0;
const LATEST: u32 = 4999;

// Ids of the fades that aren't buttons (see `Anim::glow`): the handles and
// the playhead on the timeline, and the extra fades of a card or a choice.
const GL_START: u32 = 30;
const GL_END: u32 = 31;
const GL_HEAD: u32 = 32;
const GL_RAIL: u32 = 40;
const GL_VOL: u32 = 29;
/// Added to a button's id for how far it's held down, or picked.
const PRESSED: u32 = 1 << 29;
const PICKED: u32 = 1 << 30;

/// How long a card takes to come in, and a thumbnail to fade in, and a
/// bookmark to pop up.
const ENTER: f32 = 0.4;
const FADE_IN: f32 = 0.25;
/// How far in the cards already are when the gallery comes back (another tab,
/// another game): a quick settle, not one after another from nothing.
const BACK_FROM: f32 = 0.55;
/// A player left behind goes after this long at the latest (see `Clips::leaving`).
const LEFT: Duration = Duration::from_millis(1500);
const POP: f32 = 0.35;
/// Cards come in one after another, this far apart (the first dozen).
const STAGGER: f32 = 0.03;
/// How long the playhead glides to where a jump sent it, before it keeps
/// step with the picture again.
const HEAD_GLIDE: f32 = 0.3;
/// While dragging along the timeline, the picture is asked for a new place
/// at most this often: Windows' player works through every seek it's given,
/// one after another, so one per mouse move left the picture seconds behind.
const SCRUB_GAP: Duration = Duration::from_millis(70);

/// Fast at first, settling gently (cubic ease-out).
fn ease_out(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u
}

/// Ease-out with a little overshoot (a bookmark popping up).
fn ease_back(t: f32) -> f32 {
    let (c1, c3) = (1.70158, 2.70158);
    let u = t.clamp(0.0, 1.0) - 1.0;
    1.0 + c3 * u * u * u + c1 * u * u
}

/// Moves `s` to `to` with the spring, or at once when motion is off.
fn aim(s: &mut Spring, to: f32, motion: bool) {
    if motion {
        s.set(to);
    } else {
        s.snap(to);
    }
}

/// What moves in the window. The window only redraws on a timer while
/// something here is still moving (`busy`), so it costs nothing at rest.
struct Anim {
    /// Windows' "Animation effects" (off: everything lands at once).
    motion: bool,
    last: Instant,
    was_busy: bool,
    /// Hover, press and picked fades, by id.
    glow: HashMap<u32, Spring>,
    /// When each card (by its picture's path) comes in.
    born: HashMap<PathBuf, Instant>,
    /// The gallery just came back: its cards settle in together, quickly.
    quick: bool,
    /// When each thumbnail first had its picture.
    thumbs: HashMap<PathBuf, Instant>,
    /// The view coming in (0 to 1): the editor, or the gallery's empty page.
    scene: Spring,
    /// The clip's header stays as it is meanwhile (only its panel comes in).
    still_head: bool,
    /// From watching (0) to editing (1): the panel grows, the editing tools
    /// come in over the viewer's, the part picked and its handles fade in.
    edit: Spring,
    /// The Share panel sliding in (1) or out (0), and the Sound mixer.
    share: Spring,
    mixer: Spring,
    /// The drawing tools under a screenshot, in (1) or out (0).
    draw: Spring,
    /// How close what's open big is looked at (see `zoom`).
    near: zoom::Zoom,
    /// From one screenshot open big to the next.
    slide: crate::slide::Slide,
    /// It hasn't begun: the video that was left is still over it.
    slide_waits: bool,
    /// The Sound mixer's list: how far it's scrolled, and where each app's
    /// row is in it (they glide when the apps playing change), in pixels.
    mixer_scroll: Spring,
    /// The gallery's drop-down coming in (1) or going (0), and its list's scroll.
    menu: Spring,
    menu_scroll: Spring,
    /// How far the Timeline tab's row of games is scrolled along, in pixels.
    jump: Spring,
    mixer_rows: HashMap<String, Spring>,
    /// The bar under the picked tab (its middle, in pixels), and whether
    /// it's yet to be drawn (it starts where it goes).
    tab_x: Spring,
    tab_new: bool,
    /// The gallery's scroll, in pixels.
    scroll: Spring,
    /// The playhead, and the picked part's start and end, in pixels.
    head: Spring,
    a: Spring,
    b: Spring,
    /// The timeline's marks should be where they go now, not glide there.
    track_fresh: bool,
    /// When the playhead was sent somewhere new (a seek): it glides there
    /// for a moment; otherwise, while playing, it's drawn exactly where the
    /// picture is (a spring would trail behind it).
    head_jump: Option<Instant>,
    /// The status line coming in (the editor's) and the toast (the gallery's).
    say: Spring,
    toast: Spring,
    toast_text: String,
    marks_seen: HashSet<i64>,
    marks_pop: HashMap<i64, Instant>,
}

impl Anim {
    fn new() -> Self {
        let px = || Spring::new(0.0, 700.0, 52.0).pixels();
        Self {
            motion: crate::snapanim::windows_animates(),
            last: Instant::now(),
            was_busy: false,
            glow: HashMap::new(),
            born: HashMap::new(),
            quick: false,
            thumbs: HashMap::new(),
            scene: Spring::reveal(1.0),
            still_head: false,
            edit: Spring::reveal(0.0),
            share: Spring::reveal(0.0),
            mixer: Spring::reveal(0.0),
            draw: Spring::reveal(0.0),
            near: Default::default(),
            slide: Default::default(),
            slide_waits: false,
            mixer_scroll: Spring::new(0.0, 420.0, 40.0).pixels(),
            menu: Spring::reveal(0.0),
            menu_scroll: Spring::new(0.0, 420.0, 40.0).pixels(),
            jump: Spring::new(0.0, 420.0, 40.0).pixels(),
            mixer_rows: HashMap::new(),
            tab_x: Spring::new(0.0, 520.0, 42.0).pixels(),
            tab_new: true,
            scroll: Spring::new(0.0, 420.0, 40.0).pixels(),
            head: px(),
            a: px(),
            b: px(),
            track_fresh: true,
            head_jump: None,
            say: Spring::reveal(1.0),
            toast: Spring::reveal(0.0),
            toast_text: String::new(),
            marks_seen: HashSet::new(),
            marks_pop: HashMap::new(),
        }
    }

    /// A fade for `id`, moving to `to` (0 or 1), and where it is now.
    fn glow(&mut self, id: u32, to: f32) -> f32 {
        let motion = self.motion;
        let s = self.glow.entry(id).or_insert_with(|| Spring::new(0.0, 900.0, 54.0));
        aim(s, to, motion);
        s.value.max(0.0)
    }

    /// The view starts coming in from nothing.
    fn restart_scene(&mut self) {
        self.still_head = false;
        self.scene.snap(0.0);
        aim(&mut self.scene, 1.0, self.motion);
    }

    /// The gallery comes back, or shows others: its cards are there at once.
    fn cards_back(&mut self) {
        self.born.clear();
        self.quick = true;
        self.restart_scene();
    }

    /// The status line just changed: it comes in.
    fn said(&mut self) {
        self.say.snap(0.0);
        aim(&mut self.say, 1.0, self.motion);
    }

    /// How far in a card that came at `born` is now (0 to 1).
    fn entered(&self, born: Instant, now: Instant) -> f32 {
        if !self.motion {
            return 1.0;
        }
        ease_out(now.saturating_duration_since(born).as_secs_f32() / ENTER)
    }

    /// Something that goes by the clock rather than a spring is still moving.
    fn timed(&self) -> bool {
        let now = Instant::now();
        let within = |t: &Instant, secs: f32| *t + Duration::from_secs_f32(secs) > now;
        self.born.values().any(|t| within(t, ENTER))
            || self.thumbs.values().any(|t| within(t, FADE_IN))
            || self.marks_pop.values().any(|t| within(t, POP))
    }

    fn busy(&self) -> bool {
        let springs =
            [&self.scene, &self.edit, &self.share, &self.mixer, &self.draw, &self.mixer_scroll, &self.menu, &self.menu_scroll, &self.jump, &self.tab_x, &self.scroll, &self.head, &self.a, &self.b, &self.say, &self.toast];
        springs.iter().any(|s| !s.settled())
            || self.near.moving()
            || self.slide.moving()
            || self.glow.values().chain(self.mixer_rows.values()).any(|s| !s.settled())
            || self.timed()
    }

    /// Moves everything on by the time since the last step. True while
    /// something is still moving.
    fn step(&mut self) -> bool {
        let now = Instant::now();
        // A late frame moves things on by its real time, up to a limit (a
        // long stall shouldn't jump everything to the end).
        let dt = now.saturating_duration_since(self.last).as_secs_f32().min(1.0 / 20.0);
        self.last = now;
        for s in [
            &mut self.scene,
            &mut self.edit,
            &mut self.share,
            &mut self.mixer,
            &mut self.draw,
            &mut self.mixer_scroll,
            &mut self.menu,
            &mut self.menu_scroll,
            &mut self.jump,
            &mut self.tab_x,
            &mut self.scroll,
            &mut self.head,
            &mut self.a,
            &mut self.b,
            &mut self.say,
            &mut self.toast,
        ] {
            s.step(dt);
        }
        self.near.step(dt);
        if !self.slide_waits {
            self.slide.step(dt);
        }
        for s in self.glow.values_mut().chain(self.mixer_rows.values_mut()) {
            s.step(dt);
        }
        self.marks_pop.retain(|_, t| *t + Duration::from_secs_f32(POP) > now);
        self.busy()
    }
}

/// A card in the gallery: a clip, or a timeline session.
struct Card {
    id: u32,
    /// The video its thumbnail (and length) comes from.
    thumb: PathBuf,
    title: String,
    line: String,
    /// Its length, when known without the thumbnail's.
    secs: Option<f64>,
    recording: bool,
    marks: usize,
    /// Starred (a favourite).
    fav: bool,
    /// A screenshot (told apart from the clips beside it).
    shot: bool,
}

/// What a cut came to: the new clip, or what went wrong.
type Done = Result<(PathBuf, f64, bool), String>;

#[derive(Clone, Copy, PartialEq)]
enum Drag {
    Start,
    End,
    Head,
    /// The strip under a zoomed-in timeline: where the view is.
    View,
}

/// Zooming into the timeline: the least it shows, and how much each turn of the wheel zooms.
const ZOOM_MIN: f64 = 10.0;
const ZOOM_STEP: f64 = 0.8;

/// How long the button that saved says it did.
const SAID: Duration = Duration::from_secs(4);

/// One play session's part of the Timeline tab's timeline: its game, where
/// it sits along the whole (`at` to `end`, sessions laid end to end, the
/// time between them left out), and its pieces (each file and where it
/// starts along the whole).
#[derive(Clone)]
struct Seg {
    game: String,
    dir: PathBuf,
    sess: Session,
    at: f64,
    end: f64,
    /// The session's own time at `at` (its first piece kept).
    first: f64,
    pieces: Vec<(PathBuf, f64)>,
}

impl Seg {
    /// The session's own time at `t` along the whole.
    fn own(&self, t: f64) -> f64 {
        self.first + (t - self.at)
    }

    /// When `t` along the whole was played (the clock).
    fn wall(&self, t: f64) -> std::time::SystemTime {
        std::time::UNIX_EPOCH + Duration::from_secs_f64(self.sess.started as f64 + self.own(t).max(0.0))
    }
}

/// How much room the Timeline tab's row has for games, before Latest.
fn jump_room(w: f32) -> f32 {
    (w - 24.0 - 104.0 - 8.0 - JUMP_X).max(40.0)
}

/// That row's scroll bar, `scroll` of `max` along: where it starts and how long it is.
fn jump_bar(room: f32, max: f32, scroll: f32) -> (f32, f32) {
    let len = (room * room / (room + max)).max(24.0);
    ((room - len) * (scroll / max.max(0.001)).clamp(0.0, 1.0), len)
}

/// How far down the gallery to be for a card `high` tall at `top` to be in
/// a view `view` tall: where it is (`at`) if the card's all in sight there,
/// else with the card in the middle.
fn scroll_to_show(top: f32, high: f32, at: f32, view: f32, max: f32) -> f32 {
    if top >= at && top + high <= at + view {
        at.clamp(0.0, max)
    } else {
        (top - (view - high) / 2.0).clamp(0.0, max)
    }
}

/// The colour a game's part of the timeline (and its jump chip's dot) gets.
fn game_colour(k: usize) -> Color {
    const HUES: [Color; 6] = [
        Color(0.30, 0.62, 1.0, 1.0),
        Color(0.98, 0.55, 0.24, 1.0),
        Color(0.42, 0.80, 0.42, 1.0),
        Color(0.80, 0.45, 0.95, 1.0),
        Color(0.95, 0.38, 0.52, 1.0),
        Color(0.30, 0.82, 0.80, 1.0),
    ];
    HUES[k % HUES.len()]
}

/// What the gallery shows (`clips_show`).
#[derive(Clone, Copy, PartialEq, Debug)]
enum View {
    Both,
    Clips,
    Shots,
}

impl View {
    /// As they're offered: the setting's word, and the label and icon.
    const ALL: [(View, &'static str, &'static str, Option<u32>); 3] = [
        (View::Both, "both", "Both", None),
        (View::Clips, "clips", "Clips", Some(0xE714)),
        (View::Shots, "screenshots", "Screenshots", Some(0xE722)),
    ];

    fn of(word: &str) -> View {
        Self::ALL.iter().find(|v| v.1 == word).map_or(View::Both, |v| v.0)
    }
}

/// The clips folder as read on a thread (see `Clips::refresh`).
struct Read {
    /// Which reading this was: only the last one asked for counts.
    turn: u32,
    clips: Vec<Clip>,
    shots: Vec<Shot>,
}

struct Clips {
    hwnd: HWND,
    video: HWND,
    /// Editing one screen recording, in a window of its own (no gallery).
    solo: bool,
    root: PathBuf,
    clips: Vec<Clip>,
    /// The game picked over the gallery (None: all).
    filter: Option<String>,
    /// Only the clips starred (the Favourites chip).
    favs_only: bool,
    /// What the cards are grouped by, the groups folded away (by heading),
    /// and the drop-down that's open (see `pick`).
    group: pick::GroupBy,
    /// The cards' order, and each one's place in it by name or size (see
    /// `pick::ranks`), worked out once: they're sorted for every frame.
    sort: pick::SortBy,
    ranks: pick::Ranks,
    folded: HashSet<String>,
    menu: Option<pick::Menu>,
    /// Where the grouping's button is (its drop-down opens under it).
    group_x: f32,
    group_w: f32,
    /// Where the size's button is, as the grouping's.
    size_x: f32,
    size_w: f32,
    /// How big the cards are, and how far Ctrl and the wheel have turned
    /// towards the next size.
    size: pick::Size,
    size_turn: i32,
    /// A card the gallery is to scroll to when it's next drawn (the one just
    /// looked at), and the one in the middle of the view when it last was.
    reveal: Option<PathBuf>,
    middle: Option<PathBuf>,
    /// The eye shown of VR screenshots that have both.
    eye: eyes::Eye,
    /// Clips, screenshots or both.
    view: View,
    /// The cards as last drawn, by their files: what a click on one means,
    /// whatever has been read since.
    drawn: Vec<PathBuf>,
    /// Those of them picked, to act on together (see `select`).
    picks: select::Picks,
    /// Files on their way to the Recycle Bin: a reading of the folder that
    /// still has them leaves them out (see `forget_files`).
    deleting: HashSet<PathBuf>,
    /// The folder hasn't been read yet: there's nothing to show so far.
    loading: bool,
    /// How many times the folder's been asked to be read (see `Read`).
    reads: u32,
    scroll: f32,
    max_scroll: f32,
    /// The cards' thumbnails and the clips' lengths, for those near what's in view.
    thumbs: thumbs::Thumbs,
    /// The clip open in the viewer.
    open: Option<Clip>,
    /// Its editing tools are in (Edit), rather than just watching it.
    editing: bool,
    /// The part picked when editing began (Cancel puts it back).
    sel_was: (f64, Option<f64>),
    /// The clip playing (see `playback`).
    player: Option<Video>,
    /// The player before it, stopped, over the new one until that has its
    /// picture (a timeline's next piece opens in the background), and the
    /// window that one's in: the two windows take turns.
    held: Option<Video>,
    spare: HWND,
    /// Players left behind for the gallery, hidden and silent, and since
    /// when. Shutting one down takes a while: it waits until the gallery is
    /// there, so it doesn't hold it up.
    leaving: Vec<Video>,
    /// Scratch files they were playing (see `mix`), to delete with them.
    left_files: Vec<PathBuf>,
    left: Instant,
    /// The Timeline tab was just opened: where to play from, once the tab is
    /// on the screen (starting the player takes a while), and whether it is.
    start_at: Option<(f64, bool)>,
    pos: f64,
    len: f64,
    playing: bool,
    /// The part picked, in seconds (the end None: to the end).
    sel: (f64, Option<f64>),
    drag: Option<Drag>,
    /// The name being typed (Rename).
    renaming: Option<String>,
    /// A part's being saved: by which button (`SAVE_NEW` or `TRIM`), when
    /// the last was saved (that button says so for a moment), and whether
    /// any was since editing began.
    busy: bool,
    save_by: u32,
    saved: Option<Instant>,
    kept: bool,
    /// How far along the save is (an f32's bits, 0 to 1).
    cut_progress: Arc<AtomicU32>,
    /// A recording's being trimmed in place: nothing opens it meanwhile (the
    /// trimmed one couldn't take its place).
    trimming: bool,
    status: Option<(String, Instant)>,
    /// It can be undone (a delete): it says so with a button, and stays longer.
    undo_said: bool,
    /// What's been deleted here, to bring back (Undo, Ctrl+Z).
    deletes: Deletes,
    /// The last delete was from the screenshot open big: Undo opens it there again.
    from_big: bool,
    /// Drawing, with Space held: the picture's being moved about.
    moving: bool,
    /// The shortcuts, for the empty gallery's hint.
    keys: (String, String),
    /// The Timeline tab is the one picked, rather than the gallery.
    timeline_tab: bool,
    sessions: Vec<(PathBuf, Session)>,
    /// The Timeline tab's timeline, open in the viewer: the last part of
    /// what was played (as long as the timeline keeps), session by session.
    tl: Option<Vec<Seg>>,
    /// Its games, in the order they first come (their colours), and which
    /// part the playhead was in when last drawn (the jump row lights it).
    tl_games: Vec<String>,
    /// How far that row can scroll (0: they all fit), and where on its
    /// scroll bar it's being dragged by.
    jump_max: f32,
    jump_drag: Option<f32>,
    drawn_seg: Option<usize>,
    /// What the editor plays, laid end to end: each file and where it starts (one, for a clip).
    pieces: Vec<(PathBuf, f64)>,
    piece: usize,
    /// The timeline's limits, for the Timeline tab's line.
    timeline: (bool, u32),
    anim: Anim,
    /// What the pointer is over on the timeline (a handle, or the track).
    hover_h: Option<Drag>,
    /// The highlight pointed at there (see `moments`).
    hover_mark: Option<usize>,
    /// The picture over the pointer there (see `peek`).
    peek: peek::Peek,
    /// Highlights are shown on the timeline (`clips_highlights_shown`).
    marks_shown: bool,
    /// Dragging along the timeline: where the picture should go next (see
    /// `SCRUB_GAP`), when the last seek was, and whether to play on after.
    scrub: Option<f64>,
    last_seek: Instant,
    resume: bool,
    /// Game clips' settings, open over the gallery (the gear).
    settings: Option<super::clipset::View>,
    /// The viewer's sound: how loud, muted, and each app's volume in the
    /// mixer (by name; full when not there): what's heard with the video and
    /// what a saved, cut or exported clip takes (see `mix`, `mixer`).
    volume: f32,
    muted: bool,
    vols: std::collections::BTreeMap<String, f32>,
    /// How loud the file playing goes for the apps' volumes (0: silent).
    gain: f32,
    /// Mixes made of only the apps ticked (see `mix`).
    remakes: mix::Remakes,
    /// A timeline's pieces: the apps whose sound each holds (`Piece::tracks`).
    piece_apps: HashMap<PathBuf, Vec<String>>,
    /// The timeline zoomed in: the part shown (where it starts, how long),
    /// or None for all of it (see `view`).
    zoom: Option<(f64, f64)>,
    /// That on its way to another, and as it was before a part was picked
    /// on the Timeline tab (see `part`).
    closer: Option<part::Closer>,
    zoom_was: Option<Option<(f64, f64)>>,
    /// How fast it plays (see `SPEEDS`), and when the player is next asked
    /// whether it took the speed (it can say no, and says so without a word).
    speed: f32,
    speed_check: Option<Instant>,
    /// The volume slider: held, and under the pointer.
    vol_drag: bool,
    hover_vol: bool,
    /// The Share panel (see `share`), and the Sound mixer (see `mixer`).
    share: share::Share,
    mixer: mixer::Mixer,
    /// The gallery's bar down its right side (see `rail`).
    rail: rail::Rail,
    /// The screenshots, and the one open big (see `shots`).
    shots: Vec<Shot>,
    shot: Option<shots::ShotView>,
    /// The ones either side of it, read already (see `shots`), and the way
    /// they were last gone through (Delete goes on that way).
    ahead: Vec<(PathBuf, shots::Slot)>,
    forward: bool,
    /// The clip open is on its way in still; the picture a clip left behind
    /// as it was gone on from, and the stage it was on; one that's to open
    /// once it's back (see `step`).
    coming: Option<step::Coming>,
    left_still: Option<step::Still>,
    left_on: step::Stage,
    back_to: Option<PathBuf>,
    /// The ones either side of the clip are to be read, once it plays.
    ahead_due: bool,
    /// A video that's been left stays on the screen until what comes after
    /// it has been drawn under it (true: it has), or what was there before
    /// would show for a moment.
    under: Option<bool>,
    /// Since when a video's been over the still of it: that's painted away
    /// after a moment. And all of the window's to be drawn next (see `moved`).
    covered: Option<Instant>,
    whole: bool,
    /// The timeline was clicked last: the left and right keys move along it.
    on_line: bool,
    /// What screenshots are drawn on with, the same from one to the next.
    pen: draw::Pen,
    /// The screenshot key, for the empty gallery's hint.
    shot_key: String,
    /// Clipping is on (`clips_capture`): off, the empty gallery says so.
    clipping: bool,
}

unsafe extern "system" fn video_proc(hwnd: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let parent = GetParent(hwnd).unwrap_or_default();
    match m {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            // The Media Engine draws its own picture (and the bars beside
            // it): painting black over it would hide it until the next frame.
            if !playback::engine_draws(hwnd) {
                FillRect(dc, &ps.rcPaint, HBRUSH(GetStockObject(BLACK_BRUSH).0));
            }
            let _ = EndPaint(hwnd, &ps);
            let _ = PostMessageW(Some(parent), VIDEO_PAINT, WPARAM(0), LPARAM(0));
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        // (A drag goes on past its edges.)
        WM_LBUTTONDOWN | WM_LBUTTONUP | WM_MOUSEMOVE => {
            if m == WM_LBUTTONDOWN {
                SetCapture(hwnd);
            } else if m == WM_LBUTTONUP {
                let _ = ReleaseCapture();
            }
            // (Held: MK_LBUTTON.)
            if m != WM_MOUSEMOVE || wp.0 & 1 != 0 {
                let _ = PostMessageW(Some(parent), zoom::VIDEO_MOUSE, WPARAM(m as usize), lp);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, m, wp, lp),
    }
}

/// "0.25\u{00D7}", "1\u{00D7}", "1.5\u{00D7}".
fn speed_label(s: f32) -> String {
    format!("{s}\u{00D7}")
}

/// "1:05", "1:02:03".
fn hms(s: f64) -> String {
    let s = s.max(0.0).round() as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// A new clip saved from the timeline: in the game's folder, named for the game and when it was played.
fn timeline_clip_path(root: &Path, game: &str, played: std::time::SystemTime) -> PathBuf {
    let safe = crate::clips::file_safe(game);
    let dir = root.join(&safe);
    let _ = std::fs::create_dir_all(&dir);
    let unix = played.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    let base = format!("{safe} {}", crate::clipimport::local_stamp(unix));
    let mut p = dir.join(format!("{base}.mp4"));
    let mut n = 2;
    while p.exists() {
        p = dir.join(format!("{base} ({n}).mp4"));
        n += 1;
    }
    p
}

/// A file's time as Windows' short date and time.
/// Whether a clip's name still has the date and time it was saved at
/// ("cs2 2026-12-22 14-23-05"): one not renamed.
fn has_stamp(name: &str) -> bool {
    let b = name.as_bytes();
    let shape = b"0000-00-00 00-00-00";
    b.windows(shape.len())
        .any(|w| w.iter().zip(shape).all(|(c, s)| if *s == b'0' { c.is_ascii_digit() } else { c == s }))
}

/// A card's title: the game, or the name (a file renamed keeps its name).
fn card_title(game: &str, name: String) -> String {
    if game.is_empty() || !has_stamp(&name) {
        name
    } else {
        game.to_string()
    }
}

/// How many the gallery shows, in words: only the kinds there are.
fn counted(clips: usize, shots: usize, only_shots: bool) -> String {
    let some = |n: usize, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
    match (clips, shots) {
        (0, 0) if only_shots => some(0, "screenshot"),
        (_, 0) => some(clips, "clip"),
        (0, _) => some(shots, "screenshot"),
        _ => format!("{}, {}", some(clips, "clip"), some(shots, "screenshot")),
    }
}

fn when(t: std::time::SystemTime) -> String {
    let unix = t.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() / 100).unwrap_or(0) as u64;
    crate::filesio::date_text(unix + 116_444_736_000_000_000)
}

/// From `a` towards `b`, `t` of the way.
fn blend(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    Color(a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t, a.2 + (b.2 - a.2) * t, a.3 + (b.3 - a.3) * t)
}

/// How far in from the window's sides the viewer's picture sits, and its
/// room above the panel; its frame is `STAGE_RIM` round it.
const STAGE_IN: f32 = 14.0;
const STAGE_GAP: f32 = 6.0;
const STAGE_RIM: f32 = 5.0;

/// The viewer's picture stands in a raised frame, so it reads as a screen
/// on the page rather than a hole in it. The picture itself is a window of
/// its own (Windows' player), placed inside by `Clips::place`.
fn stage(p: &Painter, w: f32, h: f32, top: f32, panel: f32, right: f32) {
    let st = super::style();
    let (x, y) = (STAGE_IN - STAGE_RIM, top - STAGE_RIM);
    let (sw, sh) = (w - 2.0 * x - right, h - panel - STAGE_GAP - top + 2.0 * STAGE_RIM);
    if sw > 0.0 && sh > 0.0 {
        st.surface(p, x, y, sw, sh, st.radius.min(10.0), Depth::Raised);
        // Black under the picture, for the moment before it's drawn.
        p.rrect(STAGE_IN, top, w - 2.0 * STAGE_IN - right, sh - 2.0 * STAGE_RIM, 2.0, Color(0.0, 0.0, 0.0, 1.0));
    }
}

/// The gallery's body layer (x, y, w, h) in a window `w` by `h`: under the
/// chips (or the timeline's line), a little in from the sides and the foot.
fn sheet(w: f32, h: f32) -> (f32, f32, f32, f32) {
    let y = TOP + CHIPS - 4.0;
    (12.0, y, w - 24.0, (h - 12.0 - y).max(0.0))
}

fn glyph(p: &Painter, f: &Fonts, code: u32, x: f32, y: f32, size: f32, c: Color) {
    if let (Some(font), Some(ch)) = (&f.icons, char::from_u32(code)) {
        p.text(&ch.to_string(), font, x, y, size, size, Align::Center, c);
    }
}

impl Clips {
    /// What's open, in words.
    fn noun(&self) -> &'static str {
        if self.solo {
            "recording"
        } else {
            "clip"
        }
    }

    /// A recording's part is still being saved (it says so): the file has to
    /// stay as it is until then.
    fn still_saving(&mut self) -> bool {
        let wait = self.solo && self.busy;
        if wait {
            self.say("Wait for it to finish saving first");
        }
        wait
    }

    fn close_window(&self) {
        unsafe {
            let _ = PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }

    /// Reads the clips folder again, on a thread (every clip's side file is
    /// opened: with hundreds of clips that's long enough to be felt). What's
    /// shown stays until it's read.
    fn refresh(&mut self) {
        // A recording has no gallery to read.
        if self.solo {
            return;
        }
        self.reads = self.reads.wrapping_add(1);
        let (turn, root, hwnd) = (self.reads, self.root.clone(), self.hwnd.0 as isize);
        crate::named("clips read", move || {
            let (began, first) = (Instant::now(), turn == 1);
            let _ = std::fs::create_dir_all(&root);
            let mut sides = crate::clips::Sides::load();
            let had = sides.len();
            let clips = crate::clips::list_with(&root, &mut sides);
            let read = Read { turn, clips, shots: crate::clips::shots(&root) };
            // How opening Clips goes, for when it's said to be slow.
            if first {
                crate::config::log(&format!(
                    "clips: {} clips and {} screenshots listed in {} ms ({} side files opened)",
                    read.clips.len(),
                    read.shots.len(),
                    began.elapsed().as_millis(),
                    sides.opened
                ));
            }
            // (Nothing there: its drive may only be unplugged.)
            let keep = !read.clips.is_empty() && (sides.opened > 0 || sides.len() != had);
            let ptr = Box::into_raw(Box::new(read));
            unsafe {
                let to = Some(HWND(hwnd as *mut _));
                if PostMessageW(to, READ_DONE, WPARAM(0), LPARAM(ptr as isize)).is_err() {
                    drop(Box::from_raw(ptr));
                }
            }
            if keep {
                sides.save();
            }
        });
    }

    /// Reads a folder there's nothing of yet (the window's first look, another
    /// folder), saying so meanwhile: the window never waits for the disk.
    fn read_afresh(&mut self) {
        self.clips.clear();
        self.shots.clear();
        self.rank();
        self.loading = !self.solo;
        self.refresh();
    }

    /// The same as `refresh`, here and now.
    #[cfg(test)]
    fn refresh_now(&mut self) {
        if self.solo {
            return;
        }
        self.reads = self.reads.wrapping_add(1);
        let (clips, shots) = (crate::clips::list(&self.root), crate::clips::shots(&self.root));
        self.read_done(Read { turn: self.reads, clips, shots });
    }

    /// A busy ring's showing: the gallery's first reading, or a screenshot's.
    fn waiting(&self) -> bool {
        self.shot_loading() || (self.loading && self.open.is_none() && !self.timeline_tab)
    }

    fn read_done(&mut self, read: Read) {
        if read.turn != self.reads {
            return; // another reading is on its way
        }
        self.loading = false;
        self.clips = read.clips;
        self.shots = read.shots;
        self.clips.retain(|c| !self.deleting.contains(&c.path));
        self.shots.retain(|s| !self.deleting.contains(&s.path));
        self.rank();
        self.drop_gone_picks();
        if self.filter.as_ref().is_some_and(|g| !self.chip_games().contains(g)) {
            self.filter = None;
        }
        if !self.clips.iter().any(|c| c.side.favorite) {
            self.favs_only = false;
        }
        // The one brought back is here again.
        if let Some(path) = self.back_to.take().filter(|_| !self.drawing() && !self.editing && self.tl.is_none()) {
            self.go_back_to(&path);
        }
        // The one open has others beside it now.
        if self.shot.is_some() && !self.shot_loading() {
            self.read_ahead();
        }
        self.ahead_due |= self.open.is_some() && !self.solo && self.tl.is_none();
    }

    /// Opens game clips' settings over the gallery (at setting `key`, if any).
    fn open_settings(&mut self, key: Option<&str>) {
        if self.open.is_some() {
            self.close_editor();
        }
        // The settings stop the gallery's clock: nothing's left for later.
        self.let_leave();
        self.close_menu();
        match &mut self.settings {
            Some(s) => s.go_to(key),
            None => self.settings = Some(super::clipset::View::new(self.hwnd, key)),
        }
    }

    /// The settings, once they've gone (closed with no animation, or at its end).
    fn settings_gone(&mut self) -> bool {
        if !self.settings.as_ref().is_some_and(|s| s.done()) {
            return false;
        }
        self.settings = None;
        self.settings_closed();
        true
    }

    /// The settings were closed: what the gallery shows of them, read again.
    fn settings_closed(&mut self) {
        let s = crate::config::Config::load().clips;
        self.keys = (s.key.clone(), s.record_key.clone());
        self.shot_key = s.shot_key.clone();
        self.clipping = s.capture;
        self.timeline = (s.timeline && s.background(), s.timeline_seconds);
        let root = s.folder();
        if root != self.root {
            self.root = root;
            self.filter = None;
            self.read_afresh();
        } else {
            self.refresh();
        }
        if self.timeline_tab && self.open.is_none() {
            self.open_timeline(None);
        }
    }

    fn say(&mut self, text: impl Into<String>) {
        self.status = Some((text.into(), Instant::now()));
        self.undo_said = false;
        self.anim.said();
    }

    /// What's being said now, until it's been there long enough.
    fn said(&self) -> Option<&str> {
        let secs = if self.undo_said { SAY_UNDO } else { SAY };
        self.status.as_ref().filter(|(_, t)| t.elapsed().as_secs_f32() < secs).map(|(s, _)| s.as_str())
    }

    /// Sends `files` to the Recycle Bin (`gone` of them out of the gallery at
    /// once), saying so with a way to undo it.
    fn recycle(&mut self, files: &[PathBuf], gone: &[PathBuf], what: String) {
        let paths: Vec<String> =
            files.iter().filter(|p| p.exists()).map(|p| p.to_string_lossy().into_owned()).collect();
        self.deletes.delete(self.hwnd, &paths, DELETED);
        self.forget_files(gone);
        self.from_big = false;
        self.say(format!("{what} moved to the Recycle Bin"));
        self.undo_said = true;
    }

    /// A delete's done, whether it all went or not: the folder's read again.
    fn delete_done(&mut self) {
        let after = self.deletes.gone(self.hwnd, RESTORED);
        if self.deletes.busy() {
            return;
        }
        self.deleting.clear();
        if after == After::ForGood {
            self.say("Deleted for good: the Recycle Bin couldn't take it");
        }
        if self.open.is_none() {
            self.refresh();
        }
    }

    /// Brings back what was last deleted (then what was before it).
    fn undo_delete(&mut self) {
        match self.deletes.undo(self.hwnd, RESTORED) {
            Undo::Started => self.say("Bringing it back\u{2026}"),
            Undo::Nothing => self.say("Nothing to undo"),
        }
    }

    /// It's back (or couldn't be brought back).
    fn restored(&mut self, back: Back) {
        let big = std::mem::take(&mut self.from_big);
        // (A clip's side file isn't one to count.)
        let mut shown: Vec<PathBuf> =
            back.files.iter().filter(|f| !f.ends_with(".json")).map(PathBuf::from).collect();
        self.deleting.retain(|p| !shown.contains(p));
        // (Nor is a VR screenshot's other file.)
        let find = |f: &Path| shown.iter().find(|p| p.as_os_str().eq_ignore_ascii_case(f)).cloned();
        let twins: Vec<PathBuf> = shown.iter().filter_map(|p| crate::clips::twin(p, find)).collect();
        shown.retain(|p| !twins.contains(p));
        self.say(match (shown.as_slice(), back.lost) {
            ([], _) => "Couldn't bring it back: it's no longer in the Recycle Bin, or its name is taken".to_string(),
            ([one], 0) => {
                let name = crate::clips::shot_name(one);
                format!("\u{201C}{name}\u{201D} is back")
            }
            (all, 0) => format!("{} are back", items_words(all.len())),
            _ => "Some came back, but not all: the rest are no longer in the Recycle Bin".to_string(),
        });
        if let Some(p) = shown.first().filter(|_| !self.drawing()) {
            let shot = Shot::of(p).is_some();
            if self.open.is_none() && shot && (big || self.shot.is_some()) {
                self.shot_back(p);
            } else if big {
                self.back_to = Some(p.clone());
            } else if self.open.is_none() && self.shot.is_none() {
                self.reveal = Some(p.clone());
            }
        }
        self.refresh();
    }

    /// The gallery starts over (another tab, another game): back to the top,
    /// and the cards come in again.
    fn reset_view(&mut self) {
        self.reveal = None;
        self.scroll = 0.0;
        self.anim.scroll.snap(0.0);
        self.anim.cards_back();
    }

    /// Shows both, clips or screenshots, and remembers it. The game picked
    /// stays, if there's anything of it.
    fn show(&mut self, view: View) {
        if view == self.view {
            return;
        }
        self.view = view;
        if view == View::Shots {
            self.favs_only = false;
        }
        if self.filter.as_ref().is_some_and(|g| !self.chip_games().contains(g)) {
            self.filter = None;
        }
        self.reset_view();
        if let Some(v) = View::ALL.iter().find(|v| v.0 == view) {
            crate::config::Config::set("clips_show", v.1);
        }
    }

    /// Stars the clip open (a favourite), or takes its star away; kept in its side file.
    fn toggle_favorite(&mut self) {
        let Some(clip) = &mut self.open else { return };
        if self.tl.is_some() || self.solo {
            return;
        }
        clip.side.favorite = !clip.side.favorite;
        clip.side.save(&clip.path);
        let (path, fav) = (clip.path.clone(), clip.side.favorite);
        if let Some(c) = self.clips.iter_mut().find(|c| c.path == path) {
            c.side.favorite = fav;
        }
        self.say(if fav { "Added to Favourites" } else { "Taken out of Favourites" });
    }

    /// Something opened in the editor: its panel comes in, the marks are where they go.
    fn opened(&mut self) {
        self.saved = None;
        self.kept = false;
        self.anim.near.reset();
        self.anim.restart_scene();
        self.anim.track_fresh = true;
        self.anim.marks_seen.clear();
        self.hover_h = None;
        self.hover_mark = None;
        // Each one opens to watch at normal speed; Edit brings in the tools
        // (a recording is only ever opened to edit it).
        self.speed = 1.0;
        self.speed_check = None;
        self.editing = self.solo;
        self.anim.edit.snap(self.solo as u32 as f32);
        self.share_opened();
    }

    /// Into editing (the part picked, the sound tracks, saving) or back to watching.
    fn set_editing(&mut self, on: bool) {
        if self.open.is_none() || self.editing == on || self.solo {
            return;
        }
        self.editing = on;
        if on {
            self.sel_was = self.sel;
            self.kept = false;
            // (On the Timeline tab; in a clip it's all of it until it's changed.)
            self.pick_part();
        } else {
            self.view_back();
        }
        self.drag = None;
        self.hover_h = None;
        aim(&mut self.anim.edit, on as u32 as f32, self.anim.motion);
        self.place();
    }

    /// Out of editing without keeping the part picked. The Sound mixer's
    /// volumes stay: they're the clip's (or the timeline's), watching too.
    fn cancel_editing(&mut self) {
        if !self.editing {
            return;
        }
        // The timeline can have been read again since, and be shorter.
        let (from, to) = self.sel_was;
        let last = (self.len - 1.0).max(0.0);
        self.sel = (from.min(last), to.map(|t| t.min(self.len)));
        self.set_editing(false);
    }

    /// How tall the panel under the picture is now (it grows into editing).
    fn panel_h(&self) -> f32 {
        PANEL + (PANEL_EDIT - PANEL) * self.anim.edit.value.clamp(0.0, 1.0)
    }

    /// The room the picture leaves for the panel under it and for what's
    /// beside it (Share or the Sound mixer): all they'll need from the moment
    /// they start to come, until they've gone. So the picture changes size
    /// once each time, not at every step of the way: Windows' player makes
    /// its picture's buffers again for each size, on this window's thread.
    fn room(&self) -> (f32, f32) {
        let whole = |s: &Spring| if s.settled() { s.target } else { 1.0 };
        let side = share::SHARE_W * whole(&self.anim.share).max(whole(&self.anim.mixer));
        (PANEL + (PANEL_EDIT - PANEL) * whole(&self.anim.edit), side)
    }

    fn secs_of(&self, path: &Path) -> Option<f64> {
        self.thumbs.secs(path)
    }

    fn place(&self) {
        unsafe {
            if self.open.is_none() || (self.coming.is_some() && self.player.is_none()) {
                if self.under.is_none() {
                    let _ = ShowWindow(self.video, SW_HIDE);
                    let _ = ShowWindow(self.spare, SW_HIDE);
                }
                return;
            }
            let mut r = RECT::default();
            let _ = GetClientRect(self.hwnd, &mut r);
            let k = crate::appwin::scale(self.hwnd);
            // The Timeline tab keeps its header and its games' row over the picture.
            let top = if self.tl.is_some() { TOP + CHIPS } else { TOP };
            let (panel, side_panel) = self.room();
            let (top, panel) = ((top * k) as i32, (panel * k).round() as i32);
            // In from the sides and off the panel: the picture sits in its
            // frame (see `stage`).
            let (side, gap) = ((STAGE_IN * k).round() as i32, (STAGE_GAP * k).round() as i32);
            // While the panel grows or shrinks, Windows' player draws the
            // picture again rather than the window flashing black first.
            let still = self.anim.edit.settled() && self.anim.share.settled() && self.anim.mixer.settled();
            // The Share panel takes room at the right.
            let share = (side_panel * k).round() as i32;
            let (aw, ah) = ((r.right - 2 * side - share).max(1), (r.bottom - top - panel - gap).max(1));
            // (Beside the picture there's room for the arrows.)
            let most = (aw - 2 * (self.side_room() * k).round() as i32).max(1);
            // The window takes the picture's own shape, centred in the room
            // (the frame's black shows round it): the player then fills its
            // window edge to edge, leaving none of it unpainted.
            let shape = |size: Option<(u32, u32)>| match size {
                Some((pw, ph)) => {
                    let k = (most as f64 / pw as f64).min(ah as f64 / ph as f64);
                    let (vw, vh) =
                        (((pw as f64 * k).round() as i32).clamp(1, most), ((ph as f64 * k).round() as i32).clamp(1, ah));
                    (side + (aw - vw) / 2, top + (ah - vh) / 2, vw, vh)
                }
                None => (side, top, aw, ah),
            };
            // One still opening has no size yet: it takes the one's before it.
            let before = self.held.as_ref().and_then(|v| v.picture_size());
            if let Some(v) = &self.held {
                let (x, y, vw, vh) = shape(before);
                let _ = MoveWindow(self.spare, x, y, vw, vh, still);
                v.fit();
            }
            let (x, y, vw, vh) = shape(self.player.as_ref().and_then(|v| v.picture_size()).or(before));
            let _ = MoveWindow(self.video, x, y, vw, vh, still);
            // (One that was stepped to shows a still until its video's there.)
            let _ = ShowWindow(self.video, if self.coming.is_some() { SW_HIDE } else { SW_SHOWNA });
            match &self.player {
                Some(v) if v.shown() => v.fit(),
                // Nothing in it yet: black at once, not what was on the screen there.
                Some(v) => {
                    if !playback::engine_draws(self.video) {
                        playback::paint_now(self.video);
                    }
                    v.fit();
                }
                None => playback::paint_now(self.video),
            }
        }
    }

    /// Lets go of the file (to rename, cut or delete it).
    fn unload(&mut self) {
        // Let go of at once (dropping it shuts it down), so the file's free.
        self.peek.let_go();
        self.player = None;
        self.let_go_held();
        self.let_leave();
        self.start_at = None;
        self.playing = false;
    }

    /// The players left behind go, and the scratch files they held open.
    fn let_leave(&mut self) {
        self.leaving.clear();
        for f in self.left_files.drain(..) {
            let _ = std::fs::remove_file(f);
        }
    }

    /// Back to the gallery: the player stops at once, and is shut down a
    /// moment later (see `leaving`).
    fn leave(&mut self) {
        self.let_leave();
        self.leaving.extend(self.player.take().into_iter().chain(self.held.take()));
        for v in &mut self.leaving {
            v.pause();
            v.set_sound(0.0, true);
        }
        self.left_files.extend(self.remakes.made.drain().map(|(_, f)| f));
        self.left = Instant::now();
        self.start_at = None;
        self.playing = false;
    }

    /// Another file is about to play: the picture there is now stays up,
    /// stopped, over the new one's window until that has its own.
    fn hold(&mut self) {
        self.playing = false;
        // One that never got as far as a picture just goes (one held already stays).
        let Some(mut v) = self.player.take().filter(|v| v.shown()) else { return };
        self.let_go_held();
        v.pause();
        v.set_sound(0.0, true);
        self.held = Some(v);
        std::mem::swap(&mut self.video, &mut self.spare);
        unsafe {
            // Right under the one held.
            let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
            let _ = SetWindowPos(self.video, Some(self.spare), 0, 0, 0, 0, flags);
        }
    }

    /// The held picture goes (its window first, so it doesn't turn black over the new one).
    fn let_go_held(&mut self) {
        if let Some(v) = self.held.take() {
            unsafe {
                let _ = ShowWindow(self.spare, SW_HIDE);
            }
            drop(v);
        }
    }

    /// Whether the file playing is still opening (see `Video::waiting`).
    fn opening(&self) -> bool {
        self.player.as_ref().is_some_and(|v| v.waiting())
    }

    /// Plays from `at` (seconds along the whole, across pieces).
    fn load(&mut self, at: f64) {
        // (The file has to stay free while a trimmed recording takes its place.)
        if self.trimming {
            self.unload();
            return;
        }
        // Its windows are about to be used again.
        self.let_leave();
        self.start_at = None;
        self.hold();
        let Some(clip) = &self.open else { return };
        let Some(i) =
            self.pieces.iter().rposition(|(_, s)| *s <= at + 0.001).or((!self.pieces.is_empty()).then_some(0))
        else {
            return;
        };
        self.piece = i;
        let (path, start) = self.pieces[i].clone();
        let at = (at - start).max(0.0);
        let title = if self.tl.is_some() {
            "Timeline \u{2014} Clips".to_string()
        } else if self.solo {
            format!("{} \u{2014} Edit recording", clip.name())
        } else {
            format!("{} \u{2014} Clips", clip.name())
        };
        let (file, track, gain) = self.heard(&path);
        self.gain = gain;
        let opened = Video::open(self.hwnd, self.video, &file, at, track);
        if self.start(opened) {
            unsafe {
                let _ = SetWindowTextW(self.hwnd, &HSTRING::from(title));
            }
        }
        self.after_load();
        self.place();
    }

    /// A player's been opened: it plays at the speed and loudness picked.
    fn start(&mut self, opened: Result<Video, String>) -> bool {
        match opened {
            Ok(mut v) => {
                // A new player starts at 1x: it takes the speed picked again.
                if self.speed != 1.0 {
                    v.set_rate(self.speed);
                    self.speed_check = Some(Instant::now());
                }
                v.set_sound(self.volume * self.gain, self.sound_off());
                // (A timeline's next piece is looked at as closely.)
                v.show_part(self.anim.near.part());
                self.player = Some(v);
                self.playing = true;
                true
            }
            Err(e) => {
                self.say(e);
                false
            }
        }
    }

    /// The Media Engine couldn't play the piece open: Windows' older player
    /// tries it, from where it was.
    fn try_old(&mut self) {
        let Some((path, start)) = self.pieces.get(self.piece).cloned() else { return };
        let (was, at) = (self.playing, (self.pos - start).max(0.0));
        self.player = None;
        let (file, track, gain) = self.heard(&path);
        self.gain = gain;
        let opened = Video::open_old(self.video, &file, at, track);
        if self.start(opened) && !was {
            self.toggle();
        }
        self.place();
    }

    fn edit(&mut self, clip: Clip) {
        self.open_clip(clip);
        self.load(0.0);
    }

    /// `clip` in the viewer, but nothing playing yet.
    fn open_clip(&mut self, clip: Clip) {
        self.ahead_due = !self.solo;
        self.on_line = false;
        self.forget_mix();
        self.len = self.secs_of(&clip.path).unwrap_or(0.0);
        if self.len <= 0.0 {
            self.thumbs.ask(&clip.path, self.eye);
        }
        self.vols = clip.side.volumes.clone();
        self.piece_apps.clear();
        self.zoom = None;
        self.pieces = vec![(clip.path.clone(), 0.0)];
        self.tl = None;
        self.open = Some(clip);
        self.pos = 0.0;
        self.sel = (0.0, None);
        self.renaming = None;
        self.opened();
    }

    /// The Timeline tab: the last part of what was played, as long as the
    /// timeline is set to keep (Timeline length), its sessions laid end to
    /// end, in the viewer. `from`: where to start (the latest minute if None).
    fn open_timeline(&mut self, from: Option<f64>) {
        self.sessions = crate::clips::sessions(&self.root);
        let window = if self.timeline.1 > 0 { self.timeline.1 as f64 } else { f64::MAX };
        // From the newest piece back, until the window is full.
        let mut picked: Vec<(PathBuf, Session, Vec<crate::clips::Piece>)> = Vec::new();
        let mut total = 0.0;
        for (dir, sess) in &self.sessions {
            let mut kept: Vec<crate::clips::Piece> = Vec::new();
            for p in sess.pieces.iter().rev() {
                if total >= window {
                    break;
                }
                total += p.len;
                kept.push(p.clone());
            }
            if !kept.is_empty() {
                kept.reverse();
                picked.push((dir.clone(), sess.clone(), kept));
            }
            if total >= window {
                break;
            }
        }
        picked.reverse();
        let mut segs = Vec::new();
        let mut at = 0.0;
        // Each piece's apps, and every app on the timeline (in the order they came).
        let mut apps: Vec<String> = Vec::new();
        self.piece_apps.clear();
        for (dir, _, kept) in &picked {
            for p in kept {
                for a in &p.tracks {
                    if !apps.contains(a) {
                        apps.push(a.clone());
                    }
                }
                self.piece_apps.insert(dir.join(&p.file), p.tracks.clone());
            }
        }
        for (dir, sess, kept) in picked {
            let first = kept[0].start;
            let last = kept.last().map_or(first, |p| p.start + p.len);
            let pieces = kept.iter().map(|p| (dir.join(&p.file), at + p.start - first)).collect();
            let end = at + (last - first);
            segs.push(Seg { game: sess.game.clone(), dir, sess, at, end, first, pieces });
            at = end;
        }
        if segs.is_empty() {
            self.close_editor();
            return;
        }
        let len = at;
        self.tl_games.clear();
        for g in &segs {
            if !self.tl_games.contains(&g.game) {
                self.tl_games.push(g.game.clone());
            }
        }
        let marks: Vec<f64> = segs
            .iter()
            .flat_map(|g| {
                let span = g.end - g.at;
                g.sess
                    .bookmarks
                    .iter()
                    .filter(move |b| **b >= g.first && **b <= g.first + span)
                    .map(move |b| g.at + b - g.first)
            })
            .collect();
        let highlights: Vec<crate::highlight::Highlight> = segs
            .iter()
            .flat_map(|g| {
                crate::highlight::cut(&g.sess.highlights, g.first, g.first + g.end - g.at)
                    .into_iter()
                    .map(|h| crate::highlight::Highlight { at: g.at + h.at, ..h })
            })
            .collect();
        self.hover_mark = None;
        let last = segs.last().cloned();
        self.pieces = segs.iter().flat_map(|g| g.pieces.clone()).collect();
        self.len = len;
        let side = Side {
            game: last.as_ref().map(|g| g.game.clone()).unwrap_or_default(),
            kind: "timeline".into(),
            codec: last.as_ref().map(|g| g.sess.codec.clone()).unwrap_or_default(),
            audio_tracks: crate::clips::Piece { tracks: apps, ..Default::default() }.sound_names(),
            bookmarks: marks,
            highlights,
            ..Default::default()
        };
        let fresh = self.tl.is_none();
        self.open = Some(Clip {
            path: crate::clips::timeline_root(&self.root),
            game: side.game.clone(),
            side,
            modified: last.as_ref().map_or(std::time::UNIX_EPOCH, |g| g.wall(g.at)),
            bytes: segs.iter().map(|g| g.sess.bytes()).sum(),
        });
        if self.tl.is_none() {
            self.forget_mix();
        }
        self.tl = Some(segs);
        // The apps' volumes as last set on the timeline (read again: as they are).
        if fresh {
            self.vols = self.timeline_vols();
        }
        self.renaming = None;
        let start = from.unwrap_or((len - 60.0).max(0.0)).clamp(0.0, len);
        if fresh {
            self.sel = (0.0, None);
            self.zoom = None;
            self.opened();
        } else {
            // Read again (Refresh): it stays as it was, a little longer.
            self.sel.1 = self.sel.1.map(|e| e.min(len));
            self.anim.track_fresh = true;
        }
        let was = self.playing || self.start_at.is_some();
        self.pos = start;
        if fresh {
            // The tab first, then its player (see `tick`).
            self.start_at = Some((start, false));
            return;
        }
        self.load(start);
        if !was && self.playing {
            self.toggle();
        }
    }

    /// The part of the Timeline tab's timeline at `t` (the last, past its end).
    fn seg_at(&self, t: f64) -> Option<usize> {
        let segs = self.tl.as_ref()?;
        Some(segs.iter().position(|g| t < g.end).unwrap_or(segs.len().saturating_sub(1)))
    }

    /// The wheel over the Timeline tab's row of games: along them.
    fn jump_wheel(&mut self, delta: i32, ctx: &Ctx) -> bool {
        let mut c = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut c);
            let _ = ScreenToClient(self.hwnd, &mut c);
        }
        let y = c.y as f32 / ctx.k;
        if self.tl.is_none() || self.jump_max <= 0.0 || !(TOP - 4.0..TOP + 40.0).contains(&y) {
            return false;
        }
        let to = (self.anim.jump.target - delta as f32 * 0.8).clamp(0.0, self.jump_max);
        aim(&mut self.anim.jump, to, self.anim.motion);
        true
    }

    /// The bar under that row: pressed and dragged along. None: not its business.
    fn jump_mouse(&mut self, ev: Mouse, x: f32, y: f32, w: f32) -> Option<bool> {
        let room = jump_room(w);
        if self.tl.is_none() || self.jump_max <= 0.0 {
            self.jump_drag = None;
            return None;
        }
        let (bar, len) = jump_bar(room, self.jump_max, self.anim.jump.value.clamp(0.0, self.jump_max));
        let at = x - JUMP_X;
        match ev {
            Mouse::Down if (TOP + 30.0..TOP + 40.0).contains(&y) && (0.0..=room).contains(&at) => {
                // Held where it's pressed; pressed beside it, it comes there.
                let on_bar = (bar..=bar + len).contains(&at);
                self.jump_drag = Some(if on_bar { at - bar } else { len / 2.0 });
            }
            Mouse::Move if self.jump_drag.is_some() => {}
            Mouse::Up if self.jump_drag.take().is_some() => return Some(true),
            _ => return None,
        }
        let held = self.jump_drag.unwrap_or(0.0);
        let to = (at - held) / (room - len).max(1.0) * self.jump_max;
        self.anim.jump.snap(to.clamp(0.0, self.jump_max));
        Some(true)
    }

    /// Jumps to game `k`'s latest part of the timeline (while editing, it's
    /// picked, ready to save).
    fn jump_game(&mut self, k: usize) {
        let Some(game) = self.tl_games.get(k).cloned() else { return };
        let Some(g) = self.tl.as_ref().and_then(|v| v.iter().rev().find(|g| g.game == game)).cloned() else { return };
        if self.editing {
            self.sel = (g.at, Some(g.end));
            self.show_part_picked();
        }
        self.seek(g.at);
        self.say(format!("{} \u{00B7} {} to {}", g.game, hms(g.at), hms(g.end)));
    }

    fn close_editor(&mut self) {
        // Nothing behind a recording to go back to.
        if self.solo {
            self.close_window();
            return;
        }
        // The gallery comes back to where this one is.
        if self.tl.is_none() {
            self.reveal = self.open.as_ref().map(|c| c.path.clone());
        }
        self.leave_clip();
        self.ahead.clear();
        self.left_still = None;
        self.anim.cards_back();
        self.place();
        self.refresh();
    }

    /// Lets go of what's open in the viewer, for the gallery or another.
    fn leave_clip(&mut self) {
        self.peek.hide();
        if self.coming.is_none() && self.player.as_ref().is_some_and(|v| v.shown()) {
            self.under = Some(false);
        }
        self.leave();
        self.forget_mix();
        self.coming = None;
        self.covered = None;
        // The clip as it is now, for its card (the folder is read again behind it).
        if let Some(open) = self.open.as_ref().filter(|_| self.tl.is_none()) {
            if let Some(c) = self.clips.iter_mut().find(|c| c.path == open.path) {
                c.clone_from(open);
            }
        }
        self.share.open = false;
        self.share.typing = None;
        self.anim.share.snap(0.0);
        self.mixer.open = false;
        self.mixer.drag = None;
        self.mixer.forget_heard();
        self.anim.mixer.snap(0.0);
        self.tl = None;
        self.zoom = None;
        (self.closer, self.zoom_was) = (None, None);
        self.drawn_seg = None;
        self.pieces.clear();
        self.open = None;
        self.editing = false;
        self.renaming = None;
        self.drag = None;
        self.hover_h = None;
        unsafe {
            let _ = SetWindowTextW(self.hwnd, w!("Clips"));
        }
    }

    fn toggle(&mut self) {
        let Some(v) = &mut self.player else { return };
        if self.playing {
            v.pause();
        } else {
            v.play();
        }
        self.playing = !self.playing;
    }

    /// Plays at `speed` (one of `SPEEDS`) from here on. The sound goes with
    /// it down to half speed and up to double; slower than that it's off.
    fn set_speed(&mut self, speed: f32) {
        if (speed - self.speed).abs() < 0.001 {
            return;
        }
        self.speed = speed;
        let (off, loud) = (self.sound_off(), self.volume * self.gain);
        if let Some(v) = &mut self.player {
            v.set_rate(speed);
            v.set_sound(loud, off);
            self.speed_check = (speed != 1.0).then(Instant::now);
        }
        let note = if speed < SOUND_MIN_SPEED { " (sound is off this slow)" } else { "" };
        self.say(format!("Playing at {}{note}", speed_label(speed)));
    }

    /// The next speed up or down (`[` and `]`).
    fn step_speed(&mut self, up: bool) {
        let at = SPEEDS.iter().position(|s| (s - self.speed).abs() < 0.001).unwrap_or(2);
        let to = if up { (at + 1).min(SPEEDS.len() - 1) } else { at.saturating_sub(1) };
        self.set_speed(SPEEDS[to]);
    }

    /// The player was asked for a speed a moment ago: did it take it? If not
    /// (a clip can refuse), it goes back to 1x and says so.
    fn check_speed(&mut self) {
        let Some(at) = self.speed_check else { return };
        if at.elapsed() < SPEED_CHECK {
            return;
        }
        self.speed_check = None;
        let Some(v) = &mut self.player else { return };
        let got = v.rate();
        if (got - self.speed).abs() > 0.01 {
            self.speed = 1.0;
            v.set_rate(1.0);
            v.set_sound(self.volume * self.gain, self.muted || self.gain <= 0.0);
            self.say("Windows' player can't play this clip at that speed");
        }
    }

    /// The volume, from the slider (0 to 1). Raising it unmutes.
    fn set_volume(&mut self, v: f32) {
        self.volume = ((v * 100.0).round() / 100.0).clamp(0.0, 1.0);
        if self.volume > 0.0 {
            self.muted = false;
        }
        self.apply_sound();
    }

    fn toggle_mute(&mut self) {
        self.muted = !self.muted;
        self.apply_sound();
    }

    /// Whether the player's sound is off: muted, too slow, or none of the
    /// apps ticked is in what's playing.
    fn sound_off(&self) -> bool {
        self.muted || self.speed < SOUND_MIN_SPEED || self.gain <= 0.0
    }

    fn apply_sound(&mut self) {
        let (muted, loud) = (self.sound_off(), self.volume * self.gain);
        if let Some(v) = &mut self.player {
            v.set_sound(loud, muted);
        }
    }

    /// The clip's sound tracks' names (as many as it has; "Sound" for one with no names kept).
    fn track_names(&self) -> Vec<String> {
        let names = self.open.as_ref().map(|c| c.side.audio_tracks.clone()).unwrap_or_default();
        if names.is_empty() {
            vec!["Sound".into()]
        } else {
            names
        }
    }

    /// Plays on from where it is with the sound chosen now (a track is picked
    /// when the clip is loaded).
    fn reload(&mut self) {
        let (was, at) = (self.playing, self.pos);
        self.load(at);
        if !was && self.playing {
            self.toggle();
        }
        self.pos = at;
    }

    fn seek(&mut self, secs: f64) {
        let s = secs.clamp(0.0, self.len.max(0.0));
        self.last_seek = Instant::now();
        if self.drag.is_none() {
            self.anim.head_jump = Some(Instant::now());
        }
        self.show_time(s);
        let i = self.pieces.iter().rposition(|(_, st)| *st <= s + 0.001).unwrap_or(0);
        // Another piece of a timeline: that one, played or paused as this was.
        if i != self.piece || self.player.is_none() {
            let was = self.playing || self.start_at.is_some();
            self.load(s);
            if !was {
                self.toggle();
            }
            self.pos = s;
            return;
        }
        let start = self.pieces.get(i).map_or(0.0, |p| p.1);
        let Some(v) = &mut self.player else { return };
        v.seek(s - start);
        self.pos = s;
    }

    /// Dragging along the timeline: the playhead follows the pointer at once,
    /// the picture as fast as the player can keep up (see `SCRUB_GAP`). While
    /// another piece opens, it waits: opened over and over, none would get as
    /// far as a picture.
    fn scrub_to(&mut self, secs: f64) {
        let s = secs.clamp(0.0, self.len.max(0.0));
        self.pos = s;
        if self.last_seek.elapsed() >= SCRUB_GAP && !self.opening() {
            self.scrub = None;
            self.seek(s);
        } else {
            self.scrub = Some(s);
        }
    }

    /// The bookmarks were changed in the viewer: kept with the clip, or
    /// each with the session it's in (the Timeline tab).
    fn save_marks(&mut self) {
        let Some(clip) = &self.open else { return };
        let Some(segs) = &mut self.tl else {
            clip.side.save(&clip.path);
            return;
        };
        let marks = &clip.side.bookmarks;
        for g in segs.iter_mut() {
            let span = g.end - g.at;
            // Its bookmarks outside the part shown stay as they were.
            let mut b: Vec<f64> =
                g.sess.bookmarks.iter().copied().filter(|b| *b < g.first || *b > g.first + span).collect();
            b.extend(marks.iter().filter(|m| **m >= g.at && **m <= g.end).map(|m| g.own(*m)));
            b.sort_by(|a, b| a.total_cmp(b));
            if b == g.sess.bookmarks {
                continue;
            }
            g.sess.bookmarks = b;
            // The session as it is on disk now (a game still playing adds pieces), with these bookmarks.
            let mut now = Session::load(&g.dir).unwrap_or_else(|| g.sess.clone());
            now.bookmarks = g.sess.bookmarks.clone();
            now.save(&g.dir);
        }
    }

    fn sel_end(&self) -> f64 {
        self.sel.1.unwrap_or(self.len).min(self.len.max(0.0))
    }

    fn marks(&self) -> Vec<f64> {
        self.open.as_ref().map(|c| c.side.bookmarks.clone()).unwrap_or_default()
    }

    /// The timeline's rect (x, y, w, h) in a window `w` by `h` (it rides
    /// up with the panel as it grows into editing).
    fn timeline(&self, w: f32, h: f32) -> (f32, f32, f32, f32) {
        (88.0, h - self.panel_h() + 24.0, (w - 176.0).max(40.0), 30.0)
    }

    fn time_at(&self, x: f32, w: f32, h: f32) -> f64 {
        let (tx, _, tw, _) = self.timeline(w, h);
        let (a, span) = self.view();
        a + (((x - tx) / tw).clamp(0.0, 1.0) as f64) * span
    }

    /// The part of the clip (or timeline) the timeline shows: where it
    /// starts and how long it is (all of it unless zoomed in).
    fn view(&self) -> (f64, f64) {
        let len = self.len.max(0.001);
        match self.zoom {
            Some((a, span)) if span < len => (a.clamp(0.0, len - span), span),
            _ => (0.0, len),
        }
    }

    /// Whether it's long enough to zoom into.
    fn zoomable(&self) -> bool {
        self.len >= ZOOM_MIN * 2.0
    }

    /// Zooms in (`by` under 1) or out around time `at`, which stays where it is.
    fn zoom_by(&mut self, by: f64, at: f64) {
        self.closer = None;
        if !self.zoomable() {
            self.zoom = None;
            return;
        }
        let (a, span) = self.view();
        let frac = ((at - a) / span).clamp(0.0, 1.0);
        let to = (span * by).clamp(ZOOM_MIN, self.len);
        self.zoom = if to >= self.len - 0.01 { None } else { Some(((at - frac * to).clamp(0.0, self.len - to), to)) };
    }

    /// Moves a zoomed-in view along by `secs`.
    fn pan(&mut self, secs: f64) {
        self.closer = None;
        if let Some((a, span)) = self.zoom {
            self.zoom = Some(((a + secs).clamp(0.0, (self.len - span).max(0.0)), span));
        }
    }

    /// The wheel in the viewer: over the timeline it zooms in or out around
    /// the pointer (with Shift, it moves a zoomed-in view along).
    fn wheel_timeline(&mut self, delta: i32, ctx: &Ctx) -> bool {
        let (w, h) = ctx.size();
        let (x, y) = self.pointer();
        let (tx, ty, tw, th) = self.timeline(w, h);
        if y < ty - 16.0 || y > ty + th + 14.0 || x < tx - 10.0 || x > tx + tw + 10.0 || !self.zoomable() {
            return false;
        }
        let notches = delta as f64 / 120.0;
        if unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0 {
            let (_, span) = self.view();
            self.pan(-notches * span * 0.2);
        } else {
            let at = self.time_at(x, w, h);
            self.zoom_by(ZOOM_STEP.powf(notches), at);
        }
        true
    }

    /// Playing on past a zoomed-in view's edge: the view turns the page, so the playhead stays in sight.
    /// (Paused, the view stays where it was moved to; a jump brings it along, see `seek`.)
    fn follow_head(&mut self) {
        if self.playing {
            self.show_time(self.pos);
        }
    }

    /// A zoomed-in view moved along to show time `t` (a page on, or centred on it).
    fn show_time(&mut self, t: f64) {
        let (a, span) = self.view();
        if self.zoom.is_some() && self.drag.is_none() && (t < a || t > a + span) {
            let start = if t > a + span && t < a + span * 1.5 { t - span * 0.1 } else { t - span / 2.0 };
            self.zoom = Some((start.clamp(0.0, (self.len - span).max(0.0)), span));
        }
    }

    fn add_mark(&mut self) {
        // Bookmarks live in a clip's side file; a recording has none.
        if self.solo {
            return;
        }
        let t = (self.pos * 10.0).round() / 10.0;
        let Some(clip) = &mut self.open else { return };
        let b = &mut clip.side.bookmarks;
        if b.iter().any(|m| (m - t).abs() < 0.5) {
            return;
        }
        b.push(t);
        b.sort_by(|a, b| a.total_cmp(b));
        self.save_marks();
        self.say(format!("Bookmark at {}", hms(t)));
    }

    /// To the next bookmark or highlight, or the one before (a highlight: a
    /// little before it, to see it happen).
    fn jump_mark(&mut self, forward: bool) {
        let mut marks = self.marks();
        if self.marks_shown {
            marks.extend(self.highlights().iter().map(|h| h.lead_in()));
        }
        marks.sort_by(|a, b| a.total_cmp(b));
        let next = if forward {
            marks.iter().copied().find(|&m| m > self.pos + 0.3)
        } else {
            marks.iter().rev().copied().find(|&m| m < self.pos - 0.3)
        };
        if let Some(m) = next {
            self.seek(m);
        }
    }

    /// Saves the picked part: as a new clip beside this one, or in its place.
    fn cut(&mut self, in_place: bool) {
        let Some(clip) = self.open.clone() else { return };
        let (mut from, mut to) = (self.sel.0, self.sel_end());
        // From the Timeline tab: the part picked within one game's session
        // (sessions can differ in size and sound), laid from its start.
        let mut from_session = None;
        let mut note = None;
        if let Some(g) = self.seg_at(from).and_then(|i| self.tl.as_ref()?.get(i).cloned()) {
            if to > g.end + 0.5 {
                note = Some(format!("Only {}'s part goes in, to {}", g.game, hms(g.end)));
            }
            to = to.min(g.end);
            // (As the clip key's are dated: when its end was played.)
            let played = if g.sess.started > 0 { g.wall(to) } else { std::time::SystemTime::now() };
            let pieces: Vec<(PathBuf, f64)> = g.pieces.iter().map(|(p, at)| (p.clone(), at - g.at)).collect();
            let marks: Vec<f64> =
                clip.side.bookmarks.iter().filter(|m| **m >= g.at && **m <= g.end).map(|m| m - g.at).collect();
            let highlights = crate::highlight::cut(&clip.side.highlights, g.at, g.end);
            from -= g.at;
            to -= g.at;
            from_session = Some((g.sess.clone(), pieces, marks, highlights, played));
        }
        if self.busy {
            return;
        }
        if to - from < 1.0 {
            self.say("Pick at least a second to keep");
            return;
        }
        if self.solo {
            self.cut_recording(clip.path, from, to, in_place);
            return;
        }
        // The whole clip again is only worth it with some of its sound left out.
        let keep = self.keep_for(&self.track_names());
        let all_sound = keep.iter().all(|g| (g - 1.0).abs() < 0.001);
        if !in_place && from_session.is_none() && all_sound && from <= 0.5 && to >= self.len - 0.5 {
            self.say("That's the whole clip: move the start or end, or leave out a sound track");
            return;
        }
        if in_place && from_session.is_some() {
            return;
        }
        if in_place && self.share.running.is_some() {
            self.say("Wait for the export to finish first");
            return;
        }
        self.saving(in_place, note);
        if in_place {
            self.unload();
        }
        // From the timeline: a new clip in the game's folder, joined from its
        // pieces, with one sound track of the apps ticked (each piece's own
        // tracks, by place; all the Mix: copied as it is).
        let root = self.root.clone();
        let places: HashMap<PathBuf, Vec<(usize, f32)>> = from_session
            .as_ref()
            .map(|(_, pieces, ..)| pieces.iter().map(|(p, _)| (p.clone(), self.places_for(p))).collect())
            .unwrap_or_default();
        let (hwnd, progress) = (self.hwnd.0 as isize, self.cut_progress.clone());
        crate::named("clips cut", move || {
            unsafe {
                let _ = windows::Win32::System::Com::CoInitializeEx(
                    None,
                    windows::Win32::System::Com::COINIT_MULTITHREADED,
                );
            }
            let owner = HWND(hwnd as *mut _);
            let said = |f: f32| progress.store(f.clamp(0.0, 1.0).to_bits(), Ordering::Release);
            let began = Instant::now();
            let done: Done = if let Some((s, pieces, marks, highlights, played)) = from_session {
                let dst = timeline_clip_path(&root, &s.game, played);
                // One track, the same in every piece and as loud as it is (the
                // Mix, mostly): copied, with nothing to make again.
                let mut each = places.values();
                let first = each.next().and_then(|v| Some(v.first().filter(|t| v.len() == 1 && t.1 == 1.0)?.0));
                let alone = first.filter(|&k| each.all(|v| v == &[(k, 1.0)]));
                let joined = if let Some(alone) = alone {
                    // (Later pieces can hold more tracks than the first.)
                    let only: Vec<f32> = (0..64).map(|i| if i == alone { 1.0 } else { 0.0 }).collect();
                    crate::clips::join(&pieces, &dst, from, to, &only, &[], &said)
                } else {
                    let places = |p: &Path| places.get(p).cloned().unwrap_or_else(|| vec![(0, 1.0)]);
                    crate::clips::join_picking(&pieces, &dst, from, to, &places, &said)
                };
                match joined {
                    Ok((real, len)) => {
                        let side = Side {
                            game: s.game.clone(),
                            kind: "clip".into(),
                            codec: s.codec.clone(),
                            audio_tracks: vec!["Mix".into()],
                            bookmarks: marks,
                            highlights,
                            ..Default::default()
                        };
                        side.cut(real, real + len).save(&dst);
                        crate::clips::date(&dst, played);
                        Ok((dst, len, false))
                    }
                    Err(e) => {
                        let _ = std::fs::remove_file(&dst);
                        Err(e.message())
                    }
                }
            } else if in_place {
                crate::clips::trim_in_place(owner, &clip.path, from, to, &keep, &said)
                    .map(|len| (clip.path.clone(), len, true))
                    .map_err(|e| e.message())
            } else {
                let dst = crate::clips::beside(&clip.path, "cut");
                match crate::clips::cut(&clip.path, &dst, from, to, &keep, &said) {
                    Ok((_, len)) => Ok((dst, len, false)),
                    Err(e) => {
                        let _ = std::fs::remove_file(&dst);
                        Err(e.message())
                    }
                }
            };
            if let Ok((file, len, _)) = &done {
                let mb = std::fs::metadata(file).map_or(0, |m| m.len() / 1_000_000);
                crate::config::log(&format!("clips: saved {len:.1} s ({mb} MB) in {:.1?}", began.elapsed()));
            }
            let ptr = Box::into_raw(Box::new(done));
            unsafe {
                if PostMessageW(Some(owner), CUT_DONE, WPARAM(0), LPARAM(ptr as isize)).is_err() {
                    drop(Box::from_raw(ptr));
                }
            }
        });
    }

    /// Saves the part picked of a screen recording, from exactly where it was
    /// picked: beside it, or in its place (the original goes to the Recycle Bin).
    fn cut_recording(&mut self, path: PathBuf, from: f64, to: f64, in_place: bool) {
        if from <= 0.05 && to >= self.len - 0.05 {
            self.say("That's the whole recording: move the start or end first");
            return;
        }
        if in_place && self.share.running.is_some() {
            self.say("Wait for the export to finish first");
            return;
        }
        self.saving(in_place, None);
        if in_place {
            self.unload();
            self.trimming = true;
        }
        let (hwnd, progress) = (self.hwnd.0 as isize, self.cut_progress.clone());
        crate::named("recording cut", move || {
            unsafe {
                let _ = windows::Win32::System::Com::CoInitializeEx(
                    None,
                    windows::Win32::System::Com::COINIT_MULTITHREADED,
                );
            }
            let owner = HWND(hwnd as *mut _);
            let dst = crate::clips::beside(&path, if in_place { "(cutting)" } else { "cut" });
            let job = crate::clipexport::Job {
                pieces: vec![(path.clone(), 0.0)],
                from,
                to,
                sound: vec![(0, 1.0)],
                by_piece: Vec::new(),
                limit: None,
                exact: true,
                audio_only: false,
                dst: dst.clone(),
            };
            let said = |f: f32| progress.store(f.clamp(0.0, 1.0).to_bits(), Ordering::Release);
            let done: Done = crate::clipexport::run(&job, &said, &Default::default()).and_then(|_| {
                let len = crate::clips::duration(&dst).unwrap_or(to - from);
                if !in_place {
                    return Ok((dst, len, false));
                }
                crate::clips::take_place(owner, &path, &dst).map_err(|e| e.message())?;
                Ok((path, len, true))
            });
            if let Err(e) = &done {
                crate::config::log(&format!("recording: couldn't save the part picked ({e})"));
            }
            let ptr = Box::into_raw(Box::new(done));
            unsafe {
                if PostMessageW(Some(owner), CUT_DONE, WPARAM(0), LPARAM(ptr as isize)).is_err() {
                    drop(Box::from_raw(ptr));
                }
            }
        });
    }

    /// A save begins: its button says so (and how far along it is). `note`:
    /// what else there is to say about it.
    fn saving(&mut self, in_place: bool, note: Option<String>) {
        self.busy = true;
        self.save_by = if in_place { TRIM } else { SAVE_NEW };
        self.saved = None;
        self.cut_progress.store(0, Ordering::Release);
        match note {
            Some(n) => self.say(n),
            None => self.status = None,
        }
    }

    /// What button `id` (Save as new, or Cut) says while it's at it, and just after.
    fn save_words(&self, id: u32) -> Option<String> {
        if self.save_by != id {
            return None;
        }
        let cut = id == TRIM;
        if self.busy {
            let done = f32::from_bits(self.cut_progress.load(Ordering::Acquire));
            let words = match (cut, self.solo) {
                (true, true) => "Trimming\u{2026}",
                (true, false) => "Cutting\u{2026}",
                _ => "Saving\u{2026}",
            };
            return Some(format!("{words} {}%", (done * 100.0).round() as u32));
        }
        self.saved.map(|_| if !cut { "Saved" } else if self.solo { "Trimmed" } else { "Cut" }.to_string())
    }

    fn cut_done(&mut self, done: Done) {
        self.busy = false;
        self.trimming = false;
        match done {
            Ok((path, len, in_place)) => {
                self.saved = Some(Instant::now());
                self.kept = true;
                self.thumbs.forget(&path);
                if in_place {
                    // The cut clip, opened again from its start (with the
                    // tracks it kept, all of them in the Mix it now has).
                    self.forget_mix();
                    if let Some(c) = &mut self.open {
                        c.side = Side::load(&path).unwrap_or_default();
                    }
                    self.vols = self.open.as_ref().map(|c| c.side.volumes.clone()).unwrap_or_default();
                    if let (Some(c), Ok(m)) = (&mut self.open, std::fs::metadata(&path)) {
                        c.bytes = m.len();
                    }
                    self.len = len;
                    self.zoom = None;
                    self.sel = (0.0, None);
                    self.sel_was = self.sel;
                    self.load(0.0);
                    self.say(format!("Cut to {} (the original is in the Recycle Bin)", hms(len)));
                } else if !self.editing {
                    // (Editing, its button says so.)
                    let name = path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    self.say(format!("Saved \u{201C}{name}\u{201D} ({})", hms(len)));
                }
                self.refresh();
            }
            Err(e) => {
                if self.player.is_none() {
                    self.load(self.pos);
                }
                self.say(format!("Couldn't cut the {} ({e})", self.noun()));
            }
        }
    }

    fn finish_rename(&mut self) {
        let Some(name) = self.renaming.take() else { return };
        if self.still_saving() {
            return;
        }
        if self.share.running.is_some() {
            self.say("Wait for the export to finish first");
            return;
        }
        let Some(clip) = self.open.clone() else { return };
        if name.trim() == clip.name() {
            return;
        }
        let at = self.pos;
        self.unload();
        match crate::clips::rename(&clip.path, &name) {
            Ok(to) => {
                if let Some(c) = self.clips.iter_mut().find(|c| c.path == clip.path) {
                    c.path.clone_from(&to);
                }
                if let Some(c) = &mut self.open {
                    c.path = to;
                }
                self.say("Renamed");
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                self.say(format!("A {} already has that name", self.noun()))
            }
            Err(_) => self.say(format!("Couldn't rename the {}", self.noun())),
        }
        self.load(at);
    }

    fn delete(&mut self) {
        // The Timeline tab's timeline isn't one thing to delete (it lets its oldest go by itself).
        if self.tl.is_some() {
            return;
        }
        let Some(clip) = self.open.clone() else { return };
        if self.still_saving() {
            return;
        }
        if self.share.running.is_some() {
            self.say("Wait for the export to finish first");
            return;
        }
        // Going through them, it's on to the next one (this one's picture
        // is taken while there is one).
        let on = self.steps();
        if on {
            self.left_still = self.still();
        }
        self.unload();
        let files = [clip.path.clone(), Side::path_for(&clip.path)];
        // A recording's window closes once it's gone (see LOADED).
        if self.solo {
            let files: Vec<String> =
                files.iter().filter(|p| p.exists()).map(|p| p.to_string_lossy().into_owned()).collect();
            let hwnd = self.hwnd.0 as isize;
            crate::deskicons::delete_then(self.hwnd, &files, false, move || unsafe {
                let _ = PostMessageW(Some(HWND(hwnd as *mut _)), LOADED, WPARAM(1), LPARAM(0));
            });
            return;
        }
        let next = if on { self.after_open() } else { None };
        self.recycle(&files, &files[..1], format!("\u{201C}{}\u{201D}", clip.name()));
        self.from_big = on;
        self.go_on(next);
    }

    /// Takes files being deleted out of the gallery at once, until the
    /// delete's done (see `LOADED`) and the folder's read again.
    fn forget_files(&mut self, paths: &[PathBuf]) {
        self.deleting.extend(paths.iter().cloned());
        self.clips.retain(|c| !self.deleting.contains(&c.path));
        self.shots.retain(|s| !self.deleting.contains(&s.path));
        self.rank();
    }

    /// The files behind the gallery, clips and screenshots together, the newest first.
    fn items(&self, view: View) -> Vec<Item> {
        let clips = if view == View::Shots { 0 } else { self.clips.len() };
        let shots = if view == View::Clips { 0 } else { self.shots.len() };
        crate::clips::newest_first(&self.clips[..clips], &self.shots[..shots])
    }

    fn path_of(&self, i: Item) -> &PathBuf {
        match i {
            Item::Clip(i) => &self.clips[i].path,
            Item::Shot(i) => &self.shots[i].path,
        }
    }

    /// When it was made.
    fn made(&self, i: Item) -> std::time::SystemTime {
        match i {
            Item::Clip(i) => self.clips[i].modified,
            Item::Shot(i) => self.shots[i].modified,
        }
    }

    fn game_of(&self, i: Item) -> &String {
        match i {
            Item::Clip(i) => &self.clips[i].game,
            Item::Shot(i) => &self.shots[i].game,
        }
    }

    /// What the gallery shows now, one entry a card: clips, screenshots or
    /// both (`view`), of the game picked, or the favourites, in the order picked.
    fn cards(&self) -> Vec<Item> {
        let mut items = self.items(self.view);
        items.retain(|&i| self.filter.as_ref().is_none_or(|g| self.game_of(i) == g));
        if self.favs_only {
            // (Only clips can be starred.)
            items.retain(|&i| matches!(i, Item::Clip(c) if self.clips[c].side.favorite));
        }
        self.sort_items(&mut items);
        items
    }

    /// The games over the gallery: those with anything in what it shows, the
    /// one with the newest first.
    fn chip_games(&self) -> Vec<String> {
        let mut games: Vec<String> = Vec::new();
        for i in self.items(self.view) {
            let g = self.game_of(i);
            if !g.is_empty() && !games.contains(g) {
                games.push(g.clone());
            }
        }
        games
    }

    /// The card for `item`, the `n`th shown, made only for the cards in view
    /// (its lines are worked out each frame it's drawn).
    fn card(&self, n: usize, item: Item) -> Card {
        let id = CARD + n as u32;
        let i = match item {
            Item::Clip(i) => i,
            Item::Shot(i) => return self.shot_card(id, i),
        };
        let c = &self.clips[i];
        Card {
            id,
            thumb: c.path.clone(),
            title: card_title(&c.game, c.name()),
            line: format!("{} \u{00B7} {}", when(c.modified), crate::appwin::size_text(c.bytes)),
            secs: None,
            recording: c.is_recording(),
            marks: c.side.bookmarks.len(),
            fav: c.side.favorite,
            shot: false,
        }
    }

    /// A card was clicked: the clip in the viewer, or the screenshot big.
    fn open_card(&mut self, n: usize) {
        let Some(path) = self.drawn.get(n) else { return };
        if let Some(c) = self.clips.iter().find(|c| &c.path == path).cloned() {
            self.edit(c);
        } else if let Some(s) = self.shots.iter().find(|s| &s.path == path).cloned() {
            self.open_shot(s);
        }
    }

    /// One of a set (a game): its plate and the bar under the one picked
    /// fade between picked and not (the picked one raised, with the theme's
    /// edge), and light under the pointer. `dot`: a colour before the label
    /// (a game's on the timeline).
    #[allow(clippy::too_many_arguments)]
    fn choice(
        &mut self,
        p: &Painter,
        f: &Fonts,
        kit: &mut Kit,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        label: &str,
        icon: Option<u32>,
        on: bool,
        id: u32,
        dot: Option<Color>,
    ) {
        let st = super::style();
        let (hot, down) = kit.lit(id);
        let on = self.anim.glow(PICKED | id, on as u32 as f32).min(1.0);
        let hv = self.anim.glow(id, hot as u32 as f32).min(1.0);
        let r = st.r(h, 8.0).max(if st.radius > 0.0 { 4.0 } else { 0.0 });
        let a = 0.035 * (1.0 - on) + 0.04 * hv - if down { 0.02 } else { 0.0 };
        p.rrect(x, y, w, h, r, st.wash(a.max(0.0)));
        if on > 0.01 {
            p.faded(on, x - 4.0, y - 2.0, w + 8.0, h + 8.0, || st.surface(p, x, y, w, h, r, Depth::Raised));
            let bar = (w * 0.4).min(16.0) * on;
            p.rrect(x + (w - bar) / 2.0, y + h - 3.0, bar, 3.0, 1.5, st.accent);
        }
        let ink = st.ink(0.78 + 0.19 * on);
        let tw = p.measure(label, &f.body);
        let iw = if icon.is_some() || dot.is_some() { 16.0 } else { 0.0 };
        let gap = if iw > 0.0 { 6.0 } else { 0.0 };
        let mut lx = x + (w - tw - iw - gap) / 2.0;
        if let Some(c) = dot {
            p.circle(lx + 8.0, y + h / 2.0, 4.0, c);
            lx += iw + gap;
        }
        if let (Some(g), Some(font)) = (icon, &f.icons) {
            if let Some(c) = char::from_u32(g) {
                p.text(&c.to_string(), font, lx, y, 16.0, h, Align::Center, ink);
            }
            lx += iw + gap;
        }
        p.text(label, &f.body, lx, y, tw + 4.0, h, Align::Left, ink);
        kit.hit(x, y, w, h, id);
    }

    /// The header: the title, how many and how big (or what the timeline
    /// shows), the Gallery and Timeline tabs, the folder, Refresh and the settings.
    fn draw_header(&mut self, p: &Painter, f: &Fonts, w: f32, kit: &mut Kit) {
        let st = super::style();
        p.text("Clips", &f.title, 24.0, 10.0, 300.0, 30.0, Align::Left, st.ink(0.95));
        kit.button(p, f, w - 224.0, 16.0, 136.0, 32.0, "Open folder", Some(0xE838), Look::Key, OPEN_FOLDER);
        kit.round(p, f, w - 68.0, 32.0, 16.0, 0xE72C, Look::Plain, REFRESH);
        // Game clips' settings.
        kit.round(p, f, w - 28.0, 32.0, 16.0, 0xE713, Look::Plain, SETTINGS);
        // (The timeline's Share is on the bar under the picture: here it would
        // move the tabs from under the pointer each time one's picked.)
        let viewing = self.timeline_tab && self.tl.is_some() && self.open.is_some();
        let tabs = self.draw_tabs(p, f, kit, w - 224.0 - 16.0);
        let sub = if self.timeline_tab {
            let (on, secs) = self.timeline;
            let shown = self.tl.as_ref().and_then(|v| v.last()).map_or(0.0, |g| g.end);
            // What was being played where the playhead is, and when.
            let now = match self.seg_at(self.pos).and_then(|i| self.tl.as_ref()?.get(i)) {
                Some(g) if viewing => format!(" \u{00B7} {}, {}", g.game, when(g.wall(self.pos))),
                _ => String::new(),
            };
            if !on {
                "The timeline is off".to_string()
            } else if shown > 0.0 {
                format!(
                    "The last {} you played \u{00B7} keeps {}{now}",
                    hms(shown),
                    crate::capture::settings::show_secs(secs)
                )
            } else {
                format!("Keeps the last {} you play", crate::capture::settings::show_secs(secs))
            }
        } else if self.loading {
            String::new()
        } else {
            let (mut clips, mut shots, mut bytes) = (0, 0, 0u64);
            for i in self.cards() {
                match i {
                    Item::Clip(i) => (clips, bytes) = (clips + 1, bytes + self.clips[i].bytes),
                    Item::Shot(i) => (shots, bytes) = (shots + 1, bytes + self.shots[i].bytes),
                }
            }
            format!("{} \u{00B7} {}", counted(clips, shots, self.view == View::Shots), crate::appwin::size_text(bytes))
        };
        let room = (tabs - 40.0).max(120.0);
        p.text(&sub, &f.small, 24.0, 38.0, room, 18.0, Align::Left, st.ink(0.6));
        if viewing {
            let end = p.measure(&sub, &f.small).min(room - 78.0);
            self.draw_zoom(p, f, 24.0 + end + 10.0, 36.0, kit);
        }
    }

    /// Gallery and Timeline as Windows 11 draws tabs: the label (and its
    /// icon), lit under the pointer, the one picked in full ink with the
    /// accent's short bar under it, which slides (and stretches) to the
    /// other when it's picked. Ends at `right`; returns where they start.
    fn draw_tabs(&mut self, p: &Painter, f: &Fonts, kit: &mut Kit, right: f32) -> f32 {
        let st = super::style();
        let tabs = [("Gallery", 0xE8B9, TAB_CLIPS), ("Timeline", 0xE81C, TAB_TIMELINE)];
        let widths: Vec<f32> = tabs.iter().map(|(l, _, _)| p.measure(l, &f.body) + 16.0 + 8.0 + 32.0).collect();
        let total = widths.iter().sum::<f32>() + 4.0;
        let (y, h) = (14.0, 36.0);
        let left = right - total;
        let mut x = left;
        let mut bar = left;
        for (k, (label, icon, id)) in tabs.into_iter().enumerate() {
            let tw = widths[k];
            let on = (id == TAB_TIMELINE) == self.timeline_tab;
            let (hot, down) = kit.lit(id);
            let hv = self.anim.glow(id, hot as u32 as f32).min(1.0);
            let onv = self.anim.glow(PICKED | id, on as u32 as f32).min(1.0);
            let r = st.r(h, 6.0).max(if st.radius > 0.0 { 4.0 } else { 0.0 });
            let a = 0.06 * hv - if down { 0.02 } else { 0.0 };
            if a > 0.002 {
                p.rrect(x, y, tw, h, r, st.wash(a));
            }
            let ink = st.ink(0.6 + 0.37 * onv);
            let lw = p.measure(label, &f.body);
            let lx = x + (tw - lw - 24.0) / 2.0;
            glyph(p, f, icon, lx, y + 10.0, 16.0, blend(st.ink(0.6), st.accent, onv));
            p.text(label, &f.body, lx + 24.0, y, lw + 4.0, h - 2.0, Align::Left, ink);
            kit.hit(x, y, tw, h, id);
            if on {
                bar = x + tw / 2.0;
            }
            x += tw + 4.0;
        }
        // The bar under the picked tab slides over, stretching as it goes.
        let s = &mut self.anim.tab_x;
        if self.anim.tab_new || !self.anim.motion {
            s.snap(bar);
            self.anim.tab_new = false;
        } else {
            s.set(bar);
        }
        let stretch = (s.target - s.value).abs().min(60.0);
        let bw = 18.0 + stretch * 0.7;
        p.rrect(s.value - bw / 2.0, y + h - 3.0, bw, 3.0, 1.5, st.accent);
        left
    }

    /// The Timeline tab: the header, the games to jump to, then the
    /// timeline in the viewer (the picture, and the panel with Edit).
    fn draw_timeline_view(&mut self, p: &Painter, f: &Fonts, w: f32, h: f32, kit: &mut Kit) {
        // On the screen: its player can start (see `tick`).
        if let Some((_, drawn)) = &mut self.start_at {
            *drawn = true;
        }
        self.draw_header(p, f, w, kit);
        let e = self.anim.scene.value.clamp(0.0, 1.0);
        p.faded(e, 0.0, TOP - 4.0, w, CHIPS, || {
            p.translate(0.0, (e - 1.0) * 8.0);
            self.draw_jump_row(p, f, w, kit);
            p.translate(0.0, 0.0);
        });
        let ph = self.panel_h();
        stage(p, w, h, TOP + CHIPS, ph, self.share_w());
        p.faded(e, 0.0, h - ph, w, ph, || {
            p.translate(0.0, (1.0 - e) * 48.0);
            self.draw_panel(p, f, w, h, kit);
            p.translate(0.0, 0.0);
        });
        self.draw_share(p, f, w, h, TOP + CHIPS, kit);
        self.draw_mixer(p, f, w, h, TOP + CHIPS, kit);
    }

    /// The Timeline tab's games, to jump to (the one the playhead is in is
    /// lit; each has its colour on the timeline), and Latest. More games
    /// than fit scroll along (the wheel over them, or the bar under them).
    fn draw_jump_row(&mut self, p: &Painter, f: &Fonts, w: f32, kit: &mut Kit) {
        let st = super::style();
        let y = TOP;
        let cur = self.seg_at(self.pos);
        let moved = std::mem::replace(&mut self.drawn_seg, cur) != cur;
        let cur_game = cur.and_then(|i| self.tl.as_ref()?.get(i)).map(|g| g.game.clone());
        p.text("Jump to", &f.small, 24.0, y, 64.0, 30.0, Align::Left, st.ink(0.6));
        let latest = w - 24.0 - 104.0;
        let games = self.tl_games.clone();
        let widths: Vec<f32> = games.iter().map(|g| p.measure(g, &f.body) + 28.0 + 16.0).collect();
        let (room, all) = (jump_room(w), widths.iter().map(|w| w + 8.0).sum::<f32>() - 8.0);
        self.jump_max = (all - room).max(0.0);
        let is_cur = |g: &String| cur_game.as_ref() == Some(g);
        let mut to = self.anim.jump.target.clamp(0.0, self.jump_max);
        // The playhead went into another game: its button comes into sight.
        if let (true, None, Some(k)) = (moved, self.jump_drag, games.iter().position(is_cur)) {
            let from = widths[..k].iter().map(|w| w + 8.0).sum::<f32>();
            to = to.min(from).max((from + widths[k] - room).min(from)).clamp(0.0, self.jump_max);
        }
        if to != self.anim.jump.target {
            aim(&mut self.anim.jump, to, self.anim.motion);
        }
        let scroll = self.anim.jump.value.clamp(0.0, self.jump_max);
        let over = self.jump_max > 0.0;
        if over {
            // (Room for the plates' shadows, but nothing past the ends.)
            p.clip(JUMP_X, y - 4.0, room, 38.0);
        }
        let mut x = JUMP_X - scroll;
        for (k, (g, cw)) in games.iter().zip(widths).enumerate() {
            if x + cw > JUMP_X && x < JUMP_X + room {
                self.choice(p, f, kit, x, y, cw, 30.0, g, None, is_cur(g), JUMP + k as u32, Some(game_colour(k)));
            }
            x += cw + 8.0;
        }
        if over {
            p.unclip();
            kit.hit(0.0, y, JUMP_X, 30.0, JUMP_EDGE);
            kit.hit(JUMP_X + room, y, w - JUMP_X - room, 30.0, JUMP_EDGE);
            let (bar, len) = jump_bar(room, self.jump_max, scroll);
            p.rrect(JUMP_X, y + 33.0, room, 3.0, 1.5, st.wash(0.08));
            let ink = if self.jump_drag.is_some() { 0.6 } else { 0.35 };
            p.rrect(JUMP_X + bar, y + 33.0, len, 3.0, 1.5, st.ink(ink));
        }
        self.choice(p, f, kit, latest, y, 104.0, 30.0, "Latest", Some(0xE893), false, LATEST, None);
    }

    fn draw_gallery(&mut self, p: &Painter, f: &Fonts, w: f32, h: f32, kit: &mut Kit) {
        let st = super::style();
        let cards = self.cards();
        self.draw_header(p, f, w, kit);
        if !self.timeline_tab {
            if self.picks.any() {
                self.draw_pick_row(p, f, w, kit);
            } else {
                self.draw_row(p, f, w, kit);
            }
        }

        let y0 = TOP + CHIPS;
        // The body: one layer over the window, the cards on it.
        let (sx, sy, sw, sh) = sheet(w, h);
        st.sheet(p, sx, sy, sw, sh);
        if self.loading && !self.timeline_tab {
            super::empty_state(p, f, sx, sy, sw, sh, 0xE714, "Getting your clips\u{2026}", "", true);
            self.max_scroll = 0.0;
            self.rail = rail::Rail::default();
            return;
        }
        if cards.is_empty() || self.timeline_tab {
            let no_clips = self.view != View::Shots && self.clips.is_empty();
            let (icon, title, msg) = if !self.clipping && (self.timeline_tab || no_clips) {
                (
                    0xE714,
                    "Clipping is off".to_string(),
                    "Nothing records while it's off. Turn on Clipping in Clips' settings (the gear); your clips stay here either way."
                        .to_string(),
                )
            } else if self.timeline_tab {
                if self.timeline.0 {
                    (
                        0xE81C,
                        "Nothing on the timeline yet".to_string(),
                        "It fills while you play, and keeps the last part (Timeline length, in Clips' settings)."
                            .to_string(),
                    )
                } else {
                    (
                        0xE81C,
                        "The timeline is off".to_string(),
                        "Turn on Keep a timeline on disk in Clips' settings (the gear), and the last hour you play is kept here.".to_string(),
                    )
                }
            } else if self.favs_only {
                (0xE734, "No favourites of this game".to_string(), "Star a clip (or press F watching it) to keep it here.".to_string())
            } else {
                let shots = format!(
                    "In a game, {} saves a screenshot. Watching a clip, Share saves the frame showing.",
                    self.shot_key
                );
                let clips = format!(
                    "In a game, {} saves the last moments and {} starts a recording.",
                    self.keys.0, self.keys.1
                );
                match self.view {
                    View::Shots => (0xE722, "No screenshots yet".to_string(), shots),
                    View::Clips => (0xE714, "No clips yet".to_string(), clips),
                    View::Both => (
                        0xE714,
                        "No clips or screenshots yet".to_string(),
                        format!("{} {} saves a screenshot.", clips, self.shot_key),
                    ),
                }
            };
            let e = self.anim.scene.value;
            p.faded(e, sx, sy, sw, sh, || {
                p.translate(0.0, (1.0 - e) * 12.0);
                super::empty_state(p, f, sx, sy, sw, sh, icon, &title, &msg, false);
                p.translate(0.0, 0.0);
            });
            self.max_scroll = 0.0;
            self.scroll = 0.0;
            self.rail = rail::Rail::default();
            self.picks.clear();
            self.reveal = None;
            return;
        }
        // The cards, as many across as fit, under their headings if they're
        // grouped: where each goes.
        let groups = self.groups(cards);
        // The card to scroll to may be in a group folded away: it opens.
        if let Some(path) = &self.reveal {
            for g in &groups {
                if self.folded.contains(&g.title) && g.items.iter().any(|&i| self.path_of(i) == path) {
                    self.folded.remove(&g.title);
                }
            }
        }
        let card_min = self.size.card_min();
        let lay = |inner: f32| {
            let cols = (((inner + GAP) / (card_min + GAP)).floor() as usize).max(1);
            let cw = (inner - GAP * (cols - 1) as f32) / cols as f32;
            let ch = cw * 9.0 / 16.0 + 60.0;
            let mut spots: Vec<(Item, usize, f32)> = Vec::new();
            let mut heads: Vec<(usize, f32)> = Vec::new();
            let mut total = 0.0;
            for (k, g) in groups.iter().enumerate() {
                if !g.title.is_empty() {
                    heads.push((k, total));
                    total += pick::HEAD;
                    if self.folded.contains(&g.title) {
                        continue;
                    }
                }
                spots.extend(
                    g.items.iter().enumerate().map(|(n, &i)| (i, n % cols, total + (n / cols) as f32 * (ch + GAP))),
                );
                total += g.items.len().div_ceil(cols) as f32 * (ch + GAP);
            }
            (cw, ch, spots, heads, total)
        };
        // More than fits: the bar at the right takes its room (see `rail`).
        let room = sy + sh - y0 - 8.0;
        let mut right = w;
        let mut laid = lay(right - 48.0);
        if laid.4 > room {
            right -= Clips::rail_w(w);
            laid = lay(right - 48.0);
        }
        let (cw, ch, spots, heads, total) = laid;
        self.max_scroll = if right < w { (total - room).max(1.0) } else { 0.0 };
        if self.anim.scroll.target > self.max_scroll {
            aim(&mut self.anim.scroll, self.max_scroll, self.anim.motion);
        }
        if let Some(path) = self.reveal.take() {
            if let Some(&(_, _, at)) = spots.iter().find(|s| self.path_of(s.0) == &path) {
                let to = scroll_to_show(at + 4.0, ch, self.anim.scroll.target, sy + sh - y0, self.max_scroll);
                self.anim.scroll.snap(to);
                self.anim.quick = true;
            }
        }
        // On whole pixels, so the cards' text (drawn on whole pixels) and
        // their plates move together, and a card scrolled is the same picture.
        let k = crate::appwin::scale(self.hwnd).max(0.5);
        self.scroll = (self.anim.scroll.value.clamp(0.0, self.max_scroll) * k).round() / k;
        let mid = self.scroll + (sy + sh - y0) / 2.0;
        self.middle = spots.iter().find(|s| s.2 + ch >= mid).map(|s| self.path_of(s.0).clone());
        p.clip(sx, sy + 1.0, sw, sh - 2.0);
        let gen = p.generation();
        // The thumbnails wanted now: these cards', and those a scroll away.
        let tops = spots.iter().map(|s| s.2);
        let (read, keep) = thumbs::nearby(tops, ch, (self.scroll, self.scroll + sy + sh - y0));
        let read: Vec<(PathBuf, bool)> =
            read.into_iter().map(|n| (self.path_of(spots[n].0).clone(), matches!(spots[n].0, Item::Shot(_)))).collect();
        let keep: Vec<PathBuf> = keep.into_iter().map(|n| self.path_of(spots[n].0).clone()).collect();
        self.thumbs.near(&read, &keep, self.eye);
        let now = Instant::now();
        // Cards seen for the first time come in one after another.
        let mut fresh = 0u32;
        let quick = std::mem::take(&mut self.anim.quick);
        for &(k, at) in &heads {
            let hy = y0 + 4.0 + at - self.scroll;
            if hy + pick::HEAD >= y0 && hy <= h {
                self.draw_heading(p, f, kit, k, &groups[k], hy, right, (y0, sy + sh));
            }
        }
        for (n, &(item, col, at)) in spots.iter().enumerate() {
            let cx = 24.0 + col as f32 * (cw + GAP);
            let cy = y0 + 4.0 + at - self.scroll;
            if cy + ch < y0 || cy > h {
                continue;
            }
            let card = self.card(n, item);
            let tick = select::TICK + n as u32;
            let (on_card, down) = kit.lit(card.id);
            // (The tick is a button of its own: the card stays lit under it.)
            let hot = on_card || kit.lit(tick).0;
            let picked = self.picks.has(self.path_of(item));
            let picking = self.picks.any();
            let hv = self.anim.glow(card.id, hot as u32 as f32).min(1.0);
            let pv = self.anim.glow(PRESSED | card.id, down as u32 as f32).min(1.0);
            let born = *self.anim.born.entry(card.thumb.clone()).or_insert_with(|| {
                if quick {
                    return now.checked_sub(Duration::from_secs_f32(ENTER * BACK_FROM)).unwrap_or(now);
                }
                let at = now + Duration::from_secs_f32(STAGGER * fresh.min(12) as f32);
                fresh += 1;
                at
            });
            let came = self.anim.entered(born, now);
            let thumbs::Shown { bmp, secs: length, read } = self.thumbs.shown(p, &card.thumb);
            // The picture fades in the first time it's there.
            let shown = if bmp.is_some() {
                let at = *self.anim.thumbs.entry(card.thumb.clone()).or_insert(now);
                if self.anim.motion {
                    ease_out(now.saturating_duration_since(at).as_secs_f32() / FADE_IN)
                } else {
                    1.0
                }
            } else {
                0.0
            };
            let r = st.r(ch, 10.0);
            let secs = card.secs.or(length);
            let paint = |p: &Painter| {
                // It lifts a little under the pointer and presses in when clicked.
                p.scaled(1.0 + 0.012 * hv - 0.016 * pv, cx + cw / 2.0, cy + ch / 2.0, || {
                    st.surface(p, cx, cy, cw, ch, r, Depth::Raised);
                    if hv > 0.01 {
                        p.stroke_rrect(
                            cx + 0.5,
                            cy + 0.5,
                            cw - 1.0,
                            ch - 1.0,
                            r,
                            st.accent.alpha((0.9 - 0.3 * pv) * hv),
                            1.5,
                        );
                    }
                    if picked {
                        p.rrect(cx, cy, cw, ch, r, st.accent.alpha(0.16));
                        p.stroke_rrect(cx + 1.0, cy + 1.0, cw - 2.0, ch - 2.0, r, st.accent, 2.0);
                    }
                    // The thumbnail (the picture fills its 16:9; it comes fitted in a square).
                    let (tx, ty, tw) = (cx + 6.0, cy + 6.0, cw - 12.0);
                    let tth = tw * 9.0 / 16.0;
                    p.rrect(tx, ty, tw, tth, (r - 4.0).max(0.0), Color(0.0, 0.0, 0.0, 0.55));
                    match &bmp {
                        Some(b) => {
                            p.clip(tx, ty, tw, tth);
                            // The picture swells a little under the pointer.
                            let big = tw * (1.0 + 0.05 * hv);
                            p.image(b, tx + tw / 2.0 - big / 2.0, ty + tth / 2.0 - big / 2.0, big, big, shown);
                            p.unclip();
                        }
                        None => {
                            let icon = if card.shot { 0xE722 } else { 0xE714 };
                            glyph(p, f, icon, tx + tw / 2.0 - 14.0, ty + tth / 2.0 - 14.0, 28.0, Color::white(0.4))
                        }
                    }
                    // Its length, a recording's dot and its bookmarks, on the picture.
                    let badge = |x: f32, text: &str, dot: Option<Color>| {
                        let bw = p.measure(text, &f.small) + if dot.is_some() { 26.0 } else { 14.0 };
                        p.rrect(x - bw, ty + tth - 28.0, bw, 22.0, 6.0, Color(0.0, 0.0, 0.0, 0.62));
                        if let Some(c) = dot {
                            p.circle(x - bw + 11.0, ty + tth - 17.0, 4.0, c);
                        }
                        p.text(
                            text,
                            &f.small,
                            x - bw,
                            ty + tth - 28.0,
                            bw - 7.0,
                            22.0,
                            Align::Right,
                            Color::white(0.95),
                        );
                        bw
                    };
                    let mut bx = tx + tw - 6.0;
                    if let Some(s) = secs {
                        bx -= badge(bx, &hms(s), None) + 6.0;
                    }
                    if card.recording {
                        bx -= badge(bx, "Recording", Some(Color(1.0, 0.27, 0.23, 1.0))) + 6.0;
                    }
                    if card.marks > 0 {
                        badge(bx, &card.marks.to_string(), Some(Color(1.0, 0.76, 0.2, 1.0)));
                    }
                    // A screenshot's camera, where a clip has its length.
                    if card.shot {
                        p.rrect(tx + tw - 36.0, ty + tth - 28.0, 30.0, 22.0, 6.0, Color(0.0, 0.0, 0.0, 0.62));
                        glyph(p, f, 0xE722, tx + tw - 28.0, ty + tth - 24.0, 14.0, Color::white(0.95));
                    }
                    // A favourite's star, at the top left of the picture.
                    if card.fav {
                        p.circle(tx + 18.0, ty + 18.0, 13.0, Color(0.0, 0.0, 0.0, 0.62));
                        glyph(p, f, 0xE735, tx + 10.0, ty + 10.0, 16.0, Color(1.0, 0.76, 0.2, 1.0));
                    }
                    Clips::draw_tick(p, f, tx + tw, ty, picked, if picked || picking { 1.0 } else { hv });
                    // Its name, then the game, when and how big.
                    p.text(&card.title, &f.body, cx + 12.0, ty + tth + 6.0, cw - 24.0, 22.0, Align::Left, st.ink(0.92));
                    p.text(
                        &card.line,
                        &f.small,
                        cx + 12.0,
                        ty + tth + 28.0,
                        cw - 24.0,
                        18.0,
                        Align::Left,
                        st.ink(0.58),
                    );
                });
            };
            if came >= 0.999 {
                // A card at rest is painted once and drawn from a picture of
                // it while the page scrolls: every plate, line and label
                // costs a frame its time, a picture is one copy.
                use std::hash::{Hash, Hasher};
                let mut key = std::collections::hash_map::DefaultHasher::new();
                (card.id, &card.thumb, &card.title, &card.line, secs.map(f64::to_bits), card.recording, card.marks, card.fav, picked, picking)
                    .hash(&mut key);
                (hv.to_bits(), pv.to_bits(), shown.to_bits(), bmp.is_some(), read, gen, cw.to_bits(), ch.to_bits())
                    .hash(&mut key);
                (st.dark, st.glass, st.layers, st.radius.to_bits(), st.accent.0.to_bits(), st.accent.1.to_bits())
                    .hash(&mut key);
                (st.accent.2.to_bits(), st.raised.3.to_bits(), st.text.0.to_bits()).hash(&mut key);
                p.cached(key.finish(), cx - 8.0, cy - 8.0, cw + 16.0, ch + 24.0, 1.0, |p, _, _, _| paint(p));
            } else {
                p.faded(came, cx - 8.0, cy - 8.0, cw + 16.0, ch + 24.0, || {
                    p.translate(0.0, (1.0 - came) * 18.0);
                    paint(p);
                    p.translate(0.0, 0.0);
                });
            }
            if cy >= y0 - ch {
                // Only the part that's in view takes clicks.
                let top = cy.max(y0);
                kit.hit(cx, top, cw, ((cy + ch).min(sy + sh) - top).max(0.0), card.id);
            }
            // The tick's own corner, over the card's, while it's in view.
            let (a, b) = ((cy + 8.0).max(y0), (cy + 40.0).min(sy + sh));
            if b > a {
                kit.hit(cx + cw - 40.0, a, 32.0, b - a, tick);
            }
        }
        p.unclip();
        self.draw_rail(p, f, w, h, &groups, &heads, &spots);
        self.drawn = spots.iter().map(|s| self.path_of(s.0).clone()).collect();
        self.keep_picked();
    }

    fn draw_editor(&mut self, p: &Painter, f: &Fonts, w: f32, h: f32, kit: &mut Kit) {
        // The header fades in and settles; the panel rises from below.
        let e = self.anim.scene.value.clamp(0.0, 1.0);
        let he = if self.anim.still_head { 1.0 } else { e };
        p.faded(he, 0.0, 0.0, w, TOP, || {
            p.translate(0.0, (he - 1.0) * 10.0);
            self.draw_head(p, f, w, kit);
            p.translate(0.0, 0.0);
        });
        let ph = self.panel_h();
        stage(p, w, h, TOP, ph, self.share_w());
        self.draw_coming(p, w, h);
        // The others, either side of the picture (see `side_room`).
        if self.steps() && self.side_room() > 0.0 && h - ph - TOP > 80.0 {
            let (y, r) = (Clips::arrows_y(h), w - STAGE_IN - self.share_w());
            kit.round(p, f, STAGE_IN + 28.0, y, 18.0, 0xE76B, Look::Plain, step::PREV);
            kit.round(p, f, r - 28.0, y, 18.0, 0xE76C, Look::Plain, step::NEXT);
        }
        p.faded(e, 0.0, h - ph, w, ph, || {
            p.translate(0.0, (1.0 - e) * 48.0);
            self.draw_panel(p, f, w, h, kit);
            p.translate(0.0, 0.0);
        });
        self.draw_share(p, f, w, h, TOP, kit);
        self.draw_mixer(p, f, w, h, TOP, kit);
    }

    fn draw_head(&mut self, p: &Painter, f: &Fonts, w: f32, kit: &mut Kit) {
        let st = super::style();
        let Some(clip) = self.open.clone() else { return };
        // The header: back, the name (or the box it's typed in), and what can be done to it.
        // (A recording has nothing to go back to, and no star.)
        if !self.solo {
            kit.round(p, f, 32.0, 32.0, 16.0, 0xE72B, Look::Plain, BACK);
        }
        // Right of the name: the star (a favourite), then Share, by Rename.
        let share_right = w - 24.0 - 3.0 * 128.0 - 16.0 - 8.0;
        self.draw_share_button(p, f, share_right, kit);
        let star_x = share_right - 112.0 - 8.0 - 16.0;
        if !self.solo {
            let (star, look) = if clip.side.favorite { (0xE735, Look::Chosen) } else { (0xE734, Look::Plain) };
            kit.round(p, f, star_x, 32.0, 16.0, star, look, FAVORITE);
        }
        let right = if self.solo { share_right - 112.0 - 8.0 } else { star_x - 16.0 - 8.0 };
        let nx = if self.solo { 24.0 } else { 60.0 };
        match &self.renaming {
            Some(name) => {
                let bw = (right - nx - 12.0).max(120.0);
                p.rrect(nx, 16.0, bw, 32.0, 6.0, st.wash(0.06));
                p.stroke_rrect(nx + 0.5, 16.5, bw - 1.0, 31.0, 6.0, st.accent, 1.5);
                let tw = p.measure(name, &f.body);
                p.text(name, &f.body, nx + 10.0, 16.0, bw - 20.0, 32.0, Align::Left, st.ink(0.95));
                p.rrect(nx + 11.0 + tw.min(bw - 22.0), 22.0, 1.5, 20.0, 0.5, st.ink(0.9));
            }
            None => {
                p.text(&clip.name(), &f.title, nx, 8.0, right - nx - 12.0, 30.0, Align::Left, st.ink(0.95));
                let mut sub = clip.game.clone();
                if self.solo {
                    sub = format!("{} \u{00B7} {}", when(clip.modified), crate::appwin::size_text(clip.bytes));
                } else if self.editing {
                    sub = format!("{sub} \u{00B7} Editing");
                }
                if clip.is_recording() {
                    sub = format!("{sub} \u{00B7} Recording");
                }
                let tracks = self.apps().len();
                if tracks > 1 && self.tl.is_none() {
                    sub = format!("{sub} \u{00B7} {tracks} sound tracks");
                }
                // What was just deleted, with Undo, takes its place for a while.
                let gone = self.said().filter(|_| self.undo_said).map(str::to_string);
                let (undo, ink) = if gone.is_some() { (60.0, 0.95) } else { (0.0, 0.6) };
                let sub = gone.unwrap_or(sub);
                let end = p.measure(&sub, &f.small).min((right - nx - 90.0 - undo).max(0.0));
                let room = if undo > 0.0 { end + 2.0 } else { right - nx - 12.0 };
                p.text(&sub, &f.small, nx, 38.0, room, 18.0, Align::Left, st.ink(ink));
                let mut cx = nx + end + 10.0;
                if undo > 0.0 {
                    cx += zoom::chip(p, f, cx, 36.0, "Undo", None, shots::UNDO, kit) + 6.0;
                }
                self.draw_zoom(p, f, cx, 36.0, kit);
            }
        }
        let label = if self.renaming.is_some() { "Save name" } else { "Rename" };
        kit.button(p, f, w - 24.0 - 3.0 * 128.0 - 16.0, 16.0, 128.0, 32.0, label, Some(0xE8AC), Look::Key, RENAME);
        kit.button(
            p,
            f,
            w - 24.0 - 2.0 * 128.0 - 8.0,
            16.0,
            128.0,
            32.0,
            "Show in folder",
            Some(0xE838),
            Look::Key,
            SHOW,
        );
        kit.button(p, f, w - 24.0 - 128.0, 16.0, 128.0, 32.0, "Delete", Some(0xE74D), Look::Danger, DELETE);
    }

    fn draw_panel(&mut self, p: &Painter, f: &Fonts, w: f32, h: f32, kit: &mut Kit) {
        let st = super::style();
        // The panel under the picture (taller while editing).
        let ph = self.panel_h();
        let y0 = h - ph;
        st.surface(p, 8.0, y0 + 4.0, w - 16.0, ph - 12.0, st.r(PANEL, 12.0), Depth::Overlay);
        // How far into editing (0: watching).
        let e = self.anim.edit.value.clamp(0.0, 1.0);
        let (tx, ty, tw, th) = self.timeline(w, h);
        self.follow_head();
        let (va, vspan) = self.view();
        let x_of = |t: f64| tx + tw * ((t - va) / vspan).clamp(0.0, 1.0) as f32;
        let seen = |t: f64| t >= va - 0.01 && t <= va + vspan + 0.01;
        p.text(&hms(self.pos), &f.small, 16.0, ty, 64.0, th, Align::Right, st.ink(0.75));
        p.text(&hms(self.len), &f.small, tx + tw + 8.0, ty, 64.0, th, Align::Left, st.ink(0.75));
        // The track, the part picked, its handles, the bookmarks and where it's playing.
        // The handles and the playhead glide to where they go, except where they're being dragged.
        let fresh = std::mem::take(&mut self.anim.track_fresh);
        let (to_a, to_b, to_head) = (x_of(self.sel.0), x_of(self.sel_end()), x_of(self.pos));
        let (drag, motion) = (self.drag, self.anim.motion);
        let an = &mut self.anim;
        let follow = |s: &mut Spring, to: f32, held: bool| {
            if fresh || held || !motion {
                s.snap(to);
            } else {
                s.set(to);
            }
        };
        follow(&mut an.a, to_a, drag == Some(Drag::Start));
        follow(&mut an.b, to_b, drag == Some(Drag::End));
        // Playing, the playhead keeps step with the picture; it only glides
        // for a moment after a jump.
        if an.head_jump.is_some_and(|t| t.elapsed().as_secs_f32() >= HEAD_GLIDE) {
            an.head_jump = None;
        }
        let live = self.playing && an.head_jump.is_none();
        follow(&mut an.head, to_head, drag.is_some() || live);
        let (a, b, hx) = (an.a.value, an.b.value, an.head.value);
        p.rrect(tx, ty, tw, th, 6.0, st.wash(0.10));
        // Clicked last: the left and right keys move along it, not to the next clip.
        if self.on_line && self.steps() {
            p.stroke_rrect(tx - 2.0, ty - 2.0, tw + 4.0, th + 4.0, 8.0, st.accent.alpha(0.75), 1.5);
        }
        // The Timeline tab: which game was on, each in its colour, named where there's room.
        if let Some(segs) = &self.tl {
            p.clip(tx, ty, tw, th);
            for g in segs {
                let k = self.tl_games.iter().position(|n| n == &g.game).unwrap_or(0);
                let (x0, x1) = (x_of(g.at), x_of(g.end));
                let gap = if g.at > 0.0 { 1.5 } else { 0.0 };
                let c = game_colour(k);
                p.rrect(x0 + gap, ty, (x1 - x0 - gap).max(0.0), th, 6.0, c.alpha(0.22));
                p.rrect(x0 + gap, ty + th - 3.0, (x1 - x0 - gap).max(0.0), 3.0, 1.5, c.alpha(0.85));
                let nw = p.measure(&g.game, &f.small);
                // (An icon over the name would make both hard to read; the row above names it too.)
                if x1 - x0 > nw + 16.0 && !self.highlight_over(w, h, x0 + 8.0, x0 + 8.0 + nw) {
                    p.text(&g.game, &f.small, x0 + 8.0, ty, x1 - x0 - 12.0, th - 2.0, Align::Left, st.ink(0.8));
                }
            }
            p.unclip();
        }
        // Watching, the track fills up to where it's playing; editing, the
        // part picked and its handles come in over it.
        if e < 0.995 {
            p.rrect(tx, ty, (hx - tx).max(0.0), th, 6.0, st.wash(0.08 * (1.0 - e)));
        }
        if e > 0.005 {
            let hover = self.hover_h;
            let g_start =
                self.anim.glow(GL_START, (drag == Some(Drag::Start) || hover == Some(Drag::Start)) as u32 as f32);
            let g_end = self.anim.glow(GL_END, (drag == Some(Drag::End) || hover == Some(Drag::End)) as u32 as f32);
            p.faded(e, tx - 16.0, ty - 12.0, tw + 32.0, th + 24.0, || {
                p.rrect(a, ty, (b - a).max(0.0), th, 6.0, st.accent.alpha(0.32));
                for (x, which, g) in [(a, Drag::Start, g_start.min(1.0)), (b, Drag::End, g_end.min(1.0))] {
                    // A handle thickens under the pointer and while it's held;
                    // it grows out of the track as editing comes in.
                    let hw = 8.0 + 3.0 * g;
                    let grow = 0.6 + 0.4 * e;
                    let hh = (th + 8.0 + 3.0 * g) * grow;
                    p.rrect(x - hw / 2.0, ty + th / 2.0 - hh / 2.0, hw, hh, 3.0 + g, st.accent);
                    p.rrect(
                        x - 1.0,
                        ty + th / 2.0 - 6.0,
                        2.0,
                        12.0,
                        1.0,
                        if drag == Some(which) { Color::white(1.0) } else { st.on_accent },
                    );
                }
            });
        }
        let amber = Color(1.0, 0.76, 0.2, 1.0);
        let marks = self.marks();
        let now = Instant::now();
        let keys: HashSet<i64> = marks.iter().map(|m| (m * 10.0).round() as i64).collect();
        self.anim.marks_seen.retain(|k| keys.contains(k));
        for m in marks.into_iter().filter(|m| seen(*m)) {
            let x = x_of(m);
            // A new bookmark pops up.
            let key = (m * 10.0).round() as i64;
            if self.anim.marks_seen.insert(key) && !fresh && self.anim.motion {
                self.anim.marks_pop.insert(key, now);
            }
            let pop = self
                .anim
                .marks_pop
                .get(&key)
                .map_or(1.0, |t| ease_back(now.saturating_duration_since(*t).as_secs_f32() / POP));
            p.scaled(pop.max(0.0), x, ty - 2.0, || {
                p.polygon(&[(x, ty - 2.0), (x - 5.0, ty - 9.0), (x + 5.0, ty - 9.0)], amber);
                p.rrect(x - 0.75, ty, 1.5, th, 0.5, amber.alpha(0.8));
            });
        }
        self.draw_highlights(p, w, h);
        let g = self
            .anim
            .glow(GL_HEAD, (drag == Some(Drag::Head) || self.hover_h == Some(Drag::Head)) as u32 as f32)
            .min(1.0);
        p.rrect(hx - 1.0, ty - 6.0, 2.0, th + 12.0, 1.0, st.ink(0.95));
        p.circle(hx, ty - 6.0, 4.0 + 1.5 * g, st.ink(0.95));
        // Zoomed in: a thin strip under it says which part is shown (drag it to move along).
        if self.zoom.is_some() {
            let len = self.len.max(0.001);
            let (sx, sw) = (tx + tw * (va / len) as f32, (tw * (vspan / len) as f32).max(12.0));
            p.rrect(tx, ty + th + 4.0, tw, 4.0, 2.0, st.wash(0.12));
            p.rrect(sx.min(tx + tw - sw), ty + th + 4.0, sw, 4.0, 2.0, st.ink(0.55));
            p.text(&hms(va), &f.small, tx - 72.0, ty + th - 2.0, 64.0, 14.0, Align::Right, st.ink(0.45));
            p.text(&hms(va + vspan), &f.small, tx + tw + 8.0, ty + th - 2.0, 64.0, 14.0, Align::Left, st.ink(0.45));
        }

        // The controls, in groups. Playback, speed and bookmarks are the same
        // watching and editing, so they're drawn once and stay put; what's to
        // their right (Edit, or how long the part picked is) and editing's second
        // row (the part, the sound tracks, saving) cross-fade and lift in.
        // The side that's on its way out is only a picture: it takes no clicks.
        let y1 = y0 + ROW;
        let after = self.draw_controls(p, f, y1, kit);
        let editing = self.editing;
        if e < 0.995 {
            kit.quiet(editing);
            p.faded(1.0 - e, after, y1 - 8.0, w - after, WELL + 16.0, || {
                self.draw_watch_end(p, f, w, after, y1, kit);
            });
        }
        if e > 0.005 {
            kit.quiet(!editing);
            let lift = (1.0 - e) * 10.0;
            p.faded(e, after, y1 - 8.0, w - after, WELL + 16.0, || {
                self.draw_edit_end(p, f, w, after, y1, kit);
            });
            p.faded(e, 0.0, y0 + ROW2 - 8.0, w, ph - ROW2, || {
                self.draw_edit_row(p, f, w, y0 + ROW2 + lift * 1.6, kit);
            });
        }
        kit.quiet(false);
        self.draw_highlight_words(p, f, w, h);
    }

    /// A group of controls: a faint inset plate, so what belongs together
    /// reads as one thing.
    fn well(&self, p: &Painter, x: f32, y: f32, w: f32) {
        let st = super::style();
        let r = st.r(WELL, 10.0).max(if st.radius > 0.0 { 4.0 } else { 0.0 });
        p.rrect(x, y, w, WELL, r, st.wash(0.045));
        let line = p.px(1.0);
        p.stroke_rrect(x + line / 2.0, y + line / 2.0, w - line, WELL - line, r, st.line(), line);
    }

    /// Where the volume slider is: its track's left end, centre and length.
    fn volume_track(&self, h: f32) -> (f32, f32, f32) {
        (VOL_X, h - self.panel_h() + ROW + WELL / 2.0, VOL_W)
    }

    /// The groups that are the same watching and editing, from the left:
    /// playback (play, speaker, volume), speed, and bookmarks. Returns where
    /// the next group can start.
    fn draw_controls(&mut self, p: &Painter, f: &Fonts, y: f32, kit: &mut Kit) -> f32 {
        let st = super::style();
        let cy = y + WELL / 2.0;
        // Playback: skip back, play, skip forward, then the speaker (mute)
        // and a plain volume slider.
        let play_w = VOL_X - SIDE + VOL_W + 12.0;
        self.well(p, SIDE, y, play_w);
        let mut bx = SIDE + 4.0;
        // A turning arrow and the seconds (not the previous/next video's arrows).
        kit.button(p, f, bx, cy - 16.0, SKIP_W, 32.0, "5", Some(0xE7A7), Look::Plain, SKIP_BACK);
        bx += SKIP_W + 2.0;
        let icon = if self.playing || self.coming.is_some() { 0xE769 } else { 0xE768 };
        kit.round(p, f, bx + 18.0, cy, 18.0, icon, Look::Accent, PLAY);
        bx += 36.0 + 2.0;
        kit.button(p, f, bx, cy - 16.0, SKIP_W, 32.0, "5", Some(0xE7A6), Look::Plain, SKIP_FWD);
        bx += SKIP_W + 8.0;
        let speaker = if self.muted || self.volume <= 0.0 { 0xE74F } else { 0xE767 };
        kit.button(p, f, bx, cy - 16.0, 32.0, 32.0, "", Some(speaker), Look::Plain, VOLUME);
        let level = if self.muted { 0.0 } else { self.volume };
        let g = self.anim.glow(GL_VOL, (self.vol_drag || self.hover_vol) as u32 as f32).min(1.0);
        let (vx, vy) = (VOL_X, cy);
        p.rrect(vx, vy - 2.0, VOL_W, 4.0, 2.0, st.wash(0.16));
        p.rrect(vx, vy - 2.0, VOL_W * level, 4.0, 2.0, st.accent);
        p.circle(vx + VOL_W * level, vy, 6.0 + 1.5 * g, st.ink(0.95));
        let mut x = SIDE + play_w + WELL_GAP;
        // Speed: the speeds side by side; the one playing is marked.
        let sw = 46.0;
        let speed_w = 8.0 + sw * SPEEDS.len() as f32;
        self.well(p, x, y, speed_w);
        for (n, s) in SPEEDS.iter().enumerate() {
            let on = (s - self.speed).abs() < 0.001;
            let look = if on { Look::Chosen } else { Look::Plain };
            kit.button(
                p,
                f,
                x + 4.0 + sw * n as f32,
                cy - 16.0,
                sw,
                32.0,
                &speed_label(*s),
                None,
                look,
                SPEED + n as u32,
            );
        }
        x += speed_w + WELL_GAP;
        if self.solo {
            return x;
        }
        // Bookmarks: back, add (just the flag), forward; and, where there are
        // any, whether highlights are shown.
        let lit = !self.highlights().is_empty();
        let marks_w = 4.0 + 3.0 * 32.0 + 2.0 * 2.0 + 4.0 + if lit { 34.0 } else { 0.0 };
        self.well(p, x, y, marks_w);
        kit.button(p, f, x + 4.0, cy - 16.0, 32.0, 32.0, "", Some(0xE76B), Look::Plain, PREV_MARK);
        kit.button(p, f, x + 38.0, cy - 16.0, 32.0, 32.0, "", Some(0xE7C1), Look::Plain, MARK);
        kit.button(p, f, x + 72.0, cy - 16.0, 32.0, 32.0, "", Some(0xE76C), Look::Plain, NEXT_MARK);
        if lit {
            self.draw_highlights_button(p, f, x + 106.0, cy - 16.0, kit);
        }
        x + marks_w + WELL_GAP
    }

    /// Watching: a line on what Edit is for, and Edit.
    /// Watching: Sound (the mixer) and Edit (on the timeline, Clip: it's
    /// where a part is saved as a clip); what just happened beside them.
    fn draw_watch_end(&mut self, p: &Painter, f: &Fonts, w: f32, x: f32, y: f32, kit: &mut Kit) {
        let edit_x = w - SIDE - 120.0;
        let (label, icon) = if self.tl.is_some() { ("Clip", 0xE8C6) } else { ("Edit", 0xE70F) };
        kit.button(p, f, edit_x, y + (WELL - 36.0) / 2.0, 120.0, 36.0, label, Some(icon), Look::Accent, EDIT);
        let edit_x = self.draw_sound_button(p, f, x, edit_x, y, kit);
        let edit_x = self.draw_bar_share(p, f, x, edit_x, y, kit);
        let edit_x = self.draw_bar_shot(p, f, x, edit_x, y, kit);
        // (A save goes on with its button out of sight.)
        let saving = self.save_words(self.save_by).filter(|_| self.busy).unwrap_or_default();
        self.draw_status(p, f, x + 4.0, edit_x - 8.0, y + (WELL - 32.0) / 2.0, &saving, 0.7);
    }

    /// The timeline's Share, on the bar left of Sound (which starts at
    /// `right`): only its icon where what just happened needs the room
    /// (from `x`). A clip's is in its header. Returns where it starts.
    fn draw_bar_share(&mut self, p: &Painter, f: &Fonts, x: f32, right: f32, y: f32, kit: &mut Kit) -> f32 {
        if self.tl.is_none() {
            return right;
        }
        let (label, bw) = if right - x > 112.0 + 180.0 { ("Share", 104.0) } else { ("", 36.0) };
        let look = if self.share.open { Look::Chosen } else { Look::Soft };
        let left = right - 8.0 - bw;
        kit.button(p, f, left, y + (WELL - 36.0) / 2.0, bw, 36.0, label, Some(0xE72D), look, share::SHARE);
        left
    }

    /// Screenshot, left of the timeline's Share: what's showing, saved with
    /// the game's other screenshots (S does it too).
    fn draw_bar_shot(&mut self, p: &Painter, f: &Fonts, x: f32, right: f32, y: f32, kit: &mut Kit) -> f32 {
        if self.tl.is_none() {
            return right;
        }
        let (label, bw) = if right - x > 134.0 + 180.0 { ("Screenshot", 126.0) } else { ("", 36.0) };
        let left = right - 8.0 - bw;
        kit.button(p, f, left, y + (WELL - 36.0) / 2.0, bw, 36.0, label, Some(0xE722), Look::Soft, share::SAVE_FRAME);
        left
    }

    /// Share, in a clip's header (`right`: where it ends): lit while its panel's open.
    fn draw_share_button(&mut self, p: &Painter, f: &Fonts, right: f32, kit: &mut Kit) {
        let look = if self.share.open { Look::Chosen } else { Look::Key };
        kit.button(p, f, right - 112.0, 16.0, 112.0, 32.0, "Share", Some(0xE72D), look, share::SHARE);
    }

    /// Editing: what just happened (the part picked is shown in the row
    /// below, with Cancel and the buttons that save it), Share and Sound.
    fn draw_edit_end(&mut self, p: &Painter, f: &Fonts, w: f32, x: f32, y: f32, kit: &mut Kit) {
        // A recording has the one sound track (and its Share in the header).
        let right = if self.solo {
            w - SIDE
        } else {
            let sound_x = self.draw_sound_button(p, f, x, w - SIDE + 8.0, y, kit);
            let share_x = self.draw_bar_share(p, f, x, sound_x, y, kit);
            self.draw_bar_shot(p, f, x, share_x, y, kit)
        };
        let (s, e) = (self.sel.0, self.sel_end());
        let idle = format!("{} picked", hms(e - s));
        self.draw_status(p, f, x + 4.0, right - 8.0, y + (WELL - 32.0) / 2.0, &idle, 0.55);
    }

    /// What just happened, or else `idle`, in the panel's row from `x` to
    /// `right`; what just happened slides in.
    #[allow(clippy::too_many_arguments)]
    fn draw_status(&self, p: &Painter, f: &Fonts, x: f32, right: f32, y: f32, idle: &str, ink: f32) {
        if right - x <= 80.0 {
            return;
        }
        let st = super::style();
        // (A delete's said in the header, with Undo.)
        let (text, ink) = match self.said().filter(|_| !self.undo_said || self.tl.is_some()) {
            Some(s) => (s, 0.7),
            None => (idle, ink),
        };
        let e = if self.status.is_some() { self.anim.say.value.clamp(0.0, 1.0) } else { 1.0 };
        p.faded(e, x, y, right - x, 32.0, || {
            p.text(text, &f.small, x + (1.0 - e) * 10.0, y, right - x - 12.0, 32.0, Align::Left, st.ink(ink));
        });
    }

    /// In the gallery, what just happened rises from the bottom, and sinks
    /// away again. (A screenshot open big says it in its header, clear of
    /// the picture: see `draw_shot`.)
    fn draw_toast(&mut self, p: &Painter, f: &Fonts, w: f32, h: f32, kit: &mut Kit) {
        let live = self.said().filter(|_| self.shot.is_none()).map(str::to_string);
        if let Some(s) = &live {
            self.anim.toast_text.clone_from(s);
        }
        aim(&mut self.anim.toast, live.is_some() as u32 as f32, self.anim.motion);
        let e = self.anim.toast.value.clamp(0.0, 1.0);
        if e <= 0.01 || self.shot.is_some() {
            return;
        }
        let st = super::style();
        let s = &self.anim.toast_text;
        let undo = if self.undo_said { 72.0 + 8.0 } else { 0.0 };
        let text = p.measure(s, &f.body).min(w - 80.0 - undo);
        let tw = text + 32.0 + undo;
        let x = (w - tw) / 2.0;
        p.faded(e, x - 8.0, h - 72.0, tw + 16.0, 72.0, || {
            p.translate(0.0, (1.0 - e) * 16.0);
            // (Solid: over the cards' pictures, see-through can't be read.)
            p.rrect(x, h - 56.0, tw, 40.0, 10.0, st.popup);
            st.surface(p, x, h - 56.0, tw, 40.0, 10.0, Depth::Overlay);
            p.text(s, &f.body, x + 16.0, h - 56.0, text + 4.0, 40.0, Align::Left, st.ink(0.92));
            if undo > 0.0 {
                kit.button(p, f, x + tw - 78.0, h - 50.0, 72.0, 28.0, "Undo", None, Look::Key, shots::UNDO);
            }
            p.translate(0.0, 0.0);
        });
    }

    /// A button that saves: it says so while it's at it, with a line along
    /// its foot for how far, and that it's saved for a moment after.
    #[allow(clippy::too_many_arguments)]
    fn draw_save(
        &self,
        p: &Painter,
        f: &Fonts,
        x: f32,
        y: f32,
        w: f32,
        label: &str,
        icon: u32,
        look: Look,
        id: u32,
        kit: &mut Kit,
    ) {
        let words = self.save_words(id);
        let icon = match (&words, self.busy) {
            (None, _) => Some(icon),
            (_, true) => None,
            _ => Some(0xE73E),
        };
        let ink = if matches!(look, Look::Accent) { super::style().on_accent } else { super::style().accent };
        kit.button(p, f, x, y, w, 32.0, words.as_deref().unwrap_or(label), icon, look, id);
        if words.is_some() && self.busy {
            let done = f32::from_bits(self.cut_progress.load(Ordering::Acquire)).clamp(0.0, 1.0);
            p.rrect(x + 10.0, y + 27.0, w - 20.0, 2.0, 1.0, ink.alpha(0.25));
            p.rrect(x + 10.0, y + 27.0, (w - 20.0) * done, 2.0, 1.0, ink);
        }
    }

    /// Editing's second row, in two groups: the part picked (start, end,
    /// all, and how long it is), and Cancel with saving.
    fn draw_edit_row(&mut self, p: &Painter, f: &Fonts, w: f32, y: f32, kit: &mut Kit) {
        let st = super::style();
        let cy = y + WELL / 2.0;
        // Saving, at the right: Cancel (nothing saved), cut the clip down to the part, or keep it as a clip of its own.
        const CANCEL_W: f32 = 92.0;
        let cut_w = if self.tl.is_none() { 136.0 + 2.0 } else { 0.0 };
        let cancel_w = if self.solo { 0.0 } else { CANCEL_W + 2.0 };
        let save_w = 4.0 + cancel_w + cut_w + 164.0 + 4.0;
        let save_x = w - SIDE - save_w;
        self.well(p, save_x, y, save_w);
        let mut sx = save_x + 4.0;
        let (trim, save) =
            if self.solo { ("Trim this", "Save as new") } else { ("Cut this clip", "Save as new clip") };
        // (A recording is always being edited: its window is closed instead.)
        if !self.solo {
            // (With something saved there's nothing to cancel any more.)
            let leave = if self.kept { "Close" } else { "Cancel" };
            kit.button(p, f, sx, cy - 16.0, CANCEL_W, 32.0, leave, Some(0xE711), Look::Plain, CANCEL);
            sx += CANCEL_W + 2.0;
        }
        if self.tl.is_none() {
            self.draw_save(p, f, sx, cy - 16.0, 136.0, trim, 0xE8C6, Look::Plain, TRIM, kit);
            sx += 138.0;
        }
        self.draw_save(p, f, sx, cy - 16.0, 164.0, save, 0xE74E, Look::Accent, SAVE_NEW, kit);
        let right = save_x - WELL_GAP;
        // The part, at the left: where it starts and ends, and how long it is.
        let (s, e) = (self.sel.0, self.sel_end());
        let picked = format!("{} \u{2013} {}", hms(s), hms(e));
        let pw = p.measure(&picked, &f.small);
        let buttons = 84.0 + 2.0 + 76.0 + 2.0 + 60.0;
        let part_w = (4.0 + buttons + 12.0 + pw + 14.0).min(right - SIDE);
        if part_w < 4.0 + buttons + 4.0 {
            return;
        }
        self.well(p, SIDE, y, part_w);
        let mut x = SIDE + 4.0;
        for (label, icon, id, bw) in
            [("Start", 0xE892, SET_START, 84.0), ("End", 0xE893, SET_END, 76.0), ("All", 0xE740, WHOLE, 60.0)]
        {
            kit.button(p, f, x, cy - 16.0, bw, 32.0, label, Some(icon), Look::Plain, id);
            x += bw + 2.0;
        }
        let tx = x + 10.0;
        if SIDE + part_w - tx > 24.0 {
            p.rrect(x + 3.0, cy - 10.0, p.px(1.0), 20.0, 0.0, st.line());
            p.text(&picked, &f.small, tx, cy - 16.0, SIDE + part_w - tx - 8.0, 32.0, Align::Left, st.ink(0.7));
        }
    }
}

impl App for Clips {
    fn draw(&mut self, p: &Painter, f: &Fonts, w: f32, h: f32, kit: &mut Kit) {
        self.under = self.under.map(|_| true);
        self.whole = false;
        // The settings, over the gallery (which fades out as they come in).
        if let Some(t) = self.settings.as_ref().map(|s| s.shown_by()) {
            if t < 0.999 {
                p.faded(1.0 - t, 0.0, 0.0, w, h, || self.draw_gallery(p, f, w, h, kit));
            }
            if let Some(s) = &mut self.settings {
                s.draw(p, f, w, h, kit);
            }
            return;
        }
        if self.open.is_some() && self.tl.is_some() {
            self.draw_timeline_view(p, f, w, h, kit);
        } else if self.open.is_some() {
            self.draw_editor(p, f, w, h, kit);
        } else {
            if self.shot.is_some() {
                self.draw_shot(p, f, w, h, kit);
            } else {
                self.draw_gallery(p, f, w, h, kit);
                if !self.timeline_tab {
                    self.draw_menu(p, f, w, h, kit);
                }
            }
            self.draw_toast(p, f, w, h, kit);
        }
    }

    fn press(&mut self, id: u32, ctx: &Ctx) {
        if self.settings.as_mut().is_some_and(|s| s.press(id)) {
            self.settings_gone();
            ctx.redraw();
            return;
        }
        // A screenshot open big, and the Share panel, answer their own.
        if self.shot.is_some() && self.shot_press(id) {
            ctx.redraw();
            return;
        }
        if mixer::IDS.contains(&id) {
            self.mixer_press(id);
            ctx.redraw();
            return;
        }
        if share::IDS.contains(&id) {
            self.share_press(id);
            ctx.redraw();
            return;
        }
        if self.menu_press(id) || self.pick_press(id) {
            ctx.redraw();
            return;
        }
        match id {
            SETTINGS => self.open_settings(None),
            // Back from editing to watching, then to the gallery.
            BACK if self.editing => self.set_editing(false),
            BACK => self.close_editor(),
            EDIT => self.set_editing(true),
            CANCEL => self.cancel_editing(),
            VOLUME => self.toggle_mute(),
            id if (SPEED..SPEED + SPEEDS.len() as u32).contains(&id) => self.set_speed(SPEEDS[(id - SPEED) as usize]),
            OPEN_FOLDER => crate::shell::open_file(&self.root),
            // The timeline read again (a game still playing has added to it), staying where it was.
            REFRESH if self.tl.is_some() => self.open_timeline(Some(self.pos)),
            REFRESH => self.refresh(),
            PLAY => self.toggle(),
            SKIP_BACK => self.seek(self.pos - SKIP_SECS),
            SKIP_FWD => self.seek(self.pos + SKIP_SECS),
            SET_START | SET_END if self.move_part(id == SET_START) => {}
            SET_START => self.sel.0 = self.pos.min(self.sel_end() - 1.0).max(0.0),
            SET_END => self.sel.1 = Some(self.pos.max(self.sel.0 + 1.0).min(self.len)),
            WHOLE => {
                self.sel = (0.0, None);
                if self.tl.is_some() {
                    self.show_part_picked();
                }
            }
            MARK => self.add_mark(),
            PREV_MARK => self.jump_mark(false),
            NEXT_MARK => self.jump_mark(true),
            HIGHLIGHTS => self.show_highlights(!self.marks_shown),
            SAVE_NEW => self.cut(false),
            TRIM => self.cut(true),
            RENAME if self.tl.is_some() => {}
            RENAME => match self.renaming {
                Some(_) => self.finish_rename(),
                None => self.renaming = self.open.as_ref().map(|c| c.name()),
            },
            TAB_CLIPS | TAB_TIMELINE => {
                let to_timeline = id == TAB_TIMELINE;
                if to_timeline != self.timeline_tab {
                    // What's known already is shown at once; the folder is
                    // read again behind it.
                    self.timeline_tab = to_timeline;
                    self.shot = None;
                    if self.open.is_some() {
                        self.close_editor();
                    } else {
                        self.refresh();
                    }
                    self.reset_view();
                }
                // The Timeline tab is the timeline itself: the last part played, in the viewer.
                if to_timeline && self.tl.is_none() {
                    self.open_timeline(None);
                }
            }
            SHOW => {
                if let Some(dir) = self.open.as_ref().and_then(|c| c.path.parent()) {
                    crate::shell::open_file(dir);
                }
            }
            DELETE => self.delete(),
            LATEST => {
                self.seek((self.len - 30.0).max(0.0));
                if !self.playing {
                    self.toggle();
                }
            }
            id if (JUMP..JUMP + 1000).contains(&id) => self.jump_game((id - JUMP) as usize),
            id if id >= CARD => self.card_press(id),
            id if (VIEW..VIEW + View::ALL.len() as u32).contains(&id) => {
                self.show(View::ALL[(id - VIEW) as usize].0);
            }
            FAVORITE => self.toggle_favorite(),
            zoom::FIT => self.fit_picture(),
            step::PREV => self.step(false),
            step::NEXT => self.step(true),
            shots::UNDO => self.undo_delete(),
            _ => {}
        }
        ctx.redraw();
    }

    fn mouse(&mut self, ev: Mouse, x: f32, y: f32, ctx: &Ctx) -> bool {
        if let Some(s) = &mut self.settings {
            return s.mouse(ev, x, y);
        }
        let (w, h) = ctx.size();
        if self.drawing() {
            return self.draw_mouse(ev, x, y, w, h);
        }
        if self.shot.is_some() {
            return self.shot_mouse(ev, x, y, w, h);
        }
        if self.open.is_none() {
            return self.rail_mouse(ev, x, y).unwrap_or(false);
        }
        if let Some(redraw) = self.jump_mouse(ev, x, y, w).or_else(|| self.mixer_mouse(ev, x, y, w)) {
            return redraw;
        }
        let (tx, ty, tw, th) = self.timeline(w, h);
        // Watching, the timeline only moves the playhead; the handles are editing's.
        let editing = self.editing;
        let (va, vspan) = self.view();
        let x_of = |t: f64| tx + tw * ((t - va) / vspan).clamp(0.0, 1.0) as f32;
        let on_strip = self.zoom.is_some() && y >= ty + th + 1.0 && y <= ty + th + 12.0 && x >= tx && x <= tx + tw;
        let on_track = !on_strip && y >= ty - 12.0 && y <= ty + th + 8.0 && x >= tx - 10.0 && x <= tx + tw + 10.0;
        // The strip: the view centred where it's pressed, and dragged along.
        let strip_view = |me: &mut Self| {
            let len = me.len.max(0.001);
            let at = ((x - tx) / tw).clamp(0.0, 1.0) as f64 * len;
            let (_, span) = me.view();
            me.zoom = Some(((at - span / 2.0).clamp(0.0, (len - span).max(0.0)), span));
        };
        // The volume slider: a press anywhere along it sets the level, and
        // dragging carries on from there.
        let (vx, vy, vw) = self.volume_track(h);
        let on_volume = y >= vy - 14.0 && y <= vy + 14.0 && x >= vx - 8.0 && x <= vx + vw + 8.0;
        let level = |x: f32| ((x - vx) / vw).clamp(0.0, 1.0);
        // What's there, in a bubble over it (not while it's dragged: the
        // picture itself shows that).
        match ev {
            Mouse::Move if on_track && self.drag.is_none() && !self.vol_drag => self.peek.point(x),
            _ => self.peek.hide(),
        }
        // A highlight's icon (editing, a handle over it comes first).
        let near = |t: f64| editing && (x - x_of(t)).abs() <= 8.0;
        let mark = if on_track && !near(self.sel.0) && !near(self.sel_end()) { self.highlight_at(x, y, w, h) } else { None };
        let hover_changed = matches!(ev, Mouse::Move)
            && ((std::mem::replace(&mut self.hover_vol, on_volume) != on_volume)
                | (std::mem::replace(&mut self.hover_mark, mark) != mark));
        if self.vol_drag {
            match ev {
                Mouse::Move => self.set_volume(level(x)),
                Mouse::Up => self.vol_drag = false,
                _ => {}
            }
            return true;
        }
        if self.drag == Some(Drag::View) {
            match ev {
                Mouse::Move => strip_view(self),
                Mouse::Up => self.drag = None,
                _ => {}
            }
            return true;
        }
        let was_on_line = self.on_line;
        if ev == Mouse::Down {
            self.on_line = on_strip || on_track || mark.is_some();
        }
        match ev {
            Mouse::Down if on_strip => {
                self.drag = Some(Drag::View);
                strip_view(self);
                true
            }
            Mouse::Down if on_volume => {
                self.vol_drag = true;
                self.set_volume(level(x));
                true
            }
            // A click on a highlight goes to just before it.
            Mouse::Down if mark.is_some() => {
                if let Some(to) = mark.and_then(|i| self.highlights().get(i)).map(|h| h.lead_in()) {
                    self.seek(to);
                }
                true
            }
            Mouse::Down if on_track => {
                // A handle if it's near one, else the playhead.
                let (a, b) = (x_of(self.sel.0), x_of(self.sel_end()));
                self.drag = Some(if !editing {
                    Drag::Head
                } else if (x - a).abs() <= 8.0 && (x - a).abs() <= (x - b).abs() {
                    Drag::Start
                } else if (x - b).abs() <= 8.0 {
                    Drag::End
                } else {
                    Drag::Head
                });
                // Held still while it's dragged, so each place shows at once;
                // it plays on when let go.
                self.resume = self.playing;
                if self.playing {
                    self.toggle();
                }
                self.last_seek = Instant::now() - SCRUB_GAP;
                self.mouse(Mouse::Move, x, y, ctx);
                true
            }
            Mouse::Move => {
                let Some(d) = self.drag else {
                    // Not dragging: the handle or track under the pointer lights up.
                    let (a, b) = (x_of(self.sel.0), x_of(self.sel_end()));
                    let over = if !on_track {
                        None
                    } else if !editing {
                        Some(Drag::Head)
                    } else if (x - a).abs() <= 8.0 && (x - a).abs() <= (x - b).abs() {
                        Some(Drag::Start)
                    } else if (x - b).abs() <= 8.0 {
                        Some(Drag::End)
                    } else {
                        Some(Drag::Head)
                    };
                    return std::mem::replace(&mut self.hover_h, over) != over || hover_changed;
                };
                // Zoomed in, dragging past an edge moves the view along.
                if x < tx || x > tx + tw {
                    let over = if x < tx { x - tx } else { x - tx - tw };
                    self.pan((over / tw) as f64 * vspan * 0.5);
                }
                let t = self.time_at(x, w, h);
                match d {
                    Drag::Start => self.sel.0 = t.min(self.sel_end() - 1.0).max(0.0),
                    Drag::End => self.sel.1 = Some(t.max(self.sel.0 + 1.0).min(self.len)),
                    Drag::Head | Drag::View => {}
                }
                // The picture follows (a handle shows the frame it's on).
                self.scrub_to(t);
                true
            }
            Mouse::Up => {
                if self.drag.take().is_none() {
                    return false;
                }
                // The last place it was dragged to, then on playing if it was.
                if let Some(t) = self.scrub.take() {
                    self.seek(t);
                }
                if std::mem::take(&mut self.resume) && !self.playing {
                    self.toggle();
                }
                true
            }
            // Right-click on a highlight or a bookmark takes it away.
            Mouse::RightDown if mark.is_some() => {
                if let Some(i) = mark {
                    self.drop_highlight(i);
                }
                true
            }
            Mouse::RightDown if on_track => {
                let near = self.marks().into_iter().find(|&m| (x_of(m) - x).abs() <= 6.0);
                let Some(m) = near else { return false };
                if let Some(c) = &mut self.open {
                    c.side.bookmarks.retain(|&b| b != m);
                }
                self.save_marks();
                self.say(format!("Bookmark at {} removed", hms(m)));
                true
            }
            Mouse::Down => was_on_line,
            _ => false,
        }
    }

    fn wheel(&mut self, delta: i32, ctx: &Ctx) -> bool {
        if let Some(s) = &mut self.settings {
            return s.wheel(delta);
        }
        if self.open.is_some() {
            return self.jump_wheel(delta, ctx) || self.mixer_wheel(delta, ctx) || self.wheel_timeline(delta, ctx) || self.wheel_picture(delta);
        }
        if self.shot.is_some() {
            self.wheel_picture(delta);
            return true;
        }
        if self.menu_wheel(delta) {
            return true;
        }
        if !self.timeline_tab && unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0 {
            self.size_wheel(delta);
            return true;
        }
        // The page glides to where the wheel sent it.
        let to = (self.anim.scroll.target - delta as f32 * 0.6).clamp(0.0, self.max_scroll);
        aim(&mut self.anim.scroll, to, self.anim.motion);
        true
    }

    fn leave(&mut self) -> bool {
        self.mixer.over = false;
        self.peek.hide();
        self.rail_left() | std::mem::take(&mut self.hover_vol) | self.hover_h.take().is_some() | self.hover_mark.take().is_some()
    }

    fn cursor(&self) -> Option<PCWSTR> {
        self.draw_cursor()
    }

    fn moved(&self, w: f32, h: f32) -> Option<(f32, f32, f32, f32)> {
        // Drawing on a screenshot: only where the line just went.
        if self.drawing() {
            return self.draw_moved();
        }
        // In the editor, once it has come in, only the panel under the
        // picture moves (the playhead, the handles, what just happened).
        // While it grows into editing (or back), the picture moves too: all of it.
        // (Nor is it only the panel while another clip slides in.)
        if self.coming.is_some() || self.under.is_some() || self.whole {
            return None;
        }
        if self.settings.is_some() || self.open.is_none() || self.anim.near.moving() || !self.anim.scene.settled() || !self.anim.edit.settled() {
            return None;
        }
        // The Share panel (and its export's progress) is beside the picture, not under it.
        if self.share.open || !self.anim.share.settled() || self.mixer.open || !self.anim.mixer.settled() {
            return None;
        }
        // The Timeline tab: the header's tabs and the games' row change too
        // (a fade, the bar sliding, the playhead passing into another game).
        if self.tl.is_some()
            && (!self.anim.tab_x.settled()
                || !self.anim.jump.settled()
                || self.jump_drag.is_some()
                || self.anim.glow.values().any(|g| !g.settled())
                || self.drawn_seg != self.seg_at(self.pos))
        {
            return None;
        }
        let ph = self.panel_h();
        Some((0.0, h - ph - 8.0, w, ph + 8.0))
    }

    fn tick_ms(&self) -> u32 {
        if self.under.is_some() || self.covered.is_some() {
            return FRAME;
        }
        if let Some(s) = &self.settings {
            return if s.busy() { FRAME } else { 0 };
        }
        // Every frame while something moves (the playhead too, while it
        // plays); otherwise only what the page needs.
        if self.anim.busy() || self.closer.is_some() || self.peek.busy() || self.waiting() || self.held.is_some() || self.start_at.is_some() || self.coming.is_some() || !self.leaving.is_empty() || (self.open.is_some() && (self.playing || self.drag.is_some() || self.scrub.is_some())) {
            FRAME
        } else if self.share.running.is_some() || self.busy {
            // An export's progress, or a save's.
            100
        } else if self.open.is_some() {
            250
        } else if self.status.is_some() || self.picks.asking() {
            500
        } else {
            0
        }
    }

    fn tick(&mut self, _: &Ctx) -> bool {
        // What's after the video has been drawn under it: it can go.
        if self.under == Some(true) {
            self.under = None;
            self.place();
        }
        self.anim.slide_waits = self.under.is_some();
        if let Some(s) = &mut self.settings {
            let moved = s.tick();
            return self.settings_gone() || moved;
        }
        self.show_peek();
        // One more frame once everything has come to rest, so it's drawn there
        // (and the timer slows down).
        let room = self.room();
        let zooming = self.anim.near.moving();
        let moving = self.anim.step() | self.closer_tick();
        if zooming {
            self.show_part();
        }
        let animated = moving || std::mem::replace(&mut self.anim.was_busy, moving);
        // The panel has shrunk, or Share has gone: the picture takes the room back.
        if self.open.is_some() && self.room() != room {
            self.place();
        }
        let exporting = self.share.running.is_some() || self.busy;
        // The button's said "Saved" long enough.
        if self.saved.is_some_and(|t| t.elapsed() >= SAID) {
            self.saved = None;
            return true;
        }
        if self.status.is_some() && self.said().is_none() {
            self.status = None;
            return true;
        }
        // The new picture's there: the one before it goes.
        if self.held.is_some() && !self.opening() {
            self.let_go_held();
        }
        self.menu_gone();
        // Delete wasn't pressed again.
        if self.picks.forget_sure() {
            return true;
        }
        // The gallery's there: the players left behind go.
        // (Nor do they hold up the next picture sliding in.)
        let still = !moving && self.anim.slide.done() && self.coming.as_ref().is_none_or(|c| c.placed());
        if !self.leaving.is_empty() && (still || self.left.elapsed() >= LEFT) {
            self.let_leave();
        }
        // The Timeline tab's there: it starts to play.
        if let Some((at, true)) = self.start_at {
            self.load(at);
        }
        if self.step_tick() {
            return true;
        }
        // The picture catches up with a drag along the timeline.
        if let Some(t) = self.scrub {
            if self.last_seek.elapsed() >= SCRUB_GAP && !self.opening() {
                self.scrub = None;
                self.seek(t);
            }
        }
        self.check_speed();
        let Some(v) = &self.player else {
            // (The busy ring turns while the folder, or a screenshot, is read.)
            return animated || exporting || self.status.is_some() || self.waiting();
        };
        let before = (self.len, self.pos);
        // Where it is along the whole (a timeline's pieces laid end to end).
        let start = self.pieces.get(self.piece).map_or(0.0, |p| p.1);
        let local = v.position();
        if let (None, Some(t)) = (self.drag, local) {
            self.pos = start + t;
        }
        let dur = v.duration();
        if self.tl.is_none() && dur > 0.0 {
            self.len = dur;
        }
        // At a piece's end: on to the next one, or stop at the last.
        if self.playing && dur > 0.0 && local.is_some_and(|t| t >= dur - 0.2) {
            match self.pieces.get(self.piece + 1).map(|p| p.1) {
                Some(next) => self.load(next),
                None => self.playing = false,
            }
        }
        // Paused and still: nothing to redraw.
        animated || exporting || self.playing || before != (self.len, self.pos)
    }

    fn key(&mut self, vk: u16, ctx: &Ctx) -> bool {
        if let Some(s) = &mut self.settings {
            let used = s.key(vk);
            self.settings_gone();
            return used;
        }
        // Custom's size being typed: no shortcuts meanwhile (as renaming).
        if self.share.typing.is_some() {
            let used = self.share_key(vk);
            if used {
                ctx.redraw();
            }
            return used;
        }
        // A screenshot open big.
        if self.shot.is_some() && self.shot_key(vk) {
            ctx.redraw();
            return true;
        }
        let key = VIRTUAL_KEY(vk);
        if self.renaming.is_some() {
            match key {
                VK_RETURN => self.finish_rename(),
                VK_ESCAPE => self.renaming = None,
                VK_BACK => {
                    if let Some(n) = &mut self.renaming {
                        n.pop();
                    }
                }
                _ => return false,
            }
            ctx.redraw();
            return true;
        }
        if self.open.is_none() {
            if self.menu_key(vk) {
                ctx.redraw();
                return true;
            }
            if self.pick_key(vk) {
                ctx.redraw();
                return true;
            }
            if key == VK_Z && unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0 {
                self.undo_delete();
                ctx.redraw();
                return true;
            }
            if key == VK_F5 {
                self.refresh();
                ctx.redraw();
                return true;
            }
            return false;
        }
        let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
        match key {
            // Esc closes the Share panel first.
            VK_ESCAPE if self.share.open => self.set_share(false),
            VK_ESCAPE if self.mixer.open => self.set_mixer(false),
            // Ctrl+C copies the clip; S saves the frame showing as a screenshot.
            VK_C if ctrl && self.tl.is_none() => self.press(share::COPY_CLIP, ctx),
            VK_S if !ctrl => self.frame(true),
            VK_SPACE => self.toggle(),
            // To the next clip or screenshot; along the timeline once that's
            // been clicked, and while editing.
            VK_LEFT | VK_RIGHT if (ctrl || !self.on_line) && self.steps() => self.step(key == VK_RIGHT),
            VK_RIGHT => self.seek(self.pos + SKIP_SECS),
            VK_LEFT => self.seek(self.pos - SKIP_SECS),
            VK_HOME if self.editing => self.seek(self.sel.0),
            VK_HOME => self.seek(0.0),
            VK_END => self.seek(self.len),
            // A recording's editor has nothing to step back to: it closes.
            VK_ESCAPE if self.solo => self.close_window(),
            VK_BROWSER_BACK if self.solo => {}
            // Esc steps back: from editing to watching, then to the gallery.
            VK_ESCAPE | VK_BROWSER_BACK if self.editing => self.set_editing(false),
            // From the Timeline tab, back to the clips.
            VK_ESCAPE | VK_BROWSER_BACK if self.tl.is_some() => self.press(TAB_CLIPS, ctx),
            VK_ESCAPE | VK_BROWSER_BACK => self.close_editor(),
            VK_F5 if self.tl.is_some() => self.open_timeline(Some(self.pos)),
            VK_F2 if self.tl.is_some() => {}
            VK_DELETE => self.delete(),
            VK_F2 => self.renaming = self.open.as_ref().map(|c| c.name()),
            VK_E => self.set_editing(!self.editing),
            // Picking a start or end while watching brings the editing tools in.
            VK_I => {
                self.set_editing(true);
                self.press(SET_START, ctx);
            }
            VK_O => {
                let fresh = !self.editing && self.tl.is_some();
                self.set_editing(true);
                // (Just picked, it starts there: it's to end there.)
                if fresh {
                    self.end_part();
                } else {
                    self.press(SET_END, ctx);
                }
            }
            VK_M => self.add_mark(),
            VK_F if !ctrl => self.toggle_favorite(),
            // [ and ] slow it down and speed it up; up and down are the volume.
            VK_OEM_4 => self.step_speed(false),
            VK_OEM_6 => self.step_speed(true),
            VK_UP => self.set_volume(self.volume + 0.05),
            VK_DOWN => self.set_volume(self.volume - 0.05),
            // Closer to the picture, and all of it again.
            VK_OEM_PLUS | VK_ADD if ctrl => self.zoom_picture(true),
            VK_OEM_MINUS | VK_SUBTRACT if ctrl => self.zoom_picture(false),
            VK_0 | VK_NUMPAD0 if ctrl => self.fit_picture(),
            VK_Z if ctrl => self.undo_delete(),
            // Zoom the timeline in and out around the playhead.
            VK_OEM_PLUS | VK_ADD => self.zoom_by(ZOOM_STEP * ZOOM_STEP, self.pos),
            VK_OEM_MINUS | VK_SUBTRACT => self.zoom_by(1.0 / (ZOOM_STEP * ZOOM_STEP), self.pos),
            VK_OEM_COMMA => self.jump_mark(false),
            VK_OEM_PERIOD => self.jump_mark(true),
            _ => return false,
        }
        ctx.redraw();
        true
    }

    fn char(&mut self, c: char, _: &Ctx) -> bool {
        if self.settings.is_some() {
            return false;
        }
        if self.share_char(c) || self.draw_char(c) {
            return true;
        }
        if self.open.is_none() && self.shot.is_none() && self.menu_char(c) {
            return true;
        }
        let Some(name) = &mut self.renaming else { return false };
        if !c.is_control() && !"<>:\"/\\|?*".contains(c) && name.chars().count() < 120 {
            name.push(c);
        }
        true
    }

    fn size(&mut self, _: &Ctx) {
        self.place();
    }

    fn message(&mut self, m: u32, wp: WPARAM, lp: LPARAM, _c: &Ctx) -> bool {
        match m {
            #[cfg(test)]
            tests::PRESS => self.press(wp.0 as u32, _c),
            #[cfg(test)]
            tests::WHERE => tests::AT.store(self.pos.to_bits(), Ordering::Release),
            VIDEO_PAINT => {
                for v in self.player.iter().chain(&self.held) {
                    v.fit();
                }
            }
            playback::ENGINE_EVENT => {
                let said = self.player.as_mut().map(|v| v.event(wp.0, lp.0));
                if let Some(Said::TryOld) = said {
                    self.try_old();
                } else {
                    // Its size may be known now: the window takes the picture's shape.
                    self.place();
                }
            }
            zoom::VIDEO_MOUSE => {
                let (x, y) = (lp.0 as i16 as i32, (lp.0 >> 16) as i16 as i32);
                self.on_line = false;
                self.video_mouse(wp.0 as u32, x, y);
                // (Nothing said back: the window's drawn again only for a click.)
                return !self.anim.near.dragging();
            }
            // A recording's delete ended: the window goes with it (or it's still there, and plays on).
            LOADED if self.solo => {
                if self.open.as_ref().is_some_and(|c| c.path.exists()) {
                    self.load(self.pos);
                    self.say("Couldn't delete the recording");
                } else {
                    self.close_window();
                }
            }
            LOADED => {
                if let Some(c) = &self.open {
                    if self.len <= 0.0 {
                        self.len = self.secs_of(&c.path).unwrap_or(0.0);
                    }
                }
            }
            DELETED => self.delete_done(),
            RESTORED => {
                let back = unsafe { Box::from_raw(lp.0 as *mut Back) };
                self.restored(*back);
            }
            READ_DONE => {
                let read = unsafe { Box::from_raw(lp.0 as *mut Read) };
                self.read_done(*read);
            }
            CUT_DONE => {
                let done = unsafe { Box::from_raw(lp.0 as *mut Done) };
                self.cut_done(*done);
            }
            mix::MIX_DONE => {
                let done = unsafe { Box::from_raw(lp.0 as *mut mix::Mixed) };
                self.mix_done(*done);
            }
            mixer::HEARD_DONE => {
                let done = unsafe { Box::from_raw(lp.0 as *mut mixer::Heard) };
                self.heard_done(*done);
            }
            // (Its bubble's a window of its own: nothing here to paint.)
            peek::PEEKED => {
                self.peek.came();
                return false;
            }
            shots::SHOT_LOADED => {
                self.shot_loaded();
                self.clip_read();
            }
            draw::DRAWN => {
                let done = unsafe { Box::from_raw(lp.0 as *mut draw::Drawn) };
                self.drawn_done(*done);
            }
            // A shortcut box in Clips' settings reads its keys (see `keygrab`).
            m if m == crate::keygrab::message() => {
                if let Some(s) = &mut self.settings {
                    s.grabbed();
                }
            }
            m if self.share_message(m, lp) => {}
            OPEN_SETTINGS => {
                let key = wp.0.checked_sub(1).and_then(|i| super::clipset::ROWS.get(i)).map(|r| r.key);
                self.open_settings(key);
            }
            _ => return false,
        }
        true
    }

    fn closing(&mut self, _: &Ctx) -> bool {
        // Closing would stop a recording's cut half way.
        if self.still_saving() {
            return false;
        }
        // A drawing that isn't saved: it asks first.
        if self.draw_holds() {
            return false;
        }
        // Text typed in the settings is kept.
        if let Some(s) = &mut self.settings {
            s.close();
        }
        self.share.stop();
        self.forget_mix();
        self.unload();
        true
    }

    fn ending(&mut self) {
        self.draw_ending();
    }

    fn command(&mut self, id: u16, code: u16, _: &Ctx) {
        if let Some(s) = &mut self.settings {
            s.command(id, code);
        }
    }

    fn edit_brush(&self) -> Option<HBRUSH> {
        self.settings.as_ref().map(|s| s.brush())
    }

    fn restyled(&mut self, _: &Ctx) {
        if let Some(s) = &mut self.settings {
            s.restyled();
        }
    }

    fn capturing(&self) -> bool {
        self.settings.as_ref().is_some_and(|s| s.capturing())
    }
}

/// `cascade.exe --clips --settings [key]`: game clips' settings, in the Clips
/// that's open (brought to the front), or in a new one.
pub fn run_settings(key: Option<String>) {
    let row = key.as_deref().and_then(|k| super::clipset::ROWS.iter().position(|r| r.key == k));
    unsafe {
        if let Ok(open) = FindWindowW(w!("CascadeClips"), PCWSTR::null()) {
            let _ = PostMessageW(Some(open), OPEN_SETTINGS, WPARAM(row.map_or(0, |i| i + 1)), LPARAM(0));
            if IsIconic(open).as_bool() {
                let _ = ShowWindow(open, SW_RESTORE);
            }
            let _ = SetForegroundWindow(open);
            return;
        }
    }
    start(None, Some(key), false);
}

/// `cascade.exe --clips [clip]`: the gallery, or a clip in the editor.
pub fn run(file: Option<String>) {
    start(file, None, false);
}

/// `cascade.exe --edit-recording <file>`: a screen recording in the editor,
/// in a window of its own (Snip's, not Clips').
pub fn run_recording(file: String) {
    if !Path::new(&file).is_file() {
        crate::config::log(&format!("recording: nothing to edit at {file}"));
        return;
    }
    start(Some(file), None, true);
}

impl Clips {
    /// Clips in the window `ctx` is, with nothing read or opened yet: the
    /// clips kept in `root`, or (`solo`) a screen recording's own window.
    fn new(ctx: &Ctx, s: &crate::capture::settings::Settings, root: PathBuf, solo: bool) -> Clips {
        unsafe {
            let _ = MFStartup(MF_VERSION, MFSTARTUP_FULL);
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(video_proc),
                hInstance: crate::appwin::instance(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: w!("CascadeClipVideo"),
                ..Default::default()
            };
            RegisterClassExW(&wc);
            // Two of them: see `Clips::held`.
            let video = || {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("CascadeClipVideo"),
                    w!(""),
                    WS_CHILD | WS_CLIPSIBLINGS,
                    0,
                    0,
                    10,
                    10,
                    Some(ctx.hwnd),
                    None,
                    Some(crate::appwin::instance()),
                    None,
                )
                .unwrap_or_default()
            };
            Clips {
                hwnd: ctx.hwnd,
                solo,
                video: video(),
                spare: video(),
                held: None,
                leaving: Vec::new(),
                left_files: Vec::new(),
                left: Instant::now(),
                start_at: None,
                root,
                clips: Vec::new(),
                filter: None,
                favs_only: false,
                group: pick::GroupBy::of(&s.group),
                sort: pick::SortBy::of(&s.sort),
                ranks: Default::default(),
                folded: HashSet::new(),
                menu: None,
                group_x: 24.0,
                group_w: 100.0,
                size_x: 140.0,
                size_w: 100.0,
                size: pick::Size::of(&s.size),
                size_turn: 0,
                reveal: None,
                middle: None,
                eye: eyes::Eye::of(&s.eye),
                view: View::of(&s.show),
                drawn: Vec::new(),
                picks: Default::default(),
                deleting: HashSet::new(),
                loading: false,
                reads: 0,
                scroll: 0.0,
                max_scroll: 0.0,
                thumbs: {
                    let mut thumbs = thumbs::Thumbs::new(ctx.hwnd);
                    thumbs.set_size(pick::Size::of(&s.size).thumb_px());
                    thumbs
                },
                open: None,
                editing: false,
                sel_was: (0.0, None),
                player: None,
                pos: 0.0,
                len: 0.0,
                playing: false,
                sel: (0.0, None),
                drag: None,
                renaming: None,
                busy: false,
                save_by: 0,
                saved: None,
                kept: false,
                cut_progress: Default::default(),
                trimming: false,
                status: None,
                undo_said: false,
                deletes: Deletes::default(),
                from_big: false,
                moving: false,
                keys: (s.key.clone(), s.record_key.clone()),
                timeline_tab: false,
                sessions: Vec::new(),
                tl: None,
                tl_games: Vec::new(),
                jump_max: 0.0,
                jump_drag: None,
                drawn_seg: None,
                pieces: Vec::new(),
                piece: 0,
                timeline: (s.timeline && s.background(), s.timeline_seconds),
                anim: Anim::new(),
                hover_h: None,
                peek: peek::Peek::new(ctx.hwnd),
                hover_mark: None,
                marks_shown: s.highlights_shown,
                volume: 1.0,
                muted: false,
                vols: std::collections::BTreeMap::new(),
                gain: 1.0,
                remakes: mix::Remakes::default(),
                piece_apps: HashMap::new(),
                zoom: None,
                closer: None,
                zoom_was: None,
                speed: 1.0,
                speed_check: None,
                vol_drag: false,
                hover_vol: false,
                scrub: None,
                last_seek: Instant::now(),
                resume: false,
                settings: None,
                share: share::Share::new(s),
                mixer: mixer::Mixer::default(),
                rail: rail::Rail::default(),
                shots: Vec::new(),
                shot: None,
                ahead: Vec::new(),
                forward: true,
                coming: None,
                left_still: None,
                left_on: Default::default(),
                ahead_due: false,
                under: None,
                covered: None,
                whole: false,
                on_line: false,
                back_to: None,
                pen: draw::Pen::default(),
                shot_key: s.shot_key.clone(),
                clipping: s.capture,
            }
        }
    }
}

/// The gallery (a clip open in the editor, or the settings open at a
/// setting), or (`solo`) the screen recording `file` alone in the editor.
fn start(file: Option<String>, settings: Option<Option<String>>, solo: bool) {
    let (class, title, aumid) = if solo {
        (w!("CascadeRecordingEditor"), "Edit recording", "Cascade.Snip")
    } else {
        (w!("CascadeClips"), "Clips", "Cascade.Clips")
    };
    super::run(class, title, aumid, 1180, 780, |ctx| {
        let s = crate::config::Config::load().clips;
        // A recording's exports go in a folder beside it.
        let root = match file.as_deref().and_then(|f| Path::new(f).parent()) {
            Some(dir) if solo => dir.to_path_buf(),
            _ => s.folder_path(),
        };
        let mut app = Clips::new(ctx, &s, root, solo);
        if !solo {
            // (Clips may be open too: its scratch files aren't a recording's to clear.)
            mix::sweep();
        }
        app.read_afresh();
        // The first clip (or the Timeline tab) doesn't wait for the graphics card.
        crate::named("clips gpu", playback::warm);
        if let Some(key) = settings {
            app.open_settings(key.as_deref());
        }
        // A screenshot (the notch's pop-up): open big, over the gallery.
        if let Some(shot) = file.as_deref().and_then(|f| Shot::of(Path::new(f))) {
            app.open_shot(shot);
            return Box::new(app);
        }
        if let Some(f) = file.filter(|f| !f.is_empty()) {
            let path = PathBuf::from(&f);
            // (The gallery's own list isn't read yet.)
            let clip = std::fs::metadata(&path).ok().map(|m| {
                let folder = path.parent().and_then(|d| d.file_name());
                let folder = folder.map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let side = Side::load(&path).unwrap_or_default();
                Clip::of(path, &folder, &m, side)
            });
            if let Some(c) = clip {
                app.edit(c);
            }
        }
        Box::new(app)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_games_scroll_bar_reaches_both_ends() {
        let room = jump_room(1180.0);
        for max in [1.0, 300.0, 90_000.0] {
            let (at, len) = jump_bar(room, max, 0.0);
            assert_eq!(at, 0.0);
            assert!(len >= 24.0 && len < room);
            assert!((jump_bar(room, max, max).0 + len - room).abs() < 0.01);
        }
    }

    #[test]
    fn the_gallery_scrolls_only_if_the_card_is_out_of_sight() {
        // In sight: stays put.
        assert_eq!(scroll_to_show(500.0, 200.0, 400.0, 700.0, 5000.0), 400.0);
        // Below, above, and cut off at the edge: to the middle.
        assert_eq!(scroll_to_show(3000.0, 200.0, 400.0, 700.0, 5000.0), 2750.0);
        assert_eq!(scroll_to_show(1000.0, 200.0, 4000.0, 700.0, 5000.0), 750.0);
        assert_eq!(scroll_to_show(1000.0, 200.0, 400.0, 700.0, 5000.0), 750.0);
        // Not past either end.
        assert_eq!(scroll_to_show(4.0, 200.0, 900.0, 700.0, 5000.0), 0.0);
        assert_eq!(scroll_to_show(5500.0, 200.0, 0.0, 700.0, 5000.0), 5000.0);
    }

    #[test]
    fn counts_only_the_kinds_there_are() {
        assert_eq!(counted(1, 2, false), "1 clip, 2 screenshots");
        assert_eq!(counted(3, 0, false), "3 clips");
        assert_eq!(counted(0, 1, true), "1 screenshot");
        assert_eq!(counted(0, 0, false), "0 clips");
        assert_eq!(counted(0, 0, true), "0 screenshots");
    }

    #[test]
    fn what_the_gallery_shows_is_remembered_by_a_word_the_settings_know() {
        for (view, word, ..) in View::ALL {
            let mut s = crate::capture::settings::Settings::default();
            s.set("clips_show", word);
            assert_eq!(View::of(&s.show), view);
        }
        assert_eq!(View::of("something else"), View::Both);
    }

    /// A press of the button in `wparam`, for the tests that open a window.
    pub(super) const PRESS: u32 = WM_APP + 99;

    /// Asks where it's playing, answered in `AT` (an f64's bits).
    pub(super) const WHERE: u32 = WM_APP + 98;
    pub(super) static AT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    /// What a game said happened, on the Timeline tab: a click on one goes to
    /// just before it, and a right-click takes it away (from the disk too).
    #[test]
    fn a_highlight_is_clicked_and_taken_away() {
        let _alone = playback::tests::alone();
        use crate::highlight::Highlight;
        unsafe {
            let root = std::env::temp_dir().join(format!("cascade-hl-{}", std::process::id()));
            let dir = crate::clips::timeline_root(&root).join("one");
            std::fs::create_dir_all(&dir).unwrap();
            let made = crate::clips::tests::movie("hl", 1280, 720, 30, 5, 1);
            let pieces = (0..24)
                .map(|i| {
                    let file = format!("{i}.mp4");
                    std::fs::copy(&made, dir.join(&file)).unwrap();
                    let bytes = made.metadata().unwrap().len();
                    // (The first minute's gone already: the session starts at 60 s.)
                    crate::clips::Piece { file, start: 60.0 + i as f64 * 5.0, len: 5.0, bytes, tracks: Vec::new() }
                })
                .collect();
            let _ = std::fs::remove_file(&made);
            let at = |at: f64, kind: &str, title: &str, count| Highlight { at, count, ..Highlight::new(kind, title) };
            let highlights = vec![
                at(20.0, "kill", "Kill", 0),
                at(75.0, "kill", "Headshot", 0),
                at(88.0, "death", "Death", 0),
                at(110.0, "multi", "Triple kill", 3),
                at(111.0, "win", "Round won", 0),
                at(150.0, "ace", "Ace (headshot)", 5),
                at(170.0, "match", "Match won 13\u{2013}9", 0),
            ];
            Session { game: "Test".into(), started: 1, codec: "H.264".into(), pieces, highlights, ..Default::default() }
                .save(&dir);
            let folder = root.clone();
            std::thread::spawn(move || {
                super::super::run(w!("CascadeMomentsTest"), "Moments test", "Cascade.MomentsTest", 1180, 780, |ctx| {
                    let mut app = Clips::new(ctx, &Default::default(), folder, false);
                    app.timeline = (true, 3600);
                    app.refresh_now();
                    app.press(TAB_TIMELINE, ctx);
                    Box::new(app)
                });
            });
            let mut hwnd = HWND::default();
            for _ in 0..200 {
                if let Ok(h) = FindWindowW(w!("CascadeMomentsTest"), PCWSTR::null()) {
                    hwnd = h;
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            assert!(!hwnd.0.is_null());
            // Asked in its turn, after whatever was posted before it.
            let playing = || {
                AT.store(f64::NAN.to_bits(), Ordering::Release);
                let _ = PostMessageW(Some(hwnd), WHERE, WPARAM(0), LPARAM(0));
                let asked = Instant::now();
                loop {
                    let at = f64::from_bits(AT.load(Ordering::Acquire));
                    if !at.is_nan() || asked.elapsed() > Duration::from_secs(10) {
                        return at;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            };
            // It opens a minute from the end (60 s), and plays.
            let opened = Instant::now();
            while !matches!(playing(), t if t > 60.2) && opened.elapsed() < Duration::from_secs(30) {
                std::thread::sleep(Duration::from_millis(50));
            }
            // Where the timeline shows `t` seconds along, as a mouse message has it.
            let k = crate::appwin::scale(hwnd);
            let mut r = RECT::default();
            GetClientRect(hwnd, &mut r).unwrap();
            let (w, h) = (r.right as f32 / k, r.bottom as f32 / k);
            let spot = |t: f32| {
                let (x, y) = (88.0 + (w - 176.0) * t / 120.0, h - PANEL + 24.0 + 15.0);
                LPARAM((((y * k) as isize) << 16) | (x * k) as isize)
            };
            // Posted, as the mouse's own are: one sent from another thread can
            // arrive in the middle of a player being opened, and be dropped.
            let send = |m: u32, t: f32| {
                let _ = PostMessageW(Some(hwnd), m, WPARAM(0), spot(t));
            };
            // The triple kill, 50 s into what's kept (it stands for the round won beside it).
            send(WM_MOUSEMOVE, 50.0);
            send(WM_LBUTTONDOWN, 50.0);
            send(WM_LBUTTONUP, 50.0);
            let clicked = playing();
            // Anywhere else on the track is where it says.
            send(WM_LBUTTONDOWN, 70.0);
            send(WM_LBUTTONUP, 70.0);
            let elsewhere = playing();
            // The ace is taken away.
            send(WM_MOUSEMOVE, 90.0);
            send(WM_RBUTTONDOWN, 90.0);
            playing();
            let left = Session::load(&dir).unwrap().highlights;
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            std::thread::sleep(Duration::from_secs(1));
            let _ = std::fs::remove_dir_all(&root);
            assert!((46.9..48.5).contains(&clicked), "clicked {clicked}, elsewhere {elsewhere}");
            assert!((69.5..71.5).contains(&elsewhere), "{elsewhere}");
            // (The one before what's kept stays too.)
            let left: Vec<&str> = left.iter().map(|h| h.kind.as_str()).collect();
            assert_eq!(left, ["kill", "kill", "death", "multi", "win", "match"]);
        }
    }

    /// In and out of editing on the Timeline tab while it plays, and a part
    /// saved: the window goes on answering all along, and the clip's there.
    #[test]
    fn editing_on_the_timeline_keeps_answering() {
        let _alone = playback::tests::alone();
        unsafe {
            let root = std::env::temp_dir().join(format!("cascade-tl-{}", std::process::id()));
            let dir = crate::clips::timeline_root(&root).join("one");
            std::fs::create_dir_all(&dir).unwrap();
            let made = crate::clips::tests::movie("tl", 1280, 720, 30, 5, 3);
            let pieces = (0..24)
                .map(|i| {
                    let file = format!("{i}.mp4");
                    std::fs::copy(&made, dir.join(&file)).unwrap();
                    let (start, bytes) = (i as f64 * 5.0, made.metadata().unwrap().len());
                    crate::clips::Piece { file, start, len: 5.0, bytes, tracks: vec!["Game".into(), "Discord".into()] }
                })
                .collect();
            let _ = std::fs::remove_file(&made);
            Session { game: "Test".into(), started: 1, codec: "H.264".into(), pieces, ..Default::default() }.save(&dir);
            let folder = root.clone();
            std::thread::spawn(move || {
                super::super::run(w!("CascadeClipsTest"), "Clips test", "Cascade.ClipsTest", 1180, 780, |ctx| {
                    let mut app = Clips::new(ctx, &Default::default(), folder, false);
                    app.timeline = (true, 3600);
                    // (The machine the tests run on has animations off.)
                    app.anim.motion = true;
                    app.refresh_now();
                    app.press(TAB_TIMELINE, ctx);
                    Box::new(app)
                });
            });
            let mut hwnd = HWND::default();
            for _ in 0..200 {
                if let Ok(h) = FindWindowW(w!("CascadeClipsTest"), PCWSTR::null()) {
                    hwnd = h;
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            assert!(!hwnd.0.is_null());
            // The longest it took to answer, over `ms`.
            let watch = |ms: u64| {
                let (since, mut worst) = (Instant::now(), Duration::ZERO);
                while since.elapsed() < Duration::from_millis(ms) {
                    let asked = Instant::now();
                    SendMessageTimeoutW(hwnd, WM_NULL, WPARAM(0), LPARAM(0), SMTO_NORMAL, 10_000, None);
                    worst = worst.max(asked.elapsed());
                    std::thread::sleep(Duration::from_millis(3));
                }
                worst
            };
            let press = |id: u32| {
                let _ = PostMessageW(Some(hwnd), PRESS, WPARAM(id as usize), LPARAM(0));
            };
            watch(3000);
            let mut worst = Duration::ZERO;
            for n in 0..40 {
                press(if n % 2 == 0 { EDIT } else { CANCEL });
                worst = worst.max(watch(60 + n * 37 % 400));
            }
            // What's showing as a screenshot, then Clip: a minute of it, as
            // the clip key saves (and its start can be a few seconds early).
            press(share::SAVE_FRAME);
            let asked = Instant::now();
            while crate::clips::shots(&root).is_empty() && asked.elapsed() < Duration::from_secs(20) {
                worst = worst.max(watch(200));
            }
            let shots: Vec<String> = crate::clips::shots(&root).into_iter().map(|s| s.game).collect();
            press(EDIT);
            watch(500);
            press(SAVE_NEW);
            let asked = Instant::now();
            let mut minute = None;
            while minute.is_none() && asked.elapsed() < Duration::from_secs(40) {
                worst = worst.max(watch(300));
                minute = crate::clips::list(&root).iter().find_map(|c| crate::clips::duration(&c.path));
            }
            // It has the date it was played (the session began a second into 1970).
            watch(500);
            let dated = crate::clips::list(&root)[0].modified.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
            // Then all of it.
            press(WHOLE);
            press(SAVE_NEW);
            let started = Instant::now();
            let saved = || {
                let all = crate::clips::list(&root);
                all.into_iter().find(|c| crate::clips::duration(&c.path).is_some_and(|d| d > 100.0))
            };
            let mut clip = None;
            while clip.is_none() && started.elapsed() < Duration::from_secs(40) {
                worst = worst.max(watch(300));
                clip = saved();
            }
            let _ = std::io::Write::write_all(
                &mut std::io::stderr(),
                format!("saved 2 minutes in {:?}; slowest answer {worst:?}\n", started.elapsed()).as_bytes(),
            );
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            std::thread::sleep(Duration::from_secs(1));
            let _ = std::fs::remove_dir_all(&root);
            assert_eq!(shots, ["Test"]);
            assert!(minute.is_some_and(|d| (59.0..67.0).contains(&d)), "Clip saved {minute:?}");
            assert!((60..=121).contains(&dated), "dated {dated} s into 1970");
            assert!(clip.is_some(), "nothing was saved");
            assert!(worst < Duration::from_secs(3), "{worst:?} without an answer");
        }
    }
}
