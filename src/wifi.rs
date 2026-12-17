//! Wi-Fi networks for the notch's Controls: the ones in range, and joining
//! one, through the WLAN API (what Windows' own network list uses).
//!
//! A thread of its own does the work, only when asked (the Controls tab's
//! Wi-Fi list opening, or a network picked): it lists what Windows already
//! knows at once, asks the adapter to scan, and lists again once the scan
//! has had time to finish. Joining uses the saved profile when Windows has
//! one, joins open networks as they are, and for a new secured one writes a
//! profile with the password typed in Cascade (and takes it away again if
//! the password was wrong). Hidden networks, disconnecting, forgetting and a
//! network's details are done here too. Only networks that sign in with an
//! account (802.1X, "Enterprise") still go to Windows' own list.

use std::ffi::c_void;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::Duration;

use windows::core::{GUID, PCWSTR};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::NetworkManagement::WiFi::*;

use crate::msg;

/// A network in range.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Net {
    pub ssid: String,
    /// 0 to 100.
    pub signal: u32,
    pub secure: bool,
    pub connected: bool,
    /// The saved profile to join it with, if Windows has one.
    pub profile: Option<String>,
    /// Its security (DOT11_AUTH_ALGORITHM).
    pub auth: i32,
}

impl Net {
    /// It signs in with an account (802.1X), which only Windows' own list asks for.
    pub fn enterprise(&self) -> bool {
        matches!(self.auth, 3 | 6 | 8 | 11)
    }

    /// It needs a password Windows doesn't have.
    pub fn needs_password(&self) -> bool {
        self.secure && self.profile.is_none() && !self.enterprise() && self.auth != 10
    }
}

/// What a kind of security is called.
pub fn security(auth: i32) -> &'static str {
    match auth {
        1 => "Open",
        2 => "WEP",
        3 => "WPA-Enterprise",
        4 => "WPA-Personal",
        6 => "WPA2-Enterprise",
        7 => "WPA2-Personal",
        8 | 11 => "WPA3-Enterprise",
        9 => "WPA3-Personal",
        10 => "Enhanced Open",
        _ => "Secured",
    }
}

/// A network's details (`Cmd::Details`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Details {
    pub ssid: String,
    /// "5 GHz", "2.4 GHz"... and the channel, from the strongest access point heard.
    pub band: String,
    pub channel: u32,
    /// The connection's own line (speed, standard, address), when it's the one you're on.
    pub link: Option<String>,
}

/// What the UI is told (boxed, through `msg::WIFI`).
#[derive(Clone, Debug, Default)]
pub struct Report {
    pub nets: Vec<Net>,
    /// Still scanning for more.
    pub scanning: bool,
    /// No Wi-Fi adapter (or the WLAN service is off).
    pub missing: bool,
    /// What happened to the last network picked, to show for a moment.
    pub note: Option<String>,
    /// The network being joined.
    pub joining: Option<String>,
    /// The network whose password was just turned down (ask again).
    pub refused: Option<String>,
    /// The network just joined (a page waiting on it can close).
    pub joined: Option<String>,
    pub details: Option<Details>,
}

pub enum Cmd {
    /// List the networks (and scan for more).
    Scan,
    /// Join this one (saved, or open).
    Connect(Net),
    /// Join this one with the password typed.
    Join(Net, String),
    /// Join a hidden network: its name and password (empty if it's open).
    Hidden(String, String),
    /// Leave the network you're on.
    Disconnect,
    /// Forget a saved network (its profile's name).
    Forget(String),
    /// Read a network's details.
    Details(String),
}

pub fn spawn() -> Sender<Cmd> {
    let (tx, rx) = channel();
    crate::named("wifi", move || {
        // ShellExecute (Windows' network list, for an account sign-in) wants COM.
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            );
        }
        run(rx)
    });
    tx
}

const AVAILABLE_CONNECTED: u32 = 0x1;
const AVAILABLE_HAS_PROFILE: u32 = 0x2;
/// How long a scan takes to fill in (Windows allows it four seconds).
const SCAN_WAIT: Duration = Duration::from_millis(2500);

struct Client(HANDLE);

