//! The Wi-Fi network you're on and its password, for the Wi-Fi tool (and
//! its QR code, which a phone scans to join). Read on a thread of its own:
//! asking Windows can take a moment.

use windows::core::{HSTRING, PWSTR};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::NetworkManagement::WiFi::*;

pub struct Network {
    pub ssid: String,
    /// None when Windows wouldn't say (or it's an open network).
    pub password: Option<String>,
    pub open: bool,
}

fn wide(s: &[u16]) -> String {
    let len = s.iter().position(|&c| c == 0).unwrap_or(s.len());
    String::from_utf16_lossy(&s[..len])
}

fn between<'a>(xml: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let start = xml.find(open)? + open.len();
    let end = xml[start..].find(close)? + start;
    Some(&xml[start..end])
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

/// The network you're connected to, if any.
pub fn current() -> Option<Network> {
    unsafe {
        let mut version = 0u32;
        let mut h = HANDLE::default();
        if WlanOpenHandle(2, None, &mut version, &mut h) != 0 {
            return None;
        }
        let found = (|| {
            let mut list: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
            if WlanEnumInterfaces(h, None, &mut list) != 0 || list.is_null() {
                return None;
            }
            let n = (*list).dwNumberOfItems as usize;
            let items = std::slice::from_raw_parts((*list).InterfaceInfo.as_ptr(), n);
            let iface = items.iter().find(|i| i.isState == wlan_interface_state_connected).map(|i| i.InterfaceGuid);
            WlanFreeMemory(list as *const _);
            let guid = iface?;
            let mut size = 0u32;
            let mut data: *mut core::ffi::c_void = std::ptr::null_mut();
            if WlanQueryInterface(h, &guid, wlan_intf_opcode_current_connection, None, &mut size, &mut data, None) != 0
                || data.is_null()
            {
                return None;
            }
            let attrs = &*(data as *const WLAN_CONNECTION_ATTRIBUTES);
            let profile = wide(&attrs.strProfileName);
            let s = &attrs.wlanAssociationAttributes.dot11Ssid;
            let ssid = String::from_utf8_lossy(&s.ucSSID[..(s.uSSIDLength as usize).min(32)]).to_string();
            let open = !attrs.wlanSecurityAttributes.bSecurityEnabled.as_bool();
            WlanFreeMemory(data as *const _);
            let mut password = None;
            if !open {
                let mut xml = PWSTR::null();
                let mut flags = WLAN_PROFILE_GET_PLAINTEXT_KEY;
                if WlanGetProfile(h, &guid, &HSTRING::from(profile.as_str()), None, &mut xml, Some(&mut flags), None)
                    == 0
                    && !xml.is_null()
                {
                    let text = xml.to_string().unwrap_or_default();
                    WlanFreeMemory(xml.0 as *const _);
                    let protected = between(&text, "<protected>", "</protected>").is_some_and(|p| p.trim() == "true");
                    if !protected {
                        password = between(&text, "<keyMaterial>", "</keyMaterial>").map(unescape);
                    }
                }
                if password.is_none() {
                    password = from_netsh(&profile);
                }
            }
            Some(Network { ssid: if ssid.is_empty() { profile } else { ssid }, password, open })
        })();
        WlanCloseHandle(h, None);
        found
    }
}

/// Windows hands the key over in plain text to admins only; `netsh` shows
/// it to the signed-in user too.
fn from_netsh(profile: &str) -> Option<String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = std::process::Command::new("netsh")
        .args(["wlan", "show", "profile", &format!("name={profile}"), "key=clear"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines()
        .find(|l| l.trim_start().starts_with("Key Content"))
        .and_then(|l| l.split_once(':'))
        .map(|(_, v)| v.trim().to_string())
        .filter(|v| !v.is_empty())
}
