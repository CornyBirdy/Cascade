//! Work in progress, off unless asked for (`drag_match`): while a window is
//! dragged across two screens of different sizes or sharpness, its two halves
//! are shown at the same real size, lined up where the screens meet.
//!
//! Windows draws a window at one size in pixels, so on a sharper screen the
//! half that's there comes out smaller. The half on the pointer's screen is
//! left alone (it's the window itself). On the other screen a live picture of
//! the window (a DWM thumbnail) is drawn at the size that matches, over the
//! real half. That picture can be smaller than the real half or sit higher or
//! lower, so what's behind the window is drawn over the real half first: live
//! pictures of the desktop and the windows under it, where they are. As the
//! pointer crosses, the two screens swap roles; `snapdrag::Unsnag` puts it on
//! the next screen at the same real height (`Layout::cross`).
//!
//! It's only a picture, and only for the length of the drag: a window left
//! across both screens goes back to two sizes once it's let go.

use std::sync::Once;

use windows::core::{w, BOOL};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::minanim::{fit, note_insets, Fit};
use crate::mouseedge::Layout;
use crate::shellmode::{visible_rect, window_rect};

/// How far round the window what's behind it is redrawn: its shadow.
const SHADOW: i32 = 48;
/// The most windows drawn behind it.
const MOST_UNDER: usize = 40;

static CLASS: Once = Once::new();

unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if m == WM_NCHITTEST {
        return LRESULT(-1); // HTTRANSPARENT
    }
    DefWindowProcW(h, m, wp, lp)
}

fn class() -> Option<HINSTANCE> {
    let instance: HINSTANCE = unsafe { GetModuleHandleW(None) }.ok()?.into();
    CLASS.call_once(|| unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc),
            hInstance: instance,
            // Black, its colour key: only the pictures show.
            hbrBackground: CreateSolidBrush(COLORREF(0)),
            lpszClassName: w!("CascadeDragMatch"),
            ..Default::default()
        };
        RegisterClassExW(&wc);
    });
    Some(instance)
}

fn meet(a: RECT, b: RECT) -> Option<RECT> {
    let r = RECT {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    };
    (r.right > r.left && r.bottom > r.top).then_some(r)
}

fn moved(r: RECT, x: i32, y: i32) -> RECT {
    RECT { left: r.left + x, top: r.top + y, right: r.right + x, bottom: r.bottom + y }
}

/// Whether two places are the same, give or take a pixel or so.
fn same(a: RECT, b: RECT) -> bool {
    let near = |a: i32, b: i32| (a - b).abs() <= 2;
    near(a.left, b.left) && near(a.top, b.top) && near(a.right, b.right) && near(a.bottom, b.bottom)
}

/// The part of a window's picture within `hole`: where in the picture, and
/// where on the screen. `seen` is the window's visible part, `rect` all of it:
/// a part of a thumbnail is asked for from the corner of the window's rect,
/// see-through borders and all, though the thumbnail doesn't show those.
fn part_in(seen: RECT, rect: RECT, hole: RECT) -> Option<(RECT, RECT)> {
    let on = meet(seen, hole)?;
    Some((moved(on, -rect.left, -rect.top), on))
}

/// A live picture of a window (a DWM thumbnail).
struct Picture {
    id: isize,
    shown: Option<(Option<RECT>, RECT)>,
}

impl Picture {
    fn new(over: HWND, window: HWND) -> Option<Picture> {
        let id = unsafe { DwmRegisterThumbnail(over, window) }.ok()?;
        let p = Picture { id, shown: None };
        // Left alone it would show in the corner, at its own size.
        p.put(None, None);
        Some(p)
    }

    fn size(&self) -> SIZE {
        unsafe { DwmQueryThumbnailSourceSize(self.id) }.unwrap_or_default()
    }

