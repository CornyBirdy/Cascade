//! Windows shell integration: single instance, tray icon, fullscreen
//! detection, start-with-Windows, the native flyout and the context menu.

use windows::core::{w, Interface, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, IPersistFile, CLSCTX_INPROC_SERVER};
use windows::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW};
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP,
    VIRTUAL_KEY, VK_LWIN,
};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::msg;

/// Returns false if Cascade is already running.
pub fn claim_single_instance() -> bool {
    unsafe {
        let Ok(handle) = CreateMutexW(None, true, w!("Local\\CascadeNotchSingleInstance")) else { return false };
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(handle);
            return false;
        }
        // The mutex handle is intentionally kept; it lives as long as we do.
        true
    }
}

// ------------------------------------------------------------ fullscreen --

/// Registers a zero-size app bar. It reserves no space, but the shell then
/// tells us (ABN_FULLSCREENAPP) whenever a fullscreen app opens or closes,
/// which is exactly how the taskbar knows to get out of the way.
pub fn register_appbar(hwnd: HWND) {
    // Explorer keeps the app bars; as the shell, Cascade looks for fullscreen apps itself.
    if crate::shellmode::active() {
        return;
    }
    let mut abd = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: hwnd,
        uCallbackMessage: msg::APPBAR,
        ..Default::default()
    };
    unsafe { SHAppBarMessage(ABM_NEW, &mut abd) };
}

pub fn unregister_appbar(hwnd: HWND) {
    if crate::shellmode::active() {
        crate::shellmode::release(hwnd);
        return;
    }
    let mut abd = APPBARDATA { cbSize: std::mem::size_of::<APPBARDATA>() as u32, hWnd: hwnd, ..Default::default() };
    unsafe { SHAppBarMessage(ABM_REMOVE, &mut abd) };
}

/// Whether something fullscreen is in front right now (used at startup).
/// While you sign in Windows can say it's busy before any app is up, which
/// would keep Cascade hidden until the next fullscreen change (that can be
/// minutes, or never): so a window in front has to cover its screen too.
pub fn fullscreen_now() -> bool {
    if crate::shellmode::active() {
        return fullscreen_screen().is_some();
    }
    match unsafe { SHQueryUserNotificationState() } {
        Ok(QUNS_PRESENTATION_MODE) => true,
        Ok(QUNS_BUSY) | Ok(QUNS_RUNNING_D3D_FULL_SCREEN) => foreground_covers_screen(),
        _ => false,
    }
}

/// The screen a fullscreen app in front fills, if one does: a window (not the
/// desktop, not one of Cascade's) that reaches every edge of its screen. A
/// maximised window with its frame on doesn't count, even where it reaches
/// every edge too (an auto-hidden taskbar leaves it the whole screen). In
/// shell mode this is how Cascade knows; otherwise Explorer says.
pub fn fullscreen_screen() -> Option<RECT> {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid()
            || !IsWindowVisible(fg).as_bool()
            || IsIconic(fg).as_bool()
            || is_desktop(fg)
            || is_overlay(fg)
        {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        if pid == windows::Win32::System::Threading::GetCurrentProcessId() {
            return None;
        }
        let style = GetWindowLongW(fg, GWL_STYLE) as u32;
        if IsZoomed(fg).as_bool() && style & (WS_CAPTION.0 | WS_THICKFRAME.0) != 0 {
            return None;
        }
        let mut r = RECT::default();
        GetWindowRect(fg, &mut r).ok()?;
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() {
            return None;
        }
        let m = mi.rcMonitor;
        (r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom).then_some(m)
    }
}

/// Whether `h` is an overlay rather than an app: a window you click
/// through (Claude's computer-use frame, a screen recorder's border, a
/// game overlay) or a see-through one that can't be activated.
pub fn is_overlay(h: HWND) -> bool {
    let ex = unsafe { GetWindowLongW(h, GWL_EXSTYLE) } as u32;
    ex & WS_EX_TRANSPARENT.0 != 0 || (ex & WS_EX_LAYERED.0 != 0 && ex & WS_EX_NOACTIVATE.0 != 0)
}

/// Whether `h` reaches every edge of its screen.
unsafe fn covers_its_screen(h: HWND) -> bool {
    let mut r = RECT::default();
    if GetWindowRect(h, &mut r).is_err() {
        return false;
    }
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    if !GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() {
        return false;
    }
    let m = mi.rcMonitor;
    r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom
}

unsafe extern "system" fn collect_top(h: HWND, out: LPARAM) -> windows::core::BOOL {
    (*(out.0 as *mut Vec<HWND>)).push(h);
    true.into()
}

/// When Windows says a fullscreen app came up: whether it's only an overlay
/// over the screen, with no fullscreen app under it. The window in front
/// decides if it covers its screen; otherwise the topmost window that does.
pub fn overlay_in_front() -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if !fg.is_invalid() && IsWindowVisible(fg).as_bool() && covers_its_screen(fg) {
            return is_overlay(fg);
        }
        let own = windows::Win32::System::Threading::GetCurrentProcessId();
        let mut all: Vec<HWND> = Vec::new();
        let _ = EnumWindows(Some(collect_top), LPARAM(&mut all as *mut _ as isize));
        for h in all {
            if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() || is_desktop(h) {
                continue;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, Some(&mut pid));
            if pid == own || !covers_its_screen(h) {
                continue;
            }
            let mut cloaked = 0u32;
            let _ = windows::Win32::Graphics::Dwm::DwmGetWindowAttribute(
                h,
                windows::Win32::Graphics::Dwm::DWMWA_CLOAKED,
                &mut cloaked as *mut u32 as *mut std::ffi::c_void,
                4,
            );
            if cloaked != 0 {
                continue;
            }
            return is_overlay(h);
        }
        false
    }
}

