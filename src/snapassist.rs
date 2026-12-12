//! Snap Assist, in shell mode: once a window has snapped into part of the
//! screen, the rest of it shows your other windows, to pick one to fill it
//! (Windows' "When I snap a window, suggest what I can snap next to it").
//!
//! Explorer shows these when it's the shell, along with the snap layouts on
//! a window's maximise button; with Cascade as the shell neither exists, so
//! Cascade shows its own. It follows Windows' own switches for them
//! (Settings > System > Multitasking), which Cascade's Settings has too.
//!
//! Each empty place in turn gets a dark pane over it with a card per window
//! (a live picture, its icon and title). Click one and it glides into that
//! place, and the next empty place is offered; Esc, a click anywhere else,
//! or the snapped window moving away puts them all away. A place another
//! window already fills is skipped, and the windows already filling the
//! layout aren't offered. The pictures are DWM's own thumbnails, as in
//! Alt+Tab, so no window pixels are copied.
//!
//! It never takes the focus from the window you snapped: it runs on a thread
//! of its own and watches the keyboard and mouse itself while it's up, and
//! nothing runs when it isn't.

use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use windows::core::{w, BOOL};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::gfx::{Align, Color, Gfx};
use crate::shellmode::visible_rect;

/// Counts offers: a newer one (or `dismiss`) puts away the one showing.
static GEN: AtomicU64 = AtomicU64::new(0);

/// How long after a snap the suggestions come (the window glides in first).
const DELAY: Duration = Duration::from_millis(280);
/// The most windows offered at once.
const MAX_CARDS: usize = 12;
/// The pane's padding, the gap between cards, a card's title row and the
/// shape of its picture (layout units).
const PAD: f32 = 18.0;
const GAP: f32 = 12.0;
const TITLE: f32 = 32.0;
const ASPECT: f32 = 1.6;
const MIN_W: f32 = 120.0;
const MAX_W: f32 = 300.0;
const TIMER: usize = 1;

/// Windows' "suggest what I can snap next to it".
pub(crate) fn suggest_on() -> bool {
    crate::snapdrag::snapping_on() && crate::snapdrag::advanced_dword("SnapAssist").is_none_or(|v| v != 0)
}

/// `window` has just snapped to `at` (what you see of it, screen pixels):
/// offers other windows for the `rest` of the screen, one place at a time.
pub fn offer(window: HWND, at: RECT, rest: Vec<RECT>) {
    let gen = GEN.fetch_add(1, Ordering::AcqRel) + 1;
    if rest.is_empty() || !crate::shellmode::active() {
        return;
    }
    let window = window.0 as isize;
    std::thread::spawn(move || run(gen, HWND(window as *mut c_void), at, rest));
}

/// Puts away the suggestions showing, if any.
pub fn dismiss() {
    GEN.fetch_add(1, Ordering::AcqRel);
}

fn current(gen: u64) -> bool {
    GEN.load(Ordering::Acquire) == gen
}

fn near(a: RECT, b: RECT, by: i32) -> bool {
    let close = |x: i32, y: i32| (x - y).abs() <= by;
    close(a.left, b.left) && close(a.top, b.top) && close(a.right, b.right) && close(a.bottom, b.bottom)
}

/// The app windows on this desktop, front to back.
fn app_windows() -> Vec<HWND> {
    unsafe extern "system" fn each(h: HWND, out: LPARAM) -> BOOL {
        let list = &mut *(out.0 as *mut (u32, Vec<HWND>));
        if crate::dock::is_app_window(h, list.0) {
            list.1.push(h);
        }
        true.into()
    }
    let mut list = (unsafe { GetCurrentProcessId() }, Vec::new());
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut list as *mut _ as isize));
    }
    list.1
}

/// Whether window `h` sits in place `r` (minimised ones sit nowhere).
fn fills(h: HWND, r: RECT) -> bool {
    !unsafe { IsIconic(h).as_bool() } && near(visible_rect(h), r, 8)
}

/// Whether Cascade can put window `h` into a place: it can be resized, it
/// answers, and it isn't an admin one (Windows doesn't let Cascade move those).
fn movable(h: HWND) -> bool {
    unsafe {
        GetWindowLongW(h, GWL_STYLE) as u32 & WS_THICKFRAME.0 != 0
            && !IsHungAppWindow(h).as_bool()
            && !crate::helper::window_above_us(h)
    }
}

