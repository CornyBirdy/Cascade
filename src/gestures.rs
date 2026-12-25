//! Touchpad gestures, Cascade's own: three- and four-finger swipes and taps
//! on a precision touchpad, as Windows' Settings > Touchpad sets them up
//! (swipe up for Task View, down for the desktop, sideways through your
//! apps or desktops, a tap for Start), but doing Cascade's things. With
//! Cascade as the shell Windows' own gestures have nothing to talk to (Task
//! View, the desktop, Alt+Tab, search and the notification centre are all
//! Explorer's), so these take over.
//!
//! The touchpad is read as Windows' own gesture code reads it: its raw HID
//! reports (`WM_INPUT` with `RIDEV_INPUTSINK`, so they come whatever window
//! is in front), a contact at a time, put together into frames of fingers.
//!
//! Who acts on a gesture: Cascade, for a gesture given an action here, when
//! it's the shell or when Windows' own gesture of that kind is set to
//! Nothing (Settings > Bluetooth & devices > Touchpad, also on Cascade's
//! Touchpad page); otherwise Windows, so nothing happens twice. "Windows'
//! own" as the action always leaves it to Windows.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use windows::core::w;
use windows::Win32::Devices::HumanInterfaceDevice::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Input::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::{config, msg};

// --------------------------------------------------------------- settings --

/// The gestures, as they're kept (`3_up`...) and on the settings page.
pub const GESTURES: [&str; 8] = ["3_up", "3_down", "3_side", "3_tap", "4_up", "4_down", "4_side", "4_tap"];

/// What a gesture can do: (saved name, label). Which are offered depends on
/// the gesture (see `choices`).
pub const ACTIONS: &[(&str, &str)] = &[
    ("windows", "Windows' own"),
    ("none", "Nothing"),
    ("taskview", "Task View"),
    ("desktop", "Show the desktop"),
    ("apps", "Switch apps"),
    ("desktops", "Switch desktops"),
    ("start", "Start menu"),
    ("widgets", "Widgets and notifications"),
    ("controls", "Controls"),
    ("volume", "Volume up and down"),
    ("media", "Music: play and pause, or next and previous"),
    ("middle", "Middle mouse button"),
    ("back", "Back and forward"),
];

/// The actions that make sense for `gesture`.
pub fn choices(gesture: &str) -> Vec<(&'static str, &'static str)> {
    let names: &[&str] = if gesture.ends_with("_side") {
        &["apps", "desktops", "volume", "media", "back", "none", "windows"]
    } else if gesture.ends_with("_tap") {
        &["start", "widgets", "controls", "taskview", "media", "middle", "none", "windows"]
    } else {
        &["taskview", "desktop", "start", "widgets", "controls", "volume", "none", "windows"]
    };
    names.iter().filter_map(|n| ACTIONS.iter().find(|(a, _)| a == n).copied()).collect()
}

/// As Windows sets them up out of the box, but Cascade's.
fn default_action(gesture: &str) -> &'static str {
    match gesture {
        "3_up" | "4_up" => "taskview",
        "3_down" | "4_down" => "desktop",
        "3_side" => "apps",
        "4_side" => "desktops",
        "3_tap" => "start",
        "4_tap" => "widgets",
        _ => "none",
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Setup {
    pub on: bool,
    actions: HashMap<String, String>,
}

impl Setup {
    pub fn action(&self, gesture: &str) -> &str {
        self.actions.get(gesture).map(String::as_str).unwrap_or_else(|| default_action(gesture))
    }
}

static SETUP: Mutex<Option<Setup>> = Mutex::new(None);
static RUNNING: AtomicBool = AtomicBool::new(false);
/// Switch apps is going on from a sideways swipe (no Alt key is held for it).
static SWITCHING: AtomicBool = AtomicBool::new(false);

/// Whether Cascade's Alt+Tab is open from a swipe, so it stays open without Alt held.
pub fn switching() -> bool {
    SWITCHING.load(Ordering::Relaxed)
}

fn path() -> std::path::PathBuf {
    config::dir().join("gestures")
}

fn parse(text: &str) -> Setup {
    let mut s = Setup { on: true, actions: HashMap::new() };
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        let (k, v) = (k.trim(), v.trim());
        if k == "on" {
            s.on = v != "false";
        } else if GESTURES.contains(&k) && choices(k).iter().any(|(a, _)| *a == v) {
            s.actions.insert(k.to_string(), v.to_string());
        }
    }
    s
}

