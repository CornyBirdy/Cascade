//! Bluetooth for the notch's Controls and Settings' Bluetooth page: the
//! devices paired with this PC (connected or not, with their battery where
//! Windows knows it), finding new ones nearby, pairing them with Cascade's own
//! prompts (no Add a device wizard), removing them, and connecting or
//! disconnecting the ones that play sound.
//!
//! One thread does the work, only when asked. What it knows is kept here
//! (`report`) and the UI is told it changed (`msg::BLUETOOTH`), so the notch
//! and Settings show the same thing. Connecting asks the device's audio driver
//! to reconnect it, as Windows' own Connect button does, so it works for
//! anything with sound; mice, keyboards and the like connect by themselves
//! when they wake.
//!
//! Pairing goes through `DeviceInformationCustomPairing`: Windows asks
//! Cascade how to confirm (a code to compare, a code to type on the device, a
//! PIN to type here) and Cascade asks you in its own UI. A device that wants
//! something else (a password, an address) can't be paired this way.

use std::ffi::c_void;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::{Interface, GUID, HSTRING, PWSTR};
use windows::Devices::Bluetooth::{BluetoothConnectionStatus, BluetoothDevice, BluetoothLEDevice, BluetoothMajorClass};
use windows::Devices::Enumeration::{
    DeviceInformation, DeviceInformationKind, DeviceInformationUpdate, DevicePairingKinds,
    DevicePairingRequestedEventArgs, DevicePairingResult, DevicePairingResultStatus, DeviceUnpairingResultStatus,
    DeviceWatcher,
};
use windows::Foundation::{Deferral, IPropertyValue, TypedEventHandler};
use windows::Win32::Foundation::{E_FAIL, PROPERTYKEY};
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::KernelStreaming::{IKsControl, KSIDENTIFIER, KSIDENTIFIER_0, KSIDENTIFIER_0_0};
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Com::*;
use windows_collections::{IIterable, IMapView};
use windows_future::IAsyncOperation;

use crate::msg;

/// What sort of thing a device is, for its icon.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Audio,
    Input,
    Phone,
    Other,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Audio => "Audio",
            Kind::Input => "Mouse, keyboard or controller",
            Kind::Phone => "Phone",
            Kind::Other => "Bluetooth device",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    /// Windows' id for it (to remove it).
    pub id: String,
    pub name: String,
    pub connected: bool,
    pub kind: Kind,
    /// It plays sound, so Cascade can connect and disconnect it.
    pub audio: bool,
    /// Its battery, 0 to 100, when it's connected and says.
    pub battery: Option<u8>,
}

/// A device nearby that isn't paired yet.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub id: String,
    pub name: String,
    pub kind: Kind,
}

/// How Windows wants a pairing confirmed.
#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    /// Both show this code: is it the same? (Answer with an empty PIN to say yes.)
    Compare(String),
    /// Type this code on the device (a keyboard), then Enter there.
    TypeThere(String),
    /// Type the PIN the device shows (or its manual gives) here.
    TypeHere,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Prompt {
    pub name: String,
    pub ask: Ask,
}

/// What the UI shows (see `report`).
#[derive(Clone, Debug, Default)]
pub struct Report {
    pub devices: Vec<Device>,
    /// Still being read.
    pub loading: bool,
    /// What happened to the last thing asked, to show for a moment.
    pub note: Option<String>,
    /// Looking for devices nearby, and what's been found.
    pub searching: bool,
    pub found: Vec<Found>,
    /// The device being paired (its id), and the question it's waiting on.
    pub pairing: Option<String>,
    pub prompt: Option<Prompt>,
    /// The adapter has stopped working (see `radios`): there's nothing to look with.
    pub stopped: bool,
}

pub enum Cmd {
    /// List the paired devices.
    List,
    /// Connect (true) or disconnect the device with this name.
    Set(String, bool),
    /// Look for devices nearby (true), or stop.
    Search(bool),
    /// Pair the device found with this id.
    Pair(String),
    /// Answer the pairing prompt: None cancels, Some("") says yes, Some(pin) gives the PIN.
    Answer(Option<String>),
    /// Remove (unpair) the device with this id.
    Remove(String),
}

