//! Cascade's Open with menu for other apps too, in place of Windows' box.
//!
//! Cascade's own windows show Cascade's Open with menu (see `openwith`), but
//! other apps ask Windows, and Windows' box comes up in a corner in shell
//! mode (nothing places it without Explorer, and Cascade can't find it to
//! move it). However an app asks (the "openas" verb, opening a file nothing
//! is set to open, "Choose another app" in a menu, `SHOpenWithDialog`),
//! Windows doesn't draw the box itself: it asks one COM class, Windows'
//! "Open with" launcher, which OpenWith.exe serves. Its CLSID is the one
//! Windows' openas verb delegates to (`HKCR\Unknown\shell\openas\command`,
//! DelegateExecute), and the one Windows names as its OpenWithLauncher.
//!
//! So while Cascade is the shell, that class is Cascade's for you: a
//! per-user registration (`HKCU\Software\Classes\CLSID\{...}\LocalServer32`,
//! which COM reads before the machine's) points it at `cascade.exe
//! --open-with-server`. That small process answers both ways Windows talks
//! to the class (`IExecuteCommand` for the verb, `IOpenWithLauncher` for
//! the dialog) with Cascade's menu, over the window that asked, and exits
//! when it's done. Nothing of Windows' is changed, and the registration is
//! removed when Cascade stops being the shell (or, if it's left behind
//! after a crash with Explorer back, by the server itself, which then hands
//! the request to Windows' box).
//!
//! Apps running as administrator don't read per-user registrations, so
//! they still get Windows' box.

// `IOpenWithLauncher::Launch` is named as Windows names it.
#![allow(non_snake_case)]

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::{implement, interface, Interface, Ref, Result, BOOL, GUID, HRESULT, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CLASS_E_NOAGGREGATION, ERROR_CANCELLED, E_FAIL, E_NOINTERFACE, E_NOTIMPL, E_POINTER, HWND, POINT, S_OK,
};
use windows::Win32::System::Com::StructuredStorage::IPropertyBag;
use windows::Win32::System::Com::{
    CLSIDFromString, CoCreateInstance, CoRegisterClassObject, CoRevokeClassObject, CoTaskMemFree, IClassFactory,
    IClassFactory_Impl, CLSCTX_LOCAL_SERVER, REGCLS_MULTIPLEUSE,
};
use windows::Win32::System::Registry::{RegDeleteKeyW, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Shell::{
    IExecuteCommand, IExecuteCommand_Impl, IInitializeCommand, IInitializeCommand_Impl, IObjectWithSelection,
    IObjectWithSelection_Impl, IShellItemArray, ShellExecuteW, SIGDN, SIGDN_DESKTOPABSOLUTEPARSING, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetAncestor, GetForegroundWindow, GetMessageW, GetWindowThreadProcessId, PostQuitMessage,
    SetTimer, TranslateMessage, GA_ROOT, MSG, SW_SHOWNORMAL, WM_TIMER,
};

use crate::config;

/// The flag Windows starts the server with (COM adds "-Embedding").
pub const FLAG: &str = "--open-with-server";

/// Windows' Open with launcher: what the openas verb delegates to, and what
/// OpenWith.exe serves.
const LAUNCHER: &str = "{e44e9428-bdbc-4987-a099-40dc8fd255e7}";

/// Where Windows names its Open with launcher (the same class, as far as is
/// known; any other named there is taken over too).
const OPENWITH_KEY: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\OpenWith";

/// The Open with dialog's own interface, as OpenWith.exe serves it
/// (undocumented; as Chromium calls it to show the box).
#[interface("6A283FE2-ECFA-4599-91C4-E80957137B26")]
unsafe trait IOpenWithLauncher: windows::core::IUnknown {
    fn Launch(&self, parent: HWND, path: PCWSTR, flags: i32) -> HRESULT;
}

/// The classes to stand in for, as registry names ("{...}").
fn classes() -> Vec<String> {
    let mut out = vec![LAUNCHER.to_string()];
    if let Some(named) = crate::winset::reg_text(HKEY_LOCAL_MACHINE, OPENWITH_KEY, "OpenWithLauncher") {
        let named = named.trim().to_string();
        if parse(&named).is_some() && !out.iter().any(|c| c.eq_ignore_ascii_case(&named)) {
            out.push(named);
        }
    }
    out
}

fn parse(clsid: &str) -> Option<GUID> {
    unsafe { CLSIDFromString(&HSTRING::from(clsid)) }.ok()
}

fn server_key(clsid: &str) -> String {
    format!("Software\\Classes\\CLSID\\{clsid}\\LocalServer32")
}

/// What COM is told to start: this exe as the server.
fn command() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    Some(format!("\"{}\" {FLAG}", exe.display()))
}

fn is_ours(value: &str) -> bool {
    value.to_ascii_lowercase().contains(FLAG)
}