/// Whether the window in front (not the desktop) covers its whole screen.
pub fn foreground_covers_screen() -> bool {
    if crate::shellmode::active() {
        return fullscreen_screen().is_some();
    }
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() || !IsWindowVisible(fg).as_bool() || fg == GetShellWindow() {
            return false;
        }
        if class_is(fg, "Progman") || class_is(fg, "WorkerW") || is_overlay(fg) {
            return false;
        }
        covers_its_screen(fg)
    }
}

/// Whether Explorer's taskbar is up. Started at sign-in, Cascade can be
/// running before it is.
pub fn shell_ready() -> bool {
    explorer_tray().is_some()
}

// ------------------------------------------------------------------ tray --

/// The exe's own icon (resource 1, embedded by build.rs) at `size` px
/// (scaled for the screen's DPI).
pub fn app_icon(size: i32) -> Option<HICON> {
    unsafe {
        let dpi = windows::Win32::UI::HiDpi::GetDpiForSystem().max(96) as i32;
        let px = size * dpi / 96;
        let module = GetModuleHandleW(None).ok()?;
        let h = LoadImageW(
            Some(module.into()),
            PCWSTR(std::ptr::without_provenance(1)),
            IMAGE_ICON,
            px,
            px,
            LR_DEFAULTCOLOR,
        )
        .ok()?;
        Some(HICON(h.0))
    }
}

fn make_icon() -> HICON {
    // A small notch silhouette, drawn per pixel with soft edges.
    const S: i32 = 32;
    unsafe {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: S,
                biHeight: -S,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let Ok(color) = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0) else {
            return LoadIconW(None, IDI_APPLICATION).unwrap_or_default();
        };
        let px = std::slice::from_raw_parts_mut(bits as *mut u32, (S * S) as usize);
        // Rounded rect body (2..30 x 8..24), radius 7; white fill, dark rim.
        let (x0, x1, y0, y1, r) = (2.0f32, 30.0f32, 8.0f32, 24.0f32, 7.0f32);
        for y in 0..S {
            for x in 0..S {
                let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                let cx = fx.clamp(x0 + r, x1 - r);
                let cy = fy.clamp(y0 + r, y1 - r);
                let d = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt() - r;
                let a = (0.5 - d).clamp(0.0, 1.0);
                let inner = (-1.0 - d).clamp(0.0, 1.0);
                let shade = 0.2 + 0.75 * inner;
                let c = (shade * 255.0) as u32;
                let al = (a * 255.0) as u32;
                px[(y * S + x) as usize] = (al << 24) | (c << 16) | (c << 8) | c;
            }
        }
        let mask = CreateBitmap(S, S, 1, 1, None);
        let ii = ICONINFO { fIcon: true.into(), xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
        let icon = CreateIconIndirect(&ii).unwrap_or_default();
        let _ = DeleteObject(mask.into());
        let _ = DeleteObject(color.into());
        icon
    }
}

pub struct Tray {
    data: NOTIFYICONDATAW,
}

impl Tray {
    pub fn new(hwnd: HWND) -> Self {
        let mut data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: msg::TRAY,
            hIcon: app_icon(16).unwrap_or_else(make_icon),
            ..Default::default()
        };
        for (d, s) in data.szTip.iter_mut().zip("Cascade".encode_utf16()) {
            *d = s;
        }
        let t = Self { data };
        t.add();
        t
    }

    /// Also called when Explorer restarts and the tray is rebuilt.
    pub fn add(&self) {
        unsafe {
            let _ = Shell_NotifyIconW(NIM_ADD, &self.data);
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &self.data);
            let _ = DestroyIcon(self.data.hIcon);
        }
    }
}

// ------------------------------------------------------------- autostart --

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_VALUE: PCWSTR = w!("Cascade");

fn run_key_set() -> bool {
    unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE, RRF_RT_REG_SZ, None, None, None) == ERROR_SUCCESS }
}

pub fn autostart_enabled() -> bool {
    run_key_set() || crate::helper::start_task_exists()
}

/// Turning it on registers a sign-in task (one permission prompt), which
/// starts Cascade right at sign-in. If that's declined, the registry Run
/// key (which Windows runs late, after the desktop loads) is used instead.
pub fn set_autostart(on: bool) {
    if on {
        std::thread::spawn(|| {
            let task = crate::helper::install_start_task();
            set_run_key(!task);
        });
    } else {
        set_run_key(false);
        std::thread::spawn(|| {
            if crate::helper::start_task_exists() {
                crate::helper::remove_start_task();
            }
        });
    }
}

/// Starts with Windows from the registry Run key, which Windows runs late
/// (often well after the desktop is up): Start with Windows was turned on
/// before the sign-in task existed, or its permission prompt was declined.
pub fn autostart_late() -> bool {
    run_key_set() && !crate::helper::start_task_exists()
}

/// When Cascade starts late with Windows, says so once (`msg::AUTOSTART`), a
/// little after signing in. Moving to the sign-in task takes a permission
/// prompt, and one asked for in the background only flashes on Windows'
/// taskbar (hidden behind Cascade's), so it's left for a click: *Start with
/// Windows sooner* in the right-click menu, or Settings.
pub fn hint_late_autostart() {
    // Also for copies set up before this existed: takes effect from the next sign-in.
    if autostart_late() {
        remove_startup_delay();
    }
    let told = crate::config::dir().join("late-start-told");
    if !autostart_late() || told.exists() {
        return;
    }
    let _ = std::fs::write(&told, "");
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_secs(15));
        msg::post(msg::AUTOSTART, 0, 0);
    });
}

/// How Cascade starts with Windows, for the log.
pub fn autostart_kind() -> &'static str {
    if crate::helper::start_task_exists() {
        "sign-in task"
    } else if run_key_set() {
        "Windows' startup list, which runs late"
    } else {
        "off"
    }
}

/// Seconds since Windows started.
pub fn uptime_secs() -> u64 {
    unsafe { windows::Win32::System::SystemInformation::GetTickCount64() / 1000 }
}

