//! Wi-Fi and Bluetooth on/off through the Windows radio API. Runs on its own
//! thread, woken only by toggles, the radios' own state-change events and
//! devices coming or going.
//!
//! It also knows when the Bluetooth adapter itself has stopped working: its
//! driver gives up on it (Device Manager's "Code 43"), and Windows then only
//! says that Bluetooth is off. `Guard` follows that, and turns Bluetooth back
//! on once the adapter's there again if it was on before.

use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::{IInspectable, HSTRING, PCWSTR};
use windows::Devices::Radios::{Radio, RadioKind, RadioState};
use windows::Foundation::TypedEventHandler;
use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

use crate::{config, msg};

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Wifi,
    Bluetooth,
}

pub enum RadioCmd {
    Toggle(Kind),
    Refresh,
    /// Devices came or went: the radios may be other ones now.
    Rescan,
}

/// Radio state as the UI sees it. `None` = no such radio.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Radios {
    pub wifi: Option<bool>,
    pub bluetooth: Option<bool>,
    /// The Bluetooth adapter is there but has stopped working (`bluetooth` is Some(false) then).
    pub bt_stopped: bool,
}

impl Radios {
    fn pack(self) -> usize {
        let bits = |o: Option<bool>| match o {
            None => 0,
            Some(false) => 1,
            Some(true) => 3,
        };
        bits(self.wifi) | bits(self.bluetooth) << 2 | usize::from(self.bt_stopped) << 4
    }

    pub fn unpack(w: usize) -> Self {
        let get = |b: usize| match b & 3 {
            0 => None,
            3 => Some(true),
            _ => Some(false),
        };
        Self { wifi: get(w), bluetooth: get(w >> 2), bt_stopped: w >> 4 & 1 == 1 }
    }
}

pub fn spawn() -> Sender<RadioCmd> {
    let (tx, rx) = channel();
    let events = tx.clone();
    std::thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        run(rx, events);
    });
    tx
}

fn kind_of(r: &Radio) -> Option<Kind> {
    match r.Kind().ok()? {
        RadioKind::WiFi => Some(Kind::Wifi),
        RadioKind::Bluetooth => Some(Kind::Bluetooth),
        _ => None,
    }
}

/// What was last asked of Bluetooth in Cascade (on or off), until `Guard` hears of it.
static ASKED: Mutex<Option<bool>> = Mutex::new(None);

/// Bluetooth was turned on or off in Cascade: what the adapter goes back to if it stops.
pub fn asked_bluetooth(on: bool) {
    *ASKED.lock().unwrap_or_else(|e| e.into_inner()) = Some(on);
}

// ------------------------------------------------------- the adapter --

/// Whether a PC with these Bluetooth devices (instance id, Device Manager's
/// problem code) has an adapter that failed, and none that works. One that's
/// turned off in Device Manager, or has no driver yet, didn't fail.
fn failed(devices: &[(String, u32)]) -> bool {
    const FAILURES: [CM_PROB; 5] = [
        CM_PROB_FAILED_START,
        CM_PROB_FAILED_ADD,
        CM_PROB_FAILED_DRIVER_ENTRY,
        CM_PROB_DRIVER_FAILED_LOAD,
        CM_PROB_FAILED_POST_START,
    ];
    // What's under BTH... is made by the adapter: its services and paired devices.
    let adapters = || devices.iter().filter(|(id, _)| !id.to_ascii_uppercase().starts_with("BTH"));
    adapters().any(|(_, p)| FAILURES.iter().any(|f| f.0 == *p)) && !adapters().any(|(_, p)| *p == 0)
}

