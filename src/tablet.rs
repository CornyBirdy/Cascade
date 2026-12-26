//! A pen tablet driver, built in: no vendor driver (their tray apps are slow
//! and fussy) and no OpenTabletDriver needed for the tablets it knows.
//!
//! Cheap tablets (10moon, Vinsa, Gotop's and their rebadges) start as a
//! plain mouse: no pressure, the whole tablet stretched over the screen.
//! Their own drivers (Vinsa's `TabletService.exe` is one, looking for USB
//! 08F2:6811 and 0B57:902E) switch them into tablet mode with a few HID
//! feature reports and then read the pen's position, pressure and buttons
//! from their own reports. Cascade does the same (the reports as
//! OpenTabletDriver has them for the 10moon 1060N), and hands the pen to
//! Windows as a real pen (Windows Ink: pressure in Photoshop, Krita,
//! OneNote, Paint...) through Windows' synthetic pointer input, or as a
//! mouse for apps that only take a mouse.
//!
//! Settings > Bluetooth & devices > Pen tablet: which screen it maps to,
//! keeping the tablet's proportions, left-handed, how firm the pressure is,
//! and what the pen's two buttons do. A tablet Windows already drives as a
//! pen (Wacom and the like) is left alone.
//!
//! With no tablet plugged in, the driver waits for Windows to say a device
//! arrived (`devices_changed`) instead of reading every HID device on the PC
//! every few seconds, which was most of what Cascade did at idle.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Devices::HumanInterfaceDevice::*;
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::UI::Controls::{
    CreateSyntheticPointerDevice, DestroySyntheticPointerDevice, HSYNTHETICPOINTERDEVICE, POINTER_FEEDBACK_DEFAULT,
    POINTER_TYPE_INFO, POINTER_TYPE_INFO_0,
};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Input::Pointer::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// How a tablet's reports read.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Format {
    /// 10moon 1060N and its relatives (OpenTabletDriver's TenMoon parser).
    TenMoon,
}

/// A tablet Cascade knows.
struct Model {
    name: &'static str,
    vid: u16,
    pid: u16,
    format: Format,
    /// The pen's interface: its input report length.
    pen_report: u16,
    /// The interface that takes the switch into tablet mode: its input report length.
    init_report: u16,
    /// Feature reports that switch it into tablet mode.
    init: &'static [&'static [u8]],
    /// The tablet's size (mm) and its coordinates' range.
    size: (f32, f32),
    max: (f32, f32),
    /// About the raw pressure with the pen up (the reading falls as it's
    /// pressed). Only a first guess: each pen rests a little differently, so
    /// the driver learns the real one from the pen hovering (see `Calib`).
    pressure_rest: f32,
}

const MODELS: [Model; 2] = [
    Model {
        name: "10moon / Vinsa tablet",
        vid: 0x08F2,
        pid: 0x6811,
        format: Format::TenMoon,
        pen_report: 64,
        init_report: 8,
        init: &[
            &[0x08, 0x04, 0x1D, 0x01, 0xFF, 0xF4, 0x06, 0x83],
            &[0x08, 0x03, 0x00, 0xFF, 0xF0, 0x00, 0xFF, 0xF0],
            &[0x08, 0x03, 0x00, 0xFF, 0xF0, 0x00, 0xFF, 0xF0],
            &[0x08, 0x06, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00],
        ],
        size: (254.0, 152.4),
        max: (4095.0, 4095.0),
        pressure_rest: 1650.0,
    },
    // The other model Vinsa's driver looks for (Hanvon's chip), read the same way.
    Model {
        name: "Vinsa tablet",
        vid: 0x0B57,
        pid: 0x902E,
        format: Format::TenMoon,
        pen_report: 64,
        init_report: 8,
        init: &[
            &[0x08, 0x04, 0x1D, 0x01, 0xFF, 0xF4, 0x06, 0x83],
            &[0x08, 0x03, 0x00, 0xFF, 0xF0, 0x00, 0xFF, 0xF0],
            &[0x08, 0x03, 0x00, 0xFF, 0xF0, 0x00, 0xFF, 0xF0],
            &[0x08, 0x06, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00],
        ],
        size: (254.0, 152.4),
        max: (4095.0, 4095.0),
        pressure_rest: 1650.0,
    },
];

/// What a button (the pen's, or the tablet's own) does.
#[derive(Clone, PartialEq, Debug)]
pub enum Button {
    Right,
    Middle,
    /// The pen rubs out while it's held.
    Eraser,
    Nothing,
    /// Keys held down while it is (virtual-key codes, in order).
    Keys(Vec<u16>),
}

impl Button {
    /// A pen button's setting (`right`, `middle`, `eraser`, `none`, `keys`),
    /// with the shortcut for `keys`.
    fn parse(v: &str, keys: &str) -> Button {
        match v {
            "middle" => Button::Middle,
            "eraser" => Button::Eraser,
            "none" => Button::Nothing,
            "keys" => Button::from_text(keys),
            _ => Button::Right,
        }
    }

    /// A tablet button's setting: right, middle, eraser, none, or a shortcut.
    pub fn from_text(v: &str) -> Button {
        match v.trim().to_ascii_lowercase().as_str() {
            "right" | "right-click" | "right click" => Button::Right,
            "middle" | "middle-click" | "middle click" => Button::Middle,
            "eraser" => Button::Eraser,
            "" | "none" | "nothing" => Button::Nothing,
            other => match keys(other) {
                Some(k) if !k.is_empty() => Button::Keys(k),
                _ => Button::Nothing,
            },
        }
    }
}

