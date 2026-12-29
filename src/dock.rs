//! The taskbar: Start, search, pinned + running apps, weather, status icons
//! and the clock, drawn Windows 11 style over an acrylic blur.
//!
//! Window changes arrive through WinEvent hooks (no polling); a short
//! debounce then rescans the top-level windows. Like the notch, it is a
//! layered window drawn with Direct2D only while something changes.

use std::collections::HashMap;
use std::sync::mpsc::Sender;

use windows::core::{Result, BOOL, BSTR, GUID, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Globalization::{
    GetDateFormatEx, GetTimeFormatEx, DATE_SHORTDATE, ENUM_DATE_FORMATS_FLAGS, TIME_NOSECONDS, TIME_NOTIMEMARKER,
};
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Gdi::{MonitorFromRect, MonitorFromWindow, HMONITOR, MONITOR_DEFAULTTONEAREST};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, TerminateProcess, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::audio::BANDS;
use crate::backdrop::Backdrop;
use crate::config::{self, Config};
use crate::edges::{self, Along, Anchor, Edge};
use crate::gfx::{Align, Color, Fonts, Gfx, Layer, Painter};
use crate::icons::{IconResult, ICON_SIZE};
use crate::intromath::{Part, Pose};
use crate::media::MediaInfo;
use crate::nvml::Gpu;
use crate::shell;
use crate::spring::Spring;
use crate::sysmon::{self, Stats};
use crate::systray::Systray;
use crate::theme;
use crate::weather::Weather;

/// Room above the bar for tooltips (transparent, click-through), or beside
/// it on the left or right edge, where a name runs out sideways.
const TIP_ROOM: f32 = 40.0;
const TIP_SIDE: f32 = 260.0;
const GAP: f32 = 4.0;
const SEARCH_W: f32 = 112.0;
/// The weather widget's icon, left of its text.
const WEATHER_ICON_W: f32 = 36.0;
/// Longest the weather widget's text gets before it's cut short.
const WEATHER_TEXT_MAX: f32 = 120.0;
const CLOCK_W: f32 = 78.0;
const TRAY_W: f32 = 28.0;
const TRAY_ICON_W: f32 = 28.0;
const STATUS_ICON: f32 = 24.0;
/// Room for the battery's charge level ("100%") beside its icon.
const BATTERY_PCT_W: f32 = 32.0;
/// Space between floating islands.
const ISLAND_GAP: f32 = 8.0;
const CHIP_STAT_W: f32 = 48.0;
/// Each graphics card's column on the GPU widget (its load and temperature),
/// and with the card's name over it (`gpu_label = name`).
const CHIP_GPU_W: f32 = 66.0;
const CHIP_GPU_NAMED_W: f32 = 92.0;

/// What the GPU widget's big figure is (`gpu_value`).
#[derive(Clone, Copy, PartialEq)]
pub enum GpuValue {
    Load,
    Memory,
    Power,
}
const CHIP_NET_W: f32 = 84.0;
/// The music widget's album art and the space around it, left of the text.
const MUSIC_LEAD: f32 = 40.0;
/// The play/pause button, right of the text.
const MUSIC_BUTTON: f32 = 34.0;
/// The visualizer's bars, between the text and the button.
const MUSIC_BARS: f32 = 34.0;
/// Shortest and longest the music widget's title gets (it fits the song
/// between these; longer ones are cut short).
const MUSIC_TEXT_MIN: f32 = 48.0;
const MUSIC_TEXT_MAX: f32 = 170.0;
const WIDGETS_BTN_W: f32 = 28.0;
/// Space between widgets on the same side.
const ITEM_GAP: f32 = 2.0;
/// On the top bar: the space between the app's icon and its name, and after
/// the name to the pill's end.
const ACTIVE_NAME_PAD: f32 = 12.0;
/// The longest app name the top bar shows before it's cut short.
const ACTIVE_NAME_MAX: f32 = 260.0;
/// The desktops widget's dots, and the longer one for the desktop you're on.
const DESK_DOT: f32 = 6.0;
const DESK_CURRENT_W: f32 = 16.0;
const DESK_DOT_GAP: f32 = 4.0;

/// The desktops widget's numbered boxes (`desktops_style = numbers`).
const DESK_NUM_W: f32 = 18.0;
const DESK_NUM_GAP: f32 = 3.0;

/// How long things are along an upright taskbar (on the left or right
/// edge), where they're stacked and as wide as the bar: the clock (the time
/// over a short date), the weather (its icon over the temperature), the
/// music widget (the album art over the play button), and the stats (a
/// label over a figure).
const CLOCK_V: f32 = 40.0;
const WEATHER_V: f32 = 48.0;
const MUSIC_V: f32 = 66.0;
const CHIP_STAT_V: f32 = 36.0;
const CHIP_LANG_V: f32 = 28.0;

/// How wide the desktops widget's numbered boxes are for `n` desktops.
fn desk_nums_w(n: usize) -> f32 {
    let n = n.max(1) as f32;
    n * DESK_NUM_W + (n - 1.0) * DESK_NUM_GAP
}

/// How wide the desktops widget's dots are for `n` desktops.
fn desk_dots_w(n: usize) -> f32 {
    let n = n.max(1) as f32;
    DESK_CURRENT_W + (n - 1.0) * DESK_DOT + (n - 1.0) * DESK_DOT_GAP
}

const PKEY_APP_USER_MODEL_ID: windows::Win32::Foundation::PROPERTYKEY =
    windows::Win32::Foundation::PROPERTYKEY { fmtid: GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3), pid: 5 };

/// Apps and widgets sliding over to their new places as one is dragged:
/// quick, and only just short of overshooting.
const SLIDE_STIFFNESS: f32 = 700.0;
const SLIDE_DAMPING: f32 = 50.0;
/// How far the dragged app or widget lifts off the bar.
const LIFT: f32 = 3.0;

/// Where the apps (by id) and the widgets are drawn along the bar.
type Places = (Vec<(String, f32)>, Vec<(Chip, f32)>);

pub struct DockApp {
    /// An .exe path, or `shell:AppsFolder\<AppUserModelID>` for Store apps.
    pub id: String,
    pub pinned: bool,
    /// Top-level windows, front-most first.
    pub windows: Vec<HWND>,
    presence: Spring,
    mag: Spring,
    bounce: Spring,
    /// A dip as a window of it is minimised into it (and a small hop as one
    /// comes back out).
    dip: Spring,
    /// How far it's drawn from its place, easing to 0: it slides over when
    /// the apps are reordered.
    slide: Spring,
}

impl DockApp {
    fn new(id: String, pinned: bool) -> Self {
        Self {
            id,
            pinned,
            windows: Vec::new(),
            presence: Spring::new(0.0, 380.0, 30.0),
            mag: Spring::new(0.0, 520.0, 34.0),
            bounce: Spring::new(0.0, 260.0, 9.0),
            dip: Spring::new(0.0, 320.0, 15.0),
            slide: Spring::new(0.0, SLIDE_STIFFNESS, SLIDE_DAMPING),
        }
    }
}

#[derive(Default)]
struct Icon {
    pixels: Option<Vec<u8>>,
    /// The pixels are a plain stand-in (see `IconResult::stand_in`).
    stand_in: bool,
    generation: u32,
    /// Bitmaps already shrunk to the pixel sizes in use: (px, bitmap).
    bitmaps: Vec<(u32, ID2D1Bitmap)>,
}

impl Icon {
    /// The icon at exactly `px` pixels square (made on first use).
    fn at(&mut self, gfx: &Gfx, px: u32) -> Option<ID2D1Bitmap> {
        let px = px.clamp(8, ICON_SIZE);
        if self.generation != gfx.generation {
            self.bitmaps.clear();
            self.generation = gfx.generation;
        }
        if let Some((_, b)) = self.bitmaps.iter().find(|(s, _)| *s == px) {
            return Some(b.clone());
        }
        let n = ICON_SIZE as usize;
        let small = crate::gfx::shrink(self.pixels.as_ref()?, n, n, px as usize, px as usize);
        let b = gfx.bitmap(px, px, &small).ok()?;
        if self.bitmaps.len() >= 24 {
            self.bitmaps.remove(0);
        }
        self.bitmaps.push((px, b.clone()));
        Some(b)
    }
}

/// Small live widgets on the taskbar.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Chip {
    Weather,
    Music,
    Cpu,
    Ram,
    Gpu,
    Net,
    /// The button that opens the widgets panel.
    Widgets,
    /// A dot per virtual desktop, the one you're on lit (opens Task View).
    Desktops,
    /// The keyboard language ("ENG"); a click switches to the next one.
    Lang,
}

impl Chip {
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name.trim().to_ascii_lowercase().as_str() {
            "weather" => Chip::Weather,
            "music" => Chip::Music,
            "cpu" => Chip::Cpu,
            "ram" | "memory" => Chip::Ram,
            "gpu" => Chip::Gpu,
            "net" | "network" => Chip::Net,
            "widgets" => Chip::Widgets,
            "desktops" | "desktop" => Chip::Desktops,
            "lang" | "language" => Chip::Lang,
            _ => return None,
        })
    }
}

impl Chip {
    /// Its name in `taskbar_left` / `taskbar_right`.
    pub fn name(self) -> &'static str {
        match self {
            Chip::Weather => "weather",
            Chip::Music => "music",
            Chip::Cpu => "cpu",
            Chip::Ram => "ram",
            Chip::Gpu => "gpu",
            Chip::Net => "net",
            Chip::Widgets => "widgets",
            Chip::Desktops => "desktops",
            Chip::Lang => "lang",
        }
    }

    /// What pointing at it is.
    fn hot(self) -> Hot {
        match self {
            Chip::Weather => Hot::Weather,
            Chip::Widgets => Hot::Widgets,
            c => Hot::Chip(c),
        }
    }
}

impl Hot {
    /// The widget this is (or is part of), if it's one.
    fn chip(self) -> Option<Chip> {
        match self {
            Hot::Weather => Some(Chip::Weather),
            Hot::Widgets => Some(Chip::Widgets),
            Hot::MusicToggle => Some(Chip::Music),
            Hot::Chip(c) => Some(c),
            _ => None,
        }
    }
}

/// "weather, cpu" -> the widgets, in that order (unknown names and repeats ignored).
fn parse_chips(list: &str) -> Vec<Chip> {
    let mut out = Vec::new();
    for name in list.split(',') {
        if let Some(c) = Chip::parse(name) {
            if !out.contains(&c) {
                out.push(c);
            }
        }
    }
    out
}

/// What the taskbar widgets show.
pub struct WidgetData<'a> {
    pub stats: &'a Stats,
    /// Each graphics card's own readings (the GPU widget shows one column each).
    pub gpus: &'a [Gpu],
    /// The first shown card's place among all of them (0 unless `gpu_cards`
    /// picks a later one), so "GPU 2" stays GPU 2 shown alone.
    pub gpu_first: usize,
    /// How many virtual desktops there are, and which one you're on.
    pub desks: (usize, usize),
    pub media: Option<&'a MediaInfo>,
    pub art: Option<ID2D1Bitmap>,
    /// The music visualizer's bands and colour, if the music widget shows it.
    pub bars: Option<([f32; BANDS], Color)>,
}

/// Things on the taskbar you can point at.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Hot {
    Start,
    Search,
    Weather,
    /// The button that opens the widgets panel.
    Widgets,
    /// A small widget (opens the panel).
    Chip(Chip),
    /// The play/pause button on the music widget.
    MusicToggle,
    App(usize),
    Tray,
    /// A notification-area icon (index into the systray's icons).
    TrayIcon(usize),
    Status,
    Clock,
}

/// Live system state shown on the right of the taskbar.
#[derive(Clone, Copy, Default)]
pub struct Status {
    /// How the network looks (see `netstate`); None until it's been read.
    pub net: Option<crate::netstate::Icon>,
    pub volume: f32,
    pub muted: bool,
    pub battery: Option<(u8, bool)>,
}

/// A stretch along the bar: `x` from its start and `w` long (across a
/// lying taskbar; down an upright one, on the left or right edge).
#[derive(Clone, Copy, Default)]
struct Span {
    x: f32,
    w: f32,
}

impl Span {
    fn contains(&self, x: f32) -> bool {
        x >= self.x && x < self.x + self.w
    }
    fn centre(&self) -> f32 {
        self.x + self.w / 2.0
    }
}

/// Last frame's layout, in layout units relative to the window. Spans run
/// along the bar; `c0` to `c1` is the bar across it (its top and bottom on a
/// lying taskbar, its left and right on an upright one).
#[derive(Default)]
struct Geo {
    c0: f32,
    c1: f32,
    start: Span,
    search: Option<Span>,
    apps: Vec<Span>,
    /// The ^ button, when some icons are hidden under it.
    tray: Option<Span>,
    tray_icons: Vec<(usize, Span)>,
    /// Widgets on the left and right sides, in screen order.
    left: Vec<(Chip, Span)>,
    right: Vec<(Chip, Span)>,
    status: Span,
    clock: Span,
    /// Rounded panels (from, to along the bar) that get a blur behind them.
    islands: Vec<(f32, f32)>,
}

pub struct Dock {
    pub hwnd: HWND,
    pub trigger: HWND,
    layer: Layer,
    backdrops: Vec<Backdrop>,
    pub apps: Vec<DockApp>,
    icons: HashMap<String, Icon>,
    names: HashMap<String, String>,
    /// What each Start menu entry or shortcut (by lowercased id) stands for,
    /// to put its program's windows under its pin.
    links: HashMap<String, PinLink>,
    icon_tx: Sender<String>,
    pid_paths: HashMap<u32, String>,

    pub enabled: bool,
    /// Logically on (enabled and nothing fullscreen).
    pub shown: bool,
    /// What the app asked for (false while something is fullscreen).
    wanted: bool,
    /// Start sits alone on its own island at the far left.
    start_left: bool,
    /// The window is on screen (auto-hide hides it once faded out).
    window_visible: bool,
    autohide: bool,
    hide_taskbar: bool,
    pub reveal: Spring,
    /// The music widget's width, easing to fit each song.
    music_w: Spring,
    /// The song (title, artist) and the weather (temperature, description)
    /// last measured, with their text's width, so it's measured once per
    /// change rather than every frame.
    music_text: Option<(String, String, f32)>,
    weather_text: Option<(String, String, f32)>,
    reserved: bool,
    reserve_slot: Option<RECT>,

    // Appearance.
    full: bool,
    left: bool,
    bar_h: f32,
    margin: f32,
    padding: f32,
    tile: f32,
    radius: f32,
    icon: f32,
    magnify: f32,
    acrylic: bool,
    opacity: f32,
    show_search: bool,
    show_status: bool,
    battery_percent: bool,
    show_clock: bool,
    show_weather: bool,
    show_tray: bool,
    left_cfg: Vec<Chip>,
    /// The GPU widget: the temperature over each card's figure, what that
    /// figure is, and the card's name rather than its number.
    gpu_temp: bool,
    gpu_value: GpuValue,
    gpu_names: bool,
    /// The desktops widget as numbered boxes rather than dots.
    desk_numbers: bool,
    right_cfg: Vec<Chip>,

    k: f32,
    monitor: RECT,
    /// The edge of the screen it's on.
    edge: Edge,
    /// The outer side of the taskbar's area (screen pixels, across the bar):
    /// the screen's edge, or the inner side of whatever else is on it.
    line: i32,
    /// Where along its edge it runs (screen pixels): left to right, or top
    /// to bottom on the left and right edges.
    span: (i32, i32),

    geo: Geo,
    /// Where the pointer is along the bar.
    hover_at: Option<f32>,
    pub hovered: Option<Hot>,
    /// What was last pressed, while the pointer stays on it: its name and its
    /// previews stay away until the pointer moves to something else (as on
    /// Windows' taskbar), so they don't pop back up over a window coming out.
    pub quiet: Option<Hot>,
    /// What was pressed, and where along the bar (window pixels).
    pressed: Option<(Hot, i32)>,
    /// The app being dragged to a new place.
    dragging: Option<usize>,
    /// The widget being dragged to a new place (on its side or the other).
    drag_chip: Option<Chip>,
    /// The widgets were moved here, for the config to keep.
    chips_changed: bool,
    /// Where on the dragged app or widget the pointer took hold of it.
    grab: f32,
    /// Each widget's slide (as `DockApp::slide`), by `Chip as usize`.
    chip_slide: [Spring; 8],
    /// Where the apps (by id) and widgets were drawn just before they were
    /// moved, until the next layout turns that into their slides.
    pending_slides: Option<Places>,
    tracking: bool,
    /// A pop-up from the taskbar (Start menu, tray flyout) is open, so
    /// auto-hide keeps it in view.
    held: bool,
    pub foreground: HWND,
    pub dirty: bool,
    /// Only the music widget's bars moved since the last frame (see `render_bars`).
    pub bars_dirty: bool,
    /// Last frame's window rect in screen pixels.
    pub screen: RECT,
    /// A taskbar on another screen than the main one: Start, search, apps
    /// and the clock, without the widgets, tray and status icons.
    pub secondary: bool,
    /// Shows only the windows on its own screen (and the pinned apps).
    own_screen: bool,
    /// Floating style that turns into a full-width bar while a window is
    /// maximised on this screen (`taskbar_auto_full`).
    auto_full: bool,
    /// A window is maximised on this screen right now.
    maxed: bool,
    /// What the config says before the auto switch: style, gap, corners.
    base_full: bool,
    base_margin: f32,
    base_radius: f32,
    base_acrylic: bool,
    /// Other screens' bars show only what's running there, not the pins
    /// (`taskbar_screen_pins`).
    hide_pins: bool,
    /// A fullscreen app is in front on this taskbar's screen (only tracked
    /// for the other screens' taskbars; the main one follows the notch).
    pub fullscreen: bool,
    /// The pinned apps changed here, for the other screens' taskbars to follow.
    pins_changed: bool,
    /// The top bar around the notch (`top_bar`), not a taskbar: two pills
    /// along the top, the app in front on the left (its only "app"), the
    /// tray, status icons and clock on the right. No Start, search or pins.
    pub top_bar: bool,
    /// The main taskbar with the top bar on: the clock, tray and status
    /// icons are up in the top bar, so they're left out here.
    status_up: bool,
    /// A stretch along the bar kept clear for the notch, in screen pixels
    /// along the edge, when the notch sits in this bar's row (the top bar
    /// merged with a taskbar at the top).
    notch_gap: Option<(i32, i32)>,
    /// The top bar's app name, with its measured width (once per change).
    active_text: Option<(String, f32)>,
}

