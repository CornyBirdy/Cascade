//! Signing in and locking, Cascade's way.
//!
//! **Signing in** (`login_animation`, `login_style`): the moment Cascade
//! starts after you sign in, its parts come in instead of popping up: the
//! taskbar rises out of its edge with its apps popping in one after another,
//! the notch drops in, and the desktop's icons fade up column by column (see
//! `intromath` for the timing). Some styles first put a cover over the
//! desktop that then goes: the wallpaper coming into focus from a blur, or
//! Cascade's lock (the blurred wallpaper with the clock) lifting away, or
//! black fading out. With `login_unlock` the same plays each time you
//! unlock: the cover is made while Windows' lock screen is up (so it's
//! already there when the desktop comes back) and the parts are kept out of
//! sight until then.
//!
//! **Locking** (`lock_animation`): Lock in Start, Win+X or the power menu
//! first brings up Cascade's lock (the blurred wallpaper with the clock in
//! the `lock_clock` style rising into place), and then Windows locks. Once
//! you're back it lifts away. Win+L belongs to Windows and skips it, and
//! Windows' own lock screen always has Windows' own clock. It's only a picture: the
//! PC is locked by Windows, at once, as before. Windows' own lock and
//! sign-in screens run outside the shell (in Winlogon), and Cascade never
//! draws on them or stands in for them.
//!
//! What keeps this from ever getting in the way:
//! - The cover windows are see-through to the pointer (`WS_EX_TRANSPARENT`),
//!   so they can never take a click or a key, even if one stayed up.
//! - Where the parts are is a function of the time since the start, so they
//!   can't be left part way; waiting for a cover is capped (`WAIT_MAX`).
//! - Kept out of sight while locked, the parts come back once the desktop is
//!   the one taking input again, whether or not Windows' unlock message is
//!   heard (a thread checks every half second, and so does every redraw).
//! - The lock comes up and stays for about a second, then Windows locks; if
//!   Windows doesn't lock (a policy forbids it), the cover goes again.
//! - Windows' *Animation effects* off (reduce motion) or `animations = false`
//!   turns all of it off.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::{w, BOOL};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION, HDC, HMONITOR, MONITORINFO,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::config::{self, Config};
use crate::gfx::{Align, Color, Gfx, Layer, Painter};
use crate::intromath::{self, Clock, Part, Pose, Style};

static ON: AtomicBool = AtomicBool::new(false);
static STYLE: AtomicU8 = AtomicU8::new(0);
static UNLOCK: AtomicBool = AtomicBool::new(true);
static LOCK_ON: AtomicBool = AtomicBool::new(false);
static CLOCK: AtomicU8 = AtomicU8::new(0);

/// Bumped to call off whatever cover is up (a newer one, or Cascade closing).
static GEN: AtomicU32 = AtomicU32::new(0);
/// Windows said the session was unlocked (see `on_unlock`).
static UNLOCKED: AtomicBool = AtomicBool::new(false);
/// Cascade's lock is coming up: the lock it causes needs no cover of its own.
static LOCKING: AtomicBool = AtomicBool::new(false);
/// Anything but `Phase::Idle` (read on every frame, without the lock).
static BUSY: AtomicBool = AtomicBool::new(false);

/// The longest the parts wait for a cover to be ready.
const WAIT_MAX: Duration = Duration::from_millis(900);

#[derive(Clone, Copy)]
enum Phase {
    Idle,
    /// Out of sight until the cover is up (or `WAIT_MAX` has passed).
    Waiting {
        since: Instant,
        style: Style,
    },
    /// Out of sight while the session is locked; `checked` is when it was
    /// last made sure that it still is.
    Armed {
        style: Style,
        checked: Instant,
    },
    Running {
        start: Instant,
        style: Style,
    },
}

static PHASE: Mutex<Phase> = Mutex::new(Phase::Idle);

fn phase() -> std::sync::MutexGuard<'static, Phase> {
    PHASE.lock().unwrap_or_else(|e| e.into_inner())
}

fn set_phase(p: Phase) {
    BUSY.store(!matches!(p, Phase::Idle), Ordering::Release);
    *phase() = p;
    // Wake the main window so the parts draw where they are now.
    crate::msg::post(crate::msg::INTRO, 0, 0);
}

fn style() -> Style {
    Style::from_code(STYLE.load(Ordering::Relaxed))
}