/// Keys by name: (the name written, virtual key, other spellings read).
const KEY_NAMES: &[(&str, u16, &[&str])] = &[
    ("ctrl", 0x11, &["control"]),
    ("shift", 0x10, &[]),
    ("alt", 0x12, &[]),
    ("win", 0x5B, &["windows"]),
    ("space", 0x20, &[]),
    ("tab", 0x09, &[]),
    ("enter", 0x0D, &["return"]),
    ("esc", 0x1B, &["escape"]),
    ("backspace", 0x08, &[]),
    ("delete", 0x2E, &["del"]),
    ("insert", 0x2D, &["ins"]),
    ("home", 0x24, &[]),
    ("end", 0x23, &[]),
    ("pageup", 0x21, &["pgup"]),
    ("pagedown", 0x22, &["pgdn"]),
    ("left", 0x25, &[]),
    ("up", 0x26, &[]),
    ("right", 0x27, &[]),
    ("down", 0x28, &[]),
    ("plus", 0xBB, &["="]),
    ("minus", 0xBD, &["-"]),
    ("[", 0xDB, &[]),
    ("]", 0xDD, &[]),
    (",", 0xBC, &[]),
    (".", 0xBE, &[]),
    ("/", 0xBF, &[]),
    (";", 0xBA, &[]),
    ("'", 0xDE, &[]),
    ("`", 0xC0, &[]),
    ("\\", 0xDC, &[]),
    ("capslock", 0x14, &[]),
    ("printscreen", 0x2C, &["prtsc"]),
    ("pause", 0x13, &[]),
    ("multiply", 0x6A, &[]),
    ("add", 0x6B, &[]),
    ("subtract", 0x6D, &[]),
    ("decimal", 0x6E, &[]),
    ("divide", 0x6F, &[]),
];

/// A shortcut as virtual-key codes: "ctrl+shift+z", "f5", "space", "[".
/// Parts may be split by spaces too ("ctrl z"). None if a part isn't a key it knows.
pub fn keys(text: &str) -> Option<Vec<u16>> {
    let mut out = Vec::new();
    for chunk in text.split('+') {
        if chunk.trim().is_empty() {
            // "ctrl++": the + key itself.
            out.push(0xBB);
            continue;
        }
        for part in chunk.split_whitespace().map(str::to_ascii_lowercase) {
            out.push(key_vk(&part)?);
        }
    }
    Some(out)
}

fn key_vk(p: &str) -> Option<u16> {
    if let Some(&(_, vk, _)) = KEY_NAMES.iter().find(|(n, _, other)| *n == p || other.contains(&p)) {
        return Some(vk);
    }
    let b = p.as_bytes();
    if b.len() == 1 && b[0].is_ascii_alphanumeric() {
        return Some(b[0].to_ascii_uppercase() as u16);
    }
    if let Some(n) = p.strip_prefix("num").and_then(|n| n.parse::<u16>().ok()) {
        return (n <= 9).then_some(0x60 + n);
    }
    let n: u16 = p.strip_prefix('f')?.parse().ok()?;
    (1..=24).contains(&n).then_some(0x70 + n - 1)
}

fn key_name(vk: u16) -> Option<String> {
    match vk {
        0x30..=0x39 | 0x41..=0x5A => Some((vk as u8 as char).to_ascii_lowercase().to_string()),
        0x60..=0x69 => Some(format!("num{}", vk - 0x60)),
        0x70..=0x87 => Some(format!("f{}", vk - 0x6F)),
        _ => KEY_NAMES.iter().find(|&&(_, v, _)| v == vk).map(|(n, _, _)| n.to_string()),
    }
}

/// Keys pressed (as `keygrab` gives them) as a tablet button's setting,
/// "ctrl+shift+z"; None if one isn't a key a button can press.
pub fn keys_text(vks: &[u16]) -> Option<String> {
    if vks.is_empty() {
        return None;
    }
    let names = vks.iter().map(|&vk| key_name(vk)).collect::<Option<Vec<_>>>()?;
    Some(names.join("+"))
}

/// Presses (or lets go of) keys, as one batch.
fn send_keys(vks: &[u16], down: bool) {
    let order: Vec<u16> = if down { vks.to_vec() } else { vks.iter().rev().copied().collect() };
    let inputs: Vec<INPUT> = order
        .into_iter()
        .map(|vk| {
            // The arrows and the keys round them are "extended" keys.
            let extended = matches!(vk, 0x21..=0x28 | 0x2D | 0x2E | 0x5B);
            let mut flags = if down { KEYBD_EVENT_FLAGS(0) } else { KEYEVENTF_KEYUP };
            if extended {
                flags |= KEYEVENTF_EXTENDEDKEY;
            }
            // The key's scan code too, as a real keyboard's report has: apps and
            // drawing programs that read it (or take their shortcuts from it) ignore
            // a key that has only a virtual-key code.
            let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as u16;
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: 0 },
                },
            }
        })
        .collect();
    if !inputs.is_empty() {
        let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
        // 0 is Windows refusing it (an app with more rights than Cascade has in front).
        if sent as usize != inputs.len() {
            let err = unsafe { GetLastError() };
            crate::config::log(&format!(
                "tablet: keys {vks:?} {}: Windows took {sent} of {} ({err:?})",
                if down { "down" } else { "up" },
                inputs.len()
            ));
        }
    }
}

/// Windows' press and hold to right-click with a pen (its Pen and Touch
/// setting), on or off.
fn set_hold_click(on: bool) {
    use windows::Win32::System::Registry::HKEY_CURRENT_USER;
    let key = "Software\\Microsoft\\Wisp\\Pen\\SysEventParameters";
    let now = crate::winset::reg_dword(HKEY_CURRENT_USER, key, "HoldMode");
    let want = if on { 1 } else { 3 };
    if now == Some(want) || (on && now.is_none()) {
        return;
    }
    crate::winset::set_reg_dword(HKEY_CURRENT_USER, key, "HoldMode", want);
    crate::config::log(&format!("tablet: press and hold to right-click {}", if on { "on" } else { "off" }));
}

