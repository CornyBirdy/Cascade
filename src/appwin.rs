//! The frame for Cascade's own apps (the file manager, the disk map, the
//! photo viewer): each runs as its own `cascade.exe --files` / `--disk` /
//! `--view` process, so one going wrong never takes the taskbar with it, and
//! each runs at normal priority, as apps should. A window with Cascade's
//! icon and a dark title bar in the colour of its content, drawn with
//! Direct2D like the rest of Cascade.

use windows::core::{BOOL, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWINDOWATTRIBUTE};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::WindowsAndMessaging::*;

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;

use crate::gfx::{Color, Fonts, Gfx, Painter};

/// An app window's background, and its title bar's (the same colour; layered,
/// the title bar is the sunken tone, furthest back).
pub fn bg() -> Color {
    crate::theme::app_bg()
}

fn caption() -> u32 {
    if crate::theme::layers() {
        0x0014_1414
    } else {
        0x0021_2020
    }
}

/// Cards and panels in an app window.
pub fn panel() -> Color {
    if crate::theme::layers() {
        crate::theme::app_panel()
    } else {
        Color(0.155, 0.155, 0.16, 1.0)
    }
}
pub const LINE: Color = Color(1.0, 1.0, 1.0, 0.07);

pub fn instance() -> HINSTANCE {
    unsafe { GetModuleHandleW(None).map(|m| HINSTANCE(m.0)).unwrap_or_default() }
}

/// Registers a window class `class` with `proc`, and makes a window of it,
/// `w` x `h` (logical pixels) on the screen the pointer is on, shown.
pub fn create(class: PCWSTR, title: &str, w: i32, h: i32, proc: WNDPROC) -> Option<HWND> {
    unsafe {
        let inst = instance();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: proc,
            hInstance: inst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: crate::shell::app_icon(32).unwrap_or_default(),
            hIconSm: crate::shell::app_icon(16).unwrap_or_default(),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassExW(&wc);
        // Sized for the screen the pointer is on.
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        let mon = MonitorFromPoint(p, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut mi);
        let mut dpi = (96u32, 96u32);
        let _ = windows::Win32::UI::HiDpi::GetDpiForMonitor(
            mon,
            windows::Win32::UI::HiDpi::MDT_EFFECTIVE_DPI,
            &mut dpi.0,
            &mut dpi.1,
        );
        let k = dpi.0 as f32 / 96.0;
        let work = mi.rcWork;
        let (ww, wh) = (
            ((w as f32 * k) as i32).min(work.right - work.left - 40),
            ((h as f32 * k) as i32).min(work.bottom - work.top - 40),
        );
        let (x, y) = (work.left + (work.right - work.left - ww) / 2, work.top + (work.bottom - work.top - wh) / 2);
        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW,
            class,
            &HSTRING::from(title),
            WS_OVERLAPPEDWINDOW,
            x,
            y,
            ww,
            wh,
            None,
            None,
            Some(inst),
            None,
        )
        .ok()?;
        frame_colours(hwnd);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        Some(hwnd)
    }
}

/// The title bar's colours: dark, in the app's colour (or, for an app that
/// follows the apps' look, light or dark as it is, in its backdrop's colour).
fn frame_colours(hwnd: HWND) {
    let (dark, caption) = if styled() {
        let s = crate::theme::app();
        (s.dark, s.caption())
    } else {
        (true, caption())
    };
    unsafe {
        let dark = BOOL(dark as i32);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as *const _, 4);
        let caption = COLORREF(caption);
        let _ = DwmSetWindowAttribute(hwnd, DWMWINDOWATTRIBUTE(35), &caption as *const _ as *const _, 4);
    }
}

// ------------------------------------------------------ the apps' look --
//
// Apps that draw with `theme::app()` (Calculator, Clock, Notepad, Paint and
// the rest, and the photo viewer) say so with `follow_style` before their
// window is made; the Disk viewer and the tools keep the
// dark look they were drawn for.

static STYLED: AtomicBool = AtomicBool::new(false);

/// This process's window follows the apps' look (`theme::app`).
pub fn follow_style() {
    STYLED.store(true, Ordering::Relaxed);
    crate::menu::set_light(!crate::theme::app().dark);
}

fn styled() -> bool {
    STYLED.load(Ordering::Relaxed)
}