fn clock() -> Clock {
    Clock::from_code(CLOCK.load(Ordering::Relaxed))
}

/// Takes the settings: `login_animation`, `login_style`, `login_unlock`,
/// `lock_animation`, `lock_clock` (all off with `animations = false` or
/// Windows' Animation effects off).
pub fn configure(cfg: &Config) {
    let motion = cfg.animations && crate::snapanim::windows_animates();
    let on = cfg.login_animation && motion;
    ON.store(on, Ordering::Relaxed);
    STYLE.store(Style::parse(&cfg.login_style).code(), Ordering::Relaxed);
    UNLOCK.store(cfg.login_unlock, Ordering::Relaxed);
    LOCK_ON.store(cfg.lock_animation && motion, Ordering::Relaxed);
    CLOCK.store(Clock::parse(&cfg.lock_clock).code(), Ordering::Relaxed);
    // Switched off while the parts were held back for an unlock: show them.
    if !on && matches!(*phase(), Phase::Armed { .. } | Phase::Waiting { .. }) {
        set_phase(Phase::Idle);
    }
}

/// Where `part` is now, while something is playing (none otherwise: draw
/// it as usual).
pub fn pose(part: Part) -> Option<Pose> {
    if !BUSY.load(Ordering::Acquire) {
        return None;
    }
    let mut ph = phase();
    match *ph {
        Phase::Idle => None,
        Phase::Waiting { since, style } => {
            if since.elapsed() < WAIT_MAX {
                return Some(Pose::HIDDEN);
            }
            // The cover is late: go without it.
            let start = since + WAIT_MAX;
            *ph = Phase::Running { start, style };
            Some(intromath::pose(style, part, start.elapsed().as_secs_f32()))
        }
        Phase::Armed { style, checked } => {
            if checked.elapsed() < Duration::from_secs(1) {
                return Some(Pose::HIDDEN);
            }
            if locked() {
                *ph = Phase::Armed { style, checked: Instant::now() };
                return Some(Pose::HIDDEN);
            }
            // Unlocked without anyone saying so: come in now.
            let start = Instant::now();
            *ph = Phase::Running { start, style };
            Some(intromath::pose(style, part, 0.0))
        }
        Phase::Running { start, style } => {
            let t = start.elapsed().as_secs_f32();
            if t >= intromath::TOTAL {
                *ph = Phase::Idle;
                BUSY.store(false, Ordering::Release);
                return None;
            }
            Some(intromath::pose(style, part, t))
        }
    }
}

/// Whether the parts are moving (or waiting to), so every frame is drawn.
pub fn animating() -> bool {
    BUSY.load(Ordering::Acquire) && matches!(*phase(), Phase::Waiting { .. } | Phase::Running { .. })
}

/// The parts start coming in now.
fn begin(style: Style) {
    set_phase(Phase::Running { start: Instant::now(), style });
}

/// Whether Windows' secure desktop (the lock or sign-in screen, or a UAC
/// prompt) has the input rather than the user's own desktop.
pub fn locked() -> bool {
    use windows::Win32::System::StationsAndDesktops::{
        CloseDesktop, GetUserObjectInformationW, OpenInputDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS, UOI_NAME,
    };
    unsafe {
        let Ok(desk) = OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS) else {
            // Not allowed to open it: it's Winlogon's.
            return true;
        };
        let mut name = [0u16; 64];
        let mut needed = 0u32;
        let ok = GetUserObjectInformationW(
            HANDLE(desk.0),
            UOI_NAME,
            Some(name.as_mut_ptr() as *mut _),
            std::mem::size_of_val(&name) as u32,
            Some(&mut needed),
        )
        .is_ok();
        let _ = CloseDesktop(desk);
        let n = name.iter().position(|&c| c == 0).unwrap_or(name.len());
        ok && !String::from_utf16_lossy(&name[..n]).eq_ignore_ascii_case("Default")
    }
}

