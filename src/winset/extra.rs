//! The rest of Windows' Settings that Cascade's pages didn't have yet,
//! page by page as Windows has them (see docs/windows-settings.md for the
//! whole list, and what can't be done): most are one value in the registry
//! or one system parameter, so they're tables here; the few that need
//! Windows' own tools (a network's profile, the firewall's sharing rules,
//! the region and format) run them.

use std::ffi::c_void;

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
use windows::Win32::UI::WindowsAndMessaging::*;

use super::{del_reg_value, pick, reg_dword, reg_text, run_hidden, set_reg_dword, set_reg_text, subkeys, Slow};
use crate::config;

const ADV: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced";
const SENSE: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\StorageSense\\Parameters\\StoragePolicy";
const NOTIFS: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Notifications\\Settings";
const CONSENT: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore";
const STARTUP: &str = "Console\\%%Startup";
const PS: &str = "Software\\Microsoft\\PowerShell\\1\\ShellIds\\Microsoft.PowerShell";
const SUDO: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Sudo";
const AIC: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Explorer";
const MAGNIFIER: &str = "Software\\Microsoft\\ScreenMagnifier";

/// A switch kept in one DWORD of the user's registry.
struct Switch {
    key: &'static str,
    path: &'static str,
    value: &'static str,
    on: u32,
    off: u32,
    /// What it is while unset (Windows' default).
    default: bool,
    /// Tell windows it changed (the area WM_SETTINGCHANGE names), or "".
    area: &'static str,
}

const fn sw(key: &'static str, path: &'static str, value: &'static str, default: bool) -> Switch {
    Switch { key, path, value, on: 1, off: 0, default, area: "" }
}

/// On is 0: the value says the opposite.
const fn inv(key: &'static str, path: &'static str, value: &'static str, default: bool) -> Switch {
    Switch { key, path, value, on: 0, off: 1, default, area: "" }
}

const SWITCHES: &[Switch] = &[
    // System > Notifications.
    sw(
        "win_notif_finish",
        "Software\\Microsoft\\Windows\\CurrentVersion\\UserProfileEngagement",
        "ScoobeSystemSettingEnabled",
        true,
    ),
    sw("win_notif_calls_lock", NOTIFS, "NOC_GLOBAL_SETTING_ALLOW_CRITICAL_TOASTS_ABOVE_LOCK", true),
    // System > Advanced > File Explorer.
    Switch { area: "ShellState", ..inv("win_empty_drives", ADV, "HideDrivesWithNoMedia", false) },
    Switch { area: "ShellState", ..sw("win_super_hidden", ADV, "ShowSuperHidden", false) },
    // Bluetooth & devices.
    sw("win_bt_swift", "Software\\Microsoft\\Windows\\CurrentVersion\\Bluetooth", "QuickPair", true),
    inv(
        "win_printer_default",
        "Software\\Microsoft\\Windows NT\\CurrentVersion\\Windows",
        "LegacyDefaultPrinterMode",
        true,
    ),
    sw("win_usb_errors", "Software\\Microsoft\\Shell\\USB", "NotifyOnUsbErrors", true),
    sw("win_usb_weak", "Software\\Microsoft\\Shell\\USB", "NotifyOnWeakCharger", true),
    inv(
        "win_autoplay_all",
        "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\AutoplayHandlers",
        "DisableAutoplay",
        true,
    ),
    // Apps > Video playback.
    sw(
        "win_video_enhance",
        "Software\\Microsoft\\Windows\\CurrentVersion\\VideoSettings",
        "EnableAutoEnhanceDuringPlayback",
        true,
    ),
    // Accounts > Sign-in options.
    sw("win_dynamic_lock", "Software\\Microsoft\\Windows NT\\CurrentVersion\\Winlogon", "EnableGoodbye", false),
    sw("win_restart_apps", "Software\\Microsoft\\Windows NT\\CurrentVersion\\Winlogon", "RestartApps", false),
    // Time & language > Typing.
    sw("win_type_suggest", "Software\\Microsoft\\Input\\Settings", "EnableHwkbTextPrediction", false),
    sw("win_type_multi", "Software\\Microsoft\\Input\\Settings", "MultilingualEnabled", false),
    sw("win_type_insights", "Software\\Microsoft\\Input\\Settings", "InsightsEnabled", true),
    sw("win_type_autocorrect", "Software\\Microsoft\\TabletTip\\1.7", "EnableAutocorrection", true),
    sw("win_type_spelling", "Software\\Microsoft\\TabletTip\\1.7", "EnableSpellchecking", true),
    // Gaming > Game Bar.
    sw("win_game_controller", "Software\\Microsoft\\GameBar", "UseNexusForGameBarEnabled", true),
    // Accessibility.
    sw("win_narrator_key", "Software\\Microsoft\\Narrator\\NoRoam", "WinEnterLaunchEnabled", true),
    sw("win_magnifier_invert", MAGNIFIER, "Invert", false),
    // Privacy & security > Search.
    sw(
        "win_search_history",
        "Software\\Microsoft\\Windows\\CurrentVersion\\SearchSettings",
        "IsDeviceSearchHistoryEnabled",
        true,
    ),
    sw(
        "win_search_msa",
        "Software\\Microsoft\\Windows\\CurrentVersion\\SearchSettings",
        "IsMSACloudSearchEnabled",
        true,
    ),
    sw(
        "win_search_aad",
        "Software\\Microsoft\\Windows\\CurrentVersion\\SearchSettings",
        "IsAADCloudSearchEnabled",
        true,
    ),
    // Privacy & security > Voice activation.
    sw(
        "win_voice_activation",
        "Software\\Microsoft\\Speech_OneCore\\Settings\\VoiceActivation\\UserPreferenceForAllApps",
        "AgentActivationEnabled",
        true,
    ),
];

