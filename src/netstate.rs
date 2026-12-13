//! What the network looks like right now (wired, Wi-Fi with how many bars,
//! connected but with no internet, nothing at all), for the icons in the
//! taskbar and in the notch's Controls. The picture is chosen by `pick`, which
//! is plain logic with no Windows in it; a thread of its own asks Windows
//! (`NetworkInformation`, what the system tray uses) and is woken by its
//! change event.

use std::sync::mpsc::{channel, RecvTimeoutError};
use std::time::Duration;

use windows::Networking::Connectivity::{NetworkConnectivityLevel, NetworkInformation, NetworkStatusChangedEventHandler};

use crate::msg;

/// How this PC is connected.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Link {
    /// No connection at all.
    #[default]
    Offline,
    Ethernet { internet: bool },
    /// `bars` is 0 to 5, as Windows counts them.
    Wifi { bars: u8, internet: bool },
    /// Mobile data (or anything else that isn't wired or Wi-Fi).
    Other { internet: bool },
}

impl Link {
    /// Packed into a message parameter.
    pub fn pack(self) -> usize {
        match self {
            Link::Offline => 0,
            Link::Ethernet { internet } => 1 | (internet as usize) << 3,
            Link::Wifi { bars, internet } => 2 | (internet as usize) << 3 | (bars.min(5) as usize) << 4,
            Link::Other { internet } => 3 | (internet as usize) << 3,
        }
    }

    pub fn unpack(w: usize) -> Self {
        let internet = w >> 3 & 1 == 1;
        match w & 7 {
            1 => Link::Ethernet { internet },
            2 => Link::Wifi { bars: (w >> 4 & 7) as u8, internet },
            3 => Link::Other { internet },
            _ => Link::Offline,
        }
    }
}

/// The picture to draw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    /// Airplane mode.
    Airplane,
    /// The Wi-Fi radio is off.
    WifiOff,
    /// Wi-Fi is on and looking for a network.
    Searching,
    /// Wi-Fi is on and joined to nothing.
    NotConnected,
    /// Joined, `lit` of the three arcs shown.
    Wifi { lit: u8 },
    /// Joined, but Windows can't reach the internet through it.
    WifiNoInternet { lit: u8 },
    Ethernet,
    EthernetNoInternet,
    /// Mobile data or another link, with internet.
    Globe,
    /// No adapter and nothing connected (a desktop with the cable out).
    NoNetwork,
}

/// Which picture fits. `wifi_radio` is the Wi-Fi radio (None: this PC has
/// none), `scanning` whether a scan for networks is under way.
pub fn pick(link: Link, wifi_radio: Option<bool>, scanning: bool, airplane: bool) -> Icon {
    if airplane && link == Link::Offline {
        return Icon::Airplane;
    }
    match link {
        Link::Ethernet { internet: true } => Icon::Ethernet,
        Link::Ethernet { internet: false } => Icon::EthernetNoInternet,
        Link::Wifi { bars, internet } => {
            let lit = (bars as u32 * 3).div_ceil(5).clamp(1, 3) as u8;
            if internet {
                Icon::Wifi { lit }
            } else {
                Icon::WifiNoInternet { lit }
            }
        }
        Link::Other { internet: true } => Icon::Globe,
        Link::Other { internet: false } => Icon::NoNetwork,
        Link::Offline => match wifi_radio {
            Some(false) => Icon::WifiOff,
            Some(true) if scanning => Icon::Searching,
            Some(true) => Icon::NotConnected,
            None => Icon::NoNetwork,
        },
    }
}

/// A few words for the Wi-Fi tile's second line, or `None` to name the network.
pub fn label(icon: Icon) -> Option<&'static str> {
    Some(match icon {
        Icon::Airplane => "Airplane mode",
        Icon::WifiOff => "Off",
        Icon::Searching => "Searching\u{2026}",
        Icon::NotConnected => "Not connected",
        Icon::WifiNoInternet { .. } => "No internet",
        Icon::Ethernet => "Ethernet",
        Icon::EthernetNoInternet => "Ethernet, no internet",
        Icon::Globe => "Connected",
        Icon::NoNetwork => "No network",
        Icon::Wifi { .. } => return None,
    })
}

