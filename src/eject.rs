//! Safe removal of a USB drive, memory card or disc: what Explorer's Eject does.
//!
//! The volume is locked (nothing may be using it), dismounted, and then
//! Windows is asked to stop the device (the PnP "safe to remove" request),
//! which is the only thing that powers a USB disk down. A disc tray is
//! opened with the storage eject. When something is still using the drive,
//! the lock is refused: the message names the programs running from the
//! drive and whatever Windows says vetoed it, so there is something to close.
//!
//! The work runs on a thread of its own: a lock can wait on a slow flush.

use std::ffi::c_void;
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::Ioctl::*;
use windows::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONWARNING, MB_OK, MB_TOPMOST, MB_SETFOREGROUND};

use crate::msg;

const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;
const DRIVE_CDROM: u32 = 5;
const GENERIC_RW: u32 = 0xC000_0000;

/// How an eject ended.
#[derive(Debug)]
pub enum Outcome {
    /// Safe to remove.
    Done,
    /// In use: what was found holding the drive (maybe nothing).
    Busy { programs: Vec<String>, veto: String },
    /// Windows refused for another reason.
    Failed(String),
}

fn root_of(letter: char) -> String {
    format!("{}:\\", letter.to_ascii_uppercase())
}

/// The drive letter of `path` when it is exactly a drive's root ("E:\" or "E:").
pub fn letter_of_root(path: &str) -> Option<char> {
    let p = path.trim_end_matches('\\');
    let mut c = p.chars();
    let l = c.next()?;
    (l.is_ascii_alphabetic() && c.next() == Some(':') && c.next().is_none()).then(|| l.to_ascii_uppercase())
}

/// Whether drive `letter` is one Explorer would offer Eject for: removable
/// media, a disc drive, or a disk on the USB bus (an external hard drive).
pub fn can_eject(letter: char) -> bool {
    let ty = unsafe { GetDriveTypeW(&HSTRING::from(root_of(letter))) };
    match ty {
        DRIVE_REMOVABLE | DRIVE_CDROM => true,
        DRIVE_FIXED => on_usb(letter),
        _ => false,
    }
}

/// Opens volume `letter`; `access` 0 asks only to talk to it.
unsafe fn open_volume(letter: char, access: u32) -> windows::core::Result<HANDLE> {
    CreateFileW(
        &HSTRING::from(format!("\\\\.\\{}:", letter.to_ascii_uppercase())),
        access,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
        None,
        OPEN_EXISTING,
        FILE_FLAGS_AND_ATTRIBUTES(0),
        None,
    )
}

unsafe fn ioctl(h: HANDLE, code: u32, input: Option<(*const c_void, u32)>, out: Option<(*mut c_void, u32)>) -> bool {
    let mut got = 0u32;
    DeviceIoControl(
        h,
        code,
        input.map(|i| i.0),
        input.map_or(0, |i| i.1),
        out.map(|o| o.0),
        out.map_or(0, |o| o.1),
        Some(&mut got),
        None,
    )
    .is_ok()
}

/// The disk number behind a volume or disk handle.
unsafe fn device_number(h: HANDLE) -> Option<(u32, u32)> {
    let mut n = STORAGE_DEVICE_NUMBER::default();
    ioctl(
        h,
        IOCTL_STORAGE_GET_DEVICE_NUMBER,
        None,
        Some((&mut n as *mut _ as *mut c_void, std::mem::size_of::<STORAGE_DEVICE_NUMBER>() as u32)),
    )
    .then_some((n.DeviceType, n.DeviceNumber))
}

/// Whether the disk under `letter` sits on the USB bus.
fn on_usb(letter: char) -> bool {
    unsafe {
        let Ok(h) = open_volume(letter, 0) else { return false };
        let q = STORAGE_PROPERTY_QUERY { PropertyId: StorageDeviceProperty, QueryType: PropertyStandardQuery, ..Default::default() };
        let mut buf = [0u64; 128];
        let ok = ioctl(
            h,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some((&q as *const _ as *const c_void, std::mem::size_of::<STORAGE_PROPERTY_QUERY>() as u32)),
            Some((buf.as_mut_ptr() as *mut c_void, std::mem::size_of_val(&buf) as u32)),
        );
        let _ = CloseHandle(h);
        ok && (*(buf.as_ptr() as *const STORAGE_DEVICE_DESCRIPTOR)).BusType.0 == 7
    }
}