/// Mica's picture: the screen it's for, whether it's for Liquid Glass (which
/// keeps more of the wallpaper's colour), and the blurred wallpaper (BGRA).
type MicaPic = (RECT, bool, u32, u32, Vec<u8>);
static MICA: Mutex<Option<MicaPic>> = Mutex::new(None);
static MICA_BUSY: AtomicBool = AtomicBool::new(false);
/// Bumped with each new picture in `MICA`.
static MICA_VER: AtomicU32 = AtomicU32::new(0);
/// `MICA`'s picture as a bitmap, and what it was made for: (render target,
/// its generation, `MICA_VER`).
type MicaBitmap = ((usize, u32, u32), windows::Win32::Graphics::Direct2D::ID2D1Bitmap);
thread_local! {
    static MICA_BMP: std::cell::RefCell<Option<MicaBitmap>> = const { std::cell::RefCell::new(None) };
    /// The window's whole backdrop (the picture stretched and its tint) as
    /// one bitmap, pixel for pixel, by what it was made for; and the last
    /// such key seen, so it's only made once the window keeps still.
    static MICA_FRAME: std::cell::RefCell<(Option<(u64, windows::Win32::Graphics::Direct2D::ID2D1Bitmap)>, u64)> =
        const { std::cell::RefCell::new((None, 0)) };
}

/// The wallpaper of `screen`, a sixteenth of its size, blurred, and mostly
/// grey as Mica is (less so for Liquid Glass).
fn mica_picture(screen: RECT, glass: bool) -> Option<MicaPic> {
    let (w, h) = (((screen.right - screen.left) / 16).max(8), ((screen.bottom - screen.top) / 16).max(8));
    let mut px = crate::wallpaper::thumbnail(w, h)?;
    for _ in 0..3 {
        box_blur(&mut px, w as usize, h as usize, 3);
    }
    let grey = if glass { 1 } else { 3 };
    for p in px.as_chunks_mut::<4>().0 {
        let l = (p[0] as u32 * 29 + p[1] as u32 * 150 + p[2] as u32 * 77) / 256;
        for c in p.iter_mut().take(3) {
            *c = ((l * grey + *c as u32) / (grey + 1)) as u8;
        }
    }
    Some((screen, glass, w as u32, h as u32, px))
}

/// A box blur of `radius` over BGRA pixels, across then down.
fn box_blur(px: &mut [u8], w: usize, h: usize, radius: usize) {
    let mut line: Vec<[u32; 4]> = Vec::new();
    for (len, step, count, stride) in [(w, 4, h, w * 4), (h, w * 4, w, 4)] {
        for n in 0..count {
            let base = n * stride;
            line.clear();
            line.extend((0..len).map(|i| {
                let o = base + i * step;
                [px[o] as u32, px[o + 1] as u32, px[o + 2] as u32, px[o + 3] as u32]
            }));
            for i in 0..len {
                let (a, b) = (i.saturating_sub(radius), (i + radius).min(len - 1));
                let mut sum = [0u32; 4];
                for v in &line[a..=b] {
                    for c in 0..4 {
                        sum[c] += v[c];
                    }
                }
                let o = base + i * step;
                for c in 0..4 {
                    px[o + c] = (sum[c] / (b - a + 1) as u32) as u8;
                }
            }
        }
    }
}