/// More app permissions (the consent store's names).
fn capability(key: &str) -> Option<&'static str> {
    Some(match key {
        "win_cap_callhistory" => "phoneCallHistory",
        "win_cap_ai" => "systemAIModels",
        _ => return None,
    })
}

/// Machine-wide switches (Windows asks for permission to change them): (key, path, value).
fn machine(key: &str) -> Option<(&'static str, &'static str)> {
    Some(match key {
        "win_dev_mode" => {
            ("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\AppModelUnlock", "AllowDevelopmentWithoutDevLicense")
        }
        "win_long_paths" => ("SYSTEM\\CurrentControlSet\\Control\\FileSystem", "LongPathsEnabled"),
        _ => return None,
    })
}

fn switch(key: &str) -> Option<&'static Switch> {
    SWITCHES.iter().find(|s| s.key == key)
}

/// Runs `command` as administrator off the window's thread, then shows the new values.
fn admin(what: &'static str, command: String, after: fn()) {
    std::thread::spawn(move || {
        let r = super::run_admin(&command);
        config::log(&format!("windows: {what}: {r:?}"));
        after();
        super::changed();
    });
}

fn nothing() {}

// ------------------------------------------------------------ parameters --

fn spi_u32(get: SYSTEM_PARAMETERS_INFO_ACTION) -> u32 {
    let mut v = 0u32;
    unsafe {
        let _ = SystemParametersInfoW(
            get,
            0,
            Some(&mut v as *mut u32 as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    v
}

const SAVE: SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS = SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(3);

fn sound_sentry() -> windows::Win32::UI::Accessibility::SOUNDSENTRYW {
    let mut s = windows::Win32::UI::Accessibility::SOUNDSENTRYW {
        cbSize: std::mem::size_of::<windows::Win32::UI::Accessibility::SOUNDSENTRYW>() as u32,
        ..Default::default()
    };
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETSOUNDSENTRY,
            s.cbSize,
            Some(&mut s as *mut _ as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    s
}

fn mouse_keys() -> windows::Win32::UI::Accessibility::MOUSEKEYS {
    let mut m = windows::Win32::UI::Accessibility::MOUSEKEYS {
        cbSize: std::mem::size_of::<windows::Win32::UI::Accessibility::MOUSEKEYS>() as u32,
        ..Default::default()
    };
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETMOUSEKEYS,
            m.cbSize,
            Some(&mut m as *mut _ as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    m
}

fn touch_screen() -> bool {
    unsafe { GetSystemMetrics(SM_MAXIMUMTOUCHES) > 0 }
}

// --------------------------------------------------------- storage sense --

/// Storage Sense's pickers: (key, its days value, its on value, the choices).
/// A picker's choices: (value, label).
type Choices = &'static [(u32, &'static str)];

const SENSE_PICKS: [(&str, &str, &str, Choices); 3] = [
    (
        "win_sense_when",
        "2048",
        "",
        &[(1, "Every day"), (7, "Every week"), (30, "Every month"), (0, "When space is low")],
    ),
    (
        "win_sense_bin",
        "256",
        "08",
        &[(0, "Never"), (1, "After 1 day"), (14, "After 14 days"), (30, "After 30 days"), (60, "After 60 days")],
    ),
    (
        "win_sense_downloads",
        "512",
        "32",
        &[(0, "Never"), (1, "After 1 day"), (14, "After 14 days"), (30, "After 30 days"), (60, "After 60 days")],
    ),
];

fn sense_value(days: &str, on: &str) -> u32 {
    let d = reg_dword(HKEY_CURRENT_USER, SENSE, days);
    if !on.is_empty() && reg_dword(HKEY_CURRENT_USER, SENSE, on) == Some(0) {
        return 0;
    }
    // Windows' defaults: when space is low; the bin after 30 days; Downloads never.
    d.unwrap_or(match days {
        "256" => 30,
        _ => 0,
    })
}

// -------------------------------------------------------------- terminal --

const CONHOST: &str = "{B23D10C0-E52E-411E-9D5B-C09FDF709C7D}";
const LET_WINDOWS: &str = "{00000000-0000-0000-0000-000000000000}";
/// (label, DelegationConsole, DelegationTerminal).
const TERMINALS: [(&str, &str, &str); 3] = [
    ("Let Windows decide", LET_WINDOWS, LET_WINDOWS),
    ("Windows Console Host", CONHOST, CONHOST),
    ("Windows Terminal", "{2EACA947-7F5F-4CFA-BA87-8F7FBEEFBE69}", "{E12CFF52-A866-4C77-9A90-F570A7AA2C6B}"),
];

fn terminal() -> usize {
    let c = reg_text(HKEY_CURRENT_USER, STARTUP, "DelegationConsole").unwrap_or_default().to_ascii_uppercase();
    TERMINALS.iter().position(|t| t.1 == c).unwrap_or(0)
}

const SUDO_MODES: [(u32, &str); 4] = [(0, "Off"), (1, "In a new window"), (2, "With input turned off"), (3, "Inline")];
const SOURCES: [(&str, &str); 4] = [
    ("Anywhere", "Anywhere"),
    ("Recommendations", "Anywhere, but let me know if there's a comparable app in the Store"),
    ("PreferStore", "Anywhere, but warn me before installing an app that's not from the Store"),
    ("StoreOnly", "The Microsoft Store only"),
];
const ZOOM_STEPS: [u32; 6] = [25, 50, 100, 150, 200, 400];
const HANDS: [&str; 2] = ["Left-handed (menus open to the right)", "Right-handed (menus open to the left)"];

fn has_sudo() -> bool {
    std::env::var("SystemRoot").is_ok_and(|r| std::path::Path::new(&r).join("System32\\sudo.exe").exists())
}

// ------------------------------------------------------- time and region --

fn dst() -> Option<(String, bool)> {
    use windows::Win32::System::Time::GetDynamicTimeZoneInformation;
    let mut tz = Default::default();
    unsafe { GetDynamicTimeZoneInformation(&mut tz) };
    if tz.DaylightDate.wMonth == 0 {
        return None;
    }
    let n = tz.TimeZoneKeyName.iter().position(|&c| c == 0).unwrap_or(tz.TimeZoneKeyName.len());
    Some((String::from_utf16_lossy(&tz.TimeZoneKeyName[..n]), !tz.DynamicDaylightTimeDisabled))
}

fn geo_name(id: i32) -> String {
    use windows::Win32::Globalization::{GetGeoInfoW, GEO_FRIENDLYNAME};
    let mut buf = [0u16; 128];
    let n = unsafe { GetGeoInfoW(id, GEO_FRIENDLYNAME, Some(&mut buf), 0) } as usize;
    String::from_utf16_lossy(&buf[..n.saturating_sub(1)])
}

fn region() -> i32 {
    unsafe { windows::Win32::Globalization::GetUserGeoID(windows::Win32::Globalization::GEOCLASS_NATION) }
}

thread_local! {
    static GEOS: std::cell::RefCell<Vec<i32>> = const { std::cell::RefCell::new(Vec::new()) };
    static LOCALES: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

unsafe extern "system" fn each_geo(id: i32) -> windows::core::BOOL {
    GEOS.with(|g| g.borrow_mut().push(id));
    true.into()
}

unsafe extern "system" fn each_locale(name: PCWSTR, _flags: u32, _: LPARAM) -> windows::core::BOOL {
    if let Ok(n) = name.to_string() {
        LOCALES.with(|l| l.borrow_mut().push(n));
    }
    true.into()
}

/// Every country and region Windows knows, by name.
fn regions() -> Vec<(i32, String)> {
    use windows::Win32::Globalization::{EnumSystemGeoID, GEOCLASS_NATION};
    GEOS.with(|g| g.borrow_mut().clear());
    unsafe {
        let _ = EnumSystemGeoID(GEOCLASS_NATION.0 as u32, 0, Some(each_geo));
    }
    let mut out: Vec<(i32, String)> =
        GEOS.with(|g| g.borrow().iter().map(|&id| (id, geo_name(id))).filter(|(_, n)| !n.is_empty()).collect());
    out.sort_by(|a, b| a.1.cmp(&b.1));
    out
}

fn locale_name(name: &str, what: u32) -> String {
    use windows::Win32::Globalization::GetLocaleInfoEx;
    let mut buf = [0u16; 128];
    let n = unsafe { GetLocaleInfoEx(&HSTRING::from(name), what, Some(&mut buf)) } as usize;
    String::from_utf16_lossy(&buf[..n.saturating_sub(1)])
}

fn current_format() -> String {
    let mut buf = [0u16; 85];
    let n = unsafe { windows::Win32::Globalization::GetUserDefaultLocaleName(&mut buf) } as usize;
    String::from_utf16_lossy(&buf[..n.saturating_sub(1)])
}

/// The languages you've added (Windows' "preferred languages"), as their
/// first part: en, fr...
fn languages() -> Vec<String> {
    let raw = super::reg_multi(HKEY_CURRENT_USER, "Control Panel\\International\\User Profile", "Languages");
    let mut out: Vec<String> = raw.iter().filter_map(|l| l.split('-').next()).map(|l| l.to_ascii_lowercase()).collect();
    let cur = current_format();
    if let Some(l) = cur.split('-').next() {
        out.push(l.to_ascii_lowercase());
    }
    out.sort();
    out.dedup();
    out
}

/// The regional formats for your languages (every English one, say), by name.
fn formats() -> Vec<(String, String)> {
    use windows::Win32::Globalization::{EnumSystemLocalesEx, LOCALE_SLOCALIZEDDISPLAYNAME, LOCALE_SPECIFICDATA};
    LOCALES.with(|l| l.borrow_mut().clear());
    unsafe {
        let _ = EnumSystemLocalesEx(Some(each_locale), LOCALE_SPECIFICDATA, LPARAM(0), None);
    }
    let langs = languages();
    let mut out: Vec<(String, String)> = LOCALES.with(|l| {
        l.borrow()
            .iter()
            .filter(|n| n.split('-').next().is_some_and(|p| langs.iter().any(|l| l.eq_ignore_ascii_case(p))))
            .map(|n| (n.clone(), locale_name(n, LOCALE_SLOCALIZEDDISPLAYNAME)))
            .collect()
    });
    out.sort_by(|a, b| a.1.cmp(&b.1));
    out
}

// ----------------------------------------------------------- the network --

#[derive(Clone, Default)]
struct Sharing {
    /// Public, Private or DomainAuthenticated; empty when there's no network.
    category: String,
    discovery: bool,
    files: bool,
}

static SHARING: Slow<Sharing> = Slow::new();

/// The firewall groups Windows' Advanced sharing settings turn on and off.
const DISCOVERY: &str = "@FirewallAPI.dll,-32752";
const FILES: &str = "@FirewallAPI.dll,-28502";

fn read_sharing() -> Sharing {
    let script = format!(
        "$p=(Get-NetConnectionProfile | Select-Object -First 1).NetworkCategory; \
         $f=if($p -eq 'DomainAuthenticated'){{'Domain'}}else{{\"$p\"}}; \
         function On($g){{ @(Get-NetFirewallRule -Group $g -Direction Inbound -ErrorAction SilentlyContinue | \
           Where-Object {{ $_.Enabled -eq 'True' -and (\"$($_.Profile)\" -match $f -or \"$($_.Profile)\" -eq 'Any') }}).Count -gt 0 }}; \
         \"$p|$(On '{DISCOVERY}')|$(On '{FILES}')\""
    );
    let out = super::run_output("powershell.exe", &["-NoProfile", "-NonInteractive", "-Command", &script])
        .unwrap_or_default();
    let mut parts = out.trim().split('|');
    Sharing {
        category: parts.next().unwrap_or("").trim().to_string(),
        discovery: parts.next().is_some_and(|v| v.trim() == "True"),
        files: parts.next().is_some_and(|v| v.trim() == "True"),
    }
}

fn sharing() -> Option<Sharing> {
    SHARING.get(std::time::Duration::from_secs(30), read_sharing)
}

fn forget_sharing() {
    SHARING.forget();
}

fn profile_label(category: &str) -> &'static str {
    match category {
        "Private" => "Private network",
        "Public" => "Public network",
        "DomainAuthenticated" => "Domain network",
        "" => "Not connected",
        _ => "Unknown",
    }
}

// ------------------------------------------------- notifications per app --

/// The apps Windows has notification settings for: (id, on).
fn notifying_ids() -> Vec<(String, bool)> {
    subkeys(HKEY_CURRENT_USER, NOTIFS, Default::default())
        .into_iter()
        .filter(|id| !id.starts_with("Windows.") || id.starts_with("Windows.SystemToast."))
        .map(|id| {
            let on = reg_dword(HKEY_CURRENT_USER, &format!("{NOTIFS}\\{id}"), "Enabled") != Some(0);
            (id, on)
        })
        .collect()
}

/// The same with their names, for the menu (slower: each name is looked up).
fn notifying_apps() -> Vec<(String, String, bool)> {
    let mut out: Vec<(String, String, bool)> = notifying_ids()
        .into_iter()
        .map(|(id, on)| {
            let name = app_name(&id);
            (id, name, on)
        })
        .collect();
    out.sort_by_key(|a| a.1.to_lowercase());
    out.dedup_by(|a, b| a.1 == b.1);
    out
}

/// An app's name from its id (as the Start menu's list has it), else a tidy guess.
fn app_name(id: &str) -> String {
    use windows::Win32::UI::Shell::{IShellItem, SHCreateItemFromParsingName, SIGDN_NORMALDISPLAY};
    let shelled = unsafe {
        SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(format!("shell:AppsFolder\\{id}")), None)
            .ok()
            .and_then(|item| item.GetDisplayName(SIGDN_NORMALDISPLAY).ok())
            .map(|p| {
                let s = p.to_string().unwrap_or_default();
                windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as *const _));
                s
            })
    };
    if let Some(s) = shelled.filter(|s| !s.is_empty() && !s.contains('!')) {
        return s;
    }
    let base = id.strip_prefix("Windows.SystemToast.").unwrap_or(id);
    let (family, _) = base.split_once('!').unwrap_or((base, ""));
    let name = family.split('_').next().unwrap_or(family);
    let name = name.rsplit(['.', '\\']).next().unwrap_or(name);
    name.trim_end_matches(".exe").to_string()
}