/// How long ago this session was signed in to (seconds), if Windows says.
fn signed_in_ago() -> Option<i64> {
    use windows::Win32::System::RemoteDesktop::{
        WTSFreeMemory, WTSQuerySessionInformationW, WTSSessionInfo, WTSINFOW, WTS_CURRENT_SESSION,
    };
    use windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
    unsafe {
        let mut buf = windows::core::PWSTR::null();
        let mut bytes = 0u32;
        WTSQuerySessionInformationW(None, WTS_CURRENT_SESSION, WTSSessionInfo, &mut buf, &mut bytes).ok()?;
        let logon = if (bytes as usize) >= std::mem::size_of::<WTSINFOW>() {
            (*(buf.0 as *const WTSINFOW)).LogonTime
        } else {
            0
        };
        WTSFreeMemory(buf.0 as *mut _);
        if logon <= 0 {
            return None;
        }
        let now = GetSystemTimeAsFileTime();
        let now = ((now.dwHighDateTime as i64) << 32) | now.dwLowDateTime as i64;
        Some((now - logon) / 10_000_000)
    }
}

/// Cascade has just started: plays the sign-in animation if this is the
/// start of the session (not a restart, an update or Settings opening).
pub fn play_login() {
    if !ON.load(Ordering::Relaxed) {
        return;
    }
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--updated" || a == "--settings") {
        return;
    }
    let ago = signed_in_ago();
    let fresh = match ago {
        Some(s) => s < 120,
        None => crate::shell::uptime_secs() < 240,
    };
    config::log(&format!(
        "sign-in animation: signed in {}, {}",
        ago.map_or("at an unknown time".to_string(), |s| format!("{s} s ago")),
        if fresh { "playing" } else { "not playing (Cascade restarted later)" }
    ));
    if !fresh {
        return;
    }
    // With Explorer as the shell its desktop is already on screen when
    // Cascade starts: a cover would hide it and show it again. Only the
    // parts come in then.
    let s = style();
    let covered = s.covered() && crate::shellmode::active();
    start(if covered { s } else { Style::Rise }, covered);
}

/// Settings' *Play it now*: the sign-in animation, whatever started Cascade.
pub fn play_now(style_name: &str) {
    let s = Style::parse(style_name);
    start(s, s.covered());
}

fn start(s: Style, covered: bool) {
    if covered {
        set_phase(Phase::Waiting { since: Instant::now(), style: s });
        let gen = GEN.fetch_add(1, Ordering::AcqRel) + 1;
        std::thread::spawn(move || cover_thread(gen, Kind::Reveal(s)));
    } else {
        begin(s);
    }
}

/// The session was locked (Win+L, Cascade's lock, the lid, a timeout):
/// keep the parts out of sight and make the cover for coming back.
pub fn on_lock() {
    if !ON.load(Ordering::Relaxed) || !UNLOCK.load(Ordering::Relaxed) {
        return;
    }
    UNLOCKED.store(false, Ordering::Release);
    let s = style();
    set_phase(Phase::Armed { style: s, checked: Instant::now() });
    // Cascade's own lock turns into the cover by itself.
    if LOCKING.load(Ordering::Acquire) {
        return;
    }
    let gen = GEN.fetch_add(1, Ordering::AcqRel) + 1;
    std::thread::spawn(move || cover_thread(gen, Kind::Wait(s)));
}

/// The session was unlocked.
pub fn on_unlock() {
    UNLOCKED.store(true, Ordering::Release);
}

/// Cascade's Lock: brings up Cascade's lock, then has Windows lock. False
/// when it's off (lock straight away).
pub fn lock() -> bool {
    if !LOCK_ON.load(Ordering::Relaxed) || LOCKING.swap(true, Ordering::AcqRel) {
        return false;
    }
    let gen = GEN.fetch_add(1, Ordering::AcqRel) + 1;
    std::thread::spawn(move || {
        cover_thread(gen, Kind::LockIn);
        LOCKING.store(false, Ordering::Release);
    });
    true
}

/// Cascade is closing: take down any cover and show the parts.
pub fn cancel() {
    GEN.fetch_add(1, Ordering::AcqRel);
    BUSY.store(false, Ordering::Release);
    *phase() = Phase::Idle;
}

// ------------------------------------------------------------- covers --

enum Kind {
    /// Up at once, then goes as `Style` says (signing in, Play it now).
    Reveal(Style),
    /// Made while locked; goes as `Style` says once unlocked.
    Wait(Style),
    /// Cascade's lock coming up, then Windows locks.
    LockIn,
}

/// What a cover shows.
#[derive(Clone, Copy, PartialEq)]
enum Look {
    Black,
    /// The wallpaper, blurred.
    Soft,
    /// The wallpaper, blurred and darker, with the clock.
    Lock(Clock),
}

