//! The Controls panel's second row of quick toggles, for what Windows'
//! quick settings have that the first row doesn't: VPN, Project (the Win+P
//! screens menu, which is Explorer's) and Accessibility. Each opens a small
//! menu at the pointer; none needs Explorer or opens `ms-settings:` (shell
//! mode sends those back to Cascade's own pages).

use windows::Win32::Foundation::HWND;

use crate::menu::{check, item, show, Place};

/// (label, key) of the second row.
pub const ROW: [(&str, &str); 3] = [("VPN", "vpn"), ("Project", "project"), ("Access", "access")];

/// Opens the menu for `key`. Slow reads (the VPN list) happen on a thread of their own.
pub fn pick(key: &str, owner: HWND) {
    match key {
        "vpn" => {
            let o = owner.0 as isize;
            std::thread::spawn(move || vpn(HWND(o as *mut _)));
        }
        "project" => project(owner),
        "access" => access(owner),
        _ => {}
    }
}

fn project(owner: HWND) {
    let modes = [
        ("PC screen only", "/internal"),
        ("Duplicate", "/clone"),
        ("Extend", "/extend"),
        ("Second screen only", "/external"),
    ];
    let entries = modes.iter().enumerate().map(|(i, (n, _))| item(i + 1, *n)).collect();
    let id = show(owner, entries, Place::Cursor);
    if let Some((_, arg)) = id.checked_sub(1).and_then(|i| modes.get(i)) {
        super::run_hidden("DisplaySwitch.exe", &[arg], false);
    }
}

fn access(owner: HWND) {
    let tools = [("Magnifier", "magnify.exe"), ("Narrator", "narrator.exe"), ("On-screen keyboard", "osk.exe")];
    let entries = tools.iter().enumerate().map(|(i, (n, _))| item(i + 1, *n)).collect();
    let id = show(owner, entries, Place::Cursor);
    if let Some((_, exe)) = id.checked_sub(1).and_then(|i| tools.get(i)) {
        crate::shell::open(exe);
    }
}

/// The VPN connections Windows knows (names).
fn vpn_profiles() -> Vec<String> {
    let text = super::run_output(
        "powershell.exe",
        &["-NoProfile", "-NonInteractive", "-Command", "Get-VpnConnection | ForEach-Object { $_.Name }"],
    )
    .unwrap_or_default();
    text.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect()
}

/// The ones connected now: `rasdial` alone lists them, one a line, under a heading.
fn vpn_connected() -> Vec<String> {
    let text = super::run_output("rasdial.exe", &[]).unwrap_or_default();
    text.lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty() && !l.starts_with("Connected to") && !l.starts_with("Command completed"))
        .filter(|l| !l.starts_with("No connections"))
        .map(String::from)
        .collect()
}

fn vpn(owner: HWND) {
    let profiles = vpn_profiles();
    let connected = vpn_connected();
    let mut entries: Vec<_> = profiles
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let on = connected.iter().any(|c| c == n);
            check(i + 1, if on { format!("{n}  \u{2014} disconnect") } else { n.clone() }, on)
        })
        .collect();
    let add = profiles.len() + 1;
    entries.push(item(add, "Add a VPN\u{2026}"));
    let id = show(owner, entries, Place::Cursor);
    if id == add {
        crate::shell::open("rasphone.exe");
    } else if let Some(name) = id.checked_sub(1).and_then(|i| profiles.get(i)) {
        if connected.contains(name) {
            super::run_hidden("rasdial.exe", &[name, "/disconnect"], true);
        } else {
            // A VPN that wants a password the saved one doesn't cover fails here; rasphone asks.
            if !super::run_hidden("rasdial.exe", &[name], true) {
                crate::shell::launch("rasphone.exe", &format!("-d \"{name}\""), false);
            }
        }
    }
    super::changed();
}