impl Drop for Client {
    fn drop(&mut self) {
        unsafe {
            WlanCloseHandle(self.0, None);
        }
    }
}

fn open() -> Option<Client> {
    let mut version = 0u32;
    let mut h = HANDLE::default();
    let r = unsafe { WlanOpenHandle(2, None, &mut version, &mut h) };
    (r == 0).then_some(Client(h))
}

/// Every Wi-Fi adapter's id.
fn interfaces(c: &Client) -> Vec<GUID> {
    let mut list: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
    unsafe {
        if WlanEnumInterfaces(c.0, None, &mut list) != 0 || list.is_null() {
            return Vec::new();
        }
        let n = (*list).dwNumberOfItems as usize;
        let first = std::ptr::addr_of!((*list).InterfaceInfo) as *const WLAN_INTERFACE_INFO;
        let out = (0..n).map(|i| (*first.add(i)).InterfaceGuid).collect();
        WlanFreeMemory(list as *const c_void);
        out
    }
}

fn wide(s: &[u16]) -> String {
    String::from_utf16_lossy(&s[..s.iter().position(|&c| c == 0).unwrap_or(s.len())])
}

/// What adapter `guid` can see, one entry per network name, best first.
fn networks(c: &Client, guid: &GUID) -> Vec<Net> {
    let mut list: *mut WLAN_AVAILABLE_NETWORK_LIST = std::ptr::null_mut();
    let mut out: Vec<Net> = Vec::new();
    unsafe {
        if WlanGetAvailableNetworkList(c.0, guid, 0, None, &mut list) != 0 || list.is_null() {
            return out;
        }
        let n = (*list).dwNumberOfItems as usize;
        let first = std::ptr::addr_of!((*list).Network) as *const WLAN_AVAILABLE_NETWORK;
        for i in 0..n {
            let it = &*first.add(i);
            let len = (it.dot11Ssid.uSSIDLength as usize).min(32);
            let ssid = String::from_utf8_lossy(&it.dot11Ssid.ucSSID[..len]).to_string();
            if ssid.is_empty() {
                continue; // a hidden network
            }
            let profile = (it.dwFlags & AVAILABLE_HAS_PROFILE != 0).then(|| wide(&it.strProfileName));
            let net = Net {
                ssid,
                signal: it.wlanSignalQuality.min(100),
                secure: it.bSecurityEnabled.as_bool(),
                connected: it.dwFlags & AVAILABLE_CONNECTED != 0,
                profile: profile.filter(|p| !p.is_empty()),
                auth: it.dot11DefaultAuthAlgorithm.0,
            };
            // Windows lists a network once per profile, and once more without
            // one: keep one, with what's known about it merged.
            match out.iter_mut().find(|o| o.ssid == net.ssid) {
                Some(o) => {
                    o.connected |= net.connected;
                    o.signal = o.signal.max(net.signal);
                    if o.profile.is_none() {
                        o.profile = net.profile;
                    }
                }
                None => out.push(net),
            }
        }
        WlanFreeMemory(list as *const c_void);
    }
    out.sort_by(|a, b| b.connected.cmp(&a.connected).then(b.signal.cmp(&a.signal)));
    out
}

fn all_networks(c: &Client, ifaces: &[GUID]) -> Vec<Net> {
    let mut all: Vec<Net> = Vec::new();
    for g in ifaces {
        for n in networks(c, g) {
            if !all.iter().any(|a| a.ssid == n.ssid) {
                all.push(n);
            }
        }
    }
    all.sort_by(|a, b| b.connected.cmp(&a.connected).then(b.signal.cmp(&a.signal)));
    all
}

fn post(report: Report) {
    let ptr = Box::into_raw(Box::new(report));
    if !msg::post(msg::WIFI, 0, ptr as isize) {
        drop(unsafe { Box::from_raw(ptr) });
    }
}

fn ssid_of(name: &str) -> DOT11_SSID {
    let n = name.len().min(32);
    let mut ssid = DOT11_SSID { uSSIDLength: n as u32, ucSSID: [0; 32] };
    ssid.ucSSID[..n].copy_from_slice(&name.as_bytes()[..n]);
    ssid
}