// ------------------------------------------------------------ registering --

/// Makes Windows' Open with launcher Cascade's for you (`on`, Cascade is the
/// shell), or gives it back. Only Cascade's own registration is removed.
pub fn stand_in(on: bool) {
    for clsid in classes() {
        let key = server_key(&clsid);
        let now = crate::winset::reg_text(HKEY_CURRENT_USER, &key, "");
        if on {
            let Some(want) = command() else { continue };
            if now.as_deref() == Some(want.as_str()) {
                continue;
            }
            // Someone else's registration isn't Cascade's to replace.
            if now.as_deref().is_some_and(|v| !v.trim().is_empty() && !is_ours(v)) {
                config::log(&format!("open with: {clsid} is registered for you by something else; left alone"));
                continue;
            }
            let ok = crate::winset::set_reg_text(HKEY_CURRENT_USER, &key, "", &want);
            config::log(&format!("open with: other apps' Open with is Cascade's ({clsid}): {ok}"));
        } else if now.as_deref().is_some_and(is_ours) {
            unsafe {
                let _ = RegDeleteKeyW(HKEY_CURRENT_USER, &HSTRING::from(key.as_str()));
                // The class's own key too, if Cascade's was all there was in it.
                let parent = key.trim_end_matches("\\LocalServer32");
                let _ = RegDeleteKeyW(HKEY_CURRENT_USER, &HSTRING::from(parent));
            }
            config::log(&format!("open with: other apps' Open with is Windows' again ({clsid})"));
        }
    }
}

// ----------------------------------------------------------------- server --

/// Objects handed out and not yet let go.
static LIVE: AtomicUsize = AtomicUsize::new(0);
/// Menus still up (`Execute` shows its menu on a thread of its own).
static SHOWING: AtomicUsize = AtomicUsize::new(0);
/// An object was handed out since the server started.
static USED: AtomicBool = AtomicBool::new(false);
/// The server's class registrations (to take back when handing over to Windows).
static COOKIES: Mutex<Vec<u32>> = Mutex::new(Vec::new());
/// Asking Windows' own launcher (so a call that comes back here is refused).
static HANDING_BACK: AtomicBool = AtomicBool::new(false);

/// `cascade.exe --open-with-server`, started by COM: serves Windows' Open
/// with launcher class until whatever asked is done with it.
pub fn serve() {
    unsafe {
        let _ = windows::Win32::System::Ole::OleInitialize(None);
    }
    let factory: IClassFactory = Factory.into();
    let mut registered = 0;
    for clsid in classes() {
        let Some(guid) = parse(&clsid) else { continue };
        match unsafe { CoRegisterClassObject(&guid, &factory, CLSCTX_LOCAL_SERVER, REGCLS_MULTIPLEUSE) } {
            Ok(cookie) => {
                COOKIES.lock().unwrap_or_else(|e| e.into_inner()).push(cookie);
                registered += 1;
            }
            Err(e) => config::log(&format!("open with: couldn't serve {clsid}: {e:?}")),
        }
    }
    if registered > 0 {
        pump();
    }
    revoke();
    unsafe { windows::Win32::System::Ole::OleUninitialize() };
}

/// Runs until the work is done: everything handed out is let go and no menu
/// is up (or nothing asked at all within a while).
fn pump() {
    let started = Instant::now();
    let mut idle_since: Option<Instant> = None;
    unsafe {
        SetTimer(None, 0, 250, None);
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).0 > 0 {
            if m.message == WM_TIMER && m.hwnd.is_invalid() {
                let busy = LIVE.load(Ordering::Acquire) > 0 || SHOWING.load(Ordering::Acquire) > 0;
                let used = USED.load(Ordering::Acquire);
                idle_since = if busy || !used { None } else { idle_since.or(Some(Instant::now())) };
                // A moment's grace: the same app often asks again straight after.
                let done = idle_since.is_some_and(|t| t.elapsed() > Duration::from_secs(2));
                let unused = !used && started.elapsed() > Duration::from_secs(30);
                if done || unused {
                    PostQuitMessage(0);
                }
                continue;
            }
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
}

fn revoke() {
    for cookie in COOKIES.lock().unwrap_or_else(|e| e.into_inner()).drain(..) {
        unsafe {
            let _ = CoRevokeClassObject(cookie);
        }
    }
}

#[implement(IClassFactory)]
struct Factory;

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(
        &self,
        outer: Ref<windows::core::IUnknown>,
        riid: *const GUID,
        out: *mut *mut core::ffi::c_void,
    ) -> Result<()> {
        if out.is_null() || riid.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe { *out = std::ptr::null_mut() };
        if outer.is_some() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        let unknown: windows::core::IUnknown = Picker::new().into();
        unsafe { unknown.query(riid, out).ok() }
    }

    fn LockServer(&self, lock: BOOL) -> Result<()> {
        if lock.as_bool() {
            LIVE.fetch_add(1, Ordering::AcqRel);
        } else {
            LIVE.fetch_sub(1, Ordering::AcqRel);
        }
        Ok(())
    }
}