// -------------------------------------------------------------- the page --

pub fn get(key: &str) -> Option<String> {
    let b = |v: bool| v.to_string();
    if let Some(s) = switch(key) {
        return Some(b(reg_dword(HKEY_CURRENT_USER, s.path, s.value).map_or(s.default, |x| x == s.on)));
    }
    if let Some(cap) = capability(key) {
        return Some(b(reg_text(HKEY_CURRENT_USER, &format!("{CONSENT}\\{cap}"), "Value").is_none_or(|v| v != "Deny")));
    }
    if let Some((path, value)) = machine(key) {
        return Some(b(reg_dword(HKEY_LOCAL_MACHINE, path, value) == Some(1)));
    }
    if let Some((_, days, on, choices)) = SENSE_PICKS.iter().find(|p| p.0 == key) {
        let v = sense_value(days, on);
        return Some(choices.iter().find(|c| c.0 == v).map_or(format!("After {v} days"), |c| c.1.to_string()));
    }
    Some(match key {
        "win_brightness" => crate::brightness::known()?.to_string(),
        "win_sound_flash" => b(sound_sentry().dwFlags.0 & 1 != 0),
        "win_mouse_keys" => b(mouse_keys().dwFlags & MKF_MOUSEKEYSON != 0),
        "win_pen_effects" => {
            b(spi_u32(SPI_GETPENVISUALIZATION) & (PENVISUALIZATION_TAP | PENVISUALIZATION_DOUBLETAP) != 0)
        }
        "win_pen_cursor" => b(spi_u32(SPI_GETPENVISUALIZATION) & PENVISUALIZATION_CURSOR != 0),
        "win_hand" => HANDS[(spi_u32(SPI_GETMENUDROPALIGNMENT) != 0) as usize].to_string(),
        "win_touch_points" => b(spi_u32(SPI_GETCONTACTVISUALIZATION) & 1 != 0),
        "win_terminal" => TERMINALS[terminal()].0.to_string(),
        "win_ps_scripts" => b(reg_text(HKEY_CURRENT_USER, PS, "ExecutionPolicy")
            .is_some_and(|p| matches!(p.to_ascii_lowercase().as_str(), "remotesigned" | "unrestricted" | "bypass"))),
        "win_sudo" => {
            let v = reg_dword(HKEY_LOCAL_MACHINE, SUDO, "Enabled").unwrap_or(0);
            SUDO_MODES.iter().find(|m| m.0 == v).map_or("Off", |m| m.1).to_string()
        }
        "win_app_source" => {
            let v = reg_text(HKEY_LOCAL_MACHINE, AIC, "AicEnabled").unwrap_or_else(|| "Anywhere".into());
            SOURCES.iter().find(|s| s.0.eq_ignore_ascii_case(&v)).map_or("Anywhere", |s| s.1).to_string()
        }
        "win_magnifier_step" => format!("{}%", reg_dword(HKEY_CURRENT_USER, MAGNIFIER, "ZoomIncrement").unwrap_or(100)),
        "win_dst" => b(dst().is_some_and(|d| d.1)),
        "win_region" => geo_name(region()),
        "win_format" => {
            use windows::Win32::Globalization::LOCALE_SLOCALIZEDDISPLAYNAME;
            locale_name(&current_format(), LOCALE_SLOCALIZEDDISPLAYNAME)
        }
        "win_net_profile" => profile_label(&sharing().map(|s| s.category).unwrap_or_default()).to_string(),
        "win_net_discovery" => b(sharing().is_some_and(|s| s.discovery)),
        "win_net_files" => b(sharing().is_some_and(|s| s.files)),
        "win_app_notifs" => {
            let apps = notifying_ids();
            let off = apps.iter().filter(|a| !a.1).count();
            if off == 0 {
                "All on".into()
            } else {
                format!("{off} of {} off", apps.len())
            }
        }
        _ => return None,
    })
}