    /// Shows its part `src` (all of it if None) at `dst`, or hides it.
    fn show(&mut self, at: Option<(Option<RECT>, RECT)>) {
        if self.shown != at {
            self.shown = at;
            self.put(at.and_then(|a| a.0), at.map(|a| a.1));
        }
    }

    fn put(&self, src: Option<RECT>, dst: Option<RECT>) {
        let mut flags = DWM_TNP_RECTDESTINATION | DWM_TNP_OPACITY | DWM_TNP_VISIBLE | DWM_TNP_SOURCECLIENTAREAONLY;
        if src.is_some() {
            flags |= DWM_TNP_RECTSOURCE;
        }
        let props = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: flags,
            rcDestination: dst.unwrap_or(RECT { left: 0, top: 0, right: 1, bottom: 1 }),
            rcSource: src.unwrap_or_default(),
            opacity: if dst.is_some() { 255 } else { 0 },
            fVisible: BOOL::from(dst.is_some()),
            fSourceClientAreaOnly: BOOL(0),
        };
        let _ = unsafe { DwmUpdateThumbnailProperties(self.id, &props) };
    }
}

impl Drop for Picture {
    fn drop(&mut self) {
        let _ = unsafe { DwmUnregisterThumbnail(self.id) };
    }
}

unsafe extern "system" fn collect(h: HWND, out: LPARAM) -> BOOL {
    (*(out.0 as *mut Vec<HWND>)).push(h);
    true.into()
}

/// The windows to be seen under `window` within `area`, the lowest (the
/// desktop) first. Those always on top are over the pictures anyway, unless
/// `window` is always on top too.
fn under(window: HWND, area: RECT) -> Vec<HWND> {
    let mut all: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM(&mut all as *mut _ as isize));
    }
    let below = all.iter().position(|&h| h == window).map_or(0, |i| i + 1);
    let on_top = |h: HWND| unsafe { GetWindowLongW(h, GWL_EXSTYLE) } as u32 & WS_EX_TOPMOST.0 != 0;
    let over_all = on_top(window);
    let seen = |&h: &HWND| unsafe {
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(
            h,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut std::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        );
        cloaked == 0
            && IsWindowVisible(h).as_bool()
            && !IsIconic(h).as_bool()
            && (over_all || !on_top(h))
            && meet(window_rect(h), area).is_some()
    };
    let mut list: Vec<HWND> = all[below..].iter().copied().filter(seen).collect();
    // Too many: the desktop stays, and the ones nearest the top.
    if list.len() > MOST_UNDER {
        list.drain(MOST_UNDER - 1..list.len() - 1);
    }
    list.reverse();
    list
}

/// The pictures on one screen.
struct Over {
    hwnd: HWND,
    /// Where on the screen it is: the screen's free area (the taskbar stays
    /// in front, as it does of the window).
    area: RECT,
    /// What's behind the window: each one's picture, visible part and rect.
    under: Vec<(Picture, RECT, RECT)>,
    /// The dragged window, over the rest (the last one made is on top).
    window: Picture,
    up: bool,
}