/// The window's backdrop in the apps' look: Windows 11's Mica (the
/// wallpaper of the screen it's on, blurred and washed over, lying still as
/// the window moves) where Windows has transparency on, otherwise the
/// window's plain colour. The picture is made on a thread the first time;
/// until it's there the backdrop is plain.
pub fn backdrop(p: &Painter, hwnd: HWND, w: f32, h: f32) {
    let s = crate::theme::app();
    p.rrect(0.0, 0.0, w, h, 0.0, s.window);
    if !s.mica {
        return;
    }
    let screen = unsafe {
        let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut mi);
        mi.rcMonitor
    };
    let mica = MICA.lock().unwrap_or_else(|e| e.into_inner());
    match mica.as_ref() {
        Some((at, glass, bw, bh, px)) if *at == screen && *glass == s.glass => {
            // The picture's bitmap is made once (per picture and render
            // target), not every frame.
            let made = (p.target_id(), p.generation(), MICA_VER.load(Ordering::Acquire));
            let bmp = MICA_BMP.with(|c| {
                let mut c = c.borrow_mut();
                match c.as_ref() {
                    Some((at, b)) if *at == made => Some(b.clone()),
                    _ => {
                        let b = p.bitmap(*bw, *bh, px)?;
                        *c = Some((made, b.clone()));
                        Some(b)
                    }
                }
            });
            if let Some(bmp) = bmp {
                let mut origin = POINT::default();
                unsafe {
                    let _ = ClientToScreen(hwnd, &mut origin);
                }
                let k = scale(hwnd);
                let draw = |p: &Painter| {
                    p.image(
                        &bmp,
                        (screen.left - origin.x) as f32 / k,
                        (screen.top - origin.y) as f32 / k,
                        (screen.right - screen.left) as f32 / k,
                        (screen.bottom - screen.top) as f32 / k,
                        1.0,
                    );
                    p.rrect(0.0, 0.0, w, h, 0.0, s.mica_tint);
                };
                // Stretching the small picture over the window, then tinting
                // it, is most of a frame's work in software; while the window
                // stays where it is, it's done once and copied after.
                let (pw, ph) = ((w * k).round() as u32, (h * k).round() as u32);
                let key = {
                    use std::hash::{Hash, Hasher};
                    let mut key = std::collections::hash_map::DefaultHasher::new();
                    (made, screen.left - origin.x, screen.top - origin.y, pw, ph, k.to_bits()).hash(&mut key);
                    let t = s.mica_tint;
                    (t.0.to_bits(), t.1.to_bits(), t.2.to_bits(), t.3.to_bits(), s.glass).hash(&mut key);
                    key.finish()
                };
                let frame = MICA_FRAME.with(|c| {
                    let mut c = c.borrow_mut();
                    match &c.0 {
                        Some((at, b)) if *at == key => return Some(b.clone()),
                        _ if c.1 != key => {
                            c.1 = key;
                            return None;
                        }
                        _ => {}
                    }
                    let b = p.snapshot(pw, ph, draw)?;
                    c.0 = Some((key, b.clone()));
                    Some(b)
                });
                match frame {
                    Some(b) => p.image_px(&b, 0.0, 0.0, 1.0),
                    None => draw(p),
                }
            }
        }
        _ => {
            if !MICA_BUSY.swap(true, Ordering::AcqRel) {
                let (hwnd, glass) = (hwnd.0 as isize, s.glass);
                std::thread::spawn(move || {
                    let made = mica_picture(screen, glass);
                    *MICA.lock().unwrap_or_else(|e| e.into_inner()) = made;
                    MICA_VER.fetch_add(1, Ordering::AcqRel);
                    MICA_BUSY.store(false, Ordering::Release);
                    unsafe {
                        let _ = InvalidateRect(Some(HWND(hwnd as *mut _)), None, false);
                    }
                });
            }
        }
    }
}

/// Keeps a window that follows the apps' look up to date: called with each
/// of its messages, it reads the look again when the window comes to the
/// front or Windows' mode, accent or wallpaper changes (repainting it and
/// its title bar if anything's different), and repaints Mica as the window
/// moves. True if the look changed (an app with native controls recolours them).
pub fn style_message(hwnd: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> bool {
    const WM_DWMCOLORIZATIONCOLORCHANGED: u32 = 0x0320;
    let reload = match m {
        WM_ACTIVATE => wp.0 & 0xFFFF != 0,
        WM_DWMCOLORIZATIONCOLORCHANGED => true,
        WM_SETTINGCHANGE => {
            let what = if lp.0 != 0 {
                unsafe { PCWSTR(lp.0 as *const u16).to_string() }.unwrap_or_default()
            } else {
                String::new()
            };
            if wp.0 == SPI_SETDESKWALLPAPER.0 as usize {
                *MICA.lock().unwrap_or_else(|e| e.into_inner()) = None;
                redraw(hwnd);
            }
            what == "ImmersiveColorSet"
        }
        WM_MOVE | WM_DISPLAYCHANGE | WM_DPICHANGED if crate::theme::app().mica => {
            redraw(hwnd);
            false
        }
        _ => false,
    };
    if reload && crate::theme::reload_app() {
        crate::menu::set_light(!crate::theme::app().dark);
        frame_colours(hwnd);
        unsafe {
            let _ = RedrawWindow(Some(hwnd), None, None, RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_FRAME);
        }
        return true;
    }
    false
}

/// The window's scale (1.0 at 100%).
pub fn scale(hwnd: HWND) -> f32 {
    unsafe { GetDpiForWindow(hwnd).max(96) as f32 / 96.0 }
}

/// The client area in logical pixels.
pub fn client(hwnd: HWND) -> (f32, f32) {
    let mut r = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut r);
    }
    let k = scale(hwnd);
    ((r.right - r.left) as f32 / k, (r.bottom - r.top) as f32 / k)
}