pub fn settings() -> Setup {
    SETUP
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(|| parse(&std::fs::read_to_string(path()).unwrap_or_default()))
        .clone()
}

pub fn update(f: impl FnOnce(&mut Setup)) {
    let mut s = settings();
    f(&mut s);
    *SETUP.lock().unwrap_or_else(|e| e.into_inner()) = Some(s.clone());
    let mut text = format!("on={}\n", s.on);
    for g in GESTURES {
        text.push_str(&format!("{g}={}\n", s.action(g)));
    }
    let _ = std::fs::write(path(), text);
    start();
}

pub fn set_action(gesture: &str, action: &str) {
    let (g, a) = (gesture.to_string(), action.to_string());
    update(|s| {
        s.actions.insert(g, a);
    });
}

/// The label of `gesture`'s action now.
pub fn label(gesture: &str) -> String {
    let a = settings().action(gesture).to_string();
    ACTIONS.iter().find(|(n, _)| *n == a).map_or(a, |(_, l)| l.to_string())
}

/// Starts reading the touchpad if gestures are on (and isn't already).
pub fn start() {
    if settings().on && !RUNNING.swap(true, Ordering::AcqRel) {
        crate::named("gestures", run);
    }
}

// --------------------------------------------------------------- the pad --

/// One finger collection of a touchpad's reports: its link collection, and
/// the logical range of X and Y.
#[derive(Clone, Copy)]
struct Finger {
    link: u16,
    x: (i32, i32),
    y: (i32, i32),
}

struct Pad {
    pre: Vec<u8>,
    fingers: Vec<Finger>,
}

impl Pad {
    fn data(&self) -> PHIDP_PREPARSED_DATA {
        PHIDP_PREPARSED_DATA(self.pre.as_ptr() as isize)
    }
}

/// Reads a touchpad's report layout (once per device).
unsafe fn describe(device: HANDLE) -> Option<Pad> {
    let mut size = 0u32;
    GetRawInputDeviceInfoW(Some(device), RIDI_PREPARSEDDATA, None, &mut size);
    if size == 0 {
        return None;
    }
    let mut pre = vec![0u8; size as usize];
    if GetRawInputDeviceInfoW(Some(device), RIDI_PREPARSEDDATA, Some(pre.as_mut_ptr() as *mut _), &mut size) == u32::MAX
    {
        return None;
    }
    let data = PHIDP_PREPARSED_DATA(pre.as_ptr() as isize);
    let mut caps = HIDP_CAPS::default();
    if HidP_GetCaps(data, &mut caps) != HIDP_STATUS_SUCCESS {
        return None;
    }
    let mut n = caps.NumberInputValueCaps;
    let mut values = vec![HIDP_VALUE_CAPS::default(); n as usize];
    if HidP_GetValueCaps(HidP_Input, values.as_mut_ptr(), &mut n, data) != HIDP_STATUS_SUCCESS {
        return None;
    }
    let usage = |v: &HIDP_VALUE_CAPS| if v.IsRange { v.Anonymous.Range.UsageMin } else { v.Anonymous.NotRange.Usage };
    let mut fingers: Vec<Finger> = Vec::new();
    for v in &values[..n as usize] {
        if v.UsagePage != 0x01 || v.LinkCollection == 0 {
            continue;
        }
        let range = (v.LogicalMin, v.LogicalMax.max(v.LogicalMin + 1));
        let f = match fingers.iter().position(|f| f.link == v.LinkCollection) {
            Some(i) => &mut fingers[i],
            None => {
                fingers.push(Finger { link: v.LinkCollection, x: (0, 1), y: (0, 1) });
                fingers.last_mut().unwrap()
            }
        };
        match usage(v) {
            0x30 => f.x = range,
            0x31 => f.y = range,
            _ => {}
        }
    }
    fingers.retain(|f| f.x.1 > 1 && f.y.1 > 1);
    (!fingers.is_empty()).then_some(Pad { pre, fingers })
}

/// A finger on the pad: its contact id, whether it's touching, and where (0..1).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Contact {
    id: u32,
    tip: bool,
    x: f32,
    y: f32,
}