/// Asks adapter `guid` to join `net` (its saved profile, or as an open
/// network). Err: why not.
fn connect(c: &Client, guid: &GUID, net: &Net) -> Result<(), String> {
    let profile: Vec<u16> = net.profile.as_deref().unwrap_or("").encode_utf16().chain([0]).collect();
    let mut ssid = ssid_of(&net.ssid);
    let params = if net.profile.is_some() {
        WLAN_CONNECTION_PARAMETERS {
            wlanConnectionMode: wlan_connection_mode_profile,
            strProfile: PCWSTR(profile.as_ptr()),
            pDot11Ssid: std::ptr::null_mut(),
            pDesiredBssidList: std::ptr::null_mut(),
            dot11BssType: dot11_BSS_type_any,
            dwFlags: 0,
        }
    } else {
        // A network Windows hasn't joined before that needs no password:
        // open, or Enhanced Open (encrypted, still no password).
        WLAN_CONNECTION_PARAMETERS {
            wlanConnectionMode: if net.secure {
                wlan_connection_mode_discovery_secure
            } else {
                wlan_connection_mode_discovery_unsecure
            },
            strProfile: PCWSTR::null(),
            pDot11Ssid: &mut ssid,
            pDesiredBssidList: std::ptr::null_mut(),
            dot11BssType: dot11_BSS_type_infrastructure,
            dwFlags: 0,
        }
    };
    let r = unsafe { WlanConnect(c.0, guid, &params, None) };
    if r == 0 {
        Ok(())
    } else {
        Err(format!("Couldn't join {} (error {r}).", net.ssid))
    }
}

/// The profiles Windows keeps for adapter `guid`.
fn profiles(c: &Client, guid: &GUID) -> Vec<String> {
    let mut out = Vec::new();
    unsafe {
        let mut list: *mut WLAN_PROFILE_INFO_LIST = std::ptr::null_mut();
        if WlanGetProfileList(c.0, guid, None, &mut list) == 0 && !list.is_null() {
            let n = (*list).dwNumberOfItems as usize;
            let first = std::ptr::addr_of!((*list).ProfileInfo) as *const WLAN_PROFILE_INFO;
            out = (0..n).map(|i| wide(&(*first.add(i)).strProfileName)).collect();
            WlanFreeMemory(list as *const c_void);
        }
    }
    out
}

/// Saves a profile for `ssid` with `password` and joins it. True once it's
/// connected; if it doesn't connect, a profile made here is taken away again
/// (as Windows does, so a wrong password isn't kept).
fn join(c: &Client, guid: &GUID, ssid: &str, auth: i32, password: &str, hidden: bool) -> Result<(), String> {
    let had = profiles(c, guid).iter().any(|p| p == ssid);
    let xml = windows::core::HSTRING::from(crate::winset::net::profile_xml(
        ssid,
        DOT11_AUTH_ALGORITHM(auth),
        password,
        hidden,
    ));
    let mut reason = 0u32;
    let set = unsafe { WlanSetProfile(c.0, guid, 0, &xml, PCWSTR::null(), true, None, &mut reason) };
    crate::config::log(&format!("wifi: profile for {ssid}: {set} (reason {reason})"));
    if set != 0 {
        return Err(format!("Windows wouldn't save {ssid} (error {set})."));
    }
    let net = Net { ssid: ssid.into(), profile: Some(ssid.into()), ..Net::default() };
    connect(c, guid, &net)?;
    if wait_connected(c, guid, ssid) {
        return Ok(());
    }
    if !had {
        let name = windows::core::HSTRING::from(ssid);
        unsafe {
            WlanDeleteProfile(c.0, guid, &name, None);
        }
    }
    Err(if password.is_empty() {
        format!("Couldn't join {ssid}. Is it in range?")
    } else {
        format!("Couldn't join {ssid}. Check the password and try again.")
    })
}