/// Paints the window (for its WM_PAINT): `draw` gets a painter, the fonts
/// and the size in logical pixels.
pub fn paint(hwnd: HWND, gfx: &mut Gfx, draw: impl FnOnce(&Painter, &Fonts, f32, f32)) {
    paint_in(hwnd, gfx, false, draw)
}

/// As `paint`, but draws only what needs repainting (the part of the window
/// that was invalidated), for a window that repaints a little at a time.
pub fn paint_dirty(hwnd: HWND, gfx: &mut Gfx, draw: impl FnOnce(&Painter, &Fonts, f32, f32)) {
    paint_in(hwnd, gfx, true, draw)
}

fn paint_in(hwnd: HWND, gfx: &mut Gfx, partial: bool, draw: impl FnOnce(&Painter, &Fonts, f32, f32)) {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let dc = BeginPaint(hwnd, &mut ps);
        let mut r = RECT::default();
        let _ = GetClientRect(hwnd, &mut r);
        let k = scale(hwnd);
        let (pw, ph) = (r.right - r.left, r.bottom - r.top);
        let clear = if styled() { crate::theme::app().window } else { bg() };
        let part = RECT {
            left: ps.rcPaint.left.clamp(0, pw),
            top: ps.rcPaint.top.clamp(0, ph),
            right: ps.rcPaint.right.clamp(0, pw),
            bottom: ps.rcPaint.bottom.clamp(0, ph),
        };
        let whole = part.left == 0 && part.top == 0 && part.right == pw && part.bottom == ph;
        let began = if partial && !whole {
            part.right > part.left && part.bottom > part.top && gfx.begin_dc_part(dc, part, k, clear).is_ok()
        } else {
            pw > 0 && ph > 0 && gfx.begin_dc(dc, pw, ph, k, clear).is_ok()
        };
        if began {
            {
                let p = gfx.painter();
                let (w, h) = (pw as f32 / k, ph as f32 / k);
                if styled() {
                    backdrop(&p, hwnd, w, h);
                }
                draw(&p, &gfx.fonts, w, h);
            }
            let _ = gfx.end();
        }
        let _ = EndPaint(hwnd, &ps);
    }
}

pub fn redraw(hwnd: HWND) {
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

/// A mouse message's position in logical pixels.
pub fn mouse(hwnd: HWND, lp: LPARAM) -> (f32, f32) {
    let k = scale(hwnd);
    ((lp.0 & 0xFFFF) as i16 as f32 / k, ((lp.0 >> 16) & 0xFFFF) as i16 as f32 / k)
}

/// Runs the window's messages until it's closed.
pub fn run() {
    unsafe {
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
}

/// Starts this exe again with `args` (another app window, its own process).
pub fn launch(args: &[&str]) {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe).args(args).spawn();
    }
}

/// "1.4 GB" and the like.
pub fn size_text(b: u64) -> String {
    const UNITS: [&str; 5] = ["bytes", "KB", "MB", "GB", "TB"];
    let mut v = b as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    match u {
        0 => format!("{b} bytes"),
        _ if v >= 100.0 => format!("{v:.0} {}", UNITS[u]),
        _ => format!("{v:.1} {}", UNITS[u]),
    }
}

/// Common setup for an app process: COM for the shell, the theme's accent.
pub fn init() {
    unsafe {
        let _ = windows::Win32::System::Ole::OleInitialize(None);
    }
    crate::shellmode::detect();
    let cfg = crate::config::Config::load();
    crate::theme::set(&cfg.theme);
    crate::theme::set_accent(&cfg.accent, cfg.accent_glass);
    crate::theme::refresh_accent();
    crate::menu::configure(cfg.menu_animation && cfg.animations);
}

// ------------------------------------------- a frame with no title bar --
//
// An app can put its own content (Files' tabs) where the title bar was, with
// the minimise, maximise and close buttons drawn beside it, as Explorer
// does: `frameless` removes the caption (keeping the resize edges, the
// shadow and the rounded corners), `edge_hit` gives back the top resize
// edge, and the app draws the three buttons itself (`caption_at` finds
// which is under the pointer, `caption_press` presses it).

/// The width of each caption button (as Windows 11's).
pub const CAPTION_W: f32 = 46.0;

/// Takes the title bar away (call after the window is made).
pub fn frameless(hwnd: HWND) {
    unsafe {
        let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER);
    }
}