/// Windows waits about ten seconds after the desktop appears before it runs
/// the startup list. Setting both of these to zero makes it run it at once.
/// (A per-user setting; the sign-in task, when it exists, doesn't need it.)
pub fn remove_startup_delay() {
    let key = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Serialize");
    for name in [w!("StartupDelayInMSec"), w!("WaitForIdleState")] {
        let zero = 0u32.to_le_bytes();
        unsafe {
            let _ = RegSetKeyValueW(HKEY_CURRENT_USER, key, name, REG_DWORD.0, Some(zero.as_ptr() as *const _), 4);
        }
    }
}

fn set_run_key(on: bool) {
    unsafe {
        if on {
            remove_startup_delay();
            let mut buf = [0u16; 1024];
            let n = GetModuleFileNameW(None, &mut buf) as usize;
            let cmd: Vec<u16> =
                format!("\"{}\"", String::from_utf16_lossy(&buf[..n])).encode_utf16().chain([0]).collect();
            let _ = RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN_KEY,
                RUN_VALUE,
                REG_SZ.0,
                Some(cmd.as_ptr() as *const _),
                (cmd.len() * 2) as u32,
            );
        } else {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE);
        }
    }
}

// -------------------------------------------------------- native flyout --

/// Windows 11 draws its volume/brightness flyout in a small XAML host window
/// owned by Explorer. Making it fully transparent hides the flyout without
/// touching Explorer otherwise; restoring flips it back.
pub fn set_flyout_hidden(hide: bool) {
    unsafe {
        let Some(tray) = explorer_tray() else { return };
        let mut explorer = 0u32;
        GetWindowThreadProcessId(tray, Some(&mut explorer));
        let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let mut after: Option<HWND> = None;
        while let Ok(h) = FindWindowExW(None, after, w!("XamlExplorerHostIslandWindow"), PCWSTR::null()) {
            after = Some(h);
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, Some(&mut pid));
            let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
            let mut r = RECT::default();
            let small = GetWindowRect(h, &mut r).is_ok() && (r.right - r.left) < sw / 2 && (r.bottom - r.top) < sh / 2;
            if pid != explorer || ex & WS_EX_NOACTIVATE.0 == 0 || !small {
                continue;
            }
            let mut alpha = 255u8;
            let hidden = ex & WS_EX_LAYERED.0 != 0
                && GetLayeredWindowAttributes(h, None, Some(&mut alpha), None).is_ok()
                && alpha == 0;
            if hide && !hidden {
                SetWindowLongW(h, GWL_EXSTYLE, (ex | WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0) as i32);
                let _ = SetLayeredWindowAttributes(h, COLORREF(0), 0, LWA_ALPHA);
            } else if !hide && hidden {
                let _ = SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA);
                SetWindowLongW(h, GWL_EXSTYLE, (ex & !(WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0)) as i32);
            }
        }
    }
}

// --------------------------------------------------------------- taskbar --

/// Explorer's taskbars, main one first (Cascade's own hidden tray window,
/// which shares the class name, is skipped).
fn taskbars() -> Vec<HWND> {
    let mut out = Vec::new();
    unsafe {
        let own = windows::Win32::System::Threading::GetCurrentProcessId();
        let mut after: Option<HWND> = None;
        while let Ok(h) = FindWindowExW(None, after, w!("Shell_TrayWnd"), PCWSTR::null()) {
            after = Some(h);
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, Some(&mut pid));
            if pid != own {
                out.push(h);
                break;
            }
        }
        let mut after: Option<HWND> = None;
        while let Ok(h) = FindWindowExW(None, after, w!("Shell_SecondaryTrayWnd"), PCWSTR::null()) {
            after = Some(h);
            out.push(h);
        }
    }
    out
}

/// Explorer's main taskbar window.
pub fn explorer_tray() -> Option<HWND> {
    taskbars().first().copied().filter(|h| unsafe { class_is(*h, "Shell_TrayWnd") })
}

unsafe fn class_is(h: HWND, name: &str) -> bool {
    let mut class = [0u16; 32];
    let n = GetClassNameW(h, &mut class) as usize;
    String::from_utf16_lossy(&class[..n]) == name
}

/// The desktop itself (what Show desktop, Win+D, puts in front).
pub fn is_desktop(hwnd: HWND) -> bool {
    crate::shellmode::desktop() == Some(hwnd)
        || unsafe { hwnd == GetShellWindow() || class_is(hwnd, "Progman") || class_is(hwnd, "WorkerW") }
}

pub fn is_taskbar(hwnd: HWND) -> bool {
    taskbars().contains(&hwnd)
}

fn taskbar_marker() -> std::path::PathBuf {
    crate::config::dir().join("taskbar-hidden")
}

fn set_taskbar_state(state: u32) {
    let Some(&tray) = taskbars().first() else { return };
    let mut abd = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: tray,
        lParam: LPARAM(state as isize),
        ..Default::default()
    };
    unsafe { SHAppBarMessage(ABM_SETSTATE, &mut abd) };
}

/// Hides the Windows taskbar. Its auto-hide setting is switched on so the
/// screen space is given back; the original setting is saved to a marker
/// file so it is restored even after a crash.
pub fn hide_taskbar() {
    if taskbars().is_empty() {
        // Explorer isn't up yet: there's nothing to hide, and its setting
        // can't be read. Cascade hides it once it's made (TaskbarCreated).
        return;
    }
    let marker = taskbar_marker();
    if !marker.exists() {
        let mut abd = APPBARDATA { cbSize: std::mem::size_of::<APPBARDATA>() as u32, ..Default::default() };
        let state = unsafe { SHAppBarMessage(ABM_GETSTATE, &mut abd) } as u32;
        let _ = std::fs::create_dir_all(crate::config::dir());
        let _ = std::fs::write(&marker, state.to_string());
    }
    set_taskbar_state(ABS_AUTOHIDE);
    reassert_taskbar_hidden();
}