/// The settings (from the config).
#[derive(Clone, Debug)]
pub struct Setup {
    pub on: bool,
    /// Windows Ink (a pen, with pressure) rather than a mouse.
    pub ink: bool,
    /// The main screen only (else every screen).
    pub main_screen: bool,
    pub left_handed: bool,
    /// Use a part of the tablet shaped like the screen, so circles stay round.
    pub keep_shape: bool,
    /// How firm the pressure is: 1 as it comes, above 1 needs more press.
    pub firmness: f32,
    /// How hard the pen presses before it draws, and how hard is a full
    /// press (0 to 1, of the pen's whole travel).
    pub tip: f32,
    pub full: f32,
    pub lower: Button,
    pub upper: Button,
    /// The tablet's own buttons, 1 to 12.
    pub keys: Vec<Button>,
}

static SETUP: Mutex<Option<Setup>> = Mutex::new(None);
static RUNNING: AtomicBool = AtomicBool::new(false);
static STATUS: Mutex<String> = Mutex::new(String::new());
/// Set (and the driver woken) when a device came or the settings changed.
static KICK: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());
/// With no tablet there: how long to wait between looks when nothing says a
/// device came, and how long to keep looking every two seconds after one did (a
/// tablet's HID side shows up a moment after its USB device does).
const IDLE_LOOK: Duration = Duration::from_secs(60);
const AFTER_DEVICE: Duration = Duration::from_secs(10);

/// A device came or went (`WM_DEVICECHANGE`): look for a tablet now.
pub fn devices_changed() {
    if RUNNING.load(Ordering::Acquire) {
        kick();
    }
}

fn kick() {
    *KICK.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
    KICK.1.notify_all();
}

/// Waits up to `most` for a kick; true if one came.
fn wait_kick(most: Duration) -> bool {
    let guard = KICK.0.lock().unwrap_or_else(|e| e.into_inner());
    let (mut kicked, _) = KICK.1.wait_timeout_while(guard, most, |k| !*k).unwrap_or_else(|e| e.into_inner());
    std::mem::take(&mut *kicked)
}