impl Over {
    fn new(window: HWND, screen: RECT) -> Option<Over> {
        let instance = class()?;
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let got = unsafe { GetMonitorInfoW(MonitorFromRect(&screen, MONITOR_DEFAULTTONEAREST), &mut mi) }.as_bool();
        let area = if got { meet(mi.rcWork, screen)? } else { screen };
        let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let hwnd = unsafe {
            CreateWindowExW(
                ex,
                w!("CascadeDragMatch"),
                w!(""),
                WS_POPUP,
                area.left,
                area.top,
                area.right - area.left,
                area.bottom - area.top,
                None,
                None,
                Some(instance),
                None,
            )
        }
        .ok()?;
        let behind = under(window, area)
            .into_iter()
            .filter_map(|h| {
                note_insets(h);
                let p = Picture::new(hwnd, h)?;
                let rect = window_rect(h);
                let seen = fit(h, rect, p.size()).dst;
                Some((p, seen, rect))
            })
            .collect();
        let Some(window) = Picture::new(hwnd, window) else {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return None;
        };
        let _ = unsafe { SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_COLORKEY) };
        Some(Over { hwnd, area, under: behind, window, up: false })
    }

    /// The window (seen at `real`, its picture placed by `f`) drawn at `to`
    /// instead, what's behind it drawn where it really is.
    fn place(&mut self, real: RECT, f: Fit, to: RECT) {
        let (x, y) = (-self.area.left, -self.area.top);
        let around = RECT {
            left: real.left - SHADOW,
            top: real.top - SHADOW,
            right: real.right + SHADOW,
            bottom: real.bottom + SHADOW,
        };
        let hole = meet(around, self.area);
        for (p, seen, rect) in &mut self.under {
            let part = hole.and_then(|h| part_in(*seen, *rect, h));
            p.show(part.map(|(src, dst)| (Some(src), moved(dst, x, y))));
        }
        // What runs off the screen is cut off by the window it's on.
        self.window.show(Some((f.src, moved(to, x, y))));
        if !self.up {
            self.up = true;
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            }
        }
    }
}

impl Drop for Over {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

/// A window being dragged, matched across the screens. Lives on the thread
/// that follows the drag.
pub struct Match {
    window: HWND,
    layout: Layout,
    /// The pointer's screen, where the window is itself.
    on: Option<usize>,
    /// By screen: the pictures on it, while the window reaches it.
    over: Vec<Option<Over>>,
}

impl Match {
    /// None unless it's on and there are screens to match.
    pub fn start(window: HWND) -> Option<Match> {
        crate::mouseedge::layout().map(|l| Match::with(window, l))
    }

    fn with(window: HWND, layout: Layout) -> Match {
        note_insets(window);
        let over = layout.screens.iter().map(|_| None).collect();
        Match { window, layout, on: None, over }
    }

    /// Follows the window, with the pointer at `p`.
    pub fn tick(&mut self, p: POINT) {
        self.on = self.layout.at(p).or(self.on);
        let Some(on) = self.on else { return };
        // A wobbling window is a picture itself, and see-through under it.
        if crate::wobble::busy() {
            self.over.fill_with(|| None);
            return;
        }
        let real = visible_rect(self.window);
        for b in 0..self.over.len() {
            let screen = self.layout.screens[b].rect;
            let to = self.layout.carry(on, b, real).filter(|&to| {
                // It reaches that screen, and comes out differently there.
                meet(real, self.layout.screens[on].rect).is_some()
                    && (meet(to, screen).is_some() || meet(real, screen).is_some())
                    && !same(to, real)
            });
            if to.is_none() {
                self.over[b] = None;
                continue;
            }
            if self.over[b].is_none() {
                self.over[b] = Over::new(self.window, screen);
            }
            let Some(over) = &mut self.over[b] else { continue };
            let f = fit(self.window, window_rect(self.window), over.window.size());
            if let Some(to) = self.layout.carry(on, b, f.dst) {
                over.place(real, f, to);
            }
        }
        pump();
    }
}

/// Answers whatever Windows has sent this thread's windows.
fn pump() {
    let mut m = MSG::default();
    unsafe {
        while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
            DispatchMessageW(&m);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mouseedge::{Align, Screen};

    #[test]
    fn only_the_part_behind_the_window_is_drawn() {
        // See-through borders of 8 px left, right and below.
        let rect = RECT { left: 92, top: 50, right: 908, bottom: 658 };
        let seen = RECT { left: 100, top: 50, right: 900, bottom: 650 };
        let hole = RECT { left: 0, top: 100, right: 300, bottom: 200 };
        let (src, dst) = part_in(seen, rect, hole).unwrap();
        assert_eq!(dst, RECT { left: 100, top: 100, right: 300, bottom: 200 });
        assert_eq!(src, RECT { left: 8, top: 50, right: 208, bottom: 150 });
        assert_eq!(part_in(seen, rect, RECT { left: 0, top: 0, right: 100, bottom: 50 }), None);
    }

    /// A window with a corner of another colour, to tell where it's drawn.
    unsafe extern "system" fn cornered(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if m == WM_PAINT {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut ps);
            let mut r = RECT::default();
            let _ = GetClientRect(h, &mut r);
            let (green, blue) = (CreateSolidBrush(COLORREF(0x00FF00)), CreateSolidBrush(COLORREF(0xFF0000)));
            FillRect(dc, &r, green);
            FillRect(dc, &RECT { left: 350, top: 200, ..r }, blue);
            let _ = DeleteObject(green.into());
            let _ = DeleteObject(blue.into());
            let _ = EndPaint(h, &ps);
            return LRESULT(0);
        }
        DefWindowProcW(h, m, wp, lp)
    }

    unsafe extern "system" fn paint(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, wp, lp)
    }