/// One request from an app: the dialog's (`Launch`) or the verb's
/// (`SetSelection`, then `Execute`).
#[implement(IOpenWithLauncher, IExecuteCommand, IObjectWithSelection, IInitializeCommand)]
struct Picker {
    /// The verb Windows is running ("openas", "open", ...).
    verb: Mutex<String>,
    /// The file(s) it's for.
    paths: Mutex<Vec<String>>,
}

impl Picker {
    fn new() -> Self {
        LIVE.fetch_add(1, Ordering::AcqRel);
        USED.store(true, Ordering::Release);
        Self { verb: Mutex::new(String::new()), paths: Mutex::new(Vec::new()) }
    }
}

impl Drop for Picker {
    fn drop(&mut self) {
        LIVE.fetch_sub(1, Ordering::AcqRel);
    }
}

fn wide(p: &PCWSTR) -> String {
    if p.is_null() {
        String::new()
    } else {
        unsafe { p.to_string() }.unwrap_or_default()
    }
}

/// The path of each item (a file system path, or else its parsing name).
fn paths_of(items: &IShellItemArray) -> Vec<String> {
    let mut out = Vec::new();
    let count = unsafe { items.GetCount() }.unwrap_or(0);
    for i in 0..count {
        let Ok(item) = (unsafe { items.GetItemAt(i) }) else { continue };
        let name = |how: SIGDN| unsafe {
            item.GetDisplayName(how).ok().map(|p: PWSTR| {
                let s = p.to_string().unwrap_or_default();
                CoTaskMemFree(Some(p.0 as *const _));
                s
            })
        };
        if let Some(p) = name(SIGDN_FILESYSPATH).or_else(|| name(SIGDN_DESKTOPABSOLUTEPARSING)) {
            if !p.is_empty() {
                out.push(p);
            }
        }
    }
    out
}

impl IOpenWithLauncher_Impl for Picker_Impl {
    unsafe fn Launch(&self, parent: HWND, path: PCWSTR, flags: i32) -> HRESULT {
        let target = wide(&path);
        config::log(&format!("open with: an app asked for Windows' Open with box for {target} (flags {flags:#x})"));
        if HANDING_BACK.load(Ordering::Acquire) {
            return E_FAIL;
        }
        if target.trim().is_empty() {
            return E_FAIL;
        }
        if crate::shellmode::explorer_is_shell() {
            return hand_back_launch(parent, &target, flags);
        }
        let owner = owner_from(Some(parent));
        // The box waits for an answer, so the menu does too.
        SHOWING.fetch_add(1, Ordering::AcqRel);
        let picked = in_front_of(owner, || {
            // A type (".html"): the app to set for it. A file: what to open it with.
            if target.starts_with('.') && !std::path::Path::new(&target).exists() {
                crate::openwith::run_for_type(owner, &target)
            } else {
                crate::openwith::run(owner, &target)
            }
        });
        SHOWING.fetch_sub(1, Ordering::AcqRel);
        if picked {
            S_OK
        } else {
            ERROR_CANCELLED.to_hresult()
        }
    }
}

impl IObjectWithSelection_Impl for Picker_Impl {
    fn SetSelection(&self, items: Ref<IShellItemArray>) -> Result<()> {
        let found = items.ok().map(paths_of).unwrap_or_default();
        *self.paths.lock().unwrap_or_else(|e| e.into_inner()) = found;
        Ok(())
    }

    fn GetSelection(&self, _riid: *const GUID, out: *mut *mut core::ffi::c_void) -> Result<()> {
        if !out.is_null() {
            unsafe { *out = std::ptr::null_mut() };
        }
        Err(E_NOINTERFACE.into())
    }
}

impl IInitializeCommand_Impl for Picker_Impl {
    fn Initialize(&self, name: &PCWSTR, _bag: Ref<IPropertyBag>) -> Result<()> {
        *self.verb.lock().unwrap_or_else(|e| e.into_inner()) = wide(name);
        Ok(())
    }
}