impl Look {
    fn of(style: Style) -> Option<Look> {
        match style {
            Style::Rise => None,
            Style::Focus => Some(Look::Soft),
            Style::Lift => Some(Look::Lock(clock())),
            Style::Fade => Some(Look::Black),
        }
    }
}

/// One screen's cover.
struct Sheet {
    hwnd: HWND,
    layer: Layer,
    screen: RECT,
    k: f32,
    /// The blurred wallpaper, made once (it's redrawn on every frame while
    /// the lock's clock comes up).
    soft: Option<(u32, u32, Vec<u8>)>,
}

impl Sheet {
    fn size(&self) -> SIZE {
        SIZE { cx: self.screen.right - self.screen.left, cy: self.screen.bottom - self.screen.top }
    }

    /// Shows it `alpha` opaque, `lift` of its height up. With `fresh` the
    /// picture was redrawn and is handed over too.
    unsafe fn show(&self, alpha: f32, lift: f32, fresh: bool) -> bool {
        let size = self.size();
        let at = POINT { x: self.screen.left, y: self.screen.top - (lift * size.cy as f32).round() as i32 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: (alpha.clamp(0.0, 1.0) * 255.0).round() as u8,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let src = POINT { x: 0, y: 0 };
        // The picture only when it changed: moving and fading reuse what
        // the compositor already has.
        let dc: Option<HDC> = if fresh { self.layer.dc() } else { None };
        let r = UpdateLayeredWindow(
            self.hwnd,
            None,
            Some(&at),
            Some(&size),
            dc,
            Some(&src),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        );
        if r.is_err() && !fresh {
            return self.show(alpha, lift, true);
        }
        r.is_ok()
    }
}

impl Drop for Sheet {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

unsafe extern "system" fn proc(hwnd: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    DefWindowProcW(hwnd, m, wp, lp)
}

/// Every screen, with its scale.
fn screens() -> Vec<(RECT, f32)> {
    unsafe extern "system" fn each(mon: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        let out = &mut *(data.0 as *mut Vec<(RECT, f32)>);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(mon, &mut mi).as_bool() {
            let (mut dx, mut dy) = (96u32, 96u32);
            let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            out.push((mi.rcMonitor, dx as f32 / 96.0));
        }
        TRUE
    }
    let mut out: Vec<(RECT, f32)> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut out as *mut _ as isize));
    }
    out
}

/// Makes a cover for every screen (not yet shown). `topmost` puts them over
/// the taskbar and everything else (Cascade's lock); otherwise they sit
/// over the apps but under Cascade's taskbar and notch, so those come in on
/// top of them.
unsafe fn make_sheets(gfx: &mut Gfx, look: Look, topmost: bool) -> Vec<Sheet> {
    let Ok(module) = GetModuleHandleW(None) else { return Vec::new() };
    let instance: HINSTANCE = module.into();
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(proc),
        hInstance: instance,
        lpszClassName: w!("CascadeCover"),
        ..Default::default()
    };
    RegisterClassExW(&wc);
    let mut ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
    if topmost {
        ex |= WS_EX_TOPMOST;
    }
    let mut out = Vec::new();
    for (screen, k) in screens() {
        let (pw, ph) = (screen.right - screen.left, screen.bottom - screen.top);
        if pw <= 0 || ph <= 0 {
            continue;
        }
        let Ok(hwnd) = CreateWindowExW(
            ex,
            w!("CascadeCover"),
            w!(""),
            WS_POPUP,
            screen.left,
            screen.top,
            pw,
            ph,
            None,
            None,
            Some(instance),
            None,
        ) else {
            continue;
        };
        let soft = if look == Look::Black { None } else { soft_wallpaper(pw, ph) };
        let mut sheet = Sheet { hwnd, layer: Layer::default(), screen, k, soft };
        if paint(gfx, &mut sheet, look).is_err() {
            continue;
        }
        out.push(sheet);
    }
    out
}

/// The blurred wallpaper for a `pw`×`ph` screen: small, to be drawn
/// stretched (a twelfth of the size, then blurred, is as soft as Windows'
/// own sign-in screen).
fn soft_wallpaper(pw: i32, ph: i32) -> Option<(u32, u32, Vec<u8>)> {
    let (w, h) = ((pw / 12).max(8), (ph / 12).max(8));
    let mut px = crate::wallpaper::thumbnail(w, h)?;
    for _ in 0..3 {
        intromath::blur(&mut px, w as usize, h as usize, 2);
    }
    Some((w as u32, h as u32, px))
}