/// The device node of the disk numbered `number`, found among Windows' disks.
unsafe fn disk_devnode(number: u32) -> Option<u32> {
    let set = SetupDiGetClassDevsW(Some(&GUID_DEVINTERFACE_DISK), PCWSTR::null(), None, DIGCF_PRESENT | DIGCF_DEVICEINTERFACE).ok()?;
    let mut found = None;
    let mut index = 0;
    loop {
        let mut data = SP_DEVICE_INTERFACE_DATA { cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32, ..Default::default() };
        if SetupDiEnumDeviceInterfaces(set, None, &GUID_DEVINTERFACE_DISK, index, &mut data).is_err() {
            break;
        }
        index += 1;
        let mut need = 0u32;
        let _ = SetupDiGetDeviceInterfaceDetailW(set, &data, None, 0, Some(&mut need), None);
        if need == 0 {
            continue;
        }
        // Room for the detail (a size, then the path), aligned for it.
        let mut buf = vec![0u64; (need as usize).div_ceil(8) + 1];
        let detail = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
        (*detail).cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
        let mut info = SP_DEVINFO_DATA { cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() };
        if SetupDiGetDeviceInterfaceDetailW(set, &data, Some(detail), need, None, Some(&mut info)).is_err() {
            continue;
        }
        let path = PCWSTR(std::ptr::addr_of!((*detail).DevicePath) as *const u16);
        let Ok(h) = CreateFileW(
            path,
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        ) else {
            continue;
        };
        let n = device_number(h);
        let _ = CloseHandle(h);
        if n.is_some_and(|(_, d)| d == number) {
            found = Some(info.DevInst);
            break;
        }
    }
    let _ = SetupDiDestroyDeviceInfoList(set);
    found
}

/// Asks Windows to stop the device `inst` ("safe to remove"). Err: the
/// veto's name (maybe empty) when something refused, or None when the request
/// itself didn't work.
unsafe fn request_eject(inst: u32) -> Result<(), Option<String>> {
    let mut veto = PNP_VETO_TYPE(0);
    let mut name = [0u16; 260];
    let r = CM_Request_Device_EjectW(inst, Some(&mut veto), Some(&mut name), 0);
    if r == CR_SUCCESS {
        return Ok(());
    }
    if veto.0 != 0 {
        let len = name.iter().position(|&c| c == 0).unwrap_or(0);
        return Err(Some(String::from_utf16_lossy(&name[..len])));
    }
    Err(None)
}

/// The programs running from `letter`'s drive (a program started from a
/// stick keeps it busy), by file name.
fn programs_on(letter: char) -> Vec<String> {
    let prefix = root_of(letter).to_lowercase();
    let mut out: Vec<String> = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(snap, &mut e).is_ok();
        while ok {
            if let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, e.th32ProcessID) {
                let mut buf = [0u16; 520];
                let mut len = buf.len() as u32;
                if QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut len).is_ok() {
                    let path = String::from_utf16_lossy(&buf[..len as usize]);
                    if path.to_lowercase().starts_with(&prefix) {
                        let name = path.rsplit('\\').next().unwrap_or(&path).to_string();
                        if !out.contains(&name) {
                            out.push(name);
                        }
                    }
                }
                let _ = CloseHandle(h);
            }
            ok = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    out
}