fn setup() -> Option<Setup> {
    SETUP.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn set_status(s: impl Into<String>) {
    *STATUS.lock().unwrap_or_else(|e| e.into_inner()) = s.into();
}

/// Mouse input Cascade sends for the pen (the tablet in mouse mode) carries
/// this as its extra info, so Paint can tell a pen stroke from the mouse's.
pub const PEN_MOUSE_TAG: usize = 0x0CA5_CADE;

/// Held while a tablet is connected: Cascade's other windows (Paint, which
/// runs as a process of its own) look for it to know a pen is there.
const PRESENT: PCWSTR = windows::core::w!("Local\\CascadePenTablet");

struct Present(HANDLE);

impl Present {
    fn raise() -> Option<Present> {
        unsafe { windows::Win32::System::Threading::CreateEventW(None, true, true, PRESENT).ok().map(Present) }
    }
}

impl Drop for Present {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Whether Cascade's driver has a tablet connected (from any Cascade process).
pub fn connected() -> bool {
    use windows::Win32::System::Threading::{OpenEventW, SYNCHRONIZATION_SYNCHRONIZE};
    unsafe {
        match OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, false, PRESENT) {
            Ok(h) => {
                let _ = CloseHandle(h);
                true
            }
            Err(_) => false,
        }
    }
}

/// What the driver is doing, for Settings.
pub fn status() -> String {
    let s = STATUS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if s.is_empty() {
        "Looking for a tablet\u{2026}".into()
    } else {
        s
    }
}

/// Applies the settings (and starts or stops the driver).
pub fn configure(cfg: &crate::config::Config) {
    let s = Setup {
        on: cfg.tablet,
        ink: cfg.tablet_mode != "mouse",
        main_screen: cfg.tablet_screen == "main",
        left_handed: cfg.tablet_left,
        keep_shape: cfg.tablet_keep_shape,
        firmness: cfg.tablet_firmness.clamp(0.3, 3.0),
        tip: cfg.tablet_tip.clamp(0.0, 0.3),
        full: cfg.tablet_full.clamp(0.4, 1.0),
        lower: Button::parse(&cfg.tablet_lower, &cfg.tablet_lower_keys),
        upper: Button::parse(&cfg.tablet_upper, &cfg.tablet_upper_keys),
        keys: cfg.tablet_keys.iter().map(|k| Button::from_text(k)).collect(),
    };
    if cfg.tablet {
        set_hold_click(cfg.tablet_hold_click);
    }
    let on = s.on;
    *SETUP.lock().unwrap_or_else(|e| e.into_inner()) = Some(s);
    if on && !RUNNING.swap(true, Ordering::AcqRel) {
        std::thread::spawn(run);
    } else {
        // Waiting for a tablet: look again with the new settings (or stop).
        kick();
    }
}

// ---------------------------------------------------------------- devices --

/// A HID interface: its path, ids and report lengths.
struct Interface {
    path: Vec<u16>,
    vid: u16,
    pid: u16,
    input: u16,
    feature: u16,
}

/// Every HID interface there is now.
fn interfaces() -> Vec<Interface> {
    let mut out = Vec::new();
    unsafe {
        let guid = HidD_GetHidGuid();
        let Ok(set) = SetupDiGetClassDevsW(Some(&guid), PCWSTR::null(), None, DIGCF_PRESENT | DIGCF_DEVICEINTERFACE)
        else {
            return out;
        };
        let mut i = 0;
        loop {
            let mut ifd = SP_DEVICE_INTERFACE_DATA {
                cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
                ..Default::default()
            };
            if SetupDiEnumDeviceInterfaces(set, None, &guid, i, &mut ifd).is_err() {
                break;
            }
            i += 1;
            let mut need = 0u32;
            let _ = SetupDiGetDeviceInterfaceDetailW(set, &ifd, None, 0, Some(&mut need), None);
            if need < 8 {
                continue;
            }
            let mut buf = vec![0u8; need as usize + 2];
            let detail = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
            (*detail).cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            if SetupDiGetDeviceInterfaceDetailW(set, &ifd, Some(detail), need, None, None).is_err() {
                continue;
            }
            let p = std::ptr::addr_of!((*detail).DevicePath) as *const u16;
            let mut path = Vec::new();
            let mut k = 0;
            while *p.add(k) != 0 {
                path.push(*p.add(k));
                k += 1;
            }
            path.push(0);
            if let Some(info) = describe(&path) {
                out.push(info);
            }
        }
        let _ = SetupDiDestroyDeviceInfoList(set);
    }
    out
}

fn open(path: &[u16], access: u32) -> Option<HANDLE> {
    unsafe {
        CreateFileW(
            PCWSTR(path.as_ptr()),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
        .ok()
    }
}

/// An interface's ids and report lengths (opened without access, which
/// works even for the ones Windows keeps for itself).
fn describe(path: &[u16]) -> Option<Interface> {
    let h = open(path, 0)?;
    unsafe {
        let mut attrs = HIDD_ATTRIBUTES { Size: std::mem::size_of::<HIDD_ATTRIBUTES>() as u32, ..Default::default() };
        let ok = HidD_GetAttributes(h, &mut attrs);
        let mut caps = HIDP_CAPS::default();
        let mut pre = PHIDP_PREPARSED_DATA::default();
        if HidD_GetPreparsedData(h, &mut pre) {
            let _ = HidP_GetCaps(pre, &mut caps);
            let _ = HidD_FreePreparsedData(pre);
        }
        let _ = CloseHandle(h);
        ok.then(|| Interface {
            path: path.to_vec(),
            vid: attrs.VendorID,
            pid: attrs.ProductID,
            input: caps.InputReportByteLength,
            feature: caps.FeatureReportByteLength,
        })
    }
}

/// Sends the reports that switch the tablet into tablet mode.
fn switch_on(m: &Model, list: &[Interface]) -> bool {
    let mut any = false;
    for i in list.iter().filter(|i| i.vid == m.vid && i.pid == m.pid && i.input == m.init_report) {
        let Some(h) = open(&i.path, (GENERIC_READ | GENERIC_WRITE).0) else { continue };
        for r in m.init {
            let mut buf = r.to_vec();
            if (i.feature as usize) > buf.len() {
                buf.resize(i.feature as usize, 0);
            }
            unsafe {
                any |= HidD_SetFeature(h, buf.as_ptr() as *const _, buf.len() as u32);
            }
        }
        unsafe {
            let _ = CloseHandle(h);
        }
    }
    any
}

// ------------------------------------------------------------------ reports --

/// One reading of the pen.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Pen {
    /// 0..1 across and down the tablet.
    x: f32,
    y: f32,
    /// The raw pressure reading (see `Calib`).
    raw: f32,
    lower: bool,
    upper: bool,
}

/// The smallest travel a pen's pressure has, in raw readings: the full
/// travel is learned as the pen is pressed harder than this.
const SPAN_MIN: f32 = 500.0;

/// Turns raw pressure readings into 0..1. The pen at rest doesn't read the
/// same on every pen (nor exactly what OpenTabletDriver has), and taking the
/// wrong rest is a pen that's always pressed. So the rest is learned: the
/// pen comes into reach hovering, so its first readings are the rest, and a
/// reading past the rest (it rested a little pressed) becomes the rest.
#[derive(Clone, Copy, Debug)]
struct Calib {
    rest: f32,
    span: f32,
    /// Readings taken since the pen came into reach (the first few set the rest).
    seen: u32,
}

impl Calib {
    fn new(m: &Model) -> Calib {
        Calib { rest: m.pressure_rest, span: SPAN_MIN, seen: 0 }
    }

    /// The pen went out of reach: the next readings start again.
    fn away(&mut self) {
        self.seen = 0;
    }

    /// How hard the pen presses, 0..1, from a raw reading.
    fn level(&mut self, raw: f32) -> f32 {
        if self.seen < 4 {
            // Hovering as it comes into reach: the rest, but never deeper
            // than a pen that was already resting higher.
            self.rest = if self.seen == 0 { raw } else { self.rest.max(raw) };
            self.seen += 1;
            return 0.0;
        }
        self.seen += 1;
        if raw > self.rest {
            self.rest = raw;
        }
        let depth = self.rest - raw;
        if depth > self.span {
            self.span = depth;
        }
        (depth / self.span).clamp(0.0, 1.0)
    }
}

/// What the pen is doing now, for Settings (its test pad and pressure graph).
#[derive(Clone, Copy, Debug, Default)]
pub struct Live {
    /// In reach of the tablet.
    pub near: bool,
    /// Where it points (screen pixels).
    pub x: i32,
    pub y: i32,
    /// How hard it presses, 0..1, before and after the pressure curve.
    pub level: f32,
    pub pressure: f32,
    pub touching: bool,
    /// The tablet's own buttons held now (bit n: button n + 1).
    pub buttons: u16,
    /// Counts readings, so a change can be told.
    pub seq: u64,
}

static LIVE: Mutex<Live> =
    Mutex::new(Live { near: false, x: 0, y: 0, level: 0.0, pressure: 0.0, touching: false, buttons: 0, seq: 0 });

/// The pen as it is now.
pub fn live() -> Live {
    *LIVE.lock().unwrap_or_else(|e| e.into_inner())
}

fn set_live(f: impl FnOnce(&mut Live)) {
    let mut l = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut l);
    l.seq = l.seq.wrapping_add(1);
}