static TX: Mutex<Option<Sender<Cmd>>> = Mutex::new(None);
static REPORT: Mutex<Option<Report>> = Mutex::new(None);
/// A pairing question waiting for an answer, and the pairing itself (to cancel it).
static WAITING: Mutex<Option<(DevicePairingRequestedEventArgs, Deferral)>> = Mutex::new(None);
static PAIRING: Mutex<Option<IAsyncOperation<DevicePairingResult>>> = Mutex::new(None);
/// Devices found by the search, kept to fold Windows' updates into.
static FOUND: Mutex<Vec<DeviceInformation>> = Mutex::new(Vec::new());
/// When the paired list was last read.
static LISTED: Mutex<Option<Instant>> = Mutex::new(None);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Starts the Bluetooth thread (once).
pub fn start() {
    let mut tx = lock(&TX);
    if tx.is_some() {
        return;
    }
    let (t, rx) = channel();
    *tx = Some(t);
    crate::named("bluetooth", move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        run(rx)
    });
}

pub fn send(cmd: Cmd) {
    if let Some(tx) = lock(&TX).as_ref() {
        let _ = tx.send(cmd);
    }
}

/// What's known now.
pub fn report() -> Report {
    lock(&REPORT).clone().unwrap_or_default()
}

/// Reads the paired devices again if that was a while ago (a page or list opening).
pub fn refresh() {
    let stale = lock(&LISTED).is_none_or(|t| t.elapsed() > Duration::from_secs(5));
    if stale {
        *lock(&LISTED) = Some(Instant::now());
        send(Cmd::List);
    }
}

/// The adapter stopped working, or came back: a search ends with it, and the
/// devices are read again.
pub fn set_stopped(stopped: bool) {
    if stopped {
        send(Cmd::Search(false));
    }
    update(|r| {
        r.stopped = stopped;
        r.note = None;
        if stopped {
            r.found.clear();
        }
    });
    send(Cmd::List);
}

/// Changes what's known, and tells the UI.
fn update(f: impl FnOnce(&mut Report)) {
    f(lock(&REPORT).get_or_insert_with(Report::default));
    msg::post(msg::BLUETOOTH, 0, 0);
}

/// How long a search for devices goes on by itself.
const SEARCH_FOR: Duration = Duration::from_secs(90);