/// The Bluetooth devices there now, each with its problem code (0: it works).
fn bluetooth_devices() -> Vec<(String, u32)> {
    let class = HSTRING::from(format!("{{{:?}}}", GUID_DEVCLASS_BLUETOOTH));
    let flags = CM_GETIDLIST_FILTER_CLASS | CM_GETIDLIST_FILTER_PRESENT;
    let mut out = Vec::new();
    unsafe {
        let mut len = 0u32;
        if CM_Get_Device_ID_List_SizeW(&mut len, &class, flags) != CR_SUCCESS {
            return out;
        }
        let mut buf = vec![0u16; len as usize];
        if CM_Get_Device_ID_ListW(&class, &mut buf, flags) != CR_SUCCESS {
            return out;
        }
        for id in buf.split(|&c| c == 0).filter(|s| !s.is_empty()) {
            let id0: Vec<u16> = id.iter().copied().chain([0]).collect();
            let (mut node, mut status, mut problem) = (0u32, CM_DEVNODE_STATUS_FLAGS(0), CM_PROB(0));
            if CM_Locate_DevNodeW(&mut node, PCWSTR(id0.as_ptr()), CM_LOCATE_DEVNODE_NORMAL) == CR_SUCCESS
                && CM_Get_DevNode_Status(&mut status, &mut problem, node, 0) == CR_SUCCESS
            {
                let has = status.0 & DN_HAS_PROBLEM.0 != 0;
                out.push((String::from_utf16_lossy(id), if has { problem.0 } else { 0 }));
            }
        }
    }
    out
}

/// A failure has to last this long to count: waking from sleep can pass through one.
const SURE_AFTER: Duration = Duration::from_secs(2);
/// Bluetooth going off this soon before its adapter failed was the failure starting.
const WENT_OFF_WITH_IT: Duration = Duration::from_secs(15);
/// How often, and how many times, to look for the radio once the adapter's back.
const LOOK_EVERY: Duration = Duration::from_secs(2);
const LOOKS: u8 = 6;

/// What `Guard` wants done.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Next {
    Nothing,
    LookAgain(Duration),
    TurnOn,
}

/// Follows the Bluetooth adapter through failing and coming back.
#[derive(Default)]
struct Guard {
    was_on: bool,
    went_off: Option<Instant>,
    /// Turned off in Cascade, and not on since.
    meant_off: bool,
    failed_at: Option<Instant>,
    /// It failed, and for long enough to say so.
    stopped: bool,
    /// Turn Bluetooth on when the adapter's back.
    restore: bool,
    /// Looks left for the radio, after it's back.
    looks: u8,
}

impl Guard {
    /// `failed`: the adapter has. `on`: the radio, as Windows has it.
    /// `asked`: what was asked of Bluetooth in Cascade since the last look.
    fn look(&mut self, failed: bool, on: Option<bool>, asked: Option<bool>, now: Instant) -> Next {
        let on_now = on == Some(true);
        if self.was_on && !on_now {
            self.went_off = Some(now);
        }
        let before = std::mem::replace(&mut self.was_on, on_now);
        if let Some(a) = asked {
            self.meant_off = !a;
        } else if on_now {
            self.meant_off = false;
        }
        if failed {
            let since = *self.failed_at.get_or_insert_with(|| {
                let just = self.went_off.is_some_and(|t| now.duration_since(t) < WENT_OFF_WITH_IT);
                self.restore |= (before || on_now || just) && !self.meant_off;
                now
            });
            if let Some(a) = asked {
                self.restore = a;
            }
            let left = SURE_AFTER.saturating_sub(now.duration_since(since));
            self.stopped |= left.is_zero();
            return if left.is_zero() { Next::Nothing } else { Next::LookAgain(left) };
        }
        self.stopped = false;
        if self.failed_at.take().is_some() {
            self.looks = LOOKS;
        }
        if asked == Some(false) || on_now {
            self.restore = false;
        }
        if on_now || self.looks == 0 || (on.is_some() && !self.restore) {
            self.looks = 0;
            self.restore = false;
            return Next::Nothing;
        }
        self.looks -= 1;
        match on {
            Some(_) => Next::TurnOn,
            // The radio comes a moment after the adapter.
            None => Next::LookAgain(LOOK_EVERY),
        }
    }
}

// ------------------------------------------------------------ the radios --

/// The Wi-Fi and Bluetooth radios there now, telling `tx` when they change.
struct Found(Vec<(Radio, Option<i64>)>);

impl Found {
    fn read(tx: &Sender<RadioCmd>) -> windows::core::Result<Self> {
        let list = Radio::GetRadiosAsync()?.get()?;
        let mut out = Vec::new();
        for i in 0..list.Size()? {
            let r = list.GetAt(i)?;
            if kind_of(&r).is_some() {
                let t = tx.clone();
                let token = r.StateChanged(&TypedEventHandler::<Radio, IInspectable>::new(move |_, _| {
                    let _ = t.send(RadioCmd::Refresh);
                    Ok(())
                }));
                out.push((r, token.ok()));
            }
        }
        Ok(Self(out))
    }