fn run(gen: u64, window: HWND, at: RECT, rest: Vec<RECT>) {
    std::thread::sleep(DELAY);
    if !current(gen) || !suggest_on() {
        return;
    }
    let began = Instant::now();
    // The windows on offer: not the one just snapped, nor any already in the layout.
    let mut offered: Vec<HWND> = app_windows()
        .into_iter()
        .filter(|&h| h != window && movable(h))
        .filter(|&h| !rest.iter().chain([&at]).any(|&r| fills(h, r)))
        .take(MAX_CARDS)
        .collect();
    // The snapped window and those put beside it: the focus may go to any of them.
    let mut group = vec![window];
    for place in rest {
        if offered.is_empty() || !current(gen) {
            break;
        }
        // Filled meanwhile (another window snapped there): on to the next.
        if app_windows().into_iter().any(|h| !group.contains(&h) && fills(h, place)) {
            continue;
        }
        let Some(picked) = pick(gen, window, at, &group, place, &offered, began) else { break };
        offered.retain(|&h| h != picked);
        put(picked, place);
        group.push(picked);
    }
}

/// Puts window `h` into `place` and brings it to the front.
fn put(h: HWND, place: RECT) {
    unsafe {
        let out_of = IsIconic(h).as_bool() || IsZoomed(h).as_bool();
        if out_of {
            let _ = ShowWindow(h, SW_RESTORE);
        }
        crate::shellmode::remember(h, place);
        // Coming out of minimised or maximised, it's already moved: no glide from there.
        if out_of {
            crate::shellmode::place(h, place);
        } else {
            crate::snapanim::glide(h, place);
        }
        let _ = SetForegroundWindow(h);
    }
    crate::config::log("snap assist: a window was put beside the snapped one");
}

/// A window on offer.
struct Card {
    window: HWND,
    thumb: isize,
    title: String,
    icon: Option<HICON>,
    /// The card, and its picture's box (layout units, in the pane).
    rect: (f32, f32, f32, f32),
}

struct Pane {
    hwnd: HWND,
    gfx: Gfx,
    k: f32,
    size: (i32, i32),
    cards: Vec<Card>,
    hover: Option<usize>,
    pressed: Option<usize>,
    tracking: bool,
    picked: Option<HWND>,
    done: bool,
}

thread_local! {
    static PANE: RefCell<Option<Pane>> = const { RefCell::new(None) };
}

/// Runs `f` on this thread's pane, unless it's busy (a message sent while
/// it's in use) or gone.
fn with<R>(f: impl FnOnce(&mut Pane) -> R) -> Option<R> {
    PANE.with(|p| p.try_borrow_mut().ok().and_then(|mut p| p.as_mut().map(f)))
}

/// How many cards to a row, and each card's size (layout units), for `n`
/// cards in a pane `w` x `h`: as big as they'll go. None if they won't fit
/// at a readable size.
fn grid(n: usize, w: f32, h: f32) -> Option<(usize, f32, f32)> {
    let mut best: Option<(usize, f32, f32)> = None;
    for cols in 1..=n.max(1) {
        let rows = n.div_ceil(cols);
        let mut cw = ((w - 2.0 * PAD - (cols - 1) as f32 * GAP) / cols as f32).min(MAX_W);
        let room = (h - 2.0 * PAD - (rows - 1) as f32 * GAP) / rows as f32;
        let mut ch = TITLE + (cw - 16.0) / ASPECT + 8.0;
        if ch > room {
            ch = room;
            cw = (ch - TITLE - 8.0) * ASPECT + 16.0;
        }
        if cw >= MIN_W && best.is_none_or(|b| cw > b.1) {
            best = Some((cols, cw, ch));
        }
    }
    best
}