/// Ejects drive `letter`, waiting for it (a few seconds when it's busy).
pub fn eject(letter: char) -> Outcome {
    let ty = unsafe { GetDriveTypeW(&HSTRING::from(root_of(letter))) };
    unsafe {
        let h = match open_volume(letter, GENERIC_RW) {
            Ok(h) => h,
            Err(e) => return Outcome::Failed(format!("Windows wouldn't open the drive ({e}).")),
        };
        let number = device_number(h);
        // Nothing may be using it: a lock is refused while a file is open. It's tried
        // again for a moment, as a program may only be finishing a write.
        let mut locked = false;
        for _ in 0..6 {
            if ioctl(h, FSCTL_LOCK_VOLUME, None, None) {
                locked = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        if !locked {
            let _ = CloseHandle(h);
            return Outcome::Busy { programs: programs_on(letter), veto: String::new() };
        }
        let _ = ioctl(h, FSCTL_DISMOUNT_VOLUME, None, None);
        let allow = PREVENT_MEDIA_REMOVAL { PreventMediaRemoval: false.into() };
        let _ = ioctl(
            h,
            IOCTL_STORAGE_MEDIA_REMOVAL,
            Some((&allow as *const _ as *const c_void, std::mem::size_of::<PREVENT_MEDIA_REMOVAL>() as u32)),
            None,
        );
        // A disc tray, or a card reader, opens with the storage eject.
        let tray = ty == DRIVE_CDROM || ty == DRIVE_REMOVABLE;
        let ejected = tray && ioctl(h, IOCTL_STORAGE_EJECT_MEDIA, None, None);
        let _ = CloseHandle(h);
        if ty == DRIVE_CDROM {
            return if ejected { Outcome::Done } else { Outcome::Failed("The disc drive didn't open.".into()) };
        }
        // The device itself: the disk's parent is the USB device (the one that's powered
        // down), the disk the fallback.
        let Some(disk) = number.and_then(|(_, n)| disk_devnode(n)) else {
            return if ejected {
                Outcome::Done
            } else {
                Outcome::Failed("Windows couldn't find the device behind the drive.".into())
            };
        };
        let mut targets = Vec::new();
        let mut parent = 0u32;
        if CM_Get_Parent(&mut parent, disk, 0) == CR_SUCCESS {
            targets.push(parent);
        }
        targets.push(disk);
        for inst in targets {
            match request_eject(inst) {
                Ok(()) => return Outcome::Done,
                Err(Some(veto)) => return Outcome::Busy { programs: programs_on(letter), veto },
                Err(None) => {}
            }
        }
        // A card reader's slot has nothing to power down: the media is out.
        if ejected {
            Outcome::Done
        } else {
            Outcome::Failed("Windows wouldn't stop the device.".into())
        }
    }
}

/// The words for a result that wasn't a success.
fn problem(letter: char, outcome: &Outcome) -> Option<String> {
    let d = format!("{}:", letter.to_ascii_uppercase());
    match outcome {
        Outcome::Done => None,
        Outcome::Busy { programs, veto } => {
            let mut s = format!("{d} can't be ejected right now: something is still using it.");
            if !programs.is_empty() {
                s += &format!("\n\nPrograms running from the drive: {}.", programs.join(", "));
            }
            if !veto.is_empty() {
                s += &format!("\n\nWindows says it's held by: {veto}.");
            }
            s += "\n\nClose any programs or folder windows using the drive, then try again.";
            Some(s)
        }
        Outcome::Failed(why) => Some(format!("{d} couldn't be ejected. {why}")),
    }
}

/// Ejects drive `letter` for the window `owner`, and says how it went.
///
/// A Files window shows a folder of the drive and watches it, which would
/// keep it busy, so they're told first (see `msg::EJECT_LEAVE`).
pub fn start(owner: HWND, letter: char) {
    let owner = owner.0 as isize;
    let letter = letter.to_ascii_uppercase();
    std::thread::spawn(move || {
        if msg::post(msg::EJECT_LEAVE, letter as usize, 0) {
            // Time for a folder watch to let go (they check once a second).
            std::thread::sleep(std::time::Duration::from_millis(1300));
        }
        let outcome = eject(letter);
        crate::config::log(&format!("eject {letter}: {outcome:?}"));
        msg::post(msg::EJECT_DONE, letter as usize, matches!(outcome, Outcome::Done) as isize);
        match problem(letter, &outcome) {
            Some(text) => unsafe {
                MessageBoxW(
                    Some(HWND(owner as *mut _)),
                    &HSTRING::from(text),
                    &HSTRING::from(format!("Eject {letter}:")),
                    MB_OK | MB_ICONWARNING | MB_TOPMOST | MB_SETFOREGROUND,
                );
            },
            None => crate::notifications::add_own(
                "Files",
                "Safe to remove hardware",
                &format!("{letter}: can now be removed."),
                "",
            ),
        }
    });
}
