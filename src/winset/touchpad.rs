//! Bluetooth & devices > Touchpad, as Windows' Settings has it: leave it on
//! with a mouse, cursor speed, how sensitive taps are, the taps themselves,
//! scrolling and zooming, haptics, and what Windows' own three- and
//! four-finger gestures do. Read and changed live through Windows'
//! documented touchpad parameters (`SPI_GETTOUCHPADPARAMETERS`, Windows 11
//! 24H2 on); the gesture choices are kept in the registry, where Windows'
//! Settings keeps them. Cascade's own gestures (`crate::gestures`) are on
//! the same page.

use std::ffi::c_void;

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Registry::HKEY_CURRENT_USER;
use windows::Win32::UI::WindowsAndMessaging::{
    SystemParametersInfoW, SYSTEM_PARAMETERS_INFO_ACTION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};

use super::{pick, reg_dword, set_reg_dword};
use crate::config;

const SPI_GETTOUCHPADPARAMETERS: u32 = 0x00AE;
const SPI_SETTOUCHPADPARAMETERS: u32 = 0x00AF;
const VERSION_1: u32 = 1;
const PTP: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\PrecisionTouchPad";

/// `TOUCHPAD_PARAMETERS` (winuser.h), version 1: two words of flags as
/// Windows lays its bit fields out, then the numbers.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
struct Params {
    version: u32,
    max_contacts: u32,
    legacy_features: i32,
    /// touchpadPresent, legacyTouchpadPresent, externalMousePresent,
    /// touchpadEnabled, touchpadActive, feedbackSupported, clickForceSupported.
    info: u32,
    /// allowActiveWhenMousePresent, feedbackEnabled, tapEnabled,
    /// tapAndDragEnabled, twoFingerTapEnabled, rightClickZoneEnabled,
    /// mouseAccelSettingHonored, panEnabled, zoomEnabled, scrollDirectionReversed.
    user: u32,
    sensitivity: i32,
    cursor_speed: u32,
    feedback_intensity: u32,
    click_force: u32,
    right_zone_width: u32,
    right_zone_height: u32,
}

mod info {
    pub const PRESENT: u32 = 1 << 0;
    pub const FEEDBACK: u32 = 1 << 5;
    pub const CLICK_FORCE: u32 = 1 << 6;
}

/// The user settings' bits, by key.
fn bit(key: &str) -> Option<u32> {
    Some(match key {
        "win_tp_with_mouse" => 1 << 0,
        "win_tp_haptics" => 1 << 1,
        "win_tp_tap" => 1 << 2,
        "win_tp_tap_drag" => 1 << 3,
        "win_tp_two_tap" => 1 << 4,
        "win_tp_corner" => 1 << 5,
        "win_tp_scroll" => 1 << 7,
        "win_tp_zoom" => 1 << 8,
        "win_tp_reverse" => 1 << 9,
        _ => return None,
    })
}

fn read() -> Option<Params> {
    let mut p = Params { version: VERSION_1, ..Default::default() };
    let ok = unsafe {
        SystemParametersInfoW(
            SYSTEM_PARAMETERS_INFO_ACTION(SPI_GETTOUCHPADPARAMETERS),
            std::mem::size_of::<Params>() as u32,
            Some(&mut p as *mut Params as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    }
    .is_ok();
    ok.then_some(p)
}

fn write(p: &mut Params) {
    p.version = VERSION_1;
    let r = unsafe {
        SystemParametersInfoW(
            SYSTEM_PARAMETERS_INFO_ACTION(SPI_SETTOUCHPADPARAMETERS),
            std::mem::size_of::<Params>() as u32,
            Some(p as *mut Params as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(3),
        )
    };
    if let Err(e) = r {
        config::log(&format!("touchpad: settings not taken: {e}"));
    }
}

/// Windows' own gestures: (key, registry value, the choices: (value, label)).
/// A picker's choices: (value, label).
type Choices = &'static [(u32, &'static str)];

const GESTURES: [(&str, &str, Choices); 4] = [
    ("win_tp_3swipe", "ThreeFingerSlideEnabled", SWIPES),
    ("win_tp_3tap", "ThreeFingerTapEnabled", TAPS),
    ("win_tp_4swipe", "FourFingerSlideEnabled", SWIPES),
    ("win_tp_4tap", "FourFingerTapEnabled", TAPS),
];
const SWIPES: &[(u32, &str)] = &[
    (0, "Nothing"),
    (1, "Switch apps and show the desktop"),
    (2, "Switch desktops and show the desktop"),
    (3, "Change audio and volume"),
];
const TAPS: &[(u32, &str)] = &[
    (0, "Nothing"),
    (1, "Open search"),
    (2, "Notification centre"),
    (3, "Play and pause"),
    (4, "Middle mouse button"),
];
const SENSITIVITY: [&str; 5] =
    ["Most sensitive", "High sensitivity", "Medium sensitivity", "Low sensitivity", "Least sensitive"];

fn gesture(key: &str) -> Option<&'static (&'static str, &'static str, Choices)> {
    GESTURES.iter().find(|g| g.0 == key)
}