/// The fingers in one report, and how many the frame it starts has (0: it
/// carries on the frame before, as touchpads in hybrid mode send them).
unsafe fn read_report(pad: &Pad, report: &mut [u8]) -> (u32, Vec<Contact>) {
    let data = pad.data();
    let mut count = 0u32;
    let _ = HidP_GetUsageValue(HidP_Input, 0x0D, None, 0x54, &mut count, data, report);
    let mut out = Vec::new();
    for f in &pad.fingers {
        let (mut x, mut y, mut id) = (0u32, 0u32, 0u32);
        if HidP_GetUsageValue(HidP_Input, 0x01, Some(f.link), 0x30, &mut x, data, report) != HIDP_STATUS_SUCCESS {
            continue;
        }
        let _ = HidP_GetUsageValue(HidP_Input, 0x01, Some(f.link), 0x31, &mut y, data, report);
        let _ = HidP_GetUsageValue(HidP_Input, 0x0D, Some(f.link), 0x51, &mut id, data, report);
        let mut usages = [0u16; 16];
        let mut len = usages.len() as u32;
        let tip = HidP_GetUsages(HidP_Input, 0x0D, Some(f.link), usages.as_mut_ptr(), &mut len, data, report)
            == HIDP_STATUS_SUCCESS
            && usages[..len as usize].contains(&0x42);
        let norm = |v: u32, (lo, hi): (i32, i32)| ((v as i32 - lo) as f32 / (hi - lo) as f32).clamp(0.0, 1.0);
        out.push(Contact { id, tip, x: norm(x, f.x), y: norm(y, f.y) });
    }
    (count, out)
}

/// Puts contacts from reports together into whole frames.
#[derive(Default)]
struct Frames {
    expected: usize,
    got: Vec<Contact>,
}

impl Frames {
    /// The frame this report completes, if it does.
    fn add(&mut self, count: u32, contacts: Vec<Contact>) -> Option<Vec<Contact>> {
        if count > 0 {
            self.expected = count as usize;
            self.got.clear();
        } else if self.expected == 0 {
            return None;
        }
        for c in contacts {
            if self.got.len() < self.expected && !self.got.iter().any(|g| g.id == c.id) {
                self.got.push(c);
            }
        }
        (self.got.len() >= self.expected).then(|| {
            self.expected = 0;
            std::mem::take(&mut self.got)
        })
    }
}

// --------------------------------------------------------- recognising --

/// How far fingers move (a share of the pad) before it's a swipe, and how
/// far each further step of Switch apps is.
const SWIPE: f32 = 0.12;
const STEP: f32 = 0.10;
/// A tap: fingers down and up within this, moving less than `TAP_MOVE`.
const TAP_MS: u128 = 350;
const TAP_MOVE: f32 = 0.04;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Dir {
    Up,
    Down,
    Left,
    Right,
}

/// What the recogniser asks for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    /// A swipe of `fingers` (3 or 4) went this way.
    Swipe(usize, Dir),
    /// Still going sideways after a swipe: one more step (true: right).
    Step(bool),
    /// The fingers came off after a swipe (ends Switch apps).
    Done,
    /// A tap of `fingers`.
    Tap(usize),
}

struct Track {
    fingers: usize,
    start: (f32, f32),
    last: (f32, f32),
    down: usize,
    since: Instant,
    moved: f32,
    swiped: Option<Dir>,
    anchor: f32,
    lifting: bool,
}

#[derive(Default)]
struct Recogniser {
    track: Option<Track>,
}

impl Recogniser {
    fn frame(&mut self, contacts: &[Contact], now: Instant) -> Vec<Event> {
        let down: Vec<&Contact> = contacts.iter().filter(|c| c.tip).collect();
        let mut out = Vec::new();
        let centre = if down.is_empty() {
            None
        } else {
            let n = down.len() as f32;
            Some((down.iter().map(|c| c.x).sum::<f32>() / n, down.iter().map(|c| c.y).sum::<f32>() / n))
        };
        match (&mut self.track, centre) {
            (None, Some(c)) if down.len() >= 3 => {
                self.track = Some(Track {
                    fingers: down.len().min(4),
                    start: c,
                    last: c,
                    down: down.len(),
                    since: now,
                    moved: 0.0,
                    swiped: None,
                    anchor: c.0,
                    lifting: false,
                });
            }
            (Some(t), Some(c)) => {
                if down.len() != t.down {
                    // A finger came or went: the middle of the fingers jumps,
                    // which isn't movement.
                    let jump = (c.0 - t.last.0, c.1 - t.last.1);
                    t.start = (t.start.0 + jump.0, t.start.1 + jump.1);
                    t.anchor += jump.0;
                    if down.len() < t.down && down.len() < 3 {
                        t.lifting = true;
                    }
                    if down.len() > t.fingers && !t.lifting && t.swiped.is_none() {
                        t.fingers = down.len().min(4);
                    }
                    t.down = down.len();
                }
                t.last = c;
                let d = (c.0 - t.start.0, c.1 - t.start.1);
                t.moved = t.moved.max(d.0.abs()).max(d.1.abs());
                if t.swiped.is_none() && !t.lifting && (d.0.abs() > SWIPE || d.1.abs() > SWIPE) {
                    let dir = if d.0.abs() > d.1.abs() {
                        if d.0 > 0.0 {
                            Dir::Right
                        } else {
                            Dir::Left
                        }
                    } else if d.1 > 0.0 {
                        Dir::Down
                    } else {
                        Dir::Up
                    };
                    t.swiped = Some(dir);
                    t.anchor = c.0;
                    out.push(Event::Swipe(t.fingers, dir));
                } else if matches!(t.swiped, Some(Dir::Left | Dir::Right)) && !t.lifting {
                    while c.0 - t.anchor > STEP {
                        t.anchor += STEP;
                        out.push(Event::Step(true));
                    }
                    while c.0 - t.anchor < -STEP {
                        t.anchor -= STEP;
                        out.push(Event::Step(false));
                    }
                }
            }
            (Some(t), None) => {
                if t.swiped.is_some() {
                    out.push(Event::Done);
                } else if t.moved < TAP_MOVE && now.duration_since(t.since).as_millis() < TAP_MS {
                    out.push(Event::Tap(t.fingers));
                }
                self.track = None;
            }
            _ => {}
        }
        out
    }
}