/// Explorer re-shows the taskbar now and then (Start menu, explorer restart).
pub fn reassert_taskbar_hidden() {
    for t in taskbars() {
        unsafe {
            if IsWindowVisible(t).as_bool() {
                let _ = ShowWindow(t, SW_HIDE);
            }
        }
    }
}

// -------------------------------------------------- Start / hidden icons --

/// Presses and releases keys: (virtual key, up).
fn send_keys(keys: &[(u16, bool)]) {
    let inputs: Vec<INPUT> = keys
        .iter()
        .map(|&(vk, up)| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(vk),
                    wScan: 0,
                    dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        })
        .collect();
    unsafe {
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

const VK_CONTROL: u16 = 0x11;
const VK_ESCAPE: u16 = 0x1B;

/// Whether `hwnd` is the Windows Start menu.
pub fn is_start_menu(hwnd: HWND) -> bool {
    let mut class = [0u16; 64];
    let n = unsafe { GetClassNameW(hwnd, &mut class) } as usize;
    if String::from_utf16_lossy(&class[..n]) != "Windows.UI.Core.CoreWindow" {
        return false;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    crate::dock::process_path(pid).is_some_and(|p| p.to_ascii_lowercase().ends_with("\\startmenuexperiencehost.exe"))
}

/// Whether `hwnd` is one of Windows' own shell flyouts (notification centre,
/// quick settings), which Explorer hosts in ShellExperienceHost.
pub fn is_shell_flyout(hwnd: HWND) -> bool {
    let mut class = [0u16; 64];
    let n = unsafe { GetClassNameW(hwnd, &mut class) } as usize;
    if String::from_utf16_lossy(&class[..n]) != "Windows.UI.Core.CoreWindow" {
        return false;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    crate::dock::process_path(pid).is_some_and(|p| p.to_ascii_lowercase().ends_with("\\shellexperiencehost.exe"))
}

/// Closes the real Windows Start menu if it is in front (Esc).
pub fn close_start_menu() {
    send_keys(&[(VK_ESCAPE, false), (VK_ESCAPE, true)]);
}

/// Pastes into the window in front (Ctrl+V).
pub fn paste() {
    const VK_V: u16 = 0x56;
    send_keys(&[(VK_CONTROL, false), (VK_V, false), (VK_V, true), (VK_CONTROL, true)]);
}

/// Opens the real Windows Start menu (Ctrl+Esc).
pub fn open_start_menu() {
    send_keys(&[(VK_CONTROL, false), (VK_ESCAPE, false), (VK_ESCAPE, true), (VK_CONTROL, true)]);
}

/// Restores the taskbar if Cascade hid it (now or in a run that crashed).
pub fn restore_taskbar() {
    let marker = taskbar_marker();
    let Ok(text) = std::fs::read_to_string(&marker) else { return };
    set_taskbar_state(text.trim().parse().unwrap_or(ABS_ALWAYSONTOP));
    for t in taskbars() {
        unsafe {
            // Undo a hidden-icons peek cut short by a crash.
            let ex = GetWindowLongW(t, GWL_EXSTYLE) as u32;
            if ex & WS_EX_TRANSPARENT.0 != 0 {
                let _ = SetLayeredWindowAttributes(t, COLORREF(0), 255, LWA_ALPHA);
                SetWindowLongW(t, GWL_EXSTYLE, (ex & !(WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0)) as i32);
            }
            let _ = ShowWindow(t, SW_SHOWNA);
        }
    }
    let _ = std::fs::remove_file(marker);
}

pub fn work_area() -> RECT {
    let mut r = RECT::default();
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut r as *mut _ as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    r
}

/// The work area of the screen at `monitor` (the screen less taskbars).
pub fn work_area_of(monitor: RECT) -> RECT {
    unsafe {
        let mon = MonitorFromRect(&monitor, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(mon, &mut mi).as_bool() {
            mi.rcWork
        } else {
            monitor
        }
    }
}

// ------------------------------------------------------------------ menu --

#[derive(Clone, Copy, PartialEq)]
pub enum MenuCmd {
    None,
    Notch,
    Dock,
    DockAutohide,
    HideTaskbar,
    Autostart,
    /// Move Start with Windows from the late startup list to the sign-in task.
    AutostartSooner,
    Flyout,
    OpenConfig,
    Reload,
    Update,
    Settings,
    Launcher,
    Restart,
    FullRestart,
    Quit,
    /// Turn this scene on or off (see `scenes`).
    Scene(u32),
}

pub struct MenuState {
    pub update_label: String,
    /// What was right-clicked has settings of its own (a notch button, say):
    /// their name, and Settings… opens them.
    pub settings_of: Option<&'static str>,
    pub notch: bool,
    pub dock: bool,
    pub dock_autohide: bool,
    pub hide_taskbar: bool,
    pub hide_taskbar_allowed: bool,
    pub autostart: bool,
    /// Starting with Windows the late way (see `autostart_late`).
    pub autostart_late: bool,
    pub flyout_hidden: bool,
    /// Cascade is the shell (see `shellmode`): Quit hands over to Explorer.
    pub shell: bool,
    /// The scenes: id, name, on.
    pub scenes: Vec<(u32, String, bool)>,
}

fn check(on: bool) -> MENU_ITEM_FLAGS {
    if on {
        MF_STRING | MF_CHECKED
    } else {
        MF_STRING
    }
}

/// Starts another copy of Cascade, which waits for this one to exit (as after
/// an update) and brings the admin key helper up afresh. False if it couldn't.
pub fn spawn_restart() -> bool {
    crate::shellmode::set_intent(crate::shellmode::Intent::Restart);
    std::env::current_exe().is_ok_and(|exe| std::process::Command::new(exe).arg("--updated").spawn().is_ok())
}

/// A full restart: puts the Windows taskbar back, stops the admin key helper,
/// then has a command prompt of its own (it outlives Cascade) wait a moment,
/// end every Cascade process that is left, hung or not, and start a new one.
/// False if that couldn't be set going.
pub fn spawn_full_restart() -> bool {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let Ok(exe) = std::env::current_exe() else { return false };
    let Some(name) = exe.file_name().map(|n| n.to_string_lossy().into_owned()) else { return false };
    restore_taskbar();
    crate::helper::stop();
    // In shell mode the guard is ended too (it's the same program), so it's
    // the guard that's started again: it brings Cascade up.
    let arg = if crate::shellmode::active() { "--shell" } else { "--updated" };
    let script = format!(
        "ping -n 3 127.0.0.1 >nul & taskkill /F /IM \"{name}\" >nul 2>&1 & ping -n 2 127.0.0.1 >nul & start \"\" \"{}\" {arg}",
        exe.display()
    );
    let started = std::process::Command::new("cmd.exe")
        .raw_arg(format!("/C \"{script}\""))
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .is_ok();
    if started {
        // This copy is ended, not closed: a wallpaper app's window has to be out of it by then.
        crate::shellmode::park_guests();
    }
    started
}

/// Shows `menu` at the cursor and returns the chosen item id (0 = none).
fn track(hwnd: HWND, menu: HMENU) -> usize {
    unsafe {
        // Cascade's own menu, built from this one.
        let id = crate::menu::track(hwnd, menu, crate::menu::Place::Cursor);
        let _ = DestroyMenu(menu);
        id
    }
}

pub fn show_menu(hwnd: HWND, state: MenuState) -> MenuCmd {
    /// The scenes' items, from this id.
    const SCENES: usize = 100;
    const IDS: [MenuCmd; 16] = [
        MenuCmd::None,
        MenuCmd::Notch,
        MenuCmd::Dock,
        MenuCmd::DockAutohide,
        MenuCmd::HideTaskbar,
        MenuCmd::Autostart,
        MenuCmd::Flyout,
        MenuCmd::OpenConfig,
        MenuCmd::Reload,
        MenuCmd::Quit,
        MenuCmd::Update,
        MenuCmd::Settings,
        MenuCmd::Launcher,
        MenuCmd::AutostartSooner,
        MenuCmd::Restart,
        MenuCmd::FullRestart,
    ];
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return MenuCmd::None };
        let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, w!("Cascade"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let settings = match state.settings_of {
            Some(name) => format!("{name} settings\u{2026}"),
            None => "Settings\u{2026}".to_string(),
        };
        let _ = AppendMenuW(menu, MF_STRING, 11, &HSTRING::from(settings));
        let _ = AppendMenuW(menu, MF_STRING, 12, w!("Open Start menu"));
        if !state.scenes.is_empty() {
            if let Ok(sub) = CreatePopupMenu() {
                for (i, (_, name, on)) in state.scenes.iter().enumerate() {
                    let name = HSTRING::from(name.replace('&', "&&"));
                    let _ = AppendMenuW(sub, check(*on), SCENES + i, &name);
                }
                // The menu owns it from here.
                let _ = AppendMenuW(menu, MF_STRING | MF_POPUP, sub.0 as usize, w!("Scenes"));
            }
        }
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, check(state.notch), 1, w!("Show notch"));
        let _ = AppendMenuW(menu, check(state.dock), 2, w!("Show taskbar"));
        let flags = if state.dock { check(state.dock_autohide) } else { check(state.dock_autohide) | MF_GRAYED };
        let _ = AppendMenuW(menu, flags, 3, w!("Auto-hide taskbar"));
        // As the shell there's no Windows taskbar or flyout to hide, and Windows starts Cascade itself.
        if !state.shell {
            let flags = if state.hide_taskbar_allowed {
                check(state.hide_taskbar)
            } else {
                check(state.hide_taskbar) | MF_GRAYED
            };
            let _ = AppendMenuW(menu, flags, 4, w!("Replace the Windows taskbar"));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, check(state.autostart), 5, w!("Start with Windows"));
            if state.autostart_late {
                let _ = AppendMenuW(menu, MF_STRING, 13, w!("Start with Windows sooner\u{2026}"));
            }
            let _ = AppendMenuW(menu, check(state.flyout_hidden), 6, w!("Hide Windows volume flyout"));
        }
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, 7, w!("Open config file"));
        let _ = AppendMenuW(menu, MF_STRING, 8, w!("Reload config"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, 10, &HSTRING::from(state.update_label.as_str()));
        let _ = AppendMenuW(menu, MF_STRING, 14, w!("Restart Cascade"));
        let _ = AppendMenuW(menu, MF_STRING, 15, w!("Full restart (force)"));
        let quit = if state.shell { w!("Quit to Explorer") } else { w!("Quit Cascade") };
        let _ = AppendMenuW(menu, MF_STRING, 9, quit);
        let id = track(hwnd, menu);
        if let Some((scene, ..)) = id.checked_sub(SCENES).and_then(|i| state.scenes.get(i)) {
            return MenuCmd::Scene(*scene);
        }
        IDS.get(id).copied().unwrap_or(MenuCmd::None)
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum AppCmd {
    None,
    NewWindow,
    TogglePin,
    CloseAll,
    ForceClose,
    RunAsAdmin,
}

/// Right-click menu for a dock icon.
pub fn show_app_menu(hwnd: HWND, name: &str, pinned: bool, windows: usize) -> AppCmd {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return AppCmd::None };
        let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, &HSTRING::from(name));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, 1, w!("New window"));
        let _ = AppendMenuW(menu, MF_STRING, 2, if pinned { w!("Unpin from taskbar") } else { w!("Pin to taskbar") });
        let _ = AppendMenuW(menu, MF_STRING, 5, w!("Run as administrator"));
        if windows > 0 {
            let label = if windows == 1 { "Close window".to_string() } else { format!("Close {windows} windows") };
            let _ = AppendMenuW(menu, MF_STRING, 3, &HSTRING::from(label));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, 4, w!("Force close (End task)"));
        }
        match track(hwnd, menu) {
            1 => AppCmd::NewWindow,
            2 => AppCmd::TogglePin,
            3 => AppCmd::CloseAll,
            4 => AppCmd::ForceClose,
            5 => AppCmd::RunAsAdmin,
            _ => AppCmd::None,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum PinCmd {
    None,
    Open,
    TogglePin,
    RunAsAdmin,
    OpenLocation,
    CopyPath,
    Properties,
    Uninstall,
}

/// What an app in the launcher can do (the right-click menu shows only these).
pub struct PinMenu {
    pub pinned: bool,
    /// Windows' programs: run as administrator, uninstall.
    pub admin: bool,
    pub uninstall: bool,
    /// The program's file is known: Open file location, Copy path, Properties.
    pub file: bool,
}

/// Right-click menu for an app in the launcher.
pub fn show_pin_menu(hwnd: HWND, m: &PinMenu) -> PinCmd {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return PinCmd::None };
        let sep = || {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        };
        let _ = AppendMenuW(menu, MF_STRING, 1, w!("Open"));
        if m.admin {
            let _ = AppendMenuW(menu, MF_STRING, 3, w!("Run as administrator"));
        }
        sep();
        let _ = AppendMenuW(menu, MF_STRING, 2, if m.pinned { w!("Unpin from taskbar") } else { w!("Pin to taskbar") });
        if m.file {
            let _ = AppendMenuW(menu, MF_STRING, 4, w!("Open file location"));
            let _ = AppendMenuW(menu, MF_STRING, 5, w!("Copy path"));
        }
        if m.uninstall {
            sep();
            let _ = AppendMenuW(menu, MF_STRING, 7, w!("Uninstall"));
        }
        if m.file {
            sep();
            let _ = AppendMenuW(menu, MF_STRING, 6, w!("Properties"));
        }
        match track(hwnd, menu) {
            1 => PinCmd::Open,
            2 => PinCmd::TogglePin,
            3 => PinCmd::RunAsAdmin,
            4 => PinCmd::OpenLocation,
            5 => PinCmd::CopyPath,
            6 => PinCmd::Properties,
            7 => PinCmd::Uninstall,
            _ => PinCmd::None,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Power {
    Lock,
    Sleep,
    SignOut,
    Restart,
    ShutDown,
}

pub fn power(action: Power) {
    unsafe {
        match action {
            Power::Lock => {
                // Cascade's lock comes up first, then it has Windows lock (see `intro`).
                if !crate::intro::lock() {
                    let _ = windows::Win32::System::Shutdown::LockWorkStation();
                }
            }
            Power::Sleep => {
                // Not on the calling (UI) thread: SetSuspendState only returns
                // after the PC wakes, and a thread stuck in it can't hear
                // Windows' "going to sleep" (WM_POWERBROADCAST) in time, so
                // packages (the Desk dashboard's phone) were never told.
                std::thread::spawn(|| {
                    let _ = windows::Win32::System::Power::SetSuspendState(false, false, false);
                });
            }
            Power::SignOut => run("shutdown.exe", "/l"),
            Power::Restart => run("shutdown.exe", "/r /t 0"),
            Power::ShutDown => run("shutdown.exe", "/s /t 0"),
        }
    }
}

/// Runs a program with arguments, without a console window.
pub fn run(file: &str, args: &str) {
    unsafe {
        let _ = ShellExecuteW(None, w!("open"), &HSTRING::from(file), &HSTRING::from(args), None, SW_HIDE);
    }
}

// -------------------------------------------------------------- shortcuts --

pub(crate) fn create_link(
    path: &std::path::Path,
    target: &std::path::Path,
    args: &str,
    desc: &str,
) -> windows::core::Result<()> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(target.as_os_str()))?;
        link.SetArguments(&HSTRING::from(args))?;
        link.SetDescription(&HSTRING::from(desc))?;
        link.SetIconLocation(&HSTRING::from(target.as_os_str()), 0)?;
        let file: IPersistFile = link.cast()?;
        file.Save(&HSTRING::from(path.as_os_str()), true)
    }
}