/// The card boxes (layout units) for `n` cards in a pane `w` x `h`, centred:
/// as many of them as fit.
fn layout(n: usize, w: f32, h: f32) -> Vec<(f32, f32, f32, f32)> {
    let mut n = n;
    while n > 0 {
        if let Some((cols, cw, ch)) = grid(n, w, h) {
            let rows = n.div_ceil(cols);
            let total_h = rows as f32 * ch + (rows - 1) as f32 * GAP;
            let y0 = ((h - total_h) / 2.0).max(PAD);
            return (0..n)
                .map(|i| {
                    let (row, col) = (i / cols, i % cols);
                    // The last row, if short, is centred on its own.
                    let in_row = if row == rows - 1 { n - row * cols } else { cols };
                    let row_w = in_row as f32 * cw + (in_row - 1) as f32 * GAP;
                    let x0 = (w - row_w) / 2.0;
                    (x0 + col as f32 * (cw + GAP), y0 + row as f32 * (ch + GAP), cw, ch)
                })
                .collect();
        }
        n -= 1;
    }
    Vec::new()
}

/// A window's small icon, as it gives it (not ours to free).
fn icon_of(h: HWND) -> Option<HICON> {
    unsafe {
        for kind in [ICON_SMALL2, ICON_SMALL, ICON_BIG] {
            let mut r = 0usize;
            let ok = SendMessageTimeoutW(
                h,
                WM_GETICON,
                WPARAM(kind as usize),
                LPARAM(0),
                SMTO_ABORTIFHUNG,
                60,
                Some(&mut r),
            );
            if ok.0 != 0 && r != 0 {
                return Some(HICON(r as *mut c_void));
            }
        }
        [GCLP_HICONSM, GCLP_HICON]
            .into_iter()
            .map(|i| GetClassLongPtrW(h, i))
            .find(|&v| v != 0)
            .map(|v| HICON(v as *mut c_void))
    }
}

fn title_of(h: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetWindowTextW(h, &mut buf) } as usize;
    String::from_utf16_lossy(&buf[..n])
}

impl Pane {
    fn hit(&self, x: i32, y: i32) -> Option<usize> {
        let (x, y) = (x as f32 / self.k, y as f32 / self.k);
        self.cards.iter().position(|c| {
            let (cx, cy, cw, ch) = c.rect;
            x >= cx && x < cx + cw && y >= cy && y < cy + ch
        })
    }

    /// Puts each card's live picture in its box, keeping the window's shape.
    fn place_thumbs(&self) {
        let k = self.k;
        for (i, c) in self.cards.iter().enumerate() {
            if c.thumb == 0 {
                continue;
            }
            let (x, y, w, h) = c.rect;
            let (bx, by, bw, bh) = (x + 8.0, y + TITLE, w - 16.0, h - TITLE - 8.0);
            let src = unsafe { DwmQueryThumbnailSourceSize(c.thumb) }.unwrap_or(SIZE { cx: 16, cy: 10 });
            let aspect = src.cx.max(1) as f32 / src.cy.max(1) as f32;
            let (mut tw, mut th) = (bw, bw / aspect);
            if th > bh {
                (tw, th) = (bh * aspect, bh);
            }
            // The card under the pointer shows its picture a touch bigger.
            let grow = if self.hover == Some(i) { 3.0 } else { 0.0 };
            let (tx, ty) = (bx + (bw - tw) / 2.0 - grow, by + (bh - th) / 2.0 - grow);
            let (tw, th) = (tw + 2.0 * grow, th + 2.0 * grow);
            let props = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY | DWM_TNP_SOURCECLIENTAREAONLY,
                rcDestination: RECT {
                    left: (tx * k) as i32,
                    top: (ty * k) as i32,
                    right: ((tx + tw) * k) as i32,
                    bottom: ((ty + th) * k) as i32,
                },
                opacity: 255,
                fVisible: true.into(),
                fSourceClientAreaOnly: false.into(),
                ..Default::default()
            };
            unsafe {
                let _ = DwmUpdateThumbnailProperties(c.thumb, &props);
            }
        }
    }

    fn paint(&mut self) {
        let k = self.k;
        let (pw, ph) = self.size;
        let accent = crate::theme::accent();
        unsafe {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(self.hwnd, &mut ps);
            if self.gfx.begin_dc(dc, pw, ph, k, Color(0.11, 0.11, 0.12, 1.0)).is_ok() {
                {
                    let p = self.gfx.painter();
                    let font = p.font(12.0, false);
                    for (i, c) in self.cards.iter().enumerate() {
                        let (x, y, w, h) = c.rect;
                        let hot = self.hover == Some(i);
                        p.rrect(x, y, w, h, 8.0, Color::white(if hot { 0.12 } else { 0.06 }));
                        if hot {
                            p.stroke_rrect(x + 1.0, y + 1.0, w - 2.0, h - 2.0, 8.0, accent, 2.0);
                        }
                        // The picture's box shows through where a window has no picture (minimised).
                        p.rrect(x + 8.0, y + TITLE, w - 16.0, h - TITLE - 8.0, 4.0, Color::white(0.04));
                        if let Some(f) = &font {
                            let tx = if c.icon.is_some() { x + 34.0 } else { x + 12.0 };
                            p.text(&c.title, f, tx, y, x + w - 10.0 - tx, TITLE, Align::Left, Color::white(0.92));
                        }
                    }
                }
                let _ = self.gfx.end();
            }
            // The icons (Windows' own, drawn by Windows) beside the titles.
            let s = (16.0 * k).round() as i32;
            for c in &self.cards {
                if let Some(icon) = c.icon {
                    let (x, y, _, _) = c.rect;
                    let (ix, iy) = (((x + 12.0) * k) as i32, ((y + (TITLE - 16.0) / 2.0) * k) as i32);
                    let _ = DrawIconEx(dc, ix, iy, icon, s, s, 0, None, DI_NORMAL);
                }
            }
            let _ = EndPaint(self.hwnd, &ps);
        }
    }

    fn set_hover(&mut self, h: Option<usize>) {
        if h != self.hover {
            self.hover = h;
            self.place_thumbs();
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }
}