/// The network adapter `guid` is on now.
fn current(c: &Client, guid: &GUID) -> Option<String> {
    unsafe {
        let mut size = 0u32;
        let mut data: *mut c_void = std::ptr::null_mut();
        let r = WlanQueryInterface(c.0, guid, wlan_intf_opcode_current_connection, None, &mut size, &mut data, None);
        if r != 0 || data.is_null() {
            return None;
        }
        let a = &*(data as *const WLAN_CONNECTION_ATTRIBUTES);
        let connected = a.isState == wlan_interface_state_connected;
        let s = &a.wlanAssociationAttributes.dot11Ssid;
        let ssid = String::from_utf8_lossy(&s.ucSSID[..(s.uSSIDLength as usize).min(32)]).into_owned();
        WlanFreeMemory(data);
        connected.then_some(ssid)
    }
}

/// Waits (up to 15 seconds) for adapter `guid` to be on `ssid`.
fn wait_connected(c: &Client, guid: &GUID, ssid: &str) -> bool {
    for _ in 0..30 {
        std::thread::sleep(Duration::from_millis(500));
        if current(c, guid).as_deref() == Some(ssid) {
            return true;
        }
    }
    false
}

/// What the strongest access point of `ssid` that's heard says: (band, channel).
fn band(c: &Client, guid: &GUID, ssid: &str) -> Option<(String, u32)> {
    let s = ssid_of(ssid);
    let mut list: *mut WLAN_BSS_LIST = std::ptr::null_mut();
    unsafe {
        for secure in [true, false] {
            let r = WlanGetNetworkBssList(c.0, guid, Some(&s), dot11_BSS_type_any, secure, None, &mut list);
            if r == 0 && !list.is_null() && (*list).dwNumberOfItems > 0 {
                break;
            }
            if !list.is_null() {
                WlanFreeMemory(list as *const c_void);
                list = std::ptr::null_mut();
            }
        }
        if list.is_null() {
            return None;
        }
        let n = (*list).dwNumberOfItems as usize;
        let first = std::ptr::addr_of!((*list).wlanBssEntries) as *const WLAN_BSS_ENTRY;
        let best = (0..n).map(|i| &*first.add(i)).max_by_key(|e| e.lRssi).map(|e| e.ulChCenterFrequency);
        WlanFreeMemory(list as *const c_void);
        best.map(|khz| channel_of(khz / 1000))
    }
}

/// A frequency (MHz) as its band and channel.
fn channel_of(mhz: u32) -> (String, u32) {
    match mhz {
        2484 => ("2.4 GHz".into(), 14),
        2400..=2483 => ("2.4 GHz".into(), (mhz.saturating_sub(2407)) / 5),
        5950..=7125 => ("6 GHz".into(), (mhz - 5950) / 5),
        4900..=5949 => ("5 GHz".into(), (mhz.saturating_sub(5000)) / 5),
        _ => (format!("{mhz} MHz"), 0),
    }
}