/// Puts "Cascade" and "Cascade Settings" in the Start menu (refreshed every
/// start, so they follow the exe if it moves).
pub fn ensure_shortcuts() {
    std::thread::spawn(|| unsafe {
        let _ =
            windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
        let (Some(appdata), Ok(exe)) = (std::env::var_os("APPDATA"), std::env::current_exe()) else { return };
        let dir = std::path::PathBuf::from(appdata).join("Microsoft\\Windows\\Start Menu\\Programs");
        let _ = create_link(&dir.join("Cascade.lnk"), &exe, "", "Cascade notch, taskbar and Start menu");
        let _ = create_link(&dir.join("Cascade Settings.lnk"), &exe, "--settings", "Cascade settings");
        // After an update the shell may still show the old icon: have it reload.
        if std::env::args().any(|a| a == "--updated") {
            SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
        }
    });
}

/// Asks an already-running Cascade to open its settings.
pub fn signal_running_instance() {
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        if let Some(h) = crate::helper::main_window() {
            let _ = PostMessageW(Some(h), msg::OPEN_SETTINGS, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn open(target: &str) {
    open_from(None, target);
}

/// `open`, for a window that asked: without Explorer, a file nothing is set
/// to open gets Cascade's "Open with" over that window (see `openwith`).
pub fn open_from(owner: Option<HWND>, target: &str) {
    // One of Cascade's own apps, as the taskbar knows it.
    if let Some((_, flag, _)) = target.strip_prefix("cascade-app:").and_then(crate::appwin::own_app) {
        crate::appwin::launch(&[flag]);
        return;
    }
    // A file from a window of ours: opened on a thread of its own with that
    // window as its owner.
    if let Some(o) = owner.filter(|_| std::path::Path::new(target).is_file()) {
        if crate::shellmode::open_in_cascade(target) {
            return;
        }
        if crate::openwith::wanted() && crate::openwith::unassociated(target) {
            crate::openwith::pick(Some(o), target);
            return;
        }
        let (target, o) = (target.to_string(), o.0 as isize);
        std::thread::spawn(move || unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            );
            let _ = ShellExecuteW(
                Some(HWND(o as *mut _)),
                w!("open"),
                &HSTRING::from(target.as_str()),
                None,
                None,
                SW_SHOWNORMAL,
            );
            std::thread::sleep(std::time::Duration::from_secs(5));
        });
        return;
    }
    if crate::shellmode::active() {
        crate::shellmode::open(target, false);
        return;
    }
    // Folders Cascade opens go to its Files (and pictures to its viewer) when set to.
    if crate::shellmode::is_bare_explorer(target) && crate::config::Config::load().file_manager == "cascade" {
        crate::appwin::launch(&["--files"]);
        return;
    }
    if crate::shellmode::open_in_cascade(target) {
        return;
    }
    unsafe {
        let _ = ShellExecuteW(owner, w!("open"), &HSTRING::from(target), None, None, SW_SHOWNORMAL);
    }
}

/// Opens `target` here and now (`open` hands it to shell mode first, when that's on).
pub(crate) fn open_direct(target: &str) {
    unsafe {
        let _ = ShellExecuteW(None, w!("open"), &HSTRING::from(target), None, None, SW_SHOWNORMAL);
    }
}

/// The screenshot just taken, if there is one: the newest picture in the
/// Snipping Tool's own temporary folder or in Pictures\\Screenshots, from the
/// last ten minutes. A notification in the list can't be activated from
/// outside (its "open this snip" belongs to Windows), so a click on the
/// Snipping Tool's opens the picture itself in the Snipping Tool.
pub fn recent_screenshot() -> Option<std::path::PathBuf> {
    use std::time::{Duration, SystemTime};
    let local = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from);
    let profile = std::env::var_os("USERPROFILE").map(std::path::PathBuf::from);
    let mut dirs = Vec::new();
    if let Some(l) = local {
        let temp = l.join("Packages").join("Microsoft.ScreenSketch_8wekyb3d8bbwe").join("TempState");
        dirs.push(temp.join("Snipped"));
        dirs.push(temp);
    }
    if let Some(p) = profile {
        dirs.push(p.join("Pictures").join("Screenshots"));
    }
    let newest = dirs
        .iter()
        .filter_map(|d| std::fs::read_dir(d).ok())
        .flatten()
        .flatten()
        .filter(|e| {
            let name = e.file_name().to_string_lossy().to_lowercase();
            name.ends_with(".png") || name.ends_with(".jpg") || name.ends_with(".jpeg")
        })
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .max_by_key(|(t, _)| *t)?;
    let age = SystemTime::now().duration_since(newest.0).unwrap_or(Duration::MAX);
    (age < Duration::from_secs(600)).then_some(newest.1)
}