/// The pressure curve: how hard the pen presses (`level`, 0..1) to the
/// pressure apps get. Nothing up to the tip's threshold, everything from a
/// full press, bent by the firmness in between.
pub fn curve(level: f32, tip: f32, full: f32, firmness: f32) -> f32 {
    let full = full.max(tip + 0.05);
    ((level - tip) / (full - tip)).clamp(0.0, 1.0).powf(firmness)
}

/// A report of the tablet's own buttons (as OpenTabletDriver reads the
/// 10moon's): which are held, bit n for button n + 1. None for other reports.
///
/// While a button's held, every report says so; the first that doesn't (a
/// pen report, or the same report with byte 11 back at 0xFF, which is how a
/// button's let go of with the pen away) means none is: Some(0). Without
/// that, a release was never seen, so the same button pressed again counted
/// for nothing and its shortcut's keys stayed down.
fn parse_buttons(m: &Model, r: &[u8]) -> Option<u16> {
    match m.format {
        Format::TenMoon => {
            if r.len() < 13 {
                return None;
            }
            let (code, bits) = (r[12], r[11]);
            // Buttons 1, 7, 8 and 9 come as byte 12 alone, with byte 11 at
            // 0xFF like a pen report's.
            if bits == 0xFF && !BYTE12_BUTTONS.contains(&code) {
                return Some(0);
            }
            let held = |b: u8| code == 0x33 && bits & (1 << b) == 0;
            let list = [
                code == 0x31,
                held(7),
                held(6),
                held(5),
                held(4),
                held(3),
                code == 0x23,
                code == 0x32,
                code == 0x13,
                held(0),
                held(1),
                held(2),
            ];
            Some(list.iter().enumerate().fold(0u16, |acc, (i, &on)| if on { acc | (1 << i) } else { acc }))
        }
    }
}

/// Byte 12 of a 10moon report that's a tablet button (1, 7, 8 or 9) held,
/// not the pen.
const BYTE12_BUTTONS: [u8; 4] = [0x31, 0x23, 0x32, 0x13];

/// A report from the pen interface, if it's a pen report.
fn parse(m: &Model, r: &[u8]) -> Option<Pen> {
    match m.format {
        Format::TenMoon => {
            if r.len() < 12 || r[11] != 0xFF || r.get(12).is_some_and(|c| BYTE12_BUTTONS.contains(c)) {
                return None;
            }
            let x = ((r[1] as u16) << 8 | r[2] as u16) as f32;
            let y = (((r[3] as u16) << 8 | r[4] as u16) as i16).max(0) as f32;
            // A pen button down lifts the reading by 50 (as OpenTabletDriver takes it).
            let pressed = r[9] & 6 != 0;
            let raw = ((r[5] as u16) << 8 | r[6] as u16) as f32 - if pressed { 50.0 } else { 0.0 };
            Some(Pen {
                x: (x / m.max.0).clamp(0.0, 1.0),
                y: (y / m.max.1).clamp(0.0, 1.0),
                raw,
                lower: r[9] & 4 != 0,
                upper: r[9] & 6 == 6,
            })
        }
    }
}

// ------------------------------------------------------------------- output --

/// Where on the screen a point of the tablet is: the tablet (or the part of
/// it shaped like the screen) stretched over the screen, turned round for
/// the left hand.
fn place(m: &Model, s: &Setup, pen: &Pen) -> POINT {
    let (mut u, mut v) = (pen.x, pen.y);
    if s.left_handed {
        u = 1.0 - u;
        v = 1.0 - v;
    }
    let area = unsafe {
        if s.main_screen {
            RECT { left: 0, top: 0, right: GetSystemMetrics(SM_CXSCREEN), bottom: GetSystemMetrics(SM_CYSCREEN) }
        } else {
            let (x, y) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
            RECT {
                left: x,
                top: y,
                right: x + GetSystemMetrics(SM_CXVIRTUALSCREEN),
                bottom: y + GetSystemMetrics(SM_CYVIRTUALSCREEN),
            }
        }
    };
    let (sw, sh) = ((area.right - area.left) as f32, (area.bottom - area.top) as f32);
    if s.keep_shape && sw > 0.0 && sh > 0.0 {
        // The middle of the tablet, as wide (or tall) as the screen's shape allows.
        let (tw, th) = m.size;
        let screen = sw / sh;
        if tw / th > screen {
            let used = th * screen / tw;
            u = ((u - (1.0 - used) / 2.0) / used).clamp(0.0, 1.0);
        } else {
            let used = tw / screen / th;
            v = ((v - (1.0 - used) / 2.0) / used).clamp(0.0, 1.0);
        }
    }
    POINT { x: area.left + (u * (sw - 1.0)).round() as i32, y: area.top + (v * (sh - 1.0)).round() as i32 }
}

/// Until when the tablet's own buttons only show which they are (Settings
/// has their page in front: pressing one picks its box there), their
/// shortcuts held back.
static QUIET_UNTIL: Mutex<Option<Instant>> = Mutex::new(None);

/// Holds the tablet's buttons' shortcuts back for a moment; called over and
/// over while Settings shows them, so it lapses on its own once it doesn't.
pub fn quiet_buttons() {
    *QUIET_UNTIL.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now() + Duration::from_millis(600));
}

fn buttons_quiet() -> bool {
    QUIET_UNTIL.lock().unwrap_or_else(|e| e.into_inner()).is_some_and(|t| Instant::now() < t)
}

/// Where the pen was last, for the transitions Windows wants.
#[derive(Default)]
struct Out {
    near: bool,
    down: bool,
    lower: bool,
    upper: bool,
    pen: Option<HSYNTHETICPOINTERDEVICE>,
    frame: u32,
    calib: Option<Calib>,
    /// The tablet's buttons held down (bit n: button n + 1), and whether one
    /// of them is holding the eraser on.
    aux: u16,
    aux_eraser: bool,
    /// The buttons whose press was acted on (so their release is too): one
    /// pressed while Settings shows the buttons isn't.
    aux_acted: u16,
}