    fn plain(class: windows::core::PCWSTR, colour: u32, r: RECT) -> HWND {
        open(class, colour, r, WS_POPUP, paint)
    }

    fn open(
        class: windows::core::PCWSTR,
        colour: u32,
        r: RECT,
        style: WINDOW_STYLE,
        proc: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
    ) -> HWND {
        unsafe {
            let instance: HINSTANCE = GetModuleHandleW(None).unwrap().into();
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(proc),
                hInstance: instance,
                hbrBackground: CreateSolidBrush(COLORREF(colour)),
                lpszClassName: class,
                ..Default::default()
            };
            RegisterClassExW(&wc);
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            let hwnd = CreateWindowExW(
                // Over whatever else is open.
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                class,
                w!(""),
                style | WS_VISIBLE,
                r.left,
                r.top,
                w,
                h,
                None,
                None,
                Some(instance),
                None,
            )
            .unwrap();
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            let _ = UpdateWindow(hwnd);
            hwnd
        }
    }

    fn settle() {
        for _ in 0..20 {
            pump();
            std::thread::sleep(std::time::Duration::from_millis(15));
            let _ = unsafe { DwmFlush() };
        }
    }

    fn pixel(x: i32, y: i32) -> u32 {
        unsafe {
            let dc = GetDC(None);
            let c = GetPixel(dc, x, y);
            ReleaseDC(None, dc);
            c.0
        }
    }

    /// What's on the screen round (`mid`, 0), a letter every 20 px, for the log.
    fn picture(what: &str, mid: i32) {
        use std::io::Write;
        let mut out = format!("drag match: {what}\n");
        for y in (10..420).step_by(20) {
            for x in (-310..=310).step_by(20) {
                out.push(match pixel(mid + x, y) {
                    0x0000FF => 'R',
                    0x00FF00 => 'g',
                    0xFFFFFFFF => '?',
                    _ => '.',
                });
            }
            out.push('\n');
        }
        let _ = std::io::stderr().write_all(out.as_bytes());
    }

    /// The real thing, on the one screen there is, as if its left and right
    /// halves were two screens, the right one a quarter sharper.
    #[test]
    fn the_other_half_is_drawn_at_the_same_real_size() {
        use std::io::Write;
        const RED: u32 = 0x0000FF;
        const GREEN: u32 = 0x00FF00;
        let (sw, sh) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
        let mid = sw / 2;
        let left = RECT { left: 0, top: 0, right: mid, bottom: sh };
        let right = RECT { left: mid, top: 0, right: sw, bottom: sh };
        // Behind, then the window being dragged: 100 px over the middle.
        let back = plain(w!("CascadeTestBack"), GREEN, RECT { left: mid - 300, top: 0, right: mid + 300, bottom: 500 });
        let top = RECT { left: mid - 100, top: 200, right: mid + 100, bottom: 300 };
        let window = plain(w!("CascadeTestDrag"), RED, top);
        settle();
        picture("before", mid);
        if pixel(mid - 50, 250) != RED || pixel(mid - 200, 250) != GREEN {
            let _ = writeln!(std::io::stderr(), "drag match: no screen to draw on here, not checked");
            return;
        }
        let screens =
            vec![Screen { rect: left, ppm_x: 4.0, ppm_y: 4.0 }, Screen { rect: right, ppm_x: 5.0, ppm_y: 5.0 }];
        let mut m = Match::with(window, Layout { screens, align: Align::Start });
        // Held on the left: the right half runs from 250 to 375, 125 wide.
        m.tick(POINT { x: mid - 50, y: 210 });
        settle();
        picture("held on the left", mid);
        let seen = |x: i32, y: i32| pixel(mid + x, y);
        assert_eq!(seen(-50, 210), RED, "the window itself is left alone");
        assert_eq!(seen(50, 210), GREEN, "the real half is covered by what's behind it");
        assert_eq!(seen(50, 260), RED);
        assert_eq!(seen(115, 365), RED, "it's drawn bigger");
        assert_eq!(seen(135, 300), GREEN);
        assert_eq!(seen(50, 385), GREEN);
        assert_eq!(seen(-50, 330), GREEN, "nothing runs back over the edge");
        // Held on the right: now the left half is the smaller one, 160 to 240, 80 wide.
        m.tick(POINT { x: mid + 50, y: 210 });
        settle();
        picture("held on the right", mid);
        assert_eq!(seen(50, 210), RED);
        assert_eq!(seen(50, 330), GREEN);
        assert_eq!(seen(-50, 170), RED);
        assert_eq!(seen(-50, 250), GREEN);
        assert_eq!(seen(-90, 200), GREEN);
        // Let go: the window as it is.
        drop(m);
        settle();
        assert_eq!(seen(-50, 290), RED);
        assert_eq!(seen(50, 290), RED);
        // An ordinary window behind it, with a title bar and see-through
        // borders: it mustn't move by a pixel when it's drawn as a picture.
        let framed = RECT { left: mid - 300, top: 0, right: mid + 300, bottom: 500 };
        let framed = open(w!("CascadeTestFramed"), GREEN, framed, WS_OVERLAPPEDWINDOW, cornered);
        settle();
        // Its corner is where the window dragged will be over it.
        let mut corner = POINT { x: 350, y: 200 };
        let _ = unsafe { ClientToScreen(framed, &mut corner) };
        let edges = || {
            let blue = |x: i32, y: i32| pixel(x, y) == 0xFF0000;
            let x = (corner.x - 20..corner.x + 20).find(|&x| blue(x, corner.y + 40));
            let y = (corner.y - 20..corner.y + 20).find(|&y| blue(corner.x + 60, y));
            (x, y)
        };
        let before = edges();
        let _ =
            unsafe { SetWindowPos(window, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
        // The other screen half as sharp: the dragged window's picture there is
        // small and higher up, so all of its real half shows what's behind it.
        let screens =
            vec![Screen { rect: left, ppm_x: 4.0, ppm_y: 4.0 }, Screen { rect: right, ppm_x: 2.0, ppm_y: 2.0 }];
        let mut m = Match::with(window, Layout { screens, align: Align::Start });
        m.tick(POINT { x: mid - 50, y: 210 });
        settle();
        let after = edges();
        let _ = writeln!(std::io::stderr(), "drag match: corner at {corner:?}, seen {before:?}, drawn {after:?}");
        picture("over an ordinary window", mid);
        drop(m);
        assert_eq!(before, (Some(corner.x), Some(corner.y)));
        assert_eq!(after, before);
        let _ = unsafe { DestroyWindow(framed) };
        let _ = writeln!(std::io::stderr(), "drag match: checked on the screen");
        unsafe {
            let _ = DestroyWindow(window);
            let _ = DestroyWindow(back);
        }
    }
}