fn pinned_path() -> std::path::PathBuf {
    config::dir().join("pinned.txt")
}

fn load_pinned() -> Vec<String> {
    match std::fs::read_to_string(pinned_path()) {
        Ok(t) => {
            let mut list: Vec<String> = t.lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect();
            // A program pinned by its path in a version folder that has since
            // updated (Discord's app-1.0.x): the pin follows the newest one.
            let mut moved = false;
            for id in &mut list {
                if let Some(newer) = newest_install(id) {
                    config::log(&format!("dock: pin {id} now points at its newer install {newer}"));
                    *id = newer;
                    moved = true;
                }
            }
            if moved {
                let _ = std::fs::write(pinned_path(), list.join("\r\n") + "\r\n");
            }
            list
        }
        Err(_) => {
            let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
            vec![format!("{windir}\\explorer.exe")]
        }
    }
}

unsafe extern "system" fn collect_windows(h: HWND, out: LPARAM) -> BOOL {
    (*(out.0 as *mut Vec<HWND>)).push(h);
    true.into()
}

/// The reasons DWM has hidden window `h` (0 if it hasn't).
pub(crate) fn cloaked_by(h: HWND) -> u32 {
    let mut cloaked = 0u32;
    let ok = unsafe { DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut _, 4).is_ok() };
    if ok {
        cloaked
    } else {
        0
    }
}

/// Whether a window belongs on the taskbar, the same way Windows decides.
pub fn is_app_window(h: HWND, own_pid: u32) -> bool {
    app_window(h, own_pid, false)
}

/// Like `is_app_window`, but also true for the windows of the other virtual
/// desktops (Windows hides those from the desktop you're on).
pub fn is_app_window_any_desktop(h: HWND, own_pid: u32) -> bool {
    app_window(h, own_pid, true)
}

fn app_window(h: HWND, own_pid: u32, any_desktop: bool) -> bool {
    unsafe {
        if !IsWindowVisible(h).as_bool() {
            return false;
        }
        if GetWindow(h, GW_OWNER).is_ok_and(|o| !o.is_invalid()) {
            return false;
        }
        let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
        if ex & WS_EX_TOOLWINDOW.0 != 0 && ex & WS_EX_APPWINDOW.0 == 0 {
            return false;
        }
        // DWM_CLOAKED_SHELL (2) is how a window on another desktop is hidden.
        let cloaked = cloaked_by(h) & if any_desktop { !2 } else { !0 };
        if GetWindowTextLengthW(h) == 0 || cloaked != 0 {
            return false;
        }
        let class = window_class(h);
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut pid));
        // Cascade's own settings and snip editor windows are normal app
        // windows, and so is the progress of a copy or zip started on the desktop
        // (it's Files', see `own_app_of`).
        if pid == own_pid && !matches!(class.as_str(), "CascadeSettings" | "CascadeSnipEditor") && !is_progress(h) {
            return false;
        }
        !matches!(class.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd")
    }
}

pub fn process_path(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(h);
        ok.ok()?;
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

/// The process behind window `h`. A Store app's frame belongs to
/// ApplicationFrameHost, which hosts every Store app's frame, so that one
/// answers with the app inside it instead.
pub(crate) fn app_pid(h: HWND) -> Option<u32> {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    if pid == 0 {
        return None;
    }
    if !process_path(pid).is_some_and(|p| p.to_ascii_lowercase().ends_with("\\applicationframehost.exe")) {
        return Some(pid);
    }
    let mut found: (u32, u32) = (pid, 0);
    unsafe extern "system" fn child(c: HWND, lp: LPARAM) -> BOOL {
        let found = &mut *(lp.0 as *mut (u32, u32));
        let mut pid = 0u32;
        GetWindowThreadProcessId(c, Some(&mut pid));
        if pid != 0 && pid != found.0 {
            found.1 = pid;
            return BOOL(0);
        }
        BOOL(1)
    }
    unsafe {
        let _ = EnumChildWindows(Some(h), Some(child), LPARAM(&mut found as *mut _ as isize));
    }
    (found.1 != 0).then_some(found.1)
}

/// What to call the app that owns `h`: its description (as the file's
/// properties give it), or else the exe's name.
pub fn window_app_name(h: HWND) -> String {
    let Some(path) = app_pid(h).and_then(process_path) else { return "App".into() };
    crate::icons::exe_description(&path).unwrap_or_else(|| {
        let file = path.rsplit(['\\', '/']).next().unwrap_or(&path);
        file.trim_end_matches(".exe").trim_end_matches(".EXE").to_string()
    })
}

/// The id the dock uses for the app that owns `h`: the exe path, or
/// `shell:AppsFolder\<AppUserModelID>` for Store apps.
pub fn window_app_id(h: HWND) -> Option<String> {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    let path = process_path(pid)?;
    if path.to_ascii_lowercase().ends_with("\\applicationframehost.exe") {
        app_user_model_id(h).map(|a| format!("shell:AppsFolder\\{a}"))
    } else {
        Some(own_app_of(h, &path).unwrap_or(path))
    }
}

/// What a pinned Start menu entry or shortcut stands for (lowercased): the
/// app id it gives its program, and the program it starts.
#[derive(Default, Clone, PartialEq, Debug)]
pub struct PinLink {
    pub app_id: Option<String>,
    pub target: Option<String>,
}

/// Whether program `path` is the app that launcher `target` starts: it's in
/// the launcher's folder or below, and named after that folder or the folder
/// after it (`opera.exe` under `Opera\launcher.exe`, `Discord.exe` under
/// `Discord\Update.exe`, `opera.exe` under `Opera GX\launcher.exe`, Steam's
/// window `steamwebhelper.exe` under `Steam\steam.exe`). Never for programs
/// in Windows' own folder, where everything shares one, nor for the games in
/// a Steam library. Both lowercased.
fn same_install(target: &str, path: &str) -> bool {
    let (Some((dir, _)), Some((pdir, file))) = (target.rsplit_once('\\'), path.rsplit_once('\\')) else {
        return false;
    };
    if pdir != dir && !pdir.strip_prefix(dir).is_some_and(|rest| rest.starts_with('\\')) {
        return false;
    }
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into()).to_lowercase();
    if dir == windir || dir.strip_prefix(&windir).is_some_and(|rest| rest.starts_with('\\')) {
        return false;
    }
    if format!("{}\\", &pdir[dir.len()..]).contains("\\steamapps\\") {
        return false;
    }
    let Some(stem) = file.strip_suffix(".exe").filter(|s| s.len() >= 3) else { return false };
    let folder: String = dir.rsplit('\\').next().unwrap_or("").chars().filter(|c| !c.is_whitespace()).collect();
    folder.starts_with(stem) || (folder.len() >= 4 && stem.starts_with(&folder))
}

/// Whether `seg`, one folder of a path, is named after a version of the
/// program in it: Discord's `app-1.0.9218` (and every Squirrel/Electron
/// app's), Opera's `124.0.5705.42`, `v2.3`, `1.2.3-beta.1`. Lowercased.
fn is_version_dir(seg: &str) -> bool {
    let s = seg.strip_prefix("app-").or_else(|| seg.strip_prefix('v')).unwrap_or(seg);
    let core = s.split(['-', '+']).next().unwrap_or("");
    core.contains('.')
        && core.starts_with(|c: char| c.is_ascii_digit())
        && core.ends_with(|c: char| c.is_ascii_digit())
        && core.chars().all(|c| c.is_ascii_digit() || c == '.')
}

/// `path` with each folder named after a version (`is_version_dir`) as `*`,
/// so every version of a program reads the same: Discord's
/// `discord\app-1.0.9218\discord.exe` and, after it updates,
/// `discord\app-1.0.9219\discord.exe` are both `discord\*\discord.exe`.
/// The file's own name is kept. Lowercased.
fn versionless(path: &str) -> String {
    let parts: Vec<&str> = path.split('\\').collect();
    let last = parts.len().saturating_sub(1);
    let parts: Vec<&str> =
        parts.iter().enumerate().map(|(i, p)| if i > 0 && i < last && is_version_dir(p) { "*" } else { p }).collect();
    parts.join("\\")
}

/// Whether `a` and `b` are the same program, maybe different versions of it
/// (see `versionless`). Both lowercased.
fn same_program(a: &str, b: &str) -> bool {
    a == b || versionless(a) == versionless(b)
}

/// The numbers of `path`'s version folders, to tell which of two installs
/// of a program is newer (`app-1.0.9219` beats `app-1.0.9218`, and
/// `1.10` beats `1.9`). Lowercased.
fn version_key(path: &str) -> Vec<Vec<u64>> {
    let parts: Vec<&str> = path.split('\\').collect();
    let last = parts.len().saturating_sub(1);
    parts[..last]
        .iter()
        .filter(|p| is_version_dir(p))
        .map(|p| {
            let s = p.strip_prefix("app-").or_else(|| p.strip_prefix('v')).unwrap_or(p);
            s.split(['-', '+']).next().unwrap_or("").split('.').map(|n| n.parse().unwrap_or(0)).collect()
        })
        .collect()
}

/// Whether an app id is a program's path (what pinning a running app pins),
/// not a Start entry, a shortcut or one of Cascade's own apps.
fn is_program_path(id: &str) -> bool {
    (id.get(1..3) == Some(":\\") || id.starts_with("\\\\")) && id.to_ascii_lowercase().ends_with(".exe")
}

/// The newest installed version of the program at `path`, when that's not
/// `path` itself: a program pinned from its running window is pinned by its
/// path, and an app that updates into a new version folder (Discord's
/// `app-1.0.9219` beside `app-1.0.9218`, which Squirrel keeps for a while,
/// then deletes) leaves that pin starting the old version, or nothing.
/// Looks beside the last version folder in `path` for others holding the
/// same program.
fn newest_install(path: &str) -> Option<String> {
    if !is_program_path(path) {
        return None;
    }
    let parts: Vec<&str> = path.split('\\').collect();
    let last = parts.len() - 1;
    let k = (1..last).rev().find(|&i| is_version_dir(&parts[i].to_ascii_lowercase()))?;
    let parent = parts[..k].join("\\");
    let rest = parts[k + 1..].join("\\");
    let mut best: Option<(Vec<Vec<u64>>, String)> =
        std::path::Path::new(path).is_file().then(|| (version_key(&path.to_ascii_lowercase()), path.to_string()));
    for e in std::fs::read_dir(&parent).ok()?.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if !is_version_dir(&name.to_ascii_lowercase()) || !e.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let candidate = format!("{parent}\\{name}\\{rest}");
        if !std::path::Path::new(&candidate).is_file() {
            continue;
        }
        let key = version_key(&candidate.to_ascii_lowercase());
        if best.as_ref().is_none_or(|(b, _)| key > *b) {
            best = Some((key, candidate));
        }
    }
    best.map(|(_, p)| p).filter(|p| !p.eq_ignore_ascii_case(path))
}

/// The class of Windows' copy, move and delete progress window (the one
/// `IFileOperation`, a shell "paste" or a drop puts up). Windows opens it in
/// the process that asked for the copy, so a copy in Files is a window of
/// Cascade.exe with no app id of its own.
const PROGRESS_CLASS: &str = "OperationStatusWindow";

/// `h`'s window class.
fn window_class(h: HWND) -> String {
    let mut class = [0u16; 64];
    let n = unsafe { GetClassNameW(h, &mut class) } as usize;
    String::from_utf16_lossy(&class[..n])
}

/// A progress box for files: Windows' copy one, or Cascade's zip one.
fn is_progress(h: HWND) -> bool {
    window_class(h) == PROGRESS_CLASS || !unsafe { GetPropW(h, crate::archive::PROGRESS_PROP) }.is_invalid()
}

/// One of Cascade's own apps (Files, Photos...) as its own app, not "Cascade".
fn own_app_of(h: HWND, path: &str) -> Option<String> {
    let own = std::env::current_exe().ok()?;
    if !own.to_string_lossy().eq_ignore_ascii_case(path) {
        return None;
    }
    if let Some(aumid) = app_user_model_id(h).filter(|a| crate::appwin::own_app(a).is_some()) {
        return Some(crate::appwin::own_app_id(&aumid));
    }
    // A copy, move, delete or zip's progress is Files', wherever in Cascade it was
    // started (Files, the desktop), as Explorer's is File Explorer's.
    is_progress(h).then(|| crate::appwin::own_app_id("Cascade.Files"))
}

pub(crate) fn app_user_model_id(h: HWND) -> Option<String> {
    unsafe {
        let store: IPropertyStore = SHGetPropertyStoreForWindow(h).ok()?;
        let value = store.GetValue(&PKEY_APP_USER_MODEL_ID).ok()?;
        let s = BSTR::try_from(&value).ok()?.to_string();
        (!s.is_empty()).then_some(s)
    }
}

pub fn focus_window(h: HWND) {
    focus_window_from(h, None);
}

/// Brings `h` to the front. A minimised one clicked in the taskbar (its
/// `button`) grows out of the button first and is restored where it lands
/// (`minanim::restore_from`); without a button it's restored at once.
pub fn focus_window_from(h: HWND, button: Option<RECT>) {
    let minimised = unsafe { IsIconic(h).as_bool() };
    if let Some(button) = button.filter(|_| minimised) {
        if crate::minanim::restore_from(h, button, restore_and_focus) {
            return;
        }
    }
    restore_and_focus(h);
}

/// Restores `h` if it's minimised and brings it to the front.
fn restore_and_focus(h: HWND) {
    unsafe {
        if IsIconic(h).as_bool() {
            let _ = ShowWindow(h, SW_RESTORE);
            // Some windows are slow to take it or ignore it (the click then
            // seems to do nothing): ask the way the title bar's own button does,
            // and as a last resort the way Alt+Tab does.
            if IsIconic(h).as_bool() {
                let _ = OpenIcon(h);
            }
            if IsIconic(h).as_bool() {
                let mut res = 0usize;
                let _ = SendMessageTimeoutW(
                    h,
                    WM_SYSCOMMAND,
                    WPARAM(SC_RESTORE as usize),
                    LPARAM(0),
                    SMTO_ABORTIFHUNG,
                    300,
                    Some(&mut res),
                );
            }
        }
        let _ = SetForegroundWindow(h);
        // Windows' foreground lock can turn that down (a click that took a
        // moment to handle, focus stolen in between): Alt+Tab's own way in
        // isn't subject to it.
        if GetForegroundWindow() != h {
            SwitchToThisWindow(h, true);
        }
        // Windows won't let us bring an admin app to the front (or restore
        // it); the admin helper, if it's on, can.
        if GetForegroundWindow() != h || IsIconic(h).as_bool() {
            crate::helper::request_focus(h);
        }
    }
}

/// The clock for an upright taskbar: the time without AM or PM, over the
/// day and month ("14:05" over "1 Dec").
fn clock_text_short() -> (String, String) {
    let mut t = [0u16; 64];
    let mut d = [0u16; 64];
    unsafe {
        let nt =
            GetTimeFormatEx(PCWSTR::null(), TIME_NOSECONDS | TIME_NOTIMEMARKER, None, PCWSTR::null(), Some(&mut t));
        let nd = GetDateFormatEx(
            PCWSTR::null(),
            ENUM_DATE_FORMATS_FLAGS(0),
            None,
            windows::core::w!("d MMM"),
            Some(&mut d),
            PCWSTR::null(),
        );
        let s = |b: &[u16], n: i32| String::from_utf16_lossy(&b[..(n.max(1) - 1) as usize]);
        (s(&t, nt), s(&d, nd))
    }
}

fn clock_text() -> (String, String) {
    let mut t = [0u16; 64];
    let mut d = [0u16; 64];
    unsafe {
        let nt = GetTimeFormatEx(PCWSTR::null(), TIME_NOSECONDS, None, PCWSTR::null(), Some(&mut t));
        let nd = GetDateFormatEx(PCWSTR::null(), DATE_SHORTDATE, None, PCWSTR::null(), Some(&mut d), PCWSTR::null());
        let s = |b: &[u16], n: i32| String::from_utf16_lossy(&b[..(n.max(1) - 1) as usize]);
        (s(&t, nt), s(&d, nd))
    }
}

/// The Windows 11 logo: four equal, flat, square panes with a thin cross
/// between them, in the blue that fades from light (top left) to deep (bottom
/// right). `size` is the width of the whole mark.
pub fn start_logo(p: &Painter, cx: f32, cy: f32, size: f32, alpha: f32) {
    let g = size * 0.055;
    let q = (size - g) / 2.0;
    let (light, deep) = ([0.40, 0.78, 1.0], [0.0, 0.42, 0.88]);
    const STRIPS: usize = 8;
    for (left, top) in [(true, true), (false, true), (true, false), (false, false)] {
        let x = if left { cx - g / 2.0 - q } else { cx + g / 2.0 };
        let y = if top { cy - g / 2.0 - q } else { cy + g / 2.0 };
        // The fade runs diagonally; each pane is a few strips of it.
        let u = if left { 0.0 } else { 1.0 };
        for i in 0..STRIPS {
            let v = (if top { 0.0 } else { 1.0 }) + (i as f32 + 0.5) / STRIPS as f32;
            let t = ((u + v / 2.0) / 2.0).clamp(0.0, 1.0);
            let c: [f32; 3] = std::array::from_fn(|k| light[k] + (deep[k] - light[k]) * t);
            let (sy, sh) = (y + q * i as f32 / STRIPS as f32, q / STRIPS as f32 + 0.5);
            p.rrect(x, sy, q, sh.min(y + q - sy), 0.0, Color(c[0], c[1], c[2], alpha));
        }
    }
}

/// How wide a widget is, or None if it has nothing to show right now. The
/// music and weather widgets fit what they show (`music` and `weather`), and
/// the GPU widget has a column for each of the `gpus` graphics cards.
/// `gpu_col` is one card's column.
/// The language button's width.
const CHIP_LANG_W: f32 = 44.0;