/// Draws `look` on a sheet.
fn paint(gfx: &mut Gfx, sheet: &mut Sheet, look: Look) -> windows::core::Result<()> {
    paint_clock(gfx, sheet, look, 1.0, 0.0)
}

/// Draws `look` on a sheet with its clock (if it has one) `clock_alpha`
/// opaque and `clock_drop` of the height below its place.
fn paint_clock(
    gfx: &mut Gfx,
    sheet: &mut Sheet,
    look: Look,
    clock_alpha: f32,
    clock_drop: f32,
) -> windows::core::Result<()> {
    let k = sheet.k;
    let size = sheet.size();
    let (w, h) = (size.cx as f32 / k, size.cy as f32 / k);
    gfx.begin(&mut sheet.layer, size.cx, size.cy, k)?;
    {
        let p = gfx.painter();
        p.rrect(0.0, 0.0, w, h, 0.0, Color(0.0, 0.0, 0.0, 1.0));
        if let Some((bw, bh, px)) = &sheet.soft {
            if let Some(bmp) = p.bitmap(*bw, *bh, px) {
                p.image(&bmp, 0.0, 0.0, w, h, 1.0);
            }
        }
        match look {
            Look::Black => {}
            Look::Soft => p.rrect(0.0, 0.0, w, h, 0.0, Color(0.0, 0.0, 0.0, 0.12)),
            Look::Lock(c) => {
                p.rrect(0.0, 0.0, w, h, 0.0, Color(0.0, 0.0, 0.0, 0.3));
                let (time, date) = crate::ui::clock_now();
                draw_clock_faded(&p, c, &time, &date, 0.0, clock_drop * h, w, h, clock_alpha);
            }
        }
    }
    gfx.end()
}

/// The clock in style `c` on a `w`×`h` lock (the Settings pictures too).
#[allow(clippy::too_many_arguments)]
pub fn draw_clock(p: &Painter, c: Clock, time: &str, date: &str, x: f32, y: f32, w: f32, h: f32) {
    draw_clock_faded(p, c, time, date, x, y, w, h, 1.0);
}

/// `draw_clock`, `a` opaque.
#[allow(clippy::too_many_arguments)]
fn draw_clock_faded(p: &Painter, c: Clock, time: &str, date: &str, x: f32, y: f32, w: f32, h: f32, a: f32) {
    if a <= 0.0 {
        return;
    }
    let a = a.min(1.0);
    let shadow = Color(0.0, 0.0, 0.0, 0.28 * a);
    let ink = Color::white(0.97 * a);
    let line = |text: &str, size: f32, bold: bool, tx: f32, ty: f32, tw: f32, th: f32, align: Align| {
        if let Some(f) = p.font(size.max(4.0), bold) {
            let d = (size * 0.03).max(1.0);
            p.text(text, &f, tx + d, ty + d, tw, th, align, shadow);
            p.text(text, &f, tx, ty, tw, th, align, ink);
        }
    };
    match c {
        Clock::Off => {}
        Clock::Centre => {
            let s = h * 0.12;
            line(time, s, true, x, y + h * 0.1, w, s * 1.35, Align::Center);
            line(date, h * 0.026, false, x, y + h * 0.1 + s * 1.35, w, h * 0.05, Align::Center);
        }
        Clock::Stacked => {
            let (hours, minutes) = match time.split_once(':') {
                Some((a, b)) => (a.to_string(), b.to_string()),
                None => (time.to_string(), String::new()),
            };
            let s = h * 0.24;
            let lx = x + w * 0.07;
            line(&hours, s, true, lx, y + h * 0.1, w * 0.86, s * 1.1, Align::Left);
            line(&minutes, s, true, lx, y + h * 0.1 + s * 1.0, w * 0.86, s * 1.1, Align::Left);
            line(date, h * 0.03, false, lx + s * 0.04, y + h * 0.1 + s * 2.15, w * 0.86, h * 0.06, Align::Left);
        }
        Clock::Corner => {
            let s = h * 0.1;
            let lx = x + w * 0.04;
            line(time, s, false, lx, y + h * 0.66, w * 0.9, s * 1.3, Align::Left);
            line(date, h * 0.035, false, lx + s * 0.04, y + h * 0.66 + s * 1.25, w * 0.9, h * 0.06, Align::Left);
        }
    }
}

