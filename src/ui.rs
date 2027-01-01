//! The app core: windows, the message loop, the notch (state, layout, input,
//! drawing) and the glue to the dock and previews.
//!
//! Idle cost is zero: the thread blocks in GetMessage until something
//! happens (hover, media/volume/window event, timer). Frames are only
//! produced while a spring is moving, paced by a high-resolution timer.

use std::cell::RefCell;
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::core::{w, Result, BOOL, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Globalization::{
    GetDateFormatEx, GetTimeFormatEx, ENUM_DATE_FORMATS_FLAGS, TIME_FORMAT_FLAGS, TIME_NOSECONDS,
    TIME_NOTIMEMARKER,
};
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetCapture, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_LBUTTON,
    VK_MENU, VK_RBUTTON,
};
use windows::Win32::UI::Shell::{ABN_FULLSCREENAPP, ABN_POSCHANGED};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::audio::{self, Visualizer, Volume, BANDS};
use crate::backdrop::{self, Backdrop};
use crate::brightness;
use crate::bt;
use crate::calendar;
use crate::clipboard::{self, ClipCmd, ClipMenu};
use crate::config::{self, Config};
use crate::deskosd::{self, DeskOsd};
use crate::desktops::{self, Desktops};
use crate::devices::{self, Device};
use crate::dock::{self, Dock, Hot as DockHot};
use crate::gfx::{Align, Color, Edge, Fonts, Gfx, Layer, Painter};
use crate::helper;
use crate::icons::{self, IconResult};
use crate::ics::{self, DAY};
use crate::keyhook;
use crate::launcher::{self, AppEntry, Launcher};
use crate::media::{self, Art, MediaCmd, MediaInfo};
use crate::mixer::Mixer;
use crate::mouseedge;
use crate::msg;
use crate::notifications::{self, NotifCmd};
use crate::packages::notes::Did;
use crate::pomodoro::{Pomodoro, QuickTimer};
use crate::preview::{self, Preview};
use crate::quickmenu::{self, QuickMenu};
use crate::radios::{self, Kind, RadioCmd, Radios};
use crate::settings::{Change, Settings};
use crate::shell::{self, AppCmd, MenuCmd, MenuState, PinCmd, Tray};
use crate::shellmode;
use crate::spring::Spring;
use crate::switcher::Switcher;
use crate::sysmon::{self, Readings, StatsCmd};
use crate::systray::{self, Flyout, Systray};
use crate::theme;
use crate::update;
use crate::weather::{self, Weather};
use crate::widgets::{self, Widgets};
use crate::wifi;

mod netlists;
use netlists::{BtPage, Field, WifiPage};

/// Width of the concave flares joining the notch to the screen edge.
const EAR: f32 = crate::notchpop::EAR;
const PEEK_MS: u32 = 1600;
/// How long the notch stays open from the status icons if the pointer never
/// moves onto it.
const PINNED_MS: u32 = 6000;

/// The top bar's index among the taskbars (see `dock_ref`).
const TOP_BAR: usize = usize::MAX;

// Notch timers.
const TIMER_EXPAND: usize = 1;
const TIMER_COLLAPSE: usize = 2;
const TIMER_PEEK: usize = 3;
const TIMER_TICK: usize = 4;
const TIMER_FLYOUT: usize = 5;
const TIMER_POMODORO: usize = 6;
const TIMER_KEYFIX: usize = 7;
const TIMER_SWITCH: usize = 9;
// Dock timers (on the dock window).
const TIMER_SCAN: usize = 10;
const TIMER_DOCK_HIDE: usize = 11;
const TIMER_PREVIEW_SHOW: usize = 12;
const TIMER_PREVIEW_HIDE: usize = 13;
const TIMER_CLOCK: usize = 14;
const TIMER_SCAN2: usize = 16;
const TIMER_TRAYSYNC: usize = 17;
const TIMER_NOTIFS: usize = 18;
/// Pastes a clipboard item once the app it's for is in front again.
/// Refreshes Liquid Glass's bent edges (see `lens`).
const TIMER_LENS: usize = 19;
const TIMER_PASTE: usize = 20;
/// The next moment the calendar needs a look: a countdown to show or step,
/// or an event starting.
const TIMER_CAL: usize = 21;
/// Started at sign-in before Explorer: looks for its taskbar until it's up.
const TIMER_SHELL: usize = 22;
/// While something on a taskbar is hovered: checks the pointer is really
/// still there (see `check_hover`).
const TIMER_HOVER: usize = 23;
/// After waking, unlocking or the screen coming on: puts everything back
/// (twice, as the displays can take a few seconds to settle).
const TIMER_WAKE: usize = 24;
const TIMER_WAKE2: usize = 25;
/// While the notch is hidden for a fullscreen app: checks one is still there
/// (see `check_fullscreen`).
const TIMER_FULLSCREEN: usize = 26;
/// Shell mode: looks now and then whether a fullscreen app is in front (one
/// that went fullscreen without any window changing hands says nothing).
const TIMER_SHELLPOLL: usize = 27;
/// Shell mode: moves the stubs of minimised windows off the screen (see `shellmode::park_minimized`).
const TIMER_PARK: usize = 28;
/// Types the emoji picked, once the app it's for is back in front.
const TIMER_EMOJI: usize = 29;
/// While the widgets panel is open with its Timers or World clocks card: a
/// redraw each second (nothing while it's closed).
const TIMER_WIDGETS: usize = 30;
/// Looks for a maximised window on each screen, for the taskbar that turns
/// full width then (`taskbar_auto_full`). Only runs with that on.
const TIMER_MAXED: usize = 32;
/// Every few seconds: looks whether Quiet hours have ended (see `check_quiet`).
const TIMER_QUIET: usize = 33;
/// While the record key's recording runs and the notch shows it: a redraw each
/// second (the time, the blinking dot).
const TIMER_REC: usize = 34;
/// The mixer's level meters, while Controls is open.
const TIMER_METER: usize = 35;
const METER_MS: u32 = 33;
/// Clock's alarms and timers (see `clockhost`): a look each second while
/// one runs or rings, else every few seconds for Clock's edits.
const TIMER_ALARMS: usize = 36;

/// Not exported by the `windows` crate features we enable.
const WM_MOUSELEAVE: u32 = 0x02A3;
/// The Windows accent colour changed (Tinted Glass follows it).
const WM_DWMCOLORIZATIONCOLORCHANGED: u32 = 0x0320;
const WM_POWERBROADCAST: u32 = 0x0218;
/// In a `WM_POWERBROADCAST`: the charger was plugged in or out, or the
/// battery's level changed.
const PBT_APMPOWERSTATUSCHANGE: usize = 0x000A;
const PBT_APMRESUMESUSPEND: usize = 0x0007;
const PBT_APMSUSPEND: usize = 0x0004;
const PBT_APMRESUMEAUTOMATIC: usize = 0x0012;
/// Sent for a session's lock, unlock and so on (see `WTSRegisterSessionNotification`).
const WM_WTSSESSION_CHANGE: u32 = 0x02B1;
const WTS_SESSION_LOCK: usize = 7;
const WTS_SESSION_UNLOCK: usize = 8;
const WTS_CONSOLE_CONNECT: usize = 1;
const WM_DEVICECHANGE: u32 = 0x0219;

const EVENT_SYSTEM_FOREGROUND: u32 = 0x0003;
const EVENT_SYSTEM_MOVESIZEEND: u32 = 0x000B;
const EVENT_SYSTEM_MINIMIZESTART: u32 = 0x0016;
const EVENT_SYSTEM_MINIMIZEEND: u32 = 0x0017;
const EVENT_OBJECT_SHOW: u32 = 0x8002;
const EVENT_OBJECT_CLOAKED: u32 = 0x8017;
const EVENT_OBJECT_UNCLOAKED: u32 = 0x8018;

const BLACK: Color = crate::notchpop::BLACK;
const GREEN: Color = Color(0.40, 0.85, 0.50, 1.0);

#[derive(Clone, Copy, PartialEq, Debug)]
enum View {
    Idle,
    Live,
    Peek,
    Expanded,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    Media,
    Controls,
}

const MODES: [Mode; 2] = [Mode::Media, Mode::Controls];

#[derive(Clone, Copy, PartialEq)]
enum PeekKind {
    Volume,
    Brightness,
    Timer,
    /// A short status line (`App::message`), e.g. update progress.
    Message,
    /// A USB device came or went (`App::device`); clicking opens its app.
    Device,
    /// The charger was plugged in or out (`App::power`).
    Power,
    /// Game clips: recording started, a clip saved, or a problem (`App::cap_note`).
    Capture,
    /// An alarm or timer of Clock's ringing (see `clockhost`): Snooze (or
    /// Restart) and Dismiss; it stays until one is clicked.
    Ring,
}

/// The surfaces `perf_log` times.
#[derive(Clone, Copy)]
enum Surface {
    Notch,
    Dock,
    /// The other screens' taskbars, together.
    Screens,
    Launcher,
    Flyout,
    Quick,
    Widgets,
    Switcher,
    Clipboard,
}

const SURFACES: [&str; 9] =
    ["notch", "dock", "screens", "launcher", "flyout", "quick", "widgets", "switcher", "clipboard"];

/// Each surface's render time and frame count, written to the log about once
/// a second while `perf_log` is on (and nothing at all while it's off).
struct Perf {
    on: bool,
    since: Instant,
    total: [Duration; SURFACES.len()],
    frames: [u32; SURFACES.len()],
}

impl Perf {
    fn new(on: bool) -> Self {
        Self { on, since: Instant::now(), total: [Duration::ZERO; SURFACES.len()], frames: [0; SURFACES.len()] }
    }

    fn start(&self) -> Option<Instant> {
        self.on.then(Instant::now)
    }

    fn end(&mut self, s: Surface, started: Option<Instant>) {
        if let Some(t) = started {
            self.total[s as usize] += t.elapsed();
            self.frames[s as usize] += 1;
        }
    }

    /// "perf: notch 0.42 ms 60 fps | dock 1.80 ms 30 fps", for the surfaces drawn.
    fn flush(&mut self) {
        if !self.on {
            return;
        }
        let secs = self.since.elapsed().as_secs_f64();
        if secs < 1.0 {
            return;
        }
        let parts: Vec<String> = (0..SURFACES.len())
            .filter(|&i| self.frames[i] > 0)
            .map(|i| {
                let ms = self.total[i].as_secs_f64() * 1000.0 / self.frames[i] as f64;
                format!("{} {ms:.2} ms {:.0} fps", SURFACES[i], self.frames[i] as f64 / secs)
            })
            .collect();
        if !parts.is_empty() {
            config::log(&format!("perf: {}", parts.join(" | ")));
        }
        *self = Self::new(true);
    }
}

/// A USB device being announced in the notch.
/// What a game clips pop-up says.
#[derive(Clone, Copy, PartialEq)]
enum CapKind {
    /// A game came up and is kept, ready to save (automatic).
    Recording,
    Saved,
    Problem,
    /// The record key started a recording.
    RecordStart,
    /// A bookmark was added.
    Marked,
    /// A screenshot was saved (the screenshot key).
    Shot,
    /// A downloaded update waits for a recording to end; its chip, Update
    /// anyway, restarts into it now (see `App::update_anyway`).
    Update,
    /// Two games: the one in front is recording now; its chip goes back to
    /// the one before and stays there.
    SwitchBack,
    /// Two games: the recording stayed put; its chip moves it to the new one.
    Switch,
}

struct CapNote {
    kind: CapKind,
    text: String,
    /// The clip, for Play.
    path: Option<std::path::PathBuf>,
    /// The pointer is on the pop-up.
    hot: bool,
    ms: u32,
}

struct DeviceNote {
    device: Device,
    /// The serial port it got, once Windows says.
    port: Option<String>,
    /// It was unplugged rather than plugged in.
    removed: bool,
    at: Instant,
    /// The pointer is on the pop-up.
    hot: bool,
}

/// Clickable things in the open notch.
#[derive(Clone, Copy, PartialEq)]
enum Hot {
    Previous,
    PlayPause,
    Next,
    Tab(usize),
    Wifi,
    Bluetooth,
    Notifications,
    VolumeBar,
    BrightnessBar,
    /// The mixer: the output device (opens the list of them), one of them,
    /// an app's name (mutes it) and its volume.
    Output,
    OutputItem(usize),
    AppMute(usize),
    AppBar(usize),
    /// The Wi-Fi list (Controls): the chevron on the Wi-Fi tile that opens
    /// it, its back button, a network and its details chevron, Hidden
    /// network, and Cascade's Wi-Fi settings.
    WifiMore,
    WifiBack,
    WifiNet(usize),
    WifiInfo(usize),
    WifiHidden,
    WifiSettings,
    /// Opens Windows' own network list, where Phone Link's Instant Hotspot (your
    /// phone's hotspot, with its Connect button) shows; Windows has no way for
    /// another program to start that connection.
    WifiHotspot,
    /// The Bluetooth list (Controls): the chevron on the Bluetooth tile, its
    /// back button, a device and its details chevron, Add device (and a
    /// device found nearby), and Cascade's Bluetooth settings.
    BtMore,
    BtBack,
    BtDev(usize),
    BtInfo(usize),
    BtAdd,
    BtFound(usize),
    BtSettings,
    /// A page of either list (see `netlists`): a text box, the eye that shows
    /// a password, and the page's main and other buttons.
    Field(usize),
    Reveal,
    Go,
    Alt,
    /// Media: switch to the next app (or phone) with media.
    MediaSource,
    /// The battery's level (Home and Media): click to swap it for the time left.
    Battery,
    /// Controls' quick toggles (see `QUICK`).
    Quick(usize),
    /// The second row (see `winset::quick::ROW`): each opens a small menu.
    Quick2(usize),
    /// A background job over the tabs (see `bgtasks`): its window, and its Stop.
    Task(usize),
    TaskStop(usize),
}

/// Controls' row of quick toggles: (label, the Windows setting it flips; see `winset`).
/// "ducker" isn't a Windows setting: it's Cascade's own auto ducker.
const QUICK: [(&str, &str); 4] = [
    ("Airplane", "win_airplane"),
    ("Night light", "win_night"),
    ("DND", "win_dnd"),
    ("Auto duck", "ducker"),
];
/// Controls' layout, top down: the three tiles, the quick toggles, the two
/// sliders; the mixer (`MIX_TOP`) sits below.
const TILE_Y: f32 = 12.0;
const TILE_H: f32 = 50.0;
const QUICK_Y: f32 = 68.0;
const QUICK_BTN_H: f32 = 44.0;
const QUICK2_Y: f32 = QUICK_Y + QUICK_BTN_H + 8.0;
/// Where the sliders sit, and the height of Controls without the mixer (and
/// tab bar), with the second row of quick toggles hidden; it adds `QUICK2_H`
/// when `quick_more` shows it.
const VOL_CY: f32 = 130.0;
const BRI_CY: f32 = 160.0;
const CONTROLS_H: f32 = 182.0;
const QUICK2_H: f32 = QUICK_BTN_H + 8.0;

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    /// What packages said that the app hasn't heard yet (see `package_said`).
    static SAID: RefCell<Vec<(String, crate::packages::host::Said)>> = const { RefCell::new(Vec::new()) };
}

/// Runs `f` on the app unless it is already borrowed further up the stack
/// (some Win32 calls re-enter the window procedure synchronously).
fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|cell| match cell.try_borrow_mut() {
        Ok(mut app) => app.as_mut().map(f),
        Err(_) => None,
    })
}

/// Hands the app what a package said, in order. While the app is busy (a
/// menu or a question of its own is up) it's kept and tried again shortly:
/// a message from the phone mustn't be lost to an open menu. None: try again.
fn package_said(said: Option<(String, crate::packages::host::Said)>) {
    let again = said.is_none();
    let waiting = SAID.with(|q| {
        let mut q = q.borrow_mut();
        q.extend(said);
        q.len()
    });
    let heard = with_app(|a| {
        for (id, said) in SAID.with(|q| std::mem::take(&mut *q.borrow_mut())) {
            a.on_package_said(id, said);
        }
    });
    // (One retry at a time, started by the first that had to wait.)
    if heard.is_none() && (again || waiting == 1) {
        crate::named("package retry", || {
            std::thread::sleep(std::time::Duration::from_millis(200));
            msg::post(msg::PACKAGE_SAID, 0, 0);
        });
    }
}

struct App {
    hwnd: HWND,
    cfg: Config,
    gfx: Gfx,
    tray: Option<Tray>,
    taskbar_created: u32,

    monitor: RECT,
    /// The main screen less taskbars (the notch sits against its edges).
    area: RECT,
    /// Physical pixels per layout unit (DPI scale x config scale).
    k: f32,
    /// DPI scale alone (the dock ignores the notch's `scale`).
    dpi: f32,
    refresh_hz: u32,

    layer: Layer,
    /// The blur behind the lip (and the notch pulled down from it).
    notch_backdrop: Backdrop,
    /// The notch is left out of screen captures now (see `sync_left_out`).
    left_out: bool,
    notch_blur: bool,
    w: Spring,
    h: Spring,
    r: Spring,
    fade: Spring,
    /// The open notch's tab bar: where its highlight sits (the tab's index)
    /// and its fade, which unlike `fade` doesn't restart on a tab switch.
    tab: Spring,
    tabs_fade: Spring,
    level: Spring,
    bars: [Spring; BANDS],
    /// A bar jumped up (see `msg::SPECTRUM`): draw it even though no spring moves.
    bars_fresh: bool,
    /// Whether the notch (or the lip) shows the visualizer's bars.
    notch_bars: bool,
    /// Whether the music widget or the panel's music card shows them.
    widget_bars: bool,
    /// Whether the taskbar is up with a music widget on it.
    dock_bars: bool,
    /// When the taskbar was last redrawn for the bars (it is wide, so they
    /// move on it at a gentler rate).
    dock_bars_at: Instant,
    last_frame: Instant,
    /// The last frame ran at the screen's refresh rate: pace the next one
    /// to the compositor.
    vsync: bool,
    dirty: bool,

    view: View,
    mode: Mode,
    expanded: bool,
    expand_pending: bool,
    /// Opened from the taskbar's status icons rather than by hovering: stays
    /// open until a click elsewhere, or a while if the pointer never comes.
    pinned: bool,
    /// With the notch turned off, it's brought up for Controls alone (from
    /// the taskbar's status icons or Win+A) and goes again once it closes.
    summoned: bool,
    tracking: bool,
    hovered: Option<Hot>,
    dragging: Option<Hot>,
    peek: Option<PeekKind>,
    fullscreen: bool,
    /// Looks in a row (`check_fullscreen`) that found no fullscreen app.
    fullscreen_misses: u8,
    shown: bool,
    last_wheel: Instant,

    media: Option<MediaInfo>,
    art: Option<(Arc<Art>, ID2D1Bitmap, u32)>,
    media_tx: Sender<MediaCmd>,
    notif_tx: Sender<NotifCmd>,
    /// Windows' notifications, for the widgets panel.
    notifs: notifications::Snapshot,
    /// Shell mode: the notifications in the list at the last reading (None
    /// before the first), to tell which are new (see `announce_notifs`).
    notif_ids: Option<Vec<u32>>,
    /// Quiet hours: pop-ups held back until they end (`hold_toast`), the notch's alerts as
    /// lines (`hold_line`), (`check_quiet` lets them out).
    held_toasts: Vec<notifications::Notif>,
    held_lines: Vec<String>,
    /// Shell mode: counts `TIMER_SHELLPOLL`'s ticks.
    shell_ticks: u32,
    volume: Option<Volume>,
    vol: (f32, bool),
    brightness: u32,
    brightness_ok: bool,
    brightness_tx: Sender<u32>,
    radios: Radios,
    /// How the PC is connected (see `netstate`).
    link: crate::netstate::Link,
    radio_tx: Sender<RadioCmd>,
    /// The Wi-Fi networks in range, shown in Controls' Wi-Fi list while it's open.
    wifi_tx: Sender<wifi::Cmd>,
    wifi: wifi::Report,
    wifi_open: bool,
    /// The paired Bluetooth devices, shown in Controls' Bluetooth list while it's open.
    bt: bt::Report,
    /// The page of the Wi-Fi and Bluetooth lists showing, their text boxes,
    /// and a Remove or Forget clicked once (see `netlists`).
    wifi_page: WifiPage,
    bt_page: BtPage,
    field: Option<Field>,
    armed: bool,
    bt_open: bool,
    pomo: Pomodoro,
    /// The widgets panel's Timer card's timer: Clock's front timer (see
    /// `clockdata::Data::front_timer`), as the card draws it.
    quick_timer: Option<QuickTimer>,
    /// Cascade's own cards shown elsewhere (Desk dashboard, see
    /// `packages::builtin`): the world clocks they list (from which
    /// `world_clocks`), and seconds since they were shown, to read the
    /// slower things (drives, files, notifications) every few.
    dash_clocks: (String, Vec<crate::worldclock::Clock>),
    dash_tick: u32,
    /// Clock's alarms and timers, watched and rung here.
    clock: crate::clockhost::ClockHost,
    /// What the resting notch shows for Clock (a running timer, an alarm soon).
    clock_line: Option<crate::clockhost::Live>,
    /// The ring pop-up's part under the pointer: 0 Snooze, 1 Dismiss.
    ring_hot: Option<u8>,
    /// The widgets panel's Recycle Bin, recent files, drives and battery,
    /// read when it opens (see `panelinfo`).
    panel_info: crate::panelinfo::Info,
    weather: Option<Weather>,
    visualizer: Visualizer,
    flyout_hidden: bool,

    /// Content origin and width of the last frame, for hit-testing.
    origin: f32,
    origin_y: f32,
    content_w: f32,

    dock: Dock,
    /// Taskbars on the other screens, left to right.
    screens: Vec<Dock>,
    /// The top bar around the notch, when it's a bar of its own (`top_bar`
    /// on, the taskbar on another edge). Its taskbar index is `TOP_BAR`.
    top_bar: Option<Dock>,
    /// Where the resting notch sits in a row with the top bar (or with a
    /// taskbar at the top it's merged with): that row's outer side and
    /// depth, in screen pixels, so the notch is as deep as the bars.
    notch_row: Option<(i32, i32)>,
    /// The taskbar (0: the main one, then `screens`) the open pop-up belongs
    /// to: the Start menu, widgets panel or Win+X menu.
    pop: usize,
    /// The taskbar the window previews are open over.
    preview_dock: usize,
    /// The taskbar an app's right-click menu came from.
    menu_dock: usize,
    preview: Preview,
    hooks: Vec<HWINEVENTHOOK>,
    taskbar_hidden: bool,
    instance: HINSTANCE,
    launcher: Launcher,
    launcher_menu: bool,
    settings: Option<Settings>,
    /// Tray icons from apps, and the flyout for the hidden ones.
    systray: Systray,
    switcher: Switcher,
    flyout: Flyout,
    /// The Win+X menu.
    quick: QuickMenu,
    /// The pop-up showing your desktops as you switch between them.
    deskosd: DeskOsd,
    /// Draw on screen (see `annotate`), made when its key's first held.
    annotate: Option<crate::annotate::Annotate>,
    /// Shell mode: notification pop-ups (made the first time one's needed).
    banner: Option<crate::banner::Banner>,
    /// Cascade's AutoPlay box (see `autoplay`), made when a drive first needs asking about.
    autoplay: Option<crate::autoplay::Prompt>,
    /// Snap layouts under a maximise button (see `snapflyout`), made when first wanted.
    snapfly: Option<crate::snapflyout::Flyout>,
    /// Snap layouts at the top of the screen while a window is dragged there
    /// (see `snapdrag`), made when first wanted.
    snapstrip: Option<crate::snapdrag::Strip>,
    /// Shell mode: the emoji panel (made the first time it's opened), the
    /// window it types into, and what it's about to type.
    emoji: Option<crate::emoji::EmojiPanel>,
    /// Shell mode: the desktop's icons.
    deskicons: Option<crate::deskicons::DeskIcons>,
    emoji_target: HWND,
    emoji_text: String,
    /// The Win+V menu (made the first time it's opened), its reader, and the
    /// window it pastes into.
    clips: Option<ClipMenu>,
    /// The clipboard history as the widgets panel's card shows it.
    widget_clips: clipboard::Clips,
    clip_tx: Sender<ClipCmd>,
    clip_target: HWND,
    /// Last rect given to the hidden tray window.
    tray_rect: RECT,
    /// System stats, sampled only while a stats widget is on screen.
    /// The latest stats readings, from the reader thread (see `sysmon`).
    sysmon: Readings,
    /// Which graphics card the shown readings start at (see `gpu_cards`).
    gpu_first: usize,
    stats_tx: Sender<StatsCmd>,
    /// How the reader was last started (its pace in ms, and whether it reads
    /// the GPU and disk counters), or None while it's stopped.
    stats_on: Option<(u32, bool)>,
    widgets: Widgets,
    widgets_seen: bool,
    /// When the widgets panel last closed.
    widgets_closed_at: Option<Instant>,
    /// Window changes come from the shell's own notifications (few) rather
    /// than from every window event in the system (many).
    shell_msg: u32,
    shell_hooked: bool,
    /// Watches Explorer alone, to catch it re-showing the taskbar we hid.
    taskbar_hook: Option<HWINEVENTHOOK>,
    /// The settings the pointer-matching strips were last built for.
    edge_key: String,
    /// Whether the taskbar is being held in view for an open pop-up.
    dock_held: bool,
    /// When the Win key last closed the menu.
    win_closed_at: Option<Instant>,
    /// When Cascade last asked apps to re-add their tray icons, and how many
    /// of the follow-up asks after a start are still to come.
    tray_announced: Option<Instant>,
    tray_syncs: u8,
    /// When packages that follow the PC's power were last told it's going
    /// to sleep (once from Cascade's own Sleep, again from Windows' notice).
    sleep_told: Option<Instant>,
    /// When a click outside last closed the Start menu or tray flyout, so the
    /// same click on its button doesn't open it again.
    outside_close: Option<Instant>,

    message: String,
    message_color: Color,
    /// Render times, logged with `perf_log`.
    perf: Perf,
    /// The Controls tab's volume mixer (read as Controls opens), and whether
    /// its list of outputs is open.
    mixer: Mixer,
    outputs_open: bool,
    /// The mixer's app list: the first row showing, and wheel travel not yet
    /// a whole row.
    mix_scroll: usize,
    mix_wheel: i32,
    /// Whether the theme bends light, and whether its refresh timer runs.
    lens_wanted: bool,
    lens_on: bool,
    /// The USB device the notch is announcing.
    device: Option<DeviceNote>,
    /// Game clips (see `capture`): the watcher, what its pop-up says, and
    /// whether that pop-up may show over a fullscreen game (or with the notch off).
    capture: crate::capture::Watch,
    cap_note: Option<CapNote>,
    /// Long jobs in the background, shown in the open notch.
    tasks: crate::bgtasks::Tasks,
    /// Host packages running now (see `packages::host`).
    hosts: crate::packages::host::Hosts,
    /// The scenes that are on (see `scenes`).
    scenes: crate::scenes::Live,
    /// What packages' widgets panel cards show, as they last sent it.
    pkg_cards: crate::packages::cards::Store,
    /// The package whose pop-up `cap_note` is, if it's a package's (see `on_package_said`).
    pkg_from: Option<String>,
    cap_peek: bool,
    /// When the record key's recording started (the notch shows how long it's been).
    rec_since: Option<Instant>,
    /// Files being dragged over a taskbar app: (taskbar, app, since when,
    /// whether its window was brought up).
    drag: Option<(usize, usize, Instant, bool)>,
    /// Windows' virtual desktops (see `desktops`).
    desks: Desktops,
    /// Your calendar's events (last month to about three months ahead), the
    /// reader, the link it was last given, and what's been announced:
    /// (event start, 0 coming up / 1 starting).
    events: Vec<ics::Event>,
    cal_tx: Sender<String>,
    cal_url: String,
    cal_said: Vec<(i64, u8)>,
    update_available: Option<u32>,
    updating: bool,
    /// A build downloaded while a game was being recorded: Cascade restarts
    /// into it once that recording's over (`update_when_free`), or straight
    /// away when Update is clicked again.
    update_waiting: Option<u32>,
    /// The battery's level and whether it's plugged in, as last read (None
    /// without a battery), so plugging in or out can be told apart from the
    /// level moving.
    power: Option<(u8, bool)>,
    /// The battery shows the time left instead of its level (click it).
    battery_eta: bool,
    /// Hover checks in a row that found the pointer off the taskbar and its
    /// previews (see `check_hover`).
    hover_misses: u8,
}

fn create_window(class: PCWSTR, instance: HINSTANCE, ex: WINDOW_EX_STYLE) -> Result<HWND> {
    unsafe { CreateWindowExW(ex, class, w!("Cascade"), WS_POPUP, 0, 0, 1, 1, None, None, Some(instance), None) }
}

pub fn run() -> Result<()> {
    unsafe {
        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = w!("CascadeWindow");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let settings_class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hIcon: LoadIconW(Some(instance), PCWSTR(std::ptr::without_provenance(1))).unwrap_or_default(),
            lpszClassName: w!("CascadeSettings"),
            ..Default::default()
        };
        RegisterClassExW(&settings_class);
        let layered = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let hwnd = create_window(class, instance, layered)?;
        let dock_hwnd = create_window(class, instance, layered)?;
        let trigger = create_window(class, instance, layered)?;
        let preview_hwnd = create_window(class, instance, WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE)?;
        let launcher_hwnd = create_window(class, instance, WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW)?;
        msg::set_target(hwnd);
        crate::helper::mark_main(hwnd);
        backdrop::register(instance);
        mouseedge::register(instance);
        // Blur panels: up to three taskbar islands, plus the launcher.
        let dock_backdrops = (0..4).filter_map(|_| Backdrop::create(instance).ok()).collect();
        let launcher_backdrop = Backdrop::create(instance)?;
        let flyout_hwnd = create_window(class, instance, WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW)?;
        let flyout = (flyout_hwnd, Backdrop::create(instance)?);
        let widgets_hwnd = create_window(class, instance, WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW)?;
        let widgets = (widgets_hwnd, Backdrop::create(instance)?);
        let switcher_hwnd =
            create_window(class, instance, WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE)?;
        let switcher = (switcher_hwnd, Backdrop::create(instance)?);
        let quick_hwnd = create_window(class, instance, WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW)?;
        let quick = (quick_hwnd, Backdrop::create(instance)?);
        let osd_hwnd =
            create_window(class, instance, WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE)?;
        let osd = (osd_hwnd, Backdrop::create(instance)?);
        let notch_backdrop = Backdrop::create(instance)?;

        let app = App::new(
            hwnd,
            notch_backdrop,
            dock_hwnd,
            trigger,
            preview_hwnd,
            (launcher_hwnd, launcher_backdrop),
            dock_backdrops,
            flyout,
            widgets,
            switcher,
            quick,
            osd,
            instance,
        )?;
        APP.with(|c| *c.borrow_mut() = Some(app));
        with_app(|a| a.start());
        // A new install opens Settings on its first-run setup.
        if crate::config::take_first_run() {
            msg::post(msg::OPEN_SETTINGS_AT, crate::settings::SETUP + 1, 0);
        }

        let timer =
            CreateWaitableTimerExW(None, PCWSTR::null(), CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS.0)
                .or_else(|_| CreateWaitableTimerW(None, false, PCWSTR::null()))?;

        let mut m = MSG::default();
        'run: loop {
            if with_app(|a| a.wants_frame()).unwrap_or(false) {
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                    if m.message == WM_QUIT {
                        break 'run;
                    }
                    let _ = TranslateMessage(&m);
                    DispatchMessageW(&m);
                }
                let wait = with_app(|a| a.frame()).unwrap_or(Duration::ZERO);
                // Animating at the screen's rate: wait for the compositor's
                // next frame, so motion steps evenly with the refresh instead
                // of drifting against it. If it comes back at once (nothing
                // for it to compose) the timer below paces it instead.
                if with_app(|a| a.vsync).unwrap_or(false) {
                    let t = Instant::now();
                    let _ = windows::Win32::Graphics::Dwm::DwmFlush();
                    if t.elapsed() >= Duration::from_millis(1) {
                        continue;
                    }
                }
                if !wait.is_zero() {
                    let due = -((wait.as_nanos() / 100) as i64);
                    if SetWaitableTimer(timer, &due, 0, None, None, false).is_ok() {
                        MsgWaitForMultipleObjects(Some(&[timer]), false, INFINITE, QS_ALLINPUT);
                    }
                }
            } else {
                if GetMessageW(&mut m, None, 0, 0).0 <= 0 {
                    break;
                }
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        let _ = CloseHandle(timer);
        APP.with(|c| c.borrow_mut().take());
    }
    Ok(())
}

/// Files dragged over taskbar `di` at screen point (x, y) (see `drop`).
pub(crate) fn drag_over(di: usize, x: i32, y: i32) -> bool {
    with_app(|a| a.on_drag(di, x, y)).unwrap_or(false)
}

pub(crate) fn drag_leave(di: usize) {
    with_app(|a| a.on_drag_leave(di));
}

/// Files dropped on taskbar `di`; true if an app took them.
pub(crate) fn drop_files(di: usize, x: i32, y: i32, files: Vec<String>) -> bool {
    with_app(move |a| a.on_drop(di, x, y, files)).unwrap_or(false)
}

unsafe extern "system" fn win_event(_: HWINEVENTHOOK, event: u32, hwnd: HWND, object: i32, child: i32, _: u32, _: u32) {
    // OBJID_WINDOW / CHILDID_SELF: the window itself, not a part of it.
    if object == 0 && child == 0 {
        with_app(|a| a.on_win_event(event, hwnd));
    }
}

/// One of Cascade's own windows began or ended a drag (see `apply_dock`):
/// it can be snapped by dragging like any other window, and only its app
/// windows wobble, never its panels.
unsafe extern "system" fn own_move_event(
    _: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    object: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    if object != 0 || child != 0 {
        return;
    }
    if event == EVENT_SYSTEM_MOVESIZEEND {
        crate::wobble::release();
        return;
    }
    if event != EVENT_SYSTEM_MOVESIZESTART {
        return;
    }
    // Snapping by dragging takes any of them that can be resized (it checks).
    crate::snapdrag::on_start(hwnd);
    let mut class = [0u16; 64];
    let n = GetClassNameW(hwnd, &mut class) as usize;
    if matches!(String::from_utf16_lossy(&class[..n]).as_str(), "CascadeSettings" | "CascadeSnipEditor") {
        crate::wobble::start(hwnd);
    }
}

enum RightClick {
    /// Cascade's own menu, and the setting behind what was clicked, if any.
    General(Option<SettingAt>),
    App { id: String, name: String, pinned: bool, windows: usize },
    LauncherApp {
        target: String,
        pinned: bool,
        uninstall: Option<crate::winset::apps::Installed>,
        location: Option<String>,
    },
    Nothing,
}

/// A setting something in the notch stands for.
#[derive(Clone, Copy)]
struct SettingAt {
    /// How the menu names it ("Auto duck settings\u{2026}").
    name: &'static str,
    /// The page to open if `key` isn't listed on one.
    page: usize,
    /// The setting to show and light up.
    key: &'static str,
}

/// Where a notch button's or slider's settings are.
fn setting_of(hot: Hot) -> Option<SettingAt> {
    use crate::settings::tree;
    let at = |name, page, key| Some(SettingAt { name, page, key });
    match hot {
        Hot::Wifi | Hot::WifiMore => at("Wi-Fi", tree::NETWORK, "win_wifi"),
        Hot::Bluetooth | Hot::BtMore => at("Bluetooth", tree::BLUETOOTH, "win_bt"),
        Hot::Notifications => at("Notification", tree::NOTIFICATIONS, "win_toasts"),
        Hot::Quick(i) => match QUICK.get(i)? {
            (name, key @ "win_airplane") => at(name, tree::NETWORK, key),
            (name, key @ "win_night") => at(name, tree::DISPLAY, key),
            (name, key @ "win_dnd") => at(name, tree::NOTIFICATIONS, key),
            (name, key @ "ducker") => at(name, tree::SOUND, key),
            _ => None,
        },
        Hot::Quick2(i) => match crate::winset::quick::ROW.get(i)?.1 {
            "vpn" => at("VPN", tree::NETWORK, "win_vpn"),
            "project" => at("Display", tree::DISPLAY, ""),
            "access" => at("Accessibility", tree::ACCESS, ""),
            _ => None,
        },
        Hot::VolumeBar | Hot::Output | Hot::OutputItem(_) => at("Sound", tree::SOUND, "win_output"),
        Hot::AppMute(_) | Hot::AppBar(_) => at("Sound", tree::SOUND, "win_mixer"),
        Hot::BrightnessBar => at("Brightness", tree::DISPLAY, "win_brightness"),
        Hot::Battery => at("Battery", tree::POWER, "win_battery"),
        _ => None,
    }
}

fn right_click(hwnd: HWND) {
    let Some(target) = with_app(|a| a.right_click_target(hwnd)) else { return };
    match target {
        RightClick::General(setting) => {
            let Some(mut state) = with_app(|a| a.menu_state()) else { return };
            state.settings_of = setting.map(|s| s.name);
            let cmd = shell::show_menu(hwnd, state);
            if cmd == MenuCmd::Quit {
                // Shell mode: Explorer takes over once Cascade has gone.
                shellmode::set_intent(shellmode::Intent::Quit);
            }
            if cmd == MenuCmd::Quit || (cmd == MenuCmd::Restart && shell::spawn_restart()) {
                if let Some(main) = with_app(|a| a.hwnd) {
                    unsafe {
                        let _ = DestroyWindow(main);
                    }
                }
            } else {
                if cmd == MenuCmd::FullRestart && !shell::spawn_full_restart() {
                    config::log("full restart: couldn't start the command that does it");
                }
                with_app(|a| match setting {
                    Some(s) if cmd == MenuCmd::Settings => a.open_setting(s.page, s.key),
                    _ => a.on_menu(cmd),
                });
            }
        }
        RightClick::App { id, name, pinned, windows } => {
            let cmd = shell::show_app_menu(hwnd, &name, pinned, windows);
            with_app(|a| a.on_app_cmd(&id, cmd));
        }
        RightClick::LauncherApp { target, pinned, uninstall, location } => {
            with_app(|a| a.launcher_menu = true);
            let admin = !target.starts_with("cascade");
            let menu = shell::PinMenu { pinned, admin, uninstall: uninstall.is_some(), file: location.is_some() };
            let cmd = shell::show_pin_menu(hwnd, &menu);
            // Uninstalling is asked about first (the box needs the app free: not inside `with_app`).
            // The menu stays up behind the question, then goes so the uninstaller is seen.
            let go = match (&cmd, &uninstall) {
                (PinCmd::Uninstall, Some(app)) => crate::winset::confirm(hwnd, &crate::winset::apps::confirm_text(app)),
                _ => false,
            };
            with_app(|a| {
                a.launcher_menu = false;
                // The question turned Start off while it was up (it can't
                // be clicked then); it's on again whatever the answer.
                unsafe {
                    let _ = windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(a.launcher.hwnd, true);
                }
                match cmd {
                    PinCmd::Open => a.launcher_action(launcher::Action::Launch(target.clone())),
                    PinCmd::OpenLocation | PinCmd::Properties | PinCmd::CopyPath => {
                        if let Some(path) = &location {
                            match cmd {
                                PinCmd::OpenLocation => {
                                    a.launcher.hide();
                                    crate::appwin::launch(&["--files", path]);
                                }
                                PinCmd::CopyPath => {
                                    clipboard::copy(&format!("\"{path}\""));
                                    a.launcher.hide();
                                }
                                _ => unsafe {
                                    use windows::Win32::UI::Shell::{SHObjectProperties, SHOP_FILEPATH};
                                    let _ = SHObjectProperties(
                                        Some(hwnd),
                                        SHOP_FILEPATH,
                                        &windows::core::HSTRING::from(path.as_str()),
                                        windows::core::PCWSTR::null(),
                                    );
                                },
                            }
                        }
                    }
                    PinCmd::TogglePin => a.dock.set_pinned(&target, !pinned),
                    PinCmd::RunAsAdmin => {
                        shell::open_as_admin(&target);
                        a.launcher.hide();
                    }
                    PinCmd::Uninstall => {
                        if go {
                            a.launcher.hide();
                        }
                    }
                    PinCmd::None => {}
                }
                if a.launcher.open {
                    launcher::force_foreground(a.launcher.hwnd);
                }
            });
            if let (true, Some(app)) = (go, uninstall) {
                crate::winset::apps::remove(app);
            }
        }
        RightClick::Nothing => {}
    }
}

/// The desktop icons whose menu is waiting to be shown (see `msg::DESK_MENU`;
/// none: the desktop's own menu).
static DESK_MENU_FOR: std::sync::Mutex<Option<Vec<String>>> = std::sync::Mutex::new(None);

unsafe extern "system" fn wndproc(hwnd: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        // The desktop's icons stay under every app, even when Windows moves
        // them while the app is busy (being shown, clicked, given the focus).
        WM_WINDOWPOSCHANGING if crate::deskicons::is_icons(hwnd) => {
            crate::deskicons::keep_low(hwnd, &mut *(lp.0 as *mut WINDOWPOS));
            return DefWindowProcW(hwnd, m, wp, lp);
        }
        // Moved in the order all the same (Windows moves a window's owned
        // windows its own way): checked again once the moves are done.
        WM_WINDOWPOSCHANGED if crate::deskicons::is_icons(hwnd) => {
            if !(*(lp.0 as *const WINDOWPOS)).flags.contains(SWP_NOZORDER) {
                crate::deskicons::lower_soon();
            }
            return DefWindowProcW(hwnd, m, wp, lp);
        }
        crate::deskicons::LOWER if crate::deskicons::is_icons(hwnd) => {
            crate::deskicons::ensure_low(hwnd);
            return LRESULT(0);
        }
        // A click on the icons when their window had come up over an app
        // (it catches the pointer everywhere): the app's, not the desktop's.
        // The app comes to the front, and the click isn't taken as the
        // start of a rubber band.
        WM_MOUSEACTIVATE if crate::deskicons::is_icons(hwnd) => {
            if let Some(app) = crate::deskicons::app_under_pointer(hwnd) {
                let _ = SetForegroundWindow(app);
                return LRESULT(MA_NOACTIVATEANDEAT as isize);
            }
        }
        WM_MOUSEACTIVATE => {
            // Only the notch, dock and previews refuse focus.
            if GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_NOACTIVATE.0 != 0 {
                return LRESULT(MA_NOACTIVATE as isize);
            }
        }
        // Cascade's Run box hands over what to run, and the Add to Start box
        // what to pin (see `run`, `startlinks`).
        WM_COPYDATA if crate::helper::main_window() == Some(hwnd) => {
            let cds = &*(lp.0 as *const windows::Win32::System::DataExchange::COPYDATASTRUCT);
            if let Some(r) = crate::run::on_copydata(cds) {
                return r;
            }
            // The Import clips window's results (see `clipimport::note`).
            if let Some((kind, text, path, ms)) = crate::clipimport::read_note(cds) {
                with_app(|a| a.on_import_note(kind, text, path, ms));
                return LRESULT(1);
            }
            // A background job's news (see `bgtasks`): the answer can ask it to stop.
            if let Some(line) = crate::bgtasks::read_line(cds) {
                return LRESULT(with_app(|a| a.on_task(&line)).unwrap_or(0) as isize);
            }
            if cds.dwData == crate::run::COPY_PIN {
                let path = crate::run::copied_text(cds);
                let done = with_app(|a| a.dock.set_pinned(&path, true)).is_some();
                return LRESULT(done as isize);
            }
        }
        m if m == crate::run::run_now() => {
            crate::run::on_run_now(wp, lp);
            return LRESULT(0);
        }
        msg::SWITCH => {
            with_app(|a| a.on_switch(wp.0));
            return LRESULT(0);
        }
        msg::OUTSIDE_CLICK => {
            with_app(|a| a.on_outside_click());
            return LRESULT(0);
        }
        msg::KEY_CHECK => {
            with_app(|a| unsafe {
                SetTimer(Some(a.hwnd), TIMER_KEYFIX, 150, None);
            });
            return LRESULT(0);
        }
        msg::OPEN_LAUNCHER => {
            with_app(|a| a.toggle_launcher());
            return LRESULT(0);
        }
        msg::VOLUME_KEY => {
            with_app(|a| {
                if a.cfg.volume_osd && !(a.expanded && a.mode == Mode::Controls) {
                    a.show_peek(PeekKind::Volume);
                }
            });
            return LRESULT(0);
        }
        msg::SHORTCUT => {
            with_app(|a| a.on_shortcut(wp.0 as u8));
            return LRESULT(0);
        }
        msg::MINIMISING => {
            let h = wp.0;
            with_app(move |a| a.fly_in(HWND(h as *mut _)));
            return LRESULT(0);
        }
        msg::GESTURE => {
            with_app(|a| a.on_gesture(wp.0, lp.0 != 0));
            return LRESULT(0);
        }
        msg::OPEN_SETTINGS => {
            with_app(|a| a.open_settings());
            return LRESULT(0);
        }
        msg::AUTOSTART => {
            with_app(|a| a.on_late_autostart());
            return LRESULT(0);
        }
        WM_HOTKEY => {
            with_app(|a| a.on_hotkey(wp.0 as i32));
            return LRESULT(0);
        }
        msg::WIN_ARROW => {
            let (vk, shift) = ((wp.0 & 0xFF) as u16, wp.0 & 0x100 != 0);
            shellmode::win_arrow(vk, shift);
            return LRESULT(0);
        }
        msg::SNIP => {
            with_app(|a| crate::snip::start(a.instance, false));
            return LRESULT(0);
        }
        msg::DESKTOP => {
            with_app(|a| a.on_desktop_focus());
            return LRESULT(0);
        }
        msg::WIN_CHANGED => {
            with_app(|a| {
                let cfg = &a.cfg;
                if let Some(s) = &mut a.settings {
                    s.refresh_edits(&|k: &str| setting_value(cfg, k));
                    s.invalidate();
                }
            });
            return LRESULT(0);
        }
        msg::WIN_ACTION => {
            if let Some(key) = crate::winset::take_queued() {
                let owner = with_app(|a| a.settings.as_ref().map(|s| s.hwnd)).flatten().unwrap_or(hwnd);
                if key == "start_remove_shortcut" {
                    // Taken out of Start: off Pinned too.
                    if let Some(path) = crate::startlinks::pick_remove(owner) {
                        with_app(|a| a.dock.set_pinned(&path, false));
                    }
                } else if key == crate::settings::SCENE_PICK {
                    // A menu on the Scenes page: what's picked goes on the scene being edited.
                    let apps = with_app(|a| a.launcher.app_list()).unwrap_or_default();
                    if let Some(scene) = crate::settings::pick_for_scene(owner, &apps) {
                        with_app(move |a| a.scene_picked(scene));
                    }
                } else if key == crate::settings::OPT_PICK {
                    // A dashboard tile's drop-down on the Widgets page (or a file
                    // picked for a deck button).
                    let apps = with_app(|a| a.launcher.app_list()).unwrap_or_default();
                    if let Some(p) = crate::settings::pick_opt(owner, &apps) {
                        with_app(|a| {
                            let cfg = &a.cfg;
                            // Only layout.json changes: nothing else to apply.
                            a.settings.as_mut().map(|s| s.opt_picked(p, &|x: &str| setting_value(cfg, x)))
                        });
                    }
                } else if key == crate::settings::TAG_PICK {
                    // The Features page's drop-down.
                    if let Some(tag) = crate::settings::pick_tag(owner) {
                        with_app(|a| a.settings.as_mut().map(|s| s.tag_picked(tag)));
                    }
                } else {
                    crate::winset::action(key, owner);
                }
                with_app(|a| {
                    if let Some(s) = &a.settings {
                        s.invalidate();
                    }
                });
            }
            return LRESULT(0);
        }
        msg::OPEN_SETTINGS_AT => {
            with_app(|a| {
                a.open_settings();
                if wp.0 > 0 {
                    let cfg = &a.cfg;
                    let get = |k: &str| setting_value(cfg, k);
                    if let Some(s) = &mut a.settings {
                        s.show_section(wp.0 - 1);
                        s.sync_edits(&get);
                        // On the Features page, a package's row to light up (its place, plus one).
                        if lp.0 > 0 && wp.0 - 1 == crate::settings::FEATURES_PAGE {
                            s.light_package(lp.0 as usize - 1, &get);
                        }
                    }
                }
            });
            return LRESULT(0);
        }
        msg::SNIP_NOW => {
            crate::snip::again(wp.0);
            return LRESULT(0);
        }
        msg::DESK_ITEMS => {
            let items = Box::from_raw(lp.0 as *mut crate::deskicons::Loaded);
            with_app(move |a| {
                if let Some(d) = &mut a.deskicons {
                    d.set_items(*items);
                }
            });
            return LRESULT(0);
        }
        msg::DESK_ICONS => {
            crate::deskicons::spawn_load();
            with_app(|a| {
                if let Some(d) = &mut a.deskicons {
                    d.dirty = true;
                }
            });
            return LRESULT(0);
        }
        msg::DESK_MENU => {
            let paths = DESK_MENU_FOR.lock().unwrap_or_else(|e| e.into_inner()).take();
            let owner = with_app(|a| a.deskicons.as_ref().map(|d| d.hwnd)).flatten();
            match (paths, owner) {
                (Some(paths), Some(owner)) => crate::deskicons::item_menu(owner, &paths),
                (None, Some(owner)) if wp.0 == 1 => shellmode::desktop_menu(owner),
                _ => {}
            }
            return LRESULT(0);
        }
        msg::DESK_MENU_SHOW => {
            let owner = with_app(|a| a.deskicons.as_ref().map(|d| d.hwnd)).flatten().unwrap_or(hwnd);
            crate::deskicons::show_asked(owner);
            return LRESULT(0);
        }
        msg::DESK_RENAME => {
            with_app(|a| {
                if let Some(d) = &mut a.deskicons {
                    d.rename_selected();
                }
            });
            return LRESULT(0);
        }
        msg::CAPTURE => {
            let b = Box::from_raw(lp.0 as *mut (crate::capture::Event, String));
            let (e, game) = *b;
            with_app(move |a| a.on_capture(e, game));
            return LRESULT(0);
        }
        msg::PACKAGES if wp.0 == crate::packages::install::OPTIONS => {
            with_app(|a| {
                a.hosts.resend_options();
                // (Set up on the Features page turns into Settings.)
                if let Some(s) = &a.settings {
                    s.invalidate();
                }
            });
            return LRESULT(0);
        }
        msg::PACKAGES if wp.0 == crate::packages::dev::RELOAD => {
            let n = lp.0.max(0) as usize;
            with_app(move |a| a.on_dev_reload(n));
            return LRESULT(0);
        }
        msg::PACKAGES => {
            let let_go = wp.0 == crate::packages::install::LET_GO;
            with_app(move |a| a.on_packages(let_go));
            return LRESULT(0);
        }
        msg::CLOCK => {
            let what = wp.0;
            with_app(move |a| a.on_clock_msg(what));
            return LRESULT(0);
        }
        msg::SCENES => {
            match wp.0 {
                crate::scenes::FACTS => {
                    let facts = *Box::from_raw(lp.0 as *mut crate::scenes::Facts);
                    if with_app(|a| a.scenes_saw(&facts)).is_none() {
                        crate::scenes::watch::missed(&facts);
                    }
                }
                crate::scenes::EDITED => {
                    with_app(|a| a.scenes_edited());
                }
                crate::scenes::PICKED => {
                    let scene = *Box::from_raw(lp.0 as *mut crate::scenes::Scene);
                    with_app(move |a| a.scene_picked(scene));
                }
                what => {
                    let id = lp.0 as u32;
                    with_app(move |a| a.scene_turn(id, what));
                }
            }
            return LRESULT(0);
        }
        msg::PACKAGE_SAID => {
            let said = (lp.0 != 0).then(|| *Box::from_raw(lp.0 as *mut (String, crate::packages::host::Said)));
            package_said(said);
            return LRESULT(0);
        }
        msg::NOTE => {
            let text = Box::from_raw(lp.0 as *mut String);
            with_app(move |a| a.notify(*text, theme::accent(), true));
            return LRESULT(0);
        }
        msg::SHELL_SWITCH => {
            let go = match wp.0 {
                1 => shellmode::switch_now(),
                2 => {
                    shellmode::leave_now();
                    true
                }
                _ => false,
            };
            // Closed from here, outside any other message: shutdown runs as usual.
            if go {
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            return LRESULT(0);
        }
        msg::APPS => {
            let list = Box::from_raw(lp.0 as *mut Vec<AppEntry>);
            with_app(move |a| a.launcher.set_apps(*list));
            return LRESULT(0);
        }
        // The desktop's icons have menus of their own (see `handle_deskicons`).
        WM_RBUTTONUP if !with_app(|a| a.deskicons.as_ref().is_some_and(|d| d.hwnd == hwnd)).unwrap_or(false) => {
            right_click(hwnd);
            return LRESULT(0);
        }
        msg::TRAY => {
            let event = (lp.0 & 0xFFFF) as u32;
            if event == WM_RBUTTONUP || event == WM_LBUTTONUP {
                right_click(hwnd);
            }
            return LRESULT(0);
        }
        // Boxed payloads: always reclaim the box, even if the app is busy.
        msg::MEDIA => {
            let info = Box::from_raw(lp.0 as *mut Option<MediaInfo>);
            with_app(move |a| a.on_media(*info));
            return LRESULT(0);
        }
        msg::ICON => {
            let icon = Box::from_raw(lp.0 as *mut IconResult);
            with_app(move |a| {
                let mut regroup = false;
                for d in &mut a.screens {
                    regroup |= d.on_icon((*icon).clone());
                }
                regroup |= a.dock.on_icon(*icon);
                a.launcher.dirty = true;
                // A pin now knows its program: its windows go under it.
                if regroup {
                    a.scan_docks();
                }
            });
            return LRESULT(0);
        }
        msg::TRAY_ICON => {
            let e = Box::from_raw(lp.0 as *mut systray::Event);
            with_app(move |a| {
                if a.systray.apply(*e) {
                    a.tray_changed();
                }
            });
            return LRESULT(0);
        }
        msg::TRAY_GONE => {
            with_app(|a| {
                if a.systray.process_ended(wp.0 as u32) {
                    a.tray_changed();
                }
            });
            return LRESULT(0);
        }
        msg::DESKTOPS => {
            with_app(|a| a.on_desktops());
            return LRESULT(0);
        }
        msg::WINDOW_MOVED => {
            if wp.0 != 0 {
                with_app(move |a| {
                    a.switcher.window_moved(HWND(lp.0 as *mut _));
                    desktops::spawn_windows(a.switcher.monitor());
                });
            }
            return LRESULT(0);
        }
        msg::DESK_APPS => {
            let windows = Box::from_raw(lp.0 as *mut Vec<Vec<desktops::DeskWindow>>);
            with_app(move |a| a.switcher.set_desk_windows(*windows));
            return LRESULT(0);
        }
        msg::PANEL_INFO => {
            let info = Box::from_raw(lp.0 as *mut crate::panelinfo::Info);
            with_app(move |a| {
                a.panel_info.merge(*info);
                if a.widgets.open {
                    a.widgets.dirty();
                }
            });
            return LRESULT(0);
        }
        msg::CALENDAR => {
            let events = Box::from_raw(lp.0 as *mut Vec<ics::Event>);
            with_app(move |a| a.on_events(*events));
            return LRESULT(0);
        }
        msg::CLIPS => {
            let c = Box::from_raw(lp.0 as *mut clipboard::Clips);
            with_app(move |a| {
                // The panel's Clipboard card reads them too.
                a.widget_clips = (*c).clone();
                if a.widgets.open {
                    a.widgets.dirty();
                }
                if let Some(m) = &mut a.clips {
                    m.set(*c);
                }
            });
            return LRESULT(0);
        }
        msg::TOOL => {
            let got = Box::from_raw(lp.0 as *mut (u32, Option<crate::tools::wifi::Network>));
            with_app(move |a| {
                let (generation, net) = *got;
                a.launcher.set_wifi(generation, net);
            });
            return LRESULT(0);
        }
        msg::INTRO => {
            with_app(|a| a.intro_dirty());
            return LRESULT(0);
        }
        msg::OPEN_TOOLS => {
            with_app(|a| {
                if !a.launcher.open {
                    a.open_launcher();
                }
                a.launcher.open_tools(true);
            });
            return LRESULT(0);
        }
        msg::FILES => {
            let found = Box::from_raw(lp.0 as *mut (u32, Vec<(String, String)>));
            with_app(move |a| a.launcher.set_files(found.0, found.1));
            return LRESULT(0);
        }
        msg::RECENT => {
            let list = Box::from_raw(lp.0 as *mut Vec<launcher::RecentFile>);
            with_app(move |a| a.launcher.set_recent(*list));
            return LRESULT(0);
        }
        msg::STATS => {
            let r = Box::from_raw(lp.0 as *mut Readings);
            with_app(move |a| a.on_stats(*r));
            return LRESULT(0);
        }
        msg::WIFI => {
            let report = Box::from_raw(lp.0 as *mut wifi::Report);
            with_app(move |a| {
                a.wifi = *report;
                a.on_wifi_report();
                if a.wifi_open {
                    a.retarget();
                    a.dirty = true;
                }
            });
            return LRESULT(0);
        }
        msg::BLUETOOTH => {
            with_app(|a| {
                a.bt = bt::report();
                a.on_bt_report();
                a.dirty = true;
                if a.bt_open {
                    a.retarget();
                }
                if let Some(s) = &mut a.settings {
                    s.devices_changed();
                }
            });
            return LRESULT(0);
        }
        msg::NOTIFS => {
            let n = Box::from_raw(lp.0 as *mut notifications::Snapshot);
            with_app(move |a| {
                a.announce_notifs(&n);
                a.notifs = *n;
                notifications::merge_own(&mut a.notifs);
                a.widgets.dirty = true;
            });
            return LRESULT(0);
        }
        msg::WEATHER => {
            // No payload: only the location lookup's status changed.
            let w = if lp.0 != 0 { Some(Box::from_raw(lp.0 as *mut Weather)) } else { None };
            with_app(move |a| {
                if let Some(w) = w {
                    a.hosts.weather(&w);
                    a.weather = Some(*w);
                    a.dirty = true;
                    a.dock.dirty = true;
                }
                if let Some(s) = &a.settings {
                    s.invalidate();
                }
            });
            return LRESULT(0);
        }
        WM_PAINT => {
            if with_app(|a| a.paint(hwnd)).unwrap_or(false) {
                return LRESULT(0);
            }
        }
        WM_DESTROY => {
            if with_app(|a| a.hwnd == hwnd).unwrap_or(false) {
                with_app(|a| a.shutdown());
                PostQuitMessage(0);
            } else {
                with_app(|a| {
                    if a.settings.as_ref().is_some_and(|s| s.hwnd == hwnd) {
                        a.settings = None;
                    }
                });
            }
            return LRESULT(0);
        }
        WM_ENDSESSION => {
            if wp.0 != 0 {
                shellmode::set_intent(shellmode::Intent::SessionEnd);
                // Packages that follow the PC's power (a phone's screen) act first.
                with_app(|a| a.hosts.power("shutdown", Some(Duration::from_secs(2))));
                with_app(|a| a.shutdown());
            }
            return LRESULT(0);
        }
        _ => {}
    }
    match with_app(|a| a.handle(hwnd, m, wp, lp)).flatten() {
        Some(r) => r,
        None => DefWindowProcW(hwnd, m, wp, lp),
    }
}

/// What the settings window shows for `key`.
fn setting_value(cfg: &Config, key: &str) -> String {
    match key {
        "autostart" => shell::autostart_enabled().to_string(),
        "autostart_late" => shell::autostart_late().to_string(),
        // Kept in Windows' own settings, not Cascade's (see `shellmode`).
        "shell_mode" => shellmode::registered().to_string(),
        "shell_active" => shellmode::active().to_string(),
        // Windows' own settings, read from Windows (see `winset`).
        k if k.starts_with("win_") => crate::winset::get(k),
        // Not a setting: whether there's a battery (see `settings::shown`).
        "battery" => battery().is_some().to_string(),
        "update_branch" => update::channel_label(&cfg.update_branch),
        // Not a setting: whether a newer build was found (Settings shows Update now then).
        "update_available" => (update::available() > 0 || update::waiting() > 0).to_string(),
        "ducker_targets" if cfg.ducker_targets.trim().is_empty() => "Every other app".into(),
        "cursor_pack_pick" => crate::cursors::pack_label(cfg),
        _ => cfg.get(key),
    }
}

fn lparam_xy(lp: LPARAM) -> (i32, i32) {
    ((lp.0 & 0xFFFF) as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as i16 as i32)
}

fn fmt_time(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

fn date_text(format: PCWSTR) -> String {
    let mut d = [0u16; 128];
    unsafe {
        let n = GetDateFormatEx(PCWSTR::null(), ENUM_DATE_FORMATS_FLAGS(0), None, format, Some(&mut d), PCWSTR::null());
        String::from_utf16_lossy(&d[..(n.max(1) - 1) as usize])
    }
}

/// The time of day of `t`, as the clock shows it ("10:30", "10:30 am").
pub(crate) fn time_at(t: i64) -> String {
    let st = calendar::system_time(t);
    let mut b = [0u16; 32];
    unsafe {
        let n = GetTimeFormatEx(
            PCWSTR::null(),
            TIME_NOSECONDS,
            Some(&st as *const SYSTEMTIME),
            PCWSTR::null(),
            Some(&mut b),
        );
        String::from_utf16_lossy(&b[..(n.max(1) - 1) as usize])
    }
}

/// The time and the long date now, for Cascade's lock: the time as Windows'
/// own lock screen has it, without seconds or AM/PM ("10:17").
pub(crate) fn clock_now() -> (String, String) {
    let mut t = [0u16; 64];
    unsafe {
        let n = GetTimeFormatEx(
            PCWSTR::null(),
            TIME_NOSECONDS | TIME_NOTIMEMARKER,
            None,
            PCWSTR::null(),
            Some(&mut t),
        );
        let time = String::from_utf16_lossy(&t[..(n.max(1) - 1) as usize]).trim().to_string();
        (time, date_text(w!("dddd d MMMM")))
    }
}

fn clock(seconds: bool) -> (String, String) {
    let mut t = [0u16; 64];
    unsafe {
        // No flag = Windows' own long time, which has the seconds in it.
        let flags = if seconds { TIME_FORMAT_FLAGS(0) } else { TIME_NOSECONDS };
        let n = GetTimeFormatEx(PCWSTR::null(), flags, None, PCWSTR::null(), Some(&mut t));
        (String::from_utf16_lossy(&t[..(n.max(1) - 1) as usize]), date_text(w!("dddd d MMMM")))
    }
}

/// The battery's level and whether it's plugged in (None without one), for other modules.
pub(crate) fn battery_now() -> Option<(u8, bool)> {
    battery()
}

fn battery() -> Option<(u8, bool)> {
    let mut s = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut s).ok()? };
    if s.BatteryFlag & 128 != 0 || s.BatteryLifePercent > 100 {
        return None;
    }
    Some((s.BatteryLifePercent, s.ACLineStatus == 1))
}

/// What the battery reads in the notch: its level, or (after a click) how
/// long it will last. Windows only knows that on battery, and not at once
/// after unplugging.
fn battery_label(pct: u8, charging: bool, eta: bool) -> String {
    if !eta {
        return format!("{pct}%");
    }
    if charging {
        return if pct >= 100 { "Full".to_string() } else { "Charging".to_string() };
    }
    let mut s = SYSTEM_POWER_STATUS::default();
    let left = unsafe { GetSystemPowerStatus(&mut s).ok() }.map(|_| s.BatteryLifeTime).filter(|&t| t != u32::MAX);
    match left {
        Some(t) if t >= 3600 => format!("{}h {:02}m", t / 3600, t % 3600 / 60),
        Some(t) => format!("{}m", (t / 60).max(1)),
        None => "\u{2026}".to_string(),
    }
}

unsafe extern "system" fn collect_monitor(h: HMONITOR, _: HDC, _: *mut RECT, out: LPARAM) -> BOOL {
    (*(out.0 as *mut Vec<HMONITOR>)).push(h);
    true.into()
}

/// Every screen but the main one, left to right: (its rect, its DPI scale).
fn other_screens() -> Vec<(RECT, f32)> {
    let main = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
    screens(|m| m != main)
}

/// Every screen, left to right, as in `other_screens`.
fn all_screens() -> Vec<(RECT, f32)> {
    screens(|_| true)
}

fn screens(wanted: impl Fn(HMONITOR) -> bool) -> Vec<(RECT, f32)> {
    let mut mons: Vec<HMONITOR> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(collect_monitor), LPARAM(&mut mons as *mut _ as isize));
    }
    let mut out: Vec<(RECT, f32)> = mons
        .into_iter()
        .filter(|&m| wanted(m))
        .filter_map(|m| unsafe {
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            if !GetMonitorInfoW(m, &mut mi).as_bool() {
                return None;
            }
            let (mut dx, mut dy) = (96u32, 96u32);
            let _ = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            Some((mi.rcMonitor, dx.max(48) as f32 / 96.0))
        })
        .collect();
    out.sort_by_key(|(r, _)| (r.left, r.top));
    out
}

impl App {
    fn new(
        hwnd: HWND,
        notch_backdrop: Backdrop,
        dock_hwnd: HWND,
        trigger: HWND,
        preview_hwnd: HWND,
        (launcher_hwnd, launcher_backdrop): (HWND, Backdrop),
        dock_backdrops: Vec<Backdrop>,
        (flyout_hwnd, flyout_backdrop): (HWND, Backdrop),
        (widgets_hwnd, widgets_backdrop): (HWND, Backdrop),
        (switcher_hwnd, switcher_backdrop): (HWND, Backdrop),
        (quick_hwnd, quick_backdrop): (HWND, Backdrop),
        (osd_hwnd, osd_backdrop): (HWND, Backdrop),
        instance: HINSTANCE,
    ) -> Result<Self> {
        let mut cfg = Config::load();
        cfg.save_battery(battery());
        theme::set(&cfg.theme);
        theme::set_accent(&cfg.accent, cfg.accent_glass);
        theme::set_edge(cfg.theme_edge);
        theme::set_refraction(cfg.refraction);
        let gfx = Gfx::new()?;
        let volume = Volume::new().ok();
        let vol = volume.as_ref().and_then(|v| v.get()).unwrap_or((0.0, false));
        let media_tx = media::spawn();
        brightness::spawn_watcher();
        brightness::listen(hwnd);
        brightness::listen_display(hwnd);
        unsafe {
            let _ = windows::Win32::System::RemoteDesktop::WTSRegisterSessionNotification(
                hwnd,
                windows::Win32::System::RemoteDesktop::NOTIFY_FOR_THIS_SESSION,
            );
        }
        devices::listen(hwnd);
        // Cascade's own clipboard history, for when Windows won't share its own.
        unsafe {
            let _ = windows::Win32::System::DataExchange::AddClipboardFormatListener(hwnd);
        }
        let brightness_tx = brightness::spawn_setter();
        let radio_tx = radios::spawn();
        crate::netstate::spawn();
        if cfg.weather {
            weather::spawn(cfg.weather_location.clone(), cfg.fahrenheit);
        }
        shell::register_appbar(hwnd);
        let taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        // Sizes and the corner are in pixels (see `Spring::pixels`). Every
        // notch-style pop-up moves on the same springs (see `notchpop`).
        let size = crate::notchpop::size_spring(0.0);
        let mut start_w = size;
        start_w.value = cfg.idle_width * 0.4;
        Ok(Self {
            hwnd,
            gfx,
            tray: Some(Tray::new(hwnd)),
            taskbar_created,
            monitor: RECT::default(),
            area: RECT::default(),
            k: 1.0,
            dpi: 1.0,
            refresh_hz: 60,
            layer: Layer::default(),
            notch_backdrop,
            left_out: false,
            notch_blur: false,
            // Start small and flat so the notch grows in on launch.
            w: start_w,
            h: size,
            r: crate::notchpop::radius_spring(0.0),
            fade: crate::notchpop::fade_spring(0.0),
            tab: Spring::new(0.0, 520.0, 42.0),
            tabs_fade: Spring::new(0.0, 260.0, 30.0),
            // Stiff and close to critically damped, so the bar keeps up with
            // a held volume key instead of trailing behind it.
            level: Spring::new(vol.0, 1600.0, 78.0),
            bars: [Spring::new(0.0, 700.0, 30.0); BANDS],
            bars_fresh: false,
            notch_bars: false,
            widget_bars: false,
            dock_bars: false,
            dock_bars_at: Instant::now(),
            last_frame: Instant::now(),
            vsync: false,
            dirty: true,
            view: View::Idle,
            mode: Mode::Media,
            expanded: false,
            expand_pending: false,
            pinned: false,
            summoned: false,
            tracking: false,
            hovered: None,
            dragging: None,
            peek: None,
            fullscreen: shell::fullscreen_now(),
            fullscreen_misses: 0,
            shown: false,
            last_wheel: Instant::now(),
            media: None,
            art: None,
            media_tx,
            notif_tx: notifications::spawn(),
            notifs: notifications::Snapshot::default(),
            notif_ids: None,
            held_toasts: Vec::new(),
            held_lines: Vec::new(),
            shell_ticks: 0,
            volume,
            vol,
            brightness: 0,
            brightness_ok: false,
            brightness_tx,
            radios: Radios::default(),
            link: crate::netstate::Link::default(),
            radio_tx,
            wifi_tx: wifi::spawn(),
            wifi: wifi::Report::default(),
            wifi_open: false,
            bt: {
                bt::start();
                bt::Report::default()
            },
            bt_open: false,
            wifi_page: WifiPage::List,
            bt_page: BtPage::List,
            field: None,
            armed: false,
            pomo: Pomodoro::new(cfg.focus_minutes, cfg.break_minutes),
            quick_timer: None,
            dash_clocks: (String::new(), Vec::new()),
            dash_tick: 0,
            clock: crate::clockhost::ClockHost::new(),
            clock_line: None,
            ring_hot: None,
            panel_info: crate::panelinfo::Info::default(),
            weather: None,
            visualizer: Visualizer::default(),
            flyout_hidden: false,
            origin: 0.0,
            origin_y: 0.0,
            content_w: 0.0,
            dock: Dock::new(dock_hwnd, trigger, icons::spawn(), dock_backdrops),
            screens: Vec::new(),
            top_bar: None,
            notch_row: None,
            pop: 0,
            preview_dock: 0,
            menu_dock: 0,
            preview: Preview::new(preview_hwnd),
            hooks: Vec::new(),
            taskbar_hidden: false,
            instance,
            launcher: Launcher::new(launcher_hwnd, launcher_backdrop),
            launcher_menu: false,
            settings: None,
            systray: Systray::default(),
            switcher: Switcher::new(switcher_hwnd, switcher_backdrop),
            flyout: Flyout::new(flyout_hwnd, flyout_backdrop),
            quick: QuickMenu::new(quick_hwnd, quick_backdrop),
            deskosd: DeskOsd::new(osd_hwnd, osd_backdrop),
            annotate: None,
            banner: None,
            autoplay: None,
            snapfly: None,
            snapstrip: None,
            emoji: None,
            deskicons: None,
            emoji_target: HWND::default(),
            emoji_text: String::new(),
            clips: None,
            widget_clips: clipboard::Clips::default(),
            clip_tx: clipboard::spawn(),
            clip_target: HWND::default(),
            tray_rect: RECT::default(),
            outside_close: None,
            shell_msg: unsafe { RegisterWindowMessageW(w!("SHELLHOOK")) },
            shell_hooked: false,
            taskbar_hook: None,
            edge_key: String::new(),
            sysmon: Readings::default(),
            gpu_first: 0,
            stats_tx: sysmon::spawn(),
            stats_on: None,
            widgets: Widgets::new(widgets_hwnd, widgets_backdrop),
            widgets_seen: false,
            widgets_closed_at: None,
            dock_held: false,
            win_closed_at: None,
            tray_announced: None,
            sleep_told: None,
            tray_syncs: 0,
            message: String::new(),
            message_color: theme::accent(),
            device: None,
            capture: crate::capture::Watch::new(hwnd),
            cap_note: None,
            tasks: Default::default(),
            hosts: Default::default(),
            scenes: Default::default(),
            pkg_cards: Default::default(),
            pkg_from: None,
            cap_peek: false,
            rec_since: None,
            drag: None,
            desks: desktops::read(),
            events: Vec::new(),
            cal_tx: calendar::spawn(),
            cal_url: String::new(),
            cal_said: Vec::new(),
            perf: Perf::new(cfg.perf_log),
            mixer: Mixer::default(),
            outputs_open: false,
            mix_scroll: 0,
            mix_wheel: 0,
            lens_wanted: false,
            lens_on: false,
            update_available: None,
            updating: false,
            update_waiting: None,
            power: battery(),
            battery_eta: false,
            hover_misses: 0,
            cfg,
        })
    }

    fn start(&mut self) {
        crate::priority::apply(&self.cfg.priority);
        crate::priority::boost_ui_thread(&self.cfg.priority);
        crate::fileindex::start(self.cfg.file_index);
        let ready = shell::shell_ready();
        config::log(&format!(
            "started {} s after Windows (Explorer's taskbar up: {ready}; starts with Windows: {})",
            shell::uptime_secs(),
            shell::autostart_kind()
        ));
        shell::hint_late_autostart();
        if shellmode::active() {
            // Cascade is the shell: there's no Explorer taskbar to wait for.
            shellmode::init(self.instance, self.hwnd);
            self.make_desk_icons();
            unsafe {
                SetTimer(Some(self.hwnd), TIMER_SHELLPOLL, 2000, None);
            }
        } else if !ready {
            // Signed in a moment ago: Explorer is still on its way. Its
            // TaskbarCreated says when it's up; this is in case that's missed.
            unsafe {
                SetTimer(Some(self.hwnd), TIMER_SHELL, 1000, None);
            }
        }
        shell::ensure_shortcuts();
        crate::winset::start();
        self.share_focus();
        self.clock_tick();
        self.capture.configure(&self.cfg.clips);
        self.capture.sync_held();
        self.hosts.clips(self.cfg.clips.on && self.cfg.clips.capture);
        self.hosts.sync();
        self.scenes_start();
        launcher::spawn_scan();
        crate::drop::register(self.dock.hwnd, 0);
        self.apply_calendar();
        crate::cursors::configure(&self.cfg);
        crate::superdrag::configure(self.cfg.super_drag);
        crate::minanim::configure(
            self.cfg.min_animation && self.cfg.animations,
            &self.cfg.min_style,
            &self.cfg.restore_style,
        );
        crate::menu::configure(self.cfg.menu_animation && self.cfg.animations);
        crate::wobble::configure(
            self.cfg.wobbly && self.cfg.animations,
            self.cfg.wobbly_strength,
            self.cfg.wobbly_friction,
        );
        crate::tablet::configure(&self.cfg);
        crate::quickshare::configure(&self.cfg);
        crate::snapdrag::configure(self.cfg.snap_drag);
        crate::snapanim::configure(self.cfg.snap_animation && self.cfg.animations);
        self.switcher.set_zoom(self.cfg.task_view_animation && self.cfg.animations);
        crate::intro::configure(&self.cfg);
        // Before the taskbar and notch first draw, so they come in rather than pop up.
        crate::intro::play_login();
        crate::lockscreen::configure(&self.cfg.lock_picture);
        crate::ducker::configure(self.cfg.ducker_params());
        desktops::watch();
        if self.cfg.launcher && self.cfg.start_show_recent {
            launcher::spawn_recent();
        }
        update::configure(&self.cfg.update_branch, &self.cfg.github_token);
        if self.cfg.update_check {
            update::spawn_checker();
        }
        self.apply_taskbar();
        self.update_display();
        self.apply_flyout();
        self.apply_dock();
        self.retarget();
        // Starts the timer that keeps Liquid Glass's CPU rings live (the GPU
        // glass starts its own as soon as a pane is placed).
        self.arm_lens();
        if std::env::args().any(|a| a == "--settings") {
            self.open_settings();
        }
        if self.cfg.admin_helper {
            if std::env::args().any(|a| a == "--updated") {
                helper::restart();
            } else {
                helper::start();
            }
        }
        // The guard turned shell mode off (Cascade kept failing as the shell): say so.
        if let Some(note) = shellmode::take_note() {
            config::log(&format!("shell mode: {note}"));
            std::thread::spawn(move || unsafe {
                MessageBoxW(None, &windows::core::HSTRING::from(note), w!("Cascade"), MB_OK | MB_ICONWARNING);
            });
        }
    }

    fn shutdown(&mut self) {
        keyhook::draw_key(None);
        keyhook::configure(false, false, 0);
        crate::intro::cancel();
        // Windows' own minimise animation back, as it was.
        crate::minanim::release();
        // Windows' own snapping by moving back, as it was.
        crate::snapdrag::release();
        crate::winset::stop();
        // Puts any turned-down app's volume back.
        crate::ducker::configure(None);
        self.settings = None;
        self.visualizer.set(false);
        weather::stop();
        for h in self.hooks.drain(..).chain(self.taskbar_hook.take()) {
            unsafe {
                let _ = UnhookWinEvent(h);
            }
        }
        if self.shell_hooked {
            unsafe {
                let _ = DeregisterShellHookWindow(self.hwnd);
            }
            self.shell_hooked = false;
        }
        self.preview.hide();
        crate::drop::revoke(self.dock.hwnd);
        self.dock.shutdown();
        for d in &mut self.screens {
            d.shutdown();
        }
        if let Some(t) = &mut self.top_bar {
            t.shutdown();
        }
        shell::unregister_appbar(self.hwnd);
        self.tray = None;
        if self.flyout_hidden {
            shell::set_flyout_hidden(false);
            self.flyout_hidden = false;
        }
        if let Some(h) = self.systray.hwnd.take() {
            systray::stop(h);
        }
        if self.taskbar_hidden {
            shell::restore_taskbar();
            self.taskbar_hidden = false;
        }
        if let Some(d) = self.deskicons.take() {
            crate::deskicons::revoke_drop(d.hwnd);
        }
        shellmode::shutdown(self.hwnd);
    }

    fn update_display(&mut self) {
        unsafe {
            let mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(mon, &mut mi);
            self.monitor = mi.rcMonitor;
            let work = mi.rcWork;
            self.area = if work.right > work.left && work.bottom > work.top { work } else { mi.rcMonitor };
            let (mut dx, mut dy) = (96u32, 96u32);
            let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            self.dpi = dx as f32 / 96.0;
            self.k = self.dpi * self.cfg.scale;
            let mut dm = DEVMODEW { dmSize: std::mem::size_of::<DEVMODEW>() as u16, ..Default::default() };
            self.refresh_hz = if EnumDisplaySettingsW(PCWSTR::null(), ENUM_CURRENT_SETTINGS, &mut dm).as_bool()
                && dm.dmDisplayFrequency > 1
            {
                dm.dmDisplayFrequency
            } else {
                60
            };
        }
        self.dirty = true;
    }

    fn apply_flyout(&mut self) {
        let want = self.cfg.notch && self.cfg.hide_windows_flyout && (self.cfg.volume_osd || self.cfg.brightness_osd);
        // Also run when `want` is false: that restores a flyout left hidden
        // by a previous run that did not exit cleanly.
        shell::set_flyout_hidden(want);
        self.flyout_hidden = want;
    }

    fn apply_taskbar(&mut self) {
        if self.cfg.dock && self.cfg.hide_taskbar {
            shell::hide_taskbar();
            self.taskbar_hidden = true;
        } else {
            // Also undoes a hide left behind by a crashed run.
            shell::restore_taskbar();
            self.taskbar_hidden = false;
        }
        self.hook_taskbar();
    }

    fn apply_dock(&mut self) {
        // The launcher also watches the foreground window, to take over when
        // Windows opens its own Start menu (see `on_win_event`).
        // (As the shell, always: the volume keys and fullscreen apps are heard through them.)
        let hooks_wanted = self.cfg.dock || (self.cfg.launcher && self.cfg.launcher_win_key) || shellmode::active();
        if hooks_wanted && self.hooks.is_empty() {
            let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
            let ranges = [
                (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
                // A window dragged to another screen (its taskbar shows it).
                (EVENT_SYSTEM_MOVESIZESTART, EVENT_SYSTEM_MOVESIZEEND),
                (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
            ];
            for (lo, hi) in ranges {
                let h = unsafe { SetWinEventHook(lo, hi, None, Some(win_event), 0, 0, flags) };
                if !h.is_invalid() {
                    self.hooks.push(h);
                }
            }
            // Minimising, Cascade's own windows too (Settings, Files, the apps):
            // they go into their buttons like any other.
            let h = unsafe {
                SetWinEventHook(
                    EVENT_SYSTEM_MINIMIZESTART,
                    EVENT_SYSTEM_MINIMIZEEND,
                    None,
                    Some(win_event),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT,
                )
            };
            if !h.is_invalid() {
                self.hooks.push(h);
            }
            // Cascade's own app windows (Settings, the snip editor) being
            // dragged: the hooks above skip this process, so wobbly windows
            // and snapping by dragging hear of these here.
            let h = unsafe {
                SetWinEventHook(
                    EVENT_SYSTEM_MOVESIZESTART,
                    EVENT_SYSTEM_MOVESIZEEND,
                    None,
                    Some(own_move_event),
                    windows::Win32::System::Threading::GetCurrentProcessId(),
                    0,
                    WINEVENT_OUTOFCONTEXT,
                )
            };
            if !h.is_invalid() {
                self.hooks.push(h);
            }
        } else if !hooks_wanted {
            for h in self.hooks.drain(..) {
                unsafe {
                    let _ = UnhookWinEvent(h);
                }
            }
        }
        // Minimised windows only go into a button when there's a taskbar
        // to hear of it: only then is their picture held as they go.
        crate::minanim::set_docked(hooks_wanted && self.cfg.dock);
        // Windows appearing and going: the shell tells us about top-level
        // windows only.
        if hooks_wanted && !self.shell_hooked {
            self.shell_hooked = unsafe { RegisterShellHookWindow(self.hwnd) }.as_bool();
        } else if !hooks_wanted && self.shell_hooked {
            unsafe {
                let _ = DeregisterShellHookWindow(self.hwnd);
            }
            self.shell_hooked = false;
        }
        keyhook::configure(
            self.cfg.launcher && self.cfg.launcher_win_key,
            self.cfg.alt_tab,
            keyhook::shortcuts(&self.cfg),
        );
        keyhook::draw_key(self.cfg.annotate_key());
        if !self.cfg.alt_tab {
            self.switcher.hide_now();
        }
        self.switcher.set_style(crate::switcher::Style::parse(&self.cfg.alt_tab_style));
        self.preview.peek = self.cfg.taskbar_peek;
        if !self.cfg.launcher {
            self.launcher.hide();
        }
        self.configure_docks();
        self.show_docks();
        self.launcher.configure(&self.cfg);
        self.flyout.configure(self.cfg.acrylic, self.cfg.taskbar_opacity, self.cfg.corner_radius());
        self.quick.configure(self.cfg.acrylic, self.cfg.taskbar_opacity, self.cfg.corner_radius());
        // Pop-ups that look like the notch's take up its look first.
        crate::notchpop::set_style(crate::notchpop::Style {
            lip: self.cfg.lip(),
            acrylic: self.cfg.acrylic,
            opacity: self.cfg.taskbar_opacity,
            radius: self.cfg.corner_radius(),
            animate: self.cfg.popup_animation && self.cfg.animations,
        });
        if let Some(f) = &mut self.snapfly {
            f.pop.configure();
        }
        if let Some(s) = &mut self.snapstrip {
            s.pop.configure();
        }
        self.deskosd.configure();
        if let Some(a) = &mut self.annotate {
            a.configure();
        }
        if let Some(b) = &mut self.banner {
            b.configure();
        }
        if let Some(p) = &mut self.autoplay {
            p.configure();
        }
        if let Some(e) = &mut self.emoji {
            e.configure(self.cfg.acrylic, self.cfg.taskbar_opacity, self.cfg.corner_radius());
        }
        if let Some(c) = &mut self.clips {
            c.configure(self.cfg.acrylic, self.cfg.taskbar_opacity, self.cfg.corner_radius());
            if !self.cfg.shortcut_win_v {
                c.hide();
            }
        }
        self.widgets.configure(self.cfg.acrylic, self.cfg.taskbar_opacity, self.cfg.corner_radius());
        self.switcher.configure(self.cfg.acrylic, self.cfg.taskbar_opacity, self.cfg.corner_radius());
        self.notch_blur = theme::style_lip(
            &self.notch_backdrop,
            self.cfg.acrylic,
            self.cfg.taskbar_opacity,
            self.cfg.corner_radius(),
        );
        self.arm_stats();
        self.apply_edges(false);
        mouseedge::raise();
        let want_tray = self.cfg.dock && self.cfg.tray_icons;
        match (want_tray, self.systray.hwnd) {
            (true, None) => self.start_systray(),
            (false, Some(h)) => {
                systray::stop(h);
                self.systray = Systray::default();
                self.flyout.hide();
            }
            _ => {}
        }
        if self.cfg.dock {
            self.scan_docks();
        } else {
            self.preview.hide();
        }
        self.arm_clock();
    }

    /// Puts Cascade's hidden tray window in front of Explorer's. Not before
    /// Explorer's taskbar is up: a window of its class already there at
    /// sign-in can stop Explorer starting as the desktop, and it would have
    /// nothing to pass the icons on to anyway. TaskbarCreated tries again.
    fn start_systray(&mut self) {
        // (As the shell, Cascade's tray window is the only one there is.)
        if self.systray.hwnd.is_some() || !(shell::shell_ready() || shellmode::active()) {
            return;
        }
        self.systray.hwnd = systray::start(self.instance);
        self.tray_rect = RECT::default();
        // Apps still starting (or Explorer, at sign-in) miss the first
        // announcement: ask again a few times.
        self.tray_announced = Some(Instant::now());
        self.tray_syncs = 3;
        unsafe {
            SetTimer(Some(self.hwnd), TIMER_TRAYSYNC, 4000, None);
        }
    }

    /// A fullscreen app came to the front (true) or went.
    fn set_fullscreen(&mut self, on: bool) {
        self.fullscreen = on;
        crate::minanim::look_again();
        self.fullscreen_misses = 0;
        unsafe {
            if on {
                SetTimer(Some(self.hwnd), TIMER_FULLSCREEN, 3000, None);
            } else {
                let _ = KillTimer(Some(self.hwnd), TIMER_FULLSCREEN);
            }
        }
        self.retarget();
        self.show_docks();
        self.sync_visualizer();
        if self.fullscreen {
            self.preview.hide();
            self.raise_notch();
        }
        mouseedge::pause(self.fullscreen);
        mouseedge::raise();
        self.arm_stats();
        // A game that filled the screen after it came to the front.
        self.capture.sync_held();
    }

    /// With *Notch over fullscreen apps*, puts the notch (and its glass) on
    /// top of everything, the fullscreen app included.
    fn raise_notch(&mut self) {
        if !(self.fullscreen && self.cfg.notch_fullscreen && self.shown) {
            return;
        }
        unsafe {
            let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
        self.notch_backdrop.restack(self.hwnd);
        self.dirty = true;
    }

    /// Windows says when a fullscreen app closes, but a missed word (a game
    /// that crashed, a lock screen, a screen that changed under it) would leave
    /// the notch and taskbar hidden for good. So while they are hidden for one,
    /// look now and then that a window still covers a screen; if none has for
    /// two looks in a row, bring them back.
    fn check_fullscreen(&mut self) {
        if !self.fullscreen || shell::foreground_covers_screen() || shell::fullscreen_now() {
            self.fullscreen_misses = 0;
            // A fullscreen app that's always on top may have come back over it.
            self.raise_notch();
            return;
        }
        self.fullscreen_misses += 1;
        if self.fullscreen_misses >= 2 {
            config::log("fullscreen: no fullscreen app is in front any more; showing the notch again");
            self.set_fullscreen(false);
        }
    }

    /// Shell mode: nobody says when a fullscreen app comes or goes (Explorer
    /// tells its app bars), so Cascade looks at the window in front itself,
    /// when windows change and every couple of seconds.
    fn sync_fullscreen(&mut self) {
        if !shellmode::active() {
            return;
        }
        let screen = shell::fullscreen_screen();
        crate::minanim::look_again();
        // The taskbars' space, put back if something reset it.
        shellmode::enforce_work_areas(screen);
        // The desktop's icons under every app, whatever lifted them.
        if let Some(d) = &self.deskicons {
            crate::deskicons::ensure_low(d.hwnd);
        }
        let mut changed = false;
        for d in &mut self.screens {
            let on = screen == Some(d.monitor());
            changed |= d.fullscreen != on;
            d.fullscreen = on;
        }
        if changed {
            self.show_docks();
        }
        let main = screen == Some(self.monitor);
        if main != self.fullscreen {
            self.set_fullscreen(main);
        }
    }

    /// Shell mode: a notification that wasn't in the list last time shows in
    /// the notch, where Windows would have popped it up (the newest, if a few
    /// came at once). The first reading only notes what's already there.
    fn announce_notifs(&mut self, n: &notifications::Snapshot) {
        if !shellmode::active() || n.access != notifications::Access::Allowed {
            return;
        }
        let ids: Vec<u32> = n.items.iter().map(|i| i.id).collect();
        if let Some(known) = self.notif_ids.replace(ids) {
            if let Some(new) = n.items.iter().find(|i| !known.contains(&i.id)) {
                if self.quiet() {
                    self.held_toasts.push(new.clone());
                    self.held_toasts.truncate(50);
                    self.arm_quiet();
                } else {
                    self.show_banner(new.clone());
                }
            }
        }
    }

    /// Quiet hours or Do not disturb is on: alerts are held (see `winset::quiet`).
    fn quiet(&self) -> bool {
        crate::winset::quiet::active(self.fullscreen)
    }

    /// Holds an alert the notch would have shown, to say once Quiet hours end.
    fn hold_line(&mut self, text: String) {
        if self.held_lines.len() < 20 {
            self.held_lines.push(text);
            self.arm_quiet();
        }
    }

    /// Watches for Quiet hours ending, only while something is held for then.
    fn arm_quiet(&self) {
        unsafe {
            SetTimer(Some(self.hwnd), TIMER_QUIET, 5000, None);
        }
    }

    /// Lets out what Quiet hours held when they end: the newest pop-up, and one line
    /// in the notch saying how much came.
    fn check_quiet(&mut self) {
        if self.quiet() {
            return;
        }
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_QUIET);
        }
        let toasts = std::mem::take(&mut self.held_toasts);
        let lines = std::mem::take(&mut self.held_lines);
        let (n, m) = (toasts.len(), lines.len());
        if n + m == 0 {
            return;
        }
        if let Some(last) = toasts.last() {
            self.show_banner(last.clone());
        }
        let mut parts = Vec::new();
        if n > 0 {
            parts.push(format!("{n} notification{}", if n == 1 { "" } else { "s" }));
        }
        if let Some(first) = lines.first() {
            parts.push(if m == 1 { first.clone() } else { format!("{m} alerts, the latest: {}", lines[m - 1]) });
        }
        if n + m > 1 || m > 0 {
            self.notify(format!("Held while quiet: {}", parts.join(", ")), theme::accent(), false);
        }
    }

    /// Shell mode: the desktop icons' window, just above the desktop, under
    /// every app.
    fn make_desk_icons(&mut self) {
        if shellmode::desktop().is_none() {
            return;
        }
        // It takes the focus (for the desktop's keys) but never comes over apps (see `deskicons::keep_low`).
        let ex = WS_EX_LAYERED | WS_EX_TOOLWINDOW;
        let made = unsafe {
            CreateWindowExW(
                ex,
                w!("CascadeWindow"),
                w!("Desktop icons"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                // Not owned by the desktop: Windows keeps an owned window
                // above its owner by its own rules, which could put it
                // over apps. It's kept low by hand (see `deskicons::keep_low`).
                None,
                None,
                Some(self.instance),
                None,
            )
        };
        let Ok(hwnd) = made else { return };
        crate::deskicons::register_drop(hwnd);
        let mut d = crate::deskicons::DeskIcons::new(hwnd);
        d.place(self.area, self.dpi);
        self.deskicons = Some(d);
        crate::deskicons::watch();
        crate::deskicons::spawn_load();
        // The shell's menu handlers, loaded before the desktop's first right-click.
        crate::deskicons::warm_menus(std::time::Duration::from_secs(5));
    }

    /// A menu the desktop asked for, shown once its handler has returned (it waits for a pick).
    fn ask_desktop(ask: crate::deskicons::Ask) {
        let paths = match ask {
            crate::deskicons::Ask::ItemMenu(p) => Some(p),
            crate::deskicons::Ask::DesktopMenu => None,
        };
        let desktop = paths.is_none() as usize;
        *DESK_MENU_FOR.lock().unwrap_or_else(|e| e.into_inner()) = paths;
        msg::post(msg::DESK_MENU, desktop, 0);
    }

    fn handle_deskicons(&mut self, m: u32, _wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        let d = self.deskicons.as_mut()?;
        // A click meant for an app the icons' window had come up over, with
        // that window already active (else `WM_MOUSEACTIVATE` saw to it).
        if matches!(m, WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_RBUTTONDOWN) {
            if let Some(app) = crate::deskicons::app_under_pointer(d.hwnd) {
                unsafe {
                    let _ = SetForegroundWindow(app);
                }
                return Some(LRESULT(0));
            }
        }
        match m {
            WM_MOUSEMOVE => {
                // The pointer only reaches the icons over an app if their
                // window came up over it: put back at once, so the click
                // that follows goes to the app.
                crate::deskicons::ensure_low(d.hwnd);
                let (x, y) = lparam_xy(lp);
                d.on_move(x, y);
            }
            WM_MOUSELEAVE => d.on_leave(),
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                let (x, y) = lparam_xy(lp);
                let (ctrl, shift) = (_wp.0 & 0x0008 != 0, _wp.0 & 0x0004 != 0); // MK_CONTROL, MK_SHIFT
                unsafe {
                    let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(d.hwnd));
                }
                d.on_press(x, y, ctrl, shift);
            }
            WM_LBUTTONUP => {
                let (x, y) = lparam_xy(lp);
                d.on_release(x, y, _wp.0 & 0x0008 != 0, _wp.0 & 0x0004 != 0);
            }
            WM_CAPTURECHANGED => d.on_capture_lost(),
            WM_RBUTTONDOWN => {
                let (x, y) = lparam_xy(lp);
                if let Some(paths) = d.menu_paths_at(x, y) {
                    crate::deskicons::prefetch_menu(paths);
                }
            }
            WM_RBUTTONUP => {
                let (x, y) = lparam_xy(lp);
                let ask = d.on_right(x, y);
                Self::ask_desktop(ask);
            }
            WM_KEYDOWN | WM_SYSKEYDOWN if _wp.0 != 0x12 => {
                if let Some(ask) = d.on_key(_wp.0 as u16) {
                    Self::ask_desktop(ask);
                }
                if m == WM_SYSKEYDOWN {
                    return None;
                }
            }
            _ => return None,
        }
        Some(LRESULT(0))
    }

    /// The emoji panel, by the text cursor (see `emoji`).
    fn toggle_emoji(&mut self) {
        if let Some(e) = self.emoji.as_mut().filter(|e| e.open) {
            e.hide();
            return;
        }
        let fg = unsafe { GetForegroundWindow() };
        if self.emoji.as_ref().is_none_or(|e| e.hwnd != fg) {
            self.emoji_target = fg;
        }
        if self.emoji.is_none() {
            let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW;
            let (Ok(hwnd), Ok(backdrop)) =
                (create_window(w!("CascadeWindow"), self.instance, ex), Backdrop::create(self.instance))
            else {
                return;
            };
            let mut e = crate::emoji::EmojiPanel::new(hwnd, backdrop);
            e.configure(self.cfg.acrylic, self.cfg.taskbar_opacity, self.cfg.corner_radius());
            self.emoji = Some(e);
        }
        let at = clipboard::caret().unwrap_or_else(|| {
            let mut p = POINT::default();
            unsafe {
                let _ = GetCursorPos(&mut p);
            }
            p
        });
        let bounds = shell::work_area_of(RECT { left: at.x, top: at.y, right: at.x + 1, bottom: at.y + 1 });
        let k = self.dock.k();
        if let Some(e) = &mut self.emoji {
            e.show(at.x, at.y, bounds, k);
        }
    }

    fn handle_emoji(&mut self, m: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        let e = self.emoji.as_mut()?;
        let action = match m {
            WM_ACTIVATE => {
                if wp.0 & 0xFFFF == 0 {
                    e.hide();
                }
                return None;
            }
            WM_MOUSEMOVE => {
                let (x, y) = lparam_xy(lp);
                e.on_move(x, y);
                None
            }
            WM_LBUTTONUP => {
                let (x, y) = lparam_xy(lp);
                e.on_click(x, y)
            }
            WM_MOUSEWHEEL => {
                e.on_wheel(((wp.0 >> 16) & 0xFFFF) as u16 as i16);
                None
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => e.on_key(wp.0 as u16),
            _ => return None,
        };
        match action {
            Some(crate::emoji::Action::Pick(text)) => {
                e.hide();
                self.emoji_text = text;
                dock::focus_window(self.emoji_target);
                unsafe {
                    SetTimer(Some(self.hwnd), TIMER_EMOJI, 60, None);
                }
            }
            Some(crate::emoji::Action::Close) => e.hide(),
            None => {}
        }
        Some(LRESULT(0))
    }

    /// Drives came or went (`WM_DEVICECHANGE`): the ones that came are looked
    /// at (see `autoplay`), and a box about one that went is put away.
    fn on_volumes(&mut self, v: crate::autoplay::Volumes) {
        for letter in v.letters {
            if v.arrived {
                if self.cfg.autoplay {
                    crate::autoplay::arrived(self.hwnd, letter);
                }
            } else if let Some(p) = &mut self.autoplay {
                p.drive_gone(letter);
            }
        }
    }

    /// Drives were looked at (see `autoplay::arrived`): do what's set for
    /// each, or ask.
    fn on_autoplay(&mut self) {
        use crate::autoplay::Decision;
        for (info, decision) in crate::autoplay::take() {
            match decision {
                Decision::Do(action) => crate::autoplay::perform(self.hwnd, &info, action),
                Decision::Ask => self.show_autoplay(info),
            }
        }
    }

    /// Asks what to do about a drive (see `autoplay::Prompt`).
    fn show_autoplay(&mut self, info: crate::autoplay::Info) {
        if self.autoplay.is_none() {
            let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            let (Ok(hwnd), Ok(backdrop)) =
                (create_window(w!("CascadeWindow"), self.instance, ex), Backdrop::create(self.instance))
            else {
                return;
            };
            self.autoplay = Some(crate::autoplay::Prompt::new(hwnd, backdrop));
        }
        let work = shell::work_area_of(self.dock.monitor());
        let k = self.dock.k();
        let (anchor, from) = self.pop_anchor(work);
        if let Some(p) = &mut self.autoplay {
            p.show(info, anchor, k, from / k.max(0.1));
        }
    }

    fn handle_autoplay(&mut self, m: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        let p = self.autoplay.as_mut()?;
        match m {
            WM_TIMER if wp.0 == crate::autoplay::TIMER_HIDE => p.on_timer(),
            WM_MOUSEMOVE => {
                let (x, y) = lparam_xy(lp);
                p.on_move(x, y);
            }
            WM_MOUSELEAVE => p.on_leave(),
            WM_LBUTTONUP => {
                let (x, y) = lparam_xy(lp);
                if let Some(pick) = p.on_click(x, y) {
                    crate::autoplay::perform(self.hwnd, &pick.info, pick.action);
                }
            }
            _ => return None,
        }
        Some(LRESULT(0))
    }

    /// Snap layouts under window `w`'s maximise button `button` (see `snapflyout`).
    fn show_snap_flyout(&mut self, w: HWND, button: RECT) {
        if self.snapfly.is_none() {
            let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            let (Ok(hwnd), Ok(backdrop)) =
                (create_window(w!("CascadeWindow"), self.instance, ex), Backdrop::create(self.instance))
            else {
                return;
            };
            self.snapfly = Some(crate::snapflyout::Flyout::new(hwnd, backdrop));
        }
        if let Some(f) = &mut self.snapfly {
            f.show(w, button);
        }
    }

    /// The snap layouts a window dragged to the top of a screen asks for (see
    /// `snapdrag`): out of the notch when it's on that screen, else out of
    /// the middle of the screen's top.
    fn sync_snap_strip(&mut self) {
        let want = crate::snapdrag::wanted();
        if want.is_none() && self.snapstrip.is_none() {
            return;
        }
        if self.snapstrip.is_none() {
            // Click-through: the window being dragged keeps the mouse.
            let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            let (Ok(hwnd), Ok(backdrop)) =
                (create_window(w!("CascadeWindow"), self.instance, ex), Backdrop::create(self.instance))
            else {
                return;
            };
            self.snapstrip = Some(crate::snapdrag::Strip::new(hwnd, backdrop));
        }
        let (anchor, from_w) = match want {
            Some(w) => {
                let (a, from) = self.pop_anchor(w.work);
                if a.edge == Edge::Top {
                    (a, from)
                } else {
                    // A notch at the bottom: the layouts still drop from the top.
                    let centre = (w.work.left + w.work.right) / 2;
                    let flush =
                        unsafe { MonitorFromPoint(POINT { x: centre, y: w.work.top - 1 }, MONITOR_DEFAULTTONULL) }
                            .is_invalid();
                    let span = (w.work.left, w.work.right);
                    (crate::notchpop::Anchor { edge: Edge::Top, centre, line: w.work.top, span, flush }, 0.0)
                }
            }
            None => (crate::notchpop::Anchor { edge: Edge::Top, centre: 0, line: 0, span: (0, 0), flush: false }, 0.0),
        };
        if let Some(s) = &mut self.snapstrip {
            s.show(want, anchor, from_w / want.map_or(1.0, |w| w.k).max(0.1));
        }
    }

    /// The key to draw on the screen went down, or was let go of.
    fn on_annotate(&mut self, down: bool) {
        if !down {
            if let Some(a) = &mut self.annotate {
                a.stop();
            }
            return;
        }
        let Some((mods, _)) = self.cfg.annotate_key() else { return };
        let (class, instance) = (w!("CascadeWindow"), self.instance);
        let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        if self.annotate.is_none() {
            let (Ok(hwnd), Ok(backdrop)) = (create_window(class, instance, ex), Backdrop::create(instance)) else {
                return;
            };
            self.annotate = Some(crate::annotate::Annotate::new(hwnd, backdrop));
        }
        // The strip comes out on the screen the pointer's on.
        let mut at = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut at);
        }
        let screens = all_screens();
        let on = |r: &RECT| at.x >= r.left && at.x < r.right && at.y >= r.top && at.y < r.bottom;
        let Some(&(rect, k)) = screens.iter().find(|(r, _)| on(r)).or(screens.first()) else { return };
        let (anchor, from) = self.pop_anchor(shell::work_area_of(rect));
        let shift = mods & crate::capture::keys::SHIFT == 0;
        if let Some(a) = &mut self.annotate {
            a.start(&screens, &self.cfg.annotate_colour, shift, anchor, k, from / k.max(0.1), || {
                create_window(class, instance, ex).ok()
            });
        }
    }

    fn handle_annotate(&mut self, hwnd: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        let (done, colour) = self.annotate.as_mut()?.handle(hwnd, m, wp, lp);
        if let Some(c) = colour.filter(|c| *c != self.cfg.annotate_colour) {
            self.cfg.annotate_colour = c.into();
            Config::set("annotate_colour", c);
        }
        done
    }

    fn handle_snap_flyout(&mut self, m: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        let f = self.snapfly.as_mut()?;
        match m {
            WM_TIMER if wp.0 == crate::snapflyout::TIMER_POLL => f.on_poll(),
            WM_LBUTTONDOWN => {
                let (x, y) = lparam_xy(lp);
                f.on_down(x, y);
            }
            WM_LBUTTONUP => {
                let (x, y) = lparam_xy(lp);
                f.on_up(x, y);
            }
            _ => return None,
        }
        Some(LRESULT(0))
    }

    /// Shows a notification pop-up (see `banner`).
    fn show_banner(&mut self, n: notifications::Notif) {
        if self.banner.is_none() {
            let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            let (Ok(hwnd), Ok(backdrop)) =
                (create_window(w!("CascadeWindow"), self.instance, ex), Backdrop::create(self.instance))
            else {
                return;
            };
            self.banner = Some(crate::banner::Banner::new(hwnd, backdrop));
        }
        let work = shell::work_area_of(self.dock.monitor());
        let k = self.dock.k();
        let (anchor, from) = self.pop_anchor(work);
        if let Some(b) = &mut self.banner {
            b.show(n, anchor, k, from / k.max(0.1), &self.gfx);
        }
    }

    /// Where a pop-up about something that happened comes out (see
    /// `notchpop`): the notch itself, when it's along the top or bottom of
    /// the screen whose free area is `work`, so it looks as though the notch
    /// grew into it; otherwise the top middle of that screen. With it, the
    /// width (screen pixels) it grows from: the notch's, or nothing.
    fn pop_anchor(&self, work: RECT) -> (crate::notchpop::Anchor, f32) {
        use crate::notchpop::Anchor;
        let edge = self.notch_edge();
        let area = self.area;
        let overlaps =
            work.left < area.right && work.right > area.left && work.top < area.bottom && work.bottom > area.top;
        if self.shown && !edge.side() && overlaps {
            let centre = (area.left as f32 + self.cfg.notch_position * (area.right - area.left) as f32).round() as i32;
            // The same line the notch hangs from (see `render`).
            let line = if edge == Edge::Top { self.notch_row.map_or(area.top, |(l, _)| l) } else { area.bottom };
            let anchor = Anchor { edge, centre, line, span: (area.left, area.right), flush: true };
            return (anchor, self.w.value * self.k);
        }
        let centre = (work.left + work.right) / 2;
        // Against the screen's edge, the classic notch's ears flare into it.
        let flush =
            unsafe { MonitorFromPoint(POINT { x: centre, y: work.top - 1 }, MONITOR_DEFAULTTONULL) }.is_invalid();
        (Anchor { edge: Edge::Top, centre, line: work.top, span: (work.left, work.right), flush }, 0.0)
    }

    fn handle_banner(&mut self, m: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        let b = self.banner.as_mut()?;
        let mut action = None;
        match m {
            WM_TIMER if wp.0 == crate::banner::TIMER_HIDE => b.on_timer(),
            WM_MOUSEMOVE => {
                let (x, y) = lparam_xy(lp);
                b.on_move(x, y);
            }
            WM_MOUSELEAVE => b.on_leave(),
            WM_LBUTTONUP => {
                let (x, y) = lparam_xy(lp);
                action = b.on_click(x, y, &self.gfx);
            }
            // The reply box on a package's notification has the keys.
            WM_CHAR if b.replying() => b.on_char(wp.0 as u16),
            WM_KEYDOWN if b.replying() => action = b.on_key(wp.0 as u16, &self.gfx),
            WM_ACTIVATE if wp.0 & 0xFFFF == 0 && b.replying() => {
                b.on_keys_lost();
                return None;
            }
            _ => return None,
        }
        match action {
            Some(crate::banner::Action::Open(n)) => {
                // As clicking Windows' own: the app opens and the notification goes.
                if !n.aumid.is_empty() {
                    shell::open(&format!("shell:AppsFolder\\{}", n.aumid));
                }
                self.notifs.items.retain(|i| i.id != n.id);
                let _ = self.notif_tx.send(NotifCmd::Remove(n.id));
            }
            Some(crate::banner::Action::Did(n, did)) => {
                if did == Did::Dismiss {
                    notifications::remove_own(n.id);
                    self.relist_notifs();
                }
                self.tell_note(&n, did);
            }
            None => {}
        }
        Some(LRESULT(0))
    }

    // ---------------------------------------- packages' notifications --

    /// A package sent a notification (see `packages::notes`): it's listed,
    /// and pops up unless it's silent or it's Quiet hours.
    fn on_note(&mut self, pkg: &str, note: crate::packages::notes::Note) {
        let (silent, urgent) = (note.silent, note.urgent);
        let n = notifications::add_note(pkg, note);
        self.relist_notifs();
        if silent {
            return;
        }
        if self.quiet() && !urgent {
            self.held_toasts.retain(|h| h.id != n.id);
            self.held_toasts.push(n);
            self.held_toasts.truncate(50);
            self.arm_quiet();
        } else {
            self.show_banner(n);
        }
    }

    /// Tells the package what was done with its notification.
    fn tell_note(&mut self, n: &notifications::Notif, did: Did) {
        if let Some(from) = &n.from {
            self.hosts.tell(&from.pkg, &did.line(&from.note.id));
        }
    }

    /// Notifications that are gone from the list leave the notch too.
    fn notes_gone(&mut self, ids: &[u32]) {
        if ids.is_empty() {
            return;
        }
        self.held_toasts.retain(|n| !ids.contains(&n.id));
        if let Some(b) = &mut self.banner {
            for id in ids {
                b.gone(*id, &self.gfx);
            }
        }
        self.relist_notifs();
    }

    /// The notifications of packages that have stopped go with them.
    fn drop_stopped_notes(&mut self) {
        let hosts = &self.hosts;
        let ids = notifications::drop_notes(|p| !hosts.running(p));
        self.notes_gone(&ids);
    }

    /// Cascade's and packages' notifications changed: the panel's list shows them as they are.
    fn relist_notifs(&mut self) {
        self.notifs.items.retain(|n| !notifications::is_own(n.id));
        notifications::merge_own(&mut self.notifs);
        self.widgets.dirty = true;
    }

    /// Shell mode: the desktop was clicked and has the focus now. Nothing
    /// else says so (the window is Cascade's own), so the taskbars look again.
    fn on_desktop_focus(&mut self) {
        self.sync_fullscreen();
        if self.cfg.dock {
            unsafe {
                SetTimer(Some(self.dock.hwnd), TIMER_SCAN, 60, None);
            }
        }
    }

    /// Shell mode: the keyboard's volume and media keys. Windows hands a key
    /// no program took to the shell, and it's Explorer that turns the volume
    /// up and down for them; without it they'd do nothing.
    fn on_app_command(&mut self, cmd: u32) {
        const VOLUME_MUTE: u32 = 8;
        const VOLUME_DOWN: u32 = 9;
        const VOLUME_UP: u32 = 10;
        const MEDIA_NEXT: u32 = 11;
        const MEDIA_PREVIOUS: u32 = 12;
        const MEDIA_PLAY_PAUSE: u32 = 14;
        const MEDIA_PLAY: u32 = 46;
        const MEDIA_PAUSE: u32 = 47;
        match cmd {
            VOLUME_MUTE => {
                if let Some(v) = &self.volume {
                    v.toggle_mute();
                }
            }
            // Two in a hundred a press, as Windows steps it.
            VOLUME_DOWN | VOLUME_UP => {
                if let Some(v) = &self.volume {
                    v.nudge(if cmd == VOLUME_UP { 0.02 } else { -0.02 });
                }
            }
            MEDIA_NEXT => {
                let _ = self.media_tx.send(MediaCmd::Next);
            }
            MEDIA_PREVIOUS => {
                let _ = self.media_tx.send(MediaCmd::Previous);
            }
            MEDIA_PLAY_PAUSE | MEDIA_PLAY | MEDIA_PAUSE => {
                let _ = self.media_tx.send(MediaCmd::PlayPause);
            }
            _ => {}
        }
    }

    /// A shortcut Cascade answers as the shell (see `shellmode::on_hotkey`).
    fn on_hotkey(&mut self, id: i32) {
        use shellmode::Hotkey;
        if let Some((a, held)) = crate::capture::action_of(id) {
            // With other keys held it's only for games (one may have just closed).
            if held && !self.capture.game_in_front() {
                self.capture.sync_held();
                return;
            }
            if a == crate::capture::settings::Action::This {
                self.record_this_window();
            } else {
                self.capture.on_hotkey(a);
            }
            return;
        }
        match shellmode::on_hotkey(id) {
            Some(Hotkey::Search | Hotkey::Start) if self.cfg.launcher => self.toggle_launcher(),
            Some(Hotkey::Snip) => crate::snip::start(self.instance, false),
            // Win+Shift+R again while recording stops it.
            Some(Hotkey::Record) if crate::recorder::recording() => crate::recorder::stop(),
            Some(Hotkey::Record) => crate::snip::start(self.instance, true),
            Some(Hotkey::Emoji) => self.toggle_emoji(),
            Some(Hotkey::Language) => {
                if let Some(name) = crate::lang::next() {
                    self.notify(name, theme::accent(), false);
                }
            }
            Some(Hotkey::Project) => {
                use crate::winset::display;
                let names: Vec<String> = display::LAYOUTS.iter().map(|(n, _)| n.to_string()).collect();
                if let Some(i) = crate::winset::pick(self.hwnd, &names, display::layout()) {
                    display::set_layout(i);
                }
            }
            Some(Hotkey::App(n)) if self.cfg.dock => {
                // The nth app on the taskbar the pointer is on, as Windows counts them.
                let di = self.dock_under_cursor();
                let shown: Vec<usize> = {
                    let d = self.dock_mut(di);
                    (0..d.apps.len()).filter(|&i| d.apps[i].pinned || !d.apps[i].windows.is_empty()).collect()
                };
                if let Some(&i) = shown.get(n) {
                    self.dock_mut(di).activate(i);
                }
            }
            _ => {}
        }
    }

    /// Shell mode: if Explorer has come up as the shell under Cascade
    /// (something started it with nothing to open, and it took the job),
    /// start over: the next copy runs beside Explorer, as usual.
    fn yield_to_explorer(&mut self) {
        if !shellmode::explorer_took_over() {
            return;
        }
        config::log("shell mode: Explorer has made itself the shell; restarting to run beside it");
        if shell::spawn_restart() {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_SHELLPOLL);
                let _ = PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }

    /// Explorer made its taskbar: at sign-in, or after it restarted.
    fn on_shell_ready(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_SHELL);
        }
        if shellmode::active() {
            // As the shell, Cascade hears its own tray announcements here.
            self.yield_to_explorer();
            return;
        }
        config::log(&format!("Explorer's taskbar is up, {} s after Windows started", shell::uptime_secs()));
        if let Some(t) = &self.tray {
            t.add();
        }
        // App bars registered before Explorer was up went nowhere, so the
        // shell never says when fullscreen apps come and go: register again,
        // and don't stay hidden for a fullscreen app that was never there.
        shell::register_appbar(self.hwnd);
        let fullscreen = shell::fullscreen_now();
        if fullscreen != self.fullscreen {
            self.set_fullscreen(fullscreen);
        }
        if self.taskbar_hidden {
            shell::hide_taskbar();
        }
        self.hook_taskbar();
        self.update_display();
        self.configure_docks();
        self.show_docks();
        if self.cfg.dock && self.cfg.tray_icons {
            self.start_systray();
        }
        self.apply_flyout();
        self.retarget();
    }

    // ------------------------------------------------------------ state --

    fn playing(&self) -> bool {
        self.media.as_ref().is_some_and(|m| m.playing)
    }

    fn compute_view(&self) -> View {
        if self.peek.is_some() && !self.expanded {
            View::Peek
        } else if self.expanded {
            View::Expanded
        } else if self.live_any() {
            View::Live
        } else {
            View::Idle
        }
    }

    /// Game clips is recording (a game's replay buffer, the whole screen, or
    /// a recording by hand): the notch says so while it rests.
    fn rec_live(&self) -> bool {
        self.cfg.clips.on && self.capture.active()
    }

    /// Music, the focus timer or an event coming up, for the resting notch
    /// (Live activity, which can be off).
    fn others_live(&self) -> bool {
        self.cfg.live_activity && (self.playing() || self.pomo.running() || self.countdown().is_some())
    }

    /// Something for the resting notch to show: music, the focus timer, an
    /// event coming up, or clips recording. The recording shows whatever
    /// Live activity says: it's how you know you're being recorded.
    fn live_any(&self) -> bool {
        self.others_live() || self.rec_live() || self.clock_line.is_some()
    }

    /// Whether the resting notch shows the recording on its own: nothing
    /// else is live (else it's a dot in the corner).
    fn rec_alone(&self) -> bool {
        self.rec_live() && !self.others_live() && self.clock_line.is_none()
    }

    /// Over a fullscreen game being recorded, the notch is left out of
    /// captures: the game's picture is taken from the screen then (see
    /// `capture::helper::video`), and the notch isn't part of the game.
    fn sync_left_out(&mut self) {
        let game = self.cfg.clips.target != "everything";
        let out = self.fullscreen && game && self.rec_live();
        if out != self.left_out {
            self.left_out = out;
            crate::backdrop::leave_out(self.hwnd, out);
            self.notch_backdrop.leave_out(out);
        }
    }

    /// How long the record key's recording has gone, as "1:05" or "1:02:03".
    fn rec_time(&self) -> Option<String> {
        let s = self.rec_since.filter(|_| self.capture.manual())?.elapsed().as_secs();
        Some(if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) })
    }

    /// The recording's red, blinking once a second while it's by hand.
    fn rec_red(&self, alpha: f32) -> Color {
        let dim = self.capture.manual() && self.rec_since.is_some_and(|t| t.elapsed().as_secs() % 2 == 1);
        Color(1.0, 0.27, 0.23, alpha * if dim { 0.35 } else { 1.0 })
    }

    /// Starts or stops the once-a-second redraw for the recording's time.
    fn sync_rec_timer(&mut self) {
        let on = self.rec_live() && self.capture.manual() && self.rec_since.is_some();
        unsafe {
            if on {
                SetTimer(Some(self.hwnd), TIMER_REC, 1000, None);
            } else {
                let _ = KillTimer(Some(self.hwnd), TIMER_REC);
            }
        }
    }

    fn notch_edge(&self) -> Edge {
        Edge::parse(&self.cfg.notch_edge)
    }

    /// Whether the resting notch is a slim strip that doesn't grow for music
    /// or the focus timer (a line in it lights up instead): the lip, and the
    /// classic notch on a side edge.
    fn flat_rest(&self) -> bool {
        // In a row with the top bar it rests as deep as the bars instead.
        self.notch_row.is_none() && (self.cfg.lip() || self.notch_edge().side())
    }

    /// In a row with the top bar: how deep the row is, in layout units (the
    /// resting notch is that deep, so it ends where the bars beside it do).
    fn row_depth(&self) -> Option<f32> {
        self.notch_row.map(|(_, d)| d as f32 / self.k.max(0.1))
    }

    /// Corner radius of the lip and the notch pulled down from it: the same
    /// as the panels' (and their blur's), whatever the notch's own scale.
    fn lip_radius(&self) -> f32 {
        self.cfg.corner_radius() / self.cfg.scale.max(0.1)
    }

    /// Width, height and corner radius of a view, in layout units.
    fn size_of(&self, view: View) -> (f32, f32, f32) {
        let (iw, ih) = (self.cfg.idle_width, self.cfg.idle_height);
        let lip = self.cfg.lip();
        if let (Some(h), View::Idle | View::Live) = (self.row_depth(), view) {
            // The middle of the row: as deep as the bars, in the same glass
            // as them (the lip style) or the black notch.
            let w = if view == View::Live { iw + 104.0 } else { iw };
            return (w, h, if lip { self.lip_radius() } else { h * 0.36 });
        }
        if matches!(view, View::Idle | View::Live) && self.flat_rest() {
            // The lip is sized in pixels at 100%, apart from the notch's scale.
            let s = self.cfg.scale.max(0.1);
            let (along, depth, r) = if lip {
                (self.cfg.lip_width / s, self.cfg.lip_height / s, self.lip_radius())
            } else {
                (iw, ih, ih * 0.36)
            };
            // Against a side edge the strip stands upright.
            return if self.notch_edge().side() { (depth, along, r) } else { (along, depth, r) };
        }
        let (w, h, r) = match view {
            View::Idle => (iw, ih, ih * 0.36),
            View::Live => (iw + 104.0, ih, ih * 0.42),
            View::Peek if self.peek == Some(PeekKind::Timer) => (iw + 170.0, ih + 12.0, (ih + 12.0) * 0.4),
            View::Peek if matches!(self.peek, Some(PeekKind::Message | PeekKind::Power)) => {
                (iw + 190.0, ih + 12.0, (ih + 12.0) * 0.4)
            }
            View::Peek if self.peek == Some(PeekKind::Ring) => (iw + 300.0, ih + 12.0, (ih + 12.0) * 0.4),
            View::Peek if self.peek == Some(PeekKind::Capture) && self.cap_two_lines() => {
                (iw + 250.0, ih + 30.0, (ih + 12.0) * 0.4)
            }
            View::Peek if matches!(self.peek, Some(PeekKind::Device | PeekKind::Capture)) => {
                (iw + 250.0, ih + 12.0, (ih + 12.0) * 0.4)
            }
            View::Peek => (iw + 110.0, ih + 12.0, (ih + 12.0) * 0.4),
            // Every tab is as wide, so the tab bar under them holds still.
            View::Expanded => {
                let (h, r) = match self.mode {
                    Mode::Media if self.media.is_some() => (148.0, 30.0),
                    Mode::Media => (102.0, 28.0),
                    Mode::Controls if self.wifi_open || self.bt_open => (self.list_h(), 30.0),
                    Mode::Controls => (CONTROLS_H + self.quick2_h() + self.mixer_h(), 30.0),
                };
                (420.0, h + self.tasks_h() + TAB_BAR, r)
            }
        };
        // A pop-up in the row is never shallower than the notch resting there.
        let h = match (view, self.row_depth()) {
            (View::Peek, Some(row)) => h.max(row),
            _ => h,
        };
        (w, h, if lip { self.lip_radius() } else { r })
    }

    /// Re-derives the view and animation targets after any state change.
    fn retarget(&mut self) {
        self.sync_left_out();
        // The Wi-Fi and Bluetooth lists close with the notch.
        if !self.expanded {
            if self.wifi_open || self.bt_open {
                self.close_pages();
            }
            self.wifi_open = false;
            self.bt_open = false;
        }
        // A game clips pop-up shows even over a fullscreen game, or with the notch off.
        let visible = (self.cfg.notch || self.summoned || self.cap_peek)
            && (self.cap_peek || !(self.cfg.hide_in_fullscreen && self.fullscreen && !self.cfg.notch_fullscreen));
        if visible != self.shown {
            self.shown = visible;
            unsafe {
                let _ = ShowWindow(self.hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
            }
            if !visible {
                self.expanded = false;
                self.peek = None;
                self.layer.release();
                self.notch_backdrop.hide();
            }
        }

        if self.pinned && !self.expanded {
            self.pinned = false;
            crate::mousehook::set_rect(3, None);
        }

        let view = self.compute_view();
        if view != self.view {
            if view == View::Expanded {
                self.tasks.sweep();
            }
            self.view = view;
            self.fade.snap(0.0);
            self.fade.set(1.0);
            self.tabs_fade.snap(0.0);
            self.tabs_fade.set(1.0);
            unsafe {
                if view == View::Expanded {
                    SetTimer(Some(self.hwnd), TIMER_TICK, 1000, None);
                } else {
                    let _ = KillTimer(Some(self.hwnd), TIMER_TICK);
                }
            }
        }
        let (w, h, r) = self.size_of(view);
        self.w.set(w);
        self.h.set(h);
        self.r.set(r);
        self.sync_notch_gap();

        self.sync_visualizer();
        self.dirty = true;
    }

    /// Runs the music visualizer while something on screen shows its bars:
    /// the notch (or the lip's line), the taskbar's music widget or the
    /// widgets panel's music card.
    fn sync_visualizer(&mut self) {
        let playing = self.playing();
        self.notch_bars = self.shown
            && playing
            && match self.view {
                View::Live if self.rec_alone() => false,
                View::Live if self.flat_rest() => self.cfg.lip_visualizer,
                View::Live => self.cfg.visualizer,
                View::Expanded => self.mode == Mode::Media && self.cfg.visualizer,
                _ => false,
            };
        let chip = [&self.cfg.taskbar_left, &self.cfg.taskbar_right]
            .iter()
            .any(|l| l.split(',').any(|c| c.trim().eq_ignore_ascii_case("music")));
        let widget_bars = playing && self.cfg.widget_visualizer && (self.widgets.open || (chip && self.dock.visible()));
        self.dock_bars = chip && self.dock.visible();
        if widget_bars != self.widget_bars {
            // Draw them in, or take them away.
            self.widget_bars = widget_bars;
            self.dock.dirty = true;
            self.widgets.dirty = true;
        }
        let on = self.notch_bars || self.widget_bars;
        self.visualizer.set(on);
        if !on {
            for b in &mut self.bars {
                b.set(0.0);
            }
        }
    }

    /// The visualizer's bands as they are on screen now.
    fn levels(&self) -> [f32; BANDS] {
        std::array::from_fn(|i| self.bars[i].value)
    }

    fn set_mode(&mut self, mode: Mode) {
        if mode != self.mode {
            self.mode = mode;
            self.wifi_open = false;
            self.bt_open = false;
            if mode == Mode::Controls {
                self.read_mixer();
            }
            self.tab.set(MODES.iter().position(|&m| m == mode).unwrap_or(0) as f32);
            self.hovered = None;
            self.fade.snap(0.0);
            self.fade.set(1.0);
            self.retarget();
        }
    }

    fn show_peek(&mut self, kind: PeekKind) {
        if !self.shown {
            return;
        }
        let value = match kind {
            PeekKind::Volume => self.vol.0,
            PeekKind::Brightness => self.brightness as f32 / 100.0,
            PeekKind::Timer
            | PeekKind::Message
            | PeekKind::Device
            | PeekKind::Power
            | PeekKind::Capture
            | PeekKind::Ring => 0.0,
        };
        let again = self.peek == Some(kind) && self.view == View::Peek;
        if self.peek != Some(kind) {
            self.level.snap(value);
        }
        self.level.set(value);
        self.peek = Some(kind);
        unsafe {
            let ms = match kind {
                PeekKind::Timer | PeekKind::Message | PeekKind::Power => 4000,
                PeekKind::Device => 6000,
                PeekKind::Capture => self.cap_note.as_ref().map_or(4000, |n| n.ms),
                // Until it's dismissed, or Clock counts it as missed.
                PeekKind::Ring => self.clock.data.settings.ring_minutes.max(1) as u32 * 60_000 + 5000,
                _ => PEEK_MS,
            };
            SetTimer(Some(self.hwnd), TIMER_PEEK, ms, None);
            if self.flyout_hidden && matches!(kind, PeekKind::Volume | PeekKind::Brightness) {
                // The flyout host can be created lazily on first use. Looking
                // for it walks Explorer's windows, so only once per pop-up;
                // the timer catches one made after that.
                if !again {
                    shell::set_flyout_hidden(true);
                }
                SetTimer(Some(self.hwnd), TIMER_FLYOUT, 60, None);
            }
        }
        if again {
            // Already open at the right size: only the level moves.
            self.dirty = true;
        } else {
            self.retarget();
        }
    }

    // ----------------------------------------------------------- events --

    fn handle(&mut self, hwnd: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        if self.settings.as_ref().is_some_and(|s| s.hwnd == hwnd) {
            return self.handle_settings(m, wp, lp);
        }
        if hwnd == self.launcher.hwnd {
            return self.handle_launcher(m, wp, lp);
        }
        if hwnd == self.flyout.hwnd {
            return self.handle_flyout(m, wp, lp);
        }
        if hwnd == self.quick.hwnd {
            return self.handle_quick(m, wp, lp);
        }
        if self.deskicons.as_ref().is_some_and(|d| d.hwnd == hwnd) {
            return self.handle_deskicons(m, wp, lp);
        }
        if self.emoji.as_ref().is_some_and(|e| e.hwnd == hwnd) {
            return self.handle_emoji(m, wp, lp);
        }
        if self.banner.as_ref().is_some_and(|b| b.hwnd == hwnd) {
            return self.handle_banner(m, wp, lp);
        }
        if self.autoplay.as_ref().is_some_and(|p| p.hwnd == hwnd) {
            return self.handle_autoplay(m, wp, lp);
        }
        if self.snapfly.as_ref().is_some_and(|f| f.hwnd() == hwnd) {
            return self.handle_snap_flyout(m, wp, lp);
        }
        if self.annotate.as_ref().is_some_and(|a| a.owns(hwnd)) {
            return self.handle_annotate(hwnd, m, wp, lp);
        }
        if hwnd == self.deskosd.hwnd {
            if m == WM_TIMER && wp.0 == deskosd::TIMER_HIDE {
                self.deskosd.on_timer();
                return Some(LRESULT(0));
            }
            return None;
        }
        if self.clips.as_ref().is_some_and(|c| c.hwnd == hwnd) {
            return self.handle_clips(m, wp, lp);
        }
        if hwnd == self.widgets.hwnd {
            return self.handle_widgets(m, wp, lp);
        }
        if hwnd == self.switcher.overlay {
            return self.handle_switcher(m, wp, lp);
        }
        if m == msg::APPBAR {
            // Drawing on the screen covers it, but it isn't a fullscreen app.
            let drawing = self.annotate.as_ref().is_some_and(|a| a.up());
            if drawing && wp.0 as u32 == ABN_FULLSCREENAPP && lp.0 != 0 {
                return Some(LRESULT(0));
            }
            if let Some(i) = self.screens.iter().position(|d| d.hwnd == hwnd) {
                // Another screen's taskbar: only that screen is affected.
                match wp.0 as u32 {
                    ABN_FULLSCREENAPP => {
                        self.screens[i].fullscreen = lp.0 != 0 && !shell::overlay_in_front();
                        self.show_docks();
                    }
                    ABN_POSCHANGED => self.screens[i].reposition(),
                    _ => {}
                }
                return Some(LRESULT(0));
            }
            match wp.0 as u32 {
                ABN_FULLSCREENAPP => {
                    // A see-through, click-through overlay over the whole
                    // screen (Claude's computer-use frame, a screen recorder's
                    // border) isn't a fullscreen app: stay.
                    let on = lp.0 != 0 && !shell::overlay_in_front();
                    if lp.0 != 0 && !on {
                        config::log("fullscreen: Windows says a fullscreen app came up, but it's an overlay; staying");
                    }
                    if on != self.fullscreen {
                        self.set_fullscreen(on);
                    }
                }
                ABN_POSCHANGED if hwnd == self.dock.hwnd => {
                    self.dock.reposition();
                    mouseedge::raise();
                    self.sync_notch_row();
                }
                ABN_POSCHANGED if self.top_bar.as_ref().is_some_and(|t| t.hwnd == hwnd) => {
                    if let Some(t) = &mut self.top_bar {
                        t.reposition();
                    }
                    self.sync_notch_row();
                }
                _ => {}
            }
            return Some(LRESULT(0));
        }
        if m == self.taskbar_created && m != 0 {
            // Explorer made its taskbar (sign-in, or it restarted): its tray
            // window now sits in front of ours, so take the front back and
            // have the apps add their icons here. Our own announcement comes
            // back to us too, hence the pause.
            let echo = self.tray_announced.is_some_and(|t| t.elapsed() < Duration::from_secs(2));
            if self.systray.hwnd.is_some() && !echo {
                unsafe {
                    SetTimer(Some(self.hwnd), TIMER_TRAYSYNC, 500, None);
                }
            }
            if !echo {
                self.on_shell_ready();
            }
            return Some(LRESULT(0));
        }
        if m == self.shell_msg && m != 0 {
            // A window is being minimised (or brought back): Windows asks
            // the shell where its taskbar button is, to animate it into (or
            // out of) that button.
            const HSHELL_GETMINRECT: u32 = 5;
            if wp.0 as u32 == HSHELL_GETMINRECT && lp.0 != 0 {
                #[repr(C)]
                struct ShellHookInfo {
                    hwnd: HWND,
                    rc: RECT,
                }
                let info = unsafe { &mut *(lp.0 as *mut ShellHookInfo) };
                let rect = std::iter::once(&self.dock).chain(self.screens.iter()).find_map(|d| d.min_rect(info.hwnd));
                if let Some(r) = rect {
                    info.rc = r;
                    // Going in: Windows waits for this answer before it hides
                    // the window, so its picture can be up before it goes.
                    if !crate::minanim::windows_animates() {
                        crate::minanim::hold_now(info.hwnd);
                    }
                    return Some(LRESULT(1));
                }
                return Some(LRESULT(0));
            }
            self.on_shell(wp.0 as u32, HWND(lp.0 as *mut _));
            return Some(LRESULT(0));
        }
        match m {
            WM_DISPLAYCHANGE | WM_DPICHANGED => {
                self.update_display();
                let (area, dpi) = (self.area, self.dpi);
                if let Some(d) = &mut self.deskicons {
                    d.place(area, dpi);
                }
                self.apply_edges(true);
                self.configure_docks();
                self.show_docks();
                if self.cfg.dock {
                    self.scan_docks();
                }
                self.retarget();
                return Some(LRESULT(0));
            }
            WM_DWMCOLORIZATIONCOLORCHANGED if hwnd == self.hwnd => {
                theme::refresh_accent();
                crate::cursors::configure(&self.cfg);
                if theme::follows_accent() {
                    self.apply_dock();
                    self.restyle();
                }
                return Some(LRESULT(0));
            }
            WM_SETTINGCHANGE if hwnd == self.hwnd && wp.0 as u32 == SPI_SETDESKWALLPAPER.0 => {
                // Windows' lock screen picture may follow it (`lock_picture`).
                crate::lockscreen::wallpaper_changed();
            }
            WM_SETTINGCHANGE if wp.0 as u32 == SPI_SETWORKAREA.0 => {
                if hwnd == self.hwnd {
                    shellmode::enforce_work_areas(shell::fullscreen_screen());
                }
                self.dock.refresh_place();
                for d in &mut self.screens {
                    d.refresh_place();
                }
                if let Some(t) = &mut self.top_bar {
                    t.refresh_place();
                }
                if hwnd == self.hwnd {
                    // A taskbar came or went: the notch keeps clear of it.
                    self.update_display();
                    self.sync_notch_row();
                    // The desktop's icons too.
                    let (area, dpi) = (self.area, self.dpi);
                    if let Some(d) = &mut self.deskicons {
                        d.place(area, dpi);
                    }
                }
                return None;
            }
            _ => {}
        }
        if let Some(i) = self.dock_index(hwnd) {
            return self.handle_dock(i, hwnd, m, wp, lp);
        }
        if hwnd == self.preview.hwnd {
            return self.handle_preview(m, wp, lp);
        }
        self.handle_notch(m, wp, lp)
    }

    fn handle_notch(&mut self, m: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        match m {
            // A text box on a Wi-Fi or Bluetooth page has the keys (see `netlists`).
            WM_CHAR if self.field.is_some() => {
                if let Some(c) = char::from_u32(wp.0 as u32) {
                    self.net_char(c);
                }
            }
            WM_KEYDOWN if self.field.is_some() => {
                if !self.net_key(wp.0 as u16) {
                    return None;
                }
            }
            WM_ACTIVATE if wp.0 & 0xFFFF == 0 && self.field.is_some() => {
                self.on_keys_lost();
                return None;
            }
            WM_MOUSEMOVE => {
                let (x, y) = lparam_xy(lp);
                self.on_mouse_move(x, y);
            }
            WM_MOUSELEAVE => self.on_mouse_leave(),
            WM_LBUTTONDOWN => {
                let (x, y) = lparam_xy(lp);
                self.on_press(x, y);
            }
            WM_LBUTTONUP => {
                let (x, y) = lparam_xy(lp);
                self.on_click(x, y);
            }
            WM_MOUSEWHEEL => {
                let delta = ((wp.0 >> 16) & 0xFFFF) as u16 as i16;
                self.on_wheel(delta);
            }
            // A sideways swipe on a touchpad (or tilting the wheel) flips tabs
            // the way it moves.
            WM_MOUSEHWHEEL if self.expanded => {
                let delta = ((wp.0 >> 16) & 0xFFFF) as u16 as i16;
                self.on_wheel(delta.saturating_neg());
            }
            WM_TIMER => self.on_timer(wp.0),
            msg::VOLUME => {
                let vol = (wp.0 as f32 / 1000.0, lp.0 != 0);
                // The taskbar's speaker only changes at a few levels: redraw
                // the whole bar for those, not for every step of the volume.
                if speaker_tier(vol.0, vol.1) != speaker_tier(self.vol.0, self.vol.1) {
                    self.dock.dirty = true;
                }
                self.vol = vol;
                let in_controls = self.expanded && self.mode == Mode::Controls;
                if in_controls {
                    self.dirty = true;
                } else if self.cfg.volume_osd {
                    self.show_peek(PeekKind::Volume);
                }
            }
            msg::BRIGHTNESS => {
                self.brightness = wp.0 as u32;
                self.brightness_ok = true;
                brightness::remember(self.brightness);
                let in_controls = self.expanded && self.mode == Mode::Controls;
                if in_controls {
                    self.dirty = true;
                } else if self.cfg.brightness_osd {
                    self.show_peek(PeekKind::Brightness);
                }
            }
            // Windows' brightness setting changes as soon as the keys are
            // pressed, well before the WMI event comes in.
            WM_WTSSESSION_CHANGE => {
                if wp.0 == WTS_SESSION_LOCK {
                    crate::intro::on_lock();
                    self.on_annotate(false);
                    crate::scenes::watch::tell(|t| t.locked = true);
                    self.hosts.power("lock", None);
                }
                if wp.0 == WTS_SESSION_UNLOCK {
                    crate::intro::on_unlock();
                    crate::scenes::watch::tell(|t| {
                        t.locked = false;
                        t.unlocked = Some(Instant::now());
                    });
                    self.hosts.power("unlock", None);
                }
                if wp.0 == WTS_SESSION_UNLOCK || wp.0 == WTS_CONSOLE_CONNECT {
                    self.after_wake();
                }
            }
            WM_POWERBROADCAST => {
                if wp.0 == PBT_APMPOWERSTATUSCHANGE {
                    self.on_power();
                }
                // Packages that follow the PC's power (Desk dashboard's phone).
                if wp.0 == PBT_APMSUSPEND {
                    self.tell_sleep();
                }
                if wp.0 == PBT_APMRESUMESUSPEND || wp.0 == PBT_APMRESUMEAUTOMATIC {
                    self.hosts.power("wake", None);
                }
                match unsafe { brightness::display_state(wp, lp) } {
                    Some(0) => self.hosts.power("display-off", None),
                    Some(1) => self.hosts.power("display-on", None),
                    _ => {}
                }
                if wp.0 == PBT_APMRESUMEAUTOMATIC
                    || wp.0 == PBT_APMRESUMESUSPEND
                    || unsafe { brightness::display_came_on(wp, lp) }
                {
                    self.after_wake();
                }
                if let Some(level) = unsafe { brightness::power_setting_level(wp, lp) } {
                    self.brightness = level;
                    let in_controls = self.expanded && self.mode == Mode::Controls;
                    if in_controls {
                        self.dirty = true;
                    } else if self.brightness_ok && self.cfg.brightness_osd {
                        self.show_peek(PeekKind::Brightness);
                    }
                }
                return Some(LRESULT(1));
            }
            msg::BRIGHTNESS_LEVEL => {
                self.brightness = wp.0 as u32;
                self.brightness_ok = lp.0 != 0;
                self.dirty = true;
            }
            msg::UPDATE => self.on_update(wp.0, lp.0 as u32),
            WM_CLIPBOARDUPDATE => {
                let _ = self.clip_tx.send(ClipCmd::Record);
            }
            msg::RELOAD => {
                self.reload_config();
                if let Some(s) = &mut self.settings {
                    let cfg = &self.cfg;
                    s.sync_edits(&|k: &str| setting_value(cfg, k));
                    s.invalidate();
                }
            }
            msg::ACCENT => self.apply_change(Change::Set("accent", format!("#{:06X}", wp.0 & 0xFF_FFFF))),
            msg::CLIP_FRONT => {
                if let Some(c) = self.clips.as_ref().filter(|c| c.open) {
                    crate::launcher::force_foreground(c.hwnd);
                } else if self.widgets.open {
                    crate::launcher::force_foreground(self.widgets.hwnd);
                }
            }
            msg::GLASS_FELL => {
                if crate::glass::fell_back() {
                    // Placed again, the panels find the GPU glass gone and take DWM's blur.
                    self.restyle();
                }
            }
            msg::CLIP_PASTE => {
                // The item is on the clipboard: back to the app, then paste.
                if wp.0 == 1 && !self.clip_target.is_invalid() {
                    dock::focus_window(self.clip_target);
                    unsafe {
                        SetTimer(Some(self.hwnd), TIMER_PASTE, 60, None);
                    }
                }
            }
            WM_DEVICECHANGE => {
                crate::tablet::devices_changed();
                // Perhaps the Bluetooth adapter, stopping or coming back.
                let _ = self.radio_tx.send(RadioCmd::Rescan);
                if let Some(c) = unsafe { devices::parse(wp, lp) } {
                    self.on_device(c);
                }
                if let Some(v) = unsafe { crate::autoplay::parse(wp, lp) } {
                    self.on_volumes(v);
                }
                return Some(LRESULT(1));
            }
            m if m == crate::autoplay::ready_msg() => self.on_autoplay(),
            m if m == crate::snapflyout::show_msg() => {
                if let Some((w, button)) = crate::snapflyout::take() {
                    self.show_snap_flyout(w, button);
                }
            }
            m if m == crate::snapdrag::strip_msg() => self.sync_snap_strip(),
            msg::ANNOTATE => self.on_annotate(wp.0 != 0),
            msg::NETWORK => {
                self.link = crate::netstate::Link::unpack(wp.0);
                self.dock.dirty = true;
                self.dirty = true;
            }
            msg::RADIOS => {
                let was = self.radios.wifi;
                let bt_was = self.radios.bluetooth;
                let stopped_was = self.radios.bt_stopped;
                self.radios = Radios::unpack(wp.0);
                if self.radios.bt_stopped != stopped_was {
                    self.on_bt_stopped(self.radios.bt_stopped);
                }
                // Bluetooth came on with its list open: the devices can connect now.
                if self.bt_open && self.radios.bluetooth == Some(true) && bt_was != Some(true) {
                    bt::send(bt::Cmd::List);
                }
                // Wi-Fi just came on with the list open: see what's there.
                if self.wifi_open && self.radios.wifi == Some(true) && was != Some(true) {
                    let _ = self.wifi_tx.send(wifi::Cmd::Scan);
                }
                self.dirty = true;
                self.dock.dirty = true;
            }
            msg::SPECTRUM => {
                if self.visualizer.running() {
                    for (b, v) in self.bars.iter_mut().zip(audio::unpack(wp.0)) {
                        // A beat shows the moment it's heard: bars jump up and
                        // only ease back down (springing up lagged ~70 ms).
                        if v > b.value {
                            b.snap(v);
                            self.bars_fresh = true;
                        } else {
                            b.set(v);
                        }
                    }
                }
            }
            msg::AUDIO_DEVICE => {
                if let Some(v) = &mut self.volume {
                    v.rebind();
                    if let Some(state) = v.get() {
                        self.vol = state;
                    }
                }
                self.visualizer.restart();
            }
            _ => return None,
        }
        Some(LRESULT(0))
    }

    /// Windows says the power changed: the charger went in or out, or the
    /// battery's level moved. The battery icons follow it straight away, and
    /// plugging in or out shows in the notch (`charge_osd`).
    fn on_power(&mut self) {
        let now = battery();
        let before = std::mem::replace(&mut self.power, now);
        self.dirty = true;
        self.dock.dirty = true;
        if let (Some((_, was)), Some((_, plugged))) = (before, now) {
            if was != plugged && self.cfg.charge_osd && !self.quiet() {
                self.show_peek(PeekKind::Power);
            }
            // Battery saver comes on when the charger goes out, and off when it goes in.
            if was != plugged && self.cfg.battery_saver {
                self.reload_config();
            }
        }
    }

    /// The PC woke, unlocked or its screen came on (a laptop lid opening):
    /// Windows may have dropped the keyboard hook, left a stale "fullscreen app"
    /// behind from the lock screen, or moved the screens around, any of which
    /// leaves the notch gone. Look again now and once more when things settle.
    fn after_wake(&mut self) {
        unsafe {
            SetTimer(Some(self.hwnd), TIMER_WAKE, 1500, None);
            SetTimer(Some(self.hwnd), TIMER_WAKE2, 6000, None);
        }
    }

    /// Shell mode: the wallpaper and the desktop's icons are where they
    /// should be, whatever happened to them (see `shellmode::keep_desktop`).
    fn keep_desktop(&self) {
        shellmode::keep_desktop();
        if let Some(d) = &self.deskicons {
            d.keep_shown();
        }
    }

    fn refresh_after_wake(&mut self) {
        keyhook::reinstall();
        self.keep_desktop();
        crate::superdrag::cancel();
        self.update_display();
        let fullscreen = shell::fullscreen_now();
        if fullscreen != self.fullscreen {
            self.set_fullscreen(fullscreen);
        }
        self.apply_dock();
        self.retarget();
        if self.shown {
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
        }
        self.layer.release();
        self.dirty = true;
        self.dock.dirty = true;
        for d in &mut self.screens {
            d.dirty = true;
        }
    }

    /// Shows a status line in the notch, or a message box if the notch is off.
    fn notify(&mut self, text: String, color: Color, important: bool) {
        if self.shown {
            self.message = text;
            self.message_color = color;
            self.show_peek(PeekKind::Message);
        } else if important {
            std::thread::spawn(move || unsafe {
                MessageBoxW(None, &windows::core::HSTRING::from(text), w!("Cascade"), MB_OK | MB_ICONINFORMATION);
            });
        }
    }

    /// The Bluetooth adapter stopped working, or came back (see `radios`).
    fn on_bt_stopped(&mut self, stopped: bool) {
        bt::set_stopped(stopped);
        crate::winset::net::reread();
        let (text, color) = if stopped {
            ("The Bluetooth adapter has stopped working", Color(1.0, 0.72, 0.28, 1.0))
        } else {
            ("The Bluetooth adapter is working again", theme::accent())
        };
        if self.quiet() {
            self.hold_line(text.into());
        } else {
            self.notify(text.into(), color, false);
        }
    }

    /// A USB device or serial port came or went (see `devices`).
    fn on_device(&mut self, change: devices::Change) {
        if self.quiet() {
            if let devices::Change::Arrived(path) = &change {
                if let Some(d) = devices::describe(path, self.cfg.usb_popups == "all") {
                    self.hold_line(format!("{} plugged in", d.name));
                }
            }
            return;
        }
        let all = match self.cfg.usb_popups.as_str() {
            "off" => return,
            mode => mode == "all",
        };
        match change {
            devices::Change::Arrived(path) => {
                if let Some(device) = devices::describe(&path, all) {
                    self.device =
                        Some(DeviceNote { device, port: None, removed: false, at: Instant::now(), hot: false });
                    self.show_peek(PeekKind::Device);
                }
            }
            devices::Change::Removed(path) if self.cfg.usb_unplug => {
                if let Some(device) = devices::describe(&path, all) {
                    self.device =
                        Some(DeviceNote { device, port: None, removed: true, at: Instant::now(), hot: false });
                    self.show_peek(PeekKind::Device);
                    unsafe {
                        SetTimer(Some(self.hwnd), TIMER_PEEK, 2500, None);
                    }
                }
            }
            devices::Change::Removed(_) => {}
            // The serial port the device just plugged in got (it comes a moment later).
            devices::Change::Port(port) => {
                let fresh = |d: &DeviceNote| {
                    d.device.serial && !d.removed && d.port.is_none() && d.at.elapsed() < Duration::from_secs(10)
                };
                if let Some(d) = self.device.as_mut().filter(|d| fresh(d)) {
                    d.port = Some(port);
                    if self.peek == Some(PeekKind::Device) {
                        self.dirty = true;
                    } else {
                        self.show_peek(PeekKind::Device);
                    }
                }
            }
        }
    }

    /// Hands the calendar reader its link when it changed (empty stops it).
    fn apply_calendar(&mut self) {
        if self.cfg.calendar_url.trim() != self.cal_url {
            self.cal_url = self.cfg.calendar_url.trim().to_string();
            let _ = self.cal_tx.send(self.cal_url.clone());
            if self.cal_url.is_empty() {
                self.events.clear();
                self.scenes_calendar();
                self.retarget();
                self.arm_calendar();
            }
        }
    }

    fn on_events(&mut self, events: Vec<ics::Event>) {
        if self.cal_url.is_empty() {
            return; // read before the link was taken away
        }
        self.events = events;
        self.scenes_calendar();
        self.widgets.dirty = true;
        self.retarget();
        self.arm_calendar();
    }

    /// The event counted down to on the closed notch: the next one starting
    /// within `calendar_soon` minutes, and how far through that wait it is.
    fn countdown(&self) -> Option<(&ics::Event, f32)> {
        let soon = self.cfg.calendar_soon as i64 * 60;
        if soon == 0 || self.cal_url.is_empty() {
            return None;
        }
        let now = calendar::now();
        let e = self.events.iter().find(|e| !e.all_day && e.start > now && e.start - now <= soon)?;
        Some((e, 1.0 - (e.start - now) as f32 / soon as f32))
    }

    /// Says in the notch when an event is coming up, and when it starts.
    fn announce_events(&mut self) {
        let now = calendar::now();
        let soon = self.cfg.calendar_soon as i64 * 60;
        let mut say = None;
        for e in self.events.iter().filter(|e| !e.all_day) {
            let key = |k: u8| (e.start, k);
            if e.start <= now && now - e.start < 120 && !self.cal_said.contains(&key(1)) {
                say = Some((key(1), format!("{} \u{2014} now", e.title)));
                break;
            }
            if soon > 0 && e.start > now && e.start - now <= soon && !self.cal_said.contains(&key(0)) {
                let mins = ((e.start - now) as f32 / 60.0).round().max(1.0);
                say = Some((key(0), format!("{} in {mins:.0} min", e.title)));
                break;
            }
        }
        if let Some((key, text)) = say {
            self.cal_said.push(key);
            if key.1 == 1 {
                self.on_meeting_start();
            }
            // Only today's are worth remembering.
            self.cal_said.retain(|(t, _)| now - t < DAY);
            if self.quiet() {
                    self.hold_line(text);
            } else {
                self.notify(text, theme::accent(), false);
            }
        }
    }

    /// Wakes up at the calendar's next moment: every 30 s while counting
    /// down (to move the line), else when the next countdown or event starts.
    fn arm_calendar(&mut self) {
        let now = calendar::now();
        let soon = self.cfg.calendar_soon as i64 * 60;
        let next = self
            .events
            .iter()
            .filter(|e| !e.all_day)
            .flat_map(|e| [e.start - soon, e.start])
            .filter(|&t| t > now)
            .min();
        unsafe {
            match next {
                _ if self.countdown().is_some() => {
                    SetTimer(Some(self.hwnd), TIMER_CAL, 30_000, None);
                }
                Some(t) => {
                    let ms = ((t - now).clamp(1, 3600) * 1000) as u32;
                    SetTimer(Some(self.hwnd), TIMER_CAL, ms, None);
                }
                None => {
                    let _ = KillTimer(Some(self.hwnd), TIMER_CAL);
                }
            }
        }
    }

    fn device_hot(&self) -> bool {
        self.device.as_ref().is_some_and(|d| d.hot)
    }

    fn device_removed(&self) -> bool {
        self.device.as_ref().is_some_and(|d| d.removed)
    }

    /// Game clips' helper said something: the notch says it (see `capture`).
    fn on_capture(&mut self, e: crate::capture::Event, game: String) {
        use crate::capture::Event;
        self.capture.on_event(&e);
        self.capture.sync_held();
        if matches!(e, Event::Stopped(_) | Event::Recorded { .. }) {
            self.update_when_free();
        }
        // The resting notch shows the recording, so it follows what the helper does.
        match &e {
            Event::Recording => self.rec_since = Some(Instant::now()),
            Event::Recorded { .. } | Event::Stopped(_) | Event::Problem(_) => self.rec_since = None,
            _ => {}
        }
        if matches!(e, Event::Started { .. } | Event::Recording | Event::Recorded { .. } | Event::Stopped(_) | Event::Problem(_)) {
            self.sync_rec_timer();
            self.retarget();
        }
        // The sound cue, whatever the pop-ups are set to (a problem none asked
        // for waits for Quiet hours to end, as its pop-up would).
        if let Some(cue) = crate::capture::cue::of(&e).filter(|&c| c != crate::capture::cue::Cue::Problem || !self.quiet()) {
            self.cue(cue);
        }
        let popups = self.cfg.clips.popups.clone();
        if popups == "none" {
            return;
        }
        // Two games open: which one a clip is of, and which is on hold.
        let held = self.capture.held_game().map(str::to_string);
        // A game was put on hold by itself: the pop-up can go back to it.
        let offer_back = held.is_some() && !self.capture.stays();
        let of = |what: &str| match &held {
            Some(_) => format!("{what} of {game}"),
            None => what.to_string(),
        };
        let note = match e {
            Event::Started { .. } if popups == "all" && self.cfg.clips.background() => {
                let ready = crate::capture::settings::show_secs(self.cfg.clips.seconds);
                let what = if self.cfg.clips.target == "everything" { "your screen".to_string() } else { game.clone() };
                let text = match &held {
                    Some(h) => format!("Recording {what} \u{2014} {h} on hold"),
                    None => format!("Recording {what} \u{2014} {ready} ready to save"),
                };
                // Not something just asked for: it waits for Quiet hours to end.
                if self.quiet() {
                    self.hold_line(format!("Recording {game}"));
                    return;
                }
                two_games_note(text, offer_back)
            }
            Event::Started { .. } if popups == "all" && !self.cfg.clips.background() => {
                let text = format!("{game} \u{2014} {} records", self.cfg.clips.record_key);
                if self.quiet() {
                    self.hold_line(format!("Ready to record {game}"));
                    return;
                }
                CapNote { kind: CapKind::Recording, text, path: None, hot: false, ms: 2500 }
            }
            Event::Saved { secs, path } => {
                CapNote { kind: CapKind::Saved, text: format!("{} saved \u{2014} {}", of("Clip"), hms(secs)), path: Some(path), hot: false, ms: 4000 }
            }
            // The game on hold came back to the front (two games open).
            Event::Back { held } if popups == "all" => {
                let text = match held {
                    Some(h) => format!("Recording {game} again \u{2014} {h} on hold"),
                    None => format!("Recording {game} again"),
                };
                if self.quiet() {
                    self.hold_line(format!("Recording {game}"));
                    return;
                }
                two_games_note(text, offer_back)
            }
            // Staying on one game, and another came to the front.
            Event::Other if popups == "all" => {
                if self.quiet() {
                    return;
                }
                let Some(on) = self.capture.recording_game().map(str::to_string) else { return };
                let text = format!("Still recording {on} \u{2014} {game} is open");
                CapNote { kind: CapKind::Switch, text, path: None, hot: false, ms: 6000 }
            }
            Event::Recording => {
                let text = format!("Recording \u{2014} {} again to stop", self.cfg.clips.record_key);
                CapNote { kind: CapKind::RecordStart, text, path: None, hot: false, ms: 3000 }
            }
            Event::Recorded { secs, path } => CapNote {
                kind: CapKind::Saved,
                text: format!("{} saved \u{2014} {}", of("Recording"), hms(secs)),
                path: Some(path),
                hot: false,
                ms: 4500,
            },
            // Asked for with a key, so said whatever the pop-ups are set to (but none).
            Event::Shot { path, copied } => {
                let text = if copied { "Screenshot saved and copied" } else { "Screenshot saved" };
                CapNote { kind: CapKind::Shot, text: text.into(), path: Some(path), hot: false, ms: 3000 }
            }
            Event::Marked if popups == "all" || popups == "clips" => {
                CapNote { kind: CapKind::Marked, text: "Bookmark added".into(), path: None, hot: false, ms: 1800 }
            }
            Event::Problem(text) | Event::Notice(text) => {
                CapNote { kind: CapKind::Problem, text, path: None, hot: false, ms: 8000 }
            }
            _ => return,
        };
        self.cap_note = Some(note);
        self.pkg_from = None;
        self.cap_peek = true;
        self.retarget();
        if self.fullscreen {
            unsafe {
                let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
            self.notch_backdrop.restack(self.hwnd);
        }
        self.show_peek(PeekKind::Capture);
    }

    /// Plays a game clips sound cue, if they're on.
    fn cue(&self, cue: crate::capture::cue::Cue) {
        if self.cfg.clips.cues {
            crate::capture::cue::play(cue, self.cfg.clips.cue_volume);
        }
    }

    /// The "record this window" key: the window in front is recorded from now
    /// on and, if it wasn't found as a game, added to the games list.
    fn record_this_window(&mut self) {
        use crate::capture::This;
        let fg = unsafe { GetForegroundWindow() };
        let (kind, text) = match self.capture.record_this(fg) {
            This::Started { name, add } => {
                let text = match add {
                    Some(exe) => {
                        let mut list = self.cfg.clips.games.trim().trim_end_matches(',').to_string();
                        if !list.is_empty() {
                            list += ", ";
                        }
                        list += &exe;
                        Config::set("clips_games", &list);
                        self.reload_config();
                        format!("Recording {name} \u{2014} added to your games")
                    }
                    None => format!("Recording {name}"),
                };
                (CapKind::Recording, text)
            }
            This::Already(name) => (CapKind::Recording, format!("Already recording {name}")),
            This::Nothing => (CapKind::Problem, "Bring a game's window to the front, then press it again".to_string()),
        };
        match kind {
            CapKind::Problem => self.cue(crate::capture::cue::Cue::Problem),
            _ if text.starts_with("Already") => {}
            _ => self.cue(crate::capture::cue::Cue::RecordStart),
        }
        self.cap_note = Some(CapNote { kind, text, path: None, hot: false, ms: 3000 });
        self.pkg_from = None;
        self.cap_peek = true;
        self.retarget();
        if self.fullscreen {
            unsafe {
                let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
            self.notch_backdrop.restack(self.hwnd);
        }
        self.show_peek(PeekKind::Capture);
    }

    /// The Import clips window says how it went: shown as game capture's
    /// pop-ups are (it was asked for, so Quiet hours don't hold it).
    fn on_import_note(
        &mut self,
        kind: crate::clipimport::Note,
        text: String,
        path: Option<std::path::PathBuf>,
        ms: u32,
    ) {
        use crate::clipimport::Note;
        if self.cfg.clips.popups == "none" && kind != Note::Problem {
            return;
        }
        let kind = match kind {
            Note::Done => CapKind::Saved,
            Note::Problem => CapKind::Problem,
        };
        // A problem's chip opens the Import window again, not Settings.
        let path = path.or_else(|| (kind == CapKind::Problem).then(|| std::path::PathBuf::from("--clips-import")));
        self.cap_note = Some(CapNote { kind, text, path, hot: false, ms });
        self.pkg_from = None;
        self.cap_peek = true;
        self.retarget();
        if self.fullscreen {
            unsafe {
                let _ =
                    SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
            self.notch_backdrop.restack(self.hwnd);
        }
        self.show_peek(PeekKind::Capture);
    }

    /// Packages changed (see `packages::changed`): read them again, start or
    /// stop host packages. `let_go`: one's being updated or removed, so stop
    /// what runs from packages until the next change says it's done.
    fn on_packages(&mut self, let_go: bool) {
        crate::packages::reload();
        crate::tools::refresh();
        if let_go {
            self.hosts.let_go();
            self.sweep_package_jobs();
            self.drop_stopped_notes();
            if crate::packages::role_package("clips").is_some() {
                self.capture.stop();
            }
            return;
        }
        // A role package's switch is a setting (Clips: `clips`).
        self.reload_config();
        // Cards of packages turned off or removed go with them.
        let live: Vec<String> = crate::packages::widgets().into_iter().map(|(p, w)| format!("{p}.{}", w.id)).collect();
        self.pkg_cards.retain(|(p, w), _| live.contains(&format!("{p}.{w}")));
        // (Start's package cards come from the packages that are on now.)
        self.launcher.configure(&self.cfg);
        self.launcher.set_cards(&self.pkg_cards);
        self.hosts.set_panel(self.widgets.open, widgets::Widgets::package_cards_in(&self.cfg.widgets_panel));
        self.hosts.sync();
        self.sweep_package_jobs();
        self.drop_stopped_notes();
    }

    /// Linked packages (Developer mode) to start again from their newest
    /// build: package `n - 1` of `packages::all()`, or all of them for 0.
    fn on_dev_reload(&mut self, n: usize) {
        crate::packages::reload();
        let list = crate::packages::all();
        let ids: Vec<(String, String)> = list
            .iter()
            .enumerate()
            .filter(|(i, p)| p.dev.is_some() && p.m.host.is_some() && (n == 0 || *i + 1 == n))
            .map(|(_, p)| (p.m.id.clone(), p.m.name.clone()))
            .collect();
        for (id, name) in ids {
            let before = self.tasks.list().len();
            self.tasks.package_done(&id, None);
            self.tasks_changed(before);
            let old = notifications::drop_notes(|p| p == id);
            self.notes_gone(&old);
            let text = if self.hosts.restart(&id) {
                format!("{name} reloaded")
            } else {
                format!("{name} didn't start: see cascade.log")
            };
            crate::config::log(&format!("packages: {text}"));
            self.notify(text, theme::accent(), true);
        }
    }

    /// A host package said something: a pop-up in the notch, in Clips'
    /// frame, held during Quiet hours unless it's a result or a problem.
    fn on_package_said(&mut self, id: String, said: crate::packages::host::Said) {
        use crate::packages::host::Said;
        let (kind, text, file) = match said {
            Said::Ended(n) => {
                self.hosts.ended(&id, n);
                self.sweep_package_jobs();
                self.drop_stopped_notes();
                return;
            }
            Said::Job(n, news) => {
                if self.hosts.is_run(&id, n) {
                    self.on_package_job(&id, news);
                }
                return;
            }
            Said::Notify(note) => {
                // (Not from one that's just been stopped.)
                if self.hosts.running(&id) {
                    self.on_note(&id, *note);
                }
                return;
            }
            Said::Unnotify(key) => {
                if let Some(n) = notifications::remove_note(&id, &key) {
                    self.notes_gone(&[n]);
                }
                return;
            }
            Said::Card { widget, card } => {
                self.hosts.card(&id, &widget, &card);
                self.pkg_cards.insert((id, widget), *card);
                self.widgets.dirty();
                self.launcher.set_cards(&self.pkg_cards);
                return;
            }
            Said::Ask(ask) => {
                use crate::packages::host::Then;
                use crate::packages::share::MediaKey;
                match self.hosts.ask(&id, ask, &self.pkg_cards) {
                    Then::Nothing => {}
                    Then::Tell(pkg, line) => self.hosts.tell(&pkg, &line),
                    Then::Builtin(name, action) => self.builtin_press(&name, &action),
                    Then::Control(c) => {
                        use crate::capture::settings::Action;
                        use crate::packages::share::Control;
                        match c {
                            Control::Clip => self.capture.on_hotkey(Action::Clip),
                            Control::Shot => self.capture.on_hotkey(Action::Shot),
                            Control::Record => self.capture.on_hotkey(Action::Record),
                            Control::Mark => self.capture.on_hotkey(Action::Mark),
                            Control::Mic | Control::MicState => {
                                if let Some(muted) = crate::audio::mic_mute(c == Control::Mic) {
                                    self.hosts.mic(muted);
                                    if c == Control::Mic {
                                        self.notify(if muted { "Microphone muted" } else { "Microphone on" }.into(), theme::accent(), false);
                                    }
                                }
                            }
                        }
                    }
                    Then::Media(key) => {
                        let _ = self.media_tx.send(match key {
                            MediaKey::PlayPause => MediaCmd::PlayPause,
                            MediaKey::Next => MediaCmd::Next,
                            MediaKey::Previous => MediaCmd::Previous,
                            MediaKey::Source => MediaCmd::NextSource,
                        });
                    }
                }
                // A package's screen came on or went off: stats follow it,
                // and Cascade's own cards it watches are sent now.
                self.arm_stats();
                self.dash_tick = 0;
                self.share_builtins();
                return;
            }
            Said::Popup { kind, text, file } => (kind, text, file),
        };
        let kind = match kind.as_str() {
            "done" => CapKind::Saved,
            "problem" => CapKind::Problem,
            "recording" => CapKind::Recording,
            _ => CapKind::Marked,
        };
        if matches!(kind, CapKind::Recording | CapKind::Marked) && self.quiet() {
            self.hold_line(text);
            return;
        }
        let ms = if kind == CapKind::Problem { 6000 } else { 4000 };
        self.cap_note = Some(CapNote { kind, text, path: file, hot: false, ms });
        self.pkg_from = Some(id);
        self.cap_peek = true;
        self.retarget();
        if self.fullscreen {
            unsafe {
                let _ =
                    SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
            self.notch_backdrop.restack(self.hwnd);
        }
        self.show_peek(PeekKind::Capture);
    }

    /// A clip pop-up was clicked: play the clip, or open what fixes the problem.
    fn open_capture_note(&mut self, n: &CapNote) {
        if n.kind == CapKind::Update {
            self.update_anyway();
            return;
        }
        // (The helper's answer brings the next pop-up.)
        match n.kind {
            CapKind::SwitchBack => return self.capture.switch_back(),
            CapKind::Switch => return self.capture.switch(),
            _ => {}
        }
        // A package's pop-up: its file, else the package (Settings' Features page for a problem).
        if let Some(id) = self.pkg_from.take() {
            match (&n.path, n.kind) {
                (Some(path), _) => crate::shell::open(&path.to_string_lossy()),
                (None, CapKind::Problem) => crate::packages::open_page(&id),
                _ => crate::packages::open_entry(&id, 0),
            }
            return;
        }
        match (n.kind, &n.path) {
            (CapKind::Problem, Some(p)) if p.as_os_str() == "--clips-import" => crate::clipimport::open_window(),
            (CapKind::Saved | CapKind::Shot, Some(path)) => crate::appwin::launch(&["--clips", &path.to_string_lossy()]),
            (CapKind::RecordStart | CapKind::Marked, _) => crate::appwin::launch(&["--clips"]),
            // A problem: game clips' settings, in Clips.
            _ => crate::settings::open_in_clips(None),
        }
    }

    /// Cascade started late with Windows (see `shell::hint_late_autostart`).
    fn on_late_autostart(&mut self) {
        let text = "Cascade can start sooner \u{2014} right-click the taskbar";
        self.notify(text.into(), theme::accent(), false);
    }

    /// Restarts into the downloaded build (`update::spawn_finish`).
    fn finish_update(&mut self, build: u32) {
        self.updating = true;
        self.update_waiting = None;
        update::set_waiting(0);
        update::spawn_finish(build);
    }

    /// A downloaded build waits for `game`'s recording to end: a clips-style
    /// pop-up says so with an Update anyway chip, shown over a fullscreen game
    /// too (it was asked for, so Quiet hours and clips' pop-up setting don't
    /// hold it). The right-click menu and Settings offer the same.
    fn show_update_waiting(&mut self, game: &str) {
        let text = format!("Update ready \u{2014} waits for {game} to stop recording");
        self.cap_note = Some(CapNote { kind: CapKind::Update, text, path: None, hot: false, ms: 12000 });
        self.pkg_from = None;
        self.cap_peek = true;
        self.retarget();
        if self.fullscreen {
            unsafe {
                let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
            self.notch_backdrop.restack(self.hwnd);
        }
        self.show_peek(PeekKind::Capture);
    }

    /// Update anyway: restarts into the build waiting for a recording to end
    /// now, as asked (the recording stops; what's saved stays).
    fn update_anyway(&mut self) {
        if self.updating {
            return;
        }
        let Some(build) = self.update_waiting.take() else { return };
        config::log(&format!("update: restarting into build {build} now, as asked (the recording stops)"));
        self.notify(format!("Restarting into build {build}\u{2026}"), GREEN, false);
        self.finish_update(build);
    }

    /// A build waiting for a recording to end (see `update_waiting`) is
    /// installed once nothing would be cut short: the game closed (its helper
    /// stays a few seconds for a clip of the ending), a recording was stopped,
    /// clips were turned off, or (whole screen) a game left the front.
    fn update_when_free(&mut self) {
        let Some(build) = self.update_waiting else { return };
        if self.updating || self.capture.busy().is_some() {
            return;
        }
        config::log(&format!("update: the recording is over, restarting into build {build}"));
        self.notify(format!("Recording over \u{2014} restarting into build {build}\u{2026}"), GREEN, false);
        self.finish_update(build);
    }

    fn on_update(&mut self, outcome: usize, build: u32) {
        match outcome {
            update::PICKED => {
                self.update_available = None;
                self.update_waiting = None;
                update::set_waiting(0);
                self.reload_config();
                if build == 1 {
                    self.on_menu(MenuCmd::Update);
                } else {
                    let from = update::channel_label(&self.cfg.update_branch);
                    self.notify(
                        format!("Updates now come from {from} \u{2014} Update now installs it"),
                        theme::accent(),
                        true,
                    );
                }
            }
            update::CHECKED => {
                update::set_status(format!("You're up to date: build {build} is the newest."));
            }
            update::AVAILABLE => {
                update::set_available(build);
                update::set_status(format!("Build {build} is ready to install."));
                if self.update_available != Some(build) {
                    self.update_available = Some(build);
                    self.notify(
                        format!("Update available (build {build}) \u{2014} right-click to install"),
                        theme::accent(),
                        false,
                    );
                }
            }
            update::UP_TO_DATE => {
                self.updating = false;
                update::set_status(format!("You're up to date: build {build} is the newest."));
                self.notify(format!("Cascade is up to date (build {build})"), GREEN, true);
            }
            update::INSTALLING => self.notify(format!("Downloading build {build}\u{2026}"), theme::accent(), false),
            // Downloaded: restart into it now, unless that would cut short a
            // game being recorded. Then it waits for the recording to end.
            update::READY => match self.capture.busy() {
                Some(game) => {
                    self.updating = false;
                    self.update_waiting = Some(build);
                    update::set_waiting(build);
                    config::log(&format!("update: build {build} waits for the recording of {game} to end"));
                    update::set_status(format!(
                        "Build {build} is downloaded. Cascade restarts into it once {game} stops recording."
                    ));
                    self.show_update_waiting(&game);
                }
                None => self.finish_update(build),
            },
            update::INSTALLED => {
                update::set_waiting(0);
                self.notify("Restarting into the new version\u{2026}".into(), GREEN, false);
                // Quit outside this borrow so shutdown can run normally.
                unsafe {
                    let _ = PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
            update::NO_ACCESS => {
                self.updating = false;
                update::set_status("Couldn't reach GitHub (a private repo needs a GitHub token).");
                self.notify(
                    "Can't reach the GitHub repo. If it is private, add a github_token in the config file.".into(),
                    Color(1.0, 0.45, 0.4, 1.0),
                    true,
                );
            }
            _ => {
                self.updating = false;
                let why = match build as isize {
                    update::FAIL_DOWNLOAD => "couldn't download it",
                    update::FAIL_REPLACE => "couldn't replace cascade.exe",
                    _ => "couldn't read the release",
                };
                update::set_status(format!("Couldn't update: {why}."));
                self.notify(
                    format!("Update failed: {why} (cascade.log says more) \u{2014} try again later"),
                    Color(1.0, 0.45, 0.4, 1.0),
                    true,
                );
            }
        }
        // Settings shows what the check found.
        if let Some(st) = &self.settings {
            st.invalidate();
        }
    }

    fn on_media(&mut self, info: Option<MediaInfo>) {
        if let Some(m) = &info {
            // The bars follow the app that's playing, not everything.
            self.visualizer.set_source(&m.source);
        }
        self.hosts.media(info.as_ref());
        crate::scenes::watch::playing(info.as_ref().is_some_and(|m| m.playing));
        self.media = info;
        // A new song, its art, or play / pause on the music widget.
        self.dock.dirty = true;
        self.widgets.dirty = true;
        self.retarget();
    }

    fn on_mouse_move(&mut self, x: i32, y: i32) {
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
            let _ = KillTimer(Some(self.hwnd), TIMER_COLLAPSE);
            if self.peek == Some(PeekKind::Ring) && !self.expanded {
                // The ring pop-up stays as it is; its chips light up.
                let hot = self.ring_chip_at(x);
                if hot != self.ring_hot {
                    self.ring_hot = hot;
                    self.dirty = true;
                }
                return;
            }
            if self.peek == Some(PeekKind::Capture) && !self.expanded {
                // A clip pop-up stays while pointed at, to be clicked.
                let _ = KillTimer(Some(self.hwnd), TIMER_PEEK);
                if let Some(n) = &mut self.cap_note {
                    if !n.hot {
                        n.hot = true;
                        self.dirty = true;
                    }
                }
                return;
            }
            if self.peek == Some(PeekKind::Device) && !self.expanded {
                // A device pop-up stays while pointed at, to be clicked.
                let _ = KillTimer(Some(self.hwnd), TIMER_PEEK);
                if !self.device_hot() {
                    if let Some(d) = &mut self.device {
                        d.hot = true;
                        self.dirty = true;
                    }
                }
                return;
            }
            if !self.expanded && !self.expand_pending {
                self.expand_pending = true;
                SetTimer(Some(self.hwnd), TIMER_EXPAND, self.cfg.expand_delay_ms.max(1), None);
            }
        }
        if let Some(bar) = self.dragging {
            self.drag_to(bar, x);
            return;
        }
        let hit = self.hit(x, y);
        if hit != self.hovered {
            self.hovered = hit;
            self.dirty = true;
        }
    }

    fn on_mouse_leave(&mut self) {
        self.tracking = false;
        if self.dragging.is_some() {
            return;
        }
        if self.peek == Some(PeekKind::Ring) && !self.expanded {
            self.ring_hot = None;
            self.dirty = true;
            return;
        }
        if self.peek == Some(PeekKind::Capture) && !self.expanded {
            if let Some(n) = &mut self.cap_note {
                n.hot = false;
            }
            unsafe {
                SetTimer(Some(self.hwnd), TIMER_PEEK, 2500, None);
            }
            self.dirty = true;
            return;
        }
        if self.peek == Some(PeekKind::Device) && !self.expanded {
            if let Some(d) = &mut self.device {
                d.hot = false;
            }
            unsafe {
                SetTimer(Some(self.hwnd), TIMER_PEEK, 2500, None);
            }
            self.dirty = true;
            return;
        }
        self.expand_pending = false;
        self.hovered = None;
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_EXPAND);
            // A page being typed into stays until it's done or clicked away from.
            if self.expanded && self.field.is_none() {
                SetTimer(Some(self.hwnd), TIMER_COLLAPSE, self.cfg.collapse_delay_ms.max(1), None);
            }
        }
        self.dirty = true;
    }

    fn on_press(&mut self, x: i32, y: i32) {
        if !self.expanded {
            return;
        }
        if let Some(bar @ (Hot::VolumeBar | Hot::BrightnessBar | Hot::AppBar(_))) = self.hit(x, y) {
            if bar == Hot::BrightnessBar && !self.brightness_ok {
                return;
            }
            self.dragging = Some(bar);
            unsafe {
                SetCapture(self.hwnd);
            }
            self.drag_to(bar, x);
        }
    }

    /// Slider value for a client-area x position.
    fn slider_value(&self, x: i32) -> f32 {
        let (x0, x1) = (50.0, self.content_w - 60.0);
        ((x as f32 / self.k - self.origin - x0) / (x1 - x0)).clamp(0.0, 1.0)
    }

    /// The same for an app's slider in the mixer.
    fn app_slider_value(&self, x: i32) -> f32 {
        let (x0, x1) = (MIX_SLIDER_X, self.content_w - 60.0);
        ((x as f32 / self.k - self.origin - x0) / (x1 - x0)).clamp(0.0, 1.0)
    }

    /// Reads the mixer (the apps playing and the outputs) for Controls.
    fn read_mixer(&mut self) {
        self.outputs_open = false;
        self.mix_scroll = 0;
        self.mix_wheel = 0;
        self.mixer = if self.cfg.controls_mixer { Mixer::read() } else { Mixer::default() };
        if !self.mixer.apps.is_empty() {
            unsafe {
                SetTimer(Some(self.hwnd), TIMER_METER, METER_MS, None);
            }
        }
        // And the Bluetooth tile names what's connected.
        if self.radios.bluetooth == Some(true) {
            bt::send(bt::Cmd::List);
        }
    }

    /// Follows the apps' levels, until Controls is no longer showing.
    fn listen_mixer(&mut self) {
        if !(self.shown && self.expanded && self.mode == Mode::Controls) || self.mixer.apps.is_empty() {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_METER);
            }
            return;
        }
        // Not drawn while the Wi-Fi or Bluetooth list covers it.
        if !(self.wifi_open || self.bt_open) && self.mixer.listen(METER_MS as f32 / 1000.0) {
            self.dirty = true;
        }
    }

    /// The mixer's rows: the output (and the list of them when open), then
    /// up to `MIX_APPS` apps.
    /// Whether a quick toggle is on (`ducker` is Cascade's, the rest Windows').
    /// The picture for how the PC is connected.
    fn net_icon(&self) -> crate::netstate::Icon {
        crate::netstate::pick(self.link, self.radios.wifi, self.wifi.scanning, self.quick_on("win_airplane"))
    }

    fn quick_on(&self, key: &str) -> bool {
        if key == "ducker" {
            self.cfg.ducker
        } else {
            crate::winset::get(key) == "true"
        }
    }

    /// Extra height Controls has while the second row of quick toggles shows.
    fn quick2_h(&self) -> f32 {
        if self.cfg.quick_more {
            QUICK2_H
        } else {
            0.0
        }
    }

    fn mixer_h(&self) -> f32 {
        if self.mixer.outputs.is_empty() {
            return 0.0;
        }
        let list = if self.outputs_open { self.mixer.outputs.len() as f32 * MIX_ITEM_H } else { 0.0 };
        MIX_GAP + MIX_ROW + list + self.mixer.apps.len().min(MIX_APPS) as f32 * MIX_ROW
    }

    fn drag_to(&mut self, bar: Hot, x: i32) {
        let v = self.slider_value(x);
        match bar {
            Hot::VolumeBar => {
                if let Some(vol) = &self.volume {
                    vol.set(v);
                }
                self.vol.0 = v;
                if v > 0.0 {
                    self.vol.1 = false;
                }
            }
            Hot::BrightnessBar => {
                let b = (v * 100.0).round() as u32;
                if b != self.brightness {
                    self.brightness = b;
                    let _ = self.brightness_tx.send(b);
                }
            }
            Hot::AppBar(i) => {
                let v = self.app_slider_value(x);
                self.mixer.set_level(i, v);
            }
            _ => {}
        }
        self.dirty = true;
    }

    fn on_click(&mut self, x: i32, y: i32) {
        if self.dragging.take().is_some() {
            unsafe {
                let _ = ReleaseCapture();
            }
            return;
        }
        if self.peek == Some(PeekKind::Ring) && !self.expanded {
            match self.ring_chip_at(x) {
                Some(0) => self.clock.snooze(),
                Some(_) => self.clock.dismiss(),
                // Elsewhere on it: Clock, to see what's ringing.
                None => crate::appwin::launch(&["--clock"]),
            }
            if self.clock.ring().is_some() && self.ring_chip_at(x).is_none() {
                return;
            }
            self.ring_hot = None;
            self.cap_peek = false;
            self.peek = None;
            self.retarget();
            // Another one still ringing: its pop-up next.
            if self.clock.ring().is_some() && !self.clock.hushed {
                self.show_ring();
            }
            self.clock_tick();
            return;
        }
        if self.peek == Some(PeekKind::Capture) && !self.expanded {
            if let Some(n) = self.cap_note.take() {
                self.open_capture_note(&n);
            }
            self.cap_peek = false;
            self.peek = None;
            self.retarget();
            return;
        }
        if self.peek == Some(PeekKind::Device) && !self.expanded {
            // Opens what the device goes with (Betaflight for a flight controller).
            if let Some(open) =
                self.device.as_ref().and_then(|d| d.device.open.clone()).filter(|_| !self.device_removed())
            {
                shell::open(&open);
            }
            self.device = None;
            self.peek = None;
            self.retarget();
            return;
        }
        if !self.expanded {
            self.expanded = true;
            self.expand_pending = false;
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_EXPAND);
            }
            self.retarget();
            return;
        }
        let Some(hot) = self.hit(x, y) else { return };
        if self.net_click(hot) {
            self.retarget();
            return;
        }
        match hot {
            Hot::Tab(i) => self.set_mode(MODES[i]),
            Hot::Previous => {
                let _ = self.media_tx.send(MediaCmd::Previous);
            }
            Hot::Next => {
                let _ = self.media_tx.send(MediaCmd::Next);
            }
            Hot::PlayPause => {
                // Flip right away; the real state follows from the player.
                if let Some(m) = &mut self.media {
                    m.position = m.position_now();
                    m.stamp = Instant::now();
                    m.playing = !m.playing;
                }
                let _ = self.media_tx.send(MediaCmd::PlayPause);
            }
            // Nothing to turn on: the list says why.
            Hot::Bluetooth if self.radios.bt_stopped => {
                self.net_click(Hot::BtMore);
            }
            Hot::Wifi | Hot::Bluetooth => {
                let (kind, slot) = if hot == Hot::Wifi {
                    (Kind::Wifi, &mut self.radios.wifi)
                } else {
                    (Kind::Bluetooth, &mut self.radios.bluetooth)
                };
                if let Some(on) = slot {
                    *on = !*on;
                    let _ = self.radio_tx.send(RadioCmd::Toggle(kind));
                }
            }
            Hot::Notifications => {
                // Cascade's widgets panel holds the notifications when its
                // taskbar is on; without one there's nowhere to anchor it.
                if self.cfg.dock {
                    self.expanded = false;
                    self.toggle_widgets();
                } else {
                    shell::open("ms-actioncenter:");
                    self.expanded = false;
                }
            }
            Hot::Output => self.outputs_open = !self.outputs_open && self.mixer.outputs.len() > 1,
            Hot::OutputItem(i) => {
                if i != self.mixer.current && self.mixer.set_output(i) {
                    // The apps now play through the new device.
                    self.read_mixer();
                }
                self.outputs_open = false;
            }
            Hot::AppMute(i) => self.mixer.toggle_mute(i),
            Hot::MediaSource => {
                let _ = self.media_tx.send(MediaCmd::NextSource);
            }
            Hot::Battery => {
                self.battery_eta = !self.battery_eta;
                self.dirty = true;
            }
            Hot::Quick(i) => {
                let (_, key) = QUICK[i];
                if key == "ducker" {
                    // Cascade's own auto ducker (its apps are set in Settings > General).
                    self.cfg.ducker = !self.cfg.ducker;
                    Config::set_bool("ducker", self.cfg.ducker);
                    crate::ducker::configure(self.cfg.ducker_params());
                } else {
                    let on = crate::winset::get(key) == "true";
                    crate::winset::set(key, if on { "false" } else { "true" });
                }
                self.dirty = true;
            }
            Hot::Quick2(i) => {
                let (_, key) = crate::winset::quick::ROW[i];
                crate::winset::quick::pick(key, self.hwnd);
            }
            Hot::Task(i) => {
                if let Some(t) = self.tasks.list().get(i).filter(|t| t.opens()).cloned() {
                    if let Some((pkg, job)) = t.package.as_ref().filter(|_| t.open) {
                        self.hosts.tell(pkg, &format!("job-open {job}"));
                    } else if !t.link.is_empty() {
                        crate::shell::open(&t.link);
                    } else {
                        dock::focus_window(HWND(t.window as *mut _));
                    }
                    self.expanded = false;
                    self.hovered = None;
                }
            }
            Hot::TaskStop(i) => {
                if let Some((pkg, job)) = self.tasks.stop(i) {
                    self.hosts.tell(&pkg, &format!("job-stop {job}"));
                }
            }
            Hot::VolumeBar | Hot::BrightnessBar | Hot::AppBar(_) => {}
            // The Wi-Fi and Bluetooth lists' own (taken by `net_click`).
            Hot::WifiMore
            | Hot::WifiBack
            | Hot::WifiNet(_)
            | Hot::WifiInfo(_)
            | Hot::WifiHidden
            | Hot::WifiSettings
            | Hot::WifiHotspot
            | Hot::BtMore
            | Hot::BtBack
            | Hot::BtDev(_)
            | Hot::BtInfo(_)
            | Hot::BtAdd
            | Hot::BtFound(_)
            | Hot::BtSettings
            | Hot::Field(_)
            | Hot::Reveal
            | Hot::Go
            | Hot::Alt => {}
        }
        self.retarget();
    }

    /// Where the mixer's app rows start.
    fn mix_apps_top(&self) -> f32 {
        let list = if self.outputs_open { self.mixer.outputs.len() as f32 * MIX_ITEM_H } else { 0.0 };
        MIX_TOP + self.quick2_h() + MIX_GAP + MIX_ROW + list
    }

    /// The wheel over a list of more apps than fit scrolls it (and doesn't
    /// flip tabs, even at its ends). True if the pointer is there.
    fn scroll_mixer(&mut self, delta: i16) -> bool {
        let apps = self.mixer.apps.len();
        let listed = self.mode == Mode::Controls && !(self.wifi_open || self.bt_open) && !self.mixer.outputs.is_empty();
        if !listed || apps <= MIX_APPS {
            return false;
        }
        let mut at = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut at);
            let _ = ScreenToClient(self.hwnd, &mut at);
        }
        let ly = at.y as f32 / self.k - self.origin_y;
        let top = self.mix_apps_top();
        if ly < top || ly >= top + MIX_APPS as f32 * MIX_ROW {
            return false;
        }
        if self.dragging.is_some() {
            return true;
        }
        // A touchpad sends a notch in small pieces.
        self.mix_wheel += i32::from(delta);
        let rows = self.mix_wheel / 120;
        self.mix_wheel -= rows * 120;
        let to = (self.mix_scroll as i32 - rows).clamp(0, (apps - MIX_APPS) as i32) as usize;
        if to != self.mix_scroll {
            self.mix_scroll = to;
            self.hovered = self.hit(at.x, at.y);
            self.dirty = true;
        }
        true
    }

    fn on_wheel(&mut self, delta: i16) {
        if self.expanded && self.scroll_mixer(delta) {
            // A swipe that runs on past the list shouldn't flip the tab.
            self.last_wheel = Instant::now();
        } else if self.expanded {
            // Scroll flips between notch modes.
            if self.last_wheel.elapsed() < Duration::from_millis(220) {
                return;
            }
            self.last_wheel = Instant::now();
            let i = MODES.iter().position(|&m| m == self.mode).unwrap_or(0) as i32;
            let next = (i + if delta < 0 { 1 } else { -1 }).rem_euclid(MODES.len() as i32);
            self.set_mode(MODES[next as usize]);
        } else if self.cfg.scroll_volume {
            if let Some(v) = &self.volume {
                v.nudge(if delta > 0 { 0.02 } else { -0.02 });
            }
        }
    }

    fn on_timer(&mut self, id: usize) {
        unsafe {
            if ![TIMER_TICK, TIMER_POMODORO, TIMER_SWITCH, TIMER_WIDGETS, TIMER_ALARMS, TIMER_QUIET, TIMER_MAXED, TIMER_REC, TIMER_METER].contains(&id) {
                let _ = KillTimer(Some(self.hwnd), id);
            }
        }
        match id {
            TIMER_EXPAND => {
                self.expand_pending = false;
                self.expanded = true;
                self.retarget();
            }
            TIMER_COLLAPSE => {
                self.expanded = false;
                self.hovered = None;
                self.mode = Mode::Media;
                self.tab.snap(0.0);
                self.retarget();
            }
            TIMER_PEEK => {
                if self.peek == Some(PeekKind::Device) {
                    self.device = None;
                }
                self.cap_note = None;
                self.cap_peek = false;
                self.peek = None;
                self.retarget();
                // A pop-up came in over a ring: the ring's back once it's gone.
                if self.clock.ring().is_some() && !self.clock.hushed {
                    self.show_ring();
                }
            }
            TIMER_TICK => {
                self.dirty = true;
                if self.tasks.sweep() {
                    self.retarget();
                }
            }
            TIMER_REC => self.dirty = true,
            TIMER_METER => self.listen_mixer(),
            TIMER_WAKE | TIMER_WAKE2 => self.refresh_after_wake(),
            TIMER_FULLSCREEN => self.check_fullscreen(),
            TIMER_MAXED => self.poll_maxed(),
            TIMER_QUIET => self.check_quiet(),
            TIMER_EMOJI => {
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), TIMER_EMOJI);
                }
                crate::emoji::type_text(&std::mem::take(&mut self.emoji_text));
            }
            TIMER_PARK => {
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), TIMER_PARK);
                }
                shellmode::park_minimized();
            }
            TIMER_SHELLPOLL => {
                self.sync_fullscreen();
                self.keep_desktop();
                // Windows' notification pop-ups are Explorer's: read the list
                // every few seconds and show what's new in the notch.
                self.shell_ticks = self.shell_ticks.wrapping_add(1);
                if self.shell_ticks.is_multiple_of(5) {
                    self.yield_to_explorer();
                }
                if self.shell_ticks.is_multiple_of(2)
                    && self.cfg.widgets_notifications
                    && self.shown
                    && !self.widgets.open
                {
                    let _ = self.notif_tx.send(NotifCmd::Refresh);
                }
            }
            TIMER_PASTE => shell::paste(),
            TIMER_WIDGETS => {
                if self.widgets.ticks() {
                    self.widgets.dirty = true;
                } else {
                    unsafe {
                        let _ = KillTimer(Some(self.hwnd), TIMER_WIDGETS);
                    }
                }
            }
            TIMER_ALARMS => self.clock_tick(),
            TIMER_CAL => {
                self.announce_events();
                self.retarget();
                self.arm_calendar();
            }
            TIMER_LENS => {
                // Nothing left to refresh (taskbar hidden for a game, notch off...): stop.
                // (The GPU glass keeps itself live: see `glass::keep_ticking`.)
                let ring = crate::lens::refresh();
                if !ring {
                    self.lens_on = false;
                    unsafe {
                        let _ = KillTimer(Some(self.hwnd), TIMER_LENS);
                    }
                }
            }
            TIMER_FLYOUT => shell::set_flyout_hidden(self.flyout_hidden),
            TIMER_SHELL => {
                if shell::shell_ready() {
                    self.on_shell_ready();
                }
            }
            TIMER_KEYFIX => keyhook::fix_stuck(),
            TIMER_NOTIFS => {
                if self.widgets.open && (self.cfg.widgets_notifications || self.widgets.shows_phone()) {
                    let _ = self.notif_tx.send(NotifCmd::Refresh);
                    unsafe {
                        SetTimer(Some(self.hwnd), TIMER_NOTIFS, 3000, None);
                    }
                }
            }
            TIMER_TRAYSYNC => {
                if let Some(h) = self.systray.hwnd {
                    self.tray_announced = Some(Instant::now());
                    systray::announce(h);
                    if self.tray_syncs > 0 {
                        self.tray_syncs -= 1;
                        unsafe {
                            SetTimer(Some(self.hwnd), TIMER_TRAYSYNC, 8000, None);
                        }
                    }
                }
            }
            TIMER_SWITCH => {
                self.switcher.show_now();
                // Alt let go without the hook seeing it (an admin window took the
                // keys): finish the switch rather than leave the panel up. (Opened
                // by a touchpad swipe there's no Alt: lifting the fingers finishes it.)
                if self.switcher.active
                    && !crate::gestures::switching()
                    && unsafe { GetAsyncKeyState(VK_MENU.0 as i32) } as u16 & 0x8000 == 0
                {
                    self.finish_switch();
                }
            }
            TIMER_POMODORO => {
                if self.pomo.tick() {
                    unsafe {
                        let _ = KillTimer(Some(self.hwnd), TIMER_POMODORO);
                        let _ = MessageBeep(MB_ICONASTERISK);
                    }
                    // A focus session ran its length: it counts towards
                    // today's goal on Clock's Focus page.
                    if !self.pomo.focus {
                        crate::clockdata::log_focus((self.pomo.focus_len.as_secs() / 60) as u32);
                    }
                    self.share_focus();
                    self.show_peek(PeekKind::Timer);
                    // A focus session ended: the break pauses the music, if asked to.
                    if self.cfg.link_focus_music && !self.pomo.focus && self.playing() {
                        self.toggle_play();
                    }
                }
                if self.widgets.open {
                    self.widgets.dirty = true;
                }
                if self.view == View::Live {
                    self.dirty = true;
                }
            }
            _ => {}
        }
    }

    /// `window` is being minimised: plays it into its taskbar button, where
    /// Windows won't show it going. Heard of up to twice each time it goes
    /// (`msg::MINIMISING`, then the event once the app's done with it);
    /// played once.
    fn fly_in(&mut self, window: HWND) {
        // (Back out already, maybe.)
        let gone = unsafe { IsIconic(window) }.as_bool();
        if gone && !crate::minanim::begin(window) {
            return;
        }
        if gone && !crate::minanim::windows_animates() {
            if let (Some(button), Some(place)) = (self.button_of(window), crate::minanim::normal_rect(window)) {
                crate::minanim::play(window, place, button, true);
                return;
            }
        }
        // Its picture, held up as it went (see `minanim::hold`), goes.
        crate::minanim::let_go(window);
    }

    fn on_win_event(&mut self, event: u32, hwnd: HWND) {
        if self.taskbar_hidden && event == EVENT_OBJECT_SHOW && shell::is_taskbar(hwnd) {
            shell::reassert_taskbar_hidden();
            return;
        }
        if event == EVENT_OBJECT_SHOW {
            return; // only watched for the taskbar above
        }
        if event == EVENT_SYSTEM_FOREGROUND || event == EVENT_SYSTEM_MOVESIZEEND || event == EVENT_SYSTEM_MINIMIZEEND {
            self.sync_fullscreen();
        }
        if event == EVENT_SYSTEM_FOREGROUND {
            crate::superdrag::foreground(hwnd);
            self.capture.on_foreground(hwnd);
            self.capture.sync_held();
            self.update_when_free();
            let mut pid = 0u32;
            unsafe {
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
            }
            if pid != 0 && pid != std::process::id() {
                self.hosts.on_foreground(pid);
            }
            // An app window came to the front (say a tray icon's app opened
            // its window): the hidden-icons flyout goes, as in Windows. Its
            // menus aren't app windows, so they leave it open.
            if self.flyout.open && pid != std::process::id() && dock::is_app_window(hwnd, std::process::id()) {
                self.flyout.hide();
            }
        }
        // A window began moving: in shell mode, it can be snapped by dragging it to an edge.
        if event == EVENT_SYSTEM_MOVESIZESTART {
            crate::wobble::start(hwnd);
            crate::snapdrag::on_start(hwnd);
            return;
        }
        if event == EVENT_SYSTEM_MOVESIZEEND {
            crate::wobble::release();
        }
        // Its taskbar button takes it in (or lets it out).
        if event == EVENT_SYSTEM_MINIMIZESTART || event == EVENT_SYSTEM_MINIMIZEEND {
            let into = event == EVENT_SYSTEM_MINIMIZESTART;
            // Into its button where Windows won't show it going; out of it
            // always (Windows doesn't animate a restore for its shell).
            // Started before the taskbars hear of it, so it isn't kept
            // waiting while they redraw.
            if into {
                self.fly_in(hwnd);
            } else if let (Some(button), Some(place)) = (self.button_of(hwnd), crate::minanim::normal_rect(hwnd)) {
                // From where it sits when it's out (it may not be there yet).
                crate::minanim::play(hwnd, place, button, false);
            }
            self.dock.on_minimize(hwnd, into);
            for d in &mut self.screens {
                d.on_minimize(hwnd, into);
            }
        }
        // A window was minimised: Windows may leave a stub of it on the screen;
        // once its animation into the button is over, move it off.
        if event == EVENT_SYSTEM_MINIMIZESTART && shellmode::active() {
            unsafe {
                SetTimer(Some(self.hwnd), TIMER_PARK, 400, None);
            }
        }
        // Windows opened its own Start menu: the Win key reached it without
        // passing our hook (an elevated app such as Task Manager was in
        // front), or its Start button was clicked. Show ours instead; taking
        // the foreground closes theirs.
        // Pressing Win to close our menu can let that press through to Windows
        // as well (it opens theirs over ours): shut theirs rather than bring
        // ours back, so the menu closes.
        if event == EVENT_SYSTEM_FOREGROUND
            && self.cfg.launcher
            && self.cfg.launcher_win_key
            && self.win_closed_at.is_some_and(|t| t.elapsed() < Duration::from_millis(800))
            && shell::is_start_menu(hwnd)
        {
            config::log("start: the Windows Start menu opened as Cascade's closed; closing it");
            self.launcher.hide();
            shell::close_start_menu();
            return;
        }
        // Windows' menu came up over ours (the Win key reached both): take the
        // foreground back, which closes theirs and leaves ours alone.
        if event == EVENT_SYSTEM_FOREGROUND && self.cfg.launcher && self.launcher.open && shell::is_start_menu(hwnd) {
            config::log("start: the Windows Start menu opened over Cascade's; closing it");
            launcher::force_foreground(self.launcher.hwnd);
            return;
        }
        if event == EVENT_SYSTEM_FOREGROUND
            && self.cfg.launcher
            && self.cfg.launcher_win_key
            && !self.launcher.open
            && shell::is_start_menu(hwnd)
        {
            config::log("start: the Windows Start menu opened anyway; showing Cascade's");
            self.open_launcher();
            return;
        }
        // Win+N pressed to close the widgets let Windows have it too, and its
        // own notification centre opened: close that instead.
        if event == EVENT_SYSTEM_FOREGROUND
            && self.cfg.shortcut_win_n
            && (self.widgets.open || self.widgets_closed_at.is_some_and(|t| t.elapsed() < Duration::from_millis(800)))
            && shell::is_shell_flyout(hwnd)
        {
            config::log("widgets: Windows' notification centre opened over the widgets; closing it");
            self.widgets.hide();
            shell::close_start_menu();
            return;
        }
        if !self.cfg.dock {
            return;
        }
        if event == EVENT_SYSTEM_FOREGROUND {
            if let Some(h) = self.systray.hwnd {
                systray::put_first(h);
            }
        }
        let rescan = match event {
            EVENT_SYSTEM_FOREGROUND => {
                let mut known = false;
                let mut moved = false;
                for d in std::iter::once(&mut self.dock).chain(self.screens.iter_mut()) {
                    d.foreground = hwnd;
                    d.dirty = true;
                    known |= d.tracks(hwnd);
                    moved |= d.misplaced(hwnd);
                }
                // The top bar names the app now in front.
                if let Some(t) = &mut self.top_bar {
                    t.scan();
                }
                !known || moved
            }
            EVENT_SYSTEM_MOVESIZEEND => {
                std::iter::once(&self.dock).chain(self.screens.iter()).any(|d| d.misplaced(hwnd))
                    || (self.cfg.taskbar_screens == "all" && self.cfg.taskbar_screen_apps == "screen")
            }
            _ => unsafe { GetAncestor(hwnd, GA_PARENT) == GetDesktopWindow() },
        };
        if rescan {
            unsafe {
                SetTimer(Some(self.dock.hwnd), TIMER_SCAN, 120, None);
                // Show desktop can hide things a moment after it takes the foreground: look again later.
                if event == EVENT_SYSTEM_FOREGROUND && shell::is_desktop(hwnd) {
                    SetTimer(Some(self.dock.hwnd), TIMER_SCAN2, 1500, None);
                }
            }
        }
    }

    /// A top-level window was created or destroyed (the shell's notification).
    fn on_shell(&mut self, code: u32, hwnd: HWND) {
        const HSHELL_WINDOWCREATED: u32 = 1;
        const HSHELL_WINDOWDESTROYED: u32 = 2;
        const HSHELL_APPCOMMAND: u32 = 12;
        if code == HSHELL_APPCOMMAND {
            // A volume or media key that no program took: the shell's to act
            // on. The command is in the high word, less the device bits.
            if shellmode::active() {
                self.on_app_command(((hwnd.0 as usize >> 16) & 0x0FFF) as u32);
            }
            return;
        }
        self.sync_fullscreen();
        if !self.cfg.dock {
            return;
        }
        let dock = self.dock.hwnd;
        unsafe {
            match code {
                // Many windows are created hidden and shown a moment later.
                HSHELL_WINDOWCREATED => {
                    SetTimer(Some(dock), TIMER_SCAN, 300, None);
                    SetTimer(Some(dock), TIMER_SCAN2, 1500, None);
                }
                HSHELL_WINDOWDESTROYED
                    if std::iter::once(&self.dock).chain(self.screens.iter()).any(|d| d.tracks(hwnd)) =>
                {
                    SetTimer(Some(dock), TIMER_SCAN, 120, None);
                }
                _ => {}
            }
        }
    }

    /// Watches Explorer's own windows, to hide the taskbar again if it shows
    /// it. Scoped to one process, so it hears almost nothing.
    fn hook_taskbar(&mut self) {
        if let Some(h) = self.taskbar_hook.take() {
            unsafe {
                let _ = UnhookWinEvent(h);
            }
        }
        if !self.taskbar_hidden {
            return;
        }
        let Some(tray) = shell::explorer_tray() else { return };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(tray, Some(&mut pid)) };
        if pid == 0 {
            return;
        }
        let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
        let h = unsafe { SetWinEventHook(EVENT_OBJECT_SHOW, EVENT_OBJECT_SHOW, None, Some(win_event), pid, 0, flags) };
        if !h.is_invalid() {
            self.taskbar_hook = Some(h);
        }
    }

    /// (Re)builds the pointer-matching strips when their settings, or the
    /// screens, changed.
    fn apply_edges(&mut self, force: bool) {
        let c = &self.cfg;
        let key = format!(
            "{}|{}|{}|{}|{}",
            c.mouse_match, c.mouse_align, c.screen_inches, c.drag_match, c.wallpaper_match
        );
        if force || key != self.edge_key {
            self.edge_key = key;
            mouseedge::configure(&self.cfg);
        }
    }

    fn right_click_target(&mut self, hwnd: HWND) -> RightClick {
        if hwnd == self.widgets.hwnd || hwnd == self.switcher.overlay {
            return RightClick::Nothing;
        }
        if self.clips.as_ref().is_some_and(|c| c.hwnd == hwnd) {
            return RightClick::Nothing;
        }
        if hwnd == self.flyout.hwnd {
            if let Some(i) = self.flyout.hovered() {
                self.flyout.clicked();
                if self.systray.click(i, true) {
                    self.tray_changed();
                }
            }
            return RightClick::Nothing;
        }
        let on_dock = self.screens.iter().position(|d| d.hwnd == hwnd).map(|i| i + 1);
        let on_dock = if hwnd == self.dock.hwnd { Some(0) } else { on_dock };
        let on_dock = if self.top_bar.as_ref().is_some_and(|t| t.hwnd == hwnd) { Some(TOP_BAR) } else { on_dock };
        if let Some(di) = on_dock {
            let hovered = self.dock_ref(di).hovered;
            if let Some(dock::Hot::TrayIcon(i)) = hovered {
                if self.systray.click(i, true) {
                    self.tray_changed();
                }
                return RightClick::Nothing;
            }
            // Right-clicking Start opens the Win+X menu, as in Windows.
            if hovered == Some(dock::Hot::Start) {
                self.open_quick(false);
                return RightClick::Nothing;
            }
        }
        if hwnd == self.quick.hwnd {
            return RightClick::Nothing;
        }
        if hwnd == self.launcher.hwnd {
            let mut p = POINT::default();
            unsafe {
                let _ = GetCursorPos(&mut p);
                let _ = ScreenToClient(hwnd, &mut p);
            }
            let t = self.launcher.target_at(p.x, p.y);
            return match t.and_then(|t| self.launcher.app_target(t)) {
                Some(target) => {
                    // Only apps that have an uninstaller (and not Windows' own) get "Uninstall".
                    let uninstall = t
                        .and_then(|t| self.launcher.app_name(t))
                        .and_then(|name| crate::winset::apps::find_for(&name, &target));
                    let location = t.and_then(|t| self.launcher.file_location(t));
                    RightClick::LauncherApp { pinned: self.dock.is_pinned(&target), target, uninstall, location }
                }
                None => RightClick::Nothing,
            };
        }
        if self.settings.as_ref().is_some_and(|s| s.hwnd == hwnd) {
            return RightClick::Nothing;
        }
        if let Some(di) = on_dock {
            let d = self.dock_ref(di);
            if let Some(i) = d.hovered_app() {
                let a = &d.apps[i];
                // The top bar's app is the one in front: pinned or not on the taskbar.
                let pinned = if di == TOP_BAR { self.dock.pin_of(&a.id, &a.windows).is_some() } else { a.pinned };
                let target = RightClick::App { id: a.id.clone(), name: d.name(i), pinned, windows: a.windows.len() };
                self.menu_dock = di;
                return target;
            }
        }
        // Cascade's own menu belongs to the notch and the taskbar (and its
        // tray icon, which comes here as the notch's window). Anywhere else
        // (previews, pop-ups, the desktop) has a menu of its own, or none.
        let on_trigger = hwnd == self.dock.trigger
            || self.screens.iter().any(|d| d.trigger == hwnd)
            || self.top_bar.as_ref().is_some_and(|t| t.trigger == hwnd);
        if hwnd == self.hwnd || on_dock.is_some() || on_trigger {
            RightClick::General(self.setting_under_pointer(hwnd))
        } else {
            RightClick::Nothing
        }
    }

    /// The setting behind the open notch's button or slider under the
    /// pointer (taken now: the menu takes the pointer off it).
    fn setting_under_pointer(&self, hwnd: HWND) -> Option<SettingAt> {
        if hwnd != self.hwnd || !self.expanded {
            return None;
        }
        let mut p = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut p);
            let _ = ScreenToClient(hwnd, &mut p);
        }
        setting_of(self.hit(p.x, p.y)?)
    }

    fn menu_state(&self) -> MenuState {
        let update_label = match (self.update_waiting, self.update_available) {
            _ if self.updating => "Updating\u{2026}".to_string(),
            // Waiting for a game's recording to end: clicking restarts now.
            (Some(b), _) => format!("Update anyway to build {b} (stops recording)"),
            (None, Some(b)) => format!("Update Cascade (build {b} available)"),
            (None, None) if update::current() > 0 => format!("Update Cascade (on build {})", update::current()),
            (None, None) => "Update Cascade".to_string(),
        };
        MenuState {
            update_label,
            settings_of: None,
            hide_taskbar_allowed: self.cfg.dock,
            notch: self.cfg.notch,
            dock: self.cfg.dock,
            dock_autohide: self.cfg.dock_autohide,
            hide_taskbar: self.cfg.hide_taskbar,
            autostart: shell::autostart_enabled(),
            autostart_late: shell::autostart_late(),
            flyout_hidden: self.cfg.hide_windows_flyout,
            shell: shellmode::active(),
            scenes: crate::scenes::menu(),
        }
    }

    fn on_menu(&mut self, cmd: MenuCmd) {
        let flip = |slot: &mut bool, key: &str| {
            *slot = !*slot;
            Config::set_bool(key, *slot);
        };
        match cmd {
            MenuCmd::Notch => {
                flip(&mut self.cfg.notch, "notch");
                self.apply_flyout();
                self.retarget();
            }
            MenuCmd::Dock => {
                flip(&mut self.cfg.dock, "dock");
                self.apply_taskbar();
                self.apply_dock();
            }
            MenuCmd::DockAutohide => {
                flip(&mut self.cfg.dock_autohide, "dock_autohide");
                self.apply_dock();
            }
            MenuCmd::HideTaskbar => {
                flip(&mut self.cfg.hide_taskbar, "hide_taskbar");
                self.apply_taskbar();
                self.apply_dock();
            }
            MenuCmd::Autostart => shell::set_autostart(!shell::autostart_enabled()),
            // Sets up the sign-in task (it asks for permission once), which
            // then takes over from the startup list.
            MenuCmd::AutostartSooner => shell::set_autostart(true),
            MenuCmd::Flyout => {
                flip(&mut self.cfg.hide_windows_flyout, "hide_windows_flyout");
                self.apply_flyout();
            }
            MenuCmd::OpenConfig => shell::open_file(&config::path()),
            // Clicked again while a downloaded build waits for a recording to
            // end: restart into it now, as asked (the recording stops).
            MenuCmd::Update if self.update_waiting.is_some() && !self.updating => self.update_anyway(),
            MenuCmd::Update => {
                if !self.updating {
                    self.updating = true;
                    self.notify("Checking for updates\u{2026}".into(), theme::accent(), false);
                    update::spawn_install();
                }
            }
            MenuCmd::Settings => self.open_settings(),
            MenuCmd::Launcher => self.toggle_launcher(),
            MenuCmd::Reload => self.reload_config(),
            MenuCmd::Scene(id) => self.scene_turn(id, crate::scenes::FLIP),
            MenuCmd::None | MenuCmd::Quit | MenuCmd::Restart | MenuCmd::FullRestart => {}
        }
        if let Some(s) = &self.settings {
            s.invalidate();
        }
    }

    /// Re-reads config.ini and applies everything that may have changed.
    fn reload_config(&mut self) {
        let old = self.cfg.clone();
        self.cfg = Config::load();
        if self.cfg.file_index != old.file_index {
            crate::fileindex::set_enabled(self.cfg.file_index);
        }
        if self.cfg.priority != old.priority {
            crate::priority::apply(&self.cfg.priority);
            crate::priority::boost_ui_thread(&self.cfg.priority);
        }
        update::configure(&self.cfg.update_branch, &self.cfg.github_token);
        self.capture.configure(&self.cfg.clips);
        self.capture.sync_held();
        self.hosts.clips(self.cfg.clips.on && self.cfg.clips.capture);
        self.update_when_free();
        self.cfg.save_battery(self.power);
        theme::set(&self.cfg.theme);
        theme::set_accent(&self.cfg.accent, self.cfg.accent_glass);
        theme::set_edge(self.cfg.theme_edge);
        theme::set_refraction(self.cfg.refraction);
        if self.cfg.weather != old.weather
            || self.cfg.weather_location != old.weather_location
            || self.cfg.fahrenheit != old.fahrenheit
        {
            if self.cfg.weather {
                weather::spawn(self.cfg.weather_location.clone(), self.cfg.fahrenheit);
            } else {
                weather::stop();
                self.weather = None;
            }
        }
        self.pomo.configure(self.cfg.focus_minutes, self.cfg.break_minutes);
        self.share_focus();
        crate::cursors::configure(&self.cfg);
        crate::superdrag::configure(self.cfg.super_drag);
        crate::minanim::configure(
            self.cfg.min_animation && self.cfg.animations,
            &self.cfg.min_style,
            &self.cfg.restore_style,
        );
        crate::menu::configure(self.cfg.menu_animation && self.cfg.animations);
        crate::wobble::configure(
            self.cfg.wobbly && self.cfg.animations,
            self.cfg.wobbly_strength,
            self.cfg.wobbly_friction,
        );
        crate::tablet::configure(&self.cfg);
        crate::quickshare::configure(&self.cfg);
        crate::snapdrag::configure(self.cfg.snap_drag);
        crate::snapanim::configure(self.cfg.snap_animation && self.cfg.animations);
        self.switcher.set_zoom(self.cfg.task_view_animation && self.cfg.animations);
        crate::intro::configure(&self.cfg);
        if self.cfg.lock_picture != old.lock_picture {
            crate::lockscreen::configure(&self.cfg.lock_picture);
        }
        // (The admin helper reads its keys as it starts.)
        if self.cfg.annotate_key() != old.annotate_key() {
            helper::restart();
        }
        crate::ducker::configure(self.cfg.ducker_params());
        self.perf = Perf::new(self.cfg.perf_log);
        self.apply_calendar();
        self.update_display();
        self.apply_taskbar();
        self.apply_flyout();
        self.apply_dock();
        self.retarget();
        self.restyle();
        // Packages that are off are gone: Start stops listing them, and their
        // windows close (Clips' switch is its setting, see `packages`).
        if crate::packages::ROLES.iter().any(|r| old.get(r.switch) != self.cfg.get(r.switch)) {
            crate::tools::refresh();
        }
        if old.clips.on && !self.cfg.clips.on {
            crate::apps::close_all(&["CascadeClips", "CascadeClipImport"]);
        }
        let cfg = &self.cfg;
        if let Some(s) = &mut self.settings {
            s.packages_changed(&|k: &str| setting_value(cfg, k));
        }
    }

    /// Keeps the CPU rings of Liquid Glass's bent edges up to date with
    /// what's behind them, a few times a second, while refraction is on and
    /// a ring is on screen (`frame` starts it again when one comes back).
    /// The GPU glass doesn't need it: it runs a timer of its own whenever a
    /// pane is on screen (see `glass::keep_ticking`).
    fn arm_lens(&mut self) {
        self.lens_wanted = theme::refracts(self.cfg.acrylic);
        let on = self.lens_wanted && crate::lens::active();
        if on != self.lens_on {
            self.lens_on = on;
            unsafe {
                if on {
                    SetTimer(Some(self.hwnd), TIMER_LENS, 50, None);
                } else {
                    let _ = KillTimer(Some(self.hwnd), TIMER_LENS);
                }
            }
        }
    }

    /// Takes up the accent colour in the config, and nothing else: a full
    /// `reload_config` for each colour tried made picking one drag.
    fn recolour(&mut self) {
        theme::set_accent(&self.cfg.accent, self.cfg.accent_glass);
        theme::refresh_accent();
        crate::cursors::configure(&self.cfg);
        if self.cfg.accent_glass {
            // The glass itself is tinted with it.
            self.apply_dock();
        }
        self.restyle();
        for d in self.screens.iter_mut().chain(self.top_bar.as_mut()) {
            d.dirty = true;
        }
        if let Some(d) = &mut self.deskicons {
            d.dirty = true;
        }
        self.quick.dirty = true;
        self.switcher.dirty = true;
        self.deskosd.dirty = true;
        if let Some(b) = &mut self.banner {
            b.dirty = true;
        }
        if let Some(c) = &mut self.clips {
            c.dirty = true;
        }
        if let Some(e) = &mut self.emoji {
            e.dirty = true;
        }
        if let Some(s) = &self.settings {
            s.invalidate();
        }
    }

    /// Redraws every surface, e.g. after the theme changed.
    fn restyle(&mut self) {
        self.gfx.clear_cache();
        self.arm_lens();
        self.dirty = true;
        self.dock.dirty = true;
        self.launcher.dirty = true;
        self.flyout.dirty = true;
        self.widgets.dirty = true;
    }

    // --------------------------------------------------- launcher glue --

    /// A click landed outside every open pop-up: close them.
    fn on_outside_click(&mut self) {
        let mut closed = false;
        if self.pinned {
            self.on_timer(TIMER_COLLAPSE);
            closed = true;
        }
        // While a right-click menu is up, its clicks are "outside" too.
        if self.launcher.open && !self.launcher_menu {
            self.launcher.hide();
            closed = true;
        }
        if self.flyout.open {
            self.flyout.hide();
            closed = true;
        }
        if self.quick.open {
            self.quick.hide();
            closed = true;
        }
        if let Some(c) = self.clips.as_mut().filter(|c| c.open) {
            c.hide();
            closed = true;
        }
        if self.widgets.open {
            self.widgets.hide();
            closed = true;
        }
        if closed {
            self.outside_close = Some(Instant::now());
        }
    }

    fn just_closed(&self) -> bool {
        self.outside_close.is_some_and(|t| t.elapsed() < Duration::from_millis(400))
    }

    fn toggle_launcher(&mut self) {
        // What a Win press looked like, for tracking down a Start menu that
        // acts up: this goes in cascade.log.
        let front = unsafe {
            let mut pid = 0u32;
            GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid));
            dock::process_path(pid)
        };
        let front = front.as_deref().and_then(|p| p.rsplit(['\\', '/']).next()).unwrap_or("nothing");
        config::log(&format!(
            "start: Win pressed, Cascade's menu was {}; {}; in front: {front}; elevated in front: {}",
            if self.launcher.open { "open" } else { "closed" },
            keyhook::last_lone(),
            crate::helper::foreground_above_us(),
        ));
        if self.launcher_menu {
            // An app's right-click menu, or Uninstall's "are you sure?", is up
            // over Start. Each waits in a loop of its own, and nothing behind
            // it moves until it's gone, so toggling Start under it left the
            // menu frozen on screen with the question. Win closes them all.
            config::log("start: Win pressed over Start's right-click menu or question; closing them with Start");
            crate::menu::cancel();
            crate::winset::dismiss_question(self.launcher.hwnd);
            self.win_closed_at = Some(Instant::now());
            self.launcher.hide();
            return;
        }
        if self.launcher.open {
            self.win_closed_at = Some(Instant::now());
            self.launcher.hide();
        } else {
            self.open_launcher();
        }
    }

    fn open_launcher(&mut self) {
        if !self.cfg.launcher {
            return;
        }
        self.preview.hide();
        // On the screen the pointer is on, over its taskbar.
        // (Start and Win+X belong to the taskbar, even from the top bar's screen.)
        self.pop = Some(self.dock_under_cursor()).filter(|&d| d != TOP_BAR).unwrap_or(0);
        // The taskbar comes up with the menu, even if it was hidden for a
        // fullscreen app or is set to auto-hide.
        self.pd_mut().set_visible(true);
        self.dock_held = true;
        self.pd_mut().set_held(true);
        // Over a fullscreen app, whether or not Windows said there was one.
        self.pd_mut().raise();
        let k = self.pd().k();
        self.launcher.show(k, self.dock.pinned_apps());
    }

    /// Where the Start menu opens: off the taskbar it was opened from (or
    /// that taskbar's edge of the work area, while it isn't showing).
    fn launcher_place(&self) -> crate::edges::Anchor {
        let mut place = self.pd().anchor(crate::edges::Along::Middle, 0.0);
        if !self.cfg.dock {
            // No taskbar of Cascade's: above Windows' own, at the bottom.
            place = crate::edges::Anchor::above(
                crate::edges::Along::Middle,
                shell::work_area_of(place.bounds).bottom,
                place.bounds,
            );
        }
        place
    }

    fn launcher_action(&mut self, action: launcher::Action) {
        match action {
            launcher::Action::Launch(target) => {
                self.launcher.hide();
                // One of Cascade's settings pages (a settings answer in the search).
                // "page#key": the setting's page, and the setting to show on it.
                let at = target.strip_prefix(launcher::SETTINGS_PAGE).and_then(|p| {
                    let (page, key) = p.split_once('#').unwrap_or((p, ""));
                    Some((page.parse::<usize>().ok()?, key.to_string()))
                });
                match at {
                    // Game clips' settings are in Clips.
                    Some((_, key)) if crate::settings::in_clips(&key) => crate::settings::open_in_clips(Some(&key)),
                    Some((page, key)) => {
                        self.open_settings();
                        let cfg = &self.cfg;
                        if let Some(s) = &mut self.settings {
                            s.show_setting(page, &key, &|k: &str| setting_value(cfg, k));
                        }
                    }
                    None => shell::open(&target),
                }
            }
            launcher::Action::Close => self.launcher.hide(),
            launcher::Action::Pkg(click) => match click.resolve(&self.pkg_cards) {
                Some(widgets::Resolved::Open(url)) => {
                    self.launcher.hide();
                    shell::open(&url);
                }
                // A note's own window, say: Start goes out of its way.
                Some(widgets::Resolved::Tell(id, line)) => {
                    self.launcher.hide();
                    self.hosts.tell(&id, &line);
                }
                Some(widgets::Resolved::Settings(id)) => {
                    self.launcher.hide();
                    crate::packages::open_settings(&id);
                }
                None => {}
            },
            launcher::Action::Copy(text) => {
                clipboard::copy(&text);
                self.launcher.hide();
            }
            launcher::Action::Clock(ask) => {
                self.launcher.hide();
                let line = crate::clockdata::run_ask(&ask);
                self.clock.reload();
                self.clock_tick();
                self.notify(line, theme::accent(), false);
            }
            launcher::Action::Settings => {
                self.launcher.hide();
                self.open_settings();
            }
            launcher::Action::Power(p) => {
                self.launcher.hide();
                self.power(p);
            }
        }
    }

    fn handle_launcher(&mut self, m: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        match m {
            WM_ACTIVATE => {
                if wp.0 & 0xFFFF == 0 && !self.launcher_menu {
                    self.launcher.hide();
                }
                return None;
            }
            WM_CHAR => {
                if let Some(c) = char::from_u32(wp.0 as u32) {
                    self.launcher.on_char(c);
                }
            }
            WM_KEYDOWN => {
                if let Some(a) = self.launcher.on_key(wp.0 as u16) {
                    self.launcher_action(a);
                }
            }
            WM_MOUSEMOVE => {
                let (x, y) = lparam_xy(lp);
                self.launcher.on_move(x, y);
            }
            WM_MOUSELEAVE => self.launcher.on_leave(),
            WM_LBUTTONUP => {
                let (x, y) = lparam_xy(lp);
                if let Some(a) = self.launcher.on_click(x, y) {
                    self.launcher_action(a);
                }
            }
            WM_MOUSEWHEEL => self.launcher.on_wheel(((wp.0 >> 16) & 0xFFFF) as u16 as i16),
            _ => return None,
        }
        Some(LRESULT(0))
    }

    // --------------------------------------------------- settings glue --

    fn open_settings(&mut self) {
        if let Some(s) = &self.settings {
            unsafe {
                let _ = ShowWindow(s.hwnd, SW_RESTORE);
            }
            launcher::force_foreground(s.hwnd);
            return;
        }
        if let Ok(mut s) = Settings::create(self.instance) {
            let cfg = &self.cfg;
            s.sync_edits(&|k: &str| setting_value(cfg, k));
            self.settings = Some(s);
        }
    }

    fn apply_change(&mut self, change: Change) {
        match change {
            // One accent colour: a colour picked for Cascade is Windows' too
            // (Windows' own windows; "follow Windows" leaves Windows as it is).
            // Kept in the config first: Cascade's apps read it when Windows tells them.
            Change::Set("accent", v) => {
                if self.cfg.accent != v {
                    Config::set("accent", &v);
                    self.cfg.accent = v;
                    self.recolour();
                }
                if let Some(rgb) = theme::parse_accent(&self.cfg.accent) {
                    crate::winset::set("win_accent", &format!("#{rgb:06X}"));
                }
            }
            Change::Set("autostart", v) => shell::set_autostart(v == "true"),
            // Settings > Display's slider: through the notch's own setter (laptop panel and DDC/CI screens).
            Change::Set("win_brightness", v) => {
                if let Ok(x) = v.parse::<f32>() {
                    let level = x.round().clamp(0.0, 100.0) as u32;
                    self.brightness = level;
                    brightness::remember(level);
                    let _ = self.brightness_tx.send(level);
                }
            }
            Change::Set(key, v) if key.starts_with("win_") => crate::winset::set(key, &v),
            // Run once this handler has returned: pickers and some buttons wait for an answer.
            Change::Action(key)
                if key.starts_with("win_")
                    || matches!(key, "update_branch" | "ducker_trigger" | "ducker_targets" | "cursor_pack_pick")
                    || config::tablet_key_index(key).is_some() =>
            {
                crate::winset::queue(key)
            }
            Change::Set("shell_mode", v) => {
                let on = v == "true";
                shellmode::set_registered(on);
                // Now, or from the next sign-in? (Asked off this thread: the box waits for an answer.)
                let ask = match (on, shellmode::active()) {
                    (true, false) => Some((
                        1usize,
                        "Switch to Cascade as the Windows shell now, without signing out?\n\n\
                         Yes: Explorer closes now (any File Explorer windows close with it) and Cascade takes over.\n\
                         No: from your next sign-in.",
                    )),
                    (false, true) => Some((
                        2usize,
                        "Go back to Explorer now?\n\nYes: Explorer comes back now, and Cascade starts again beside it.\n\
                         No: from your next sign-in.",
                    )),
                    _ => None,
                };
                if let Some((code, text)) = ask {
                    std::thread::spawn(move || unsafe {
                        let style = MB_YESNO | MB_ICONQUESTION | MB_TOPMOST | MB_SETFOREGROUND;
                        let answer =
                            MessageBoxW(None, &windows::core::HSTRING::from(text), w!("Cascade shell mode"), style);
                        if answer == IDYES {
                            msg::post(msg::SHELL_SWITCH, code, 0);
                        }
                    });
                }
            }
            Change::Many(values) => {
                if values.iter().any(|(k, v)| self.cfg.get(k) != *v) {
                    for (k, v) in &values {
                        Config::set(k, v);
                    }
                    self.reload_config();
                }
            }
            Change::Set(key, v) if key.starts_with("place_") => {
                let (left, right) = self.cfg.with_place(&key["place_".len()..], &v);
                Config::set("taskbar_left", &left);
                Config::set("taskbar_right", &right);
                self.reload_config();
                // The order boxes on this page now hold old text; reload them.
                if let Some(s) = &mut self.settings {
                    let cfg = &self.cfg;
                    s.sync_edits(&|k: &str| setting_value(cfg, k));
                }
            }
            Change::Set("admin_helper", v) => {
                let on = v == "true";
                if on != self.cfg.admin_helper {
                    Config::set_bool("admin_helper", on);
                    self.cfg.admin_helper = on;
                    if on {
                        helper::install();
                    } else {
                        helper::uninstall();
                    }
                }
            }
            Change::Set(key, v) => {
                if self.cfg.get(key) != v {
                    Config::set(key, &v);
                    self.reload_config();
                }
            }
            Change::Action("update_now") => self.on_menu(MenuCmd::Update),
            // Any colour for the accent: Windows' colour picker, on a thread of
            // its own (it's modal), then the config is read again.
            Change::Action("accent_custom") => {
                let owner = self.settings.as_ref().map_or(0, |s| s.hwnd.0 as isize);
                let start = theme::parse_accent(&self.cfg.accent).unwrap_or(0x0078D4);
                std::thread::spawn(move || {
                    if let Some(c) = shell::pick_colour(HWND(owner as *mut _), start) {
                        msg::post(msg::ACCENT, c as usize, 0);
                    }
                });
            }
            // The pointer's own colour, picked the same way.
            Change::Action("cursor_custom") => {
                let owner = self.settings.as_ref().map_or(0, |s| s.hwnd.0 as isize);
                let start = theme::parse_accent(&self.cfg.cursor_custom).unwrap_or(0x0078D4);
                std::thread::spawn(move || {
                    if let Some(c) = shell::pick_colour(HWND(owner as *mut _), start) {
                        Config::set("cursor_custom", &format!("#{c:06X}"));
                        msg::post(msg::RELOAD, 0, 0);
                    }
                });
            }
            // A picture for Start's account button (or back to Windows' own).
            Change::Action("profile_picture_choose") => {
                std::thread::spawn(|| {
                    let _ = unsafe {
                        windows::Win32::System::Com::CoInitializeEx(
                            None,
                            windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
                        )
                    };
                    let images = [("Pictures", "*.png;*.jpg;*.jpeg;*.bmp;*.gif;*.webp")];
                    if let Some(p) = shell::choose_file("Choose a profile picture", &images) {
                        Config::set("profile_picture", &p.to_string_lossy());
                        msg::post(msg::RELOAD, 0, 0);
                    }
                });
            }
            Change::Action("profile_picture_clear") => {
                Config::set("profile_picture", "");
                self.reload_config();
            }
            Change::Action("quickshare_send") => crate::appwin::launch(&["--quickshare-send"]),
            Change::Action("update_check_now") => {
                update::set_status("Checking\u{2026}");
                update::spawn_check();
            }
            Change::Action("open_config") => shell::open_file(&config::path()),
            Change::Action("open_folder") => shell::open_file(&config::dir()),
            Change::Action("maker") => shell::open(crate::maker::URL),
            Change::Action("changelog") => shell::open("https://github.com/CornyBirdy/Cascade/releases"),
            Change::Action("defender_exclude") => {
                std::thread::spawn(|| {
                    let ok = helper::exclude_from_defender();
                    config::log(&format!("defender: exclusion added: {ok}"));
                });
            }
            Change::Action("edit_devices") => devices::edit_list(),
            Change::Action("start_add_shortcut") => crate::startlinks::open(),
            // A menu waits for an answer: run outside the settings window's handler.
            Change::Action("start_remove_shortcut") => crate::winset::queue("start_remove_shortcut"),
            Change::Action("run_open") => crate::run::open(),
            Change::Action("autoplay_forget") => crate::autoplay::forget(),
            Change::Action(_) => {}
        }
        if let Some(s) = &self.settings {
            s.invalidate();
        }
    }

    fn handle_settings(&mut self, m: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        let cfg = &self.cfg;
        let get = |k: &str| setting_value(cfg, k);
        let s = self.settings.as_mut()?;
        let change = match m {
            WM_ERASEBKGND => return Some(LRESULT(1)),
            WM_TIMER if wp.0 == crate::settings::ANIM_TIMER => {
                s.on_timer();
                return Some(LRESULT(0));
            }
            WM_MOVE => {
                s.moved();
                return None;
            }
            WM_SIZE => {
                s.on_size();
                s.sync_edits(&get);
                return Some(LRESULT(0));
            }
            WM_GETMINMAXINFO => {
                let k = unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(s.hwnd) }.max(96) as f32 / 96.0;
                let info = unsafe { &mut *(lp.0 as *mut MINMAXINFO) };
                info.ptMinTrackSize =
                    POINT { x: (crate::settings::MIN_W * k) as i32 + 16, y: (crate::settings::MIN_H * k) as i32 + 40 };
                return Some(LRESULT(0));
            }
            WM_MOUSEMOVE => {
                let (x, y) = lparam_xy(lp);
                s.on_move(x, y, &get);
                None
            }
            WM_MOUSELEAVE => {
                s.on_leave();
                None
            }
            WM_LBUTTONDOWN => {
                // Clicking anywhere commits text boxes and takes focus from them.
                let pending = s.commit_all();
                unsafe {
                    let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(s.hwnd));
                }
                let (x, y) = lparam_xy(lp);
                let change = s.on_down(x, y, &get);
                for p in pending {
                    self.apply_change(p);
                }
                change
            }
            WM_LBUTTONUP => {
                let (x, y) = lparam_xy(lp);
                s.on_up(x, y, &get)
            }
            WM_MOUSEWHEEL => {
                s.on_wheel(((wp.0 >> 16) & 0xFFFF) as u16 as i16, &get);
                None
            }
            // A shortcut box's keys (see `keygrab`).
            _ if m == crate::keygrab::message() => s.grabbed(),
            // A Bluetooth pairing's PIN, typed into the Bluetooth list.
            WM_CHAR if s.typing_pin() => {
                s.pin_key(char::from_u32(wp.0 as u32), 0);
                return Some(LRESULT(0));
            }
            WM_KEYDOWN if s.typing_pin() && matches!(wp.0, 0x08 | 0x0D | 0x1B) => {
                s.pin_key(None, wp.0 as u32);
                return Some(LRESULT(0));
            }
            // Back, as in Windows' Settings: the mouse's back button,
            // Alt+Left, or Backspace (when no text box has the keys).
            // Alt let go (after Alt+Left): not the menu.
            WM_SYSKEYUP if wp.0 == 0x12 => return Some(LRESULT(0)),
            WM_XBUTTONDOWN if (wp.0 >> 16) & 0xFFFF == 1 => {
                s.back(&get);
                return Some(LRESULT(1));
            }
            WM_KEYDOWN if wp.0 == 0x08 => {
                s.back(&get);
                return Some(LRESULT(0));
            }
            WM_SYSKEYDOWN if wp.0 == 0x25 => {
                s.back(&get);
                return Some(LRESULT(0));
            }
            WM_CTLCOLOREDIT => unsafe {
                let hdc = HDC(wp.0 as *mut _);
                SetTextColor(hdc, COLORREF(0x00F0F0F0));
                SetBkColor(hdc, COLORREF(0x002B2B2B));
                return Some(LRESULT(s.brush.0 as isize));
            },
            // The search box changed (EN_CHANGE): save any other text box first,
            // then list what matches.
            WM_COMMAND if wp.0 & 0xFFFF == crate::settings::SEARCH_ID && (wp.0 >> 16) & 0xFFFF == 0x0300 => {
                let pending = s.commit_all();
                for p in pending {
                    self.apply_change(p);
                }
                let cfg = &self.cfg;
                if let Some(s) = self.settings.as_mut() {
                    s.search_changed(&|k: &str| setting_value(cfg, k));
                }
                return Some(LRESULT(0));
            }
            // Enter or Esc in a text box that asked to hear them (a deck button's words).
            WM_COMMAND
                if (wp.0 >> 16) & 0xFFFF == crate::editbox::ENTERED as usize
                    || (wp.0 >> 16) & 0xFFFF == crate::editbox::ESCAPED as usize =>
            {
                s.box_done(HWND(lp.0 as *mut _), (wp.0 >> 16) & 0xFFFF == crate::editbox::ENTERED as usize);
                return Some(LRESULT(0));
            }
            // Another text box changed as it was typed in.
            WM_COMMAND if (wp.0 >> 16) & 0xFFFF == 0x0300 => {
                s.box_typed(HWND(lp.0 as *mut _));
                return Some(LRESULT(0));
            }
            WM_COMMAND if (wp.0 >> 16) & 0xFFFF == 0x0200 => s.commit_edit(HWND(lp.0 as *mut _)),
            WM_DPICHANGED => {
                let suggested = unsafe { *(lp.0 as *const RECT) };
                s.apply_dpi(Some(suggested));
                s.sync_edits(&get);
                s.invalidate();
                return Some(LRESULT(0));
            }
            WM_CLOSE => {
                // Save any text box that still has focus, then let it close.
                let changes = s.commit_all();
                for c in changes {
                    self.apply_change(c);
                }
                return None;
            }
            _ => return None,
        };
        if let Some(c) = change {
            self.apply_change(c);
        }
        Some(LRESULT(0))
    }

    fn on_app_cmd(&mut self, id: &str, cmd: AppCmd) {
        let di = self.menu_dock;
        if di == TOP_BAR && cmd == AppCmd::TogglePin {
            // Pinning the app in front from the top bar pins it on the taskbar
            // (and unpinning it unpins the pin its windows are under there).
            let windows = self
                .top_bar
                .as_ref()
                .and_then(|t| t.apps.iter().find(|a| a.id == id))
                .map(|a| a.windows.clone())
                .unwrap_or_default();
            match self.dock.pin_of(id, &windows) {
                Some(pin) => self.dock.set_pinned(&pin, false),
                None => self.dock.set_pinned(id, true),
            }
            return;
        }
        let d = self.dock_mut(di);
        let Some(i) = d.apps.iter().position(|a| a.id == id) else { return };
        match cmd {
            AppCmd::NewWindow => d.launch_new(i),
            AppCmd::TogglePin => d.toggle_pin(i),
            AppCmd::RunAsAdmin => d.launch_admin(i),
            AppCmd::CloseAll => {
                d.close_all(i);
                self.preview.hide();
            }
            AppCmd::ForceClose => {
                d.force_close(i);
                self.preview.hide();
            }
            AppCmd::None => {}
        }
    }

    // ------------------------------------------------------- dock glue --

    /// Events for taskbar `di` (0: the main one, then `screens`).
    fn handle_dock(&mut self, di: usize, hwnd: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        let dock = self.dock_ref(di).hwnd;
        unsafe {
            match m {
                WM_MOUSEMOVE if hwnd == self.dock_ref(di).trigger => {
                    self.dock_mut(di).show_now();
                    SetTimer(Some(dock), TIMER_DOCK_HIDE, 1500, None);
                }
                WM_MOUSEMOVE => {
                    let _ = KillTimer(Some(dock), TIMER_DOCK_HIDE);
                    let _ = KillTimer(Some(self.dock_ref(self.preview_dock).hwnd), TIMER_PREVIEW_HIDE);
                    let (x, y) = lparam_xy(lp);
                    if self.dock_mut(di).on_move(x, y) {
                        self.schedule_preview(di);
                    }
                    self.hover_misses = 0;
                    SetTimer(Some(dock), TIMER_HOVER, 250, None);
                }
                WM_MOUSELEAVE => {
                    self.dock_mut(di).on_leave();
                    SetTimer(Some(dock), TIMER_DOCK_HIDE, 600, None);
                    if self.preview.visible() {
                        SetTimer(Some(dock), TIMER_PREVIEW_HIDE, 300, None);
                    }
                    let _ = KillTimer(Some(dock), TIMER_PREVIEW_SHOW);
                }
                WM_LBUTTONDOWN => {
                    let (x, y) = lparam_xy(lp);
                    self.dock_mut(di).on_down(x, y);
                    // A press puts the previews away until the pointer moves
                    // on (see `Dock::quiet`): none still on its way may come.
                    let _ = KillTimer(Some(dock), TIMER_PREVIEW_SHOW);
                }
                WM_LBUTTONUP => {
                    let (x, y) = lparam_xy(lp);
                    if let Some(hot) = self.dock_mut(di).on_up(x, y) {
                        self.preview.hide();
                        self.on_dock_click(di, hot);
                    }
                    self.save_chips(di);
                }
                // Another window took the mouse mid-press: no release will come.
                WM_CAPTURECHANGED => {
                    self.dock_mut(di).on_capture_lost();
                    self.save_chips(di);
                }
                // Scrolling over the desktops widget goes to the next or previous desktop.
                WM_MOUSEWHEEL => {
                    if self.dock_ref(di).hovered != Some(DockHot::Chip(dock::Chip::Desktops)) {
                        return None;
                    }
                    let delta = ((wp.0 >> 16) & 0xFFFF) as u16 as i16;
                    let (n, cur) = (self.desks.names.len(), self.desks.current);
                    let to = if delta < 0 { (cur + 1).min(n.saturating_sub(1)) } else { cur.saturating_sub(1) };
                    desktops::switch(cur, to);
                }
                WM_MBUTTONUP => {
                    let d = self.dock_mut(di);
                    if let Some(i) = d.hovered_app() {
                        d.launch_new(i);
                    }
                }
                WM_TIMER => {
                    let _ = KillTimer(Some(dock), wp.0);
                    match wp.0 {
                        TIMER_SCAN | TIMER_SCAN2 => {
                            if self.systray.prune() {
                                self.tray_changed();
                            }
                            self.scan_docks();
                            self.refresh_preview();
                        }
                        TIMER_DOCK_HIDE => {
                            if self.preview.visible() && self.preview_dock == di {
                                SetTimer(Some(dock), TIMER_DOCK_HIDE, 600, None);
                            } else {
                                self.dock_mut(di).hide_if_idle();
                            }
                        }
                        TIMER_PREVIEW_SHOW => self.show_preview(),
                        TIMER_PREVIEW_HIDE => self.preview.hide(),
                        TIMER_HOVER => self.check_hover(di),
                        TIMER_CLOCK => {
                            self.dock.dirty = true;
                            for d in &mut self.screens {
                                d.dirty = true;
                            }
                            if let Some(t) = &mut self.top_bar {
                                t.dirty = true;
                            }
                            self.arm_clock();
                        }
                        _ => {}
                    }
                }
                _ => return None,
            }
        }
        Some(LRESULT(0))
    }

    // ----------------------------------------------- dropping files --

    /// The app under screen point (x, y) on taskbar `di`, lit as if hovered,
    /// and its front window.
    fn app_at(&mut self, di: usize, x: i32, y: i32) -> Option<(usize, Option<HWND>)> {
        let d = self.dock_mut(di);
        let mut p = POINT { x, y };
        unsafe {
            let _ = ScreenToClient(d.hwnd, &mut p);
        }
        d.on_move(p.x, p.y);
        let i = d.hovered_app()?;
        Some((i, d.apps[i].windows.first().copied()))
    }

    /// Files dragged over taskbar `di`: true over an app (which takes them).
    /// Held over an app with windows for a moment, its window comes up.
    fn on_drag(&mut self, di: usize, x: i32, y: i32) -> bool {
        let Some((i, window)) = self.app_at(di, x, y) else {
            self.drag = None;
            return false;
        };
        match &mut self.drag {
            Some((d, a, since, raised)) if *d == di && *a == i => {
                if !*raised && since.elapsed() > Duration::from_millis(700) {
                    *raised = true;
                    if let Some(w) = window {
                        dock::focus_window(w);
                    }
                }
            }
            _ => self.drag = Some((di, i, Instant::now(), false)),
        }
        true
    }

    fn on_drag_leave(&mut self, di: usize) {
        self.drag = None;
        self.dock_mut(di).on_leave();
    }

    /// Files dropped on taskbar `di`: opened with the app they're on.
    fn on_drop(&mut self, di: usize, x: i32, y: i32, files: Vec<String>) -> bool {
        self.drag = None;
        let app = self.app_at(di, x, y);
        self.dock_mut(di).on_leave();
        let Some((i, _)) = app else { return false };
        let id = self.dock_ref(di).apps[i].id.clone();
        if id.to_ascii_lowercase().ends_with(".exe") {
            let args: Vec<String> = files.iter().map(|f| format!("\"{f}\"")).collect();
            shell::launch(&id, &args.join(" "), false);
        } else {
            // A Store app can't be handed files this way: open them as usual.
            for f in &files {
                shell::open(f);
            }
        }
        true
    }

    // ------------------------------------------------- other screens --

    /// `window`'s taskbar button on screen, on whichever taskbar has it.
    fn button_of(&self, window: HWND) -> Option<RECT> {
        std::iter::once(&self.dock).chain(self.screens.iter()).find_map(|d| d.min_rect(window))
    }

    fn dock_ref(&self, di: usize) -> &Dock {
        if di == TOP_BAR {
            if let Some(t) = &self.top_bar {
                return t;
            }
        }
        match di.checked_sub(1) {
            Some(i) if i < self.screens.len() => &self.screens[i],
            _ => &self.dock,
        }
    }

    fn dock_mut(&mut self, di: usize) -> &mut Dock {
        if di == TOP_BAR {
            if let Some(t) = &mut self.top_bar {
                return t;
            }
        }
        match di.checked_sub(1) {
            Some(i) if i < self.screens.len() => &mut self.screens[i],
            _ => &mut self.dock,
        }
    }

    /// Which taskbar `hwnd` is (or its auto-hide strip): 0 the main one.
    fn dock_index(&self, hwnd: HWND) -> Option<usize> {
        if self.dock.is(hwnd) {
            return Some(0);
        }
        if self.top_bar.as_ref().is_some_and(|t| t.is(hwnd)) {
            return Some(TOP_BAR);
        }
        self.screens.iter().position(|d| d.is(hwnd)).map(|i| i + 1)
    }

    /// The taskbar the open pop-up belongs to.
    fn pd(&self) -> &Dock {
        self.dock_ref(self.pop)
    }

    fn pd_mut(&mut self) -> &mut Dock {
        let i = self.pop;
        self.dock_mut(i)
    }

    /// The taskbar on the screen the pointer is on (the main one if that
    /// screen has none).
    fn dock_under_cursor(&self) -> usize {
        let mut p = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut p);
        }
        let inside = |r: RECT| p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom;
        // Clicked on the top bar: its pop-ups drop down from it.
        if self.top_bar.as_ref().is_some_and(|t| t.visible() && inside(t.screen)) {
            return TOP_BAR;
        }
        self.screens.iter().position(|d| d.shown && inside(d.monitor())).map_or(0, |i| i + 1)
    }

    /// Applies the config to the main taskbar, and makes, fits or takes away
    /// the other screens' ones to match the screens there are.
    fn configure_docks(&mut self) {
        self.dock.configure(&self.cfg, self.monitor, self.dpi);
        self.configure_top_bar();
        let want = if self.cfg.dock && self.cfg.taskbar_screens == "all" { other_screens() } else { Vec::new() };
        let before = self.screens.len();
        if self.screens.len() > want.len() {
            for d in self.screens.drain(want.len()..) {
                d.destroy();
            }
        }
        while self.screens.len() < want.len() {
            match self.make_screen_dock() {
                Some(d) => {
                    crate::drop::register(d.hwnd, self.screens.len() + 1);
                    self.screens.push(d);
                }
                None => break,
            }
        }
        for (d, &(monitor, dpi)) in self.screens.iter_mut().zip(&want) {
            d.configure(&self.cfg, monitor, dpi);
        }
        self.sync_auto_full();
        if self.screens.len() != before {
            self.pop = 0;
            self.preview_dock = 0;
            self.menu_dock = 0;
            if self.screens.len() > before {
                self.scan_docks();
            }
        }
    }

    /// Runs the maximised-window look-out while any taskbar switches by itself.
    fn sync_auto_full(&mut self) {
        let on = std::iter::once(&self.dock).chain(self.screens.iter()).any(|d| d.auto_full_on());
        unsafe {
            if on {
                SetTimer(Some(self.hwnd), TIMER_MAXED, 400, None);
            } else {
                let _ = KillTimer(Some(self.hwnd), TIMER_MAXED);
            }
        }
        self.poll_maxed();
    }

    fn poll_maxed(&mut self) {
        self.dock.poll_maxed();
        for d in &mut self.screens {
            d.poll_maxed();
        }
    }

    /// Makes, fits or takes away the top bar around the notch (a bar of its
    /// own only while the taskbar is on another edge; at the top the taskbar
    /// is the whole row), then sits the notch in its row.
    fn configure_top_bar(&mut self) {
        if !self.cfg.top_bar_own() {
            if let Some(t) = self.top_bar.take() {
                t.destroy();
                if self.pop == TOP_BAR {
                    self.pop = 0;
                }
                if self.menu_dock == TOP_BAR {
                    self.menu_dock = 0;
                }
                if self.preview_dock == TOP_BAR {
                    self.preview_dock = 0;
                }
            }
        } else if self.top_bar.is_none() {
            self.top_bar = self.make_bar(true);
            if let Some(t) = &mut self.top_bar {
                t.scan();
            }
        }
        if let Some(t) = &mut self.top_bar {
            t.configure(&self.cfg, self.monitor, self.dpi);
        }
        self.sync_notch_row();
    }

    /// Whether the resting notch sits in a row with bars along the top (the
    /// top bar, or the taskbar at the top merged with it), and where; then
    /// keeps a gap in that row clear for it.
    fn sync_notch_row(&mut self) {
        let row = self.notch_row_bar();
        let now = row.map(|di| self.dock_ref(di)).filter(|d| d.pinned_open()).map(|d| (d.outer_line(), d.row_depth()));
        if now != self.notch_row {
            self.notch_row = now;
            // (Moves the gap too.)
            self.retarget();
        } else {
            self.sync_notch_gap();
        }
        // The notch over the bars beside it, where it opens out over them.
        if row.is_some() && self.shown {
            unsafe {
                let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
                let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, flags);
            }
        }
    }

    /// The bar the notch shares its row with: the top bar, or the taskbar
    /// at the top when the two are merged.
    fn notch_row_bar(&self) -> Option<usize> {
        if !self.cfg.notch || self.notch_edge() != Edge::Top {
            return None;
        }
        if self.cfg.top_bar_merged() {
            Some(0)
        } else if self.top_bar.is_some() {
            Some(TOP_BAR)
        } else {
            None
        }
    }

    /// Keeps the resting notch's stretch of its row clear (as wide as it is
    /// with music playing, if it's playing now), so the bars beside it stop
    /// short of it.
    fn sync_notch_gap(&mut self) {
        let row = self.notch_row_bar();
        let gap = row.map(|_| {
            let live = self.live_any();
            let (w, _, _) = self.size_of(if live { View::Live } else { View::Idle });
            let ear = if self.cfg.lip() { 0.0 } else { EAR };
            let space = self.cfg.taskbar_gap.max(4.0) * self.dpi;
            let half = ((w / 2.0 + ear) * self.k + space).ceil() as i32;
            let area = self.area;
            let centre = (area.left as f32 + self.cfg.notch_position * (area.right - area.left) as f32).round() as i32;
            (centre - half, centre + half)
        });
        self.dock.set_notch_gap(if row == Some(0) { gap } else { None });
        if let Some(t) = &mut self.top_bar {
            t.set_notch_gap(if row == Some(TOP_BAR) { gap } else { None });
        }
    }

    fn make_screen_dock(&self) -> Option<Dock> {
        self.make_bar(false)
    }

    /// A taskbar for another screen, or the top bar (`top`).
    fn make_bar(&self, top: bool) -> Option<Dock> {
        let class = w!("CascadeWindow");
        let layered = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let hwnd = create_window(class, self.instance, layered).ok()?;
        let Ok(trigger) = create_window(class, self.instance, layered) else {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return None;
        };
        let backdrops = (0..4).filter_map(|_| Backdrop::create(self.instance).ok()).collect();
        if top {
            return Some(Dock::new_top_bar(hwnd, trigger, self.dock.icon_sender(), backdrops));
        }
        Some(Dock::new_secondary(hwnd, trigger, self.dock.icon_sender(), backdrops))
    }

    /// Shows each taskbar unless a fullscreen app is in front on its screen
    /// (or a pop-up from it is open).
    fn show_docks(&mut self) {
        let hide = self.cfg.hide_in_fullscreen;
        let held = self.launcher.open || self.widgets.open || self.quick.open;
        let pop = self.pop;
        let main = !(hide && self.fullscreen) || (held && pop == 0);
        self.dock.set_visible(main);
        if let Some(t) = &mut self.top_bar {
            t.set_visible(!(hide && self.fullscreen) || (held && pop == TOP_BAR));
            // The notch stays over the top bar (and its auto-hide strip), so
            // pushing into the lip still opens the notch.
            if self.shown {
                unsafe {
                    let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
                    let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, flags);
                }
            }
        }
        for (i, d) in self.screens.iter_mut().enumerate() {
            let on = !(hide && d.fullscreen) || (held && pop == i + 1);
            d.set_visible(on);
        }
    }

    fn scan_docks(&mut self) {
        self.dock.scan();
        self.dock.keep_shown();
        if let Some(t) = &mut self.top_bar {
            t.scan();
            t.keep_shown();
        }
        for d in &mut self.screens {
            d.scan();
            d.keep_shown();
        }
        // Show desktop (Win+D) must not take the notch away either.
        unsafe {
            if self.shown && (!IsWindowVisible(self.hwnd).as_bool() || IsIconic(self.hwnd).as_bool()) {
                config::log("notch: it was hidden from outside (Show desktop?); showing it again");
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                self.dirty = true;
            }
        }
    }

    /// Pinning, unpinning or reordering on one taskbar does the same on the others.
    fn sync_pins(&mut self) {
        let from = if self.dock.take_pins_changed() {
            Some(0)
        } else {
            self.screens.iter_mut().position(|d| d.take_pins_changed()).map(|i| i + 1)
        };
        let Some(from) = from else { return };
        let ids = self.dock_ref(from).pinned_ids();
        for (i, d) in std::iter::once(&mut self.dock).chain(self.screens.iter_mut()).enumerate() {
            if i != from {
                d.adopt_pins(&ids);
                d.take_pins_changed();
            }
        }
    }

    fn on_dock_click(&mut self, di: usize, hot: DockHot) {
        match hot {
            DockHot::Start | DockHot::Search => {
                if self.just_closed() {
                    // That click already closed the open menu.
                } else if self.cfg.launcher {
                    self.toggle_launcher();
                } else {
                    shell::open_start_menu();
                }
            }
            // The app in front on the top bar: its menu, as an app's name on a Mac's menu bar.
            DockHot::App(_) if di == TOP_BAR => unsafe {
                let _ = PostMessageW(Some(self.dock_ref(di).hwnd), WM_RBUTTONUP, WPARAM(0), LPARAM(0));
            },
            DockHot::App(i) => self.dock_mut(di).activate(i),
            DockHot::Weather => {
                let q = if self.cfg.weather_location.trim().is_empty() {
                    "weather".to_string()
                } else {
                    format!("weather {}", self.cfg.weather_location.trim())
                };
                let q = q.replace(' ', "+");
                match self.cfg.weather_click.as_str() {
                    "panel" => self.toggle_widgets(),
                    "google" => shell::open(&format!("https://www.google.com/search?q={q}")),
                    "bing" => shell::open(&format!("https://www.bing.com/search?q={q}")),
                    "custom" if !self.cfg.weather_url.trim().is_empty() => {
                        shell::open(&self.cfg.weather_url.trim().replace("{q}", &q))
                    }
                    _ => {}
                }
            }
            DockHot::Tray => self.toggle_flyout(),
            DockHot::TrayIcon(i) => {
                if self.systray.click(i, false) {
                    self.tray_changed();
                }
            }
            DockHot::Chip(dock::Chip::Desktops) => self.toggle_task_view(),
            DockHot::Chip(dock::Chip::Lang) => {
                if let Some(name) = crate::lang::next() {
                    self.notify(name, theme::accent(), false);
                }
                self.dock_mut(di).dirty = true;
            }
            DockHot::Widgets | DockHot::Chip(_) => self.toggle_widgets(),
            DockHot::MusicToggle => self.toggle_play(),
            DockHot::Status => self.on_status_click(),
            // Notifications live in the widgets panel now.
            DockHot::Clock => self.toggle_widgets(),
        }
    }

    /// The taskbar's network / volume / battery icons: the notch's Controls,
    /// or Windows' quick settings when there's no notch to open.
    fn on_status_click(&mut self) {
        if self.just_closed() {
            return; // that click already closed the notch
        }
        // (As the shell there are no Windows quick settings to open instead.)
        let windows = self.cfg.status_click != "notch" && !shellmode::active();
        if windows || !self.open_controls() {
            shell::open("ms-actioncenter:controlcenter/&showFooter=true");
        }
    }

    /// Opens the notch on its Controls; with the notch turned off it comes
    /// down for them alone. False if it can't show (a fullscreen app).
    fn open_controls(&mut self) -> bool {
        if !self.shown && !self.cfg.notch {
            self.summoned = true;
            self.retarget();
        }
        if !self.shown {
            self.summoned = false;
            return false;
        }
        self.expanded = true;
        self.expand_pending = false;
        self.pinned = true;
        self.mode = Mode::Controls;
        self.read_mixer();
        self.tab.snap(1.0);
        self.hovered = None;
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_EXPAND);
            // Moving onto the notch cancels this; leaving it starts the usual
            // collapse delay.
            SetTimer(Some(self.hwnd), TIMER_COLLAPSE, PINNED_MS, None);
        }
        self.retarget();
        true
    }

    /// Redraws the taskbar clock at the start of each minute (and not more).
    fn arm_clock(&mut self) {
        unsafe {
            if self.cfg.dock && (self.cfg.show_clock || self.cfg.show_status) {
                let t = GetLocalTime();
                let ms = (60 - t.wSecond as u32) * 1000 - t.wMilliseconds as u32 + 20;
                SetTimer(Some(self.dock.hwnd), TIMER_CLOCK, ms.max(100), None);
            } else {
                let _ = KillTimer(Some(self.dock.hwnd), TIMER_CLOCK);
            }
        }
    }

    /// Alt+Tab: 0 next, 1 previous, 2 Alt released, 3 cancelled, 4 up a
    /// row, 5 down a row.
    fn on_switch(&mut self, op: usize) {
        if !self.cfg.alt_tab {
            return;
        }
        match op {
            0 | 1 => {
                if !self.switcher.active {
                    if !self.switcher.begin(self.dpi, self.monitor) {
                        return;
                    }
                    // The panel appears after a moment, so a quick flip between
                    // two windows never flashes it. The timer also guards
                    // against a missed Alt release.
                    unsafe {
                        SetTimer(Some(self.hwnd), TIMER_SWITCH, 100, None);
                    }
                }
                self.switcher.step(op == 1);
            }
            2 => self.finish_switch(),
            4 | 5 => {
                if self.switcher.active {
                    self.switcher.step_row(op == 4);
                }
            }
            _ => {
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), TIMER_SWITCH);
                }
                self.switcher.hide();
            }
        }
    }

    fn finish_switch(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_SWITCH);
        }
        if let Some(h) = self.switcher.commit() {
            dock::focus_window_from(h, self.button_of(h));
        }
    }

    fn handle_switcher(&mut self, m: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        // Fading out after a pick: it's done with input.
        if self.switcher.closing() {
            return None;
        }
        match m {
            WM_MOUSEMOVE => {
                let (x, y) = lparam_xy(lp);
                self.switcher.on_move(x, y);
            }
            WM_MOUSELEAVE => self.switcher.on_leave(),
            // Task View: clicking anywhere else closes it.
            WM_ACTIVATE if self.switcher.view => {
                if wp.0 & 0xFFFF == 0 {
                    self.switcher.hide();
                }
                return None;
            }
            WM_KEYDOWN | WM_SYSKEYDOWN if self.switcher.view => {
                if let Some(a) = self.switcher.on_key_view(wp.0 as u16) {
                    self.run_view(a);
                }
            }
            // A press on a card may turn into a drag to a desktop: the mouse is
            // kept until the button comes up, wherever the pointer goes.
            WM_LBUTTONDOWN if self.switcher.view => {
                let (x, y) = lparam_xy(lp);
                if self.switcher.on_down(x, y) {
                    unsafe {
                        SetCapture(self.switcher.overlay);
                    }
                }
            }
            WM_CAPTURECHANGED if self.switcher.view => self.switcher.cancel_drag(),
            WM_LBUTTONUP if self.switcher.view => {
                let (x, y) = lparam_xy(lp);
                let action = self.switcher.on_up_view(x, y);
                unsafe {
                    let _ = ReleaseCapture();
                }
                match action {
                    Some(crate::switcher::ViewAction::MoveWindow(h, i)) => self.move_to_desktop(h, i),
                    Some(a) => self.run_view(a),
                    None => {}
                }
            }
            WM_LBUTTONUP => {
                let (x, y) = lparam_xy(lp);
                if let Some(h) = self.switcher.on_click(x, y) {
                    unsafe {
                        let _ = KillTimer(Some(self.hwnd), TIMER_SWITCH);
                    }
                    dock::focus_window_from(h, self.button_of(h));
                }
            }
            _ => return None,
        }
        Some(LRESULT(0))
    }

    /// Win+Tab: Task View on the screen the pointer is on.
    fn toggle_task_view(&mut self) {
        if self.switcher.view {
            self.switcher.hide_zoom(None);
            return;
        }
        let d = self.dock_ref(self.dock_under_cursor());
        let (k, monitor) = (d.k(), d.monitor());
        let (k, monitor) = if monitor.right > monitor.left { (k, monitor) } else { (self.dpi, self.monitor) };
        self.preview.hide();
        self.launcher.hide();
        self.desks = desktops::read();
        self.switcher.begin_view(k, monitor, self.desks.clone());
        desktops::spawn_windows(monitor);
    }

    /// A window card was dropped on a desktop in Task View. Windows has to be
    /// asked (and Explorer might take a moment), so it's asked off this
    /// thread; `msg::WINDOW_MOVED` says how it went. Task View stays open.
    fn move_to_desktop(&mut self, window: HWND, desktop: usize) {
        let window = window.0 as isize;
        std::thread::spawn(move || {
            use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
            let moved = unsafe {
                let inited = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
                let moved = desktops::move_window(HWND(window as *mut _), desktop);
                if inited {
                    CoUninitialize();
                }
                moved
            };
            msg::post(msg::WINDOW_MOVED, moved as usize, window);
        });
    }

    fn run_view(&mut self, action: crate::switcher::ViewAction) {
        use crate::switcher::ViewAction;
        // Making or closing a desktop leaves Task View up, to show it.
        // Picking a window or leaving flies the windows back (the zoom).
        match action {
            ViewAction::Focus(h) => self.switcher.hide_zoom(Some(h)),
            ViewAction::Close => self.switcher.hide_zoom(None),
            ViewAction::NewDesktop | ViewAction::CloseDesktop(_) => {}
            _ => self.switcher.hide(),
        }
        match action {
            ViewAction::MoveWindow(..) => {}
            ViewAction::Focus(h) => dock::focus_window_from(h, self.button_of(h)),
            ViewAction::Desktop(i) => desktops::switch(self.desks.current, i),
            // Windows jumps into a new desktop; stay on this one.
            ViewAction::NewDesktop => desktops::create(self.desks.current),
            // Task View stays up while it closes, showing the strip shrink.
            ViewAction::CloseDesktop(i) => desktops::close(self.desks.current, i),
            ViewAction::Close => {}
        }
    }

    /// The desktops changed (one added, closed, renamed or switched to).
    fn on_desktops(&mut self) {
        let desks = desktops::read();
        if desks != self.desks {
            // A switch (not a rename, a new or a closed desktop) shows the
            // pop-up, unless Task View is up showing them already.
            if self.cfg.desktop_osd
                && desks.current != self.desks.current
                && desks.names.len() == self.desks.names.len()
                && !self.switcher.view
            {
                let d = self.dock_ref(self.dock_under_cursor());
                let (k, monitor) = (d.k(), d.monitor());
                let (k, monitor) = if monitor.right > monitor.left { (k, monitor) } else { (self.dpi, self.monitor) };
                let (anchor, from) = self.pop_anchor(shell::work_area_of(monitor));
                self.deskosd.switched(&self.desks, &desks, anchor, k, from / k.max(0.1));
            }
            self.desks = desks;
            self.dock.dirty = true;
            self.switcher.set_desktops(self.desks.clone());
        }
        // Cascade's own desktops hide and show windows: the taskbars look
        // again once that has happened, and minimised ones shown again go off the screen.
        if shellmode::active() {
            unsafe {
                SetTimer(Some(self.hwnd), TIMER_PARK, 150, None);
            }
        }
        if shellmode::active() && self.cfg.dock {
            unsafe {
                SetTimer(Some(self.dock.hwnd), TIMER_SCAN, 80, None);
                SetTimer(Some(self.dock.hwnd), TIMER_SCAN2, 700, None);
            }
        }
    }

    fn toggle_play(&mut self) {
        // Flip right away; the real state follows from the player.
        if let Some(m) = &mut self.media {
            m.position = m.position_now();
            m.stamp = Instant::now();
            m.playing = !m.playing;
        }
        let _ = self.media_tx.send(MediaCmd::PlayPause);
        self.dock.dirty = true;
        self.widgets.dirty = true;
    }

    // ------------------------------------------------------ scenes --

    fn scenes_start(&mut self) {
        // Restarted by itself (an update), not started with the PC?
        let again = std::env::args().any(|a| a == "--updated");
        self.scenes = crate::scenes::Live::load(again);
        if !again {
            crate::scenes::watch::tell(|t| t.started = Some(Instant::now()));
        }
        self.scenes_edited();
    }

    /// The watcher looked at what the scenes ask about.
    fn scenes_saw(&mut self, facts: &crate::scenes::Facts) {
        let list = crate::scenes::list();
        self.scenes_do(|e, now, read| e.step(&list, facts, now, read));
        if self.scenes.engine.waiting() {
            crate::scenes::watch::again();
        }
    }

    /// The scenes were changed in Settings (or read for the first time).
    fn scenes_edited(&mut self) {
        let list = crate::scenes::list();
        self.scenes_do(|e, now, read| e.sync(&list, now, read));
        crate::scenes::watch::follow(&list);
    }

    /// Turns scene `id` on or off by hand (`scenes::ON`, `OFF` or `FLIP`).
    fn scene_turn(&mut self, id: u32, what: usize) {
        let list = crate::scenes::list();
        let Some(s) = list.iter().find(|s| s.id == id) else { return };
        let on = match what {
            crate::scenes::ON => true,
            crate::scenes::OFF => false,
            _ => !self.scenes.engine.is_on(id),
        };
        self.scenes_do(|e, now, read| e.turn(s, on, now, read));
    }

    /// Something was picked for the scene being edited in Settings.
    fn scene_picked(&mut self, scene: crate::scenes::Scene) {
        let cfg = &self.cfg;
        if let Some(s) = self.settings.as_mut() {
            s.scene_picked(scene, &|k: &str| setting_value(cfg, k));
        }
    }

    /// The calendar's events, for scenes that go by them.
    fn scenes_calendar(&self) {
        let events = self.events.iter().filter(|e| !e.all_day).map(|e| (e.start, e.end)).collect();
        crate::scenes::watch::tell(|t| t.events = events);
    }

    /// Runs `f` on the scenes that are on, and does what it says.
    fn scenes_do(
        &mut self,
        f: impl FnOnce(&mut crate::scenes::Engine, i64, crate::scenes::engine::Read) -> Vec<crate::scenes::engine::Op>,
    ) {
        use crate::scenes::engine::Op;
        use crate::scenes::{act, model};
        let mut live = std::mem::take(&mut self.scenes);
        let ops = {
            let cfg = &self.cfg;
            let read = |slot: &str| -> Option<String> {
                let v = act::value(slot).or_else(|| model::settable(slot).map(|k| setting_value(cfg, k)))?;
                (!v.is_empty()).then_some(v)
            };
            f(&mut live.engine, crate::clockdata::now_ms() / 1000, &read)
        };
        live.keep();
        self.scenes = live;
        if ops.is_empty() {
            return;
        }
        // Cascade's own settings go together, so they're read again once.
        let mut own: Vec<(&'static str, String)> = Vec::new();
        for op in ops {
            match op {
                Op::Set(slot, v) => {
                    config::log(&format!("scenes: {slot} = {v}"));
                    match model::settable(&slot) {
                        Some(k) if k.starts_with("win_") => self.apply_change(Change::Set(k, v)),
                        Some(k) => own.push((k, v)),
                        None => act::set(&slot, &v),
                    }
                }
                Op::Run(d) => self.scene_run(d),
                Op::Say(name, on) => {
                    config::log(&format!("scenes: {name} is {}", if on { "on" } else { "off" }));
                    self.notify(format!("{name} is {}", if on { "on" } else { "off" }), theme::accent(), false);
                }
            }
        }
        if !own.is_empty() {
            self.apply_change(Change::Many(own));
        }
        if let Some(s) = &self.settings {
            s.invalidate();
        }
    }

    /// Something a scene does once.
    fn scene_run(&mut self, d: crate::scenes::model::Do) {
        use crate::scenes::model::Do;
        config::log(&format!("scenes: {}", d.short()));
        match d {
            Do::Open { what, .. } => shell::open(&what),
            Do::Web { url } => {
                let url = url.trim();
                if !url.is_empty() {
                    // Only as a web page, whatever was typed.
                    let web = url.starts_with("https://") || url.starts_with("http://");
                    shell::open(&if web { url.to_string() } else { format!("https://{url}") });
                }
            }
            Do::Close { app, .. } => crate::scenes::act::close(&app),
            Do::Media { play } => {
                if self.media.is_some() && self.playing() != play {
                    self.toggle_play();
                }
            }
            Do::Focus { on } => {
                if self.pomo.running() != on {
                    self.pomo_toggle();
                }
            }
            Do::Say { text } => {
                if !text.trim().is_empty() {
                    self.notify(text, theme::accent(), false);
                }
            }
            Do::Pc { what } => crate::scenes::act::pc(what),
            // Changes, not things done once (`Do::slots`).
            Do::Set { .. } | Do::Output { .. } | Do::Wallpaper { .. } | Do::Layout { .. } | Do::Screen { .. } => {}
        }
    }

    /// The focus timer's play / pause (the notch's and the Timers card's).
    fn pomo_toggle(&mut self) {
        self.pomo.toggle();
        self.share_focus();
        unsafe {
            if self.pomo.running() {
                SetTimer(Some(self.hwnd), TIMER_POMODORO, 1000, None);
            } else {
                let _ = KillTimer(Some(self.hwnd), TIMER_POMODORO);
            }
        }
        // Starting a focus session starts the music, if asked to.
        if self.cfg.link_focus_music && self.pomo.running() && self.pomo.focus && !self.playing() && self.media.is_some()
        {
            self.toggle_play();
        }
        self.dirty = true;
        self.widgets.dirty = true;
    }

    fn pomo_reset(&mut self) {
        self.pomo.reset();
        self.share_focus();
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_POMODORO);
        }
        self.dirty = true;
        self.widgets.dirty = true;
    }

    fn pomo_skip(&mut self) {
        self.pomo.skip();
        self.share_focus();
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_POMODORO);
        }
        self.dirty = true;
        self.widgets.dirty = true;
    }

    /// The focus timer as it is now, written for Clock's Focus page.
    fn share_focus(&self) {
        let on = self.pomo.running() && self.pomo.focus;
        crate::scenes::watch::tell(|t| t.focus = on);
        let now = crate::clockdata::now_ms();
        let left = self.pomo.remaining().as_millis() as u64;
        crate::clockdata::write_focus(&crate::clockdata::Focus {
            focus: self.pomo.focus,
            ends_at: self.pomo.running().then_some(now + left as i64),
            left_ms: left,
            focus_ms: self.pomo.focus_len.as_millis() as u64,
            break_ms: self.pomo.break_len.as_millis() as u64,
        });
    }

    /// Clock asked (`msg::CLOCK`): read clock.json again, or play, reset or
    /// skip the focus timer from its Focus page.
    fn on_clock_msg(&mut self, what: usize) {
        match what {
            crate::clockdata::POKE_FOCUS_TOGGLE => self.pomo_toggle(),
            crate::clockdata::POKE_FOCUS_RESET => self.pomo_reset(),
            crate::clockdata::POKE_FOCUS_SKIP => self.pomo_skip(),
            _ => {
                self.clock.reload();
                self.clock_tick();
            }
        }
    }

    /// A look at Clock's alarms and timers: what's due rings (the notch's
    /// ring pop-up, or held in Quiet hours), a dismissed ring goes away, the
    /// resting notch's line and the Timer card follow.
    fn clock_tick(&mut self) {
        use crate::clockhost::Event;
        let events = self.clock.poll(self.quiet());
        for e in events {
            match e {
                Event::Ring { title } => {
                    if self.clock.hushed {
                        crate::notifications::add_own("Clock", &title, "Rang silently during Quiet hours", "");
                        self.hold_line(title);
                    } else {
                        self.show_ring();
                    }
                }
                Event::Quiet => {
                    if self.peek == Some(PeekKind::Ring) {
                        self.peek = None;
                        self.cap_peek = false;
                        self.ring_hot = None;
                        unsafe {
                            let _ = KillTimer(Some(self.hwnd), TIMER_PEEK);
                        }
                        self.retarget();
                    }
                }
                Event::Missed(title) => {
                    crate::notifications::add_own("Clock", &format!("Missed: {title}"), "Nobody dismissed it", "");
                    if self.clock.ring().is_none() && self.peek == Some(PeekKind::Ring) {
                        self.peek = None;
                        self.cap_peek = false;
                        self.retarget();
                    }
                }
            }
        }
        let line = self.clock.live();
        let changed = line.is_some() != self.clock_line.is_some();
        self.clock_line = line;
        if changed {
            self.retarget();
        } else if self.clock_line.is_some() && self.view == View::Live {
            self.dirty = true;
        }
        let now = crate::clockdata::now_ms();
        let had = self.quick_timer.is_some();
        self.quick_timer =
            self.clock.data.front_timer(now).map(|t| QuickTimer::view(t.total_ms, t.left(now), t.running()));
        if self.widgets.open && (had || self.quick_timer.is_some()) {
            self.widgets.dirty = true;
        }
        let ms = if self.clock.busy() || self.clock_line.is_some() { 1000 } else { 5000 };
        unsafe {
            SetTimer(Some(self.hwnd), TIMER_ALARMS, ms, None);
        }
    }

    /// The Timer card's buttons act on Clock's front timer.
    fn front_timer(&mut self, f: impl FnOnce(&mut crate::clockdata::Data, u64, i64)) {
        let now = crate::clockdata::now_ms();
        let Some(id) = self.clock.data.front_timer(now).map(|t| t.id) else { return };
        self.clock.change(|d| f(d, id, now));
        self.clock_tick();
    }

    /// Something of Clock's rings: the notch's ring pop-up, over a game in
    /// fullscreen too and with the notch turned off (it was asked for). With
    /// no notch at all, Clock opens and rings in its window.
    fn show_ring(&mut self) {
        self.ring_hot = None;
        self.cap_peek = true;
        self.retarget();
        if !self.shown {
            self.cap_peek = false;
            crate::appwin::launch(&["--clock"]);
            return;
        }
        if self.fullscreen {
            unsafe {
                let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
            self.notch_backdrop.restack(self.hwnd);
        }
        self.show_peek(PeekKind::Ring);
    }

    /// The ring pop-up's chips, Snooze (or Restart) and Dismiss: (x, width)
    /// each, x in the notch's drawing units.
    fn ring_chips(&self) -> [(f32, f32); 2] {
        let (tw, _, _) = self.size_of(View::Peek);
        let f = &self.gfx.fonts;
        let first = if self.clock.ring().is_some_and(|r| r.alarm) { "Snooze" } else { "Restart" };
        let w1 = self.gfx.measure(first, &f.small) + 24.0;
        let w2 = self.gfx.measure("Dismiss", &f.small) + 24.0;
        let x2 = self.origin + tw - 12.0 - w2;
        [(x2 - 8.0 - w1, w1), (x2, w2)]
    }

    /// Which ring chip is at `x` (window pixels).
    fn ring_chip_at(&self, x: i32) -> Option<u8> {
        let lx = x as f32 / self.k;
        self.ring_chips().iter().position(|(cx, w)| lx >= *cx && lx < cx + w).map(|i| i as u8)
    }

    fn draw_ring_peek(&self, p: &Painter, alpha: f32) {
        let Some(r) = self.clock.ring() else { return };
        let (_, th, _) = self.size_of(View::Peek);
        let fonts = &self.gfx.fonts;
        let (ox, cy) = (self.origin, th / 2.0);
        let x = ox + 22.0;
        let c = theme::accent().alpha(alpha);
        // A gentle pulse while it rings.
        let since = (crate::clockdata::now_ms() - r.since).max(0) as f32 / 1000.0;
        let pulse = 0.65 + 0.35 * (since * std::f32::consts::TAU * 0.8).cos().abs();
        let glyph = if r.alarm { 0xEA8F } else { 0xE916 };
        fluent(p, fonts, glyph, x, cy, 16.0, c.alpha(alpha * pulse), || p.stroke_circle(x, cy, 6.5, c, 1.8));
        let title = self.clock.data.ring_title(r, crate::clockdata::h24(&self.clock.data.settings));
        let [(x1, w1), (x2, w2)] = self.ring_chips();
        p.text(&title, &fonts.label, ox + 36.0, 0.0, x1 - 8.0 - (ox + 36.0), th, Align::Left, Color::white(0.95 * alpha));
        let ch = 24.0;
        let first = if r.alarm { "Snooze" } else { "Restart" };
        let soft = Color::white(if self.ring_hot == Some(0) { 0.26 } else { 0.16 } * alpha);
        p.rrect(x1, cy - ch / 2.0, w1, ch, ch / 2.0, soft);
        p.text(first, &fonts.small, x1, cy - ch / 2.0, w1, ch, Align::Center, Color::white(alpha));
        let bg = if self.ring_hot == Some(1) { theme::accent_hover() } else { theme::accent() };
        p.rrect(x2, cy - ch / 2.0, w2, ch, ch / 2.0, bg.alpha(alpha));
        p.text("Dismiss", &fonts.small, x2, cy - ch / 2.0, w2, ch, Align::Center, Color::white(alpha));
    }

    /// A calendar event just started: what the cross-widget links in
    /// Settings ask for (each off unless turned on).
    fn on_meeting_start(&mut self) {
        if self.cfg.link_meeting_music && self.playing() {
            self.toggle_play();
        }
        if self.cfg.link_meeting_focus && self.pomo.running() {
            self.pomo_toggle();
        }
    }

    fn toggle_widgets(&mut self) {
        if self.just_closed() {
            return;
        }
        if self.widgets.open {
            self.widgets.hide();
            return;
        }
        self.preview.hide();
        self.pop = self.dock_under_cursor();
        self.dock_held = true;
        self.pd_mut().set_held(true);
        let d = self.pd();
        let k = d.k();
        // Off the bar's far end (its right, or the bottom of an upright one).
        let anchor = d.anchor(crate::edges::Along::End(d.bar_end()), 8.0);
        let max_h = if anchor.edge.side() {
            // Beside an upright taskbar it can be as tall as the screen.
            let m = anchor.bounds;
            m.bottom - m.top - (16.0 * k) as i32
        } else {
            anchor.room() - (8.0 * k) as i32
        };
        let notifications = self.cfg.widgets_notifications;
        let (panel, columns, height) = (&self.cfg.widgets_panel, self.cfg.widgets_columns, self.cfg.widgets_height);
        let clocks = &self.cfg.world_clocks;
        self.widgets.set_motion(self.cfg.animations && crate::snapanim::windows_animates());
        self.widgets.show(panel, &self.cfg.widgets_style, clocks, notifications, columns, height, anchor, max_h, k);
        self.feed_widgets(notifications);
    }

    /// Starts reading what the widgets panel's cards show: when it opens,
    /// and again when a card is added in edit mode.
    fn feed_widgets(&mut self, notifications: bool) {
        // Only what the cards shown need, once, on a thread of its own.
        crate::panelinfo::read(self.widgets.needs());
        if self.widgets.ticks() {
            unsafe {
                SetTimer(Some(self.hwnd), TIMER_WIDGETS, 1000, None);
            }
        }
        // The Clipboard card: read the history once the panel is in front
        // (Windows only hands it to the app in front).
        if self.widgets.shows_clipboard() {
            let _ = self.clip_tx.send(ClipCmd::Refresh);
        }
        self.arm_stats();
        // The Phone card lists the phone's notifications, so it reads them too.
        if notifications || self.widgets.shows_phone() {
            // Read now, then every few seconds while the panel stays open.
            let _ = self.notif_tx.send(NotifCmd::Refresh);
            unsafe {
                SetTimer(Some(self.hwnd), TIMER_NOTIFS, 3000, None);
            }
        }
    }

    fn handle_widgets(&mut self, m: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        match m {
            WM_KEYDOWN => {
                if wp.0 == 0x1B && !self.widgets.on_escape() {
                    // Escape with no edit mode or Add widget sheet to back
                    // out of closes the panel.
                    self.widgets.hide();
                }
            }
            WM_ACTIVATE => {
                if wp.0 & 0xFFFF == 0 {
                    self.widgets.hide();
                }
                return None;
            }
            WM_MOUSEMOVE => {
                let (x, y) = lparam_xy(lp);
                self.widgets.on_move(x, y);
            }
            WM_MOUSELEAVE => self.widgets.on_leave(),
            WM_MOUSEWHEEL => {
                // Screen coordinates: the panel's own, for the card under it.
                let (x, y) = lparam_xy(lp);
                let mut at = POINT { x, y };
                unsafe {
                    let _ = ScreenToClient(self.widgets.hwnd, &mut at);
                }
                self.widgets.on_wheel(at.x, at.y, ((wp.0 >> 16) & 0xFFFF) as u16 as i16);
            }
            WM_LBUTTONDOWN => {
                // A card may be picked up here and carried to a new place.
                let (x, y) = lparam_xy(lp);
                if self.widgets.on_down(x, y) {
                    unsafe {
                        let _ = SetCapture(self.widgets.hwnd);
                    }
                }
            }
            WM_LBUTTONUP => {
                unsafe {
                    let _ = ReleaseCapture();
                }
                let (x, y) = lparam_xy(lp);
                self.widgets.on_move(x, y);
                let carried = self.widgets.carrying();
                // A card's corner let go: its new size is kept.
                if let Some(style) = self.widgets.finish_resize() {
                    self.apply_change(Change::Many(vec![("widgets_style", style)]));
                }
                // The panel's own corner let go: its columns and height are kept.
                if let Some((columns, height)) = self.widgets.finish_panel_resize() {
                    self.apply_change(Change::Many(vec![
                        ("widgets_columns", columns.to_string()),
                        ("widgets_height", height.to_string()),
                    ]));
                    if let Some(s) = &mut self.settings {
                        let cfg = &self.cfg;
                        s.sync_edits(&|k: &str| setting_value(cfg, k));
                    }
                }
                // Put down: the new order is kept.
                if let Some(order) = self.widgets.on_up() {
                    self.apply_change(Change::Many(vec![("widgets_panel", order)]));
                    if let Some(s) = &mut self.settings {
                        let cfg = &self.cfg;
                        s.sync_edits(&|k: &str| setting_value(cfg, k));
                    }
                }
                if carried {
                    return Some(LRESULT(0));
                }
                match self.widgets.on_click(x, y) {
                    Some(widgets::Action::Style(style)) => {
                        self.apply_change(Change::Many(vec![("widgets_style", style)]));
                    }
                    Some(widgets::Action::Cards(order, notifications)) => {
                        // Added or removed in edit mode: kept, and what a new
                        // card shows starts being read.
                        let mut values = vec![("widgets_panel", order)];
                        if let Some(on) = notifications {
                            values.push(("widgets_notifications", on.to_string()));
                        }
                        self.apply_change(Change::Many(values));
                        if let Some(s) = &mut self.settings {
                            let cfg = &self.cfg;
                            s.sync_edits(&|k: &str| setting_value(cfg, k));
                        }
                        self.hosts.set_panel(self.widgets.open, self.widgets.package_cards());
                        self.feed_widgets(self.cfg.widgets_notifications);
                    }
                    Some(widgets::Action::Pkg(click)) => match click.resolve(&self.pkg_cards) {
                        Some(widgets::Resolved::Open(url)) => {
                            self.widgets.hide();
                            shell::open(&url);
                        }
                        Some(widgets::Resolved::Tell(id, line)) => self.hosts.tell(&id, &line),
                        Some(widgets::Resolved::Settings(id)) => {
                            self.widgets.hide();
                            crate::packages::open_settings(&id);
                        }
                        None => {}
                    },
                    Some(a) => self.widget_action(a),
                    None => {}
                }
            }
            _ => return None,
        }
        Some(LRESULT(0))
    }

    /// Does what a click on one of the panel's own cards asked for (also
    /// a press on one shown elsewhere, see `builtin_press`).
    fn widget_action(&mut self, action: widgets::Action) {
        match action {
            widgets::Action::Previous => {
                let _ = self.media_tx.send(MediaCmd::Previous);
            }
            widgets::Action::Next => {
                let _ = self.media_tx.send(MediaCmd::Next);
            }
            widgets::Action::PlayPause => self.toggle_play(),
            widgets::Action::Customise => {
                self.widgets.hide();
                self.open_settings();
            }
            widgets::Action::ClearNotifications => {
                self.notifs.items.clear();
                let own = notifications::clear_own();
                for n in &own {
                    self.tell_note(n, Did::Dismiss);
                }
                self.notes_gone(&own.iter().map(|n| n.id).collect::<Vec<_>>());
                let _ = self.notif_tx.send(NotifCmd::Clear);
            }
            widgets::Action::OpenNotification(id) => {
                // Like clicking it in Windows' own list: open the app
                // and the notification goes away. A package's comes back
                // out of the notch, with its buttons, and stays.
                if let Some(n) = self.notifs.items.iter().find(|n| n.id == id && n.from.is_some()).cloned() {
                    self.widgets.hide();
                    self.tell_note(&n, Did::Open);
                    self.show_banner(n);
                    return;
                }
                let aumid = self.notifs.items.iter().find(|n| n.id == id).map(|n| n.aumid.clone());
                let file = self.notifs.items.iter().find(|n| n.id == id).map(|n| n.file.clone());
                self.widgets.hide();
                if notifications::is_own(id) {
                    // Cascade's own (a saved snip or recording): open the file.
                    if let Some(f) = file.filter(|f| !f.is_empty()) {
                        shell::open(&f);
                    }
                    self.notifs.items.retain(|n| n.id != id);
                    notifications::remove_own(id);
                    return;
                }
                match aumid.filter(|a| !a.is_empty()) {
                    Some(a) => {
                        // The Snipping Tool's own notification opens the new
                        // screenshot in the editor; other apps just open.
                        let snip = a.contains("ScreenSketch").then(shell::recent_screenshot).flatten();
                        match snip {
                            Some(file) => shell::open(&format!(
                                "ms-screensketch:edit?source={}&isTemporary=false",
                                shell::uri_escape(&file.to_string_lossy())
                            )),
                            None => shell::open(&format!("shell:AppsFolder\\{a}")),
                        }
                        self.notifs.items.retain(|n| n.id != id);
                        let _ = self.notif_tx.send(NotifCmd::Remove(id));
                    }
                    None => shell::open("ms-actioncenter:"),
                }
            }
            widgets::Action::RemoveNotification(id) => {
                if let Some(n) = self.notifs.items.iter().find(|n| n.id == id && n.from.is_some()).cloned() {
                    self.tell_note(&n, Did::Dismiss);
                    notifications::remove_own(id);
                    self.notes_gone(&[id]);
                    self.widgets.hovered_clear();
                    return;
                }
                // Gone right away; the next read confirms it.
                self.notifs.items.retain(|n| n.id != id);
                self.widgets.hovered_clear();
                if notifications::is_own(id) {
                    notifications::remove_own(id);
                } else {
                    let _ = self.notif_tx.send(NotifCmd::Remove(id));
                }
            }
            widgets::Action::NotificationSettings => {
                self.widgets.hide();
                shell::open("ms-settings:privacy-notifications");
            }
            widgets::Action::OpenPhoneLink => {
                self.widgets.hide();
                shell::open("shell:AppsFolder\\Microsoft.YourPhone_8wekyb3d8bbwe!App");
            }
            widgets::Action::CopyClip(i) => {
                // Back on the clipboard; nothing is pasted anywhere.
                if let Some(item) = self.widget_clips.items.get(i) {
                    self.clip_target = HWND::default();
                    self.widgets.set_copied(Some(item.id.clone()));
                    let _ = self.clip_tx.send(ClipCmd::Paste(item.id.clone()));
                }
            }
            widgets::Action::ClearClips => {
                self.widget_clips.items.clear();
                let _ = self.clip_tx.send(ClipCmd::Clear);
            }
            widgets::Action::TaskManager => {
                self.widgets.hide();
                shell::open("taskmgr.exe");
            }
            widgets::Action::PomoToggle => self.pomo_toggle(),
            widgets::Action::PomoReset => self.pomo_reset(),
            widgets::Action::PomoSkip => self.pomo_skip(),
            widgets::Action::QuickStart(minutes) => {
                let now = crate::clockdata::now_ms();
                self.clock.change(|d| {
                    let mut t = crate::clockdata::Timer::new("", minutes as u64 * 60_000);
                    t.quick = true;
                    t.start(now);
                    d.timers.push(t);
                });
                self.clock_tick();
            }
            widgets::Action::QuickToggle => self.front_timer(|d, id, now| {
                if d.timer(id).is_some_and(|t| t.done_at.is_some()) {
                    d.snooze(false, id, now);
                } else if let Some(t) = d.timer_mut(id) {
                    t.toggle(now);
                }
            }),
            widgets::Action::QuickMore => self.front_timer(|d, id, now| {
                d.ringing.retain(|r| r.alarm || r.id != id);
                if let Some(t) = d.timer_mut(id) {
                    t.add_minute(now);
                }
            }),
            widgets::Action::QuickCancel => self.front_timer(|d, id, _| d.finish_timer(id)),
            widgets::Action::OpenClock => {
                self.widgets.hide();
                crate::appwin::launch(&["--clock"]);
            }
            widgets::Action::Open(i) => {
                if let Some(target) = self.widgets.open_target(i, &self.panel_info) {
                    self.widgets.hide();
                    shell::open(&target);
                }
            }
            widgets::Action::OpenRecycleBin => {
                self.widgets.hide();
                shell::open("shell:RecycleBinFolder");
            }
            widgets::Action::EmptyRecycleBin => crate::panelinfo::empty_bin(),
            _ => {}
        }
    }

    /// Starts or stops the stats timer: it runs only while a stats widget
    /// is on screen (taskbar chips or the open panel).
    fn arm_stats(&mut self) {
        let chips = ["cpu", "ram", "gpu", "net"].iter().any(|n| self.cfg.placed(n));
        // A package's own screen showing stats (Desk dashboard's phone) counts as on screen.
        // Cascade's own cards shown there tick with it (`share_builtins`).
        let dash = self.hosts.wants_stats() || !self.hosts.builtins_wanted().is_empty();
        let want = (self.cfg.dock && self.dock.shown && chips) || self.widgets.open || dash;
        // GPU and disk load cost a bit more: only when they are shown.
        let pace = want.then(|| {
            let ms = if self.widgets.open || dash { 1000 } else { self.cfg.stats_seconds.max(1) * 1000 };
            (ms, self.cfg.placed("gpu") || self.widgets.open || dash)
        });
        if pace != self.stats_on {
            self.stats_on = pace;
            let cmd = match pace {
                Some((ms, counters)) => StatsCmd::Start { every: Duration::from_millis(ms as u64), counters },
                None => StatsCmd::Stop,
            };
            let _ = self.stats_tx.send(cmd);
        }
    }

    /// A reading from the stats thread.
    fn on_stats(&mut self, readings: Readings) {
        if self.stats_on.is_none() {
            return; // one still on its way when the reader was stopped
        }
        let before = self.sysmon.signature();
        self.sysmon = readings;
        // Only the card picked in Settings (`gpu_cards`), on the taskbar and in the panel.
        self.gpu_first = 0;
        if let Some(n) = self.cfg.gpu_cards.parse::<usize>().ok().filter(|&n| n >= 1) {
            if self.sysmon.keep_gpu(n - 1) {
                self.gpu_first = n - 1;
            }
        }
        if self.sysmon.signature() != before {
            self.dock.dirty = true;
        }
        if self.widgets.open {
            self.widgets.dirty = true;
        }
        sysmon::remember_gpus(&self.sysmon.gpus);
        self.hosts.stats(&self.sysmon);
        self.share_builtins();
    }

    /// Cascade's own cards that a package shows elsewhere (Desk dashboard's
    /// phone), as they are now: only those it watches while showing, and
    /// only sent when they changed. Runs each second with the stats.
    fn share_builtins(&mut self) {
        let wanted = self.hosts.builtins_wanted();
        if wanted.is_empty() {
            self.dash_tick = 0;
            return;
        }
        let has = |n: &str| wanted.contains(&n);
        // The slower things are read every few seconds (and right away).
        if self.dash_tick.is_multiple_of(5) {
            crate::panelinfo::read(crate::panelinfo::Needs {
                bin: has("recycle"),
                files: has("files"),
                drives: has("storage"),
                battery: false,
            });
            if has("clipboard") {
                let _ = self.clip_tx.send(ClipCmd::Refresh);
            }
        }
        if self.dash_tick.is_multiple_of(3) && (has("notifications") || has("phone")) {
            let _ = self.notif_tx.send(NotifCmd::Refresh);
        }
        self.dash_tick = self.dash_tick.wrapping_add(1);
        if self.dash_clocks.0 != self.cfg.world_clocks {
            self.dash_clocks = (self.cfg.world_clocks.clone(), crate::worldclock::clocks(&self.cfg.world_clocks, 6));
        }
        let clocks: Vec<(String, String, String)> = if has("clocks") {
            self.dash_clocks
                .1
                .iter()
                .filter_map(|c| {
                    let t = c.now()?;
                    let secs = t.wHour as i64 * 3600 + t.wMinute as i64 * 60;
                    Some((c.label.clone(), crate::packages::builtin::clock_text(secs), crate::worldclock::difference(&t)))
                })
                .collect()
        } else {
            Vec::new()
        };
        let src = crate::packages::builtin::Src {
            notifs: &self.notifs,
            events: &self.events,
            now: crate::calendar::now(),
            clips: &self.widget_clips,
            pomo: &self.pomo,
            quick: self.quick_timer.as_ref(),
            info: &self.panel_info,
            clocks: &clocks,
        };
        let cards: Vec<_> =
            wanted.iter().filter_map(|n| crate::packages::builtin::card(n, &src).map(|c| (*n, c))).collect();
        for (n, c) in cards {
            self.hosts.builtin(n, c);
        }
    }

    /// A row pressed on one of Cascade's own cards shown elsewhere (see
    /// `share_builtins`): done as the same click on the panel's card.
    fn builtin_press(&mut self, name: &str, action: &str) {
        use widgets::Action as A;
        let (verb, arg) = action.split_once(':').unwrap_or((action, ""));
        let act = match (name, verb) {
            ("notifications", "open") => arg.parse().ok().map(A::OpenNotification),
            ("notifications", "clear") => Some(A::ClearNotifications),
            ("focus", "toggle") => Some(A::PomoToggle),
            ("focus", "reset") => Some(A::PomoReset),
            ("focus", "skip") => Some(A::PomoSkip),
            ("timer", "start") => arg.parse().ok().filter(|m| (1..=24 * 60).contains(m)).map(A::QuickStart),
            ("timer", "toggle") => Some(A::QuickToggle),
            ("timer", "more") => Some(A::QuickMore),
            ("timer", "cancel") => Some(A::QuickCancel),
            ("recycle", "open") => Some(A::OpenRecycleBin),
            ("recycle", "empty") => Some(A::EmptyRecycleBin),
            ("clipboard", "copy") => self.widget_clips.items.iter().position(|c| c.id == arg).map(A::CopyClip),
            ("files", "file") => {
                let path = arg
                    .parse::<usize>()
                    .ok()
                    .and_then(|i| crate::packages::builtin::recent(&self.panel_info).get(i).map(|(f, _)| f.path.clone()));
                if let Some(p) = path {
                    shell::open(&p.to_string_lossy());
                }
                None
            }
            _ => None,
        };
        crate::config::log(&format!("packages: pressed {name} {action} on another screen"));
        if let Some(a) = act {
            self.widget_action(a);
        }
        // The card shows what the press did straight away.
        self.share_builtins();
    }

    /// Tray icons came, went or changed: redraw where they show.
    fn tray_changed(&mut self) {
        self.dock.dirty = true;
        if let Some(t) = &mut self.top_bar {
            t.dirty = true;
        }
        if self.flyout.open {
            self.flyout.refresh(self.systray.overflow());
        }
        self.flyout.dirty = true;
    }

    /// The hidden tray icons, above the ^ button.
    fn toggle_flyout(&mut self) {
        if self.just_closed() {
            return;
        }
        if self.flyout.open {
            self.flyout.hide();
            return;
        }
        let items = self.systray.overflow();
        if items.is_empty() {
            return;
        }
        self.preview.hide();
        // From the ^ button, on the top bar when the tray is up there.
        let d = self.top_bar.as_ref().unwrap_or(&self.dock);
        let anchor = d.anchor(crate::edges::Along::Centre(d.tray_button_at()), 8.0);
        self.flyout.show(items, anchor, self.dpi);
    }

    fn handle_flyout(&mut self, m: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        match m {
            WM_ACTIVATE => {
                // Clicking anywhere else closes it. Not an icon's app taking
                // the focus to open its menu: the flyout stays under the menu
                // (the mouse hook closes it on the next click outside, and an
                // app window coming to the front closes it, see
                // `on_win_event`).
                if wp.0 & 0xFFFF == 0 && !self.flyout.just_clicked() {
                    self.flyout.hide();
                }
                return None;
            }
            WM_MOUSEMOVE => {
                let (x, y) = lparam_xy(lp);
                self.flyout.on_move(x, y);
            }
            WM_MOUSELEAVE => self.flyout.on_leave(),
            WM_LBUTTONUP => {
                let (x, y) = lparam_xy(lp);
                self.flyout.on_move(x, y);
                if let Some(i) = self.flyout.hovered() {
                    self.flyout.clicked();
                    if self.systray.click(i, false) {
                        self.tray_changed();
                    }
                }
            }
            _ => return None,
        }
        Some(LRESULT(0))
    }

    /// A Win+key shortcut Cascade took from Windows (see `keyhook`).
    fn on_shortcut(&mut self, key: u8) {
        match key {
            b'X' if self.quick.open => self.quick.hide(),
            b'X' => self.open_quick(true),
            b'N' => self.toggle_widgets(),
            b'A' if self.expanded && self.mode == Mode::Controls => self.on_timer(TIMER_COLLAPSE),
            b'A' => {
                self.open_controls();
            }
            b'\t' => self.toggle_task_view(),
            b'R' => crate::run::open(),
            b'V' => match &mut self.clips {
                Some(c) if c.open => c.hide(),
                _ => self.open_clips(),
            },
            _ => {}
        }
    }

    /// A touchpad gesture (see `gestures`) asked for one of Cascade's parts.
    fn on_gesture(&mut self, what: usize, forward: bool) {
        use crate::gestures::ask;
        match what {
            ask::TASK_VIEW => self.on_shortcut(b'\t'),
            ask::DESKTOP => shellmode::show_desktop(),
            ask::START if self.cfg.launcher => self.toggle_launcher(),
            ask::WIDGETS => self.on_shortcut(b'N'),
            ask::CONTROLS => self.on_shortcut(b'A'),
            ask::DESKTOPS => crate::vdesk::step(forward),
            _ => {}
        }
    }

    /// The Win+X menu, above the Start button (or at the bottom left of the
    /// screen without Cascade's taskbar). `keyboard`: opened with Win+X.
    fn open_quick(&mut self, keyboard: bool) {
        self.preview.hide();
        self.launcher.hide();
        self.flyout.hide();
        self.widgets.hide();
        // (Start and Win+X belong to the taskbar, even from the top bar's screen.)
        self.pop = Some(self.dock_under_cursor()).filter(|&d| d != TOP_BAR).unwrap_or(0);
        let d = self.pd();
        let k = d.k();
        let gap = (8.0 * k) as i32;
        let anchor = if self.cfg.dock && d.visible() {
            d.anchor(crate::edges::Along::Start(d.start_at()), 8.0)
        } else {
            let work = shell::work_area();
            crate::edges::Anchor::above(crate::edges::Along::Start(work.left + gap), work.bottom - gap, self.monitor)
        };
        let laptop = battery().is_some();
        self.quick.show(anchor, laptop, keyboard, k);
    }

    /// The Win+V menu, by the text cursor in the app in front (or the pointer
    /// when the app doesn't say where its cursor is).
    fn open_clips(&mut self) {
        let fg = unsafe { GetForegroundWindow() };
        if self.clips.as_ref().is_none_or(|c| c.hwnd != fg) {
            self.clip_target = fg;
        }
        if self.clips.is_none() {
            let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW;
            let (Ok(hwnd), Ok(backdrop)) =
                (create_window(w!("CascadeWindow"), self.instance, ex), Backdrop::create(self.instance))
            else {
                return;
            };
            let mut menu = ClipMenu::new(hwnd, backdrop);
            menu.configure(self.cfg.acrylic, self.cfg.taskbar_opacity, self.cfg.corner_radius());
            self.clips = Some(menu);
        }
        let at = clipboard::caret().unwrap_or_else(|| {
            let mut p = POINT::default();
            unsafe {
                let _ = GetCursorPos(&mut p);
            }
            p
        });
        let bounds = shell::work_area_of(RECT { left: at.x, top: at.y, right: at.x + 1, bottom: at.y + 1 });
        let k = unsafe {
            let mon = MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST);
            let (mut dx, mut dy) = (96u32, 96u32);
            let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            dx.max(48) as f32 / 96.0
        };
        self.preview.hide();
        self.launcher.hide();
        self.quick.hide();
        if let Some(c) = &mut self.clips {
            c.show(at.x, at.y, bounds, k);
        }
        // Read once it's in front: Windows only hands the history to the app in front.
        let _ = self.clip_tx.send(ClipCmd::Refresh);
    }

    fn run_clip(&mut self, action: clipboard::Action) {
        use clipboard::Action;
        let close = |a: &mut Self| {
            if let Some(c) = &mut a.clips {
                c.hide();
            }
        };
        match action {
            Action::Paste(id) => {
                close(self);
                let _ = self.clip_tx.send(ClipCmd::Paste(id));
            }
            Action::Delete(id) => {
                let _ = self.clip_tx.send(ClipCmd::Delete(id));
            }
            Action::Pin(id) => {
                let _ = self.clip_tx.send(ClipCmd::Pin(id));
            }
            Action::Clear => {
                let _ = self.clip_tx.send(ClipCmd::Clear);
            }
            Action::Settings => {
                close(self);
                shell::open("ms-settings:clipboard");
            }
            Action::Windows => {
                close(self);
                shell::win_combo(b'V' as u16);
            }
            Action::Close => close(self),
        }
    }

    fn handle_clips(&mut self, m: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        let c = self.clips.as_mut()?;
        let action = match m {
            WM_ACTIVATE => {
                // Clicking anywhere else closes it.
                if wp.0 & 0xFFFF == 0 {
                    c.hide();
                }
                return None;
            }
            WM_MOUSEMOVE => {
                let (x, y) = lparam_xy(lp);
                c.on_move(x, y);
                None
            }
            WM_MOUSELEAVE => {
                c.on_leave();
                None
            }
            WM_LBUTTONUP => {
                let (x, y) = lparam_xy(lp);
                c.on_click(x, y)
            }
            WM_MOUSEWHEEL => {
                c.on_wheel(((wp.0 >> 16) & 0xFFFF) as u16 as i16);
                None
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => c.on_key(wp.0 as u16),
            _ => return None,
        };
        if let Some(a) = action {
            self.run_clip(a);
        }
        Some(LRESULT(0))
    }

    fn run_quick(&mut self, action: quickmenu::Action) {
        use quickmenu::Action;
        self.quick.hide();
        match action {
            Action::Open(target) => shell::open(target),
            Action::Terminal { admin } => {
                if !shell::launch("wt.exe", "", admin) {
                    shell::launch("powershell.exe", "", admin);
                }
            }
            Action::Search if self.cfg.launcher => self.open_launcher(),
            Action::Search => shell::win_combo(b'S' as u16),
            // As the shell, these two are Cascade's own to do.
            Action::Run if self.cfg.run_box || shellmode::active() => shellmode::run_dialog(),
            Action::Desktop if shellmode::active() => shellmode::show_desktop(),
            // Straight to Windows: through `shell::open`, a shell: link goes to Files.
            Action::Run => shell::open_direct("shell:::{2559a1f3-21d7-11d4-bdaf-00c04f60b9f0}"),
            Action::Desktop => shell::win_combo(b'D' as u16),
            Action::Power(p) => self.power(p),
        }
    }

    /// Lock, sleep, sign out, restart or shut down. Packages that follow the
    /// PC's power (the Desk dashboard's phone) hear of a sleep first: once
    /// Windows starts sleeping it gives them little time.
    fn power(&mut self, p: shell::Power) {
        if p == shell::Power::Sleep {
            self.tell_sleep();
        }
        shell::power(p);
    }

    /// Packages hear the PC is going to sleep, and are given a moment to act
    /// (`power done`). Once: Cascade's own Sleep tells them, then Windows'
    /// notice that it's sleeping comes too.
    fn tell_sleep(&mut self) {
        if self.sleep_told.is_some_and(|t| t.elapsed() < Duration::from_secs(10)) {
            return;
        }
        self.sleep_told = Some(Instant::now());
        self.hosts.power("sleep", Some(Duration::from_millis(1500)));
    }

    fn handle_quick(&mut self, m: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        match m {
            WM_ACTIVATE => {
                // Clicking anywhere else closes it.
                if wp.0 & 0xFFFF == 0 {
                    self.quick.hide();
                }
                return None;
            }
            WM_MOUSEMOVE => {
                let (x, y) = lparam_xy(lp);
                self.quick.on_move(x, y);
            }
            WM_MOUSELEAVE => self.quick.on_leave(),
            WM_LBUTTONUP => {
                let (x, y) = lparam_xy(lp);
                if let Some(a) = self.quick.on_click(x, y) {
                    self.run_quick(a);
                }
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => match self.quick.on_key(wp.0 as u16) {
                quickmenu::Key::Close => self.quick.hide(),
                quickmenu::Key::Run(a) => self.run_quick(a),
                quickmenu::Key::Nothing => {}
            },
            _ => return None,
        }
        Some(LRESULT(0))
    }

    /// A safety net under the taskbar's hover. Windows doesn't always say
    /// the pointer left (a menu or another window took the mouse, or the
    /// taskbar hid or moved from under it), and then an app's name and its
    /// previews would stay up. While something is hovered this looks at what
    /// is really under the pointer every quarter second; off the taskbar and
    /// the previews twice in a row, with no button held, it lets go of them.
    fn check_hover(&mut self, di: usize) {
        let dock = self.dock_ref(di).hwnd;
        let previews = self.preview.visible() && self.preview_dock == di;
        if self.dock_ref(di).hovered.is_none() && !previews {
            self.hover_misses = 0;
            return;
        }
        let under = unsafe {
            let mut p = POINT::default();
            let _ = GetCursorPos(&mut p);
            GetAncestor(WindowFromPoint(p), GA_ROOT)
        };
        let held =
            [VK_LBUTTON, VK_RBUTTON].iter().any(|k| unsafe { GetAsyncKeyState(k.0 as i32) } as u16 & 0x8000 != 0);
        if under == dock || under == self.preview.hwnd || held {
            self.hover_misses = 0;
        } else {
            self.hover_misses += 1;
            if self.hover_misses >= 2 {
                self.hover_misses = 0;
                unsafe {
                    if GetCapture() == dock {
                        let _ = ReleaseCapture();
                    }
                    let _ = KillTimer(Some(dock), TIMER_PREVIEW_SHOW);
                }
                self.dock_mut(di).on_pointer_gone();
                self.save_chips(di);
                if previews {
                    self.preview.hide();
                }
                return;
            }
        }
        unsafe {
            SetTimer(Some(dock), TIMER_HOVER, 250, None);
        }
    }

    /// A widget was dragged to a new place on taskbar `di`: the config keeps it.
    fn save_chips(&mut self, di: usize) {
        let Some((left, right)) = self.dock_mut(di).take_chips() else { return };
        self.apply_change(Change::Many(vec![("taskbar_left", left), ("taskbar_right", right)]));
        // Settings' widget lanes show the new places.
        if let Some(s) = &mut self.settings {
            let cfg = &self.cfg;
            s.sync_edits(&|k: &str| setting_value(cfg, k));
        }
    }

    /// Opens (after a short hover) or retargets the preview for the hovered app.
    fn schedule_preview(&mut self, di: usize) {
        let d = self.dock_ref(di);
        let dock = d.hwnd;
        let has_windows = d.hovered_app().is_some_and(|i| !d.apps[i].windows.is_empty()) && !d.hushed();
        unsafe {
            if has_windows {
                if self.preview_dock != di {
                    let _ = KillTimer(Some(self.dock_ref(self.preview_dock).hwnd), TIMER_PREVIEW_SHOW);
                    self.preview_dock = di;
                }
                let delay = if self.preview.visible() { 1 } else { 450 };
                SetTimer(Some(dock), TIMER_PREVIEW_SHOW, delay, None);
            } else {
                let _ = KillTimer(Some(dock), TIMER_PREVIEW_SHOW);
                if self.preview.visible() {
                    SetTimer(Some(dock), TIMER_PREVIEW_HIDE, 250, None);
                }
            }
        }
    }

    fn show_preview(&mut self) {
        let d = self.dock_ref(self.preview_dock);
        let Some(i) = d.hovered_app().filter(|_| !d.hushed()) else { return };
        let app = &d.apps[i];
        if app.windows.is_empty() {
            return;
        }
        let (id, windows) = (app.id.clone(), app.windows.clone());
        let anchor = d.anchor(crate::edges::Along::Centre(d.app_at(i)), 6.0);
        self.preview.show(&id, &windows, anchor, d.k());
    }

    /// After a rescan, keeps an open preview in sync with the app's windows.
    fn refresh_preview(&mut self) {
        let Some(id) = self.preview.app.clone() else { return };
        let d = self.dock_ref(self.preview_dock);
        match d.apps.iter().position(|a| a.id == id) {
            Some(i) if !d.apps[i].windows.is_empty() => {
                let windows = d.apps[i].windows.clone();
                let anchor = d.anchor(crate::edges::Along::Centre(d.app_at(i)), 6.0);
                self.preview.show(&id, &windows, anchor, d.k());
            }
            _ => self.preview.hide(),
        }
    }

    fn handle_preview(&mut self, m: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        let dock = self.dock_ref(self.preview_dock).hwnd;
        unsafe {
            match m {
                WM_TIMER if wp.0 == preview::TIMER_PEEK => self.preview.on_timer(),
                WM_TIMER if wp.0 == preview::TIMER_MOVE => self.preview.on_move_timer(),
                WM_MOUSEMOVE => {
                    let _ = KillTimer(Some(dock), TIMER_PREVIEW_HIDE);
                    let _ = KillTimer(Some(dock), TIMER_DOCK_HIDE);
                    let (x, y) = lparam_xy(lp);
                    self.preview.on_move(x, y);
                    self.hover_misses = 0;
                    SetTimer(Some(dock), TIMER_HOVER, 250, None);
                }
                WM_MOUSELEAVE => {
                    self.preview.on_leave();
                    SetTimer(Some(dock), TIMER_PREVIEW_HIDE, 300, None);
                    SetTimer(Some(dock), TIMER_DOCK_HIDE, 700, None);
                }
                WM_LBUTTONUP => {
                    let (x, y) = lparam_xy(lp);
                    match self.preview.on_click(x, y) {
                        Some(preview::Action::Focus(w)) => {
                            self.preview.hide();
                            dock::focus_window_from(w, self.button_of(w));
                        }
                        Some(preview::Action::Close(w)) => {
                            let _ = PostMessageW(Some(w), WM_CLOSE, WPARAM(0), LPARAM(0));
                            SetTimer(Some(self.dock.hwnd), TIMER_SCAN, 300, None);
                        }
                        None => {}
                    }
                }
                _ => return None,
            }
        }
        Some(LRESULT(0))
    }

    fn paint(&mut self, hwnd: HWND) -> bool {
        if hwnd == self.preview.hwnd {
            let _ = self.preview.paint(&mut self.gfx);
            return true;
        }
        if let Some(s) = self.settings.as_ref().filter(|s| s.hwnd == hwnd) {
            let cfg = &self.cfg;
            let _ = s.paint(&mut self.gfx, &|k: &str| setting_value(cfg, k), update::current());
            return true;
        }
        false
    }

    // ----------------------------------------------------------- frames --

    fn notch_wants(&self) -> bool {
        self.shown
            && (self.dirty
                || !self.w.settled()
                || !self.h.settled()
                || !self.r.settled()
                || !self.fade.settled()
                || !self.tab.settled()
                || !self.tabs_fade.settled()
                || !self.level.settled()
                // (Bars only the widgets show don't redraw the notch.)
                || ((self.notch_bars || !self.widget_bars) && self.bars_moving()))
    }

    fn bars_moving(&self) -> bool {
        self.bars_fresh || self.bars.iter().any(|b| !b.settled())
    }

    fn wants_frame(&self) -> bool {
        self.notch_wants()
            || (self.widget_bars && self.bars_moving())
            || self.dock.wants_frame()
            || self.screens.iter().any(|d| d.wants_frame())
            || self.top_bar.as_ref().is_some_and(|t| t.wants_frame())
            || self.launcher.wants_frame()
            || self.flyout.wants_frame()
            || self.quick.wants_frame()
            || self.deskosd.wants_frame()
            || self.annotate.as_ref().is_some_and(|a| a.wants_frame())
            || self.banner.as_ref().is_some_and(|b| b.wants_frame())
            || self.autoplay.as_ref().is_some_and(|p| p.wants_frame())
            || self.snapfly.as_ref().is_some_and(|f| f.wants_frame())
            || self.snapstrip.as_ref().is_some_and(|s| s.wants_frame())
            || self.emoji.as_ref().is_some_and(|e| e.wants_frame())
            || self.deskicons.as_ref().is_some_and(|d| d.dirty)
            || self.clips.as_ref().is_some_and(|c| c.wants_frame())
            || self.widgets.wants_frame()
            || self.switcher.wants_frame()
            || crate::intro::animating()
            || self.settings.as_ref().is_some_and(|s| s.wants_frame())
    }

    /// The sign-in animation moved on: every part it moves draws again.
    fn intro_dirty(&mut self) {
        self.dirty = true;
        self.dock.dirty = true;
        for d in &mut self.screens {
            d.dirty = true;
        }
        if let Some(t) = &mut self.top_bar {
            t.dirty = true;
        }
        if let Some(d) = &mut self.deskicons {
            d.dirty = true;
        }
    }

    /// Steps the springs, draws, and returns how long to wait for the next frame.
    fn frame(&mut self) -> Duration {
        let now = Instant::now();
        let mut dt = (now - self.last_frame).as_secs_f32();
        if dt > 0.1 {
            dt = 1.0 / 60.0;
        }
        self.last_frame = now;

        // The visualizer's bars, wherever they show.
        if self.bars_moving() {
            self.bars_fresh = false;
            for b in &mut self.bars {
                b.step(dt);
            }
            if self.widget_bars {
                if self.widgets.open {
                    self.widgets.dirty = true;
                }
                if self.dock_bars && now.duration_since(self.dock_bars_at) >= Duration::from_millis(33) {
                    self.dock_bars_at = now;
                    // Only the music widget is redrawn for them.
                    self.dock.bars_dirty = true;
                }
            }
        }

        self.sync_pins();
        if crate::intro::animating() {
            self.intro_dirty();
        }
        let mut fast = false;
        if self.notch_wants() {
            fast |= self.w.step(dt);
            fast |= self.h.step(dt);
            fast |= self.r.step(dt);
            self.fade.step(dt);
            fast |= self.tab.step(dt);
            self.tabs_fade.step(dt);
            fast |= self.level.step(dt);
            self.dirty = false;
            let t = self.perf.start();
            let _ = self.render();
            self.perf.end(Surface::Notch, t);
            // Brought up for Controls with the notch off: gone once it has closed.
            if self.summoned && !self.expanded && self.w.settled() && self.h.settled() {
                self.summoned = false;
                self.retarget();
            }
        }
        // The top bar shows what the taskbar would (the clock, tray, status):
        // whatever changed there changed here too.
        if let Some(t) = &mut self.top_bar {
            t.dirty |= self.dock.dirty;
        }
        let top_frame = self.top_bar.as_ref().is_some_and(|t| t.wants_frame());
        if self.dock.wants_frame() || top_frame {
            let status =
                dock::Status { net: Some(self.net_icon()), volume: self.vol.0, muted: self.vol.1, battery: battery() };
            self.sync_art();
            let weather = self.weather.as_ref().filter(|_| self.cfg.weather);
            let art = self.art.as_ref().map(|(_, b, _)| b.clone());
            let bars = (self.widget_bars && self.dock_bars).then(|| (self.levels(), self.accent()));
            let data = dock::WidgetData {
                stats: &self.sysmon.stats,
                gpus: &self.sysmon.gpus,
                gpu_first: self.gpu_first,
                desks: (self.desks.names.len(), self.desks.current),
                media: self.media.as_ref(),
                art,
                bars,
            };
            if self.dock.wants_frame() {
                fast |= self.dock.step(dt);
                let t = self.perf.start();
                let _ = self.dock.render(&mut self.gfx, &status, weather, &mut self.systray, &data);
                self.perf.end(Surface::Dock, t);
            }
            if let Some(top) = self.top_bar.as_mut().filter(|t| t.wants_frame()) {
                fast |= top.step(dt);
                let t = self.perf.start();
                let _ = top.render(&mut self.gfx, &status, weather, &mut self.systray, &data);
                self.perf.end(Surface::Dock, t);
            }
            if let Some(h) = self.systray.hwnd {
                // Apps place their own tray pop-ups by the bar the icons are on.
                let r = self.top_bar.as_ref().unwrap_or(&self.dock).bar_rect();
                if r != self.tray_rect {
                    self.tray_rect = r;
                    systray::set_rect(h, r);
                }
            }
        }
        if self.screens.iter().any(|d| d.wants_frame()) {
            // The other screens' taskbars: apps and the clock, no widgets.
            let status = dock::Status::default();
            let data = dock::WidgetData {
                stats: &self.sysmon.stats,
                gpus: &[],
                gpu_first: 0,
                desks: (0, 0),
                media: None,
                art: None,
                bars: None,
            };
            for d in &mut self.screens {
                if d.wants_frame() {
                    fast |= d.step(dt);
                    let t = self.perf.start();
                    let _ = d.render(&mut self.gfx, &status, None, &mut self.systray, &data);
                    self.perf.end(Surface::Screens, t);
                }
            }
        }
        if self.flyout.wants_frame() {
            fast |= self.flyout.step(dt);
            let t = self.perf.start();
            let _ = self.flyout.render(&mut self.gfx, &mut self.systray);
            self.perf.end(Surface::Flyout, t);
        }
        if self.quick.wants_frame() {
            fast |= self.quick.step(dt);
            let t = self.perf.start();
            let _ = self.quick.render(&mut self.gfx);
            self.perf.end(Surface::Quick, t);
        }
        if self.deskosd.wants_frame() {
            fast |= self.deskosd.step(dt);
            let _ = self.deskosd.render(&mut self.gfx);
        }
        if let Some(a) = self.annotate.as_mut().filter(|a| a.wants_frame()) {
            fast |= a.step(dt);
            let _ = a.render(&mut self.gfx);
        }
        if let Some(b) = self.banner.as_mut().filter(|b| b.wants_frame()) {
            fast |= b.step(dt);
            let _ = b.render(&mut self.gfx);
        }
        if let Some(p) = self.autoplay.as_mut().filter(|p| p.wants_frame()) {
            fast |= p.step(dt);
            let _ = p.render(&mut self.gfx);
        }
        if let Some(f) = self.snapfly.as_mut().filter(|f| f.wants_frame()) {
            fast |= f.step(dt);
            let _ = f.render(&mut self.gfx);
        }
        if let Some(s) = self.snapstrip.as_mut().filter(|s| s.wants_frame()) {
            fast |= s.step(dt);
            let _ = s.render(&mut self.gfx);
        }
        if let Some(e) = self.emoji.as_mut().filter(|e| e.wants_frame()) {
            fast |= e.step(dt);
            let _ = e.render(&mut self.gfx);
        }
        if let Some(d) = self.deskicons.as_mut().filter(|d| d.dirty) {
            let _ = d.render(&mut self.gfx);
        }
        if let Some(c) = self.clips.as_mut().filter(|c| c.wants_frame()) {
            fast |= c.step(dt);
            let t = self.perf.start();
            let _ = c.render(&mut self.gfx);
            self.perf.end(Surface::Clipboard, t);
        }
        if self.switcher.wants_frame() {
            fast |= self.switcher.animate(dt);
            let t = self.perf.start();
            let _ = self.switcher.render(&mut self.gfx, &mut self.dock);
            self.perf.end(Surface::Switcher, t);
        }
        if self.widgets.wants_frame() {
            fast |= self.widgets.step(dt);
            self.sync_art();
            let art = self.art.as_ref().map(|(_, b, _)| b.clone());
            let bars = self.widget_bars.then(|| (self.levels(), self.accent()));
            let ctx = widgets::Ctx {
                bars,
                sampler: &self.sysmon,
                media: self.media.as_ref(),
                art,
                weather: self.weather.as_ref(),
                notifs: &self.notifs,
                events: &self.events,
                clips: &self.widget_clips,
                pomo: &self.pomo,
                quick: self.quick_timer.as_ref(),
                info: &self.panel_info,
                pkgs: &self.pkg_cards,
            };
            let t = self.perf.start();
            let _ = self.widgets.render(&mut self.gfx, &ctx);
            self.perf.end(Surface::Widgets, t);
        }
        // Stats are read faster while the panel is open.
        if self.widgets.open != self.widgets_seen {
            self.widgets_seen = self.widgets.open;
            // Packages with cards read only while the panel is open.
            self.hosts.set_panel(self.widgets.open, self.widgets.package_cards());
            if !self.widgets.open {
                self.widgets_closed_at = Some(Instant::now());
            }
            self.arm_stats();
            self.sync_visualizer();
        }
        // Keep an auto-hidden taskbar up while the menu or flyout is open,
        // and let it go again shortly after they close.
        let hold = self.launcher.open || self.flyout.open || self.widgets.open || self.quick.open;
        if hold != self.dock_held {
            self.dock_held = hold;
            if !hold {
                // Back to hidden if a fullscreen app is still in front.
                self.show_docks();
            }
            if hold {
                self.pd_mut().set_held(true);
            } else {
                for d in std::iter::once(&mut self.dock).chain(self.screens.iter_mut()).chain(self.top_bar.as_mut()) {
                    if d.set_held(false) {
                        unsafe {
                            SetTimer(Some(d.hwnd), TIMER_DOCK_HIDE, 500, None);
                        }
                    }
                }
            }
        }
        if self.launcher.wants_frame() {
            fast |= self.launcher.step(dt);
            let place = self.launcher_place();
            let d = self.pd();
            let start = if d.shown { d.start_anchor() } else { None };
            let t = self.perf.start();
            let _ = self.launcher.render(&mut self.gfx, &mut self.dock, place, start);
            self.perf.end(Surface::Launcher, t);
        }
        self.perf.flush();
        // A ring of bent light came on screen (or went): refresh it, or stop.
        if (self.lens_wanted && crate::lens::active()) != self.lens_on {
            self.arm_lens();
        }

        // Settings scrolling or easing: stepped here, at the screen's rate,
        // and drawn as the next messages are handled (its WM_PAINT).
        if let Some(s) = &mut self.settings {
            if s.wants_frame() {
                s.tick();
                fast = true;
            }
        }

        // Full rate while shapes morph or a level moves; the visualizer and
        // fades are fine at 60.
        let fps = if fast { self.cfg.max_fps } else { 60 }.min(self.refresh_hz).max(15);
        // At the screen's own rate, wait for the compositor's next frame
        // rather than a timer, so each step lands on a refresh (see `run`).
        self.vsync = fps >= self.refresh_hz;
        Duration::from_secs_f64(1.0 / fps as f64).saturating_sub(now.elapsed())
    }

    fn sync_art(&mut self) {
        let want = self.media.as_ref().and_then(|m| m.art.clone());
        let generation = self.gfx.generation;
        match (&want, &self.art) {
            (Some(a), Some((cur, _, g))) if Arc::ptr_eq(a, cur) && *g == generation => {}
            (Some(a), _) => {
                self.art = self.gfx.bitmap(a.width, a.height, &a.pixels).ok().map(|b| (a.clone(), b, generation))
            }
            (None, _) => self.art = None,
        }
    }

    fn accent(&self) -> Color {
        match self.media.as_ref().and_then(|m| m.art.as_ref()) {
            Some(a) => Color(a.accent[0], a.accent[1], a.accent[2], 1.0),
            None => Color::white(0.9),
        }
    }

    fn render(&mut self) -> Result<()> {
        self.sync_art();
        let k = self.k;
        let bw = self.w.value.max(1.0);
        let bh = self.h.value.max(0.0);
        let edge = self.notch_edge();
        let side = edge.side();
        // The lip and the notch pulled out of it are a plain panel, flush with
        // the edge: no ears.
        let lip = self.cfg.lip();
        let ear = if lip { 0.0 } else { EAR };
        // The panel stays upright; along a side edge its height runs along it.
        let (along, depth) = if side { (bh, bw) } else { (bw, bh) };
        let mut pa = ((along + 2.0 * ear) * k).ceil() as i32 + 2;
        if pa % 2 != 0 {
            pa += 1; // an even size about a whole-pixel centre never jitters
        }
        let pd = ((depth * k).ceil() as i32).max(1);
        let area = self.area;
        let (m0, m1) = if side { (area.top, area.bottom) } else { (area.left, area.right) };
        let half = pa / 2;
        let centre = (m0 as f32 + self.cfg.notch_position * (m1 - m0) as f32).round() as i32;
        // Kept on the screen: near an end it grows away from the corner.
        let centre = centre.clamp(m0 + half, (m1 - half).max(m0 + half));
        // In a row with the top bar it hangs from the row's outer side, not
        // under the bars (the work area starts below them).
        let top = self.notch_row.map_or(area.top, |(line, _)| line);
        let (mut pos, pw, ph) = match edge {
            Edge::Top => (POINT { x: centre - half, y: top }, pa, pd),
            Edge::Bottom => (POINT { x: centre - half, y: area.bottom - pd }, pa, pd),
            Edge::Left => (POINT { x: area.left, y: centre - half }, pd, pa),
            Edge::Right => (POINT { x: area.right - pd, y: centre - half }, pd, pa),
        };
        // Signing in: it drops in out of its edge (see `intro`).
        let intro = crate::intro::pose(crate::intromath::Part::Notch).unwrap_or(crate::intromath::Pose::REST);
        if intro.lift > 0.0 {
            let out = (intro.lift * (pd as f32 + 6.0 * k)) as i32;
            match edge {
                Edge::Top => pos.y -= out,
                Edge::Bottom => pos.y += out,
                Edge::Left => pos.x -= out,
                Edge::Right => pos.x += out,
            }
        }
        if self.pinned {
            let r = RECT { left: pos.x, top: pos.y, right: pos.x + pw, bottom: pos.y + ph };
            crate::mousehook::set_rect(3, Some(r));
        }
        let (ww, wh) = (pw as f32 / k, ph as f32 / k);
        let (tw, th, _) = self.size_of(self.view);
        // The body against its edge, and where the content starts: laid out at
        // its full size out from the edge, so the panel growing uncovers it.
        let (bx, by, ox, oy) = match edge {
            Edge::Top => (ww / 2.0 - bw / 2.0, 0.0, ww / 2.0 - tw / 2.0, 0.0),
            Edge::Bottom => (ww / 2.0 - bw / 2.0, wh - bh, ww / 2.0 - tw / 2.0, wh - th),
            Edge::Left => (0.0, wh / 2.0 - bh / 2.0, 0.0, wh / 2.0 - th / 2.0),
            Edge::Right => (ww - bw, wh / 2.0 - bh / 2.0, ww - tw, wh / 2.0 - th / 2.0),
        };
        self.origin = ox;
        self.origin_y = (oy * k).round() / k;
        self.content_w = tw;
        // The edge's line in the window, and where the body starts along it.
        let (base, a0) = match edge {
            Edge::Top => (0.0, bx),
            Edge::Bottom => (wh, bx),
            Edge::Left => (0.0, by),
            Edge::Right => (ww, by),
        };

        // The panel runs past the edge by more than its corner radius, so only
        // its free corners are round (the blur's too).
        let r = self.r.value;
        let above = r + 2.0;
        let (fx, fy, fw, fh) = match edge {
            Edge::Top => (bx, by - above, bw, bh + above),
            Edge::Bottom => (bx, by, bw, bh + above),
            Edge::Left => (bx - above, by, bw + above, bh),
            Edge::Right => (bx, by, bw + above, bh),
        };
        // Glass the whole time, also while the notch opens and closes (the
        // blur follows the panel frame by frame; see `Backdrop::track`).
        let blurred = lip && self.notch_blur;
        let glass = (blurred && intro.alpha > theme::GLASS_FROM).then(|| {
            let px = |v: f32| (v * k).round() as i32;
            let body = RECT {
                left: pos.x + px(bx),
                top: pos.y + px(by),
                right: pos.x + px(bx + bw),
                bottom: pos.y + px(by + bh),
            };
            let full = RECT {
                left: pos.x + px(fx),
                top: pos.y + px(fy),
                right: pos.x + px(fx + fw),
                bottom: pos.y + px(fy + fh),
            };
            // Past the edge is normally off every screen. If it lands on one
            // (another screen there, or a taskbar), the blur keeps to the body
            // and is cut to the panel's shape instead.
            let strip = match edge {
                Edge::Top => RECT { bottom: body.top, ..full },
                Edge::Bottom => RECT { top: body.bottom, ..full },
                Edge::Left => RECT { right: body.left, ..full },
                Edge::Right => RECT { left: body.right, ..full },
            };
            let covered = !unsafe { MonitorFromRect(&strip, MONITOR_DEFAULTTONULL) }.is_invalid();
            if covered {
                let shape = RECT {
                    left: full.left - body.left,
                    top: full.top - body.top,
                    right: full.right - body.left,
                    bottom: full.bottom - body.top,
                };
                (body, Some((shape, px(r))))
            } else {
                (full, None)
            }
        });
        if glass.is_none() {
            self.notch_backdrop.hide();
        }

        self.gfx.begin(&mut self.layer, pw, ph, k)?;
        {
            let p = self.gfx.painter();
            if lip {
                theme::panel(&p, fx, fy, fw, fh, r, blurred, self.cfg.taskbar_opacity, 0.97, 1.0);
            } else {
                p.notch(edge, base, a0, along, depth, r, EAR, BLACK);
            }
            let alpha = self.fade.value.clamp(0.0, 1.0);
            if matches!(self.view, View::Idle | View::Live) && self.flat_rest() {
                if self.view == View::Live && alpha > 0.01 {
                    self.draw_lip_glow(&p, edge, base, a0, along, depth, alpha);
                }
            } else if (alpha > 0.01 || self.view == View::Expanded) && bh > 4.0 && bw > 4.0 {
                // (The open notch's tab bar has a fade of its own, so it stays
                // put while a tab switch fades the rest in.)
                p.clip(bx, by, bw, bh);
                p.translate(0.0, self.origin_y);
                match self.view {
                    View::Idle => {}
                    View::Live => {
                        // Drawn for the usual height: centred in a deeper row.
                        let shift = self.row_depth().map_or(0.0, |h| ((h - self.cfg.idle_height) / 2.0).max(0.0));
                        p.translate(0.0, self.origin_y + shift);
                        self.draw_live(&p, alpha);
                    }
                    View::Peek if matches!(self.peek, Some(PeekKind::Timer | PeekKind::Message)) => {
                        self.draw_timer_peek(&p, alpha)
                    }
                    View::Peek if self.peek == Some(PeekKind::Device) => self.draw_device_peek(&p, alpha),
                    View::Peek if self.peek == Some(PeekKind::Capture) => self.draw_capture_peek(&p, alpha),
                    View::Peek if self.peek == Some(PeekKind::Ring) => self.draw_ring_peek(&p, alpha),
                    View::Peek if self.peek == Some(PeekKind::Power) => self.draw_power_peek(&p, alpha),
                    View::Peek => {
                        self.draw_level_row(&p, self.origin + 16.0, th / 2.0, tw - 32.0, self.peek, alpha);
                    }
                    View::Expanded => self.draw_expanded(&p, alpha),
                }
                p.translate(0.0, 0.0);
                p.unclip();
            }
        }
        let shown = self.gfx.present(&self.layer, self.hwnd, pos, pw, ph, (intro.alpha * 255.0).round() as u8);
        // After the frame is on its way, so the two windows move together.
        if let Some((rect, shape)) = glass {
            if self.notch_backdrop.track(rect, shape, self.hwnd) {
                self.dirty = true;
            }
        }
        shown
    }

    // ---------------------------------------------------------- hit-test --

    /// Clickable rects of the open notch: (what, x, y, w, h), x relative to
    /// the content origin.
    fn hotspots(&self) -> Vec<(Hot, f32, f32, f32, f32)> {
        let mut out = Vec::new();
        if self.view != View::Expanded {
            return out;
        }
        let (tw, th, _) = self.size_of(View::Expanded);
        let (tx, ty, seg) = tab_bar(tw, th);
        for i in 0..MODES.len() {
            out.push((Hot::Tab(i), tx + i as f32 * seg, ty, seg, TAB_H));
        }
        let top = th - TAB_BAR - self.tasks_h() + TASK_GAP;
        for (i, t) in self.tasks.list().iter().take(TASKS).enumerate() {
            let y = top + i as f32 * TASK_ROW;
            if t.can_stop && !t.stopping {
                out.push((Hot::TaskStop(i), tw - 18.0 - TASK_STOP, y, TASK_STOP + 4.0, TASK_ROW));
            }
            if t.opens() {
                out.push((Hot::Task(i), 14.0, y, tw - 28.0, TASK_ROW));
            }
        }
        match self.mode {
            Mode::Media if self.media.is_some() => {
                for (h, dx) in [(Hot::Previous, -60.0), (Hot::PlayPause, 0.0), (Hot::Next, 60.0)] {
                    out.push((h, tw / 2.0 + dx - 20.0, 104.0, 40.0, 40.0));
                }
                if self.media.as_ref().is_some_and(|m| m.sources > 1) {
                    out.push((Hot::MediaSource, tw - 18.0 - 34.0, 107.0, 34.0, 34.0));
                }
                if self.power.is_some() {
                    out.push((Hot::Battery, 14.0, 107.0, 108.0, 34.0));
                }
            }
            Mode::Media => {
                if self.power.is_some() {
                    out.push((Hot::Battery, tw - 50.0 - 82.0, 76.0, 114.0, 22.0));
                }
            }
            Mode::Controls if self.bt_open || self.wifi_open => self.net_hotspots(tw, &mut out),
            Mode::Controls => {
                let tile_w = (tw - 36.0 - 16.0) / 3.0;
                // The Wi-Fi tile's chevron (opens the list) before the tile itself.
                if self.radios.wifi.is_some() {
                    out.push((Hot::WifiMore, 18.0 + tile_w - WIFI_MORE_W, TILE_Y, WIFI_MORE_W, TILE_H));
                }
                if self.radios.bluetooth.is_some() {
                    let x = 18.0 + tile_w + 8.0 + tile_w - WIFI_MORE_W;
                    out.push((Hot::BtMore, x, TILE_Y, WIFI_MORE_W, TILE_H));
                }
                for (i, h) in [Hot::Wifi, Hot::Bluetooth, Hot::Notifications].into_iter().enumerate() {
                    out.push((h, 18.0 + i as f32 * (tile_w + 8.0), TILE_Y, tile_w, TILE_H));
                }
                let qw = (tw - 36.0 - (QUICK.len() - 1) as f32 * 8.0) / QUICK.len() as f32;
                for i in 0..QUICK.len() {
                    out.push((Hot::Quick(i), 18.0 + i as f32 * (qw + 8.0), QUICK_Y, qw, QUICK_BTN_H));
                }
                let q2w = (tw - 36.0 - (crate::winset::quick::ROW.len() - 1) as f32 * 8.0)
                    / crate::winset::quick::ROW.len() as f32;
                for i in 0..crate::winset::quick::ROW.len() * usize::from(self.cfg.quick_more) {
                    out.push((Hot::Quick2(i), 18.0 + i as f32 * (q2w + 8.0), QUICK2_Y, q2w, QUICK_BTN_H));
                }
                out.push((Hot::VolumeBar, 44.0, VOL_CY + self.quick2_h() - 12.0, tw - 98.0, 24.0));
                out.push((Hot::BrightnessBar, 44.0, BRI_CY + self.quick2_h() - 12.0, tw - 98.0, 24.0));
                for (hot, y, h) in self.mixer_rows() {
                    let (x, w) = match hot {
                        Hot::AppMute(_) => (18.0, MIX_SLIDER_X - 26.0),
                        Hot::AppBar(_) => (MIX_SLIDER_X - 6.0, tw - 60.0 - MIX_SLIDER_X + 12.0),
                        _ => (18.0, tw - 36.0),
                    };
                    out.push((hot, x, y, w, h));
                }
            }
        }
        out
    }

    fn hit(&self, x: i32, y: i32) -> Option<Hot> {
        let lx = x as f32 / self.k - self.origin;
        let ly = y as f32 / self.k - self.origin_y;
        self.hotspots()
            .into_iter()
            .find(|(_, hx, hy, hw, hh)| lx >= *hx && lx < hx + hw && ly >= *hy && ly < hy + hh)
            .map(|(h, ..)| h)
    }

    // ---------------------------------------------------------- drawing --

    fn draw_art(&self, p: &Painter, x: f32, y: f32, s: f32, alpha: f32) {
        match &self.art {
            Some((_, bmp, _)) => p.image(bmp, x, y, s, s, alpha),
            None => p.rrect(x, y, s, s, s * 0.2, Color::white(0.14 * alpha)),
        }
    }

    fn draw_bars(&self, p: &Painter, x: f32, cy: f32, bar: f32, gap: f32, max_h: f32, alpha: f32) {
        let c = self.accent().alpha(alpha);
        for (i, b) in self.bars.iter().enumerate() {
            let h = bar + (max_h - bar) * b.value.clamp(0.0, 1.0);
            p.rrect(x + i as f32 * (bar + gap), cy - h / 2.0, bar, h, bar / 2.0, c);
        }
    }

    fn draw_live(&self, p: &Painter, alpha: f32) {
        let ox = self.origin;
        let th = self.cfg.idle_height;
        let tw = self.content_w;
        if self.rec_alone() {
            // Clips recording, alone: the red dot, and what it's recording
            // or how long the recording has gone.
            let cy = th / 2.0;
            let red = self.rec_red(alpha);
            if self.capture.manual() {
                p.stroke_circle(ox + 22.0, cy, 8.0, red, 1.6);
                p.circle(ox + 22.0, cy, 4.5, red);
            } else {
                p.circle(ox + 22.0, cy, 5.5, red);
            }
            let text = self.rec_time().unwrap_or_else(|| "Clips".into());
            let fonts = &self.gfx.fonts;
            p.text(&text, &fonts.num, ox + 38.0, 0.0, tw - 38.0 - 16.0, th, Align::Right, Color::white(0.9 * alpha));
        } else if let Some(l) = &self.clock_line {
            // Clock: a timer running down (its ring and time left, red past
            // zero), or an alarm in the next hour (its bell and time).
            let (cx, cy, r) = (ox + 22.0, th / 2.0, (th / 2.0 - 6.0).max(5.0));
            let red = Color(1.0, 0.36, 0.32, alpha);
            if l.alarm {
                let amber = Color(1.0, 0.76, 0.2, alpha);
                fluent(p, &self.gfx.fonts, 0xEA8F, cx, cy, 14.0, amber, || p.circle(cx, cy, 4.0, amber));
            } else {
                p.stroke_circle(cx, cy, r, Color::white(0.18 * alpha), 2.5);
                let a = l.progress.clamp(0.0, 0.999) * std::f32::consts::TAU;
                let c = if l.over { red } else { theme::accent().alpha(alpha) };
                if l.over {
                    p.stroke_circle(cx, cy, r, c, 2.5);
                } else if a > 0.01 {
                    p.arc(cx, cy, r, -std::f32::consts::FRAC_PI_2, a - std::f32::consts::FRAC_PI_2, c, 2.5);
                }
            }
            let ink = if l.over { red } else { Color::white(0.95 * alpha) };
            p.text(&l.text, &self.gfx.fonts.num, ox + 38.0, 0.0, tw - 38.0 - 14.0, th, Align::Right, ink);
        } else if self.playing() {
            let s = (th - 10.0).max(10.0);
            self.draw_art(p, ox + 12.0, (th - s) / 2.0, s, alpha);
            let (bar, gap) = (3.0, 2.2);
            let bars_w = BANDS as f32 * bar + (BANDS - 1) as f32 * gap;
            self.draw_bars(p, ox + tw - 12.0 - bars_w, th / 2.0, bar, gap, th - 12.0, alpha);
        } else if let Some((e, _)) = self.countdown().filter(|_| !self.pomo.running()) {
            // The event coming up, and how long until it starts.
            let mins = ((e.start - calendar::now()) as f32 / 60.0).ceil().max(1.0);
            p.circle(ox + 16.0, th / 2.0, 4.0, theme::accent().alpha(alpha));
            let fonts = &self.gfx.fonts;
            let left = format!("{mins:.0} min");
            p.text(
                &e.title,
                &fonts.label,
                ox + 26.0,
                0.0,
                tw - 26.0 - 62.0,
                th,
                Align::Left,
                Color::white(0.95 * alpha),
            );
            p.text(&left, &fonts.num, ox + tw - 60.0, 0.0, 48.0, th, Align::Right, Color::white(0.7 * alpha));
        } else {
            let c = if self.pomo.focus { theme::accent() } else { GREEN };
            let (cx, cy, r) = (ox + 22.0, th / 2.0, (th / 2.0 - 6.0).max(5.0));
            p.stroke_circle(cx, cy, r, Color::white(0.18 * alpha), 2.5);
            let a = self.pomo.progress().clamp(0.0, 0.999) * std::f32::consts::TAU;
            if a > 0.01 {
                p.arc(cx, cy, r, -std::f32::consts::FRAC_PI_2, a - std::f32::consts::FRAC_PI_2, c.alpha(alpha), 2.5);
            }
            p.text(
                &self.pomo.label(),
                &self.gfx.fonts.num,
                ox + tw - 70.0,
                0.0,
                58.0,
                th,
                Align::Right,
                Color::white(0.95 * alpha),
            );
        }
        // Recording beside something else: a small red dot at the corner.
        if self.rec_live() && !self.rec_alone() {
            p.circle(ox + 6.0, 7.0, 3.0, self.rec_red(alpha));
        }
    }

    /// The resting strip while music plays or the focus timer runs: a thin
    /// line along it, in the album art's colour or showing the timer's
    /// progress. `base`, `a`, `len` and `depth` place the strip as in
    /// `Painter::notch`.
    fn draw_lip_glow(&self, p: &Painter, edge: Edge, base: f32, a: f32, len: f32, depth: f32, alpha: f32) {
        let inset = self.r.value.min(len / 4.0) + 3.0;
        let lw = (len - 2.0 * inset).max(0.0);
        let t = (depth * 0.4).clamp(1.0, 2.5);
        // Near the free side, away from the screen edge.
        let v = (depth - t - 1.0).max(0.0);
        let line = |l: f32, c: Color| {
            let (x, y, w, h) = edge.rect(base, a + inset, v, l, t);
            p.rrect(x, y, w, h, t / 2.0, c);
        };
        if self.rec_alone() {
            // Clips recording, alone: a red line (blinking while by hand).
            line(lw, self.rec_red(0.9 * alpha));
        } else if let Some(l) = &self.clock_line {
            // Clock: a timer's line running down (red past zero), or an
            // alarm in the next hour filling up in amber as it nears.
            line(lw, Color::white(0.14 * alpha));
            let c = if l.over {
                Color(1.0, 0.36, 0.32, alpha)
            } else if l.alarm {
                Color(1.0, 0.76, 0.2, alpha)
            } else {
                theme::accent().alpha(alpha)
            };
            let done = if l.alarm { lw * l.progress } else { lw * (1.0 - l.progress) };
            if l.over {
                line(lw, c);
            } else if done > 0.5 {
                line(done.clamp(t, lw), c);
            }
        } else if self.playing() && self.cfg.lip_visualizer {
            // Solid lines reaching out from the middle with the music, over a
            // faint one the whole length: the whole mix, and the bass on top.
            let c = self.accent();
            let levels = self.levels();
            let all = levels.iter().sum::<f32>() / BANDS as f32;
            let bass = levels[0].max(levels[1]);
            let centred = |l: f32, c: Color| {
                let l = l.clamp(t * 2.0, lw);
                let (x, y, w, h) = edge.rect(base, a + inset + (lw - l) / 2.0, v, l, t);
                p.rrect(x, y, w, h, t / 2.0, c);
            };
            line(lw, c.alpha(0.22 * alpha));
            centred(lw * (all * 1.6).min(1.0), c.alpha(0.5 * alpha));
            centred(lw * bass, c.alpha(0.95 * alpha));
        } else if self.playing() {
            line(lw, self.accent().alpha(0.9 * alpha));
        } else if let Some((_, frac)) = self.countdown().filter(|_| !self.pomo.running()) {
            // Fills up over the minutes before the event starts.
            line(lw, Color::white(0.14 * alpha));
            let done = lw * frac.clamp(0.0, 1.0);
            if done > 0.5 {
                line(done.max(t), theme::accent().alpha(alpha));
            }
        } else {
            let c = if self.pomo.focus { theme::accent() } else { GREEN };
            line(lw, Color::white(0.14 * alpha));
            let done = lw * self.pomo.progress().clamp(0.0, 1.0);
            if done > 0.5 {
                line(done.max(t), c.alpha(alpha));
            }
        }
        // Recording beside something else: a short red stretch at the start.
        if self.rec_live() && !self.rec_alone() {
            let (x, y, w, h) = edge.rect(base, a + inset, v, (lw / 6.0).min(14.0).max(t), t);
            p.rrect(x, y, w, h, t / 2.0, self.rec_red(alpha));
        }
    }

    fn draw_timer_peek(&self, p: &Painter, alpha: f32) {
        let (tw, th, _) = self.size_of(View::Peek);
        let (text, c) = if self.peek == Some(PeekKind::Message) {
            (self.message.as_str(), self.message_color)
        } else if self.pomo.focus {
            ("Break over \u{2014} time to focus", theme::accent())
        } else {
            ("Focus done \u{2014} take a break", GREEN)
        };
        p.circle(self.origin + 22.0, th / 2.0, 5.0, c.alpha(alpha));
        p.text(
            text,
            &self.gfx.fonts.label,
            self.origin + 34.0,
            0.0,
            tw - 50.0,
            th,
            Align::Left,
            Color::white(0.95 * alpha),
        );
    }

    /// The charger plugged in or out: the battery (with its bolt while it's
    /// plugged in) and how full it is.
    fn draw_power_peek(&self, p: &Painter, alpha: f32) {
        let Some((pct, plugged)) = self.power else { return };
        let (tw, th, _) = self.size_of(View::Peek);
        let (bx, cy) = (self.origin + 16.0, th / 2.0);
        let (w, h) = (22.0, 12.0);
        let line = Color::white(0.6 * alpha);
        p.stroke_rrect(bx, cy - h / 2.0, w, h, 3.0, line, 1.2);
        p.rrect(bx + w + 1.0, cy - 2.5, 2.0, 5.0, 1.0, line);
        let c = if plugged {
            GREEN.alpha(alpha)
        } else if pct <= 20 {
            Color(1.0, 0.4, 0.35, alpha)
        } else {
            Color::white(0.9 * alpha)
        };
        p.rrect(bx + 2.0, cy - h / 2.0 + 2.0, (w - 4.0) * pct as f32 / 100.0, h - 4.0, 1.5, c);
        if plugged {
            bolt(p, bx + w / 2.0, cy, 15.0, alpha);
        }
        let text = match (plugged, pct) {
            (true, n) if n >= 100 => "Plugged in \u{b7} fully charged".to_string(),
            (true, _) => format!("Charging \u{b7} {pct}%"),
            (false, _) => format!("On battery \u{b7} {pct}%"),
        };
        let x = bx + w + 12.0;
        let tw = tw - (x - self.origin) - 14.0;
        p.text(&text, &self.gfx.fonts.label, x, 0.0, tw, th, Align::Left, Color::white(0.95 * alpha));
    }

    /// A USB device plugged in: a plug, its name (and serial port), and what
    /// clicking opens; or that it was unplugged.
    /// Game clips: a red dot while recording, a tick for a saved clip, a
    /// warning for a problem; the line; and Play or Settings to click.
    /// A problem too long for one line of the clips pop-up gets two, so its
    /// reason can be read whole (the pop-up is as wide as it is either way).
    fn cap_two_lines(&self) -> bool {
        let Some(n) = self.cap_note.as_ref().filter(|n| matches!(n.kind, CapKind::Problem | CapKind::Update | CapKind::SwitchBack | CapKind::Switch)) else {
            return false;
        };
        let fonts = &self.gfx.fonts;
        let chip_w = cap_action(n).map_or(0.0, |a| self.gfx.measure(a, &fonts.small) + 22.0);
        let text_w = self.cfg.idle_width + 250.0 - 34.0 - 14.0 - chip_w - 8.0;
        self.gfx.measure(&n.text, &fonts.label) > text_w
    }

    fn draw_capture_peek(&self, p: &Painter, alpha: f32) {
        let Some(n) = &self.cap_note else { return };
        let (tw, th, _) = self.size_of(View::Peek);
        let ox = self.origin;
        let cy = th / 2.0;
        let x = ox + 22.0;
        match n.kind {
            CapKind::Recording | CapKind::SwitchBack | CapKind::Switch => {
                p.circle(x, cy, 6.0, Color(1.0, 0.27, 0.23, alpha))
            }
            CapKind::Saved => {
                let c = GREEN.alpha(alpha);
                p.line(x - 6.0, cy, x - 2.0, cy + 4.5, c, 2.2);
                p.line(x - 2.0, cy + 4.5, x + 6.0, cy - 5.0, c, 2.2);
            }
            CapKind::Problem => {
                p.circle(x, cy, 7.0, Color(1.0, 0.7, 0.2, alpha));
                p.text("!", &self.gfx.fonts.small, x - 7.0, cy - 7.0, 14.0, 14.0, Align::Center, Color(0.1, 0.1, 0.1, alpha));
            }
            // A ring round the red dot: a recording of its own, not the replay.
            CapKind::RecordStart => {
                p.stroke_circle(x, cy, 8.0, Color(1.0, 0.27, 0.23, alpha), 1.6);
                p.circle(x, cy, 4.5, Color(1.0, 0.27, 0.23, alpha));
            }
            // A package's own news: its glyph.
            CapKind::Marked if self.pkg_from.is_some() => {
                let g =
                    self.pkg_from.as_deref().and_then(crate::packages::get).map_or(crate::packages::BOX, |p| p.glyph());
                let c = theme::accent().alpha(alpha);
                fluent(p, &self.gfx.fonts, g, x, cy, 16.0, c, || p.circle(x, cy, 5.0, c));
            }
            // A camera.
            CapKind::Shot => {
                let c = Color::white(0.95 * alpha);
                fluent(p, &self.gfx.fonts, 0xE722, x, cy, 16.0, c, || {
                    p.stroke_rrect(x - 7.0, cy - 4.5, 14.0, 10.0, 2.0, c, 1.6);
                    p.stroke_circle(x, cy + 0.5, 3.0, c, 1.6);
                    p.rrect(x - 3.0, cy - 7.0, 6.0, 2.5, 1.0, c);
                });
            }
            // Two arrows round: an update.
            CapKind::Update => {
                let c = theme::accent().alpha(alpha);
                fluent(p, &self.gfx.fonts, 0xE895, x, cy, 16.0, c, || {
                    p.stroke_circle(x, cy, 6.0, c, 1.8);
                    p.polygon(&[(x + 6.0, cy - 5.0), (x + 9.0, cy + 0.5), (x + 3.0, cy + 0.5)], c);
                });
            }
            CapKind::Marked => {
                let amber = Color(1.0, 0.76, 0.2, alpha);
                fluent(p, &self.gfx.fonts, 0xE7C1, x, cy, 16.0, amber, || {
                    p.line(x - 4.0, cy - 7.0, x - 4.0, cy + 7.0, amber, 1.8);
                    p.polygon(&[(x - 4.0, cy - 7.0), (x + 6.0, cy - 3.5), (x - 4.0, cy)], amber);
                });
            }
        }
        let fonts = &self.gfx.fonts;
        let action = cap_action(n);
        let chip_w = action.map_or(0.0, |a| self.gfx.measure(a, &fonts.small) + 22.0);
        let text_w = tw - 34.0 - 14.0 - if chip_w > 0.0 { chip_w + 8.0 } else { 0.0 };
        if self.cap_two_lines() {
            let lines = 34.0;
            p.text_wrap(&n.text, &fonts.label, ox + 36.0, cy - lines / 2.0, text_w, lines, Color::white(0.95 * alpha));
        } else {
            p.text(&n.text, &fonts.label, ox + 36.0, 0.0, text_w, th, Align::Left, Color::white(0.95 * alpha));
        }
        if let Some(a) = action {
            let (cx, ch) = (ox + tw - 14.0 - chip_w, 24.0);
            let bg = if n.hot { theme::accent_hover() } else { theme::accent() };
            p.rrect(cx, cy - ch / 2.0, chip_w, ch, ch / 2.0, bg.alpha(alpha));
            p.text(a, &fonts.small, cx, cy - ch / 2.0, chip_w, ch, Align::Center, Color::white(alpha));
        }
    }

    fn draw_device_peek(&self, p: &Painter, alpha: f32) {
        let Some(d) = &self.device else { return };
        let (tw, th, _) = self.size_of(View::Peek);
        let ox = self.origin;
        let cy = th / 2.0;
        let c = if d.removed { Color::white(0.5 * alpha) } else { theme::accent().alpha(alpha) };
        // A plug: its body, two prongs and the cable.
        let px = ox + 22.0;
        p.rrect(px - 5.0, cy - 2.0, 10.0, 8.0, 2.0, c);
        p.rrect(px - 3.5, cy - 7.0, 2.0, 5.0, 0.8, c);
        p.rrect(px + 1.5, cy - 7.0, 2.0, 5.0, 0.8, c);
        p.rrect(px - 1.0, cy + 6.0, 2.0, 4.0, 0.8, c);
        let fonts = &self.gfx.fonts;
        let open = d.device.open_label.as_ref().filter(|_| !d.removed && d.device.open.is_some());
        let action = open.map(|l| format!("Open {l}"));
        let chip_w = action.as_ref().map_or(0.0, |a| self.gfx.measure(a, &fonts.small) + 22.0);
        let mut text = d.device.name.clone();
        if d.removed {
            text += " unplugged";
        } else if let Some(port) = &d.port {
            text += &format!(" on {port}");
        }
        let text_w = tw - 34.0 - 14.0 - if chip_w > 0.0 { chip_w + 8.0 } else { 0.0 };
        let white = Color::white(if d.removed { 0.6 } else { 0.95 } * alpha);
        p.text(&text, &fonts.label, ox + 36.0, 0.0, text_w, th, Align::Left, white);
        if let Some(a) = action {
            let (cx, ch) = (ox + tw - 14.0 - chip_w, 24.0);
            let bg = if d.hot { theme::accent_hover() } else { theme::accent() };
            p.rrect(cx, cy - ch / 2.0, chip_w, ch, ch / 2.0, bg.alpha(alpha));
            p.text(&a, &fonts.small, cx, cy - ch / 2.0, chip_w, ch, Align::Center, Color::white(alpha));
        }
    }

    /// Icon, level bar and percentage for volume or brightness.
    fn draw_level_row(&self, p: &Painter, x: f32, cy: f32, w: f32, kind: Option<PeekKind>, alpha: f32) {
        let white = Color::white(0.95 * alpha);
        let (value, dim, shown) = match kind {
            Some(PeekKind::Brightness) => {
                fluent(p, &self.gfx.fonts, glyphs::BRIGHTNESS, x + 9.0, cy, 16.0, white, || {
                    sun(p, x + 9.0, cy, 18.0, white)
                });
                (self.brightness as f32 / 100.0, !self.brightness_ok, self.brightness as f32 / 100.0)
            }
            _ => {
                volume_glyph(p, &self.gfx.fonts, x + 9.0, cy, 16.0, self.vol.0, self.vol.1, white);
                (self.vol.0, self.vol.1, self.vol.0)
            }
        };
        let bar_x = x + 32.0;
        let bar_w = w - 32.0 - 40.0;
        p.rrect(bar_x, cy - 3.0, bar_w, 6.0, 3.0, Color::white(0.18 * alpha));
        let level = if kind.is_some() && self.view == View::Peek { self.level.value } else { shown };
        let fill = bar_w * level.clamp(0.0, 1.0);
        if fill > 0.5 {
            let c = Color::white(if dim { 0.35 } else { 0.95 } * alpha);
            p.rrect(bar_x, cy - 3.0, fill.max(6.0), 6.0, 3.0, c);
        }
        let pct = format!("{}", (value * 100.0).round() as i32);
        p.text(&pct, &self.gfx.fonts.num, x + w - 36.0, cy - 10.0, 36.0, 20.0, Align::Right, white);
    }

    /// The tab bar along the bottom of the open notch: a track with a tab
    /// (icon and name) per mode, and a highlight that slides to the open one.
    fn draw_tabs(&self, p: &Painter) {
        let alpha = self.tabs_fade.value.clamp(0.0, 1.0);
        if alpha < 0.01 {
            return;
        }
        let (tw, th, _) = self.size_of(View::Expanded);
        let (tx, ty, seg) = tab_bar(tw, th);
        let x0 = self.origin + tx;
        p.rrect(x0, ty, seg * MODES.len() as f32, TAB_H, TAB_H / 2.0, Color::white(0.06 * alpha));
        let hx = x0 + self.tab.value * seg;
        p.rrect(hx + 2.0, ty + 2.0, seg - 4.0, TAB_H - 4.0, (TAB_H - 4.0) / 2.0, Color::white(0.15 * alpha));
        let font = &self.gfx.fonts.label;
        for (i, &m) in MODES.iter().enumerate() {
            let sx = x0 + i as f32 * seg;
            let active = m == self.mode;
            let hovered = self.hovered == Some(Hot::Tab(i));
            if hovered && !active {
                p.rrect(sx + 2.0, ty + 2.0, seg - 4.0, TAB_H - 4.0, (TAB_H - 4.0) / 2.0, Color::white(0.07 * alpha));
            }
            let label = match m {
                Mode::Media if self.media.is_some() => "Media",
                Mode::Media => "Home",
                Mode::Controls => "Controls",
            };
            let c = Color::white(
                if active {
                    0.95
                } else if hovered {
                    0.8
                } else {
                    0.5
                } * alpha,
            );
            let lw = self.gfx.measure(label, font);
            let start = sx + (seg - (14.0 + 6.0 + lw)) / 2.0;
            let cy = ty + TAB_H / 2.0;
            tab_icon(p, &self.gfx.fonts, m, self.media.is_some(), start + 7.0, cy, c);
            p.text(label, font, start + 20.0, ty, lw + 4.0, TAB_H, Align::Left, c);
        }
    }

    fn draw_expanded(&self, p: &Painter, alpha: f32) {
        match self.mode {
            Mode::Media if self.media.is_some() => self.draw_media(p, alpha),
            Mode::Media => self.draw_home(p, alpha),
            Mode::Controls => self.draw_controls(p, alpha),
        }
        self.draw_tasks(p);
        self.draw_tabs(p);
    }

    /// The room the background jobs take, over the tab bar.
    fn tasks_h(&self) -> f32 {
        match self.tasks.list().len() {
            0 => 0.0,
            n => TASK_GAP + n.min(TASKS) as f32 * TASK_ROW + if n > TASKS { TASK_MORE } else { 0.0 },
        }
    }

    /// A background job's news (see `bgtasks`): what to answer it. Nothing
    /// is drawn for it unless the notch is open.
    fn on_task(&mut self, line: &str) -> usize {
        let before = self.tasks.list().len();
        let answer = self.tasks.hear(line);
        self.tasks_changed(before);
        answer
    }

    /// A package's job (see `packages::jobs`), as it is now or over.
    fn on_package_job(&mut self, id: &str, news: crate::packages::jobs::News) {
        use crate::packages::jobs::News;
        let before = self.tasks.list().len();
        match news {
            News::Now(job, j) => {
                let glyph = match crate::packages::get(id) {
                    Some(p) if j.icon.is_empty() => p.glyph(),
                    _ => crate::packages::glyph(&j.icon),
                };
                self.tasks.package_job(id, &job, j, glyph);
            }
            News::End(job) => self.tasks.package_done(id, Some(&job)),
        }
        self.tasks_changed(before);
    }

    /// Jobs of packages that stopped running go with them.
    fn sweep_package_jobs(&mut self) {
        let before = self.tasks.list().len();
        self.tasks.keep_packages(|p| self.hosts.running(p));
        self.tasks_changed(before);
    }

    /// The background jobs changed (there were `before` of them): the open
    /// notch shows it.
    fn tasks_changed(&mut self, before: usize) {
        if self.view == View::Expanded {
            if self.tasks.list().len() != before {
                self.hovered = None;
                self.retarget();
            }
            self.dirty = true;
        }
    }

    /// The background jobs (see `bgtasks`), over the tab bar on every tab:
    /// what each is doing, how far it is, and a Stop if it has one.
    fn draw_tasks(&self, p: &Painter) {
        let alpha = self.tabs_fade.value.clamp(0.0, 1.0);
        let n = self.tasks.list().len();
        if n == 0 || alpha < 0.01 {
            return;
        }
        let fonts = &self.gfx.fonts;
        let (tw, th, _) = self.size_of(View::Expanded);
        let ox = self.origin;
        let top = th - TAB_BAR - self.tasks_h() + TASK_GAP;
        let dim = Color::white(0.55 * alpha);
        p.rrect(ox + 18.0, top - TASK_GAP / 2.0, tw - 36.0, 1.0, 0.0, Color::white(0.08 * alpha));
        for (i, t) in self.tasks.list().iter().take(TASKS).enumerate() {
            let y = top + i as f32 * TASK_ROW;
            if self.hovered == Some(Hot::Task(i)) {
                p.rrect(ox + 14.0, y + 1.0, tw - 28.0, TASK_ROW - 2.0, 8.0, Color::white(0.07 * alpha));
            }
            let c = Color::white(0.8 * alpha);
            let (gx, gy) = (ox + 29.0, y + TASK_ROW / 2.0);
            fluent(p, fonts, t.glyph, gx, gy, 14.0, c, || p.stroke_circle(gx, gy, 5.5, c, 1.4));
            let x0 = ox + 48.0;
            let x1 = ox + tw - 22.0 - if t.can_stop { TASK_STOP } else { 0.0 };
            let note = t.note();
            let nw = if note.is_empty() { 0.0 } else { p.measure(&note, &fonts.small) + 4.0 };
            p.text(&t.state.title, &fonts.label, x0, y + 4.0, x1 - x0 - nw - 8.0, 18.0, Align::Left, Color::white(0.95 * alpha));
            p.text(&note, &fonts.small, x1 - nw, y + 4.0, nw, 18.0, Align::Right, dim);
            // As the song's own bar is.
            p.rrect(x0, y + 26.0, x1 - x0, 4.0, 2.0, Color::white(0.18 * alpha));
            if let Some(f) = t.state.frac.filter(|&f| f > 0.0) {
                p.rrect(x0, y + 26.0, ((x1 - x0) * f).max(4.0), 4.0, 2.0, Color::white(0.9 * alpha));
            }
            if t.can_stop && !t.stopping {
                let hot = self.hovered == Some(Hot::TaskStop(i));
                let (cx, s) = (ox + tw - 18.0 - TASK_STOP / 2.0 + 2.0, 3.6);
                if hot {
                    p.circle(cx, gy, 11.0, Color::white(0.12 * alpha));
                }
                let c = Color::white(if hot { 0.95 } else { 0.5 } * alpha);
                p.line(cx - s, gy - s, cx + s, gy + s, c, 1.4);
                p.line(cx - s, gy + s, cx + s, gy - s, c, 1.4);
            }
        }
        if n > TASKS {
            let y = top + TASKS as f32 * TASK_ROW;
            p.text(&format!("and {} more", n - TASKS), &fonts.small, ox + 48.0, y, tw - 66.0, TASK_MORE, Align::Left, dim);
        }
    }

    fn draw_media(&self, p: &Painter, alpha: f32) {
        let Some(m) = &self.media else { return };
        let ox = self.origin;
        let tw = self.content_w;
        let fonts = &self.gfx.fonts;
        self.draw_art(p, ox + 18.0, 16.0, 64.0, alpha);
        p.text(
            &m.title,
            &fonts.title,
            ox + 96.0,
            18.0,
            tw - 96.0 - 70.0,
            22.0,
            Align::Left,
            Color::white(0.95 * alpha),
        );
        p.text(&m.artist, &fonts.body, ox + 96.0, 40.0, tw - 96.0 - 70.0, 20.0, Align::Left, Color::white(0.6 * alpha));
        let (bar, gap) = (4.4, 3.0);
        let bars_w = BANDS as f32 * bar + (BANDS - 1) as f32 * gap;
        self.draw_bars(p, ox + tw - 18.0 - bars_w, 38.0, bar, gap, 26.0, alpha);

        if matches!(self.peek, Some(PeekKind::Volume | PeekKind::Brightness)) {
            self.draw_level_row(p, ox + 18.0, 94.0, tw - 36.0, self.peek, alpha);
        } else if m.duration > Duration::ZERO {
            let pos = m.position_now();
            let frac = (pos.as_secs_f32() / m.duration.as_secs_f32()).clamp(0.0, 1.0);
            let dim = Color::white(0.5 * alpha);
            p.text(&fmt_time(pos), &fonts.small, ox + 18.0, 86.0, 40.0, 16.0, Align::Left, dim);
            let remaining = format!("-{}", fmt_time(m.duration.saturating_sub(pos)));
            p.text(&remaining, &fonts.small, ox + tw - 58.0, 86.0, 40.0, 16.0, Align::Right, dim);
            let (bx, bw) = (ox + 62.0, tw - 124.0);
            p.rrect(bx, 92.0, bw, 4.0, 2.0, Color::white(0.18 * alpha));
            if frac > 0.0 {
                p.rrect(bx, 92.0, (bw * frac).max(4.0), 4.0, 2.0, Color::white(0.9 * alpha));
            }
        }

        let cy = 124.0;
        let cx = ox + tw / 2.0;
        let white = Color::white(0.95 * alpha);
        // The battery, at the left of the controls (Home has it too): its
        // level, or the time left after a click.
        if let Some((pct, charging)) = self.power {
            let bx = ox + 18.0;
            if self.hovered == Some(Hot::Battery) {
                p.rrect(bx - 6.0, cy - 15.0, 104.0, 30.0, 10.0, Color::white(0.08 * alpha));
            }
            self.draw_battery(p, bx, cy - 6.5, pct, charging, alpha);
            let label = battery_label(pct, charging, self.battery_eta);
            p.text(&label, &fonts.body, bx + 34.0, cy - 10.5, 62.0, 21.0, Align::Left, Color::white(0.7 * alpha));
        }
        // More than one thing with media (your phone and a browser, say): a
        // button to switch between them, at the right of the controls.
        if m.sources > 1 {
            let (sx, sy) = (ox + tw - 18.0 - 17.0, cy);
            if self.hovered == Some(Hot::MediaSource) {
                p.circle(sx, sy, 16.0, Color::white(0.10 * alpha));
            }
            let c = Color::white(0.75 * alpha);
            // Two arrows passing each other.
            p.line(sx - 7.0, sy - 3.5, sx + 6.0, sy - 3.5, c, 1.5);
            p.line(sx + 3.0, sy - 6.5, sx + 6.0, sy - 3.5, c, 1.5);
            p.line(sx + 7.0, sy + 3.5, sx - 6.0, sy + 3.5, c, 1.5);
            p.line(sx - 3.0, sy + 6.5, sx - 6.0, sy + 3.5, c, 1.5);
        }
        for (b, x) in [(Hot::Previous, cx - 60.0), (Hot::PlayPause, cx), (Hot::Next, cx + 60.0)] {
            if self.hovered == Some(b) {
                p.circle(x, cy, 19.0, Color::white(0.12 * alpha));
            }
            match b {
                Hot::Previous => skip(p, x, cy, 16.0, -1.0, white),
                Hot::Next => skip(p, x, cy, 16.0, 1.0, white),
                _ if m.playing => pause(p, x, cy, white),
                _ => play(p, x, cy, white),
            }
        }
    }

    fn draw_home(&self, p: &Painter, alpha: f32) {
        let ox = self.origin;
        let tw = self.content_w;
        let fonts = &self.gfx.fonts;
        let (time, date) = clock(self.cfg.clock_seconds);
        p.text(&time, &fonts.big, ox + 22.0, 10.0, 190.0, 44.0, Align::Left, Color::white(0.95 * alpha));
        if matches!(self.peek, Some(PeekKind::Volume | PeekKind::Brightness)) {
            self.draw_level_row(p, ox + 22.0, 68.0, tw - 44.0, self.peek, alpha);
        } else {
            p.text(&date, &fonts.body, ox + 22.0, 54.0, 200.0, 22.0, Align::Left, Color::white(0.55 * alpha));
        }

        let rx = ox + tw - 22.0 - 150.0;
        if let Some(wx) = &self.weather {
            weather_icon(p, rx + 12.0, 27.0, 24.0, wx.code, wx.day, alpha);
            let unit = if wx.fahrenheit { "F" } else { "C" };
            p.text(
                &format!("{:.0}\u{b0}{unit}", wx.temp),
                &fonts.title,
                rx + 30.0,
                14.0,
                60.0,
                26.0,
                Align::Left,
                Color::white(0.95 * alpha),
            );
            p.text(wx.describe(), &fonts.small, rx + 84.0, 14.0, 66.0, 26.0, Align::Left, Color::white(0.6 * alpha));
            if wx.high.is_finite() && wx.low.is_finite() {
                let hl = format!("H {:.0}\u{b0}  L {:.0}\u{b0}", wx.high, wx.low);
                p.text(&hl, &fonts.small, rx + 30.0, 40.0, 120.0, 16.0, Align::Left, Color::white(0.5 * alpha));
            }
            if !wx.place.is_empty() {
                p.text(&wx.place, &fonts.small, rx + 30.0, 56.0, 120.0, 16.0, Align::Left, Color::white(0.4 * alpha));
            }
        }
        if let Some((pct, charging)) = battery() {
            let (bx, by) = (ox + tw - 22.0 - 28.0, 80.0);
            self.draw_battery(p, bx, by, pct, charging, alpha);
            if self.hovered == Some(Hot::Battery) {
                p.rrect(bx - 86.0, by - 6.0, 118.0, 26.0, 8.0, Color::white(0.07 * alpha));
            }
            let label = battery_label(pct, charging, self.battery_eta);
            p.text(&label, &fonts.body, bx - 82.0, by - 4.0, 76.0, 21.0, Align::Right, Color::white(0.7 * alpha));
        }
    }

    /// The battery glyph: its outline, how full it is and, while it's
    /// charging, a bolt. (`bx`, `by`) is its top left.
    fn draw_battery(&self, p: &Painter, bx: f32, by: f32, pct: u8, charging: bool, alpha: f32) {
        p.stroke_rrect(bx, by, 25.0, 13.0, 3.5, Color::white(0.5 * alpha), 1.2);
        p.rrect(bx + 26.0, by + 4.0, 2.0, 5.0, 1.0, Color::white(0.5 * alpha));
        let c = if charging {
            GREEN.alpha(alpha)
        } else if pct <= 20 {
            Color(1.0, 0.4, 0.35, alpha)
        } else {
            Color::white(0.9 * alpha)
        };
        p.rrect(bx + 2.0, by + 2.0, 21.0 * pct as f32 / 100.0, 9.0, 2.0, c);
        if charging {
            bolt(p, bx + 12.5, by + 6.5, 15.0, alpha);
        }
    }

    fn draw_controls(&self, p: &Painter, alpha: f32) {
        if self.wifi_open || self.bt_open {
            return self.draw_net(p, alpha);
        }
        let ox = self.origin;
        let tw = self.content_w;
        let fonts = &self.gfx.fonts;
        let tile_w = (tw - 36.0 - 16.0) / 3.0;
        let tiles = [
            (Hot::Wifi, "Wi-Fi", self.radios.wifi),
            (Hot::Bluetooth, "Bluetooth", self.radios.bluetooth),
            (Hot::Notifications, "Notifications", None),
        ];
        let net = self.net_icon();
        let amber = Color(1.0, 0.72, 0.28, 1.0);
        for (i, (hot, label, state)) in tiles.into_iter().enumerate() {
            let x = ox + 18.0 + i as f32 * (tile_w + 8.0);
            let y = TILE_Y;
            let hovered = self.hovered == Some(hot);
            // The Wi-Fi tile also speaks for a cable: on a PC with no Wi-Fi it
            // shows the Ethernet link instead of "Unavailable".
            let wired = hot == Hot::Wifi && state.is_none() && !matches!(net, crate::netstate::Icon::NoNetwork);
            let on = state == Some(true) || wired;
            let weak = hot == Hot::Wifi
                && matches!(
                    net,
                    crate::netstate::Icon::WifiNoInternet { .. } | crate::netstate::Icon::EthernetNoInternet
                );
            let tint = if weak { amber } else { theme::accent() };
            let base = if hovered { 0.13 } else { 0.08 };
            p.rrect(x, y, tile_w, TILE_H, 16.0, Color::white(base * alpha));
            if on {
                p.rrect(x, y, tile_w, TILE_H, 16.0, tint.alpha(0.14 * alpha));
                p.stroke_rrect(x + 0.5, y + 0.5, tile_w - 1.0, TILE_H - 1.0, 16.0, tint.alpha(0.55 * alpha), 1.0);
            }
            let (icx, icy) = (x + 25.0, y + TILE_H / 2.0);
            p.circle(icx, icy, 16.0, if on { tint.alpha(alpha) } else { Color::white(0.14 * alpha) });
            let white = Color::white(0.95 * alpha);
            match hot {
                Hot::Wifi => net_glyph(p, fonts, icx, icy, net, white, Color::white(0.32 * alpha)),
                Hot::Bluetooth => {
                    fluent(p, fonts, glyphs::BLUETOOTH, icx, icy, 16.0, white, || bluetooth(p, icx, icy, white))
                }
                _ => fluent(p, fonts, glyphs::RINGER, icx, icy, 16.0, white, || bell(p, icx, icy, white)),
            }
            // The Wi-Fi tile names the network you're on (or says what's
            // wrong), and has a chevron that opens the list of them.
            let joined = (hot == Hot::Wifi)
                .then(|| self.wifi.nets.iter().find(|n| n.connected).map(|n| n.ssid.as_str()))
                .flatten();
            let paired = (hot == Hot::Bluetooth && state == Some(true)).then(|| self.bt_connected()).flatten();
            let status = match (hot, state) {
                (Hot::Notifications, _) => "Open",
                (Hot::Wifi, _) if matches!(net, crate::netstate::Icon::Wifi { .. }) => joined.unwrap_or("Connected"),
                (Hot::Wifi, _) => crate::netstate::label(net).unwrap_or("On"),
                (Hot::Bluetooth, Some(true)) if paired.is_some() => paired.unwrap_or("On"),
                (Hot::Bluetooth, _) if self.radios.bt_stopped => "Stopped",
                (_, Some(true)) => "On",
                (_, Some(false)) => "Off",
                (_, None) => "Unavailable",
            };
            // The Wi-Fi and Bluetooth tiles have a chevron that opens their list.
            let more = match hot {
                Hot::Wifi if state.is_some() => Some(Hot::WifiMore),
                Hot::Bluetooth if state.is_some() => Some(Hot::BtMore),
                _ => None,
            };
            let text_w = if more.is_some() { tile_w - 52.0 - WIFI_MORE_W + 8.0 } else { tile_w - 52.0 };
            p.text(label, &fonts.label, x + 48.0, y + 7.0, text_w, 18.0, Align::Left, white);
            let trouble = weak || (hot == Hot::Bluetooth && self.radios.bt_stopped);
            let sub = if trouble { amber.alpha(alpha) } else { Color::white(0.58 * alpha) };
            p.text(status, &fonts.small, x + 48.0, y + 25.0, text_w, 16.0, Align::Left, sub);
            if let Some(more) = more {
                let mx = x + tile_w - WIFI_MORE_W;
                if self.hovered == Some(more) {
                    p.rrect(mx + 2.0, y + 4.0, WIFI_MORE_W - 6.0, 42.0, 12.0, Color::white(0.10 * alpha));
                }
                let (cx, cy, c) = (mx + WIFI_MORE_W / 2.0 - 1.0, y + TILE_H / 2.0, Color::white(0.75 * alpha));
                fluent(p, fonts, 0xE76C, cx, cy, 16.0, c, || {
                    p.line(cx - 2.5, cy - 5.0, cx + 2.5, cy, c, 1.6);
                    p.line(cx + 2.5, cy, cx - 2.5, cy + 5.0, c, 1.6);
                });
            }
        }
        // Quick toggles: airplane mode, night light, hotspot, Do Not Disturb, auto ducker.
        let qw = (tw - 36.0 - (QUICK.len() - 1) as f32 * 8.0) / QUICK.len() as f32;
        for (i, (label, key)) in QUICK.iter().enumerate() {
            let x = ox + 18.0 + i as f32 * (qw + 8.0);
            let on = self.quick_on(key);
            let hovered = self.hovered == Some(Hot::Quick(i));
            let fill = if on {
                theme::accent().alpha(alpha * if hovered { 1.0 } else { 0.9 })
            } else {
                Color::white(if hovered { 0.13 } else { 0.08 } * alpha)
            };
            p.rrect(x, QUICK_Y, qw, QUICK_BTN_H, 12.0, fill);
            let white = Color::white(0.95 * alpha);
            quick_icon(p, fonts, key, x + qw / 2.0, QUICK_Y + 15.0, white);
            p.text(label, &fonts.small, x + 2.0, QUICK_Y + 25.0, qw - 4.0, 16.0, Align::Center, Color::white(0.9 * alpha));
        }
        // The second row: VPN, Project, Accessibility (each opens a menu).
        let q2 = crate::winset::quick::ROW;
        let q2w = (tw - 36.0 - (q2.len() - 1) as f32 * 8.0) / q2.len() as f32;
        for (i, (label, key)) in q2.iter().enumerate().take(q2.len() * usize::from(self.cfg.quick_more)) {
            let x = ox + 18.0 + i as f32 * (q2w + 8.0);
            let hovered = self.hovered == Some(Hot::Quick2(i));
            p.rrect(x, QUICK2_Y, q2w, QUICK_BTN_H, 12.0, Color::white(if hovered { 0.13 } else { 0.08 } * alpha));
            quick2_icon(p, fonts, key, x + q2w / 2.0, QUICK2_Y + 15.0, Color::white(0.95 * alpha));
            p.text(label, &fonts.small, x + 2.0, QUICK2_Y + 25.0, q2w - 4.0, 16.0, Align::Center, Color::white(0.9 * alpha));
        }
        // Sliders.
        let rows = [
            (Hot::VolumeBar, VOL_CY + self.quick2_h(), self.vol.0, self.vol.1),
            (Hot::BrightnessBar, BRI_CY + self.quick2_h(), self.brightness as f32 / 100.0, !self.brightness_ok),
        ];
        for (hot, cy, value, dim) in rows {
            let white = Color::white(if dim { 0.4 } else { 0.95 } * alpha);
            if hot == Hot::VolumeBar {
                volume_glyph(p, fonts, ox + 27.0, cy, 16.0, value, self.vol.1, white);
            } else {
                fluent(p, fonts, glyphs::BRIGHTNESS, ox + 27.0, cy, 16.0, white, || sun(p, ox + 27.0, cy, 18.0, white));
            }
            let (x0, x1) = (ox + 50.0, ox + tw - 60.0);
            let track_h = if self.hovered == Some(hot) || self.dragging == Some(hot) { 10.0 } else { 8.0 };
            p.rrect(x0, cy - track_h / 2.0, x1 - x0, track_h, track_h / 2.0, Color::white(0.15 * alpha));
            let fill = (x1 - x0) * value.clamp(0.0, 1.0);
            if fill > 0.5 && !(hot == Hot::BrightnessBar && !self.brightness_ok) {
                p.rrect(
                    x0,
                    cy - track_h / 2.0,
                    fill.max(track_h),
                    track_h,
                    track_h / 2.0,
                    Color::white(if dim { 0.35 } else { 0.95 } * alpha),
                );
            }
            let pct = if hot == Hot::BrightnessBar && !self.brightness_ok {
                "\u{2014}".to_string()
            } else {
                format!("{}", (value * 100.0).round() as i32)
            };
            p.text(&pct, &fonts.num, ox + tw - 54.0, cy - 10.0, 36.0, 20.0, Align::Right, white);
        }
        self.draw_mixer(p, alpha);
    }

    /// Where the mixer's rows are: (what, top, height). An app's row is its
    /// name (to mute it) and its slider.
    fn mixer_rows(&self) -> Vec<(Hot, f32, f32)> {
        let mut out = Vec::new();
        if self.mixer.outputs.is_empty() {
            return out;
        }
        let mut y = MIX_TOP + self.quick2_h() + MIX_GAP;
        out.push((Hot::Output, y, MIX_ROW));
        y += MIX_ROW;
        if self.outputs_open {
            for i in 0..self.mixer.outputs.len() {
                out.push((Hot::OutputItem(i), y, MIX_ITEM_H));
                y += MIX_ITEM_H;
            }
        }
        for i in (self.mix_scroll..self.mixer.apps.len()).take(MIX_APPS) {
            out.push((Hot::AppMute(i), y, MIX_ROW));
            out.push((Hot::AppBar(i), y, MIX_ROW));
            y += MIX_ROW;
        }
        out
    }

    /// The mixer under the sliders: the output device (a list of them to
    /// pick from when open), then each app with its own volume.
    fn draw_mixer(&self, p: &Painter, alpha: f32) {
        let ox = self.origin;
        let tw = self.content_w;
        let fonts = &self.gfx.fonts;
        let white = Color::white(0.95 * alpha);
        let dim = Color::white(0.55 * alpha);
        if !self.mixer.outputs.is_empty() {
            p.rrect(ox + 18.0, MIX_TOP + self.quick2_h() + MIX_GAP / 2.0, tw - 36.0, 1.0, 0.0, Color::white(0.08 * alpha));
        }
        // More apps than rows: a thin bar says where in the list these are.
        let apps = self.mixer.apps.len();
        if apps > MIX_APPS {
            let (top, h) = (self.mix_apps_top(), MIX_APPS as f32 * MIX_ROW);
            let (x, thumb) = (ox + tw - 10.0, h * MIX_APPS as f32 / apps as f32);
            let at = (h - thumb) * self.mix_scroll as f32 / (apps - MIX_APPS) as f32;
            p.rrect(x, top + 2.0, 3.0, h - 4.0, 1.5, Color::white(0.08 * alpha));
            p.rrect(x, top + 2.0 + at * (h - 4.0) / h, 3.0, thumb * (h - 4.0) / h, 1.5, Color::white(0.45 * alpha));
        }
        for (hot, y, h) in self.mixer_rows() {
            let cy = y + h / 2.0;
            let hovered = self.hovered == Some(hot);
            match hot {
                Hot::Output => {
                    if hovered && self.mixer.outputs.len() > 1 {
                        p.rrect(ox + 14.0, y + 1.0, tw - 28.0, h - 2.0, 7.0, Color::white(0.07 * alpha));
                    }
                    fluent(p, fonts, glyphs::VOLUME[3], ox + 27.0, cy, 14.0, dim, || {
                        speaker(p, ox + 27.0, cy, 15.0, 1.0, false, dim)
                    });
                    let name = self.mixer.outputs.get(self.mixer.current).map_or("Output", |o| o.name.as_str());
                    p.text(name, &fonts.label, ox + 46.0, y, tw - 46.0 - 44.0, h, Align::Left, white);
                    if self.mixer.outputs.len() > 1 {
                        // Down when the list is closed, up when it's open.
                        let (cx, s) = (ox + tw - 30.0, if self.outputs_open { -1.0 } else { 1.0 });
                        p.line(cx - 4.0, cy - 2.0 * s, cx, cy + 2.0 * s, dim, 1.4);
                        p.line(cx, cy + 2.0 * s, cx + 4.0, cy - 2.0 * s, dim, 1.4);
                    }
                }
                Hot::OutputItem(i) => {
                    if hovered {
                        p.rrect(ox + 30.0, y + 1.0, tw - 48.0, h - 2.0, 6.0, Color::white(0.08 * alpha));
                    }
                    if i == self.mixer.current {
                        p.circle(ox + 40.0, cy, 3.0, theme::accent().alpha(alpha));
                    }
                    let name = &self.mixer.outputs[i].name;
                    p.text(name, &fonts.small, ox + 52.0, y, tw - 52.0 - 24.0, h, Align::Left, white);
                }
                Hot::AppMute(i) => {
                    let a = &self.mixer.apps[i];
                    if hovered {
                        p.rrect(ox + 14.0, y + 2.0, MIX_SLIDER_X - 22.0, h - 4.0, 6.0, Color::white(0.07 * alpha));
                    }
                    let c = if a.muted { dim } else { white };
                    volume_glyph(p, fonts, ox + 27.0, cy, 12.0, a.level, a.muted, c);
                    p.text(&a.name, &fonts.small, ox + 42.0, y, MIX_SLIDER_X - 54.0, h, Align::Left, c);
                }
                Hot::AppBar(i) => {
                    let a = &self.mixer.apps[i];
                    let (x0, x1) = (ox + MIX_SLIDER_X, ox + tw - 60.0);
                    let level = a.level.clamp(0.0, 1.0);
                    let fade = alpha * if a.muted { 0.35 } else { 1.0 };
                    // In the colour of the volume and brightness sliders above.
                    p.level_track(x0, cy, x1 - x0, level, a.heard, Color::white(0.95), fade);
                    let grow = if hovered || self.dragging == Some(hot) { 2.0 } else { 0.0 };
                    p.circle(x0 + (x1 - x0) * level, cy, 6.0 + grow, Color::white(alpha));
                    let pct = format!("{}", (a.level * 100.0).round() as i32);
                    p.text(&pct, &fonts.small, ox + tw - 54.0, y, 36.0, h, Align::Right, dim);
                }
                _ => {}
            }
        }
    }
}

/// How far along (0 to 1) something is that starts at `delay` while `v`, the
/// whole entrance, goes from 0 to 1.
pub(crate) fn stagger(v: f32, delay: f32) -> f32 {
    ((v * 1.8 - delay) / 0.8).clamp(0.0, 1.0)
}

/// Slows to a stop: 0 to 1.
pub(crate) fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

/// Grows from 0 to a little past 1 and settles on 1.
pub(crate) fn pop_out(t: f32) -> f32 {
    let (c1, c3) = (1.70158f32, 2.70158f32);
    let u = t - 1.0;
    1.0 + c3 * u.powi(3) + c1 * u * u
}

// --------------------------------------------------------------- tab bar --

/// The mixer on the Controls tab: where it starts (under the sliders), the
/// gap above it, its rows (the output, each app), the rows of the list of
/// outputs, where the apps' sliders start, and the most apps shown at once
/// (the wheel scrolls to the rest).
/// Controls' Wi-Fi list: a network's row, how many show, the buttons under
/// them, the switch in its header and the chevron on the Wi-Fi tile.
const WIFI_ROW: f32 = 36.0;
const WIFI_ROWS: usize = 6;
const WIFI_BTN_H: f32 = 32.0;
const WIFI_SWITCH_W: f32 = 40.0;
const WIFI_MORE_W: f32 = 26.0;

const MIX_TOP: f32 = 176.0;
const MIX_GAP: f32 = 10.0;
const MIX_ROW: f32 = 28.0;
const MIX_ITEM_H: f32 = 26.0;
const MIX_SLIDER_X: f32 = 160.0;
const MIX_APPS: usize = 5;

/// Background jobs over the tab bar (see `bgtasks`): the gap above them, a
/// job's row, its Stop, the most shown at once, and "and 2 more" under them.
const TASK_GAP: f32 = 10.0;
const TASK_ROW: f32 = 38.0;
const TASK_STOP: f32 = 26.0;
const TASKS: usize = 3;
const TASK_MORE: f32 = 18.0;

/// Height of the open notch's tab bar, and the room it takes at the bottom.
const TAB_H: f32 = 30.0;
const TAB_BAR: f32 = TAB_H + 12.0 + 6.0;

/// Left edge and top of the tab bar in an open notch `tw` x `th`, and the
/// width of one tab.
fn tab_bar(tw: f32, th: f32) -> (f32, f32, f32) {
    let (x0, x1) = (16.0, tw - 16.0);
    (x0, th - TAB_H - 12.0, (x1 - x0) / MODES.len() as f32)
}

/// The little picture on a tab.
fn tab_icon(p: &Painter, f: &Fonts, mode: Mode, media: bool, cx: f32, cy: f32, c: Color) {
    let code = match mode {
        Mode::Media if media => glyphs::MUSIC,
        Mode::Media => glyphs::RECENT,
        Mode::Controls => glyphs::SLIDERS,
    };
    fluent(p, f, code, cx, cy, 14.0, c, || tab_drawn(p, mode, media, cx, cy, c));
}

/// `tab_icon` without the icon font.
fn tab_drawn(p: &Painter, mode: Mode, media: bool, cx: f32, cy: f32, c: Color) {
    match mode {
        Mode::Media if media => {
            // A quaver.
            p.circle(cx - 2.2, cy + 3.6, 2.6, c);
            p.line(cx + 0.2, cy + 3.6, cx + 0.2, cy - 5.6, c, 1.4);
            p.line(cx + 0.2, cy - 5.6, cx + 4.6, cy - 3.4, c, 1.4);
        }
        Mode::Media => {
            // A clock.
            p.stroke_circle(cx, cy, 5.8, c, 1.3);
            p.line(cx, cy, cx, cy - 3.4, c, 1.3);
            p.line(cx, cy, cx + 2.6, cy, c, 1.3);
        }
        Mode::Controls => {
            // Two sliders.
            p.line(cx - 6.0, cy - 2.8, cx + 6.0, cy - 2.8, c, 1.3);
            p.circle(cx - 2.0, cy - 2.8, 2.0, c);
            p.line(cx - 6.0, cy + 2.8, cx + 6.0, cy + 2.8, c, 1.3);
            p.circle(cx + 2.6, cy + 2.8, 2.0, c);
        }
    }
}

// ------------------------------------------------------------------ icons --

/// Double-triangle skip icon; `dir` is 1 for next, -1 for previous.
fn skip(p: &Painter, cx: f32, cy: f32, s: f32, dir: f32, c: Color) {
    let h = s * 0.42;
    let half = s * 0.5;
    for off in [-half, 0.0] {
        let x0 = cx + dir * off;
        let x1 = cx + dir * (off + half);
        p.polygon(&[(x0, cy - h), (x0, cy + h), (x1, cy)], c);
    }
}

fn play(p: &Painter, x: f32, cy: f32, c: Color) {
    p.polygon(&[(x - 6.0, cy - 10.0), (x - 6.0, cy + 10.0), (x + 10.0, cy)], c);
}

fn pause(p: &Painter, x: f32, cy: f32, c: Color) {
    p.rrect(x - 7.0, cy - 9.0, 5.0, 18.0, 1.5, c);
    p.rrect(x + 2.0, cy - 9.0, 5.0, 18.0, 1.5, c);
}

/// The visualizer's level for bar `i` of `n` in a row, from the bass on the
/// left to the treble on the right, blended between the bands.
fn band_at(levels: &[f32; BANDS], i: usize, n: usize) -> f32 {
    let pos = (if n > 1 { i as f32 / (n - 1) as f32 } else { 0.0 }) * (BANDS - 1) as f32;
    let k = (pos.floor() as usize).min(BANDS - 1);
    let next = levels[(k + 1).min(BANDS - 1)];
    (levels[k] + (next - levels[k]) * (pos - k as f32)).clamp(0.0, 1.0)
}

/// An equaliser: `n` bars across `w` from `x`, standing on a faint baseline
/// at `base` and up to `max_h` tall, the bass on the left and the treble
/// on the right.
pub(crate) fn spectrum(p: &Painter, levels: &[f32; BANDS], x: f32, base: f32, w: f32, n: usize, max_h: f32, c: Color) {
    if n == 0 || w <= 0.0 {
        return;
    }
    let line = p.px(1.0);
    p.rrect(x, base - line, w, line, 0.0, c.alpha(0.3));
    let slot = w / n as f32;
    let bar = (slot * 0.62).max(1.0);
    for i in 0..n {
        let h = (max_h * band_at(levels, i, n)).max(line * 2.0).min(max_h);
        let r = (bar / 2.0).min(h / 2.0).min(1.5);
        p.rrect(x + i as f32 * slot + (slot - bar) / 2.0, base - line - h, bar, h, r, c);
    }
}

/// Which of the speaker icon's looks a volume gets (muted, silent, one wave,
/// two waves): see `speaker`.
fn speaker_tier(level: f32, muted: bool) -> u8 {
    if muted {
        0
    } else if level <= 0.01 {
        1
    } else if level <= 0.45 {
        2
    } else {
        3
    }
}

pub(crate) fn speaker(p: &Painter, cx: f32, cy: f32, s: f32, level: f32, muted: bool, c: Color) {
    let (cx, cy) = (p.snap(cx), p.snap(cy));
    let x0 = cx - s * 0.5;
    p.polygon(
        &[
            (x0, cy - s * 0.17),
            (x0 + s * 0.22, cy - s * 0.17),
            (x0 + s * 0.47, cy - s * 0.4),
            (x0 + s * 0.47, cy + s * 0.4),
            (x0 + s * 0.22, cy + s * 0.17),
            (x0, cy + s * 0.17),
        ],
        c,
    );
    let ax = x0 + s * 0.47;
    let stroke = p.px(s * 0.09);
    if muted {
        let (a, b) = (ax + s * 0.2, ax + s * 0.5);
        p.line(a, cy - s * 0.15, b, cy + s * 0.15, c, stroke);
        p.line(a, cy + s * 0.15, b, cy - s * 0.15, c, stroke);
    } else {
        if level > 0.01 {
            p.arc(ax, cy, s * 0.22, -0.8, 0.8, c, stroke);
        }
        if level > 0.45 {
            p.arc(ax, cy, s * 0.42, -0.8, 0.8, c, stroke);
        }
    }
}

/// A lightning bolt `h` tall centred on (cx, cy), on a battery that's
/// plugged in. Edged in dark glass, so it reads over the battery's fill and
/// over an empty one alike.
pub(crate) fn bolt(p: &Painter, cx: f32, cy: f32, h: f32, alpha: f32) {
    const SHAPE: [(f32, f32); 6] =
        [(0.14, -0.5), (-0.3, 0.08), (-0.03, 0.08), (-0.14, 0.5), (0.3, -0.08), (0.03, -0.08)];
    let pts: Vec<(f32, f32)> = SHAPE.iter().map(|&(x, y)| (cx + x * h, cy + y * h)).collect();
    p.polygon_edged(&pts, Color::white(0.97 * alpha), Color(0.0, 0.0, 0.0, 0.55 * alpha), h * 0.18);
}

fn sun(p: &Painter, cx: f32, cy: f32, s: f32, c: Color) {
    p.circle(cx, cy, s * 0.2, c);
    for i in 0..8 {
        let a = i as f32 * std::f32::consts::FRAC_PI_4;
        let (dx, dy) = (a.cos(), a.sin());
        p.line(cx + dx * s * 0.32, cy + dy * s * 0.32, cx + dx * s * 0.46, cy + dy * s * 0.46, c, s * 0.09);
    }
}

/// The picture for how the PC is connected (see `netstate::pick`): `c` for
/// what's lit, `dim` for what isn't.
pub(crate) fn net_icon(p: &Painter, cx: f32, cy: f32, icon: crate::netstate::Icon, c: Color, dim: Color) {
    use crate::netstate::Icon;
    let amber = Color(1.0, 0.72, 0.28, c.3.max(0.0));
    // Three arcs over a dot, `lit` of them in `c`.
    let arcs = |lit: u8, dot: Color| {
        let base = cy + 6.0;
        for (i, r) in [4.5f32, 8.0, 11.5].into_iter().enumerate() {
            p.arc(cx, base, r, -2.4, -0.74, if (i as u8) < lit { c } else { dim }, 1.8);
        }
        p.circle(cx, base, 1.7, dot);
    };
    // A small round badge in the lower right.
    let badge = |col: Color| {
        p.circle(cx + 8.0, cy + 8.0, 5.5, col);
        p.line(cx + 8.0, cy + 5.2, cx + 8.0, cy + 8.2, Color(0.1, 0.1, 0.1, c.3), 1.5);
        p.circle(cx + 8.0, cy + 10.2, 0.9, Color(0.1, 0.1, 0.1, c.3));
    };
    let plug = |col: Color| {
        p.stroke_rrect(cx - 6.5, cy - 7.0, 13.0, 10.0, 2.0, col, 1.6);
        for dx in [-3.0f32, 0.0, 3.0] {
            p.line(cx + dx, cy - 7.0, cx + dx, cy - 3.5, col, 1.3);
        }
        p.line(cx, cy + 3.0, cx, cy + 8.0, col, 1.6);
    };
    match icon {
        Icon::Wifi { lit } => arcs(lit, c),
        Icon::WifiNoInternet { lit } => {
            arcs(lit, c);
            badge(amber);
        }
        Icon::WifiOff => {
            arcs(0, dim);
            p.line(cx - 8.0, cy - 7.0, cx + 8.0, cy + 9.0, c, 1.8);
        }
        Icon::Searching => {
            arcs(0, dim);
            // Three dots for "looking".
            for dx in [-4.0f32, 0.0, 4.0] {
                p.circle(cx + dx, cy - 9.0, 1.1, c);
            }
        }
        Icon::NotConnected => {
            arcs(1, c);
            // A small cross where the other arcs would be.
            p.line(cx + 4.0, cy + 3.0, cx + 9.0, cy + 8.0, amber, 1.6);
            p.line(cx + 9.0, cy + 3.0, cx + 4.0, cy + 8.0, amber, 1.6);
        }
        Icon::Ethernet => plug(c),
        Icon::EthernetNoInternet => {
            plug(c);
            badge(amber);
        }
        Icon::Globe => {
            p.stroke_circle(cx, cy, 8.0, c, 1.5);
            p.line(cx - 8.0, cy, cx + 8.0, cy, c, 1.2);
            p.arc(cx, cy, 8.0, -1.9, 1.9, c, 1.2);
            p.line(cx, cy - 8.0, cx, cy + 8.0, c, 1.2);
        }
        Icon::NoNetwork => {
            p.stroke_circle(cx, cy, 8.0, c, 1.5);
            p.line(cx - 8.0, cy, cx + 8.0, cy, c, 1.2);
            p.line(cx - 7.0, cy - 8.0, cx + 7.0, cy + 8.0, c, 1.8);
        }
        Icon::Airplane => airplane(p, cx, cy, c),
    }
}

/// A plane seen from above.
fn airplane(p: &Painter, cx: f32, cy: f32, c: Color) {
    p.line(cx, cy - 8.0, cx, cy + 8.0, c, 2.4);
    p.line(cx, cy - 1.0, cx - 8.5, cy + 4.0, c, 2.0);
    p.line(cx, cy - 1.0, cx + 8.5, cy + 4.0, c, 2.0);
    p.line(cx, cy + 6.5, cx - 4.0, cy + 9.0, c, 1.6);
    p.line(cx, cy + 6.5, cx + 4.0, cy + 9.0, c, 1.6);
}

/// Glyphs of Windows' icon font (Segoe Fluent Icons), as Windows' own quick
/// settings draw them.
mod glyphs {
    pub const WIFI: u32 = 0xE701;
    pub const WIFI1: u32 = 0xE872;
    pub const WIFI2: u32 = 0xE873;
    pub const ETHERNET: u32 = 0xE839;
    pub const GLOBE: u32 = 0xE774;
    pub const AIRPLANE: u32 = 0xE709;
    pub const BLUETOOTH: u32 = 0xE702;
    pub const RINGER: u32 = 0xEA8F;
    pub const RINGER_SILENT: u32 = 0xE7ED;
    pub const MOON: u32 = 0xE708;
    pub const HOTSPOT: u32 = 0xE88A;
    pub const VPN: u32 = 0xE705;
    pub const PROJECT: u32 = 0xF117;
    pub const ACCESS: u32 = 0xE776;
    pub const VOLUME: [u32; 4] = [0xE74F, 0xE992, 0xE993, 0xE995];
    pub const BRIGHTNESS: u32 = 0xE706;
    pub const MUSIC: u32 = 0xE8D6;
    pub const RECENT: u32 = 0xE823;
    pub const SLIDERS: u32 = 0xE9E9;
}

/// Glyph `code` of Windows' icon font centred on (cx, cy), `size` px; where
/// the font isn't there (an old Windows), `fallback` draws it instead.
/// A clip's length for a pop-up: "45 s", "1:05", "1:02:03".
fn hms(secs: u32) -> String {
    match secs {
        0..60 => format!("{secs} s"),
        60..3600 => format!("{}:{:02}", secs / 60, secs % 60),
        _ => format!("{}:{:02}:{:02}", secs / 3600, (secs / 60) % 60, secs % 60),
    }
}

pub(crate) fn fluent(
    p: &Painter,
    f: &Fonts,
    code: u32,
    cx: f32,
    cy: f32,
    size: f32,
    c: Color,
    fallback: impl FnOnce(),
) {
    match (&f.icons, char::from_u32(code)) {
        (Some(font), Some(ch)) => {
            let k = size / 16.0;
            let (cx, cy) = (p.snap(cx), p.snap(cy));
            let draw = || p.text(&ch.to_string(), font, cx - 16.0, cy - 16.0, 32.0, 32.0, Align::Center, c);
            if (k - 1.0).abs() < 0.01 {
                draw();
            } else {
                p.scaled(k, cx, cy, draw);
            }
        }
        _ => fallback(),
    }
}

/// The speaker at a volume (see `speaker_tier`), in Windows' icon font.
fn volume_glyph(p: &Painter, f: &Fonts, cx: f32, cy: f32, size: f32, level: f32, muted: bool, c: Color) {
    let code = glyphs::VOLUME[speaker_tier(level, muted) as usize];
    fluent(p, f, code, cx, cy, size, c, || speaker(p, cx, cy, size * 1.1, level, muted, c));
}

/// The network's picture on Controls' Wi-Fi tile, in Windows' icon font
/// where it has one (the states it hasn't are drawn, see `net_icon`).
fn net_glyph(p: &Painter, f: &Fonts, cx: f32, cy: f32, icon: crate::netstate::Icon, c: Color, dim: Color) {
    use crate::netstate::Icon;
    let fallback = || net_icon(p, cx, cy, icon, c, dim);
    match icon {
        Icon::Wifi { lit } => {
            // The unlit arcs dim, under the lit ones.
            if lit < 3 {
                fluent(p, f, glyphs::WIFI, cx, cy, 16.0, dim, || {});
            }
            let code = match lit {
                0 | 1 => glyphs::WIFI1,
                2 => glyphs::WIFI2,
                _ => glyphs::WIFI,
            };
            fluent(p, f, code, cx, cy, 16.0, c, fallback);
        }
        Icon::Ethernet => fluent(p, f, glyphs::ETHERNET, cx, cy, 16.0, c, fallback),
        Icon::Globe => fluent(p, f, glyphs::GLOBE, cx, cy, 16.0, c, fallback),
        Icon::Airplane => fluent(p, f, glyphs::AIRPLANE, cx, cy, 16.0, c, fallback),
        _ => fallback(),
    }
}

/// The picture on one of the second row's buttons (see `winset::quick::ROW`).
fn quick2_icon(p: &Painter, f: &Fonts, key: &str, cx: f32, cy: f32, c: Color) {
    let code = match key {
        "vpn" => glyphs::VPN,
        "project" => glyphs::PROJECT,
        _ => glyphs::ACCESS,
    };
    fluent(p, f, code, cx, cy, 16.0, c, || quick2_drawn(p, key, cx, cy, c));
}

/// `quick2_icon` without the icon font.
fn quick2_drawn(p: &Painter, key: &str, cx: f32, cy: f32, c: Color) {
    match key {
        "vpn" => {
            // A shield.
            p.line(cx - 6.0, cy - 6.0, cx, cy - 8.0, c, 1.7);
            p.line(cx, cy - 8.0, cx + 6.0, cy - 6.0, c, 1.7);
            p.line(cx - 6.0, cy - 6.0, cx - 5.0, cy + 2.0, c, 1.7);
            p.line(cx + 6.0, cy - 6.0, cx + 5.0, cy + 2.0, c, 1.7);
            p.line(cx - 5.0, cy + 2.0, cx, cy + 8.0, c, 1.7);
            p.line(cx + 5.0, cy + 2.0, cx, cy + 8.0, c, 1.7);
        }
        "project" => {
            // Two screens, one in front of the other.
            p.stroke_rrect(cx - 8.0, cy - 7.0, 11.0, 8.0, 1.5, c, 1.5);
            p.stroke_rrect(cx - 3.0, cy - 2.0, 11.0, 8.0, 1.5, c, 1.5);
        }
        _ => {
            // A person with their arms out.
            p.circle(cx, cy - 6.0, 2.2, c);
            p.line(cx - 7.0, cy - 2.0, cx + 7.0, cy - 2.0, c, 1.8);
            p.line(cx, cy - 2.0, cx, cy + 3.0, c, 1.8);
            p.line(cx, cy + 3.0, cx - 4.0, cy + 9.0, c, 1.8);
            p.line(cx, cy + 3.0, cx + 4.0, cy + 9.0, c, 1.8);
        }
    }
}

/// The picture on one of Controls' quick toggles (see `QUICK`).
fn quick_icon(p: &Painter, f: &Fonts, key: &str, cx: f32, cy: f32, c: Color) {
    let code = match key {
        "win_airplane" => glyphs::AIRPLANE,
        "win_night" => glyphs::MOON,
        "win_hotspot" => glyphs::HOTSPOT,
        "win_dnd" => glyphs::RINGER_SILENT,
        _ => glyphs::VOLUME[2],
    };
    fluent(p, f, code, cx, cy, 16.0, c, || quick_drawn(p, key, cx, cy, c));
}

/// `quick_icon` without the icon font.
fn quick_drawn(p: &Painter, key: &str, cx: f32, cy: f32, c: Color) {
    match key {
        "win_airplane" => airplane(p, cx, cy, c),
        "win_night" => {
            // A crescent moon.
            p.arc(cx, cy, 6.0, 0.7, 5.6, c, 2.8);
        }
        "win_hotspot" => {
            p.circle(cx, cy, 2.0, c);
            for r in [5.0f32, 8.5] {
                p.arc(cx, cy, r, -0.7, 0.7, c, 1.6);
                p.arc(cx, cy, r, std::f32::consts::PI - 0.7, std::f32::consts::PI + 0.7, c, 1.6);
            }
        }
        "win_dnd" => {
            p.stroke_circle(cx, cy, 7.5, c, 1.7);
            p.line(cx - 3.5, cy, cx + 3.5, cy, c, 2.0);
        }
        _ => speaker(p, cx, cy, 15.0, 0.4, false, c),
    }
}

#[allow(dead_code)]
fn wifi(p: &Painter, cx: f32, cy: f32, c: Color) {
    let base = cy + 5.0;
    let (a0, a1) = (-2.4, -0.74);
    for r in [4.5, 8.5] {
        p.arc(cx, base, r, a0, a1, c, 1.8);
    }
    p.circle(cx, base, 1.6, c);
}

/// Signal strength: four bars rising to the right, `n` of them lit.
/// The "Recording <game>" pop-up, with Switch back (and longer to press it)
/// when another game was just put on hold for this one.
fn two_games_note(text: String, offer_back: bool) -> CapNote {
    let (kind, ms) = if offer_back { (CapKind::SwitchBack, 6000) } else { (CapKind::Recording, 2500) };
    CapNote { kind, text, path: None, hot: false, ms }
}

/// The chip a clips pop-up offers to click (the whole pop-up takes the click).
fn cap_action(n: &CapNote) -> Option<&'static str> {
    match n.kind {
        CapKind::Saved | CapKind::Shot if n.path.is_some() => Some("Open"),
        CapKind::Problem if n.path.as_ref().is_some_and(|p| p.as_os_str() == "--clips-import") => Some("Open"),
        CapKind::Problem => Some("Settings"),
        CapKind::Update => Some("Update anyway"),
        CapKind::SwitchBack => Some("Switch back"),
        CapKind::Switch => Some("Switch"),
        _ => None,
    }
}

fn signal_bars(p: &Painter, x: f32, cy: f32, n: u32, c: Color, alpha: f32) {
    for i in 0..4u32 {
        let h = 4.0 + i as f32 * 3.5;
        let lit = i < n;
        let col = if lit { c } else { Color::white(0.18 * alpha) };
        p.rrect(x - 8.0 + i as f32 * 4.5, cy + 7.0 - h, 3.0, h, 1.0, col);
    }
}

/// A small padlock (a secured network).
fn padlock(p: &Painter, cx: f32, cy: f32, c: Color) {
    p.rrect(cx - 4.5, cy - 1.0, 9.0, 7.0, 1.5, c);
    p.arc(cx, cy - 1.0, 3.0, std::f32::consts::PI, std::f32::consts::TAU, c, 1.4);
}

fn bluetooth(p: &Painter, cx: f32, cy: f32, c: Color) {
    let pts = [
        (cx - 4.0, cy - 4.0),
        (cx + 4.0, cy + 4.0),
        (cx, cy + 8.0),
        (cx, cy - 8.0),
        (cx + 4.0, cy - 4.0),
        (cx - 4.0, cy + 4.0),
    ];
    for w in pts.windows(2) {
        p.line(w[0].0, w[0].1, w[1].0, w[1].1, c, 1.6);
    }
}

/// A small picture of a Bluetooth device's kind: headphones, a mouse, a phone,
/// or the Bluetooth mark.
pub(crate) fn device_glyph(p: &Painter, f: &Fonts, cx: f32, cy: f32, kind: bt::Kind, c: Color) {
    let code = match kind {
        bt::Kind::Audio => 0xE7F6,
        bt::Kind::Input => 0xE962,
        bt::Kind::Phone => 0xE8EA,
        bt::Kind::Other => 0xE702,
    };
    if f.icons.is_some() {
        fluent(p, f, code, cx, cy, 16.0, c, || {});
        return;
    }
    match kind {
        bt::Kind::Audio => {
            // A headband over two ear cups.
            let pts: Vec<(f32, f32)> = (0..=8)
                .map(|i| std::f32::consts::PI * (1.0 + i as f32 / 8.0))
                .map(|t| (cx + 6.5 * t.cos(), cy + 1.0 + 7.0 * t.sin()))
                .collect();
            for w in pts.windows(2) {
                p.line(w[0].0, w[0].1, w[1].0, w[1].1, c, 1.5);
            }
            p.rrect(cx - 8.0, cy + 1.0, 4.0, 6.5, 1.5, c);
            p.rrect(cx + 4.0, cy + 1.0, 4.0, 6.5, 1.5, c);
        }
        bt::Kind::Input => {
            p.stroke_rrect(cx - 4.5, cy - 7.0, 9.0, 14.0, 4.5, c, 1.4);
            p.line(cx, cy - 7.0, cx, cy - 2.5, c, 1.2);
        }
        bt::Kind::Phone => {
            p.stroke_rrect(cx - 4.5, cy - 7.5, 9.0, 15.0, 2.0, c, 1.4);
            p.line(cx - 1.5, cy + 5.0, cx + 1.5, cy + 5.0, c, 1.2);
        }
        bt::Kind::Other => bluetooth(p, cx, cy, c),
    }
}

fn bell(p: &Painter, cx: f32, cy: f32, c: Color) {
    p.rrect(cx - 5.0, cy - 7.0, 10.0, 11.0, 5.0, c);
    p.rrect(cx - 7.0, cy + 2.0, 14.0, 2.5, 1.2, c);
    p.circle(cx, cy + 6.5, 1.8, c);
}

fn cloud(p: &Painter, cx: f32, cy: f32, s: f32, c: Color) {
    p.circle(cx - s * 0.18, cy + s * 0.04, s * 0.2, c);
    p.circle(cx + s * 0.05, cy - s * 0.08, s * 0.26, c);
    p.circle(cx + s * 0.25, cy + s * 0.08, s * 0.17, c);
    p.rrect(cx - s * 0.38, cy + s * 0.04, s * 0.8, s * 0.21, s * 0.1, c);
}

pub(crate) fn weather_icon(p: &Painter, cx: f32, cy: f32, s: f32, code: u32, day: bool, alpha: f32) {
    let sun_c = Color(1.0, 0.8, 0.3, alpha);
    let cloud_c = Color(0.85, 0.87, 0.9, alpha);
    let drop_c = Color(0.45, 0.7, 1.0, alpha);
    let sky = |p: &Painter, x: f32, y: f32, r: f32| {
        if day {
            sun(p, x, y, r * 2.4, sun_c);
        } else {
            p.circle(x, y, r, Color(0.92, 0.92, 0.85, alpha));
            p.circle(x + r * 0.45, y - r * 0.3, r * 0.85, BLACK);
        }
    };
    match code {
        0 | 1 => sky(p, cx, cy, s * 0.3),
        2 => {
            sky(p, cx + s * 0.2, cy - s * 0.18, s * 0.22);
            cloud(p, cx - s * 0.05, cy + s * 0.08, s * 0.8, cloud_c);
        }
        3 | 45 | 48 => cloud(p, cx, cy, s, cloud_c),
        71..=77 | 85 | 86 => {
            cloud(p, cx, cy - s * 0.12, s * 0.9, cloud_c);
            for i in 0..3 {
                p.circle(cx - s * 0.22 + i as f32 * s * 0.22, cy + s * 0.34, s * 0.06, Color::white(alpha));
            }
        }
        95..=99 => {
            cloud(p, cx, cy - s * 0.12, s * 0.9, cloud_c);
            p.polygon(
                &[
                    (cx, cy + s * 0.12),
                    (cx - s * 0.12, cy + s * 0.34),
                    (cx, cy + s * 0.32),
                    (cx - s * 0.06, cy + s * 0.5),
                ],
                sun_c,
            );
        }
        51..=67 | 80..=82 => {
            cloud(p, cx, cy - s * 0.12, s * 0.9, cloud_c);
            for i in 0..3 {
                let x = cx - s * 0.22 + i as f32 * s * 0.22;
                p.line(x, cy + s * 0.24, x - s * 0.06, cy + s * 0.42, drop_c, s * 0.07);
            }
        }
        _ => cloud(p, cx, cy, s, cloud_c),
    }
}

#[cfg(test)]
mod setting_of_tests {
    use super::*;

    #[test]
    fn every_notch_button_has_a_settings_page() {
        let mut hots = vec![Hot::Wifi, Hot::Bluetooth, Hot::Notifications, Hot::VolumeBar, Hot::BrightnessBar];
        hots.extend([Hot::Output, Hot::AppBar(0), Hot::Battery]);
        hots.extend((0..QUICK.len()).map(Hot::Quick));
        hots.extend((0..crate::winset::quick::ROW.len()).map(Hot::Quick2));
        for hot in hots {
            let at = setting_of(hot).expect("no settings for a button");
            if !at.key.is_empty() {
                assert!(crate::settings::tree::home_of(at.key).is_some(), "{} is on no page", at.key);
            }
        }
    }
}
