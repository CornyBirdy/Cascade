//! Devices: the mouse (primary button, pointer speed and precision, the
//! wheel, double-click speed), the keyboard (repeat delay and rate, the
//! text cursor's blink, access-key underlines). As Windows' Settings >
//! Bluetooth & devices, through the same system parameters it sets, so every
//! app follows at once. (Bluetooth devices are `crate::bt`'s.)

use std::ffi::c_void;

use windows::core::BOOL;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Registry::HKEY_CURRENT_USER;
use windows::Win32::UI::Input::KeyboardAndMouse::SwapMouseButton;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::{pick, set_reg_dword, set_reg_text};
use crate::config;

const SAVE: SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS = SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(3); // SPIF_UPDATEINIFILE | SPIF_SENDCHANGE
const SPI_GETMOUSEWHEELROUTING: u32 = 0x201C;
const SPI_SETMOUSEWHEELROUTING: u32 = 0x201D;
const SPI_GETWHEELSCROLLCHARS: u32 = 0x006C;
const SPI_SETWHEELSCROLLCHARS: u32 = 0x006D;

/// A parameter read into a u32 (or an i32/BOOL, which are the same size).
fn spi_get(action: SYSTEM_PARAMETERS_INFO_ACTION) -> u32 {
    let mut v = 0u32;
    unsafe {
        let _ = SystemParametersInfoW(
            action,
            0,
            Some(&mut v as *mut u32 as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    v
}

/// Sets a parameter Windows takes in uiParam.
fn spi_set_ui(action: SYSTEM_PARAMETERS_INFO_ACTION, v: u32) {
    unsafe {
        let _ = SystemParametersInfoW(action, v, None, SAVE);
    }
}

/// Sets a parameter Windows takes as the pointer's value itself.
fn spi_set_pv(action: SYSTEM_PARAMETERS_INFO_ACTION, v: u32) {
    unsafe {
        let _ = SystemParametersInfoW(action, 0, Some(v as usize as *mut c_void), SAVE);
    }
}

fn num(v: &str) -> Option<u32> {
    v.parse::<f32>().ok().map(|f| f.round().max(0.0) as u32)
}

fn precision() -> bool {
    let mut p = [0i32; 3];
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETMOUSE,
            0,
            Some(p.as_mut_ptr() as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    p[2] != 0
}

fn set_precision(on: bool) {
    // Windows' own values for "Enhance pointer precision".
    let mut p: [i32; 3] = if on { [6, 10, 1] } else { [0, 0, 0] };
    unsafe {
        let _ = SystemParametersInfoW(SPI_SETMOUSE, 0, Some(p.as_mut_ptr() as *mut c_void), SAVE);
    }
}

// -------------------------------------------------------------- the page --

pub fn get(key: &str) -> Option<String> {
    let b = |v: bool| v.to_string();
    Some(match key {
        "win_mouse_primary" => {
            (if unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0 { "Right" } else { "Left" }).to_string()
        }
        "win_mouse_speed" => spi_get(SPI_GETMOUSESPEED).to_string(),
        "win_mouse_precision" => b(precision()),
        "win_mouse_wheel" => {
            let n = spi_get(SPI_GETWHEELSCROLLLINES);
            // u32::MAX: a screen at a time.
            (if n == u32::MAX { 100 } else { n }).to_string()
        }
        "win_mouse_inactive" => b(spi_get(SYSTEM_PARAMETERS_INFO_ACTION(SPI_GETMOUSEWHEELROUTING)) != 0),
        "win_mouse_dblclick" => {
            unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime() }.to_string()
        }
        "win_mouse_sideways" => {
            spi_get(SYSTEM_PARAMETERS_INFO_ACTION(SPI_GETWHEELSCROLLCHARS)).clamp(1, 100).to_string()
        }
        "win_mouse_trails" => b(spi_get(SPI_GETMOUSETRAILS) > 1),
        "win_mouse_sonar" => b(spi_get(SPI_GETMOUSESONAR) != 0),
        "win_mouse_vanish" => b(spi_get(SPI_GETMOUSEVANISH) != 0),
        "win_mouse_snap" => b(spi_get(SPI_GETSNAPTODEFBUTTON) != 0),
        "win_mouse_shadow" => b(spi_get(SPI_GETCURSORSHADOW) != 0),
        "win_kb_delay" => spi_get(SPI_GETKEYBOARDDELAY).to_string(),
        "win_kb_rate" => spi_get(SPI_GETKEYBOARDSPEED).to_string(),
        "win_kb_blink" => unsafe { GetCaretBlinkTime() }.to_string(),
        "win_kb_cues" => b(spi_get(SPI_GETKEYBOARDCUES) != 0),
        _ => return None,
    })
}

pub fn desc(_key: &str) -> Option<String> {
    None
}

pub fn shown(_key: &str) -> Option<bool> {
    None
}

pub fn set(key: &str, v: &str) -> Option<()> {
    let on = v == "true";
    match key {
        "win_mouse_speed" => spi_set_pv(SPI_SETMOUSESPEED, num(v)?.clamp(1, 20)),
        "win_mouse_precision" => set_precision(on),
        "win_mouse_wheel" => spi_set_ui(SPI_SETWHEELSCROLLLINES, num(v)?.clamp(1, 100)),
        "win_mouse_inactive" => {
            // 2: the wheel scrolls what's under the pointer; 0: only the window in front.
            let value = if on { 2 } else { 0 };
            spi_set_pv(SYSTEM_PARAMETERS_INFO_ACTION(SPI_SETMOUSEWHEELROUTING), value);
            set_reg_dword(HKEY_CURRENT_USER, "Control Panel\\Desktop", "MouseWheelRouting", value);
        }
        "win_mouse_dblclick" => {
            let ms = num(v)?.clamp(200, 900);
            spi_set_ui(SPI_SETDOUBLECLICKTIME, ms);
        }
        "win_mouse_sideways" => {
            spi_set_ui(SYSTEM_PARAMETERS_INFO_ACTION(SPI_SETWHEELSCROLLCHARS), num(v)?.clamp(1, 100))
        }
        // A trail of five pointers; 0 is none.
        "win_mouse_trails" => spi_set_ui(SPI_SETMOUSETRAILS, if on { 5 } else { 0 }),
        "win_mouse_sonar" => spi_set_pv(SPI_SETMOUSESONAR, on as u32),
        "win_mouse_vanish" => spi_set_pv(SPI_SETMOUSEVANISH, on as u32),
        "win_mouse_snap" => spi_set_ui(SPI_SETSNAPTODEFBUTTON, on as u32),
        "win_mouse_shadow" => spi_set_pv(SPI_SETCURSORSHADOW, on as u32),
        "win_kb_delay" => spi_set_ui(SPI_SETKEYBOARDDELAY, num(v)?.min(3)),
        "win_kb_rate" => spi_set_ui(SPI_SETKEYBOARDSPEED, num(v)?.min(31)),
        "win_kb_blink" => {
            let ms = num(v)?.clamp(100, 1200);
            unsafe {
                let _ = SetCaretBlinkTime(ms);
            }
            set_reg_text(HKEY_CURRENT_USER, "Control Panel\\Desktop", "CursorBlinkRate", &ms.to_string());
        }
        "win_kb_cues" => spi_set_pv(SPI_SETKEYBOARDCUES, on as u32),
        _ => return None,
    }
    config::log(&format!("devices: {key} = {v}"));
    Some(())
}

pub fn action(key: &str, owner: HWND) -> Option<()> {
    match key {
        "win_mouse_primary" => {
            let names = vec!["Left".to_string(), "Right".to_string()];
            let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
            if let Some(i) = pick(owner, &names, Some(swapped as usize)) {
                unsafe {
                    let _: BOOL = SwapMouseButton(i == 1);
                }
                set_reg_text(
                    HKEY_CURRENT_USER,
                    "Control Panel\\Mouse",
                    "SwapMouseButtons",
                    if i == 1 { "1" } else { "0" },
                );
            }
        }
        "win_mouse_pointers" => {
            crate::shell::launch("control.exe", "main.cpl,,1", false);
        }
        "win_mouse_more" => {
            crate::shell::launch("control.exe", "main.cpl", false);
        }
        _ => return None,
    }
    Some(())
}