fn run(rx: Receiver<Cmd>) {
    let mut search: Option<(Vec<DeviceWatcher>, Instant)> = None;
    loop {
        let cmd = match rx.recv_timeout(Duration::from_secs(1)) {
            Ok(c) => c,
            Err(RecvTimeoutError::Timeout) => {
                if search.as_ref().is_some_and(|(_, t)| t.elapsed() > SEARCH_FOR) {
                    stop_search(&mut search);
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => return,
        };
        match cmd {
            Cmd::List => list_now(),
            Cmd::Set(name, connect) => set(&name, connect),
            Cmd::Search(true) => {
                stop_search(&mut search);
                lock(&FOUND).clear();
                update(|r| {
                    r.found.clear();
                    r.searching = true;
                    r.note = None;
                });
                search = Some((start_search(), Instant::now()));
            }
            Cmd::Search(false) => stop_search(&mut search),
            Cmd::Pair(id) => pair(id),
            Cmd::Answer(pin) => answer(pin),
            Cmd::Remove(id) => remove(&id),
        }
    }
}

fn list_now() {
    update(|r| r.loading = true);
    let devices = list();
    *lock(&LISTED) = Some(Instant::now());
    update(|r| {
        // Paired since it was found: no longer "nearby".
        r.found.retain(|f| !devices.iter().any(|d| d.id == f.id || d.name == f.name));
        r.devices = devices;
        r.loading = false;
    });
}

fn set(name: &str, connect: bool) {
    let ok = unsafe { set_audio(name, connect) };
    let note = match (ok, connect) {
        (false, _) => format!("Couldn't reach {name}"),
        (true, true) => format!("Connecting {name}\u{2026}"),
        (true, false) => format!("Disconnecting {name}\u{2026}"),
    };
    update(|r| r.note = Some(note));
    // Give it a moment to come or go, then say how it went.
    if ok {
        std::thread::sleep(Duration::from_millis(2500));
        let devices = list();
        let now = devices.iter().find(|d| d.name == name).is_some_and(|d| d.connected);
        let note = (now != connect).then(|| {
            if connect {
                format!("{name} didn't connect. Is it on and nearby?")
            } else {
                format!("{name} is still connected.")
            }
        });
        update(|r| {
            r.devices = devices;
            r.note = note;
        });
    }
}

// ---------------------------------------------------------- searching --

const CONNECTABLE: &str = "System.Devices.Aep.Bluetooth.Le.IsConnectable";
const COD_MAJOR: &str = "System.Devices.Aep.Bluetooth.Cod.Major";
const LE_CATEGORY: &str = "System.Devices.Aep.Bluetooth.Le.Appearance.Category";
const CONTAINER: &str = "System.Devices.Aep.ContainerId";

fn props(list: &[&str]) -> IIterable<HSTRING> {
    list.iter().map(|s| HSTRING::from(*s)).collect::<Vec<_>>().into()
}

fn lookup(map: &IMapView<HSTRING, windows::core::IInspectable>, key: &str) -> Option<IPropertyValue> {
    map.Lookup(&HSTRING::from(key)).ok()?.cast::<IPropertyValue>().ok()
}

/// Watchers for classic and LE devices that aren't paired, reporting what they find.
fn start_search() -> Vec<DeviceWatcher> {
    let mut out = Vec::new();
    let selectors = [
        BluetoothDevice::GetDeviceSelectorFromPairingState(false),
        BluetoothLEDevice::GetDeviceSelectorFromPairingState(false),
    ];
    for sel in selectors.into_iter().flatten() {
        let Ok(w) = DeviceInformation::CreateWatcherWithKindAqsFilterAndAdditionalProperties(
            &sel,
            &props(&[CONNECTABLE, COD_MAJOR, LE_CATEGORY]),
            DeviceInformationKind::AssociationEndpoint,
        ) else {
            continue;
        };
        let _ = w.Added(&TypedEventHandler::new(|_, info: windows::core::Ref<DeviceInformation>| {
            if let Some(info) = info.as_ref() {
                let mut found = lock(&FOUND);
                let id = info.Id().unwrap_or_default();
                if !found.iter().any(|f| f.Id().unwrap_or_default() == id) {
                    found.push(info.clone());
                }
                drop(found);
                publish_found();
            }
            Ok(())
        }));
        let _ = w.Updated(&TypedEventHandler::new(|_, upd: windows::core::Ref<DeviceInformationUpdate>| {
            if let Some(upd) = upd.as_ref() {
                let id = upd.Id().unwrap_or_default();
                let found = lock(&FOUND);
                if let Some(f) = found.iter().find(|f| f.Id().unwrap_or_default() == id) {
                    let _ = f.Update(upd);
                }
                drop(found);
                publish_found();
            }
            Ok(())
        }));
        let _ = w.Removed(&TypedEventHandler::new(|_, upd: windows::core::Ref<DeviceInformationUpdate>| {
            if let Some(upd) = upd.as_ref() {
                let id = upd.Id().unwrap_or_default();
                lock(&FOUND).retain(|f| f.Id().unwrap_or_default() != id);
                publish_found();
            }
            Ok(())
        }));
        if w.Start().is_ok() {
            out.push(w);
        }
    }
    if out.is_empty() {
        update(|r| {
            r.searching = false;
            r.note = Some("Couldn't look for devices. Is Bluetooth on?".into());
        });
    }
    out
}

fn stop_search(search: &mut Option<(Vec<DeviceWatcher>, Instant)>) {
    if let Some((watchers, _)) = search.take() {
        for w in watchers {
            let _ = w.Stop();
        }
        update(|r| r.searching = false);
    }
}

/// What a found device is, from what Windows read of it.
fn found_kind(info: &DeviceInformation) -> Kind {
    let Ok(map) = info.Properties() else { return Kind::Other };
    if let Some(major) = lookup(&map, COD_MAJOR).and_then(|v| v.GetUInt32().ok()) {
        return match major {
            2 => Kind::Phone,
            4 => Kind::Audio,
            5 => Kind::Input,
            _ => Kind::Other,
        };
    }
    // Bluetooth LE's appearance: its category is the top ten bits.
    match lookup(&map, LE_CATEGORY).and_then(|v| v.GetUInt16().ok()) {
        Some(1) => Kind::Phone,
        Some(15) => Kind::Input,
        Some(33 | 37 | 38 | 39 | 40 | 41) => Kind::Audio,
        _ => Kind::Other,
    }
}

/// Tells the UI what the search has found (named, and connectable if it's LE).
fn publish_found() {
    let list: Vec<Found> = lock(&FOUND)
        .iter()
        .filter_map(|info| {
            let name = info.Name().ok()?.to_string_lossy();
            let connectable = info
                .Properties()
                .ok()
                .and_then(|m| lookup(&m, CONNECTABLE))
                .and_then(|v| v.GetBoolean().ok())
                .unwrap_or(true);
            let id = info.Id().ok()?.to_string_lossy();
            (connectable && !name.trim().is_empty() && !looks_like_address(&name)).then(|| Found {
                id,
                name,
                kind: found_kind(info),
            })
        })
        .collect();
    update(|r| {
        let mut list = list;
        list.retain(|f| !r.devices.iter().any(|d| d.id == f.id));
        // One entry a name (a device can show over both classic and LE).
        let mut seen = Vec::new();
        list.retain(|f| {
            let fresh = !seen.contains(&f.name);
            seen.push(f.name.clone());
            fresh
        });
        r.found = list;
    });
}

/// A device with no name of its own shows as its address ("Bluetooth 1a:2b:...").
fn looks_like_address(name: &str) -> bool {
    let n = name.trim_start_matches("Bluetooth ").trim();
    n.len() == 17 && n.chars().filter(|&c| c == ':' || c == '-').count() == 5
}

// ------------------------------------------------------------ pairing --

fn pair(id: String) {
    if lock(&PAIRING).is_some() {
        return;
    }
    let name = lock(&REPORT)
        .as_ref()
        .and_then(|r| r.found.iter().find(|f| f.id == id).map(|f| f.name.clone()))
        .unwrap_or_else(|| "the device".into());
    update(|r| {
        r.pairing = Some(id.clone());
        r.prompt = None;
        r.note = Some(format!("Pairing with {name}\u{2026}"));
    });
    std::thread::spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let status = pair_now(&id, &name);
        *lock(&PAIRING) = None;
        if let Some((_, d)) = lock(&WAITING).take() {
            let _ = d.Complete();
        }
        crate::config::log(&format!("bluetooth: paired {name}: {status:?}"));
        let note = match status {
            Ok(s) if s == DevicePairingResultStatus::Paired || s == DevicePairingResultStatus::AlreadyPaired => {
                format!("{name} is paired.")
            }
            Ok(s) if s == DevicePairingResultStatus::PairingCanceled => format!("Pairing with {name} was cancelled."),
            Ok(s) if s == DevicePairingResultStatus::AuthenticationTimeout => {
                format!("{name} took too long to answer. Try again?")
            }
            Ok(s) if s == DevicePairingResultStatus::AuthenticationFailure => {
                format!("The codes didn't match, so {name} wasn't paired.")
            }
            Ok(s) if s == DevicePairingResultStatus::NoSupportedProfiles => {
                format!("Windows has nothing that works with {name}.")
            }
            Ok(s) if s == DevicePairingResultStatus::RequiredHandlerNotRegistered => {
                format!("{name} pairs in a way Cascade can't ask about yet.")
            }
            Ok(_) => format!("{name} didn't pair. Is it in pairing mode?"),
            Err(_) => format!("Pairing with {name} stopped."),
        };
        update(|r| {
            r.pairing = None;
            r.prompt = None;
            r.note = Some(note);
        });
        send(Cmd::List);
    });
}