pub fn desc(key: &str) -> Option<String> {
    Some(match key {
        "win_net_profile" if sharing().is_none() => "Reading\u{2026}".into(),
        _ => return None,
    })
}

pub fn shown(key: &str) -> Option<bool> {
    Some(match key {
        "win_brightness" => crate::brightness::known().is_some(),
        "win_usb_weak" => super::system::battery().is_some(),
        "win_touch_points" => touch_screen(),
        "win_sudo" => has_sudo(),
        "win_dst" => dst().is_some(),
        "win_net_discovery" | "win_net_files" => sharing().is_some_and(|s| !s.category.is_empty()),
        "win_net_profile" => sharing().is_none_or(|s| !s.category.is_empty()),
        _ => return None,
    })
}

pub fn set(key: &str, v: &str) -> Option<()> {
    let on = v == "true";
    if let Some(s) = switch(key) {
        set_reg_dword(HKEY_CURRENT_USER, s.path, s.value, if on { s.on } else { s.off });
        if !s.area.is_empty() {
            super::broadcast(s.area);
        }
        if matches!(key, "win_empty_drives" | "win_super_hidden") {
            crate::msg::post(crate::msg::DESK_ICONS, 0, 0);
        }
        config::log(&format!("windows: {key} {on}"));
        return Some(());
    }
    if let Some(cap) = capability(key) {
        set_reg_text(HKEY_CURRENT_USER, &format!("{CONSENT}\\{cap}"), "Value", if on { "Allow" } else { "Deny" });
        return Some(());
    }
    if let Some((path, value)) = machine(key) {
        admin("switch", format!("reg add \"HKLM\\{path}\" /v {value} /t REG_DWORD /d {} /f", on as u32), nothing);
        return Some(());
    }
    let set_spi = |action: SYSTEM_PARAMETERS_INFO_ACTION, v: u32| unsafe {
        let _ = SystemParametersInfoW(action, 0, Some(v as usize as *mut c_void), SAVE);
    };
    match key {
        "win_sound_flash" => unsafe {
            use windows::Win32::UI::Accessibility::{SOUNDSENTRY_FLAGS, SSF_SOUNDSENTRYON, SSWF_DISPLAY};
            let mut s = sound_sentry();
            s.dwFlags = if on {
                SOUNDSENTRY_FLAGS(s.dwFlags.0 | SSF_SOUNDSENTRYON.0)
            } else {
                SOUNDSENTRY_FLAGS(s.dwFlags.0 & !SSF_SOUNDSENTRYON.0)
            };
            if on {
                s.iWindowsEffect = SSWF_DISPLAY;
            }
            let _ = SystemParametersInfoW(SPI_SETSOUNDSENTRY, s.cbSize, Some(&mut s as *mut _ as *mut c_void), SAVE);
        },
        "win_mouse_keys" => unsafe {
            let mut m = mouse_keys();
            m.dwFlags = if on { m.dwFlags | MKF_MOUSEKEYSON | MKF_AVAILABLE } else { m.dwFlags & !MKF_MOUSEKEYSON };
            let _ = SystemParametersInfoW(SPI_SETMOUSEKEYS, m.cbSize, Some(&mut m as *mut _ as *mut c_void), SAVE);
        },
        "win_pen_effects" | "win_pen_cursor" => {
            let bits = if key == "win_pen_cursor" {
                PENVISUALIZATION_CURSOR
            } else {
                PENVISUALIZATION_TAP | PENVISUALIZATION_DOUBLETAP
            };
            let now = spi_u32(SPI_GETPENVISUALIZATION);
            set_spi(SPI_SETPENVISUALIZATION, if on { now | bits } else { now & !bits });
        }
        "win_touch_points" => set_spi(SPI_SETCONTACTVISUALIZATION, on as u32),
        "win_ps_scripts" => {
            if on {
                set_reg_text(HKEY_CURRENT_USER, PS, "ExecutionPolicy", "RemoteSigned");
            } else {
                del_reg_value(HKEY_CURRENT_USER, PS, "ExecutionPolicy");
            }
        }
        "win_dst" => {
            if let Some((zone, _)) = dst() {
                // The same zone, its "_dstoff" form turning daylight saving off (any user may).
                let id = if on { zone } else { format!("{zone}_dstoff") };
                std::thread::spawn(move || {
                    let ok = run_hidden("tzutil.exe", &["/s", &id], true);
                    config::log(&format!("time: zone {id} (took: {ok})"));
                    super::changed();
                });
            }
        }
        "win_net_discovery" | "win_net_files" => {
            let group = if key == "win_net_discovery" { DISCOVERY } else { FILES };
            let profile = match sharing().map(|s| s.category).as_deref() {
                Some("DomainAuthenticated") => "Domain",
                Some("Public") => "Public",
                _ => "Private",
            };
            admin(
                "sharing",
                format!(
                    "powershell -NoProfile -Command \"Set-NetFirewallRule -Group '{group}' -Profile {profile} -Enabled {}\"",
                    if on { "True" } else { "False" }
                ),
                forget_sharing,
            );
        }
        _ => return None,
    }
    Some(())
}