/// Lets the thread's windows breathe (they take no input, but Windows
/// still sends them messages).
unsafe fn pump() {
    let mut m = MSG::default();
    while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
        let _ = TranslateMessage(&m);
        DispatchMessageW(&m);
    }
}

/// Waits for the compositor's next frame (or about a sixtieth of a second).
unsafe fn next_frame() {
    let t = Instant::now();
    let _ = DwmFlush();
    if t.elapsed() < Duration::from_millis(2) {
        std::thread::sleep(Duration::from_millis(15));
    }
    pump();
}

fn called_off(gen: u32) -> bool {
    GEN.load(Ordering::Acquire) != gen
}

/// Takes the sheets away as `style` says (the parts come in meanwhile).
unsafe fn reveal(gen: u32, sheets: &[Sheet], style: Style) {
    if sheets.is_empty() {
        return;
    }
    // Under the taskbar and notch from now on, so they come in over it.
    for s in sheets {
        let _ = SetWindowPos(s.hwnd, Some(HWND_NOTOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
    let began = Instant::now();
    loop {
        let t = began.elapsed().as_secs_f32();
        let (alpha, lift) = intromath::cover(style, t);
        for s in sheets {
            s.show(alpha, lift, false);
        }
        if t >= intromath::COVER || called_off(gen) {
            break;
        }
        next_frame();
    }
}

/// Puts the sheets up at full strength.
unsafe fn put_up(sheets: &[Sheet], topmost: bool) {
    for s in sheets {
        s.show(1.0, 0.0, true);
        let after = if topmost { HWND_TOPMOST } else { HWND_TOP };
        let _ =
            SetWindowPos(s.hwnd, Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
    let _ = DwmFlush();
}

/// Waits (while locked) until the session is unlocked, redrawing the
/// clock each minute so it's right when the cover goes. False if called off.
unsafe fn wait_for_unlock(gen: u32, gfx: &mut Gfx, sheets: &mut [Sheet], look: Option<Look>) -> bool {
    let mut free = 0;
    let mut tick = 0u32;
    let mut minute = crate::ui::clock_now().0;
    loop {
        if called_off(gen) {
            return false;
        }
        if UNLOCKED.load(Ordering::Acquire) {
            refresh_clock(gfx, sheets, look, &mut minute);
            return true;
        }
        tick += 1;
        // In case Windows' message is missed: the desktop is taking input
        // again (twice in a row, a second apart).
        if tick.is_multiple_of(10) {
            free = if locked() { 0 } else { free + 1 };
            if free >= 2 {
                config::log("unlock animation: unlocked without word from Windows; going on");
                refresh_clock(gfx, sheets, look, &mut minute);
                return true;
            }
            refresh_clock(gfx, sheets, look, &mut minute);
        }
        std::thread::sleep(Duration::from_millis(100));
        pump();
    }
}

/// Redraws the lock's clock if the minute has turned since `minute`.
unsafe fn refresh_clock(gfx: &mut Gfx, sheets: &mut [Sheet], look: Option<Look>, minute: &mut String) {
    let Some(look @ Look::Lock(_)) = look else { return };
    let now = crate::ui::clock_now().0;
    if now == *minute {
        return;
    }
    *minute = now;
    for s in sheets.iter_mut() {
        if paint(gfx, s, look).is_ok() {
            s.show(1.0, 0.0, true);
        }
    }
}

/// Windows says the session is unlocked a moment before the desktop is back
/// on screen (its sign-in screen is still going): waits until the desktop
/// is the one taking input again (at most 3 seconds), and a little more for
/// it to be shown, so what comes in is seen. False if called off.
unsafe fn desktop_back(gen: u32) -> bool {
    let began = Instant::now();
    while locked() && began.elapsed() < Duration::from_secs(3) {
        if called_off(gen) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
        pump();
    }
    let _ = DwmFlush();
    std::thread::sleep(Duration::from_millis(120));
    pump();
    !called_off(gen)
}

fn cover_thread(gen: u32, kind: Kind) {
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
    unsafe {
        // The wallpaper is decoded with WIC.
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(mut gfx) = Gfx::new() else {
            config::log("sign-in animation: no drawing on this thread; going without a cover");
            match kind {
                Kind::LockIn => {
                    let _ = windows::Win32::System::Shutdown::LockWorkStation();
                }
                // The parts come straight in (while locked, they're simply there on unlocking).
                Kind::Reveal(s) | Kind::Wait(s) => begin(s),
            }
            return;
        };
        match kind {
            Kind::Reveal(style) => {
                let sheets = Look::of(style).map(|l| make_sheets(&mut gfx, l, false)).unwrap_or_default();
                if called_off(gen) {
                    return;
                }
                put_up(&sheets, false);
                // (Unless the parts already went without it: see `WAIT_MAX`.)
                if matches!(*phase(), Phase::Waiting { .. }) {
                    begin(style);
                }
                reveal(gen, &sheets, style);
            }
            Kind::Wait(style) => {
                let look = Look::of(style);
                let mut sheets = look.map(|l| make_sheets(&mut gfx, l, true)).unwrap_or_default();
                put_up(&sheets, true);
                if !wait_for_unlock(gen, &mut gfx, &mut sheets, look) || !desktop_back(gen) {
                    return;
                }
                if matches!(*phase(), Phase::Armed { .. }) {
                    begin(style);
                }
                reveal(gen, &sheets, style);
            }
            Kind::LockIn => {
                let look = Look::Lock(clock());
                let mut sheets = make_sheets(&mut gfx, look, true);
                UNLOCKED.store(false, Ordering::Release);
                let moving_clock = look != Look::Lock(Clock::Off);
                for s in sheets.iter_mut() {
                    if moving_clock {
                        let _ = paint_clock(&mut gfx, s, look, 0.0, intromath::lock_clock_in(0.0).1);
                    }
                    s.show(0.0, 0.0, true);
                    let _ = SetWindowPos(
                        s.hwnd,
                        Some(HWND_TOPMOST),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    );
                }
                // The picture fades in and the clock rises into place...
                let began = Instant::now();
                loop {
                    let t = began.elapsed().as_secs_f32();
                    let a = intromath::lock_in(t);
                    let (ca, cd) = intromath::lock_clock_in(t);
                    for s in sheets.iter_mut() {
                        let fresh = moving_clock && paint_clock(&mut gfx, s, look, ca, cd).is_ok();
                        s.show(a, 0.0, fresh);
                    }
                    if t >= intromath::LOCK_IN || called_off(gen) {
                        break;
                    }
                    next_frame();
                }
                // ...and it stays a moment, so it's seen, before Windows locks.
                let held = Instant::now();
                while held.elapsed().as_secs_f32() < intromath::LOCK_HOLD && !called_off(gen) {
                    std::thread::sleep(Duration::from_millis(15));
                    pump();
                }
                let asked = windows::Win32::System::Shutdown::LockWorkStation().is_ok();
                // Wait for Windows to actually lock (up to 3 seconds).
                let mut did = false;
                if asked {
                    for _ in 0..30 {
                        std::thread::sleep(Duration::from_millis(100));
                        pump();
                        if locked() {
                            did = true;
                            break;
                        }
                    }
                }
                if !did {
                    config::log(&format!(
                        "lock: Windows didn't lock ({}); taking Cascade's lock down again",
                        if asked { "it never switched to the lock screen" } else { "LockWorkStation failed" }
                    ));
                    let began = Instant::now();
                    loop {
                        let t = (began.elapsed().as_secs_f32() / 0.25).min(1.0);
                        for s in &sheets {
                            s.show(1.0 - t, 0.0, false);
                        }
                        if t >= 1.0 {
                            break;
                        }
                        next_frame();
                    }
                    return;
                }
                // Locked: Cascade's lock stays behind Windows' and goes as
                // the sign-in style says once you're back (if that's on).
                let style = style();
                let unlock_too = ON.load(Ordering::Relaxed) && UNLOCK.load(Ordering::Relaxed);
                if !unlock_too {
                    return;
                }
                if !wait_for_unlock(gen, &mut gfx, &mut sheets, Some(look)) || !desktop_back(gen) {
                    return;
                }
                if matches!(*phase(), Phase::Armed { .. }) {
                    begin(style);
                }
                // Rise has no cover of its own: Cascade's lock lifts away.
                let going = if style == Style::Rise { Style::Lift } else { style };
                reveal(gen, &sheets, going);
            }
        }
    }
}