    fn of(&self, kind: Kind) -> impl Iterator<Item = &Radio> {
        self.0.iter().map(|(r, _)| r).filter(move |r| kind_of(r) == Some(kind))
    }

    /// Whether one of this kind is on; None if there isn't one.
    fn on(&self, kind: Kind) -> Option<bool> {
        self.of(kind).map(|r| r.State().is_ok_and(|s| s == RadioState::On)).reduce(|a, b| a || b)
    }

    fn set(&self, kind: Kind, on: bool) {
        let target = if on { RadioState::On } else { RadioState::Off };
        for r in self.of(kind) {
            let _ = r.SetStateAsync(target).and_then(|op| op.get());
        }
    }
}

impl Drop for Found {
    fn drop(&mut self) {
        for (r, token) in &self.0 {
            if let Some(t) = token {
                let _ = r.RemoveStateChanged(*t);
            }
        }
    }
}

/// A device coming or going is several messages: look once they've settled.
const SETTLE: Duration = Duration::from_millis(700);

fn run(rx: Receiver<RadioCmd>, tx: Sender<RadioCmd>) {
    if let Ok(op) = Radio::RequestAccessAsync() {
        let _ = op.get();
    }
    let mut radios = Found::read(&tx).unwrap_or(Found(Vec::new()));
    let mut guard = Guard::default();
    // When to look at which radios there are again.
    let mut due: Option<Instant> = None;
    loop {
        let has_failed = failed(&bluetooth_devices());
        let asked = ASKED.lock().unwrap_or_else(|e| e.into_inner()).take();
        let was_stopped = guard.stopped;
        let next = guard.look(has_failed, radios.on(Kind::Bluetooth), asked, Instant::now());
        match next {
            Next::Nothing => {}
            Next::LookAgain(t) => due = Some(due.map_or(Instant::now() + t, |d| d.min(Instant::now() + t))),
            Next::TurnOn => {
                config::log("bluetooth: the adapter is back; turning Bluetooth on as it was");
                radios.set(Kind::Bluetooth, true);
                due = Some(Instant::now() + LOOK_EVERY);
            }
        }
        if guard.stopped != was_stopped {
            let what = if guard.stopped { "has stopped working" } else { "is working again" };
            config::log(&format!("bluetooth: the adapter {what}"));
        }
        let bluetooth = radios.on(Kind::Bluetooth);
        let s = Radios {
            wifi: radios.on(Kind::Wifi),
            bluetooth: if guard.stopped { Some(false) } else { bluetooth },
            bt_stopped: guard.stopped,
        };
        msg::post(msg::RADIOS, s.pack(), 0);
        // Everything that's waiting is one look, apart from the toggles.
        let mut toggles = Vec::new();
        let mut first = true;
        loop {
            let got = if !first {
                rx.try_recv().map_err(|_| RecvTimeoutError::Timeout)
            } else if let Some(d) = due {
                rx.recv_timeout(d.saturating_duration_since(Instant::now()))
            } else {
                rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
            };
            first = false;
            match got {
                Ok(RadioCmd::Toggle(k)) => toggles.push(k),
                Ok(RadioCmd::Refresh) => {}
                Ok(RadioCmd::Rescan) => due = Some(Instant::now() + SETTLE),
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        if due.is_some_and(|d| d <= Instant::now()) {
            due = None;
            if let Ok(r) = Found::read(&tx) {
                radios = r;
            }
        }
        for kind in toggles {
            let on = radios.on(kind) != Some(true);
            if kind == Kind::Bluetooth {
                asked_bluetooth(on);
            }
            radios.set(kind, on);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(id: &str, problem: u32) -> (String, u32) {
        (id.into(), problem)
    }

    const INTEL: &str = "USB\\VID_8087&PID_0029\\6&3AF0F9CE&0&13";

    #[test]
    fn packs_both_ways() {
        for wifi in [None, Some(false), Some(true)] {
            for bluetooth in [None, Some(false), Some(true)] {
                for bt_stopped in [false, true] {
                    let r = Radios { wifi, bluetooth, bt_stopped };
                    assert_eq!(Radios::unpack(r.pack()), r);
                }
            }
        }
    }

    #[test]
    fn only_a_failed_adapter_counts() {
        assert!(failed(&[dev(INTEL, 43)]));
        assert!(failed(&[dev(INTEL, 10)]));
        assert!(!failed(&[]));
        assert!(!failed(&[dev(INTEL, 0)]));
        // Turned off in Device Manager, or without a driver.
        assert!(!failed(&[dev(INTEL, 22)]));
        assert!(!failed(&[dev(INTEL, 28)]));
        // A paired device's trouble isn't the adapter's.
        assert!(!failed(&[dev(INTEL, 0), dev("BTHENUM\\DEV_50EE32532EA8\\8&1", 10)]));
        // A second adapter does the work.
        assert!(!failed(&[dev(INTEL, 43), dev("USB\\VID_0A12&PID_0001\\5&1", 0)]));
    }

    #[test]
    fn reads_this_pcs_devices() {
        // The form Windows takes a class in, to list its devices.
        assert_eq!(format!("{GUID_DEVCLASS_BLUETOOTH:?}"), "E0CBF06C-CD8B-4647-BB8A-263B43F0F974");
        // A PC without Bluetooth has none; run with --nocapture to see them.
        let devices = bluetooth_devices();
        println!("{devices:#?}");
        assert!(devices.iter().all(|(id, _)| id.contains('\\')));
    }

    fn at(t0: Instant, s: u64) -> Instant {
        t0 + Duration::from_secs(s)
    }

    #[test]
    fn stops_and_comes_back_on() {
        let (mut g, t) = (Guard::default(), Instant::now());
        assert_eq!(g.look(false, Some(true), None, t), Next::Nothing);
        // The radio goes off first, the adapter's failure shows a moment later.
        assert_eq!(g.look(false, Some(false), None, at(t, 10)), Next::Nothing);
        assert_eq!(g.look(true, Some(false), None, at(t, 14)), Next::LookAgain(SURE_AFTER));
        assert!(!g.stopped);
        assert_eq!(g.look(true, None, None, at(t, 16)), Next::Nothing);
        assert!(g.stopped);
        // Hours later it's back: no radio yet, then one that's off.
        assert_eq!(g.look(false, None, None, at(t, 9000)), Next::LookAgain(LOOK_EVERY));
        assert!(!g.stopped);
        assert_eq!(g.look(false, Some(false), None, at(t, 9002)), Next::TurnOn);
        assert_eq!(g.look(false, Some(true), None, at(t, 9004)), Next::Nothing);
        // Turning it off after that is left alone.
        assert_eq!(g.look(false, Some(false), None, at(t, 9100)), Next::Nothing);
    }

    #[test]
    fn a_passing_failure_says_nothing() {
        let (mut g, t) = (Guard::default(), Instant::now());
        g.look(false, Some(true), None, t);
        assert_eq!(g.look(true, None, None, at(t, 1)), Next::LookAgain(SURE_AFTER));
        assert_eq!(g.look(false, Some(true), None, at(t, 2)), Next::Nothing);
        assert!(!g.stopped);
    }

    #[test]
    fn stays_off_if_it_was_off() {
        let (mut g, t) = (Guard::default(), Instant::now());
        g.look(false, Some(false), None, t);
        g.look(true, None, None, at(t, 60));
        g.look(true, None, None, at(t, 63));
        assert_eq!(g.look(false, Some(false), None, at(t, 90)), Next::Nothing);
    }

    #[test]
    fn what_you_asked_wins() {
        // Turned off in Cascade just before it failed: stays off.
        let (mut g, t) = (Guard::default(), Instant::now());
        g.look(false, Some(true), None, t);
        g.look(false, Some(false), Some(false), at(t, 5));
        g.look(true, None, None, at(t, 6));
        assert_eq!(g.look(false, Some(false), None, at(t, 20)), Next::Nothing);
        // Turned on while it was stopped: comes on when it can.
        let mut g = Guard::default();
        g.look(false, Some(false), None, t);
        g.look(true, None, None, at(t, 60));
        g.look(true, None, Some(true), at(t, 70));
        assert_eq!(g.look(false, Some(false), None, at(t, 90)), Next::TurnOn);
    }

    #[test]
    fn gives_up_in_the_end() {
        let (mut g, t) = (Guard::default(), Instant::now());
        g.look(false, Some(true), None, t);
        g.look(true, None, None, at(t, 1));
        let tries = (0..20).filter(|i| g.look(false, Some(false), None, at(t, 10 + i * 2)) == Next::TurnOn).count();
        assert_eq!(tries, LOOKS as usize);
    }
}