/// `text` as a piece of a URI: everything but letters, digits and `-_.~` is %-escaped.
pub fn uri_escape(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Starts an app as administrator (Windows asks first): an .exe path, or a
/// `shell:AppsFolder\<id>` entry, which is run through its own "runas" verb.
/// Store apps have none, so those start as usual.
pub fn open_as_admin(target: &str) {
    if crate::shellmode::active() {
        crate::shellmode::open(target, true);
        return;
    }
    // Windows' permission prompt waits for an answer: not on the window thread.
    let target = target.to_string();
    off_thread(move || open_as_admin_direct(&target));
}

/// `open_as_admin`, here and now.
pub(crate) fn open_as_admin_direct(target: &str) {
    if !target.starts_with("shell:") {
        launch(target, "", true);
        return;
    }
    unsafe {
        let item: windows::core::Result<IShellItem> = SHCreateItemFromParsingName(&HSTRING::from(target), None);
        if let Ok(pidl) = item.and_then(|item| SHGetIDListFromObject(&item)) {
            let mut info = SHELLEXECUTEINFOW {
                cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
                fMask: SEE_MASK_INVOKEIDLIST,
                lpVerb: w!("runas"),
                lpIDList: pidl as *mut _,
                nShow: SW_SHOWNORMAL.0,
                ..Default::default()
            };
            let result = ShellExecuteExW(&mut info);
            CoTaskMemFree(Some(pidl as *const _));
            match result {
                Ok(()) => return,
                // The admin prompt was turned down: that's the answer.
                Err(e) if e.code().0 as u32 & 0xFFFF == 1223 => return,
                Err(_) => {}
            }
        }
    }
    open_direct(target);
}

/// Starts `file` with `args` as administrator, on a thread of its own:
/// Windows' permission prompt waits for an answer, and the taskbar mustn't.
pub fn launch_admin(file: &str, args: &str) {
    let (file, args) = (file.to_string(), args.to_string());
    off_thread(move || {
        let ok = launch(&file, &args, true);
        crate::config::log(&format!("started {file} as administrator: {ok}"));
    });
}

/// Starts `file` with `args`, as admin if `admin` (Windows asks first).
/// False only if there's no such program, so the caller can try another.
pub fn launch(file: &str, args: &str, admin: bool) -> bool {
    let verb = if admin { w!("runas") } else { w!("open") };
    let r = unsafe { ShellExecuteW(None, verb, &HSTRING::from(file), &HSTRING::from(args), None, SW_SHOWNORMAL) };
    // At most 32 is an error; 2 and 3 are "not found" (a cancelled admin
    // prompt counts as found, so it isn't asked for twice).
    let code = r.0 as isize;
    code > 32 || !(code == 2 || code == 3)
}

/// Presses Win+`vk` for Windows (Win+D shows the desktop, Win+S search).
pub fn win_combo(vk: u16) {
    let key = |vk: u16, up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) }
                    | if vk == VK_LWIN.0 { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) },
                ..Default::default()
            },
        },
    };
    let inputs = [key(VK_LWIN.0, false), key(vk, false), key(vk, true), key(VK_LWIN.0, true)];
    unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
}