unsafe extern "system" fn proc(hwnd: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let at = || ((lp.0 & 0xFFFF) as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as i16 as i32);
    match m {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            if with(|p| p.paint()).is_some() {
                return LRESULT(0);
            }
        }
        WM_MOUSEMOVE => {
            let (x, y) = at();
            with(|p| {
                if !p.tracking {
                    let mut t = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    p.tracking = TrackMouseEvent(&mut t).is_ok();
                }
                let h = p.hit(x, y);
                p.set_hover(h);
            });
            return LRESULT(0);
        }
        0x02A3 => {
            // WM_MOUSELEAVE
            with(|p| {
                p.tracking = false;
                p.set_hover(None);
            });
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let (x, y) = at();
            with(|p| p.pressed = p.hit(x, y));
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let (x, y) = at();
            with(|p| {
                if let Some(i) = p.hit(x, y).filter(|&i| p.pressed == Some(i)) {
                    p.picked = Some(p.cards[i].window);
                    p.done = true;
                }
                p.pressed = None;
            });
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, m, wp, lp)
}

fn down(vk: i32) -> bool {
    unsafe { GetAsyncKeyState(vk) as u16 & 0x8000 != 0 }
}

/// Shows the windows on `offered` over `place` until one is picked (Some)
/// or they're put away (None). `window` was snapped to `at` at `began`;
/// the focus going anywhere but `group` puts them away too.
fn pick(
    gen: u64,
    window: HWND,
    at: RECT,
    group: &[HWND],
    place: RECT,
    offered: &[HWND],
    began: Instant,
) -> Option<HWND> {
    let k = crate::snapdrag::scale_of(place);
    let inset = (4.0 * k).round() as i32;
    let r = RECT {
        left: place.left + inset,
        top: place.top + inset,
        right: place.right - inset,
        bottom: place.bottom - inset,
    };
    let size = (r.right - r.left, r.bottom - r.top);
    let boxes = layout(offered.len(), size.0 as f32 / k, size.1 as f32 / k);
    if boxes.is_empty() {
        return None;
    }
    let hwnd = unsafe {
        let instance: HINSTANCE = GetModuleHandleW(None).ok()?.into();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: w!("CascadeSnapAssist"),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let hwnd = CreateWindowExW(
            ex,
            w!("CascadeSnapAssist"),
            w!(""),
            WS_POPUP,
            r.left,
            r.top,
            size.0,
            size.1,
            None,
            None,
            Some(instance),
            None,
        )
        .ok()?;
        let round = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &round as *const _ as *const _,
            std::mem::size_of_val(&round) as u32,
        );
        let dark = BOOL(1);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as *const _, 4);
        hwnd
    };
    let Ok(gfx) = Gfx::new() else {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        return None;
    };
    let cards = offered
        .iter()
        .zip(boxes)
        .map(|(&h, rect)| Card {
            window: h,
            thumb: unsafe { DwmRegisterThumbnail(hwnd, h) }.unwrap_or(0),
            title: title_of(h),
            icon: icon_of(h),
            rect,
        })
        .collect();
    let pane =
        Pane { hwnd, gfx, k, size, cards, hover: None, pressed: None, tracking: false, picked: None, done: false };
    pane.place_thumbs();
    PANE.with(|p| *p.borrow_mut() = Some(pane));
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        SetTimer(Some(hwnd), TIMER, 40, None);
    }
    let button = crate::snapdrag::drag_button();
    // A button already down (the click that snapped it) isn't a click elsewhere.
    let mut was_down = down(button);
    let mut m = MSG::default();
    loop {
        if with(|p| p.done) != Some(false) {
            break;
        }
        if unsafe { GetMessageW(&mut m, None, 0, 0) }.0 <= 0 {
            break;
        }
        unsafe {
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        if m.message != WM_TIMER {
            continue;
        }
        // Put away: a newer snap, Esc, the snapped window gone, minimised,
        // moved away or no longer in front, or a click somewhere else.
        let settled = began.elapsed() > Duration::from_millis(700);
        let mut stop = !current(gen) || down(VK_ESCAPE.0 as i32);
        unsafe {
            stop |= !IsWindow(Some(window)).as_bool() || IsIconic(window).as_bool();
            if settled {
                // Moved away (not just a few pixels out, as windows sized in
                // steps of a character are): its middle has left its place.
                let v = visible_rect(window);
                let (cx, cy) = ((v.left + v.right) / 2, (v.top + v.bottom) / 2);
                stop |= cx < at.left || cx >= at.right || cy < at.top || cy >= at.bottom;
                let front = GetForegroundWindow();
                stop |= !front.is_invalid() && front != hwnd && !group.contains(&front);
            }
        }
        let now_down = down(button);
        if now_down && !was_down {
            let mut p = POINT::default();
            unsafe {
                let _ = GetCursorPos(&mut p);
            }
            let inside = p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom;
            stop |= !inside;
        }
        was_down = now_down;
        if stop {
            with(|p| p.done = true);
        }
    }
    let pane = PANE.with(|p| p.borrow_mut().take());
    let picked = pane.as_ref().and_then(|p| p.picked);
    if let Some(p) = pane {
        for c in &p.cards {
            if c.thumb != 0 {
                unsafe {
                    let _ = DwmUnregisterThumbnail(c.thumb);
                }
            }
        }
    }
    unsafe {
        let _ = KillTimer(Some(hwnd), TIMER);
        let _ = DestroyWindow(hwnd);
    }
    picked.filter(|_| current(gen))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards_fill_the_place() {
        // Half of a 1920x1032 screen at 100%: three windows sit side by side
        // or stacked, all inside the pane and none overlapping.
        let (w, h) = (952.0, 1024.0);
        for n in 1..=12 {
            let boxes = layout(n, w, h);
            assert_eq!(boxes.len(), n, "{n} cards");
            for (i, a) in boxes.iter().enumerate() {
                assert!(a.0 >= 0.0 && a.1 >= 0.0 && a.0 + a.2 <= w + 0.01 && a.1 + a.3 <= h + 0.01);
                assert!(a.2 >= MIN_W && a.2 <= MAX_W);
                for b in &boxes[i + 1..] {
                    let apart = a.0 + a.2 <= b.0 || b.0 + b.2 <= a.0 || a.1 + a.3 <= b.1 || b.1 + b.3 <= a.1;
                    assert!(apart);
                }
            }
        }
        // A sliver of a place takes only the cards that fit, or none.
        assert!(layout(5, 100.0, 600.0).is_empty());
        let few = layout(12, 400.0, 300.0);
        assert!(!few.is_empty() && few.len() < 12);
    }
}