fn run(rx: Receiver<Cmd>) {
    // A request that came in during a scan, done next rather than lost.
    let mut pending: Option<Cmd> = None;
    let mut last = Report::default();
    loop {
        let cmd = match pending.take() {
            Some(c) => c,
            None => match rx.recv() {
                Ok(c) => c,
                Err(_) => return,
            },
        };
        let Some(c) = open() else {
            post(Report { missing: true, ..Default::default() });
            continue;
        };
        let ifaces = interfaces(&c);
        if ifaces.is_empty() {
            post(Report { missing: true, ..Default::default() });
            continue;
        }
        let g = &ifaces[0];
        let mut report =
            Report { nets: all_networks(&c, &ifaces), details: last.details.clone(), ..Default::default() };
        let mut scan = true;
        match cmd {
            Cmd::Scan => {}
            Cmd::Connect(net) if net.enterprise() => {
                // A sign-in with an account: Windows' own list asks for it.
                crate::shell::open("ms-availablenetworks:");
                report.note = Some(format!("{} signs in with an account: finish in Windows' list.", net.ssid));
            }
            Cmd::Connect(net) => {
                post(Report { joining: Some(net.ssid.clone()), ..report.clone() });
                report.note = Some(match connect(&c, g, &net) {
                    Ok(()) if wait_connected(&c, g, &net.ssid) => {
                        report.joined = Some(net.ssid.clone());
                        format!("Connected to {}.", net.ssid)
                    }
                    Ok(()) => format!("Couldn't join {}. Is it in range?", net.ssid),
                    Err(why) => why,
                });
            }
            Cmd::Join(net, password) => {
                post(Report { joining: Some(net.ssid.clone()), ..report.clone() });
                match join(&c, g, &net.ssid, net.auth, &password, false) {
                    Ok(()) => {
                        report.note = Some(format!("Connected to {}.", net.ssid));
                        report.joined = Some(net.ssid.clone());
                    }
                    Err(why) => {
                        report.note = Some(why);
                        report.refused = Some(net.ssid.clone());
                    }
                }
            }
            Cmd::Hidden(ssid, password) => {
                post(Report { joining: Some(ssid.clone()), ..report.clone() });
                // WPA2 with a password (what nearly every router hides), open without.
                let auth = if password.is_empty() { 1 } else { 7 };
                report.note = Some(match join(&c, g, &ssid, auth, &password, true) {
                    Ok(()) => {
                        report.joined = Some(ssid.clone());
                        format!("Connected to {ssid}.")
                    }
                    Err(why) => why,
                });
            }
            Cmd::Disconnect => {
                let r = unsafe { WlanDisconnect(c.0, g, None) };
                report.note =
                    Some(if r == 0 { "Disconnected.".into() } else { format!("Couldn't disconnect (error {r}).") });
                std::thread::sleep(Duration::from_millis(800));
            }
            Cmd::Forget(profile) => {
                let name = windows::core::HSTRING::from(profile.as_str());
                let r = unsafe { WlanDeleteProfile(c.0, g, &name, None) };
                crate::config::log(&format!("wifi: forgot {profile} (result {r})"));
                report.note = Some(if r == 0 {
                    format!("Forgot {profile}.")
                } else {
                    format!("Couldn't forget {profile} (error {r}).")
                });
                report.details = None;
                crate::winset::changed();
            }
            Cmd::Details(ssid) => {
                let (band, channel) = band(&c, g, &ssid).unwrap_or_default();
                let link =
                    (current(&c, g).as_deref() == Some(ssid.as_str())).then(crate::winset::netcfg::wifi_line).flatten();
                report.details = Some(Details { ssid, band, channel, link });
                scan = false;
            }
        }
        // What's known now, then again after a fresh scan.
        report.nets = all_networks(&c, &ifaces);
        report.scanning = scan;
        post(report.clone());
        last = report.clone();
        if !scan {
            continue;
        }
        for g in &ifaces {
            unsafe {
                WlanScan(c.0, g, None, None, None);
            }
        }
        std::thread::sleep(SCAN_WAIT);
        while let Ok(next) = rx.try_recv() {
            // A pick outranks a plain refresh.
            if pending.is_none() || !matches!(next, Cmd::Scan) {
                pending = Some(next);
            }
        }
        report.nets = all_networks(&c, &ifaces);
        report.scanning = false;
        post(report.clone());
        last = report;
    }
}

/// Signal strength as bars: 1 to 4.
pub fn bars(signal: u32) -> u32 {
    match signal {
        0..=24 => 1,
        25..=49 => 2,
        50..=74 => 3,
        _ => 4,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels() {
        assert_eq!(channel_of(2412), ("2.4 GHz".into(), 1));
        assert_eq!(channel_of(5180), ("5 GHz".into(), 36));
        assert_eq!(channel_of(5955), ("6 GHz".into(), 1));
    }

    #[test]
    fn what_needs_a_password() {
        let net = |secure, profile: Option<&str>, auth| Net {
            ssid: "x".into(),
            secure,
            profile: profile.map(String::from),
            auth,
            ..Net::default()
        };
        assert!(net(true, None, 7).needs_password());
        assert!(!net(true, Some("x"), 7).needs_password());
        assert!(!net(false, None, 1).needs_password());
        assert!(!net(true, None, 6).needs_password() && net(true, None, 6).enterprise());
    }

    #[test]
    fn signal_bars() {
        assert_eq!(bars(0), 1);
        assert_eq!(bars(30), 2);
        assert_eq!(bars(74), 3);
        assert_eq!(bars(100), 4);
    }
}