fn chip_width(
    c: Chip,
    music: Option<f32>,
    weather: Option<f32>,
    gpus: usize,
    gpu_col: f32,
    desks: usize,
    desk_numbers: bool,
) -> Option<f32> {
    match c {
        Chip::Weather => weather,
        Chip::Music => music,
        Chip::Net => Some(CHIP_NET_W),
        Chip::Widgets => Some(WIDGETS_BTN_W),
        // Only with more than one desktop.
        Chip::Desktops if desk_numbers => (desks > 1).then(|| desk_nums_w(desks) + 16.0),
        Chip::Desktops => (desks > 1).then(|| desk_dots_w(desks) + 16.0),
        // Only with more than one keyboard layout.
        Chip::Lang => (crate::lang::layouts().len() > 1).then_some(CHIP_LANG_W),
        Chip::Gpu if gpus > 0 => Some(gpu_col * gpus as f32),
        Chip::Cpu | Chip::Ram | Chip::Gpu => Some(CHIP_STAT_W),
    }
}

/// How long widget `c` is along an upright taskbar (`chip_width` on a
/// lying one); `music` and `weather` only say whether there's anything to show.
fn chip_len_v(c: Chip, music: bool, weather: bool, gpus: usize, desks: usize, desk_numbers: bool) -> Option<f32> {
    match c {
        Chip::Weather => weather.then_some(WEATHER_V),
        Chip::Music => music.then_some(MUSIC_V),
        Chip::Net => Some(CHIP_STAT_V),
        Chip::Widgets => Some(WIDGETS_BTN_W),
        Chip::Desktops if desk_numbers => (desks > 1).then(|| desk_nums_w(desks) + 16.0),
        Chip::Desktops => (desks > 1).then(|| desk_dots_w(desks) + 16.0),
        Chip::Lang => (crate::lang::layouts().len() > 1).then_some(CHIP_LANG_V),
        Chip::Gpu if gpus > 0 => Some(CHIP_STAT_V * gpus as f32),
        Chip::Cpu | Chip::Ram | Chip::Gpu => Some(CHIP_STAT_V),
    }
}

/// A network speed short enough for an upright taskbar ("850K", "1.2M").
fn short_speed(bytes_per_s: f64) -> String {
    let kb = bytes_per_s / 1024.0;
    if kb < 1000.0 {
        format!("{kb:.0}K")
    } else {
        format!("{:.1}M", kb / 1024.0)
    }
}

impl Dock {
    pub fn new(hwnd: HWND, trigger: HWND, icon_tx: Sender<String>, backdrops: Vec<Backdrop>) -> Self {
        let mut d = Self {
            hwnd,
            trigger,
            layer: Layer::default(),
            backdrops,
            apps: Vec::new(),
            icons: HashMap::new(),
            names: HashMap::new(),
            links: HashMap::new(),
            icon_tx,
            pid_paths: HashMap::new(),
            enabled: false,
            shown: false,
            wanted: true,
            start_left: false,
            window_visible: false,
            autohide: false,
            hide_taskbar: false,
            reveal: Spring::new(0.0, 300.0, 30.0),
            music_w: Spring::new(0.0, 300.0, 34.0),
            music_text: None,
            weather_text: None,
            reserved: false,
            reserve_slot: None,
            full: true,
            left: false,
            bar_h: 48.0,
            margin: 8.0,
            padding: 6.0,
            tile: 6.0,
            radius: 8.0,
            icon: 24.0,
            magnify: 0.0,
            acrylic: true,
            opacity: 0.55,
            show_search: true,
            show_status: true,
            battery_percent: false,
            show_clock: true,
            show_weather: true,
            show_tray: true,
            left_cfg: Vec::new(),
            gpu_temp: true,
            gpu_value: GpuValue::Load,
            gpu_names: false,
            desk_numbers: false,
            right_cfg: Vec::new(),
            k: 1.0,
            monitor: RECT::default(),
            edge: Edge::Bottom,
            line: 0,
            span: (0, 0),
            geo: Geo::default(),
            hover_at: None,
            hovered: None,
            quiet: None,
            pressed: None,
            dragging: None,
            drag_chip: None,
            chips_changed: false,
            grab: 0.0,
            chip_slide: [Spring::new(0.0, SLIDE_STIFFNESS, SLIDE_DAMPING); 8],
            pending_slides: None,
            tracking: false,
            held: false,
            foreground: HWND::default(),
            dirty: true,
            bars_dirty: false,
            screen: RECT::default(),
            secondary: false,
            own_screen: false,
            auto_full: false,
            maxed: false,
            base_full: true,
            base_margin: 0.0,
            base_radius: 0.0,
            base_acrylic: false,
            hide_pins: false,
            fullscreen: false,
            pins_changed: false,
            top_bar: false,
            status_up: false,
            notch_gap: None,
            active_text: None,
        };
        for id in load_pinned() {
            let mut app = DockApp::new(id, true);
            app.presence.snap(1.0);
            d.request_icon(&app.id);
            d.apps.push(app);
        }
        d
    }

    /// A taskbar for another screen (see `secondary`).
    pub fn new_secondary(hwnd: HWND, trigger: HWND, icon_tx: Sender<String>, backdrops: Vec<Backdrop>) -> Self {
        let mut d = Self::new(hwnd, trigger, icon_tx, backdrops);
        d.secondary = true;
        d
    }

    /// The top bar around the notch (see `top_bar`): no pinned apps, only
    /// the one in front.
    pub fn new_top_bar(hwnd: HWND, trigger: HWND, icon_tx: Sender<String>, backdrops: Vec<Backdrop>) -> Self {
        let mut d = Self::new(hwnd, trigger, icon_tx, backdrops);
        d.top_bar = true;
        d.apps.clear();
        d
    }

    pub fn is(&self, h: HWND) -> bool {
        h == self.hwnd || h == self.trigger
    }

    /// Keeps `gap` (screen pixels along the edge, or none) clear for the
    /// notch, which sits in this bar's row.
    pub fn set_notch_gap(&mut self, gap: Option<(i32, i32)>) {
        if gap != self.notch_gap {
            self.notch_gap = gap;
            self.dirty = true;
        }
    }

    /// The outer side of the bar's strip (screen pixels across the edge):
    /// where the notch starts when it sits in this bar's row.
    pub fn outer_line(&self) -> i32 {
        self.line
    }

    /// How deep the bar's row is (screen pixels): the gap to the edge and
    /// the bar, so the notch in it can end where the bar does.
    pub fn row_depth(&self) -> i32 {
        ((self.margin + self.bar_h) * self.k).round() as i32
    }

    /// Always on screen (not auto-hiding).
    pub fn pinned_open(&self) -> bool {
        self.enabled && !self.autohide
    }

    /// For a taskbar on another screen to load its icons the same way.
    pub fn icon_sender(&self) -> Sender<String> {
        self.icon_tx.clone()
    }

    /// Physical pixels per layout unit on this taskbar's screen.
    pub fn k(&self) -> f32 {
        self.k
    }

    /// The screen this taskbar is on.
    pub fn monitor(&self) -> RECT {
        self.monitor
    }

    fn hmonitor(&self) -> HMONITOR {
        unsafe { MonitorFromRect(&self.monitor, MONITOR_DEFAULTTONEAREST) }
    }