// ------------------------------------------------------------- watching --

const IF_ETHERNET: u32 = 6;
const IF_WIFI: u32 = 71;

fn read() -> Link {
    let Ok(profiles) = NetworkInformation::GetConnectionProfiles() else { return Link::Offline };
    let mut best: Option<(u8, Link)> = None;
    for i in 0..profiles.Size().unwrap_or(0) {
        let Ok(p) = profiles.GetAt(i) else { continue };
        let level = p.GetNetworkConnectivityLevel().unwrap_or(NetworkConnectivityLevel::None);
        if level == NetworkConnectivityLevel::None {
            continue;
        }
        let internet = matches!(level, NetworkConnectivityLevel::InternetAccess | NetworkConnectivityLevel::ConstrainedInternetAccess);
        let kind = p.NetworkAdapter().and_then(|a| a.IanaInterfaceType()).unwrap_or(0);
        let link = match kind {
            IF_ETHERNET => Link::Ethernet { internet },
            IF_WIFI => {
                let bars = p.GetSignalBars().ok().and_then(|b| b.Value().ok()).unwrap_or(0);
                Link::Wifi { bars, internet }
            }
            // A VPN tunnel is not a way of being connected of its own.
            53 | 131 => continue,
            _ => Link::Other { internet },
        };
        // Internet beats none; wired beats Wi-Fi beats the rest.
        let rank = (internet as u8) * 4
            + match link {
                Link::Ethernet { .. } => 2,
                Link::Wifi { .. } => 1,
                _ => 0,
            };
        if best.is_none_or(|(r, _)| rank > r) {
            best = Some((rank, link));
        }
    }
    best.map_or(Link::Offline, |(_, l)| l)
}

/// Starts the watcher: it reports now and on every change.
pub fn spawn() {
    crate::named("network state", || unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        let (tx, rx) = channel::<()>();
        let _ = NetworkInformation::NetworkStatusChanged(&NetworkStatusChangedEventHandler::new(move |_| {
            let _ = tx.send(());
            Ok(())
        }));
        let mut last = None;
        loop {
            let now = read();
            if last != Some(now) {
                last = Some(now);
                msg::post(msg::NETWORK, now.pack(), 0);
            }
            // Wait for a change; look anyway now and then in case an event was missed.
            match rx.recv_timeout(Duration::from_secs(30)) {
                Ok(()) => {
                    // A change comes as a burst: let it settle.
                    std::thread::sleep(Duration::from_millis(400));
                    while rx.try_recv().is_ok() {}
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_round_trips() {
        for l in [
            Link::Offline,
            Link::Ethernet { internet: true },
            Link::Ethernet { internet: false },
            Link::Wifi { bars: 4, internet: true },
            Link::Wifi { bars: 1, internet: false },
            Link::Other { internet: true },
        ] {
            assert_eq!(Link::unpack(l.pack()), l);
        }
    }

    #[test]
    fn picks() {
        assert_eq!(pick(Link::Offline, Some(false), false, false), Icon::WifiOff);
        assert_eq!(pick(Link::Offline, Some(true), true, false), Icon::Searching);
        assert_eq!(pick(Link::Offline, Some(true), false, false), Icon::NotConnected);
        assert_eq!(pick(Link::Offline, None, false, false), Icon::NoNetwork);
        assert_eq!(pick(Link::Offline, Some(false), false, true), Icon::Airplane);
        assert_eq!(pick(Link::Wifi { bars: 5, internet: true }, Some(true), false, false), Icon::Wifi { lit: 3 });
        assert_eq!(pick(Link::Wifi { bars: 1, internet: false }, Some(true), false, false), Icon::WifiNoInternet { lit: 1 });
        assert_eq!(pick(Link::Ethernet { internet: false }, None, false, false), Icon::EthernetNoInternet);
    }
}