pub fn open_file(path: &std::path::Path) {
    open_file_from(None, path);
}

/// Opens a file from `owner`'s window; without Explorer, a file nothing is
/// set to open gets Cascade's "Open with" over it (see `openwith`).
pub fn open_file_from(owner: Option<HWND>, path: &std::path::Path) {
    let text = path.to_string_lossy();
    if crate::openwith::wanted() && crate::openwith::unassociated(&text) {
        crate::openwith::pick(owner, &text);
        return;
    }
    unsafe {
        let _ = ShellExecuteW(owner, w!("open"), &HSTRING::from(path.as_os_str()), None, None, SW_SHOWNORMAL);
    }
}

/// Runs `f` on a thread of its own with COM ready for windows (Open boxes,
/// shell menus): anything that loads the shell or waits on other programs
/// stays off Cascade's window thread, so the taskbar never stalls with it.
pub fn off_thread(f: impl FnOnce() + Send + 'static) {
    std::thread::spawn(move || unsafe {
        // OLE, not only COM: the clipboard and drag and drop need it.
        let _ = windows::Win32::System::Ole::OleInitialize(None);
        f();
        pump_while_windows();
        windows::Win32::System::Ole::OleUninitialize();
    });
}

/// Some shell commands open a window on the thread that asked and return at
/// once (a properties box, an extension's dialog): keep it alive, handling
/// its messages, until the thread has no windows left, as Explorer's threads do.
fn pump_while_windows() {
    use windows::core::BOOL;
    use windows::Win32::System::Threading::GetCurrentThreadId;
    unsafe extern "system" fn any(h: HWND, found: LPARAM) -> BOOL {
        if IsWindowVisible(h).as_bool() {
            *(found.0 as *mut bool) = true;
            return BOOL(0);
        }
        BOOL(1)
    }
    let has_windows = || unsafe {
        let mut found = false;
        let _ = EnumThreadWindows(GetCurrentThreadId(), Some(any), LPARAM(&mut found as *mut bool as isize));
        found
    };
    let mut m = MSG::default();
    while has_windows() {
        unsafe {
            MsgWaitForMultipleObjects(None, false, 500, QS_ALLINPUT);
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
    }
}

/// Windows' Open box: a file of one of `filters` ((name, "*.a;*.b")). None
/// if cancelled. Blocks while it's open, so call it from `off_thread`.
pub fn choose_file(title: &str, filters: &[(&str, &str)]) -> Option<std::path::PathBuf> {
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let names: Vec<(HSTRING, HSTRING)> =
            filters.iter().map(|(n, s)| (HSTRING::from(*n), HSTRING::from(*s))).collect();
        let specs: Vec<COMDLG_FILTERSPEC> = names
            .iter()
            .map(|(n, s)| COMDLG_FILTERSPEC { pszName: PCWSTR(n.as_ptr()), pszSpec: PCWSTR(s.as_ptr()) })
            .collect();
        let _ = dialog.SetFileTypes(&specs);
        let _ = dialog.SetTitle(&HSTRING::from(title));
        if let Ok(options) = dialog.GetOptions() {
            let _ = dialog.SetOptions(options | FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM);
        }
        dialog.Show(None).ok()?;
        let item = dialog.GetResult().ok()?;
        let name = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = name.to_string().ok();
        CoTaskMemFree(Some(name.0 as *const _));
        path.map(std::path::PathBuf::from)
    }
}