impl IExecuteCommand_Impl for Picker_Impl {
    fn SetKeyState(&self, _: u32) -> Result<()> {
        Ok(())
    }
    fn SetParameters(&self, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn SetPosition(&self, _: &POINT) -> Result<()> {
        Ok(())
    }
    fn SetShowWindow(&self, _: i32) -> Result<()> {
        Ok(())
    }
    fn SetNoShowUI(&self, _: BOOL) -> Result<()> {
        Ok(())
    }
    fn SetDirectory(&self, _: &PCWSTR) -> Result<()> {
        Ok(())
    }

    fn Execute(&self) -> Result<()> {
        let verb = self.verb.lock().unwrap_or_else(|e| e.into_inner()).clone();
        // Windows' openas takes one file at a time.
        let Some(path) = self.paths.lock().unwrap_or_else(|e| e.into_inner()).first().cloned() else {
            return Err(E_NOTIMPL.into());
        };
        config::log(&format!("open with: an app asked Windows to choose an app for {path} (verb {verb:?})"));
        if crate::shellmode::explorer_is_shell() {
            return hand_back_file(&path);
        }
        // Windows also sends "open the file with its own app, from another
        // process" here: for a file that has an app, do just that.
        if verb.eq_ignore_ascii_case("InvokeDefaultVerbInOtherProcess") && !crate::openwith::unassociated(&path) {
            let r = unsafe {
                ShellExecuteW(None, PCWSTR::null(), &HSTRING::from(path.as_str()), None, None, SW_SHOWNORMAL)
            };
            config::log(&format!("open with: opened {path} with its own app ({})", r.0 as isize));
            return Ok(());
        }
        // The verb doesn't wait for the box, so neither does the menu:
        // answer now and show it on a thread of its own.
        let owner = owner_from(None).map(|h| h.0 as isize);
        SHOWING.fetch_add(1, Ordering::AcqRel);
        std::thread::spawn(move || unsafe {
            let _ = windows::Win32::System::Ole::OleInitialize(None);
            let owner = owner.map(|h| HWND(h as *mut _));
            let _ = in_front_of(owner, || crate::openwith::run(owner, &path));
            windows::Win32::System::Ole::OleUninitialize();
            SHOWING.fetch_sub(1, Ordering::AcqRel);
        });
        Ok(())
    }
}

/// The window the menu goes over: the one that asked, else the one in front
/// (the app whose Open with it is), as a top-level window.
fn owner_from(asked: Option<HWND>) -> Option<HWND> {
    let h = asked.filter(|h| !h.is_invalid()).unwrap_or_else(|| unsafe { GetForegroundWindow() });
    if h.is_invalid() {
        return None;
    }
    let root = unsafe { GetAncestor(h, GA_ROOT) };
    Some(if root.is_invalid() { h } else { root })
}

/// Runs `f` (which shows the menu) with this thread's input joined to the
/// app's in front, as Windows' own box is: Windows only lets a window come
/// to the front for the program you're using, and this one was started by
/// COM, not by you.
fn in_front_of<T>(owner: Option<HWND>, f: impl FnOnce() -> T) -> T {
    use windows::Win32::System::Threading::AttachThreadInput;
    let front = owner.unwrap_or_else(|| unsafe { GetForegroundWindow() });
    let theirs = if front.is_invalid() { 0 } else { unsafe { GetWindowThreadProcessId(front, None) } };
    let me = unsafe { GetCurrentThreadId() };
    let joined = theirs != 0 && theirs != me && unsafe { AttachThreadInput(me, theirs, true) }.as_bool();
    let out = f();
    if joined {
        unsafe {
            let _ = AttachThreadInput(me, theirs, false);
        }
    }
    out
}

// --------------------------------------------- Explorer is the shell again --

/// Cascade's registration was left behind with Explorer back as the shell
/// (Cascade ended without tidying up): it's removed, and Windows' box is
/// shown for the file as Windows itself would.
fn hand_back_file(path: &str) -> Result<()> {
    config::log("open with: Explorer is the shell; giving the Open with box back to Windows");
    stand_in(false);
    let system = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    let exe = std::path::Path::new(&system).join("System32").join("OpenWith.exe");
    let mut cmd = std::process::Command::new(exe);
    {
        use std::os::windows::process::CommandExt;
        cmd.raw_arg(format!("\"{path}\""));
    }
    cmd.spawn().map(|_| ()).map_err(|_| E_FAIL.into())
}

/// As `hand_back_file`, for the dialog: Windows' own launcher is asked now
/// that this server no longer stands in for it.
fn hand_back_launch(parent: HWND, target: &str, flags: i32) -> HRESULT {
    config::log("open with: Explorer is the shell; giving the Open with box back to Windows");
    stand_in(false);
    revoke();
    HANDING_BACK.store(true, Ordering::Release);
    let Some(guid) = parse(LAUNCHER) else { return E_FAIL };
    let r = unsafe {
        CoCreateInstance::<_, IOpenWithLauncher>(&guid, None, CLSCTX_LOCAL_SERVER).map(|real| {
            let target = HSTRING::from(target);
            real.Launch(parent, PCWSTR(target.as_ptr()), flags)
        })
    };
    HANDING_BACK.store(false, Ordering::Release);
    match r {
        Ok(hr) => hr,
        Err(e) => e.code(),
    }
}