fn frame_px(hwnd: HWND) -> (i32, i32) {
    unsafe {
        let dpi = GetDpiForWindow(hwnd).max(96);
        let pad = GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
        (GetSystemMetricsForDpi(SM_CXFRAME, dpi) + pad, GetSystemMetricsForDpi(SM_CYFRAME, dpi) + pad)
    }
}

pub fn maximized(hwnd: HWND) -> bool {
    unsafe { IsZoomed(hwnd).as_bool() }
}

/// For WM_NCCALCSIZE: the client area reaches the top (no caption), inside
/// the side and bottom edges; maximised, inside the top edge too (which
/// Windows puts off the screen).
pub fn frameless_calc(hwnd: HWND, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    if wp.0 == 0 {
        return None;
    }
    let (fx, fy) = frame_px(hwnd);
    unsafe {
        let params = &mut *(lp.0 as *mut NCCALCSIZE_PARAMS);
        let r = &mut params.rgrc[0];
        r.left += fx;
        r.right -= fx;
        r.bottom -= fy;
        if maximized(hwnd) {
            r.top += fy;
        }
    }
    Some(LRESULT(0))
}

/// For WM_NCHITTEST: the top resize edge (Windows still gives the others).
pub fn edge_hit(hwnd: HWND, lp: LPARAM) -> Option<LRESULT> {
    if maximized(hwnd) {
        return None;
    }
    let mut pt = POINT { x: (lp.0 & 0xFFFF) as i16 as i32, y: ((lp.0 >> 16) & 0xFFFF) as i16 as i32 };
    unsafe {
        let _ = ScreenToClient(hwnd, &mut pt);
    }
    let (fx, fy) = frame_px(hwnd);
    if pt.y >= fy {
        return None;
    }
    let (w, _) = client(hwnd);
    let w = (w * scale(hwnd)) as i32;
    Some(LRESULT(if pt.x < fx {
        HTTOPLEFT
    } else if pt.x >= w - fx {
        HTTOPRIGHT
    } else {
        HTTOP
    } as isize))
}

/// Which caption button (0 minimise, 1 maximise, 2 close) is at `x`, `y`
/// (logical) in a window `w` wide whose buttons are `h` tall.
pub fn caption_at(x: f32, y: f32, w: f32, h: f32) -> Option<u8> {
    if y < 0.0 || y >= h || x < w - 3.0 * CAPTION_W {
        return None;
    }
    Some(((x - (w - 3.0 * CAPTION_W)) / CAPTION_W).floor().clamp(0.0, 2.0) as u8)
}

/// Presses caption button `b` (as `caption_at` numbers them).
pub fn caption_press(hwnd: HWND, b: u8) {
    unsafe {
        let cmd = match b {
            0 => SC_MINIMIZE,
            1 if maximized(hwnd) => SC_RESTORE,
            1 => SC_MAXIMIZE,
            _ => SC_CLOSE,
        };
        let _ = PostMessageW(Some(hwnd), WM_SYSCOMMAND, WPARAM(cmd as usize), LPARAM(0));
    }
}

// ------------------------------------------------------- app identities --
//
// Each of Cascade's apps is its own app on the taskbar (Windows' and
// Cascade's), with its own icon, rather than all being "Cascade": each
// window says which it is (its AppUserModelID), and `shell::open` starts one
// from that id.

/// Cascade's apps as the taskbar knows them: (AppUserModelID, name, how
/// it's started, Windows' stock icon for it, and a file whose icon is
/// better where there is one: Windows' own app of the same kind).
pub const OWN_APPS: [(&str, &str, &str, i32, &str); 17] = [
    ("Cascade.Files", "Files", "--files", 3, ""),
    ("Cascade.Photos", "Photos", "--view", 72, ""),
    ("Cascade.DiskUsage", "Disk Viewer", "--disk", 8, ""),
    ("Cascade.Calculator", "Calculator", "--calc", 2, "calc.exe"),
    ("Cascade.Camera", "Camera", "--camera", 73, ""),
    ("Cascade.Notepad", "Notepad", "--notepad", 1, "notepad.exe"),
    ("Cascade.Clock", "Clock", "--clock", 2, "timedate.cpl"),
    ("Cascade.MediaPlayer", "Media Player", "--player", 73, "%ProgramFiles%\\Windows Media Player\\wmplayer.exe"),
    ("Cascade.SoundRecorder", "Sound Recorder", "--soundrec", 71, ""),
    ("Cascade.Clips", "Clips", "--clips", 73, ""),
    ("Cascade.Packages", "Packages", "--packages", 2, ""),
    ("Cascade.Paint", "Paint", "--paint", 72, "mspaint.exe"),
    ("Cascade.Snip", "Snip", "--snip", 72, ""),
    ("Cascade.QuickShare", "Quick Share", "--quickshare-send", 72, ""),
    ("Cascade.Tools", "Tools", "--tool", 72, ""),
    ("Cascade.Run", "Run", "--run", 2, ""),
    ("Cascade.AddToStart", "Add to Start", "--add-to-start", 29, ""),
];