/// Windows' folder picker. None if cancelled. Blocks while it's open, so
/// call it from a thread of its own (with COM started there).
pub fn choose_folder(title: &str) -> Option<std::path::PathBuf> {
    unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let _ = dialog.SetTitle(&HSTRING::from(title));
        if let Ok(options) = dialog.GetOptions() {
            let _ = dialog.SetOptions(options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM);
        }
        dialog.Show(None).ok()?;
        let item = dialog.GetResult().ok()?;
        let name = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = name.to_string().ok();
        CoTaskMemFree(Some(name.0 as *const _));
        path.map(std::path::PathBuf::from)
    }
}

/// Puts `text` on the clipboard.
pub fn copy_text(text: &str) {
    use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    const CF_UNICODETEXT: u32 = 13;
    let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
    unsafe {
        if OpenClipboard(None).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        if let Ok(g) = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2) {
            let p = GlobalLock(g) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
                let _ = GlobalUnlock(g);
                let _ = SetClipboardData(CF_UNICODETEXT, Some(HANDLE(g.0)));
            }
        }
        let _ = CloseClipboard();
    }
}

/// Windows' colour picker, starting at `c` (0xRRGGBB). Modal: call it from a
/// thread of its own.
pub fn pick_colour(owner: HWND, c: u32) -> Option<u32> {
    use windows::Win32::UI::Controls::Dialogs::*;
    static CUSTOM: std::sync::Mutex<[u32; 16]> = std::sync::Mutex::new([0x00FFFFFF; 16]);
    let mut custom = CUSTOM.lock().unwrap_or_else(|e| e.into_inner());
    let bgr = |c: u32| ((c & 0xFF) << 16) | (c & 0xFF00) | ((c >> 16) & 0xFF);
    let mut cc = CHOOSECOLORW {
        lStructSize: std::mem::size_of::<CHOOSECOLORW>() as u32,
        hwndOwner: owner,
        rgbResult: windows::Win32::Foundation::COLORREF(bgr(c)),
        lpCustColors: custom.as_mut_ptr() as *mut windows::Win32::Foundation::COLORREF,
        Flags: CC_RGBINIT | CC_FULLOPEN,
        ..Default::default()
    };
    unsafe { ChooseColorW(&mut cc).as_bool() }.then(|| bgr(cc.rgbResult.0))
}