impl Out {
    /// The tablet's own buttons, now `down` (bit n: button n + 1).
    fn buttons(&mut self, s: &Setup, down: u16) {
        let changed = down ^ self.aux;
        if changed == 0 {
            return;
        }
        let quiet = buttons_quiet();
        for i in 0..12 {
            let bit = 1 << i;
            if changed & bit == 0 {
                continue;
            }
            let pressed = down & bit != 0;
            if pressed && quiet {
                crate::config::log(&format!("tablet: button {} pressed (Settings shows the buttons: nothing done)", i + 1));
                continue;
            }
            if !pressed && self.aux_acted & bit == 0 {
                continue;
            }
            if pressed {
                self.aux_acted |= bit;
            } else {
                self.aux_acted &= !bit;
            }
            match s.keys.get(i) {
                Some(Button::Eraser) => self.aux_eraser = pressed,
                Some(b) => button(b, pressed, None),
                None => {}
            }
        }
        self.aux = down;
        set_live(|l| l.buttons = down);
    }
}

fn mouse(flags: MOUSE_EVENT_FLAGS, at: Option<POINT>) {
    unsafe {
        let sent_log = |n: u32| {
            if n != 1 {
                crate::config::log(&format!("tablet: a mouse button wasn't taken by Windows ({:?})", GetLastError()));
            }
        };
        let (mut dx, mut dy) = (0, 0);
        let mut flags = flags;
        if let Some(p) = at {
            let (vx, vy) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
            let (vw, vh) = (GetSystemMetrics(SM_CXVIRTUALSCREEN).max(2), GetSystemMetrics(SM_CYVIRTUALSCREEN).max(2));
            dx = ((p.x - vx) as i64 * 65535 / (vw - 1) as i64) as i32;
            dy = ((p.y - vy) as i64 * 65535 / (vh - 1) as i64) as i32;
            flags |= MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;
        }
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT { dx, dy, mouseData: 0, dwFlags: flags, time: 0, dwExtraInfo: PEN_MOUSE_TAG },
            },
        };
        sent_log(SendInput(&[input], std::mem::size_of::<INPUT>() as i32));
    }
}

/// Presses or lets go of what a button stands for (the eraser's handled with the pen).
fn button(b: &Button, down: bool, at: Option<POINT>) {
    if down {
        crate::config::log(&format!("tablet: button pressed, doing {b:?}"));
    }
    if let Button::Keys(k) = b {
        send_keys(k, down);
        return;
    }
    let flags = match (b, down) {
        (Button::Right, true) => MOUSEEVENTF_RIGHTDOWN,
        (Button::Right, false) => MOUSEEVENTF_RIGHTUP,
        (Button::Middle, true) => MOUSEEVENTF_MIDDLEDOWN,
        (Button::Middle, false) => MOUSEEVENTF_MIDDLEUP,
        _ => return,
    };
    mouse(flags, at);
}

impl Out {
    /// The pen moved (`Some`), or went out of reach (`None`).
    fn send(&mut self, m: &Model, s: &Setup, pen: Option<Pen>) {
        let calib = self.calib.get_or_insert_with(|| Calib::new(m));
        let Some(pen) = pen else {
            calib.away();
            if self.near {
                if self.down {
                    self.contact(s, None, false, 0.0, false);
                }
                self.leave(s);
                set_live(|l| {
                    l.near = false;
                    l.touching = false;
                    l.level = 0.0;
                    l.pressure = 0.0;
                });
            }
            return;
        };
        let level = calib.level(pen.raw);
        let at = place(m, s, &pen);
        // Down past the tip's threshold, and up again only once well under
        // it, so a pen held at the threshold doesn't flicker on and off.
        let touching = if self.down { level > s.tip * 0.6 } else { level > s.tip };
        // Touching always gives some pressure: the lightest stroke still draws.
        let pressure = if touching { curve(level, s.tip, s.full, s.firmness).max(1.0 / 1024.0) } else { 0.0 };
        set_live(|l| {
            l.near = true;
            l.x = at.x;
            l.y = at.y;
            l.level = level;
            l.pressure = pressure;
            l.touching = touching;
        });
        let eraser =
            (pen.lower && s.lower == Button::Eraser) || (pen.upper && s.upper == Button::Eraser) || self.aux_eraser;
        // The buttons that stand for mouse buttons or keys.
        for (now, was, b) in [(pen.lower, self.lower, &s.lower), (pen.upper, self.upper, &s.upper)] {
            if now != was {
                button(b, now, Some(at));
            }
        }
        self.lower = pen.lower;
        self.upper = pen.upper;
        self.contact(s, Some(at), touching, pressure, eraser);
    }

    fn contact(&mut self, s: &Setup, at: Option<POINT>, touching: bool, pressure: f32, eraser: bool) {
        let first = !self.near;
        let (was, now) = (self.down, touching);
        self.near = true;
        self.down = now;
        if !s.ink {
            mouse(MOUSE_EVENT_FLAGS(0), at);
            match (was, now) {
                (false, true) => mouse(MOUSEEVENTF_LEFTDOWN, None),
                (true, false) => mouse(MOUSEEVENTF_LEFTUP, None),
                _ => {}
            }
            return;
        }
        let mut flags = POINTER_FLAG_INRANGE;
        flags |= match (was, now) {
            (false, true) => POINTER_FLAG_DOWN | POINTER_FLAG_INCONTACT | POINTER_FLAG_FIRSTBUTTON,
            (true, true) => POINTER_FLAG_UPDATE | POINTER_FLAG_INCONTACT | POINTER_FLAG_FIRSTBUTTON,
            (true, false) => POINTER_FLAG_UP,
            (false, false) => POINTER_FLAG_UPDATE,
        };
        if first {
            flags |= POINTER_FLAG_NEW;
        }
        self.inject(at, flags, pressure, eraser);
    }