/// Cascade's own gesture rows: `win_gesture_3_up` and the like.
fn ours(key: &str) -> Option<&'static str> {
    let g = key.strip_prefix("win_gesture_")?;
    crate::gestures::GESTURES.iter().copied().find(|x| *x == g)
}

pub fn get(key: &str) -> Option<String> {
    if key == "win_gestures" {
        return Some(crate::gestures::settings().on.to_string());
    }
    if let Some(g) = ours(key) {
        return Some(crate::gestures::label(g));
    }
    if let Some((_, value, choices)) = gesture(key) {
        let v = reg_dword(HKEY_CURRENT_USER, PTP, value).unwrap_or(1);
        return Some(choices.iter().find(|c| c.0 == v).map_or("Custom".into(), |c| c.1.to_string()));
    }
    let p = read();
    if let Some(b) = bit(key) {
        return Some(p.is_some_and(|p| p.user & b != 0).to_string());
    }
    let p = p?;
    Some(match key {
        "win_tp_speed" => p.cursor_speed.clamp(1, 20).to_string(),
        "win_tp_sensitivity" => SENSITIVITY[(p.sensitivity.clamp(0, 4)) as usize].to_string(),
        "win_tp_scroll_dir" => (if p.user & (1 << 9) != 0 { "down" } else { "up" }).to_string(),
        "win_tp_intensity" => p.feedback_intensity.min(100).to_string(),
        "win_tp_force" => p.click_force.min(100).to_string(),
        _ => return None,
    })
}

pub fn desc(_key: &str) -> Option<String> {
    None
}

pub fn shown(key: &str) -> Option<bool> {
    let ours = key == "win_gestures" || key.starts_with("win_gesture_") || key == "win_gestures_note";
    if !(key.starts_with("win_tp_") || ours) {
        return None;
    }
    let p = read();
    let present = p.is_some_and(|p| p.info & info::PRESENT != 0);
    if !present {
        return Some(false);
    }
    if key.starts_with("win_gesture_") && !crate::gestures::settings().on {
        return Some(false);
    }
    let info = p.map_or(0, |p| p.info);
    Some(match key {
        "win_tp_haptics" => info & info::FEEDBACK != 0,
        "win_tp_intensity" => info & info::FEEDBACK != 0 && p.is_some_and(|p| p.user & (1 << 1) != 0),
        "win_tp_force" => info & info::CLICK_FORCE != 0,
        _ => true,
    })
}

pub fn set(key: &str, v: &str) -> Option<()> {
    let on = v == "true";
    if key == "win_gestures" {
        crate::gestures::update(|s| s.on = on);
        return Some(());
    }
    let b = bit(key);
    let n = v.parse::<f32>().ok().map(|f| f.round().max(0.0) as u32);
    if b.is_none() && !matches!(key, "win_tp_speed" | "win_tp_intensity" | "win_tp_force" | "win_tp_scroll_dir") {
        return None;
    }
    let mut p = read()?;
    match (key, b) {
        (_, Some(b)) => {
            if on {
                p.user |= b
            } else {
                p.user &= !b
            }
        }
        ("win_tp_scroll_dir", _) => {
            if v == "down" {
                p.user |= 1 << 9
            } else {
                p.user &= !(1 << 9)
            }
        }
        ("win_tp_speed", _) => p.cursor_speed = n?.clamp(1, 20),
        ("win_tp_intensity", _) => p.feedback_intensity = n?.min(100),
        ("win_tp_force", _) => p.click_force = n?.min(100),
        _ => return None,
    }
    write(&mut p);
    Some(())
}

pub fn action(key: &str, owner: HWND) -> Option<()> {
    if let Some(g) = ours(key) {
        let list = crate::gestures::choices(g);
        let names: Vec<String> = list.iter().map(|(_, l)| l.to_string()).collect();
        let now = crate::gestures::settings().action(g).to_string();
        if let Some(i) = pick(owner, &names, list.iter().position(|(a, _)| *a == now)) {
            crate::gestures::set_action(g, list[i].0);
        }
        return Some(());
    }
    if let Some((_, value, choices)) = gesture(key) {
        let names: Vec<String> = choices.iter().map(|c| c.1.to_string()).collect();
        let now = reg_dword(HKEY_CURRENT_USER, PTP, value).unwrap_or(1);
        if let Some(i) = pick(owner, &names, choices.iter().position(|c| c.0 == now)) {
            set_reg_dword(HKEY_CURRENT_USER, PTP, value, choices[i].0);
            config::log(&format!("touchpad: {value} = {}", choices[i].0));
        }
        return Some(());
    }
    match key {
        "win_tp_sensitivity" => {
            let mut p = read()?;
            let names: Vec<String> = SENSITIVITY[..4].iter().map(|s| s.to_string()).collect();
            if let Some(i) = pick(owner, &names, Some(p.sensitivity.clamp(0, 3) as usize)) {
                p.sensitivity = i as i32;
                write(&mut p);
            }
        }
        "win_tp_more" => crate::shell::open("main.cpl"),
        _ => return None,
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parameters_are_laid_out_as_windows_has_them() {
        // 3 UINTs/enums, 2 words of bit fields, then 6 more: 11 x 4 bytes.
        assert_eq!(std::mem::size_of::<Params>(), 44);
    }
}