pub fn action(key: &str, owner: HWND) -> Option<()> {
    if let Some((_, days, on, choices)) = SENSE_PICKS.iter().find(|p| p.0 == key) {
        let names: Vec<String> = choices.iter().map(|c| c.1.to_string()).collect();
        let now = sense_value(days, on);
        if let Some(i) = pick(owner, &names, choices.iter().position(|c| c.0 == now)) {
            let v = choices[i].0;
            if !on.is_empty() {
                set_reg_dword(HKEY_CURRENT_USER, SENSE, on, (v > 0) as u32);
            }
            if on.is_empty() || v > 0 {
                set_reg_dword(HKEY_CURRENT_USER, SENSE, days, v);
            }
        }
        return Some(());
    }
    let open = |t: &str| crate::shell::open(t);
    match key {
        "win_hand" => {
            let names: Vec<String> = HANDS.iter().map(|h| h.to_string()).collect();
            let now = (spi_u32(SPI_GETMENUDROPALIGNMENT) != 0) as usize;
            if let Some(i) = pick(owner, &names, Some(now)) {
                unsafe {
                    let _ = SystemParametersInfoW(SPI_SETMENUDROPALIGNMENT, i as u32, None, SAVE);
                }
            }
        }
        "win_terminal" => {
            let names: Vec<String> = TERMINALS.iter().map(|t| t.0.to_string()).collect();
            if let Some(i) = pick(owner, &names, Some(terminal())) {
                set_reg_text(HKEY_CURRENT_USER, STARTUP, "DelegationConsole", TERMINALS[i].1);
                set_reg_text(HKEY_CURRENT_USER, STARTUP, "DelegationTerminal", TERMINALS[i].2);
            }
        }
        "win_sudo" => {
            let names: Vec<String> = SUDO_MODES.iter().map(|m| m.1.to_string()).collect();
            let now = reg_dword(HKEY_LOCAL_MACHINE, SUDO, "Enabled").unwrap_or(0);
            if let Some(i) = pick(owner, &names, SUDO_MODES.iter().position(|m| m.0 == now)) {
                admin(
                    "sudo",
                    format!("reg add \"HKLM\\{SUDO}\" /v Enabled /t REG_DWORD /d {} /f", SUDO_MODES[i].0),
                    nothing,
                );
            }
        }
        "win_app_source" => {
            let names: Vec<String> = SOURCES.iter().map(|s| s.1.to_string()).collect();
            let now = reg_text(HKEY_LOCAL_MACHINE, AIC, "AicEnabled").unwrap_or_else(|| "Anywhere".into());
            if let Some(i) = pick(owner, &names, SOURCES.iter().position(|s| s.0.eq_ignore_ascii_case(&now))) {
                admin(
                    "app source",
                    format!("reg add \"HKLM\\{AIC}\" /v AicEnabled /t REG_SZ /d {} /f", SOURCES[i].0),
                    nothing,
                );
            }
        }
        "win_magnifier_step" => {
            let names: Vec<String> = ZOOM_STEPS.iter().map(|z| format!("{z}%")).collect();
            let now = reg_dword(HKEY_CURRENT_USER, MAGNIFIER, "ZoomIncrement").unwrap_or(100);
            if let Some(i) = pick(owner, &names, ZOOM_STEPS.iter().position(|z| *z == now)) {
                set_reg_dword(HKEY_CURRENT_USER, MAGNIFIER, "ZoomIncrement", ZOOM_STEPS[i]);
            }
        }
        "win_region" => {
            let list = regions();
            let names: Vec<String> = list.iter().map(|(_, n)| n.clone()).collect();
            let now = region();
            if let Some(i) = pick(owner, &names, list.iter().position(|(id, _)| *id == now)) {
                let r = unsafe { windows::Win32::Globalization::SetUserGeoID(list[i].0) };
                config::log(&format!("region: {} ({r:?})", list[i].1));
                super::broadcast("intl");
            }
        }
        "win_format" => {
            let list = formats();
            let names: Vec<String> = list.iter().map(|(_, n)| n.clone()).collect();
            let now = current_format();
            if let Some(i) = pick(owner, &names, list.iter().position(|(id, _)| id.eq_ignore_ascii_case(&now))) {
                let name = list[i].0.clone();
                // Windows' own way to change it for you (no permission needed).
                std::thread::spawn(move || {
                    let ok = run_hidden(
                        "powershell.exe",
                        &["-NoProfile", "-NonInteractive", "-Command", &format!("Set-Culture '{name}'")],
                        true,
                    );
                    config::log(&format!("format: {name} (took: {ok})"));
                    super::broadcast("intl");
                    super::changed();
                });
            }
        }
        "win_net_profile" => {
            let names = vec!["Private network".to_string(), "Public network".to_string()];
            let now = sharing().map(|s| s.category).unwrap_or_default();
            let cur = match now.as_str() {
                "Private" => Some(0),
                "Public" => Some(1),
                _ => None,
            };
            if let Some(i) = pick(owner, &names, cur) {
                let cat = if i == 0 { "Private" } else { "Public" };
                admin(
                    "network profile",
                    format!("powershell -NoProfile -Command \"Get-NetConnectionProfile | Set-NetConnectionProfile -NetworkCategory {cat}\""),
                    forget_sharing,
                );
            }
        }
        "win_app_notifs" => {
            let apps = notifying_apps();
            if apps.is_empty() {
                super::tell("No app has asked to send notifications yet.".into());
                return Some(());
            }
            let entries = apps
                .iter()
                .enumerate()
                .map(|(i, (_, name, on))| crate::menu::check(i + 1, name.as_str(), *on))
                .collect();
            if let Some(i) = crate::menu::show(owner, entries, crate::menu::Place::Cursor).checked_sub(1) {
                let (id, _, on) = &apps[i];
                let path = format!("{NOTIFS}\\{id}");
                if *on {
                    set_reg_dword(HKEY_CURRENT_USER, &path, "Enabled", 0);
                } else {
                    del_reg_value(HKEY_CURRENT_USER, &path, "Enabled");
                }
                config::log(&format!("notifications: {id} {}", if *on { "off" } else { "on" }));
            }
        }
        "win_disks" => open("diskmgmt.msc"),
        "win_storage_spaces" => {
            crate::shell::launch("control.exe", "/name Microsoft.StorageSpaces", false);
        }
        "win_bitlocker" => {
            crate::shell::launch("control.exe", "/name Microsoft.BitLockerDriveEncryption", false);
        }
        "win_activation" => open("slui.exe"),
        "win_voice_access" => open("voiceaccess.exe"),
        "win_fonts" => {
            let dir = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into()) + "\\Fonts";
            open(&dir);
        }
        _ => return None,
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_switch_is_named_once() {
        let mut keys: Vec<&str> = SWITCHES.iter().map(|s| s.key).collect();
        keys.sort();
        let n = keys.len();
        keys.dedup();
        assert_eq!(keys.len(), n);
    }
}