    fn leave(&mut self, s: &Setup) {
        self.near = false;
        self.down = false;
        if s.ink {
            self.inject(None, POINTER_FLAG_UPDATE, 0.0, false);
        }
    }

    fn inject(&mut self, at: Option<POINT>, flags: POINTER_FLAGS, pressure: f32, eraser: bool) {
        unsafe {
            if self.pen.is_none() {
                self.pen = CreateSyntheticPointerDevice(PT_PEN, 1, POINTER_FEEDBACK_DEFAULT).ok();
            }
            let Some(dev) = self.pen else { return };
            let mut pt = POINT::default();
            match at {
                Some(p) => pt = p,
                None => {
                    let _ = GetCursorPos(&mut pt);
                }
            }
            self.frame = self.frame.wrapping_add(1);
            let info = POINTER_PEN_INFO {
                pointerInfo: POINTER_INFO {
                    pointerType: PT_PEN,
                    pointerId: 0,
                    frameId: self.frame,
                    pointerFlags: flags,
                    ptPixelLocation: pt,
                    ..Default::default()
                },
                penFlags: if eraser { PEN_FLAG_ERASER | PEN_FLAG_INVERTED } else { 0 },
                penMask: PEN_MASK_PRESSURE,
                pressure: (pressure.clamp(0.0, 1.0) * 1024.0) as u32,
                ..Default::default()
            };
            let input = POINTER_TYPE_INFO { r#type: PT_PEN, Anonymous: POINTER_TYPE_INFO_0 { penInfo: info } };
            let _ = InjectSyntheticPointerInput(dev, &[input]);
        }
    }
}

impl Drop for Out {
    fn drop(&mut self) {
        if let Some(d) = self.pen.take() {
            unsafe { DestroySyntheticPointerDevice(d) };
        }
    }
}

// --------------------------------------------------------------------- run --

/// Whether a vendor's own tablet driver is running (it takes the tablet too).
fn vendor_driver() -> Option<&'static str> {
    use windows::Win32::System::Diagnostics::ToolHelp::*;
    const KNOWN: [(&str, &str); 3] = [
        ("tabletservice.exe", "the tablet's own driver"),
        ("tstart.exe", "the tablet's own driver"),
        ("opentabletdriver.daemon.exe", "OpenTabletDriver"),
    ];
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(snap, &mut e).is_ok();
        let mut found = None;
        while ok && found.is_none() {
            let n = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(0);
            let name = String::from_utf16_lossy(&e.szExeFile[..n]).to_ascii_lowercase();
            found = KNOWN.iter().find(|(p, _)| *p == name).map(|k| k.1);
            ok = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
        found
    }
}

fn run() {
    crate::config::log("tablet: driver started");
    // Until when to look every two seconds (a device just came, or the driver just started).
    let mut eager = Instant::now() + AFTER_DEVICE;
    while setup().is_some_and(|s| s.on) {
        let list = interfaces();
        let found = MODELS.iter().find_map(|m| {
            list.iter()
                .find(|i| i.vid == m.vid && i.pid == m.pid && i.input == m.pen_report)
                .map(|i| (m, i.path.clone()))
        });
        let Some((m, path)) = found else {
            set_status("No tablet it knows is plugged in (10moon, Vinsa and their relatives).");
            let wait = if Instant::now() < eager { Duration::from_secs(2) } else { IDLE_LOOK };
            if wait_kick(wait) {
                eager = Instant::now() + AFTER_DEVICE;
            }
            continue;
        };
        if let Some(other) = vendor_driver() {
            set_status(format!(
                "{} found, but {other} is running and holds it: close it (and stop it starting with Windows).",
                m.name
            ));
            std::thread::sleep(Duration::from_secs(3));
            continue;
        }
        let switched = switch_on(m, &list);
        let Some(h) = open(&path, (GENERIC_READ | GENERIC_WRITE).0).or_else(|| open(&path, GENERIC_READ.0)) else {
            set_status(format!("{} found, but it couldn't be opened.", m.name));
            std::thread::sleep(Duration::from_secs(3));
            continue;
        };
        crate::config::log(&format!("tablet: {} connected (tablet mode: {switched})", m.name));
        set_status(format!("{} connected", m.name));
        let present = Present::raise();
        read(m, h);
        drop(present);
        unsafe {
            let _ = CloseHandle(h);
        }
        set_status(format!("{} disconnected", m.name));
        std::thread::sleep(Duration::from_millis(500));
    }
    RUNNING.store(false, Ordering::Release);
    set_status("Off");
    crate::config::log("tablet: driver stopped");
}

/// Reads the pen until the tablet goes or the driver's turned off. The pen
/// is out of reach when reports stop coming for a moment (a reader thread
/// hands reports over, so that can be told).
fn read(m: &'static Model, h: HANDLE) {
    let (tx, rx) = std::sync::mpsc::channel::<Option<Vec<u8>>>();
    let hv = h.0 as isize;
    let len = m.pen_report as usize;
    std::thread::spawn(move || {
        let h = HANDLE(hv as *mut _);
        let mut buf = vec![0u8; len];
        loop {
            let mut got = 0u32;
            let ok = unsafe { ReadFile(h, Some(&mut buf), Some(&mut got), None).is_ok() };
            if !ok || got == 0 {
                let _ = tx.send(None);
                return;
            }
            if tx.send(Some(buf[..got as usize].to_vec())).is_err() {
                return;
            }
        }
    });
    let mut out = Out::default();
    let mut last = Instant::now();
    loop {
        let Some(s) = setup().filter(|s| s.on) else {
            out.send(m, &Setup { on: false, ..default_setup() }, None);
            unsafe {
                let _ = windows::Win32::System::IO::CancelIoEx(h, None);
            }
            return;
        };
        match rx.recv_timeout(Duration::from_millis(60)) {
            Ok(Some(r)) => {
                if let Some(down) = parse_buttons(m, &r) {
                    out.buttons(&s, down);
                }
                if let Some(pen) = parse(m, &r) {
                    last = Instant::now();
                    out.send(m, &s, Some(pen));
                }
            }
            Ok(None) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                out.send(m, &s, None);
                return;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if last.elapsed() > Duration::from_millis(80) {
                    out.send(m, &s, None);
                }
            }
        }
    }
}