fn pair_now(id: &str, name: &str) -> windows::core::Result<DevicePairingResultStatus> {
    // The one the search found (Windows pairs best what it just saw), else read afresh.
    let seen = lock(&FOUND).iter().find(|f| f.Id().is_ok_and(|i| i == id)).cloned();
    let info = match seen {
        Some(i) => i,
        None => info_of(&HSTRING::from(id)).ok_or_else(|| windows::core::Error::from(E_FAIL))?,
    };
    let custom = info.Pairing()?.Custom()?;
    let who = name.to_string();
    let token = custom.PairingRequested(&TypedEventHandler::new(
        move |_, args: windows::core::Ref<DevicePairingRequestedEventArgs>| {
            if let Some(args) = args.as_ref() {
                on_request(&who, args.clone())?;
            }
            Ok(())
        },
    ))?;
    let kinds = DevicePairingKinds::ConfirmOnly
        | DevicePairingKinds::DisplayPin
        | DevicePairingKinds::ConfirmPinMatch
        | DevicePairingKinds::ProvidePin;
    let op = custom.PairAsync(kinds)?;
    *lock(&PAIRING) = Some(op.clone());
    let result = op.get().and_then(|r| r.Status());
    let _ = custom.RemovePairingRequested(token);
    result
}

/// Windows wants the pairing confirmed: say yes at once when nothing needs
/// checking, else ask (and hold Windows until there's an answer).
fn on_request(name: &str, args: DevicePairingRequestedEventArgs) -> windows::core::Result<()> {
    let kind = args.PairingKind()?;
    let pin = args.Pin().map(|p| p.to_string_lossy()).unwrap_or_default();
    let ask = if kind == DevicePairingKinds::ConfirmOnly {
        return args.Accept();
    } else if kind == DevicePairingKinds::DisplayPin {
        // The code is typed on the device; Windows just needs to know it's shown.
        args.Accept()?;
        Ask::TypeThere(pin)
    } else if kind == DevicePairingKinds::ConfirmPinMatch {
        Ask::Compare(pin)
    } else if kind == DevicePairingKinds::ProvidePin {
        Ask::TypeHere
    } else {
        // Not accepted: the pairing fails, and says why.
        return Ok(());
    };
    if !matches!(ask, Ask::TypeThere(_)) {
        let deferral = args.GetDeferral()?;
        *lock(&WAITING) = Some((args, deferral));
    }
    let name = name.to_string();
    update(|r| {
        r.prompt = Some(Prompt { name, ask });
        r.note = None;
    });
    Ok(())
}