/// The taskbar's id for one of Cascade's apps (`cascade-app:<AppUserModelID>`).
pub fn own_app_id(aumid: &str) -> String {
    format!("cascade-app:{aumid}")
}

/// Cascade's app `aumid`: its name, the flag that starts it and its icon.
pub fn own_app(aumid: &str) -> Option<(&'static str, &'static str, i32)> {
    OWN_APPS.iter().find(|a| a.0.eq_ignore_ascii_case(aumid)).map(|a| (a.1, a.2, a.3))
}

/// The icon in `file` (in System32 unless it says where; %vars% expanded).
fn file_icon(file: &str, large: bool) -> Option<HICON> {
    use windows::Win32::UI::Shell::ExtractIconExW;
    if file.is_empty() {
        return None;
    }
    let mut path = file.to_string();
    for (var, val) in std::env::vars() {
        path = path.replace(&format!("%{var}%"), &val);
    }
    if !path.contains('\\') {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
        path = format!("{root}\\System32\\{path}");
    }
    if !std::path::Path::new(&path).exists() {
        return None;
    }
    let mut icon = HICON::default();
    let got = unsafe {
        if large {
            ExtractIconExW(&HSTRING::from(path), 0, Some(&mut icon), None, 1)
        } else {
            ExtractIconExW(&HSTRING::from(path), 0, None, Some(&mut icon), 1)
        }
    };
    (got > 0 && !icon.is_invalid()).then_some(icon)
}

/// The icon of Cascade's app `aumid` (`large` or small): its own (see
/// `appicons`), else Windows' icon for its kind of app.
pub fn own_app_icon(aumid: &str, large: bool) -> Option<HICON> {
    use windows::Win32::UI::Shell::*;
    if crate::appicons::has(aumid) {
        let size = unsafe { GetSystemMetrics(if large { SM_CXICON } else { SM_CXSMICON }) };
        if let Some(icon) = crate::appicons::hicon(aumid, size.max(16)) {
            return Some(icon);
        }
    }
    let (_, _, stock) = own_app(aumid)?;
    let file = OWN_APPS.iter().find(|a| a.0.eq_ignore_ascii_case(aumid)).map_or("", |a| a.4);
    if let Some(icon) = file_icon(file, large) {
        return Some(icon);
    }
    let mut info = SHSTOCKICONINFO { cbSize: std::mem::size_of::<SHSTOCKICONINFO>() as u32, ..Default::default() };
    let size = if large { SHGSI_LARGEICON } else { SHGSI_SMALLICON };
    unsafe { SHGetStockIconInfo(SHSTOCKICONID(stock), SHGSI_ICON | size, &mut info).ok()? };
    (!info.hIcon.is_invalid()).then_some(info.hIcon)
}

/// Marks `hwnd` as Cascade's app `aumid`: its own taskbar button and icon.
pub fn identity(hwnd: HWND, aumid: &str) {
    use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
    const PKEY_APP_USER_MODEL_ID: windows::Win32::Foundation::PROPERTYKEY = windows::Win32::Foundation::PROPERTYKEY {
        fmtid: windows::core::GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3),
        pid: 5,
    };
    unsafe {
        if let Ok(store) = SHGetPropertyStoreForWindow::<IPropertyStore>(hwnd) {
            let value = windows::Win32::System::Com::StructuredStorage::PROPVARIANT::from(aumid);
            let _ = store.SetValue(&PKEY_APP_USER_MODEL_ID, &value);
            let _ = store.Commit();
        }
        for (large, which) in [(true, ICON_BIG), (false, ICON_SMALL)] {
            if let Some(icon) = own_app_icon(aumid, large) {
                SendMessageW(hwnd, WM_SETICON, Some(WPARAM(which as usize)), Some(LPARAM(icon.0 as isize)));
            }
        }
    }
}