// ----------------------------------------------------------------- acting --

/// Windows' own setting for this kind of gesture (Settings > Touchpad):
/// 0 is Nothing; unset is Windows' default, which does something.
fn windows_value(fingers: usize, tap: bool) -> u32 {
    let name = match (fingers, tap) {
        (3, false) => "ThreeFingerSlideEnabled",
        (3, true) => "ThreeFingerTapEnabled",
        (_, false) => "FourFingerSlideEnabled",
        (_, true) => "FourFingerTapEnabled",
    };
    crate::winset::reg_dword(
        windows::Win32::System::Registry::HKEY_CURRENT_USER,
        "Software\\Microsoft\\Windows\\CurrentVersion\\PrecisionTouchPad",
        name,
    )
    .unwrap_or(1)
}

/// The action for a gesture, if Cascade is the one to do it (see the top).
fn ours(gesture: &str, fingers: usize, tap: bool) -> Option<String> {
    let s = settings();
    let a = s.action(gesture).to_string();
    if !s.on || a == "windows" {
        return None;
    }
    (crate::shellmode::active() || windows_value(fingers, tap) == 0).then_some(a)
}

/// What the main window is asked to do (`msg::GESTURE`'s wParam; lParam 1 for right or up).
pub mod ask {
    pub const TASK_VIEW: usize = 1;
    pub const DESKTOP: usize = 2;
    pub const START: usize = 3;
    pub const WIDGETS: usize = 4;
    pub const CONTROLS: usize = 5;
    pub const DESKTOPS: usize = 6;
}