fn answer(pin: Option<String>) {
    let waiting = lock(&WAITING).take();
    match (&pin, waiting) {
        (Some(p), Some((args, d))) => {
            let _ = if p.is_empty() { args.Accept() } else { args.AcceptWithPin(&HSTRING::from(p.as_str())) };
            let _ = d.Complete();
        }
        (None, Some((_, d))) => {
            // Not accepted: Windows ends the pairing.
            let _ = d.Complete();
        }
        _ => {}
    }
    if pin.is_none() {
        if let Some(op) = lock(&PAIRING).as_ref() {
            let _ = op.Cancel();
        }
    }
    update(|r| r.prompt = None);
}

fn remove(id: &str) {
    let name = lock(&REPORT)
        .as_ref()
        .and_then(|r| r.devices.iter().find(|d| d.id == id).map(|d| d.name.clone()))
        .unwrap_or_else(|| "The device".into());
    let r = info_of(&HSTRING::from(id))
        .ok_or_else(|| windows::core::Error::from(E_FAIL))
        .and_then(|d| d.Pairing())
        .and_then(|p| p.UnpairAsync())
        .and_then(|op| op.get())
        .and_then(|r| r.Status());
    crate::config::log(&format!("bluetooth: removed {name}: {r:?}"));
    let note = match r {
        Ok(s) if s == DeviceUnpairingResultStatus::Unpaired || s == DeviceUnpairingResultStatus::AlreadyUnpaired => {
            format!("{name} was removed.")
        }
        _ => format!("Windows wouldn't remove {name}."),
    };
    update(|r| r.note = Some(note));
    list_now();
    crate::winset::changed();
}

// ------------------------------------------------------------- paired --

/// What Windows knows of a device (with its container), from its id.
fn info_of(id: &HSTRING) -> Option<DeviceInformation> {
    DeviceInformation::CreateFromIdAsyncWithKindAndAdditionalProperties(
        id,
        &props(&[CONTAINER]),
        DeviceInformationKind::AssociationEndpoint,
    )
    .ok()?
    .get()
    .ok()
}

/// DEVPKEY_Bluetooth_Battery: what Windows' Settings shows by a device.
const BATTERY: &str = "{104EA319-6EE2-4701-BD47-8DDBF425BBE5} 2";

fn guid_text(g: &GUID) -> String {
    format!(
        "{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
        g.data1,
        g.data2,
        g.data3,
        g.data4[0],
        g.data4[1],
        g.data4[2],
        g.data4[3],
        g.data4[4],
        g.data4[5],
        g.data4[6],
        g.data4[7]
    )
}