    /// Whether it shows window `h`, but `h` has since moved to another screen.
    pub fn misplaced(&self, h: HWND) -> bool {
        self.own_screen
            && self.tracks(h)
            && unsafe { MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST) } != self.hmonitor()
    }

    /// The pinned apps, in order.
    pub fn pinned_ids(&self) -> Vec<String> {
        self.apps.iter().filter(|a| a.pinned).map(|a| a.id.clone()).collect()
    }

    /// Whether the pinned apps changed since the last call.
    pub fn take_pins_changed(&mut self) -> bool {
        std::mem::take(&mut self.pins_changed)
    }

    /// Takes on the pinned apps (and their order) another screen's taskbar
    /// changed to. Running apps that aren't pinned keep their places after them.
    pub fn adopt_pins(&mut self, ids: &[String]) {
        let mut rest: Vec<DockApp> = std::mem::take(&mut self.apps);
        let mut apps = Vec::with_capacity(rest.len() + ids.len());
        for id in ids {
            let app = match rest.iter().position(|a| a.id.eq_ignore_ascii_case(id)) {
                Some(i) => rest.remove(i),
                None => {
                    let mut a = DockApp::new(id.clone(), true);
                    a.presence.snap(1.0);
                    self.request_icon(id);
                    a
                }
            };
            apps.push(app);
        }
        for a in &mut apps {
            a.pinned = true;
            a.presence.set(1.0);
        }
        for mut a in rest {
            a.pinned = false;
            a.presence.set(if a.windows.is_empty() { 0.0 } else { 1.0 });
            apps.push(a);
        }
        self.apps = apps;
        self.hovered = None;
        self.dragging = None;
        self.pressed = None;
        self.dirty = true;
    }

    /// Takes the taskbar and its windows down for good (its screen went away).
    pub fn destroy(mut self) {
        self.shutdown();
        crate::drop::revoke(self.hwnd);
        unsafe {
            let _ = DestroyWindow(self.hwnd);
            let _ = DestroyWindow(self.trigger);
            for b in &self.backdrops {
                let _ = DestroyWindow(b.hwnd);
            }
        }
    }

    pub fn hovered_app(&self) -> Option<usize> {
        match self.hovered {
            Some(Hot::App(i)) if i < self.apps.len() => Some(i),
            _ => None,
        }
    }

    /// Pinned apps as (target, name), for the launcher.
    pub fn pinned_apps(&self) -> Vec<(String, String)> {
        (0..self.apps.len()).filter(|&i| self.apps[i].pinned).map(|i| (self.apps[i].id.clone(), self.name(i))).collect()
    }

    pub fn is_pinned(&self, id: &str) -> bool {
        self.apps.iter().any(|a| a.pinned && a.id.eq_ignore_ascii_case(id))
    }

    /// The pin that app `id` with `windows` (the top bar's app in front) is
    /// on this taskbar: its own, or the Start menu entry its windows are under.
    pub fn pin_of(&self, id: &str, windows: &[HWND]) -> Option<String> {
        self.apps
            .iter()
            .find(|a| a.pinned && (a.id.eq_ignore_ascii_case(id) || a.windows.iter().any(|w| windows.contains(w))))
            .map(|a| a.id.clone())
    }

    /// Pins or unpins an app by id (used by the launcher).
    pub fn set_pinned(&mut self, id: &str, pin: bool) {
        match self.apps.iter().position(|a| a.id.eq_ignore_ascii_case(id)) {
            Some(i) => {
                if self.apps[i].pinned != pin {
                    self.toggle_pin(i);
                }
            }
            None if pin => {
                let mut app = DockApp::new(id.to_string(), true);
                app.presence.set(1.0);
                self.request_icon(id);
                // With the other pins, before the open apps that aren't
                // pinned (where it'll be after a restart too).
                let at = self.apps.iter().rposition(|a| a.pinned).map_or(0, |i| i + 1);
                self.apps.insert(at, app);
                self.save_pinned();
                self.dirty = true;
            }
            None => {}
        }
    }

    /// The icon for any app id or file at `px` pixels, loading it in the
    /// background if needed.
    pub fn icon(&mut self, id: &str, gfx: &Gfx, px: u32) -> Option<ID2D1Bitmap> {
        self.request_icon(id);
        self.icons.get_mut(&id.to_ascii_lowercase())?.at(gfx, px)
    }

    fn request_icon(&mut self, id: &str) {
        let key = id.to_ascii_lowercase();
        if let std::collections::hash_map::Entry::Vacant(e) = self.icons.entry(key) {
            e.insert(Icon::default());
            let _ = self.icon_tx.send(id.to_string());
        }
    }

    /// Takes on a loaded icon and name. True when it says which windows a pin
    /// stands for, so they should be regrouped under it (`scan`).
    pub fn on_icon(&mut self, r: IconResult) -> bool {
        let key = r.id.to_ascii_lowercase();
        if r.stand_in {
            // A plain icon while the real one is stuck: only where there's none yet.
            let icon = self.icons.entry(key).or_default();
            if icon.pixels.is_none() && !r.pixels.is_empty() {
                icon.pixels = Some(r.pixels);
                icon.stand_in = true;
                icon.bitmaps.clear();
                self.dirty = true;
            }
            return false;
        }
        self.names.insert(key.clone(), r.name);
        let regroup = (r.link.app_id.is_some() || r.link.target.is_some())
            && self.links.get(&key) != Some(&r.link)
            && self.apps.iter().any(|a| a.pinned && a.id.eq_ignore_ascii_case(&key));
        self.links.insert(key.clone(), r.link);
        let icon = self.icons.entry(key).or_default();
        // A real icon that failed after all keeps the stand-in rather than nothing.
        if !r.pixels.is_empty() || !icon.stand_in {
            icon.pixels = (!r.pixels.is_empty()).then_some(r.pixels);
            icon.stand_in = false;
        }
        icon.bitmaps.clear();
        self.dirty = true;
        regroup
    }

    pub fn name(&self, i: usize) -> String {
        let id = &self.apps[i].id;
        self.names
            .get(&id.to_ascii_lowercase())
            .cloned()
            .unwrap_or_else(|| id.rsplit(['\\', '/']).next().unwrap_or(id).trim_end_matches(".exe").to_string())
    }

    fn save_pinned(&mut self) {
        // The top bar's one app is whatever's in front, never a pin.
        if self.top_bar {
            return;
        }
        let list: Vec<&str> = self.apps.iter().filter(|a| a.pinned).map(|a| a.id.as_str()).collect();
        let _ = std::fs::create_dir_all(config::dir());
        let _ = std::fs::write(pinned_path(), list.join("\r\n") + "\r\n");
        self.pins_changed = true;
    }

    // ------------------------------------------------------------ placement --

    /// Applies config and screen geometry, and reserves screen space when the
    /// taskbar is always shown. Visibility is separate (`set_visible`) so a
    /// fullscreen game never changes the work area of other windows.
    /// One graphics card's column on the GPU widget.
    fn gpu_col(&self) -> f32 {
        if self.gpu_names {
            CHIP_GPU_NAMED_W
        } else {
            CHIP_GPU_W
        }
    }

    pub fn configure(&mut self, cfg: &Config, monitor: RECT, k: f32) {
        self.enabled = cfg.dock;
        self.autohide = cfg.dock_autohide;
        self.hide_taskbar = cfg.hide_taskbar;
        self.full = cfg.taskbar_style != "floating";
        self.base_full = self.full;
        self.base_acrylic = cfg.acrylic;
        self.base_radius = cfg.corner_radius();
        self.auto_full = cfg.taskbar_auto_full && !self.full;
        self.left = cfg.taskbar_align == "left";
        self.start_left = cfg.taskbar_start == "left";
        self.margin = cfg.taskbar_gap;
        self.padding = cfg.taskbar_pad.clamp(0.0, 24.0);
        self.tile = cfg.taskbar_tile.clamp(0.0, 16.0);
        self.icon = cfg.dock_icon_size.clamp(16.0, 48.0);
        // Icon, its highlight margin, then the same padding all round.
        self.bar_h = (self.icon + 2.0 * self.tile + 2.0 * self.padding).max(28.0);
        // A full-width bar flush with the screen edges has square corners.
        self.radius = if self.full && self.margin < 1.0 { 0.0 } else { cfg.corner_radius() };
        self.magnify = cfg.dock_magnify;
        self.acrylic = theme::blurs(cfg.acrylic);
        self.opacity = cfg.taskbar_opacity;
        self.show_search = cfg.show_search;
        self.show_status = cfg.show_status;
        self.battery_percent = cfg.battery_percent;
        self.show_clock = cfg.show_clock;
        self.show_weather = cfg.weather;
        self.show_tray = cfg.tray_icons;
        self.left_cfg = parse_chips(&cfg.taskbar_left);
        self.gpu_temp = cfg.gpu_temp;
        self.gpu_value = match cfg.gpu_value.as_str() {
            "memory" => GpuValue::Memory,
            "power" => GpuValue::Power,
            _ => GpuValue::Load,
        };
        self.gpu_names = cfg.gpu_label == "name";
        self.desk_numbers = cfg.desktops_style == "numbers";
        self.right_cfg = parse_chips(&cfg.taskbar_right);
        self.own_screen = cfg.taskbar_screens == "all" && cfg.taskbar_screen_apps == "screen";
        self.hide_pins = self.secondary && cfg.taskbar_screen_running;
        if self.secondary {
            // The widgets, tray and status icons stay on the main screen.
            self.show_status = false;
            self.show_tray = false;
            self.show_weather = false;
            self.show_clock = cfg.taskbar_screen_clock;
            self.show_search = cfg.show_search && cfg.taskbar_screen_search;
            self.left_cfg.clear();
            self.right_cfg.clear();
        }
        if self.top_bar {
            // Two pills shaped like the taskbar's islands: the app in front,
            // then the tray, status icons and clock. The widgets stay on the
            // taskbar where they're set.
            self.enabled = cfg.top_bar_own();
            self.autohide = cfg.top_bar_autohide;
            self.full = false;
            self.left = true;
            self.start_left = false;
            self.show_search = false;
            self.show_weather = false;
            self.left_cfg.clear();
            self.right_cfg.clear();
            self.radius = cfg.corner_radius();
        } else if !self.secondary {
            self.status_up = cfg.top_bar_own();
            if self.status_up {
                self.show_status = false;
                self.show_tray = false;
                self.show_clock = false;
            }
        }
        self.base_margin = cfg.taskbar_gap;
        if !self.top_bar {
            if !self.auto_full {
                self.maxed = false;
            }
            self.apply_auto_full();
        }
        let edge = match cfg.taskbar_screen_edge.as_str() {
            _ if self.top_bar => Edge::Top,
            v if self.secondary && v != "same" => Edge::parse_or_bottom(v),
            _ => Edge::parse_or_bottom(&cfg.taskbar_edge),
        };
        if edge != self.edge {
            // A new place: nothing half-way through a drag or a slide carries over.
            self.edge = edge;
            self.pending_slides = None;
            self.screen = RECT::default();
        }
        self.monitor = monitor;
        self.k = k;
        for b in &self.backdrops {
            theme::style_backdrop(b, cfg.acrylic, self.opacity, self.radius);
        }

        if self.enabled && !self.autohide {
            let px = self.reserve_px(k);
            self.reserve_slot =
                Some(edges::reserve(self.hwnd, monitor, self.edge, px, &mut self.reserved, self.reserve_slot));
        } else if self.reserved {
            edges::release(self.hwnd);
            self.reserved = false;
            self.reserve_slot = None;
        }
        self.refresh_place();
        self.apply_visible(true);
    }

    /// How much of app `a` shows (0 to 1): its presence, and none for a pin
    /// with nothing running on a screen set to show only what's running.
    fn seen(&self, a: &DockApp) -> f32 {
        if self.hide_pins && a.pinned && a.windows.is_empty() {
            0.0
        } else {
            a.presence.value.clamp(0.0, 1.0)
        }
    }

    /// Whether this bar switches by itself (floating, with the option on).
    pub fn auto_full_on(&self) -> bool {
        self.auto_full && !self.top_bar
    }

    /// Sets the style from the config and, with the auto switch, from whether
    /// a window is maximised here: a flush full-width bar then, the
    /// configured floating islands otherwise.
    fn apply_auto_full(&mut self) {
        let flat = self.auto_full && self.maxed;
        self.full = flat || self.base_full;
        self.margin = if flat { 0.0 } else { self.base_margin };
        self.radius = if self.full && self.margin < 1.0 { 0.0 } else { self.base_radius };
    }

    /// Looks for a maximised window on this screen and, when that changed,
    /// swaps the bar's style (called now and then while the option is on).
    pub fn poll_maxed(&mut self) {
        if !self.auto_full_on() || !self.enabled {
            return;
        }
        let own = unsafe { GetCurrentProcessId() };
        let mut all: Vec<HWND> = Vec::new();
        unsafe {
            let _ = EnumWindows(Some(collect_windows), LPARAM(&mut all as *mut _ as isize));
        }
        let me = self.hmonitor();
        let maxed = all.into_iter().any(|h| unsafe {
            IsZoomed(h).as_bool()
                && !IsIconic(h).as_bool()
                && is_app_window(h, own)
                && MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST) == me
        });
        if maxed == self.maxed {
            return;
        }
        self.maxed = maxed;
        self.apply_auto_full();
        for b in &self.backdrops {
            theme::style_backdrop(b, self.base_acrylic, self.opacity, self.radius);
        }
        if !self.autohide {
            let px = self.reserve_px(self.k);
            self.reserve_slot =
                Some(edges::reserve(self.hwnd, self.monitor, self.edge, px, &mut self.reserved, self.reserve_slot));
        }
        self.refresh_place();
    }

    /// Standing upright, on the left or right edge.
    fn vertical(&self) -> bool {
        self.edge.side()
    }

    /// Screen strip kept free for the bar: the bar, the gap under it and the
    /// same gap above it, so windows stop as far above the bar as the bar
    /// sits above the screen edge.
    fn reserve_px(&self, k: f32) -> i32 {
        ((self.bar_h + 2.0 * self.margin) * k).round() as i32
    }

    /// Recomputes where the taskbar sits (after work-area changes): its
    /// outer side against its strip, or (with no strip of its own) against
    /// the edge of the work area, and where along the edge it runs.
    pub fn refresh_place(&mut self) {
        let m = self.monitor;
        self.line = match self.reserve_slot {
            Some(slot) => self.edge.side_of(slot),
            None => edges::bar_line(m, self.edge, self.hide_taskbar),
        };
        self.span = if self.vertical() {
            // Down the side between whatever holds the top and bottom (Windows'
            // taskbar, a top bar), never shorter than half the screen.
            let work = shell::work_area_of(m);
            let (top, bottom) = (work.top.max(m.top), work.bottom.min(m.bottom));
            if bottom - top >= (m.bottom - m.top) / 2 {
                (top, bottom)
            } else {
                (m.top, m.bottom)
            }
        } else {
            (m.left, m.right)
        };
        self.dirty = true;
    }

    /// Re-applies the app-bar reservation after the shell moved things.
    pub fn reposition(&mut self) {
        if self.reserved {
            let px = self.reserve_px(self.k);
            let slot = edges::reserve(self.hwnd, self.monitor, self.edge, px, &mut self.reserved, self.reserve_slot);
            self.reserve_slot = Some(slot);
            self.line = self.edge.side_of(slot);
            self.dirty = true;
        }
    }

    /// `visible` is false while a fullscreen app is in front.
    pub fn set_visible(&mut self, visible: bool) {
        self.wanted = visible;
        self.apply_visible(false);
    }

    fn apply_visible(&mut self, force: bool) {
        let visible = self.wanted && self.enabled;
        if visible == self.shown && !force {
            return;
        }
        self.shown = visible;
        unsafe {
            if visible && self.autohide {
                // A thin strip along the edge: pushing the pointer into it brings the bar back.
                let (a0, a1) = self.span;
                let (x, y, w, h) = match self.edge {
                    Edge::Bottom => (a0, self.line - 2, a1 - a0, 2),
                    Edge::Top => (a0, self.line, a1 - a0, 2),
                    Edge::Left => (self.line, a0, 2, a1 - a0),
                    Edge::Right => (self.line - 2, a0, 2, a1 - a0),
                };
                let _ = SetLayeredWindowAttributes(self.trigger, COLORREF(0), 1, LWA_ALPHA);
                let _ = SetWindowPos(self.trigger, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            } else {
                let _ = ShowWindow(self.trigger, SW_HIDE);
            }
        }
        if visible && !self.autohide {
            self.show_now();
        } else {
            self.reveal.snap(0.0);
            self.hide_window();
        }
        self.dirty = true;
    }

    fn hide_window(&mut self) {
        // Gone from under the pointer: no leave will come to clear the hover.
        if self.pressed.is_some() {
            unsafe {
                let _ = ReleaseCapture();
            }
        }
        if self.hovered.is_some() || self.pressed.is_some() || self.tracking {
            self.on_pointer_gone();
        }
        // Nothing to slide while it's away.
        self.pending_slides = None;
        for b in &mut self.backdrops {
            b.hide();
        }
        if self.window_visible {
            self.window_visible = false;
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
        self.layer.release();
    }

    pub fn shutdown(&mut self) {
        if self.reserved {
            edges::release(self.hwnd);
            self.reserved = false;
        }
        for b in &mut self.backdrops {
            b.hide();
        }
    }

    /// Show desktop (Win+D) and the like can hide or minimise windows from
    /// outside. If the taskbar should be on screen and isn't, bring it back.
    pub fn keep_shown(&mut self) {
        if !(self.shown && self.window_visible) {
            return;
        }
        unsafe {
            if !IsWindowVisible(self.hwnd).as_bool() || IsIconic(self.hwnd).as_bool() {
                crate::config::log("taskbar: it was hidden from outside (Show desktop?); showing it again");
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                self.dirty = true;
            }
        }
    }

    /// Brings the taskbar in (auto-hide, or when it becomes visible).
    pub fn show_now(&mut self) {
        if !self.shown {
            return;
        }
        self.reveal.set(1.0);
        if !self.window_visible {
            self.window_visible = true;
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            }
        }
        self.dirty = true;
    }

    /// Keeps the taskbar in view while a pop-up is open. Returns true when
    /// the last one closed and auto-hide should be armed again.
    /// Brings the taskbar to the very top of the always-on-top windows, over
    /// a fullscreen app that is always on top itself (or that went
    /// fullscreen without Windows saying so, leaving the taskbar under it).
    pub fn raise(&mut self) {
        if !self.shown {
            return;
        }
        unsafe {
            let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
        for b in &self.backdrops {
            b.restack(self.hwnd);
        }
        self.dirty = true;
    }

    pub fn set_held(&mut self, held: bool) -> bool {
        let was = self.held;
        self.held = held;
        if held {
            self.show_now();
        }
        was && !held && self.autohide
    }

    /// Slides the taskbar away if auto-hide is on and nothing holds it open.
    pub fn hide_if_idle(&mut self) -> bool {
        if self.autohide && self.hover_at.is_none() && self.pressed.is_none() && !self.held {
            self.reveal.set(0.0);
            for b in &mut self.backdrops {
                b.hide();
            }
            return true;
        }
        false
    }

    // ------------------------------------------------------------- windows --

    /// Re-reads the top-level windows and regroups them by app.
    pub fn scan(&mut self) {
        let own = unsafe { GetCurrentProcessId() };
        // The top bar shows the app in front. One of Cascade's own pop-ups
        // in front (a menu opened from the bar) leaves it showing.
        let front = unsafe {
            let fg = GetForegroundWindow();
            (fg, GetAncestor(fg, GA_ROOTOWNER))
        };
        if self.top_bar {
            let mut pid = 0u32;
            unsafe { GetWindowThreadProcessId(front.0, Some(&mut pid)) };
            if pid == own && !is_app_window(front.1, own) {
                return;
            }
        }
        let mut all: Vec<HWND> = Vec::new();
        unsafe {
            let _ = EnumWindows(Some(collect_windows), LPARAM(&mut all as *mut _ as isize));
        }
        let mut seen_pids = Vec::new();
        for a in &mut self.apps {
            a.windows.clear();
        }
        let screen = self.own_screen.then(|| self.hmonitor());
        for h in all {
            if !is_app_window(h, own) {
                continue;
            }
            // (A minimised window counts where it will come back.)
            if screen.is_some_and(|m| unsafe { MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST) } != m) {
                continue;
            }
            let mut pid = 0u32;
            unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
            seen_pids.push(pid);
            let path = match self.pid_paths.get(&pid) {
                Some(p) => p.clone(),
                None => {
                    let Some(p) = process_path(pid) else { continue };
                    self.pid_paths.insert(pid, p.clone());
                    p
                }
            };
            let id = if path.to_ascii_lowercase().ends_with("\\applicationframehost.exe") {
                match app_user_model_id(h) {
                    Some(aumid) => format!("shell:AppsFolder\\{aumid}"),
                    None => continue,
                }
            } else {
                own_app_of(h, &path).unwrap_or(path)
            };
            // Its own pin first, then a pin it belongs under, and only then
            // an unpinned button of its own: a window that went there once
            // (it was scanned before its program set its app id, before the
            // pin's program was known, or before the app was pinned from
            // Start) moves under the pin rather than staying doubled.
            let exact = self.apps.iter().position(|a| a.id.eq_ignore_ascii_case(&id));
            let found = match exact {
                Some(i) if self.apps[i].pinned => Some(i),
                _ => self.pin_for(h, &id).or(exact),
            };
            if let Some(i) = found {
                self.follow_update(i, &id);
            }
            match found.map(|i| &mut self.apps[i]) {
                Some(a) => a.windows.push(h),
                None => {
                    let mut a = DockApp::new(id.clone(), false);
                    a.windows.push(h);
                    self.request_icon(&id);
                    self.apps.push(a);
                }
            }
        }
        self.pid_paths.retain(|pid, _| seen_pids.contains(pid));
        if self.top_bar {
            self.apps.retain(|a| a.windows.contains(&front.0) || a.windows.contains(&front.1));
        }
        for a in &mut self.apps {
            a.presence.set(if a.pinned || !a.windows.is_empty() { 1.0 } else { 0.0 });
        }
        self.foreground = unsafe { GetForegroundWindow() };
        self.dirty = true;
    }

    /// The pin window `h` (of the app `id`) belongs under when that's not
    /// `id` itself: a Start menu entry or shortcut pins the app as
    /// `shell:AppsFolder\...` or a .lnk, while its windows are its program's.
    /// They go together, as on Windows' own taskbar, when the window carries
    /// the entry's app id (most do), or its program is the one the entry
    /// starts, or is that program's own app in the folder it's started from
    /// (Opera's launcher.exe starts 124.0\opera.exe, Discord's Update.exe
    /// starts app-1.0\Discord.exe).
    fn pin_for(&self, h: HWND, id: &str) -> Option<usize> {
        if id.starts_with("cascade-app:") {
            return None;
        }
        let path = id.to_lowercase();
        // A program pinned by its own path (pinned from its running window)
        // stands for that program, whichever version of it is running now.
        let pins: Vec<(usize, PinLink)> = (0..self.apps.len())
            .filter(|&i| self.apps[i].pinned)
            .filter_map(|i| {
                let pin = &self.apps[i].id;
                let mut l = self.links.get(&pin.to_ascii_lowercase()).cloned().unwrap_or_default();
                if l.target.is_none() && is_program_path(pin) {
                    l.target = Some(pin.to_lowercase());
                }
                (l.app_id.is_some() || l.target.is_some()).then_some((i, l))
            })
            .collect();
        if pins.is_empty() {
            return None;
        }
        let app_id = app_user_model_id(h).map(|a| a.to_lowercase());
        let same_app = |i: usize, l: &PinLink| {
            app_id.as_ref().is_some_and(|w| {
                l.app_id.as_ref() == Some(w) || self.apps[i].id.eq_ignore_ascii_case(&format!("shell:AppsFolder\\{w}"))
            }) || l.target.as_deref().is_some_and(|t| same_program(t, &path))
        };
        pins.iter()
            .find(|(i, l)| same_app(*i, l))
            .or_else(|| pins.iter().find(|(_, l)| l.target.as_deref().is_some_and(|t| same_install(t, &path))))
            .map(|(i, _)| *i)
    }

    /// Pin `i` was pinned by its program's path and a newer version of that
    /// program (`id`) is running: the pin moves to it, so it starts the
    /// version in use, and keeps its icon after the old folder is deleted.
    fn follow_update(&mut self, i: usize, id: &str) {
        let pin = &self.apps[i].id;
        if !self.apps[i].pinned || !is_program_path(pin) || pin.eq_ignore_ascii_case(id) {
            return;
        }
        let (old, new) = (pin.to_lowercase(), id.to_lowercase());
        if versionless(&old) != versionless(&new) || version_key(&new) <= version_key(&old) {
            return;
        }
        config::log(&format!("dock: pin {pin} follows its update to {id}"));
        self.apps[i].id = id.to_string();
        self.request_icon(id);
        self.save_pinned();
        self.dirty = true;
    }

    pub fn tracks(&self, h: HWND) -> bool {
        self.apps.iter().any(|a| a.windows.contains(&h))
    }

    // ----------------------------------------------------------- geometry --

    /// Size of a square button: the icon plus its highlight margin.
    fn button(&self) -> f32 {
        (self.icon + 2.0 * self.tile).min(self.bar_h)
    }

    /// Space between a bar's end and the first or last button: the same as
    /// above and below the buttons.
    fn edge(&self) -> f32 {
        self.padding
    }

    fn status_icons(&self, status: &Status) -> usize {
        2 + status.battery.is_some() as usize
    }

    /// How wide the status icons are: three slots, and the battery's charge
    /// level after them if that's switched on (under them, stacked on an
    /// upright taskbar).
    fn status_width(&self, status: &Status) -> f32 {
        let shows_level = self.battery_percent && status.battery.is_some();
        if self.vertical() {
            let level = if shows_level { 16.0 } else { 0.0 };
            return STATUS_ICON * self.status_icons(status) as f32 + 12.0 + level;
        }
        let level = if shows_level { BATTERY_PCT_W } else { 0.0 };
        STATUS_ICON * self.status_icons(status) as f32 + 12.0 + level
    }

    /// How long widget `c` is along the bar, if it shows.
    fn chip_len(&self, c: Chip, music: Option<f32>, weather: Option<f32>, gpus: usize, desks: usize) -> Option<f32> {
        if self.vertical() {
            chip_len_v(c, music.is_some(), weather.is_some(), gpus, desks, self.desk_numbers)
        } else {
            chip_width(c, music, weather, gpus, self.gpu_col(), desks, self.desk_numbers)
        }
    }

    /// Where the bar is across the window `wh` layout units deep: against
    /// the screen's edge, with the room for tooltips on its inner side.
    fn across(&self, wh: f32) -> (f32, f32) {
        let m = self.margin;
        match self.edge {
            Edge::Bottom | Edge::Right => (wh - m - self.bar_h, wh - m),
            Edge::Top | Edge::Left => (m, m + self.bar_h),
        }
    }

    /// The window's size in layout units, along the bar and across it.
    fn window_size(&self) -> (f32, f32) {
        let along = (self.span.1 - self.span.0) as f32 / self.k;
        let room = if self.vertical() { TIP_SIDE } else { TIP_ROOM };
        (along, room + self.bar_h + self.margin)
    }

    /// Lays everything out along a window `ww` layout units long (and `wh`
    /// across). The same padding is used between every island edge and
    /// what's inside it. Along an upright taskbar the same order runs from
    /// the top down, each thing as long as it needs stacked.
    fn layout(
        &self,
        ww: f32,
        wh: f32,
        status: &Status,
        tray: &[usize],
        overflow: bool,
        music: Option<f32>,
        weather: Option<f32>,
        gpus: usize,
        desks: usize,
    ) -> Geo {
        let b = self.button();
        let pad = self.edge();
        let m = self.margin;
        let (c0, c1) = self.across(wh);
        let vertical = self.vertical();
        let (search_len, clock_len) = if vertical { (b, CLOCK_V) } else { (SEARCH_W, CLOCK_W) };
        // Start alone at the far left gets its own island; everything else
        // begins after it.
        let start_w = b + 2.0 * pad;
        let (x0, x1) = (if self.start_left { m + start_w + ISLAND_GAP } else { m }, ww - m);

        // Centre group: Start, search, apps. (On the top bar, only the app in
        // front: its icon and name.)
        let name_w = self.active_text.as_ref().map_or(0.0, |t| t.1 + ACTIVE_NAME_PAD);
        let slot = if self.top_bar { b + name_w + GAP } else { b + GAP };
        let slots: Vec<f32> = self.apps.iter().map(|a| slot * self.seen(a)).collect();
        let search_w = if self.show_search { search_len + GAP } else { 0.0 };
        let lead = if self.start_left || self.top_bar { 0.0 } else { b + GAP };
        let group_w = (lead + search_w + slots.iter().sum::<f32>() - GAP).max(0.0);

        // Left side widgets, from the bar's left end.
        let mut left = Vec::new();
        let mut lx = x0 + pad;
        for &c in &self.left_cfg {
            if let Some(w) = self.chip_len(c, music, weather, gpus, desks) {
                left.push((c, Span { x: lx, w }));
                lx += w + ITEM_GAP;
            }
        }
        let left_end = if left.is_empty() { x0 } else { lx - ITEM_GAP + pad };
        // With the notch in this row (or on the top bar) the apps start from
        // the left, clear of the notch in the middle.
        let left_aligned = self.left || self.top_bar || self.notch_gap.is_some();
        let gx = match (left_aligned, left.is_empty(), self.full) {
            (false, ..) => (ww - group_w) / 2.0,
            (true, true, _) => x0 + pad,
            (true, false, true) => left_end + 16.0,
            (true, false, false) => left_end + ISLAND_GAP + pad,
        };

        let start = match () {
            _ if self.top_bar => Span { x: gx, w: 0.0 },
            _ if self.start_left => Span { x: m + pad, w: b },
            _ => Span { x: gx, w: b },
        };
        let mut x = gx + lead;
        let search = self.show_search.then(|| {
            let s = Span { x, w: search_len };
            x += search_len + GAP;
            s
        });
        let mut apps = Vec::new();
        for w in &slots {
            apps.push(Span { x, w: (w - GAP).max(0.0) });
            x += w;
        }

        // Right, from the edge in: clock, status, tray icons, ^.
        let mut rx = x1 - pad;
        let clock = if self.show_clock { Span { x: rx - clock_len, w: clock_len } } else { Span { x: rx, w: 0.0 } };
        rx = clock.x;
        let status_w = if self.show_status { self.status_width(status) } else { 0.0 };
        let status_span = Span { x: rx - status_w, w: status_w };
        rx = status_span.x;
        let mut tray_icons = Vec::new();
        for &i in tray.iter().rev() {
            rx -= TRAY_ICON_W;
            tray_icons.push((i, Span { x: rx, w: TRAY_ICON_W }));
        }
        tray_icons.reverse();
        let tray_span = overflow.then(|| {
            rx -= TRAY_W;
            Span { x: rx, w: TRAY_W }
        });
        // Right side widgets, ending at the tray.
        let mut right = Vec::new();
        for &c in self.right_cfg.iter().rev() {
            if let Some(w) = self.chip_len(c, music, weather, gpus, desks) {
                rx -= w;
                right.push((c, Span { x: rx, w }));
                rx -= ITEM_GAP;
            }
        }
        right.reverse();
        let right_x = rx - pad;

        let mut islands = if self.full {
            match self.gap_along() {
                // Split around the notch: the apps' half and the status half.
                Some((g0, g1)) => {
                    let mut v = Vec::new();
                    if g0 > x0 + 1.0 {
                        v.push((x0, g0.min(x1)));
                    }
                    if g1 < x1 - 1.0 {
                        v.push((g1.max(x0), x1));
                    }
                    v
                }
                None => vec![(x0, x1)],
            }
        } else {
            let mut v = Vec::new();
            if !left.is_empty() {
                v.push((x0, left_end));
            }
            if group_w > 0.0 {
                v.push((gx - pad, gx + group_w + pad));
            }
            if right_x < x1 - pad - 1.0 {
                v.push((right_x, x1));
            }
            v
        };
        if self.start_left {
            islands.insert(0, (m, m + start_w));
        }
        Geo {
            c0,
            c1,
            start,
            search,
            apps,
            tray: tray_span,
            tray_icons,
            left,
            right,
            status: status_span,
            clock,
            islands,
        }
    }

    /// The notch's gap (see `notch_gap`) in layout units along the window.
    fn gap_along(&self) -> Option<(f32, f32)> {
        let (s0, s1) = self.notch_gap?;
        let k = self.k.max(0.1);
        Some(((s0 - self.span.0) as f32 / k, (s1 - self.span.0) as f32 / k))
    }

    /// A point in the window (layout units) as (along the bar, across it).
    fn to_bar(&self, x: f32, y: f32) -> (f32, f32) {
        if self.vertical() {
            (y, x)
        } else {
            (x, y)
        }
    }

    /// A rect given along the bar (from `a`, `len` long) and across it (from
    /// `c`, `d` deep) as (x, y, w, h) in the window.
    fn cell(&self, a: f32, len: f32, c: f32, d: f32) -> (f32, f32, f32, f32) {
        if self.vertical() {
            (c, a, d, len)
        } else {
            (a, c, len, d)
        }
    }

    /// A point `a` along the bar and `c` across it, in the window.
    fn at(&self, a: f32, c: f32) -> (f32, f32) {
        if self.vertical() {
            (c, a)
        } else {
            (a, c)
        }
    }

    /// What's at window point (x, y), in layout units.
    fn hit(&self, x: f32, y: f32) -> Option<Hot> {
        let g = &self.geo;
        let (x, y) = self.to_bar(x, y);
        if y < g.c0 || y > g.c1 {
            return None;
        }
        if g.start.contains(x) {
            return Some(Hot::Start);
        }
        if g.search.is_some_and(|s| s.contains(x)) {
            return Some(Hot::Search);
        }
        if let Some(i) = g.apps.iter().position(|s| s.w > 4.0 && s.contains(x)) {
            return Some(Hot::App(i));
        }
        if let Some((c, s)) = g.left.iter().chain(g.right.iter()).find(|(_, s)| s.contains(x)) {
            return Some(match c {
                Chip::Weather => Hot::Weather,
                Chip::Widgets => Hot::Widgets,
                // The play/pause button is the music widget's right edge.
                Chip::Music if x >= s.x + s.w - 30.0 => Hot::MusicToggle,
                c => Hot::Chip(*c),
            });
        }
        if g.tray.is_some_and(|s| s.contains(x)) {
            return Some(Hot::Tray);
        }
        if let Some((i, _)) = g.tray_icons.iter().find(|(_, s)| s.contains(x)) {
            return Some(Hot::TrayIcon(*i));
        }
        if g.status.w > 0.0 && g.status.contains(x) {
            return Some(Hot::Status);
        }
        if g.clock.w > 0.0 && g.clock.contains(x) {
            return Some(Hot::Clock);
        }
        None
    }

    // -------------------------------------------------------------- input --

    /// Asks Windows for a `WM_MOUSELEAVE` once the pointer leaves (at once,
    /// if it already has).
    fn track(&mut self) {
        if self.tracking {
            return;
        }
        unsafe {
            let mut t = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.hwnd,
                dwHoverTime: 0,
            };
            self.tracking = TrackMouseEvent(&mut t).is_ok();
        }
    }

    /// Returns true when the hovered thing changed.
    pub fn on_move(&mut self, x: i32, y: i32) -> bool {
        self.track();
        let (wx, wy) = (x as f32 / self.k, y as f32 / self.k);
        // From here on, `x` and `lx` are along the bar.
        let x = if self.vertical() { y } else { x };
        let lx = x as f32 / self.k;
        self.hover_at = Some(lx);
        // Pulled sideways far enough, a press becomes a drag: an app (pinned
        // or running) among the apps, or a widget along the bar.
        if let Some((h, start)) = self.pressed {
            let still = self.dragging.is_none() && self.drag_chip.is_none() && !self.top_bar;
            if still && (x - start).abs() > (6.0 * self.k) as i32 {
                let at = start as f32 / self.k;
                match h {
                    Hot::App(i) if i < self.apps.len() => {
                        self.dragging = Some(i);
                        self.grab = at - self.geo.apps.get(i).map_or(at, |s| s.x);
                    }
                    h => {
                        self.drag_chip = h.chip();
                        let g = &self.geo;
                        let span = g.left.iter().chain(&g.right).find(|(c, _)| Some(*c) == self.drag_chip);
                        self.grab = at - span.map_or(at, |(_, s)| s.x);
                    }
                }
            }
        }
        if self.dragging.is_some() || self.drag_chip.is_some() {
            // It follows the pointer.
            self.dirty = true;
        }
        if let Some(from) = self.dragging {
            let to = self.geo.apps.iter().position(|s| s.w > 4.0 && s.contains(lx));
            if let Some(to) = to.filter(|&to| to != from && to < self.apps.len()) {
                self.note_slides();
                let app = self.apps.remove(from);
                self.apps.insert(to, app);
                self.dragging = Some(to);
                self.pressed = Some((Hot::App(to), self.pressed.map_or(x, |p| p.1)));
                self.dirty = true;
            }
        }
        if let Some(c) = self.drag_chip {
            // Where everything is drawn before the move (see `note_slides`).
            let before = (self.app_visuals(), self.chip_visuals());
            if self.move_chip(c, lx) {
                if self.pending_slides.is_none() {
                    self.pending_slides = Some(before);
                }
                self.dirty = true;
            }
        }
        let hovered = match (self.dragging, self.drag_chip) {
            (Some(i), _) => Some(Hot::App(i)),
            (_, Some(c)) => Some(c.hot()),
            _ => self.hit(wx, wy),
        };
        let changed = hovered != self.hovered;
        self.hovered = hovered;
        if changed {
            self.quiet = None;
            self.dirty = true;
        }
        changed
    }

    /// Whether the hovered thing was just pressed (see `quiet`).
    pub fn hushed(&self) -> bool {
        self.quiet.is_some() && self.quiet == self.hovered
    }

    /// Moves widget `c`, being dragged, to where the pointer is (`lx`): onto
    /// the side of the apps it's on, before the first widget there whose
    /// middle is past it. True if that's a new place.
    fn move_chip(&mut self, c: Chip, lx: f32) -> bool {
        let g = &self.geo;
        // The middle of Start, search and the apps divides the two sides.
        let lo = if self.start_left {
            g.search.map(|s| s.x).or_else(|| g.apps.first().map(|s| s.x)).unwrap_or(g.start.x)
        } else {
            g.start.x
        };
        let hi = g.apps.last().map(|s| s.x + s.w).or_else(|| g.search.map(|s| s.x + s.w)).unwrap_or(lo);
        let left_side = lx < (lo + hi) / 2.0;
        let shown = if left_side { &g.left } else { &g.right };
        let before = shown.iter().find(|(x, s)| *x != c && s.centre() > lx).map(|(x, _)| *x);
        let mut left: Vec<Chip> = self.left_cfg.iter().copied().filter(|&x| x != c).collect();
        let mut right: Vec<Chip> = self.right_cfg.iter().copied().filter(|&x| x != c).collect();
        let list = if left_side { &mut left } else { &mut right };
        let at = before.and_then(|b| list.iter().position(|&x| x == b)).unwrap_or(list.len());
        list.insert(at, c);
        if left == self.left_cfg && right == self.right_cfg {
            return false;
        }
        self.left_cfg = left;
        self.right_cfg = right;
        self.chips_changed = true;
        true
    }

    /// Where the dragged app is drawn: under the pointer, kept among the apps.
    fn dragged_app_x(&self) -> Option<f32> {
        let x = self.hover_at? - self.grab;
        let mut shown = self.geo.apps.iter().filter(|s| s.w > 4.0).map(|s| s.x);
        let first = shown.next()?;
        let (lo, hi) = shown.fold((first, first), |(lo, hi), v| (lo.min(v), hi.max(v)));
        Some(x.clamp(lo, hi))
    }

    /// Where the dragged widget, `w` wide, is drawn: under the pointer.
    fn dragged_chip_x(&self, w: f32) -> Option<f32> {
        let ww = self.window_size().0;
        Some((self.hover_at? - self.grab).clamp(0.0, (ww - w).max(0.0)))
    }

    /// Where each app is drawn right now, by id.
    fn app_visuals(&self) -> Vec<(String, f32)> {
        let dragged = self.dragged_app_x();
        let at = |i: usize, a: &DockApp, s: &Span| match dragged {
            Some(x) if self.dragging == Some(i) => x,
            _ => s.x + a.slide.value,
        };
        self.apps.iter().zip(&self.geo.apps).enumerate().map(|(i, (a, s))| (a.id.clone(), at(i, a, s))).collect()
    }

    /// Where each widget is drawn right now.
    fn chip_visuals(&self) -> Vec<(Chip, f32)> {
        let g = &self.geo;
        let at = |c: Chip, s: &Span| match self.dragged_chip_x(s.w) {
            Some(x) if self.drag_chip == Some(c) => x,
            _ => s.x + self.chip_slide[c as usize].value,
        };
        g.left.iter().chain(&g.right).map(|(c, s)| (*c, at(*c, s))).collect()
    }

    /// The apps and widgets are about to move: keeps where they're drawn now,
    /// so they slide from there to their new places rather than jump. (If
    /// they've moved already since the last frame, what's on screen is
    /// still that earlier note.)
    fn note_slides(&mut self) {
        if self.pending_slides.is_none() {
            self.pending_slides = Some((self.app_visuals(), self.chip_visuals()));
        }
    }

    /// A drag ended: the app or widget settles from under the pointer into
    /// its place.
    fn drop_slides(&mut self) {
        let app = self.dragging.and_then(|i| Some((self.apps.get(i)?.id.clone(), self.dragged_app_x()?)));
        let chip = self.drag_chip.and_then(|c| {
            let g = &self.geo;
            let (_, s) = g.left.iter().chain(&g.right).find(|(k, _)| *k == c)?;
            Some((c, self.dragged_chip_x(s.w)?))
        });
        self.note_slides();
        if let Some((apps, chips)) = &mut self.pending_slides {
            if let Some((id, x)) = app {
                apps.retain(|(a, _)| *a != id);
                apps.push((id, x));
            }
            if let Some((c, x)) = chip {
                chips.retain(|(k, _)| *k != c);
                chips.push((c, x));
            }
        }
        self.dirty = true;
    }

    /// Turns the places noted by `note_slides` into slides, now the apps and
    /// widgets have their new places.
    fn start_slides(&mut self) {
        let Some((apps, chips)) = self.pending_slides.take() else { return };
        for (a, s) in self.apps.iter_mut().zip(&self.geo.apps) {
            if let Some((_, x)) = apps.iter().find(|(id, _)| *id == a.id) {
                a.slide.snap(x - s.x);
                a.slide.set(0.0);
            }
        }
        for (c, s) in self.geo.left.iter().chain(&self.geo.right) {
            if let Some((_, x)) = chips.iter().find(|(k, _)| k == c) {
                let slide = &mut self.chip_slide[*c as usize];
                slide.snap(x - s.x);
                slide.set(0.0);
            }
        }
    }

    /// The widgets' new places after one was dragged, as `taskbar_left` and
    /// `taskbar_right` (once, once the drag is over).
    pub fn take_chips(&mut self) -> Option<(String, String)> {
        if self.drag_chip.is_some() || !std::mem::take(&mut self.chips_changed) {
            return None;
        }
        let names = |l: &[Chip]| l.iter().map(|c| c.name()).collect::<Vec<_>>().join(",");
        Some((names(&self.left_cfg), names(&self.right_cfg)))
    }

    pub fn on_leave(&mut self) {
        self.tracking = false;
        self.quiet = None;
        if self.pressed.is_none() {
            self.hover_at = None;
            self.hovered = None;
        }
        self.dirty = true;
    }

    /// The press ended without a release reaching the taskbar (another
    /// window took the mouse, or the button went up somewhere Windows didn't
    /// tell it): ends any drag where it got to, and forgets the hover.
    pub fn on_pointer_gone(&mut self) {
        if self.dragging.is_some() || self.drag_chip.is_some() {
            self.drop_slides();
        }
        self.pressed = None;
        self.drag_chip = None;
        if self.dragging.take().is_some() {
            self.save_pinned();
        }
        self.tracking = false;
        self.hover_at = None;
        self.hovered = None;
        self.quiet = None;
        self.dirty = true;
    }

    /// Something else took the mouse while a button was down on the taskbar.
    pub fn on_capture_lost(&mut self) {
        if self.pressed.is_some() {
            self.on_pointer_gone();
        }
    }

    /// Mouse pressed at (x, y). What's under it is looked up again here, not
    /// taken from the last mouse move: the buttons shift when an app opens
    /// or closes, so a click without moving the mouse first would otherwise
    /// land on whichever app used to be there (or nothing).
    pub fn on_down(&mut self, x: i32, y: i32) {
        let hit = self.hit(x as f32 / self.k, y as f32 / self.k);
        let along = if self.vertical() { y } else { x };
        if hit != self.hovered {
            self.hovered = hit;
            self.hover_at = Some(along as f32 / self.k);
            self.dirty = true;
        }
        if let Some(h) = self.hovered {
            self.pressed = Some((h, along));
            self.quiet = Some(h);
            unsafe {
                SetCapture(self.hwnd);
            }
            self.dirty = true;
        }
    }

    /// Mouse released at (x, y). Returns what was clicked: what it was
    /// pressed on, if it's still under the pointer.
    pub fn on_up(&mut self, x: i32, y: i32) -> Option<Hot> {
        if self.dragging.is_some() || self.drag_chip.is_some() {
            self.drop_slides();
        }
        let pressed = self.pressed.take();
        let dragged = self.dragging.take().is_some();
        let moved_chip = self.drag_chip.take().is_some();
        unsafe {
            let _ = ReleaseCapture();
        }
        // While the mouse was captured, leaving went unsaid: ask again, so a
        // pointer that's no longer here drops the hover (and its tooltip).
        self.tracking = false;
        self.track();
        self.dirty = true;
        if dragged {
            self.save_pinned();
            return None;
        }
        if moved_chip {
            return None;
        }
        let under = self.hit(x as f32 / self.k, y as f32 / self.k);
        match (pressed, under.or(self.hovered)) {
            (Some((p, _)), Some(h)) if p == h => Some(p),
            _ => None,
        }
    }

    /// Click on an app: launch it, focus it, minimise it or cycle its windows.
    pub fn activate(&mut self, i: usize) {
        // A pin of a program's path in a version folder starts the newest
        // version installed, which may have come since it was pinned.
        if let Some(newer) =
            self.apps.get(i).filter(|a| a.pinned && a.windows.is_empty()).and_then(|a| newest_install(&a.id))
        {
            config::log(&format!("dock: pin {} now points at its newer install {newer}", self.apps[i].id));
            self.apps[i].id = newer.clone();
            self.request_icon(&newer);
            self.save_pinned();
        }
        let Some(app) = self.apps.get_mut(i) else { return };
        if app.windows.is_empty() {
            shell::open(&app.id);
            app.bounce.kick(10.0);
            self.dirty = true;
            return;
        }
        let fg = unsafe { GetForegroundWindow() };
        unsafe {
            match app.windows.iter().position(|&w| w == fg) {
                Some(_) if app.windows.len() == 1 && !IsIconic(fg).as_bool() => {
                    let _ = ShowWindow(fg, SW_MINIMIZE);
                    if !IsIconic(fg).as_bool() {
                        crate::helper::request_minimize(fg);
                    }
                }
                Some(pos) => {
                    let w = app.windows[(pos + 1) % app.windows.len()];
                    focus_window_from(w, self.min_rect(w));
                }
                None => {
                    let w = app.windows[0];
                    focus_window_from(w, self.min_rect(w));
                }
            }
        }
    }

    /// `window` is being minimised (`into`) into its button, or coming back
    /// out of it: the button takes it in with a dip, or lets it go with a hop.
    pub fn on_minimize(&mut self, window: HWND, into: bool) {
        let root = unsafe { GetAncestor(window, GA_ROOTOWNER) };
        if let Some(app) = self.apps.iter_mut().find(|a| a.windows.contains(&window) || a.windows.contains(&root)) {
            app.dip.kick(if into { -9.0 } else { 6.0 });
            self.dirty = true;
        }
    }

    pub fn launch_new(&mut self, i: usize) {
        if let Some(app) = self.apps.get_mut(i) {
            shell::open(&app.id);
            app.bounce.kick(10.0);
            self.dirty = true;
        }
    }

    pub fn launch_admin(&mut self, i: usize) {
        if let Some(app) = self.apps.get_mut(i) {
            shell::open_as_admin(&app.id);
            app.bounce.kick(10.0);
            self.dirty = true;
        }
    }

    pub fn toggle_pin(&mut self, i: usize) {
        if let Some(app) = self.apps.get_mut(i) {
            app.pinned = !app.pinned;
            let keep = app.pinned || !app.windows.is_empty();
            app.presence.set(if keep { 1.0 } else { 0.0 });
            self.save_pinned();
            self.dirty = true;
        }
    }

    pub fn close_all(&self, i: usize) {
        if let Some(app) = self.apps.get(i) {
            for &w in &app.windows {
                unsafe {
                    let _ = PostMessageW(Some(w), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
        }
    }

    /// Ends the app's processes outright, like Task Manager's End task.
    /// File Explorer windows belong to the shell itself, so those are only
    /// asked to close.
    pub fn force_close(&self, i: usize) {
        let Some(app) = self.apps.get(i) else { return };
        let me = unsafe { GetCurrentProcessId() };
        let mut pids: Vec<u32> = Vec::new();
        for &w in &app.windows {
            // No process to end (a suspended Store app has no window of its
            // own), the shell, or Cascade: just ask the window to close.
            let pid = app_pid(w).filter(|&p| {
                p != me && !process_path(p).unwrap_or_default().to_ascii_lowercase().ends_with("\\explorer.exe")
            });
            let Some(pid) = pid else {
                unsafe {
                    let _ = PostMessageW(Some(w), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
                continue;
            };
            if !pids.contains(&pid) {
                pids.push(pid);
            }
        }
        for pid in pids {
            unsafe {
                if let Ok(h) = OpenProcess(PROCESS_TERMINATE, false, pid) {
                    let _ = TerminateProcess(h, 1);
                    let _ = CloseHandle(h);
                }
            }
        }
    }

    // ------------------------------------------------------------- frames --

    /// Whether the taskbar is on screen (not turned off or hidden for a
    /// fullscreen app).
    pub fn visible(&self) -> bool {
        self.shown && self.window_visible
    }

    pub fn wants_frame(&self) -> bool {
        self.shown
            && self.window_visible
            && (self.dirty
                || self.bars_dirty
                || !self.reveal.settled()
                || !self.music_w.settled()
                || self.chip_slide.iter().any(|s| !s.settled())
                || self.apps.iter().any(|a| {
                    !a.presence.settled()
                        || !a.mag.settled()
                        || !a.bounce.settled()
                        || !a.dip.settled()
                        || !a.slide.settled()
                }))
    }

    /// Steps springs; returns true while the size or position is changing.
    pub fn step(&mut self, dt: f32) -> bool {
        let mut moving = self.reveal.step(dt);
        moving |= self.music_w.step(dt);
        let centres: Vec<f32> = self.geo.apps.iter().map(|s| s.centre()).collect();
        for (i, a) in self.apps.iter_mut().enumerate() {
            let target = match (self.hover_at, self.magnify > 0.0 && !self.top_bar, centres.get(i)) {
                (Some(h), true, Some(c)) => {
                    let d = (h - c).abs() / (self.bar_h * 1.6);
                    if d < 1.0 {
                        (1.0 + (std::f32::consts::PI * d).cos()) / 2.0
                    } else {
                        0.0
                    }
                }
                _ => 0.0,
            };
            a.mag.set(target);
            moving |= a.presence.step(dt);
            moving |= a.mag.step(dt);
            moving |= a.bounce.step(dt);
            moving |= a.dip.step(dt);
            moving |= a.slide.step(dt);
        }
        for s in &mut self.chip_slide {
            moving |= s.step(dt);
        }
        // Drop apps that finished sliding out.
        let before = self.apps.len();
        self.apps.retain(|a| a.presence.target > 0.5 || a.presence.value > 0.01);
        if self.apps.len() != before {
            // The apps' places changed under any press or drag.
            self.hovered = None;
            if matches!(self.pressed, Some((Hot::App(_), _))) {
                self.pressed = None;
            }
            if self.dragging.take().is_some() {
                self.save_pinned();
            }
        }
        moving
    }

    pub fn render(
        &mut self,
        gfx: &mut Gfx,
        status: &Status,
        weather: Option<&Weather>,
        tray: &mut Systray,
        wd: &WidgetData,
    ) -> Result<()> {
        let was_dirty = std::mem::take(&mut self.dirty);
        if !self.shown || !self.window_visible {
            return Ok(());
        }
        let k = self.k;
        // App icons at exactly the size they're drawn, so they stay sharp.
        // While magnified (or fading in) they get a bitmap of their own at the
        // size they're drawn, in steps of two pixels, instead of stretching one.
        let icon_px = (self.icon * k).round() as u32;
        // Signing in: the bar rises out of its edge and its apps pop in (see `intro`).
        let napps = self.apps.len();
        let intro = crate::intro::pose(Part::Taskbar).unwrap_or(Pose::REST);
        let pops: Vec<Pose> =
            (0..napps).map(|i| crate::intro::pose(Part::Icon(i, napps)).unwrap_or(Pose::REST)).collect();
        let app_icons: Vec<Option<ID2D1Bitmap>> = (0..self.apps.len())
            .map(|i| {
                let a = &self.apps[i];
                let scale = (1.0 + self.magnify * a.mag.value) * self.seen(a) * pops[i].scale;
                let px = if (scale - 1.0).abs() < 0.01 {
                    icon_px
                } else {
                    ((self.icon * k * scale / 2.0).round() as u32) * 2
                };
                let key = a.id.to_ascii_lowercase();
                self.icons.get_mut(&key).and_then(|ic| ic.at(gfx, px))
            })
            .collect();
        let (inline, overflow) =
            if self.show_tray { (tray.inline(), !tray.overflow().is_empty()) } else { (Vec::new(), false) };
        let tray_px = (16.0 * k).round() as u32;
        let tray_icons: Vec<Option<ID2D1Bitmap>> = inline.iter().map(|&i| tray.bitmap(i, gfx, tray_px)).collect();

        // The window runs the length of the bar's span, with room for
        // tooltips on its inner side.
        let (ww, wh) = self.window_size();
        let along_px = self.span.1 - self.span.0;
        let across_px = (wh * k).ceil() as i32;
        let vertical = self.vertical();
        let (pw, ph) = if vertical { (across_px, along_px) } else { (along_px, across_px) };
        // Auto-hide fades the bar while it sinks a little into its edge.
        let hidden_px = (14.0 * k * (1.0 - self.reveal.value.clamp(0.0, 1.0))) as i32
            + (intro.lift * (self.bar_h + self.margin * 2.0 + 10.0) * k) as i32;
        let pos = match self.edge {
            Edge::Bottom => POINT { x: self.span.0, y: self.line - ph + hidden_px },
            Edge::Top => POINT { x: self.span.0, y: self.line - hidden_px },
            Edge::Left => POINT { x: self.line - hidden_px, y: self.span.0 },
            Edge::Right => POINT { x: self.line - pw + hidden_px, y: self.span.0 },
        };
        // Only the music widget's bars moved: redraw and upload just that.
        let bars_only = std::mem::take(&mut self.bars_dirty) && !was_dirty && self.settled() && self.layer.ready();
        let same_place = self.screen == (RECT { left: pos.x, top: pos.y, right: pos.x + pw, bottom: pos.y + ph });
        if bars_only && same_place && self.render_bars(gfx, wd, pos, pw, ph)? {
            return Ok(());
        }
        self.screen = RECT { left: pos.x, top: pos.y, right: pos.x + pw, bottom: pos.y + ph };
        // The music and weather widgets fit their text.
        let small = &gfx.fonts.small;
        let music_w = wd.media.map(|m| {
            // Measured once per song, not every frame.
            let text = match &self.music_text {
                Some((title, artist, w)) if *title == m.title && *artist == m.artist => *w,
                _ => {
                    let w = gfx.measure(&m.title, small).max(gfx.measure(&m.artist, small));
                    self.music_text = Some((m.title.clone(), m.artist.clone(), w));
                    w
                }
            };
            let bars = if wd.bars.is_some() { MUSIC_BARS } else { 0.0 };
            let w = MUSIC_LEAD + text.clamp(MUSIC_TEXT_MIN, MUSIC_TEXT_MAX).ceil() + bars + MUSIC_BUTTON;
            if self.music_w.value < 1.0 {
                // Appearing: at its size straight away.
                self.music_w.snap(w);
            }
            self.music_w.set(w);
            self.music_w.value
        });
        if music_w.is_none() {
            self.music_w.snap(0.0);
        }
        let weather_w = weather.filter(|_| self.show_weather).map(|wx| {
            let unit = if wx.fahrenheit { "F" } else { "C" };
            let temp = format!("{:.0}\u{b0}{unit}", wx.temp);
            let text = match &self.weather_text {
                Some((t, d, w)) if *t == temp && d == wx.describe() => *w,
                _ => {
                    let w = gfx.measure(&temp, &gfx.fonts.label).max(gfx.measure(wx.describe(), small));
                    self.weather_text = Some((temp, wx.describe().to_string(), w));
                    w
                }
            };
            (WEATHER_ICON_W + text.min(WEATHER_TEXT_MAX) + 10.0).ceil()
        });
        // The top bar's app name, measured once per change.
        if self.top_bar {
            let name = (!self.apps.is_empty()).then(|| self.name(0));
            match name {
                Some(n) if self.active_text.as_ref().is_some_and(|t| t.0 == n) => {}
                Some(n) => {
                    let w = gfx.measure(&n, &gfx.fonts.label).min(ACTIVE_NAME_MAX).ceil();
                    self.active_text = Some((n, w));
                }
                None => self.active_text = None,
            }
        }
        let desks = wd.desks.0;
        self.geo = self.layout(ww, wh, status, &inline, overflow, music_w, weather_w, wd.gpus.len(), desks);
        self.start_slides();
        let g = &self.geo;

        // Blur behind each island, just under this window (placed once the
        // frame is presented). Also while the bar sinks or rises: it follows.
        let glass = self.acrylic && self.reveal.value * intro.alpha > theme::GLASS_FROM;
        let islands: Vec<RECT> = g
            .islands
            .iter()
            .map(|&(x0, x1)| {
                let (x, y, w, h) = self.cell(x0, x1 - x0, g.c0, g.c1 - g.c0);
                RECT {
                    left: pos.x + (x * k).round() as i32,
                    top: pos.y + (y * k).round() as i32,
                    right: pos.x + ((x + w) * k).round() as i32,
                    bottom: pos.y + ((y + h) * k).round() as i32,
                }
            })
            .collect();

        gfx.begin(&mut self.layer, pw, ph, k)?;
        {
            let p = gfx.painter();
            let f = &gfx.fonts;
            let r = self.radius;
            // How deep the bar is (across it).
            let bh = g.c1 - g.c0;
            for &(x0, x1) in &g.islands {
                // Over the blur only the theme's wash (it also keeps the
                // pixels clickable); without blur a solid panel.
                let (x, y, w, h) = self.cell(x0, x1 - x0, g.c0, bh);
                theme::panel(&p, x, y, w, h, r, glass, self.opacity, 0.6 + 0.4 * self.opacity, 1.0);
            }
            let b = self.button();
            // Where the buttons start across the bar.
            let by = g.c0 + (bh - b) / 2.0;
            // Into the screen, across the bar (up on the bottom edge).
            let inward = self.edge.inward();
            let pressed = self.pressed.map(|p| p.0);
            let dragged = self.dragging.map(Hot::App).or(self.drag_chip.map(Chip::hot));
            let hover_bg = |h: Hot| -> Option<Color> {
                if dragged == Some(h) {
                    Some(Color::white(0.14))
                } else if pressed == Some(h) {
                    Some(Color::white(0.05))
                } else if self.hovered == Some(h) {
                    Some(Color::white(0.08))
                } else {
                    None
                }
            };
            // A highlight `s` long along the bar, as deep as a button, `lift` in.
            let highlight = |s: Span, lift: f32, c: Color| {
                let (x, y, w, h) = self.cell(s.x, s.w, by + inward * lift, b);
                p.rrect(x, y, w, h, 5.0, c);
            };

            // Start (none on the top bar).
            if g.start.w > 0.0 {
                if let Some(c) = hover_bg(Hot::Start) {
                    highlight(g.start, 0.0, c);
                }
                let (sx, sy) = self.at(g.start.centre(), by + b / 2.0);
                start_logo(&p, sx, sy, self.icon * 0.92, 1.0);
            }

            // Search: a box with its label, or a round button on an upright taskbar.
            if let Some(s) = g.search {
                let sh = (b - 8.0).min(34.0);
                let a = if self.hovered == Some(Hot::Search) { 0.11 } else { 0.06 };
                if vertical {
                    let (cx, cy) = self.at(s.centre(), g.c0 + bh / 2.0);
                    let (x, y) = (cx - sh / 2.0, cy - sh / 2.0);
                    p.rrect(x, y, sh, sh, sh / 2.0, Color::white(a));
                    p.stroke_rrect(x + 0.5, y + 0.5, sh - 1.0, sh - 1.0, sh / 2.0, Color::white(0.07), 1.0);
                    p.stroke_circle(cx - 1.5, cy - 1.5, 5.5, Color::white(0.75), 1.5);
                    p.line(cx + 2.5, cy + 2.5, cx + 6.0, cy + 6.0, Color::white(0.75), 1.5);
                } else {
                    let sy = g.c0 + (bh - sh) / 2.0;
                    p.rrect(s.x, sy, s.w, sh, sh / 2.0, Color::white(a));
                    p.stroke_rrect(s.x + 0.5, sy + 0.5, s.w - 1.0, sh - 1.0, sh / 2.0, Color::white(0.07), 1.0);
                    let cy = sy + sh / 2.0;
                    p.stroke_circle(s.x + 18.0, cy - 1.0, 5.5, Color::white(0.75), 1.5);
                    p.line(s.x + 22.0, cy + 3.0, s.x + 25.5, cy + 6.5, Color::white(0.75), 1.5);
                    p.text("Search", &f.body, s.x + 32.0, sy, s.w - 36.0, sh, Align::Left, Color::white(0.75));
                }
            }

            // Apps.
            let mut tip: Option<(f32, String)> = None;
            // The dragged app last, so it's drawn over the others.
            let order = (0..self.apps.len()).filter(|&i| self.dragging != Some(i)).chain(self.dragging);
            let held_x = self.dragged_app_x();
            for i in order {
                let Some(a) = self.apps.get(i) else { continue };
                let Some(s) = g.apps.get(i).copied() else { continue };
                let pop = pops.get(i).copied().unwrap_or(Pose::REST);
                let presence = self.seen(a) * pop.alpha;
                if s.w < 2.0 {
                    continue;
                }
                // Under the pointer while it's dragged; the others slide over.
                let lifted = self.dragging == Some(i);
                let s = match held_x {
                    Some(x) if lifted => Span { x, w: s.w },
                    _ => Span { x: s.x + a.slide.value, w: s.w },
                };
                let lift = if lifted { LIFT } else { 0.0 };
                if self.top_bar {
                    // The app in front: its icon, then its name (a click opens
                    // its menu, as an app's name does on a Mac's menu bar).
                    if let Some(c) = hover_bg(Hot::App(i)) {
                        highlight(s, 0.0, c.alpha(presence));
                    }
                    let (ix, iy) = (s.x + b / 2.0, by + b / 2.0);
                    if let Some(bmp) = app_icons.get(i).cloned().flatten() {
                        p.icon(&bmp, ix, iy, presence);
                    }
                    if let Some((name, w)) = &self.active_text {
                        let tx = s.x + b + ACTIVE_NAME_PAD / 2.0;
                        let tw = w.min(s.w - b - ACTIVE_NAME_PAD / 2.0).max(0.0);
                        let c = Color::white(0.92 * presence);
                        p.text(name, &f.label, tx, by, tw, b, Align::Left, c);
                    }
                    continue;
                }
                let cx = s.centre();
                let running = !a.windows.is_empty();
                let active = a.windows.contains(&self.foreground);
                let bg = if active {
                    Some(Color::white(if self.hovered == Some(Hot::App(i)) { 0.11 } else { 0.07 }))
                } else {
                    hover_bg(Hot::App(i))
                };
                if let Some(c) = bg {
                    highlight(s, 0.0, c.alpha(presence));
                }
                let size = self.icon * (1.0 + self.magnify * a.mag.value) * presence * pop.scale;
                // Nudged in from the line that marks it running, and hopping
                // (or dipping) away from the edge (or rising from it, signing in).
                let hop = 1.0 + a.bounce.value.max(0.0) * 6.0 + a.dip.value * 8.0 + lift - pop.lift * 10.0;
                let (ix, iy) = self.at(cx, by + b / 2.0 + inward * hop);
                match app_icons.get(i).cloned().flatten() {
                    // Always pixel for pixel, so it's sharp.
                    Some(bmp) => p.icon(&bmp, ix, iy, presence),
                    None => p.rrect(
                        ix - size * 0.4,
                        iy - size * 0.4,
                        size * 0.8,
                        size * 0.8,
                        size * 0.2,
                        Color::white(0.15 * presence),
                    ),
                }
                if running {
                    let c = if active { theme::accent() } else { Color::white(0.55) };
                    // Along the button's side nearest the screen's edge.
                    let y = if inward < 0.0 { by + b - 3.0 } else { by };
                    let dash = |from: f32, len: f32, c: Color| {
                        let (x, y, w, h) = self.cell(from, len, y, 3.0);
                        p.rrect(x, y, w, h, 1.5, c);
                    };
                    if a.windows.len() < 2 {
                        // One window: a single dash, long when it's the one in front.
                        let w = if active { 16.0 } else { 6.0 };
                        dash(cx - w / 2.0, w, c.alpha(presence));
                    } else {
                        // Several: a long dash and a short one after it, as Windows draws
                        // them, the pair centred under the icon.
                        let (long, short, gap) = if active { (12.0, 4.0, 2.5) } else { (6.0, 3.0, 2.0) };
                        let x = cx - (long + gap + short) / 2.0;
                        dash(x, long, c.alpha(presence));
                        dash(x + long + gap, short, c.alpha(presence * 0.75));
                    }
                }
                if self.hovered == Some(Hot::App(i)) && self.dragging.is_none() && presence > 0.9 && !self.hushed() {
                    tip = Some((cx, self.name(i)));
                }
            }

            // Hidden icons (^), tray icons, status, clock.
            let mid = g.c0 + bh / 2.0;
            if let Some(t) = g.tray {
                if let Some(c) = hover_bg(Hot::Tray) {
                    highlight(t, 0.0, c);
                }
                // The chevron points into the screen, where the flyout opens.
                let (tx, ty) = self.at(t.centre(), mid);
                let turn = match self.edge {
                    Edge::Bottom => 0.0,
                    Edge::Left => 90.0,
                    Edge::Top => 180.0,
                    Edge::Right => 270.0,
                };
                p.rotated(turn, tx, ty, || {
                    p.line(tx - 4.5, ty + 2.0, tx, ty - 2.5, Color::white(0.85), 1.4);
                    p.line(tx, ty - 2.5, tx + 4.5, ty + 2.0, Color::white(0.85), 1.4);
                });
            }
            for (&(i, t), icon) in g.tray_icons.iter().zip(&tray_icons) {
                if let Some(c) = hover_bg(Hot::TrayIcon(i)) {
                    highlight(t, 0.0, c);
                }
                let (tx, ty) = self.at(t.centre(), mid);
                match icon {
                    Some(bmp) => p.icon(bmp, tx, ty, 1.0),
                    None => p.rrect(tx - 7.0, ty - 7.0, 14.0, 14.0, 3.0, Color::white(0.15)),
                }
                if self.hovered == Some(Hot::TrayIcon(i)) {
                    if let Some(icon) = tray.icons.get(i).filter(|_| !self.hushed()) {
                        let first = icon.tip.lines().next().unwrap_or("").trim().to_string();
                        if !first.is_empty() {
                            tip = Some((t.centre(), first));
                        }
                    }
                }
            }

            // Widgets, left and right side.
            let mid_y = mid;
            // The dragged one last, so it's drawn over the others.
            let mut chips: Vec<(Chip, Span)> = g.left.iter().chain(g.right.iter()).copied().collect();
            chips.sort_by_key(|(c, _)| self.drag_chip == Some(*c));
            for (chip, s) in chips {
                // Under the pointer while it's dragged; the others slide over.
                let lifted = self.drag_chip == Some(chip);
                let s = match self.dragged_chip_x(s.w) {
                    Some(x) if lifted => Span { x, w: s.w },
                    _ => Span { x: s.x + self.chip_slide[chip as usize].value, w: s.w },
                };
                let lift = if lifted { LIFT } else { 0.0 };
                let hot = match chip {
                    Chip::Weather => Hot::Weather,
                    Chip::Widgets => Hot::Widgets,
                    c => Hot::Chip(c),
                };
                let hover =
                    hover_bg(hot).or_else(|| if chip == Chip::Music { hover_bg(Hot::MusicToggle) } else { None });
                if let Some(c) = hover {
                    highlight(s, lift, c);
                }
                if vertical {
                    // Stacked, as wide as the bar.
                    let x0 = g.c0 + inward * lift;
                    self.draw_chip_v(&p, f, chip, s, x0, bh, weather, wd);
                    continue;
                }
                let mid_y = mid_y + inward * lift;
                let st = wd.stats;
                let grey = Color::white(0.55);
                let white = Color::white(0.95);
                let two =
                    |top: &str,
                     bottom: &str,
                     top_c: Color,
                     bottom_c: Color,
                     font_b: &windows::Win32::Graphics::DirectWrite::IDWriteTextFormat| {
                        p.text(top, &f.small, s.x, mid_y - 16.0, s.w, 16.0, Align::Center, top_c);
                        p.text(bottom, font_b, s.x, mid_y, s.w, 16.0, Align::Center, bottom_c);
                    };
                match chip {
                    Chip::Weather => {
                        let Some(wx) = weather else { continue };
                        crate::ui::weather_icon(&p, s.x + 18.0, mid_y, 24.0, wx.code, wx.day, 1.0);
                        let unit = if wx.fahrenheit { "F" } else { "C" };
                        let (tx, tw) = (s.x + WEATHER_ICON_W, s.w - WEATHER_ICON_W - 2.0);
                        p.text(
                            &format!("{:.0}\u{b0}{unit}", wx.temp),
                            &f.label,
                            tx,
                            mid_y - 17.0,
                            tw,
                            17.0,
                            Align::Left,
                            white,
                        );
                        p.text(wx.describe(), &f.small, tx, mid_y, tw, 15.0, Align::Left, Color::white(0.6));
                    }
                    Chip::Desktops if self.desk_numbers => {
                        // A numbered box per desktop, the one you're on filled.
                        let (n, current) = wd.desks;
                        let mut x = s.centre() - desk_nums_w(n) / 2.0;
                        for i in 0..n {
                            let on = i == current;
                            let y = mid_y - DESK_NUM_W / 2.0;
                            if on {
                                p.rrect(x, y, DESK_NUM_W, DESK_NUM_W, 5.0, theme::accent());
                            } else {
                                p.stroke_rrect(
                                    x + 0.5,
                                    y + 0.5,
                                    DESK_NUM_W - 1.0,
                                    DESK_NUM_W - 1.0,
                                    5.0,
                                    Color::white(0.35),
                                    1.0,
                                );
                            }
                            let c = if on { Color::white(1.0) } else { Color::white(0.7) };
                            p.text(&(i + 1).to_string(), &f.small, x, y, DESK_NUM_W, DESK_NUM_W, Align::Center, c);
                            x += DESK_NUM_W + DESK_NUM_GAP;
                        }
                    }
                    Chip::Desktops => {
                        // A dot per desktop; the one you're on a longer, lit one.
                        let (n, current) = wd.desks;
                        let mut x = s.centre() - desk_dots_w(n) / 2.0;
                        for i in 0..n {
                            let (dw, c) = if i == current {
                                (DESK_CURRENT_W, theme::accent())
                            } else {
                                (DESK_DOT, Color::white(0.55))
                            };
                            p.rrect(x, mid_y - DESK_DOT / 2.0, dw, DESK_DOT, DESK_DOT / 2.0, c);
                            x += dw + DESK_DOT_GAP;
                        }
                    }
                    Chip::Lang => {
                        let name = crate::lang::short_name(crate::lang::current());
                        p.text(&name, &f.label, s.x, mid_y - 10.0, s.w, 20.0, Align::Center, white);
                    }
                    Chip::Widgets => {
                        let c = Color::white(0.85);
                        for (dx, dy) in [(-4.5, -4.5), (0.5, -4.5), (-4.5, 0.5), (0.5, 0.5)] {
                            p.rrect(s.centre() + dx, mid_y + dy, 4.0, 4.0, 1.2, c);
                        }
                    }
                    Chip::Cpu => two("CPU", &format!("{:.0}%", st.cpu), grey, white, &f.label),
                    Chip::Ram => two("RAM", &format!("{:.0}%", st.ram), grey, white, &f.label),
                    // One column per graphics card: its figure (load, memory or
                    // power), under its number (or name) and temperature.
                    Chip::Gpu if !wd.gpus.is_empty() => {
                        let n = wd.gpus.len();
                        let col = self.gpu_col();
                        for (i, g) in wd.gpus.iter().enumerate() {
                            let cx = s.x + i as f32 * col;
                            let name = if self.gpu_names {
                                g.name.clone()
                            } else if n > 1 {
                                format!("GPU {}", wd.gpu_first + i + 1)
                            } else {
                                "GPU".to_string()
                            };
                            let top = match g.temp.filter(|_| self.gpu_temp) {
                                Some(t) => format!("{name} \u{b7} {t:.0}\u{b0}"),
                                None => name,
                            };
                            let figure = match self.gpu_value {
                                GpuValue::Load => g.load.map(|l| format!("{l:.0}%")),
                                GpuValue::Memory => g.vram_used.map(|u| format!("{u:.1} GB")),
                                GpuValue::Power => g.power.map(|w| format!("{w:.0} W")),
                            };
                            let (figure, c) = match figure {
                                Some(v) => (v, white),
                                None => ("\u{2014}".to_string(), grey),
                            };
                            p.text(&top, &f.small, cx, mid_y - 16.0, col, 16.0, Align::Center, grey);
                            p.text(&figure, &f.label, cx, mid_y, col, 16.0, Align::Center, c);
                        }
                    }
                    Chip::Gpu => match st.gpu {
                        Some(g) => two("GPU", &format!("{g:.0}%"), grey, white, &f.label),
                        None => two("GPU", "\u{2014}", grey, grey, &f.label),
                    },
                    Chip::Net => {
                        two(
                            &format!("\u{2193} {}", sysmon::speed(st.down)),
                            &format!("\u{2191} {}", sysmon::speed(st.up)),
                            white,
                            white,
                            &f.small,
                        );
                    }
                    Chip::Music => self.draw_music(&p, f, s, mid_y, wd),
                }
            }

            if g.status.w > 0.0 {
                if let Some(c) = hover_bg(Hot::Status) {
                    highlight(g.status, 0.0, c);
                }
                let white = Color::white(0.92);
                // Whole pixels everywhere, so the thin strokes stay crisp at
                // any display scale. Side by side, or stacked down an upright bar.
                let first = p.snap(g.status.x + 6.0 + STATUS_ICON / 2.0);
                let across = p.snap(g.c0 + bh / 2.0);
                let centre = |n: usize| self.at(first + n as f32 * STATUS_ICON, across);
                let (x, cy) = centre(0);
                match status.net {
                    Some(icon) => crate::ui::net_icon(&p, x, cy, icon, white, Color::white(0.28)),
                    None => crate::ui::net_icon(&p, x, cy, crate::netstate::Icon::NoNetwork, white, Color::white(0.28)),
                }
                let (x, cy) = centre(1);
                crate::ui::speaker(&p, x, cy, 15.0, status.volume, status.muted, white);
                let (x, cy) = centre(2);
                if let Some((pct, charging)) = status.battery {
                    let sw = p.px(1.0);
                    let (bx, ty) = (p.snap_line(x - 8.0, sw), p.snap_line(cy - 4.5, sw));
                    p.stroke_rrect(bx, ty, 15.0, 9.0, 2.0, white, sw);
                    p.rrect(bx + 15.5, p.snap(cy - 1.5), 1.5, 3.0, 0.7, white);
                    let c = if charging {
                        Color(0.45, 0.9, 0.5, 1.0)
                    } else if pct <= 20 {
                        Color(1.0, 0.4, 0.35, 1.0)
                    } else {
                        white
                    };
                    p.rrect(bx + 1.5, ty + 1.5, 12.0 * pct as f32 / 100.0, 6.0, 1.0, c);
                    if charging {
                        crate::ui::bolt(&p, bx + 7.5, ty + 4.5, 11.0, 1.0);
                    }
                    if self.battery_percent {
                        let text = format!("{pct}%");
                        if vertical {
                            // Under the battery.
                            p.text(&text, &f.small, g.c0, cy + 8.0, bh, 16.0, Align::Center, white);
                        } else {
                            p.text(&text, &f.small, bx + 21.0, cy - 8.0, BATTERY_PCT_W, 16.0, Align::Left, white);
                        }
                    }
                }
            }
            if g.clock.w > 0.0 {
                if let Some(c) = hover_bg(Hot::Clock) {
                    highlight(g.clock, 0.0, c);
                }
                let c = Color::white(0.95);
                if vertical {
                    // The time over a short date, as wide as the bar.
                    let (time, date) = clock_text_short();
                    let y = g.clock.centre();
                    p.text(&time, &f.small, g.c0, y - 16.0, bh, 16.0, Align::Center, c);
                    p.text(&date, &f.small, g.c0, y, bh, 16.0, Align::Center, Color::white(0.7));
                } else {
                    let (time, date) = clock_text();
                    let cy = g.c0 + bh / 2.0;
                    p.text(&time, &f.small, g.clock.x, cy - 16.0, g.clock.w - 8.0, 16.0, Align::Right, c);
                    p.text(&date, &f.small, g.clock.x, cy, g.clock.w - 8.0, 16.0, Align::Right, c);
                }
            }

            // Tooltip off the hovered app or tray icon, on the bar's inner side.
            if let Some((cx, name)) = tip {
                let room = if vertical { TIP_SIDE - 20.0 } else { ww - 20.0 };
                let tw = gfx.measure(&name, &f.body).min(room);
                let (lw, lh) = (tw + 20.0, 28.0);
                let (lx, ly) = match self.edge {
                    Edge::Bottom => ((cx - lw / 2.0).clamp(4.0, ww - lw - 4.0), g.c0 - lh - 8.0),
                    Edge::Top => ((cx - lw / 2.0).clamp(4.0, ww - lw - 4.0), g.c1 + 8.0),
                    Edge::Left => (g.c1 + 8.0, (cx - lh / 2.0).clamp(4.0, ww - lh - 4.0)),
                    Edge::Right => (g.c0 - lw - 8.0, (cx - lh / 2.0).clamp(4.0, ww - lh - 4.0)),
                };
                p.rrect(lx, ly, lw, lh, 6.0, Color(0.16, 0.16, 0.17, 0.97));
                p.stroke_rrect(lx + 0.5, ly + 0.5, lw - 1.0, lh - 1.0, 6.0, Color::white(0.1), 1.0);
                p.text(&name, &f.body, lx, ly, lw, lh, Align::Center, Color::white(0.95));
            }
        }
        let alpha = (self.reveal.value.clamp(0.0, 1.0) * intro.alpha * 255.0) as u8;
        gfx.present(&self.layer, self.hwnd, pos, pw, ph, alpha)?;
        for (i, b) in self.backdrops.iter_mut().enumerate() {
            match islands.get(i) {
                Some(&rect) if glass => self.dirty |= b.track(rect, None, self.hwnd),
                Some(&rect) => b.hold(rect),
                None => b.hide(),
            }
        }
        if self.autohide && self.reveal.target == 0.0 && self.reveal.value < 0.01 && self.window_visible {
            // Fully faded out: stop covering anything.
            self.hide_window();
        }
        Ok(())
    }

    /// Widget `chip` on an upright taskbar, stacked in `s` down the bar and
    /// across it from `x0`, `bw` wide: the same things as on a lying one,
    /// over each other and shorter (the music widget is its album art over
    /// the play button, the network speeds are short).
    #[allow(clippy::too_many_arguments)]
    fn draw_chip_v(
        &self,
        p: &Painter,
        f: &Fonts,
        chip: Chip,
        s: Span,
        x0: f32,
        bw: f32,
        weather: Option<&Weather>,
        wd: &WidgetData,
    ) {
        let st = wd.stats;
        let grey = Color::white(0.55);
        let white = Color::white(0.95);
        let cx = x0 + bw / 2.0;
        let mid = s.centre();
        // A label over a figure, `y` down from the top of the widget.
        let two = |top: &str, bottom: &str, top_c: Color, bottom_c: Color, y: f32| {
            let font_b = if bottom.chars().count() > 5 { &f.small } else { &f.label };
            p.text(top, &f.small, x0, y + 2.0, bw, 16.0, Align::Center, top_c);
            p.text(bottom, font_b, x0, y + 18.0, bw, 16.0, Align::Center, bottom_c);
        };
        match chip {
            Chip::Weather => {
                let Some(wx) = weather else { return };
                crate::ui::weather_icon(p, cx, s.x + 16.0, 24.0, wx.code, wx.day, 1.0);
                let unit = if wx.fahrenheit { "F" } else { "C" };
                let temp = format!("{:.0}\u{b0}{unit}", wx.temp);
                p.text(&temp, &f.small, x0, s.x + 29.0, bw, 16.0, Align::Center, white);
            }
            Chip::Music => {
                let Some(m) = wd.media else { return };
                let art = 28.0;
                let (ax, ay) = (cx - art / 2.0, s.x + 4.0);
                match &wd.art {
                    Some(bmp) => p.image(bmp, ax, ay, art, art, 1.0),
                    None => p.rrect(ax, ay, art, art, 5.0, Color::white(0.12)),
                }
                // Play / pause, in the widget's last 30 (where a click toggles it).
                let (by, c) = (s.x + s.w - 16.0, Color::white(0.92));
                if self.hovered == Some(Hot::MusicToggle) {
                    p.circle(cx, by, 12.0, Color::white(0.10));
                }
                if m.playing {
                    p.rrect(cx - 4.5, by - 5.5, 3.2, 11.0, 1.0, c);
                    p.rrect(cx + 1.3, by - 5.5, 3.2, 11.0, 1.0, c);
                } else {
                    p.polygon(&[(cx - 3.5, by - 6.0), (cx - 3.5, by + 6.0), (cx + 5.5, by)], c);
                }
            }
            Chip::Desktops => {
                // Down the bar: a box or a dot per desktop, the one you're on lit.
                let (n, current) = wd.desks;
                if self.desk_numbers {
                    let mut y = mid - desk_nums_w(n) / 2.0;
                    for i in 0..n {
                        let on = i == current;
                        let x = cx - DESK_NUM_W / 2.0;
                        if on {
                            p.rrect(x, y, DESK_NUM_W, DESK_NUM_W, 5.0, theme::accent());
                        } else {
                            let w = DESK_NUM_W - 1.0;
                            p.stroke_rrect(x + 0.5, y + 0.5, w, w, 5.0, Color::white(0.35), 1.0);
                        }
                        let c = if on { Color::white(1.0) } else { Color::white(0.7) };
                        p.text(&(i + 1).to_string(), &f.small, x, y, DESK_NUM_W, DESK_NUM_W, Align::Center, c);
                        y += DESK_NUM_W + DESK_NUM_GAP;
                    }
                } else {
                    let mut y = mid - desk_dots_w(n) / 2.0;
                    for i in 0..n {
                        let (dh, c) = if i == current {
                            (DESK_CURRENT_W, theme::accent())
                        } else {
                            (DESK_DOT, Color::white(0.55))
                        };
                        p.rrect(cx - DESK_DOT / 2.0, y, DESK_DOT, dh, DESK_DOT / 2.0, c);
                        y += dh + DESK_DOT_GAP;
                    }
                }
            }
            Chip::Lang => {
                let name = crate::lang::short_name(crate::lang::current());
                p.text(&name, &f.label, x0, mid - 10.0, bw, 20.0, Align::Center, white);
            }
            Chip::Widgets => {
                let c = Color::white(0.85);
                for (dx, dy) in [(-4.5, -4.5), (0.5, -4.5), (-4.5, 0.5), (0.5, 0.5)] {
                    p.rrect(cx + dx, mid + dy, 4.0, 4.0, 1.2, c);
                }
            }
            Chip::Cpu => two("CPU", &format!("{:.0}%", st.cpu), grey, white, s.x),
            Chip::Ram => two("RAM", &format!("{:.0}%", st.ram), grey, white, s.x),
            // One block per graphics card, stacked: its number over its figure.
            Chip::Gpu if !wd.gpus.is_empty() => {
                let n = wd.gpus.len();
                for (i, g) in wd.gpus.iter().enumerate() {
                    let name = if n > 1 { format!("GPU{}", wd.gpu_first + i + 1) } else { "GPU".to_string() };
                    let figure = match self.gpu_value {
                        GpuValue::Load => g.load.map(|l| format!("{l:.0}%")),
                        GpuValue::Memory => g.vram_used.map(|u| format!("{u:.1}G")),
                        GpuValue::Power => g.power.map(|w| format!("{w:.0}W")),
                    };
                    let (figure, c) = match figure {
                        Some(v) => (v, white),
                        None => ("\u{2014}".to_string(), grey),
                    };
                    two(&name, &figure, grey, c, s.x + i as f32 * CHIP_STAT_V);
                }
            }
            Chip::Gpu => match st.gpu {
                Some(g) => two("GPU", &format!("{g:.0}%"), grey, white, s.x),
                None => two("GPU", "\u{2014}", grey, grey, s.x),
            },
            Chip::Net => {
                let (down, up) = (short_speed(st.down), short_speed(st.up));
                p.text(&format!("\u{2193}{down}"), &f.small, x0, s.x + 2.0, bw, 16.0, Align::Center, white);
                p.text(&format!("\u{2191}{up}"), &f.small, x0, s.x + 18.0, bw, 16.0, Align::Center, white);
            }
        }
    }

    /// The music widget at `s`: art, title and artist, the visualizer's bars
    /// and the play / pause button.
    fn draw_music(&self, p: &Painter, f: &Fonts, s: Span, mid_y: f32, wd: &WidgetData) {
        let Some(m) = wd.media else { return };
        let (white, grey) = (Color::white(0.95), Color::white(0.55));
        let art = 28.0;
        match &wd.art {
            Some(bmp) => p.image(bmp, s.x + 4.0, mid_y - art / 2.0, art, art, 1.0),
            None => p.rrect(s.x + 4.0, mid_y - art / 2.0, art, art, 5.0, Color::white(0.12)),
        }
        // Bars moving with the music, between the title and the button.
        let viz = if wd.bars.is_some() { MUSIC_BARS } else { 0.0 };
        let tw = s.w - MUSIC_LEAD - MUSIC_BUTTON - viz;
        if let Some((levels, c)) = &wd.bars {
            let x = s.x + s.w - MUSIC_BUTTON - viz + 2.0;
            crate::ui::spectrum(p, levels, x, mid_y + 9.0, 28.0, 7, 17.0, c.alpha(0.95));
        }
        p.text(&m.title, &f.small, s.x + MUSIC_LEAD, mid_y - 16.0, tw, 16.0, Align::Left, white);
        p.text(&m.artist, &f.small, s.x + MUSIC_LEAD, mid_y, tw, 16.0, Align::Left, grey);
        // Play / pause.
        let (bx, c) = (s.x + s.w - 16.0, Color::white(0.92));
        if self.hovered == Some(Hot::MusicToggle) {
            p.circle(bx, mid_y, 12.0, Color::white(0.10));
        }
        if m.playing {
            p.rrect(bx - 4.5, mid_y - 5.5, 3.2, 11.0, 1.0, c);
            p.rrect(bx + 1.3, mid_y - 5.5, 3.2, 11.0, 1.0, c);
        } else {
            p.polygon(&[(bx - 3.5, mid_y - 6.0), (bx - 3.5, mid_y + 6.0), (bx + 5.5, mid_y)], c);
        }
    }

    /// Whether anything but the visualizer's bars could look different from
    /// the last frame (a spring still moving, or something marked dirty).
    fn settled(&self) -> bool {
        self.reveal.settled()
            && self.music_w.settled()
            && self.chip_slide.iter().all(|s| s.settled())
            && self.apps.iter().all(|a| {
                a.presence.settled() && a.mag.settled() && a.bounce.settled() && a.dip.settled() && a.slide.settled()
            })
    }

    /// Redraws only the music widget, for the visualizer's bars: its patch of
    /// the island behind it and the widget, uploaded as that rect alone.
    /// False if there's no music widget on the last frame to redraw.
    fn render_bars(&mut self, gfx: &mut Gfx, wd: &WidgetData, pos: POINT, pw: i32, ph: i32) -> Result<bool> {
        if self.vertical() {
            // An upright taskbar's music widget has no bars: nothing to redraw.
            return Ok(true);
        }
        let g = &self.geo;
        let Some(&(_, s)) = g.left.iter().chain(g.right.iter()).find(|(c, _)| *c == Chip::Music) else {
            return Ok(false);
        };
        let Some(&(x0, x1)) = g.islands.iter().find(|(x0, x1)| s.x >= *x0 && s.x + s.w <= *x1) else {
            return Ok(false);
        };
        let k = self.k;
        let bh = g.c1 - g.c0;
        let b = self.button();
        let by = g.c0 + (bh - b) / 2.0;
        let part = RECT {
            left: ((s.x * k).floor() as i32).max(0),
            top: ((by * k).floor() as i32).max(0),
            right: (((s.x + s.w) * k).ceil() as i32).min(pw),
            bottom: (((by + b) * k).ceil() as i32).min(ph),
        };
        if part.right <= part.left || part.bottom <= part.top {
            return Ok(false);
        }
        let glass = self.acrylic && self.reveal.value > theme::GLASS_FROM;
        gfx.begin_part(&mut self.layer, pw, ph, part, k)?;
        {
            let p = gfx.painter();
            let g = &self.geo;
            // The same island and hover as in a full frame, so the pixels match.
            let r = self.radius;
            theme::panel(&p, x0, g.c0, x1 - x0, bh, r, glass, self.opacity, 0.6 + 0.4 * self.opacity, 1.0);
            let pressed = self.pressed.map(|p| p.0);
            let hover = [Hot::Chip(Chip::Music), Hot::MusicToggle].into_iter().find_map(|h| {
                if pressed == Some(h) {
                    Some(Color::white(0.05))
                } else if self.hovered == Some(h) {
                    Some(Color::white(0.08))
                } else {
                    None
                }
            });
            if let Some(c) = hover {
                p.rrect(s.x, by, s.w, b, 5.0, c);
            }
            self.draw_music(&p, &gfx.fonts, s, g.c0 + bh / 2.0, wd);
        }
        let alpha = (self.reveal.value.clamp(0.0, 1.0) * 255.0) as u8;
        gfx.present_part(&self.layer, self.hwnd, pos, pw, ph, alpha, part)?;
        Ok(true)
    }

    /// A rect in the window (layout units, as `cell` gives) on the screen.
    fn to_screen(&self, (x, y, w, h): (f32, f32, f32, f32)) -> RECT {
        let k = self.k;
        RECT {
            left: self.screen.left + (x * k) as i32,
            top: self.screen.top + (y * k) as i32,
            right: self.screen.left + ((x + w) * k) as i32,
            bottom: self.screen.top + ((y + h) * k) as i32,
        }
    }

    /// A point along the bar (layout units) as a screen coordinate along its edge.
    fn along_screen(&self, a: f32) -> i32 {
        let start = if self.vertical() { self.screen.top } else { self.screen.left };
        start + (a * self.k) as i32
    }

    /// Where `window`'s button is on screen (pixels), for Windows to shrink
    /// the window into as it's minimised (and grow it out of as it comes
    /// back). None if it has no button here, or the taskbar isn't showing.
    pub fn min_rect(&self, window: HWND) -> Option<RECT> {
        if !self.shown {
            return None;
        }
        let root = unsafe { GetAncestor(window, GA_ROOTOWNER) };
        let i = self.apps.iter().position(|a| a.windows.contains(&window) || a.windows.contains(&root))?;
        let span = self.geo.apps.get(i).filter(|s| s.w > 4.0)?;
        let g = &self.geo;
        Some(self.to_screen(self.cell(span.x, span.w, g.c0, g.c1 - g.c0)))
    }

    /// The bar in screen pixels (for the hidden tray window).
    pub fn bar_rect(&self) -> RECT {
        let g = &self.geo;
        let len = self.window_size().0;
        self.to_screen(self.cell(self.margin, len - 2.0 * self.margin, g.c0, g.c1 - g.c0))
    }

    /// The bar's inner side (screen pixels, across it) where it sits fully
    /// revealed, so a pop-up doesn't land on a bar that is still sliding in
    /// from auto-hide.
    fn inner_line(&self) -> i32 {
        let k = self.k;
        let sunk = (14.0 * k * (1.0 - self.reveal.value.clamp(0.0, 1.0))) as i32;
        let g = &self.geo;
        match self.edge {
            Edge::Bottom => self.screen.top - sunk + (g.c0 * k) as i32,
            Edge::Top => self.screen.top + sunk + (g.c1 * k) as i32,
            Edge::Left => self.screen.left + sunk + (g.c1 * k) as i32,
            Edge::Right => self.screen.left - sunk + (g.c0 * k) as i32,
        }
    }

    /// Where a pop-up from the taskbar goes: `gap` layout units off the
    /// bar's inner side, lined up `along` it. With the taskbar not showing,
    /// against the edge of the work area on the taskbar's edge instead.
    pub fn anchor(&self, along: Along, gap: f32) -> Anchor {
        let line = if self.shown { self.inner_line() } else { self.edge.side_of(shell::work_area_of(self.monitor)) };
        Anchor { edge: self.edge, line, along, bounds: self.monitor }.further((gap * self.k) as i32)
    }

    /// Along the bar (screen pixels): the middle of app `i` (for the preview).
    pub fn app_at(&self, i: usize) -> i32 {
        self.along_screen(self.geo.apps.get(i).map(|s| s.centre()).unwrap_or(0.0))
    }

    /// Along the bar: the Start button's start (its left edge, or top).
    pub fn start_at(&self) -> i32 {
        self.along_screen(self.geo.start.x)
    }

    /// Along the bar: the middle of the ^ button.
    pub fn tray_button_at(&self) -> i32 {
        self.along_screen(self.geo.tray.map(|t| t.centre()).unwrap_or(0.0))
    }

    /// Along the bar: its far end (right, or bottom), where the widgets panel lines up.
    pub fn bar_end(&self) -> i32 {
        let r = self.bar_rect();
        if self.vertical() {
            r.bottom
        } else {
            r.right
        }
    }

    /// Along the bar: where the Start menu's start lines up (its left edge,
    /// or top on an upright taskbar) when the taskbar is left-aligned (or
    /// Start is alone at the far end), or None when centred.
    pub fn start_anchor(&self) -> Option<i32> {
        if self.start_left {
            // The menu lines up with the Start button's island at the far end.
            return Some(self.along_screen(self.margin));
        }
        self.left.then(|| self.along_screen((self.geo.start.x - 4.0).max(self.margin)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(top: bool) -> Dock {
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut d = if top {
            Dock::new_top_bar(HWND::default(), HWND::default(), tx, Vec::new())
        } else {
            Dock::new(HWND::default(), HWND::default(), tx, Vec::new())
        };
        d.span = (0, 1920);
        d.k = 1.0;
        d.edge = Edge::Top;
        d
    }

    #[test]
    fn launcher_pins_take_their_apps_windows() {
        let opera = r"c:\users\a\appdata\local\programs\opera\launcher.exe";
        assert!(same_install(opera, r"c:\users\a\appdata\local\programs\opera\124.0.5705.42\opera.exe"));
        let discord = r"c:\users\a\appdata\local\discord\update.exe";
        assert!(same_install(discord, r"c:\users\a\appdata\local\discord\app-1.0.9213\discord.exe"));
        let gx = r"c:\users\a\appdata\local\programs\opera gx\launcher.exe";
        assert!(same_install(gx, r"c:\users\a\appdata\local\programs\opera gx\124.0\opera.exe"));
        // Not another app that happens to live beside or below it.
        assert!(!same_install(discord, r"c:\users\a\appdata\local\discord\app-1.0.9213\crashpad.exe"));
        assert!(!same_install(opera, r"c:\users\a\appdata\local\programs\steam\steam.exe"));
        assert!(!same_install(opera, r"c:\users\a\appdata\local\programs\operabackup\opera.exe"));
        // Steam's window is its web helper, in a folder below steam.exe.
        let steam = r"c:\program files (x86)\steam\steam.exe";
        assert!(same_install(steam, r"c:\program files (x86)\steam\bin\cef\cef.win7x64\steamwebhelper.exe"));
        // But not a game in its library, whatever it's called.
        let game = r"c:\program files (x86)\steam\steamapps\common\steamvr\bin\win64\steamtours.exe";
        assert!(!same_install(steam, game));
        // Nor anything of Windows' own, which all shares one folder.
        let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into()).to_lowercase();
        assert!(!same_install(&format!(r"{windir}\explorer.exe"), &format!(r"{windir}\windows\windows.exe")));
    }

    #[test]
    fn versioned_pins_follow_updates() {
        let old = r"c:\users\a\appdata\local\discord\app-1.0.9218\discord.exe";
        let new = r"c:\users\a\appdata\local\discord\app-1.0.9219\discord.exe";
        assert!(same_program(old, new));
        assert!(version_key(new) > version_key(old));
        assert!(version_key(r"c:\x\1.10\x.exe") > version_key(r"c:\x\1.9\x.exe"));
        // Not another program in the same version folder.
        assert!(!same_program(old, r"c:\users\a\appdata\local\discord\app-1.0.9219\crashpad.exe"));
        // Nor Discord's other channels.
        assert!(!same_program(old, r"c:\users\a\appdata\local\discordptb\app-1.0.1100\discordptb.exe"));
        // Opera's and other version folders, with or without a prefix.
        assert!(same_program(r"c:\p\opera\124.0.5705.42\opera.exe", r"c:\p\opera\125.0.1\opera.exe"));
        assert!(same_program(r"c:\p\app\v2.3\app.exe", r"c:\p\app\v2.4-beta.1\app.exe"));
        // Folders that only look a bit like versions stay as they are.
        for seg in ["app", "x64", "2024", "win7x64", "app-", "1.", "cef.win7x64"] {
            assert!(!is_version_dir(seg), "{seg}");
        }
        assert!(is_program_path(r"C:\Users\a\Discord\app-1.0\Discord.exe"));
        assert!(!is_program_path(r"shell:AppsFolder\com.squirrel.Discord.Discord"));
        assert!(!is_program_path("cascade-app:Cascade.Files"));
    }

    #[test]
    fn newest_install_finds_the_updated_folder() {
        let root = std::env::temp_dir().join(format!("cascade-dock-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for v in ["app-1.0.9218", "app-1.0.9219", "app-1.0.900"] {
            std::fs::create_dir_all(root.join(v)).unwrap();
            std::fs::write(root.join(v).join("Discord.exe"), b"").unwrap();
        }
        std::fs::create_dir_all(root.join("app-1.0.9999")).unwrap(); // no Discord.exe in it
        let base = root.to_string_lossy().replace('/', "\\");
        // Only run where paths look like Windows' (a drive letter).
        if is_program_path(&format!("{base}\\app-1.0.9218\\Discord.exe")) {
            let got = newest_install(&format!("{base}\\app-1.0.9218\\Discord.exe"));
            assert_eq!(
                got.map(|p| p.to_lowercase()),
                Some(format!("{base}\\app-1.0.9219\\Discord.exe").to_lowercase())
            );
            assert_eq!(newest_install(&format!("{base}\\app-1.0.9219\\Discord.exe")), None);
            // The pinned folder is gone: still the newest one left.
            let got = newest_install(&format!("{base}\\app-1.0.5\\Discord.exe"));
            assert!(got.is_some_and(|p| p.to_lowercase().contains("app-1.0.9219")));
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn merged_row_splits_around_the_notch() {
        let mut d = bar(false);
        d.full = true;
        d.notch_gap = Some((850, 1070));
        let g = d.layout(1920.0, 100.0, &Status::default(), &[], false, None, None, 0, 0);
        let m = d.margin;
        assert_eq!(g.islands, vec![(m, 850.0), (1070.0, 1920.0 - m)]);
        // Start and the apps run from the left, clear of the notch.
        assert_eq!(g.start.x, m + d.padding);
    }

    #[test]
    fn top_bar_holds_the_app_in_front_and_no_start() {
        let mut d = bar(true);
        d.full = false;
        d.left = true;
        d.show_search = false;
        let mut app = DockApp::new("files".into(), false);
        app.presence.snap(1.0);
        d.apps.push(app);
        d.active_text = Some(("Files".into(), 40.0));
        let g = d.layout(1920.0, 100.0, &Status::default(), &[], false, None, None, 0, 0);
        assert_eq!(g.start.w, 0.0);
        let (m, pad, b) = (d.margin, d.padding, d.button());
        let left = g.islands[0];
        assert_eq!(left.0, m);
        assert!((left.1 - (m + 2.0 * pad + b + 40.0 + ACTIVE_NAME_PAD)).abs() < 0.01);
        // The clock and status icons in a pill at the far right.
        assert_eq!(g.islands.last().map(|i| i.1), Some(1920.0 - m));
        assert_eq!(g.islands.len(), 2);
    }
}