fn key(vk: VIRTUAL_KEY) {
    let input = |flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
    };
    let inputs = [input(KEYBD_EVENT_FLAGS(0)), input(KEYEVENTF_KEYUP)];
    unsafe {
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

fn click(down: MOUSE_EVENT_FLAGS, up: MOUSE_EVENT_FLAGS, data: u32) {
    let input = |flags| INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT { dx: 0, dy: 0, mouseData: data, dwFlags: flags, time: 0, dwExtraInfo: 0 },
        },
    };
    let inputs = [input(down), input(up)];
    unsafe {
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

/// Does `action` for a gesture going `dir` (None for a tap).
fn act(action: &str, dir: Option<Dir>) {
    let forward = matches!(dir, Some(Dir::Right | Dir::Up));
    let main = |what: usize| {
        msg::post(msg::GESTURE, what, forward as isize);
    };
    match action {
        "taskview" => main(ask::TASK_VIEW),
        "desktop" => main(ask::DESKTOP),
        "start" => main(ask::START),
        "widgets" => main(ask::WIDGETS),
        "controls" => main(ask::CONTROLS),
        "desktops" => main(ask::DESKTOPS),
        // Alt+Tab, Cascade's: right is the next app, as with Windows' gesture.
        "apps" => {
            msg::post(msg::SWITCH, if forward { 0 } else { 1 }, 0);
        }
        "volume" => key(if forward { VK_VOLUME_UP } else { VK_VOLUME_DOWN }),
        "media" => key(match dir {
            None => VK_MEDIA_PLAY_PAUSE,
            Some(Dir::Right) => VK_MEDIA_NEXT_TRACK,
            Some(Dir::Left) => VK_MEDIA_PREV_TRACK,
            _ => VK_MEDIA_PLAY_PAUSE,
        }),
        "middle" => click(MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, 0),
        "back" => {
            let x = if forward { XBUTTON2 } else { XBUTTON1 };
            click(MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, x as u32)
        }
        _ => {}
    }
}

/// Acts on what the recogniser saw.
struct Doer {
    /// The sideways swipe going on, and its action, while one is.
    side: Option<String>,
}

impl Doer {
    fn on(&mut self, e: Event) {
        match e {
            Event::Swipe(n, dir) => {
                let part = match dir {
                    Dir::Up => "up",
                    Dir::Down => "down",
                    Dir::Left | Dir::Right => "side",
                };
                let gesture = format!("{n}_{part}");
                let Some(a) = ours(&gesture, n, false) else { return };
                if part == "side" && a == "apps" {
                    SWITCHING.store(true, Ordering::Relaxed);
                }
                act(&a, Some(dir));
                if part == "side" {
                    self.side = Some(a);
                }
            }
            // Only Switch apps goes on stepping (the others act once a swipe).
            Event::Step(right) => {
                if self.side.as_deref() == Some("apps") {
                    msg::post(msg::SWITCH, if right { 0 } else { 1 }, 0);
                }
            }
            Event::Done => {
                if self.side.take().as_deref() == Some("apps") {
                    SWITCHING.store(false, Ordering::Relaxed);
                    msg::post(msg::SWITCH, 2, 0);
                }
            }
            Event::Tap(n) => {
                if let Some(a) = ours(&format!("{n}_tap"), n, true) {
                    act(&a, None);
                }
            }
        }
    }
}

// ------------------------------------------------------------- the thread --

struct State {
    pads: HashMap<isize, Option<Pad>>,
    frames: HashMap<isize, Frames>,
    seen: Recogniser,
    doer: Doer,
}

thread_local! {
    static STATE: std::cell::RefCell<State> = std::cell::RefCell::new(State {
        pads: HashMap::new(),
        frames: HashMap::new(),
        seen: Recogniser::default(),
        doer: Doer { side: None },
    });
}

unsafe fn on_input(lp: LPARAM) {
    let header = std::mem::size_of::<RAWINPUTHEADER>() as u32;
    let mut size = 0u32;
    GetRawInputData(HRAWINPUT(lp.0 as *mut _), RID_INPUT, None, &mut size, header);
    if size == 0 || size > 1 << 16 {
        return;
    }
    // u64s, so the header's handle is aligned.
    let mut buf = vec![0u64; (size as usize).div_ceil(8)];
    if GetRawInputData(HRAWINPUT(lp.0 as *mut _), RID_INPUT, Some(buf.as_mut_ptr() as *mut _), &mut size, header)
        == u32::MAX
    {
        return;
    }
    let raw = &*(buf.as_ptr() as *const RAWINPUT);
    if raw.header.dwType != RIM_TYPEHID.0 {
        return;
    }
    let device = raw.header.hDevice;
    let bytes = std::slice::from_raw_parts(buf.as_ptr() as *const u8, size as usize);
    let at = header as usize;
    let (each, count) = (raw.data.hid.dwSizeHid as usize, raw.data.hid.dwCount as usize);
    let start = at + 8;
    if each == 0 || start + each * count > bytes.len() {
        return;
    }
    if !settings().on {
        return;
    }
    STATE.with(|s| {
        let s = &mut *s.borrow_mut();
        let pad = s.pads.entry(device.0 as isize).or_insert_with(|| describe(device));
        let Some(pad) = pad.as_ref() else { return };
        for i in 0..count {
            let mut report = bytes[start + i * each..start + (i + 1) * each].to_vec();
            let (n, contacts) = read_report(pad, &mut report);
            let frames = s.frames.entry(device.0 as isize).or_default();
            if let Some(frame) = frames.add(n, contacts) {
                for e in s.seen.frame(&frame, Instant::now()) {
                    s.doer.on(e);
                }
            }
        }
    });
}

unsafe extern "system" fn proc(hwnd: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_INPUT => {
            on_input(lp);
            DefWindowProcW(hwnd, m, wp, lp)
        }
        // A touchpad came or went: read its layout again next time.
        WM_INPUT_DEVICE_CHANGE => {
            STATE.with(|s| s.borrow_mut().pads.clear());
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, m, wp, lp),
    }
}