/// A connected device's battery, from the parts Windows made for it (the
/// hands-free part of headphones, the HID part of a mouse).
fn battery(id: &HSTRING) -> Option<u8> {
    let info = info_of(id)?;
    let container = lookup(&info.Properties().ok()?, CONTAINER)?.GetGuid().ok()?;
    let aqs = HSTRING::from(format!("System.Devices.ContainerId:=\"{{{}}}\"", guid_text(&container)));
    let all = DeviceInformation::FindAllAsyncWithKindAqsFilterAndAdditionalProperties(
        &aqs,
        &props(&[BATTERY]),
        DeviceInformationKind::Device,
    )
    .ok()?
    .get()
    .ok()?;
    (0..all.Size().unwrap_or(0))
        .filter_map(|i| all.GetAt(i).ok())
        .filter_map(|d| {
            let v = lookup(&d.Properties().ok()?, BATTERY)?;
            v.GetUInt8().ok().or_else(|| v.GetUInt32().ok().map(|n| n.min(100) as u8))
        })
        .max()
        .map(|b| b.min(100))
}

/// The paired devices, connected ones first.
fn list() -> Vec<Device> {
    let names = unsafe { audio_endpoints() }.into_iter().map(|e| e.0).collect::<Vec<_>>();
    let plays_sound = |name: &str| {
        let n = name.to_lowercase();
        names.iter().any(|(iface, friendly)| iface.contains(&n) || friendly.contains(&format!("({n})")))
    };
    let mut out: Vec<Device> = Vec::new();
    // Classic Bluetooth (most headphones, speakers, phones, mice).
    let classic = BluetoothDevice::GetDeviceSelectorFromPairingState(true)
        .and_then(|sel| DeviceInformation::FindAllAsyncAqsFilter(&sel))
        .and_then(|op| op.get());
    if let Ok(all) = classic {
        for i in 0..all.Size().unwrap_or(0) {
            let Ok(info) = all.GetAt(i) else { continue };
            let Ok(id) = info.Id() else { continue };
            let Ok(dev) = BluetoothDevice::FromIdAsync(&id).and_then(|op| op.get()) else { continue };
            let name = dev.Name().map(|n| n.to_string_lossy()).unwrap_or_default();
            if name.is_empty() {
                continue;
            }
            let connected = dev.ConnectionStatus().is_ok_and(|s| s == BluetoothConnectionStatus::Connected);
            let kind = match dev.ClassOfDevice().and_then(|c| c.MajorClass()) {
                Ok(BluetoothMajorClass::AudioVideo) => Kind::Audio,
                Ok(BluetoothMajorClass::Peripheral) => Kind::Input,
                Ok(BluetoothMajorClass::Phone) => Kind::Phone,
                _ => Kind::Other,
            };
            let audio = plays_sound(&name);
            let battery = if connected { battery(&id) } else { None };
            out.push(Device {
                id: id.to_string_lossy(),
                name,
                connected,
                kind: if audio { Kind::Audio } else { kind },
                audio,
                battery,
            });
        }
    }
    // Bluetooth LE (newer mice, keyboards, controllers).
    let le = BluetoothLEDevice::GetDeviceSelectorFromPairingState(true)
        .and_then(|sel| DeviceInformation::FindAllAsyncAqsFilter(&sel))
        .and_then(|op| op.get());
    if let Ok(all) = le {
        for i in 0..all.Size().unwrap_or(0) {
            let Ok(info) = all.GetAt(i) else { continue };
            let Ok(id) = info.Id() else { continue };
            let Ok(dev) = BluetoothLEDevice::FromIdAsync(&id).and_then(|op| op.get()) else { continue };
            let name = dev.Name().map(|n| n.to_string_lossy()).unwrap_or_default();
            // A device with both shows once.
            if name.is_empty() || out.iter().any(|d| d.name == name) {
                continue;
            }
            let connected = dev.ConnectionStatus().is_ok_and(|s| s == BluetoothConnectionStatus::Connected);
            let audio = plays_sound(&name);
            // Its appearance says what it is (0x03C0 to 0x03FF: a mouse, keyboard or controller).
            let kind = match dev.Appearance().and_then(|a| a.Category()) {
                Ok(15) => Kind::Input,
                Ok(1) => Kind::Phone,
                _ if audio => Kind::Audio,
                _ => Kind::Other,
            };
            let battery = if connected { battery(&id) } else { None };
            out.push(Device { id: id.to_string_lossy(), name, connected, kind, audio, battery });
        }
    }
    out.sort_by(|a, b| b.connected.cmp(&a.connected).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    out
}

/// PKEY_DeviceInterface_FriendlyName: the device's own name ("WH-1000XM4").
const IFACE_NAME: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0x026e516e_b814_414b_83cd_856d6fef4822), pid: 2 };
/// PKEY_Device_FriendlyName: "Headphones (WH-1000XM4)".
const FRIENDLY_NAME: PROPERTYKEY =
    PROPERTYKEY { fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0), pid: 14 };