fn default_setup() -> Setup {
    Setup {
        on: true,
        ink: true,
        main_screen: false,
        left_handed: false,
        keep_shape: true,
        firmness: 1.0,
        tip: 0.04,
        full: 0.9,
        lower: Button::Right,
        upper: Button::Middle,
        keys: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_tenmoon_report() {
        let m = &MODELS[0];
        let mut r = [0u8; 64];
        r[11] = 0xFF;
        r[1] = 0x08; // x 0x0800
        r[3] = 0x04; // y 0x0400
        let rest = m.pressure_rest as u16;
        r[5] = (rest >> 8) as u8;
        r[6] = rest as u8;
        let p = parse(m, &r).unwrap();
        assert!((p.x - 2048.0 / 4095.0).abs() < 1e-4 && (p.y - 1024.0 / 4095.0).abs() < 1e-4);
        assert!((p.raw - m.pressure_rest).abs() < 0.5 && !p.lower && !p.upper);
        // With the lower button: the reading's 50 higher, taken off again.
        r[9] = 4;
        let p = parse(m, &r).unwrap();
        assert!((p.raw - (m.pressure_rest - 50.0)).abs() < 0.5 && p.lower && !p.upper);
        // Not a pen report.
        r[11] = 0x33;
        assert!(parse(m, &r).is_none());
    }

    #[test]
    fn learns_where_the_pen_rests() {
        let m = &MODELS[0];
        let mut c = Calib::new(m);
        // This pen hovers well under the usual rest: not pressed.
        for raw in [1500.0, 1502.0, 1499.0, 1501.0] {
            assert_eq!(c.level(raw), 0.0);
        }
        assert!(c.level(1500.0) < 0.01);
        // Pressed: deeper is harder, and the travel grows past the least.
        assert!((c.level(1250.0) - 0.5).abs() < 0.02);
        assert!(c.level(700.0) > 0.99);
        assert!((c.level(1100.0) - 0.5).abs() < 0.02);
        // Out of reach and back, resting a little higher now.
        c.away();
        for raw in [1520.0, 1521.0, 1520.0, 1519.0] {
            c.level(raw);
        }
        assert!(c.level(1520.0) < 0.01);
    }

    #[test]
    fn reads_shortcuts_and_buttons() {
        assert_eq!(keys("ctrl+shift+z"), Some(vec![0x11, 0x10, b'Z' as u16]));
        assert_eq!(keys("f5"), Some(vec![0x74]));
        assert_eq!(keys("ctrl+plus"), Some(vec![0x11, 0xBB]));
        assert_eq!(keys("ctrl+nope"), None);
        // Typed with a space rather than a +.
        assert_eq!(keys("ctrl z"), Some(vec![0x11, b'Z' as u16]));
        assert_eq!(keys("ctrl + shift z"), Some(vec![0x11, 0x10, b'Z' as u16]));
        // Keys pressed into a box are written back as they're read.
        assert_eq!(keys_text(&[0x11, 0x10, b'Z' as u16]).as_deref(), Some("ctrl+shift+z"));
        assert_eq!(keys_text(&[0x11, 0xBB]).as_deref(), Some("ctrl+plus"));
        assert_eq!(keys_text(&[0x12]).as_deref(), Some("alt"));
        assert_eq!(keys_text(&[0xFF]), None);
        for vk in 0x08..=0xDE {
            if let Some(t) = keys_text(&[0x11, vk]) {
                assert_eq!(keys(&t), Some(vec![0x11, vk]), "{t}");
            }
        }
        assert_eq!(Button::from_text("Right"), Button::Right);
        assert_eq!(Button::from_text(""), Button::Nothing);
        assert_eq!(Button::from_text("space"), Button::Keys(vec![0x20]));
        // The tablet's buttons: the first, and the tenth (bit 0 clear with 0x33).
        let m = &MODELS[0];
        let mut r = [0u8; 64];
        r[12] = 0x31;
        r[11] = 0xFE;
        assert_eq!(parse_buttons(m, &r), Some(1));
        r[12] = 0x33;
        assert_eq!(parse_buttons(m, &r), Some(1 << 9));
        // Let go of: the same report with byte 11 back at 0xFF (as the
        // 10moon sends it with the pen away), or any pen report.
        r[11] = 0xFF;
        assert_eq!(parse_buttons(m, &r), Some(0));
        assert_eq!(parse_buttons(m, &r[..12]), None);
        // One of the buttons byte 11 doesn't carry (as a T605 sends its
        // lower ones): byte 12 alone, which isn't a pen report.
        r[12] = 0x32;
        assert_eq!(parse_buttons(m, &r), Some(1 << 7));
        assert!(parse(m, &r).is_none());
    }

    #[test]
    fn the_pressure_curve() {
        assert_eq!(curve(0.02, 0.04, 0.9, 1.0), 0.0);
        assert_eq!(curve(0.95, 0.04, 0.9, 1.0), 1.0);
        let mid = curve(0.47, 0.04, 0.9, 1.0);
        assert!((mid - 0.5).abs() < 0.01);
        // Firmer: the same press gives less.
        assert!(curve(0.47, 0.04, 0.9, 2.0) < mid);
    }
}