fn run() {
    unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default();
        let class = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: instance.into(),
            lpszClassName: w!("CascadeGestures"),
            ..Default::default()
        };
        RegisterClassW(&class);
        let Ok(hwnd) = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("CascadeGestures"),
            w!(""),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(instance.into()),
            None,
        ) else {
            RUNNING.store(false, Ordering::Release);
            return;
        };
        // Digitizer, touch pad.
        let device = RAWINPUTDEVICE {
            usUsagePage: 0x0D,
            usUsage: 0x05,
            dwFlags: RIDEV_INPUTSINK | RIDEV_DEVNOTIFY,
            hwndTarget: hwnd,
        };
        if let Err(e) = RegisterRawInputDevices(&[device], std::mem::size_of::<RAWINPUTDEVICE>() as u32) {
            config::log(&format!("gestures: couldn't read the touchpad: {e}"));
            let _ = DestroyWindow(hwnd);
            RUNNING.store(false, Ordering::Release);
            return;
        }
        config::log("gestures: reading the touchpad");
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            DispatchMessageW(&m);
        }
    }
    RUNNING.store(false, Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn fingers(n: usize, x: f32, y: f32) -> Vec<Contact> {
        (0..n).map(|i| Contact { id: i as u32, tip: true, x: x + i as f32 * 0.05, y }).collect()
    }

    #[test]
    fn three_fingers_up_is_a_swipe_up() {
        let mut r = Recogniser::default();
        let t = Instant::now();
        assert!(r.frame(&fingers(3, 0.4, 0.6), t).is_empty());
        assert!(r.frame(&fingers(3, 0.4, 0.55), t).is_empty());
        assert_eq!(r.frame(&fingers(3, 0.4, 0.4), t), vec![Event::Swipe(3, Dir::Up)]);
        // Further up does nothing more, and lifting ends it.
        assert!(r.frame(&fingers(3, 0.4, 0.2), t).is_empty());
        assert_eq!(r.frame(&[], t), vec![Event::Done]);
    }

    #[test]
    fn sideways_steps_on() {
        let mut r = Recogniser::default();
        let t = Instant::now();
        r.frame(&fingers(3, 0.3, 0.5), t);
        assert_eq!(r.frame(&fingers(3, 0.45, 0.5), t), vec![Event::Swipe(3, Dir::Right)]);
        assert_eq!(r.frame(&fingers(3, 0.56, 0.5), t), vec![Event::Step(true)]);
        assert_eq!(r.frame(&fingers(3, 0.44, 0.5), t), vec![Event::Step(false)]);
    }

    #[test]
    fn a_quick_touch_is_a_tap_and_a_slow_one_isnt() {
        let mut r = Recogniser::default();
        let t = Instant::now();
        r.frame(&fingers(4, 0.4, 0.5), t);
        assert_eq!(r.frame(&[], t + Duration::from_millis(120)), vec![Event::Tap(4)]);
        r.frame(&fingers(3, 0.4, 0.5), t);
        assert!(r.frame(&[], t + Duration::from_millis(900)).is_empty());
    }

    #[test]
    fn a_finger_arriving_isnt_movement() {
        let mut r = Recogniser::default();
        let t = Instant::now();
        r.frame(&fingers(3, 0.4, 0.5), t);
        // The fourth lands well off to the side: no swipe, now a four-finger gesture.
        let mut four = fingers(3, 0.4, 0.5);
        four.push(Contact { id: 9, tip: true, x: 0.9, y: 0.5 });
        assert!(r.frame(&four, t).is_empty());
        assert_eq!(r.frame(&[], t + Duration::from_millis(100)), vec![Event::Tap(4)]);
    }

    #[test]
    fn frames_put_hybrid_reports_together() {
        let mut f = Frames::default();
        let c = |id| Contact { id, tip: true, x: 0.0, y: 0.0 };
        assert_eq!(f.add(3, vec![c(0), c(1)]), None);
        assert_eq!(f.add(0, vec![c(2)]).map(|v| v.len()), Some(3));
        assert_eq!(f.add(0, vec![c(2)]), None);
    }

    #[test]
    fn saved_actions_must_suit_the_gesture() {
        let s = parse("on=true\n3_up=apps\n3_side=desktops\n4_tap=middle\n");
        assert_eq!(s.action("3_up"), "taskview");
        assert_eq!(s.action("3_side"), "desktops");
        assert_eq!(s.action("4_tap"), "middle");
    }
}