/// The Bluetooth audio driver's property set, and its two one-shot requests.
const BT_AUDIO: GUID = GUID::from_u128(0x7fa06c40_b8f6_4c7e_8556_e8c33a12e54d);
const ONESHOT_RECONNECT: u32 = 0;
const ONESHOT_DISCONNECT: u32 = 1;
const KSPROPERTY_TYPE_GET: u32 = 1;

unsafe fn take(p: PWSTR) -> String {
    let s = p.to_string().unwrap_or_default();
    CoTaskMemFree(Some(p.0 as *const _));
    s
}

/// Every Bluetooth sound endpoint, connected or not: its names (interface,
/// friendly, in lower case) and the driver filter behind it.
unsafe fn audio_endpoints() -> Vec<((String, String), String)> {
    let mut out = Vec::new();
    let Ok(e) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else {
        return out;
    };
    let Ok(all) = e.EnumAudioEndpoints(eAll, DEVICE_STATE(DEVICE_STATE_ACTIVE.0 | DEVICE_STATE_UNPLUGGED.0)) else {
        return out;
    };
    for i in 0..all.GetCount().unwrap_or(0) {
        let Ok(d) = all.Item(i) else { continue };
        let Some(filter) = filter_of(&d) else { continue };
        if !filter.to_ascii_lowercase().contains("bth") {
            continue;
        }
        let read = |key: &PROPERTYKEY| {
            d.OpenPropertyStore(STGM_READ)
                .and_then(|s| s.GetValue(key))
                .and_then(|v| PropVariantToStringAlloc(&v))
                .map(|p| take(p).to_lowercase())
                .unwrap_or_default()
        };
        out.push(((read(&IFACE_NAME), read(&FRIENDLY_NAME)), filter));
    }
    out
}

/// The driver filter (a device id) an endpoint is connected to.
unsafe fn filter_of(d: &IMMDevice) -> Option<String> {
    let topology: IDeviceTopology = d.Activate(CLSCTX_ALL, None).ok()?;
    let other = topology.GetConnector(0).ok()?.GetConnectedTo().ok()?;
    let part: IPart = other.cast().ok()?;
    Some(take(part.GetTopologyObject().ok()?.GetDeviceId().ok()?))
}

/// Asks the Bluetooth audio driver to connect or disconnect device `name`
/// (each of its filters: music and hands-free are separate). True if it took
/// the request.
unsafe fn set_audio(name: &str, connect: bool) -> bool {
    let Ok(e) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else {
        return false;
    };
    let n = name.to_lowercase();
    let mut filters: Vec<String> = audio_endpoints()
        .into_iter()
        .filter(|((iface, friendly), _)| iface.contains(&n) || friendly.contains(&format!("({n})")))
        .map(|(_, f)| f)
        .collect();
    filters.sort();
    filters.dedup();
    let mut ok = false;
    for f in filters {
        let Ok(dev) = e.GetDevice(&HSTRING::from(f)) else { continue };
        let Ok(ks) = dev.Activate::<IKsControl>(CLSCTX_ALL, None) else { continue };
        let property = KSIDENTIFIER {
            Anonymous: KSIDENTIFIER_0 {
                Anonymous: KSIDENTIFIER_0_0 {
                    Set: BT_AUDIO,
                    Id: if connect { ONESHOT_RECONNECT } else { ONESHOT_DISCONNECT },
                    Flags: KSPROPERTY_TYPE_GET,
                },
            },
        };
        let mut returned = 0u32;
        ok |= ks
            .KsProperty(
                &property,
                std::mem::size_of::<KSIDENTIFIER>() as u32,
                std::ptr::null_mut::<c_void>(),
                0,
                &mut returned,
            )
            .is_ok();
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_not_names() {
        assert!(looks_like_address("Bluetooth 1a:2b:3c:4d:5e:6f"));
        assert!(looks_like_address("1A-2B-3C-4D-5E-6F"));
        assert!(!looks_like_address("soundcore P20i"));
    }

    #[test]
    fn guid_as_text() {
        let g = GUID::from_u128(0x104ea319_6ee2_4701_bd47_8ddbf425bbe5);
        assert_eq!(guid_text(&g), "104EA319-6EE2-4701-BD47-8DDBF425BBE5");
    }
}
