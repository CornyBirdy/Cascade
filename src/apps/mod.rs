//! Cascade's own versions of Windows' everyday apps, for shell mode (where
//! Store apps don't run) and for anyone who'd rather: Calculator, Camera,
//! Notepad, Clock, Media Player, Sound Recorder and Paint. Each runs as
//! `cascade.exe --<app>`, a process of its own, in Cascade's look.
//!
//! They share the frame here: a window (see `appwin`), Direct2D drawing,
//! buttons that light under the pointer and press in, and the plumbing of
//! keys, timers and the mouse. An app only says what it draws and what its
//! buttons do (`App`).

pub mod applist;
pub mod calc;
pub mod camera;
pub mod clipimport;
pub mod clips;
pub mod clipset;
pub mod clock;
pub mod notepad;
pub mod paint;
pub mod penstab;
pub mod pkgset;
pub mod playback;
pub mod player;
pub mod recover;
pub mod soundrec;
mod stall;

use std::cell::RefCell;
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, UpdateWindow, PAINTSTRUCT};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::appwin;
use crate::gfx::{Align, Color, Fonts, Gfx, Painter};

/// The apps' look now (see `theme::app`): what each app draws with.
pub fn style() -> crate::theme::AppStyle {
    crate::theme::app()
}

/// What an app knows about its window.
pub struct Ctx {
    pub hwnd: HWND,
    pub k: f32,
}

impl Ctx {
    pub fn redraw(&self) {
        appwin::redraw(self.hwnd);
    }

    /// The client area in logical units.
    pub fn size(&self) -> (f32, f32) {
        appwin::client(self.hwnd)
    }
}

/// A `tick_ms` of this or less: a tick every screen refresh (see `pump`),
/// for anything that moves. A Windows timer can't go that fast: it rounds a
/// 16 ms wait up to two of its 15.6 ms steps, about 32 a second.
pub const FRAME: u32 = 16;

/// The longest messages are taken in one after another before a frame's due.
const BURST: Duration = Duration::from_millis(50);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mouse {
    Down,
    Move,
    Up,
    RightDown,
}

/// An app: what it draws and what it does.
#[allow(unused_variables)]
pub trait App {
    fn draw(&mut self, p: &Painter, f: &Fonts, w: f32, h: f32, kit: &mut Kit);
    /// A button (by the id it was drawn with) was clicked.
    fn press(&mut self, id: u32, ctx: &Ctx) {}
    /// A key went down; true if it was used.
    fn key(&mut self, vk: u16, ctx: &Ctx) -> bool {
        false
    }
    fn char(&mut self, c: char, ctx: &Ctx) -> bool {
        false
    }
    /// How often to call `tick` (ms; 0 for never).
    fn tick_ms(&self) -> u32 {
        0
    }
    /// True to redraw.
    fn tick(&mut self, ctx: &Ctx) -> bool {
        false
    }
    /// The part of a window `w` by `h` that a tick (or the pointer, on the
    /// app's canvas) changed, when it's less than the whole (x, y, w, h):
    /// only that much is painted again.
    fn moved(&self, w: f32, h: f32) -> Option<(f32, f32, f32, f32)> {
        None
    }
    /// The mouse outside any button (a canvas); true to redraw.
    fn mouse(&mut self, ev: Mouse, x: f32, y: f32, ctx: &Ctx) -> bool {
        false
    }
    fn wheel(&mut self, delta: i32, ctx: &Ctx) -> bool {
        false
    }
    /// The pointer over the app's canvas (`IDC_CROSS`, say), when it isn't
    /// the arrow; over a button it always is.
    fn cursor(&self) -> Option<PCWSTR> {
        None
    }
    /// The pointer left the window; true to redraw.
    fn leave(&mut self) -> bool {
        false
    }
    /// A child control's notification (WM_COMMAND).
    fn command(&mut self, id: u16, code: u16, ctx: &Ctx) {}
    fn size(&mut self, ctx: &Ctx) {}
    /// Messages of its own (WM_APP and up); true if handled.
    fn message(&mut self, m: u32, wp: WPARAM, lp: LPARAM, ctx: &Ctx) -> bool {
        false
    }
    /// The window is closing: false keeps it open.
    fn closing(&mut self, ctx: &Ctx) -> bool {
        true
    }
    /// Windows is signing out or shutting down, and may end the app any
    /// moment: put unsaved work somewhere safe (see `drafts`).
    fn ending(&mut self) {}
    /// Files were dropped on the window (after `DragAcceptFiles`); true to redraw.
    fn dropped(&mut self, files: Vec<std::path::PathBuf>, ctx: &Ctx) -> bool {
        false
    }
    /// A text box's colours (WM_CTLCOLOREDIT), if it has one: a brush of
    /// `edit_colours`' background.
    fn edit_brush(&self) -> Option<windows::Win32::Graphics::Gdi::HBRUSH> {
        None
    }
    /// The apps' look changed while the window was open (Settings, or
    /// Windows' light or dark mode): native controls to recolour.
    fn restyled(&mut self, ctx: &Ctx) {}
    /// A shortcut box is reading keys: every key goes to `key`, Alt and F10
    /// included, and their key-ups and characters go nowhere.
    fn capturing(&self) -> bool {
        false
    }
}

/// A native text box's (text, background) as 0x00BBGGRR, in the apps' look:
/// the background a solid stand-in for the field it sits in.
pub fn edit_colours() -> (u32, u32) {
    let s = style();
    let solid = |c: Color| {
        let u = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
        (u(c.2) << 16) | (u(c.1) << 8) | u(c.0)
    };
    if s.dark {
        (solid(Color(0.94, 0.94, 0.94, 1.0)), solid(Color(0.15, 0.15, 0.155, 1.0)))
    } else {
        (solid(Color(0.08, 0.08, 0.09, 1.0)), solid(Color(1.0, 1.0, 1.0, 1.0)))
    }
}

/// Seconds since the app started drawing: the clock busy rings turn by.
pub fn spin_time() -> f32 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f32()
}

/// An empty (or still loading) page, centred as one group in the box
/// `x, y, w, h`: a raised disc holding `icon` (or, while `busy`, the busy
/// ring), `title` under it, and `text` (if any) wrapped and centred under
/// that. Every app's "nothing here" and "looking…" should be this, so they
/// all stand in the same place with the same depth. A busy page needs
/// ticks (`FRAME`) while it's shown, for the ring to turn.
#[allow(clippy::too_many_arguments)]
pub fn empty_state(
    p: &Painter,
    f: &Fonts,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    icon: u32,
    title: &str,
    text: &str,
    busy: bool,
) {
    let s = style();
    const DISC: f32 = 32.0;
    let tw = (w - 48.0).clamp(120.0, 440.0);
    let text_h = if text.is_empty() { 0.0 } else { p.wrap_height(text, &f.body, tw).min(120.0) };
    let group = 2.0 * DISC + 18.0 + 24.0 + if text_h > 0.0 { 6.0 + text_h } else { 0.0 };
    // A touch above the middle, where the eye expects it.
    let top = (y + (h - group) / 2.0 - (h * 0.04).min(20.0)).max(y + 12.0);
    let cx = x + w / 2.0;
    let cy = top + DISC;
    s.disc(p, cx, cy, DISC);
    if busy {
        s.spinner(p, cx, cy, 13.0, spin_time());
    } else {
        p.glyph_at(icon, cx, cy, 26.0, s.ink(0.72));
    }
    let ty = top + 2.0 * DISC + 18.0;
    p.text(title, &f.title, x + 12.0, ty, w - 24.0, 24.0, Align::Center, s.ink(0.92));
    if text_h > 0.0 {
        p.text_wrap_centred(text, &f.body, cx - tw / 2.0, ty + 30.0, tw, text_h + 4.0, s.ink(0.62));
    }
}

/// Buttons drawn this frame and where, which one is under the pointer and
/// which is held down.
#[derive(Default)]
pub struct Kit {
    hits: Vec<(f32, f32, f32, f32, u32)>,
    pub hover: Option<u32>,
    pub pressed: Option<u32>,
    /// What's drawn while this is on takes no clicks (a row fading out).
    quiet: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Look {
    /// A quiet button that lights under the pointer.
    Plain,
    /// The accent colour (the main thing to do).
    Accent,
    /// A raised key with the theme's edge (Calculator's digits).
    Key,
    /// A quieter key, a faint fill (Calculator's operators).
    Soft,
    /// The one picked of a set (Paint's tool in use): a soft fill with a
    /// short accent bar under it, as Windows 11 marks it.
    Chosen,
    /// Red (to stop or delete).
    Danger,
}

impl Kit {
    pub fn hit(&mut self, x: f32, y: f32, w: f32, h: f32, id: u32) {
        if !self.quiet {
            self.hits.push((x, y, w, h, id));
        }
    }

    /// While on, the buttons drawn are only pictures: they take no clicks
    /// (one row fading out as another comes in over it).
    pub fn quiet(&mut self, on: bool) {
        self.quiet = on;
    }

    /// Whether what's drawn now takes no clicks (see `quiet`).
    pub fn quiet_now(&self) -> bool {
        self.quiet
    }

    pub fn at(&self, x: f32, y: f32) -> Option<u32> {
        self.hits.iter().rev().find(|h| x >= h.0 && x < h.0 + h.2 && y >= h.1 && y < h.1 + h.3).map(|h| h.4)
    }

    pub fn lit(&self, id: u32) -> (bool, bool) {
        (self.hover == Some(id), self.pressed == Some(id) && self.hover == Some(id))
    }

    /// A button: its plate, then `label` (and an icon glyph, if any) on it,
    /// in the apps' look (see `theme::app`).
    #[allow(clippy::too_many_arguments)]
    pub fn button(
        &mut self,
        p: &Painter,
        f: &Fonts,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        label: &str,
        icon: Option<u32>,
        look: Look,
        id: u32,
    ) {
        let (hot, down) = self.lit(id);
        let s = style();
        let r = s.r(h, 8.0).max(if s.radius > 0.0 { 4.0 } else { 0.0 });
        let inset = if down { 0.5 } else { 0.0 };
        let (bx, by, bw, bh) = (x + inset, y + inset, w - 2.0 * inset, h - 2.0 * inset);
        let ink = match look {
            Look::Plain => {
                let a = if down {
                    0.04
                } else if hot {
                    0.07
                } else {
                    0.0
                };
                if a > 0.0 {
                    p.rrect(bx, by, bw, bh, r, s.wash(a));
                }
                s.ink(if down { 0.75 } else { 0.92 })
            }
            Look::Key => {
                s.plate(p, bx, by, bw, bh, r, hot, down);
                s.ink(if down { 0.75 } else { 0.95 })
            }
            Look::Soft => {
                p.rrect(
                    bx,
                    by,
                    bw,
                    bh,
                    r,
                    s.wash(if down {
                        0.02
                    } else if hot {
                        0.07
                    } else {
                        0.035
                    }),
                );
                s.ink(if down { 0.7 } else { 0.9 })
            }
            Look::Accent => {
                s.accent_plate(p, bx, by, bw, bh, r, hot, down);
                s.on_accent
            }
            Look::Chosen => {
                p.rrect(bx, by, bw, bh, r, s.wash(if hot { 0.1 } else { 0.075 }));
                let line = p.px(1.0);
                p.stroke_rrect(bx + line / 2.0, by + line / 2.0, bw - line, bh - line, r, s.line(), line);
                let bar = (bw * 0.4).min(16.0);
                p.rrect(x + (w - bar) / 2.0, y + h - 3.0, bar, 3.0, 1.5, s.accent);
                s.ink(0.97)
            }
            Look::Danger => {
                let red = Color(0.82, 0.2, 0.17, 1.0);
                p.rrect(
                    bx,
                    by,
                    bw,
                    bh,
                    r,
                    if down {
                        red.alpha(0.8)
                    } else if hot {
                        crate::theme::lighten(red, 0.08)
                    } else {
                        red
                    },
                );
                Color::white(0.97)
            }
        };
        let tw = if label.is_empty() { 0.0 } else { p.measure(label, &f.body) };
        let iw = if icon.is_some() { 16.0 } else { 0.0 };
        let gap = if icon.is_some() && !label.is_empty() { 8.0 } else { 0.0 };
        let mut lx = x + (w - tw - iw - gap) / 2.0;
        if let (Some(g), Some(font)) = (icon, &f.icons) {
            if let Some(c) = char::from_u32(g) {
                p.text(&c.to_string(), font, lx, y, 16.0, h, Align::Center, ink);
            }
            lx += iw + gap;
        }
        if !label.is_empty() {
            p.text(label, &f.body, lx, y, tw + 4.0, h, Align::Left, ink);
        }
        self.hit(x, y, w, h, id);
    }

    /// A round icon-only button.
    #[allow(clippy::too_many_arguments)]
    pub fn round(&mut self, p: &Painter, f: &Fonts, cx: f32, cy: f32, r: f32, icon: u32, look: Look, id: u32) {
        let (hot, down) = self.lit(id);
        let s = style();
        let rr = r - if down { 1.0 } else { 0.0 };
        let (x, y) = (cx - rr, cy - rr);
        let ink = match look {
            Look::Accent => {
                s.accent_plate(p, x, y, 2.0 * rr, 2.0 * rr, rr, hot, down);
                s.on_accent
            }
            Look::Danger => {
                p.circle(cx, cy, rr, Color(0.82, 0.2, 0.17, if hot { 1.0 } else { 0.9 }));
                Color::white(0.97)
            }
            _ => {
                s.plate(p, x, y, 2.0 * rr, 2.0 * rr, rr, hot, down);
                s.ink(0.95)
            }
        };
        if let (Some(font), Some(c)) = (&f.icons, char::from_u32(icon)) {
            let sz = (r * 0.9).round();
            p.text(&c.to_string(), font, cx - sz / 2.0, cy - sz / 2.0, sz, sz, Align::Center, ink);
        }
        self.hit(cx - r, cy - r, 2.0 * r, 2.0 * r, id);
    }
}

struct Host {
    app: Box<dyn App>,
    kit: Kit,
    gfx: Option<Gfx>,
    timer: u32,
    /// When the app was last ticked (the timer stands aside while `pump` ticks it).
    last_tick: Instant,
    last_click: Option<(u32, Instant)>,
    /// How long painting took, for the log when the window closes.
    frames: Frames,
}

/// Paint times: how many, how many missed a 60 Hz frame, the slowest, and the total (ms).
#[derive(Default)]
struct Frames {
    count: u32,
    slow: u32,
    worst: f32,
    total: f32,
}

thread_local! {
    static HOST: RefCell<Option<Host>> = const { RefCell::new(None) };
}

fn ctx(hwnd: HWND) -> Ctx {
    Ctx { hwnd, k: appwin::scale(hwnd) }
}

fn with<R>(f: impl FnOnce(&mut Host) -> R) -> Option<R> {
    HOST.with(|h| h.try_borrow_mut().ok()?.as_mut().map(f))
}

fn paint(hwnd: HWND) {
    let painted = with(|host| {
        let Some(mut gfx) = host.gfx.take() else { return };
        let began_at = Instant::now();
        host.kit.hits.clear();
        host.kit.quiet = false;
        unsafe {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            let mut r = RECT::default();
            let _ = GetClientRect(hwnd, &mut r);
            let k = appwin::scale(hwnd);
            let (pw, ph) = (r.right - r.left, r.bottom - r.top);
            // Only the part that needs it (see `App::moved`): the rest of the
            // window keeps what it shows.
            let part = RECT {
                left: ps.rcPaint.left.clamp(0, pw),
                top: ps.rcPaint.top.clamp(0, ph),
                right: ps.rcPaint.right.clamp(0, pw),
                bottom: ps.rcPaint.bottom.clamp(0, ph),
            };
            let whole = part.left == 0 && part.top == 0 && part.right == pw && part.bottom == ph;
            let began = if whole {
                pw > 0 && ph > 0 && gfx.begin_dc(dc, pw, ph, k, style().window).is_ok()
            } else {
                part.right > part.left
                    && part.bottom > part.top
                    && gfx.begin_dc_part(dc, part, k, style().window).is_ok()
            };
            if began {
                {
                    let p = gfx.painter();
                    let (w, h) = (pw as f32 / k, ph as f32 / k);
                    appwin::backdrop(&p, hwnd, w, h);
                    host.app.draw(&p, &gfx.fonts, w, h, &mut host.kit);
                }
                let _ = gfx.end();
            }
            let _ = EndPaint(hwnd, &ps);
        }
        host.gfx = Some(gfx);
        let ms = began_at.elapsed().as_secs_f32() * 1000.0;
        let fr = &mut host.frames;
        fr.count += 1;
        fr.slow += (ms > 16.0) as u32;
        fr.worst = fr.worst.max(ms);
        fr.total += ms;
        // The app's own pace for its timer.
        let want = host.app.tick_ms();
        if want != host.timer {
            unsafe {
                if want == 0 {
                    let _ = KillTimer(Some(hwnd), 1);
                } else {
                    SetTimer(Some(hwnd), 1, want, None);
                }
            }
            host.timer = want;
        }
    });
    // The app is busy in a box or menu that waits for an answer (its own
    // message loop paints this window meanwhile): the window keeps what it
    // shows, rather than asking to be painted again and again.
    if painted.is_none() {
        unsafe {
            let mut ps = PAINTSTRUCT::default();
            BeginPaint(hwnd, &mut ps);
            let _ = EndPaint(hwnd, &ps);
        }
    }
}

unsafe extern "system" fn proc(hwnd: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let c = ctx(hwnd);
    if appwin::style_message(hwnd, m, wp, lp) {
        with(|h| h.app.restyled(&c));
    }
    match m {
        WM_PAINT => {
            paint(hwnd);
            return LRESULT(0);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_SIZE => {
            with(|h| h.app.size(&c));
            appwin::redraw(hwnd);
        }
        WM_TIMER if wp.0 == 1 => {
            // At the screen's pace `pump` ticks the app; the timer only stands
            // in when it can't (a menu or a box running its own loop, the
            // window being moved).
            let paced = with(|h| h.timer <= FRAME && h.last_tick.elapsed() < Duration::from_millis(10));
            if paced == Some(false) {
                step(hwnd);
            }
        }
        WM_SETCURSOR if (lp.0 & 0xFFFF) as u32 == HTCLIENT => {
            let own = with(|h| if h.kit.hover.is_none() { h.app.cursor() } else { None }).flatten();
            if let Some(c) = own.and_then(|c| LoadCursorW(None, c).ok()) {
                SetCursor(Some(c));
                return LRESULT(1);
            }
        }
        WM_MOUSEMOVE => {
            let (x, y) = appwin::mouse(hwnd, lp);
            let redraw = with(|h| {
                let now = h.kit.at(x, y);
                let changed = now != h.kit.hover;
                h.kit.hover = now;
                let used = h.app.mouse(Mouse::Move, x, y, &c);
                // A button lighting up: the whole window; the app's canvas: what it says moved.
                match (changed, used) {
                    (true, _) => Some(None),
                    (false, true) => {
                        let (w, hh) = c.size();
                        Some(h.app.moved(w, hh))
                    }
                    _ => None,
                }
            });
            if let Some(Some(part)) = redraw {
                invalidate(hwnd, part);
            }
            let mut t = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            let _ = TrackMouseEvent(&mut t);
        }
        0x02A3 => {
            // WM_MOUSELEAVE
            if with(|h| h.kit.hover.take().is_some() | h.app.leave()) == Some(true) {
                appwin::redraw(hwnd);
            }
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            let (x, y) = appwin::mouse(hwnd, lp);
            let _ = SetFocus(Some(hwnd));
            SetCapture(hwnd);
            let redraw = with(|h| match h.kit.at(x, y) {
                Some(id) => {
                    h.kit.pressed = Some(id);
                    true
                }
                None => h.app.mouse(Mouse::Down, x, y, &c),
            });
            if redraw == Some(true) {
                appwin::redraw(hwnd);
            }
        }
        WM_LBUTTONUP => {
            let (x, y) = appwin::mouse(hwnd, lp);
            let _ = ReleaseCapture();
            let press = with(|h| {
                let pressed = h.kit.pressed.take();
                match pressed {
                    Some(id) if h.kit.at(x, y) == Some(id) => Some(id),
                    Some(_) => None,
                    None => {
                        h.app.mouse(Mouse::Up, x, y, &c);
                        None
                    }
                }
            })
            .flatten();
            if let Some(id) = press {
                with(|h| {
                    h.last_click = Some((id, Instant::now()));
                    h.app.press(id, &c);
                });
            }
            appwin::redraw(hwnd);
        }
        WM_RBUTTONDOWN => {
            let (x, y) = appwin::mouse(hwnd, lp);
            if with(|h| h.app.mouse(Mouse::RightDown, x, y, &c)) == Some(true) {
                appwin::redraw(hwnd);
            }
        }
        WM_MOUSEWHEEL => {
            let d = ((wp.0 >> 16) & 0xFFFF) as i16 as i32;
            if with(|h| h.app.wheel(d, &c)) == Some(true) {
                appwin::redraw(hwnd);
            }
            return LRESULT(0);
        }
        WM_KEYDOWN | WM_SYSKEYDOWN if with(|h| h.app.capturing()) == Some(true) => {
            if with(|h| h.app.key(wp.0 as u16, &c)) == Some(true) {
                appwin::redraw(hwnd);
                return LRESULT(0);
            }
        }
        WM_KEYUP | WM_SYSKEYUP | WM_CHAR | WM_SYSCHAR if with(|h| h.app.capturing()) == Some(true) => {
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            if with(|h| h.app.key(wp.0 as u16, &c)) == Some(true) {
                appwin::redraw(hwnd);
                return LRESULT(0);
            }
        }
        WM_CHAR => {
            if let Some(ch) = char::from_u32(wp.0 as u32) {
                if with(|h| h.app.char(ch, &c)) == Some(true) {
                    appwin::redraw(hwnd);
                    return LRESULT(0);
                }
            }
        }
        WM_COMMAND => {
            let (id, code) = ((wp.0 & 0xFFFF) as u16, ((wp.0 >> 16) & 0xFFFF) as u16);
            with(|h| h.app.command(id, code, &c));
        }
        WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC => {
            if let Some(Some(b)) = with(|h| h.app.edit_brush()) {
                let dc = windows::Win32::Graphics::Gdi::HDC(wp.0 as *mut _);
                let (text, back) = edit_colours();
                windows::Win32::Graphics::Gdi::SetTextColor(dc, COLORREF(text));
                windows::Win32::Graphics::Gdi::SetBkColor(dc, COLORREF(back));
                return LRESULT(b.0 as isize);
            }
        }
        WM_DROPFILES => {
            use windows::Win32::UI::Shell::{DragFinish, DragQueryFileW, HDROP};
            let drop = HDROP(wp.0 as *mut _);
            let n = DragQueryFileW(drop, u32::MAX, None);
            let mut files = Vec::new();
            for i in 0..n {
                let mut buf = vec![0u16; 1024];
                let len = DragQueryFileW(drop, i, Some(&mut buf)) as usize;
                files.push(std::path::PathBuf::from(String::from_utf16_lossy(&buf[..len])));
            }
            DragFinish(drop);
            if with(|h| h.app.dropped(files, &c)) == Some(true) {
                appwin::redraw(hwnd);
            }
            return LRESULT(0);
        }
        WM_CLOSE => {
            if with(|h| h.app.closing(&c)) == Some(false) {
                return LRESULT(0);
            }
        }
        WM_QUERYENDSESSION => {
            with(|h| h.app.ending());
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            return LRESULT(0);
        }
        m if m >= WM_APP && with(|h| h.app.message(m, wp, lp, &c)) == Some(true) => {
            appwin::redraw(hwnd);
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, m, wp, lp)
}

/// Runs an app in a window of its own until it's closed: `make` builds it
/// once the window exists.
pub fn run(class: PCWSTR, title: &str, aumid: &str, w: i32, h: i32, make: impl FnOnce(&Ctx) -> Box<dyn App>) {
    appwin::init();
    appwin::follow_style();
    let Ok(gfx) = Gfx::new() else { return };
    let Some(hwnd) = appwin::create(class, title, w, h, Some(proc)) else { return };
    appwin::identity(hwnd, aumid);
    // Child windows (a video, text boxes) draw themselves: painting the
    // app never covers them, so they don't flicker or have to repaint.
    unsafe {
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        SetWindowLongW(hwnd, GWL_STYLE, (style | WS_CLIPCHILDREN.0) as i32);
    }
    let app = make(&ctx(hwnd));
    HOST.with(|h| {
        *h.borrow_mut() = Some(Host {
            app,
            kit: Kit::default(),
            gfx: Some(gfx),
            timer: 0,
            last_tick: Instant::now(),
            last_click: None,
            frames: Frames::default(),
        })
    });
    appwin::redraw(hwnd);
    stall::watch(hwnd, title);
    pump(hwnd);
    // How smooth it was: a frame over 16 ms is one a 60 Hz screen missed.
    if let Some(host) = HOST.with(|h| h.borrow_mut().take()) {
        let f = host.frames;
        if f.count > 0 {
            crate::config::log(&format!(
                "apps: {title} painted {} frames, {} over 16 ms, slowest {:.1} ms, average {:.1} ms",
                f.count,
                f.slow,
                f.worst,
                f.total / f.count as f32
            ));
        }
    }
}

/// Paints `part` of the window again (x, y, w, h in logical pixels), or all of it.
fn invalidate(hwnd: HWND, part: Option<(f32, f32, f32, f32)>) {
    let Some((x, y, w, h)) = part else {
        appwin::redraw(hwnd);
        return;
    };
    let k = appwin::scale(hwnd);
    // Out to whole pixels, and one more all round for smoothed edges.
    let r = RECT {
        left: (x * k).floor() as i32 - 1,
        top: (y * k).floor() as i32 - 1,
        right: ((x + w) * k).ceil() as i32 + 1,
        bottom: ((y + h) * k).ceil() as i32 + 1,
    };
    unsafe {
        let _ = InvalidateRect(Some(hwnd), Some(&r), false);
    }
}

/// Ticks the app, and paints again what that changed.
fn step(hwnd: HWND) {
    let c = ctx(hwnd);
    let moved = with(|h| {
        h.last_tick = Instant::now();
        if !h.app.tick(&c) {
            return None;
        }
        let (w, hh) = c.size();
        Some(h.app.moved(w, hh))
    })
    .flatten();
    if let Some(part) = moved {
        invalidate(hwnd, part);
    }
}

/// Runs the window's messages until it's closed. While the app wants a tick
/// every frame (`FRAME`), it gets one per screen refresh, painted at once,
/// rather than the Windows timer's 32 or so a second; otherwise it waits for
/// messages (and its timer) as usual.
fn pump(hwnd: HWND) {
    use windows::Win32::Graphics::Dwm::DwmFlush;
    use windows::Win32::System::Threading::*;
    unsafe {
        let timer =
            CreateWaitableTimerExW(None, PCWSTR::null(), CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS.0)
                .or_else(|_| CreateWaitableTimerW(None, false, PCWSTR::null()))
                .ok();
        let mut m = MSG::default();
        'run: loop {
            let frames = with(|h| (1..=FRAME).contains(&h.app.tick_ms())).unwrap_or(false);
            if !frames {
                if GetMessageW(&mut m, None, 0, 0).0 <= 0 {
                    break;
                }
                let _at = stall::at("a message");
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
                continue;
            }
            // Only for so long: messages that keep coming mustn't stop the
            // app moving on and being painted.
            let since = Instant::now();
            while since.elapsed() < BURST && PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                if m.message == WM_QUIT {
                    break 'run;
                }
                let _at = stall::at("a message");
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
            {
                let _at = stall::at("a tick");
                step(hwnd);
            }
            // Paint now, then wait for the screen's next refresh.
            {
                let _at = stall::at("painting");
                let _ = UpdateWindow(hwnd);
            }
            let t = Instant::now();
            let flushed = DwmFlush().is_ok();
            if !flushed || t.elapsed() < Duration::from_millis(1) {
                // Nothing for Windows to put on screen: a few ms by the clock
                // instead (woken early by any message).
                if let Some(t) = timer {
                    let due = -60_000i64;
                    if SetWaitableTimer(t, &due, 0, None, None, false).is_ok() {
                        MsgWaitForMultipleObjects(Some(&[t]), false, INFINITE, QS_ALLINPUT);
                    }
                }
            }
        }
        if let Some(t) = timer {
            let _ = CloseHandle(t);
        }
    }
}

/// Closes every window of these classes, whichever process it's in (the
/// windows of a package that was just turned off).
pub fn close_all(classes: &[&str]) {
    for c in classes {
        let class = windows::core::HSTRING::from(*c);
        let mut after = None;
        unsafe {
            while let Ok(h) = FindWindowExW(None, after, &class, PCWSTR::null()) {
                let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
                after = Some(h);
            }
        }
    }
}

/// A file picker for opening, run on its own thread so the window keeps drawing.
pub fn pick_file(title: &str, filters: &[(&str, &str)]) -> Option<std::path::PathBuf> {
    let title = title.to_string();
    let filters: Vec<(String, String)> = filters.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
    std::thread::spawn(move || {
        let f: Vec<(&str, &str)> = filters.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        crate::shell::choose_file(&title, &f)
    })
    .join()
    .ok()
    .flatten()
}

/// Where to save, asked with Windows' Save dialog (`ext` without the dot).
pub fn save_path(owner: HWND, suggested: &str, filters: &[(&str, &str)], ext: &str) -> Option<std::path::PathBuf> {
    use windows::core::HSTRING;
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{FileSaveDialog, IFileSaveDialog, SIGDN_FILESYSPATH};
    unsafe {
        let dlg: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let names: Vec<(HSTRING, HSTRING)> =
            filters.iter().map(|(a, b)| (HSTRING::from(*a), HSTRING::from(*b))).collect();
        let specs: Vec<COMDLG_FILTERSPEC> = names
            .iter()
            .map(|(a, b)| COMDLG_FILTERSPEC { pszName: PCWSTR(a.as_ptr()), pszSpec: PCWSTR(b.as_ptr()) })
            .collect();
        let _ = dlg.SetFileTypes(&specs);
        let _ = dlg.SetFileName(&HSTRING::from(suggested));
        let _ = dlg.SetDefaultExtension(&HSTRING::from(ext));
        dlg.Show(Some(owner)).ok()?;
        let item = dlg.GetResult().ok()?;
        let p = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(std::path::PathBuf::from)
    }
}

/// A known folder's path (Pictures, Music...).
pub fn known_folder(id: &windows::core::GUID) -> Option<std::path::PathBuf> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{SHGetKnownFolderPath, KF_FLAG_DEFAULT};
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(std::path::PathBuf::from)
    }
}

/// A file name for now: "Prefix 2026-11-21 153042".
pub fn stamped(prefix: &str, ext: &str) -> String {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!(
        "{prefix} {:04}-{:02}-{:02} {:02}{:02}{:02}.{ext}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )
}

/// For the tests that open an app's window and use the mouse in it.
#[cfg(test)]
pub(crate) mod tests_window {
    use super::*;

    pub fn com() {
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
    }

    /// The window of this class, once it's there.
    pub fn window(class: PCWSTR) -> HWND {
        for _ in 0..200 {
            if let Ok(h) = unsafe { FindWindowW(class, PCWSTR::null()) } {
                return h;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("the window never opened");
    }

    /// The mouse pressed at the first of `pts` (logical units), moved
    /// through them and let go at the last. (Posted, as the mouse's own are.)
    pub fn drag(hwnd: HWND, pts: &[(f32, f32)]) {
        let k = appwin::scale(hwnd);
        let post = |m: u32, at: (f32, f32)| unsafe {
            let at = (((at.1 * k) as isize) << 16) | (at.0 * k) as isize;
            let _ = PostMessageW(Some(hwnd), m, WPARAM(0), LPARAM(at));
            std::thread::sleep(Duration::from_millis(15));
        };
        post(WM_LBUTTONDOWN, pts[0]);
        for p in &pts[1..] {
            post(WM_MOUSEMOVE, *p);
        }
        post(WM_LBUTTONUP, pts[pts.len() - 1]);
    }

    /// A key pressed in it.
    pub fn key(hwnd: HWND, vk: VIRTUAL_KEY) {
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_KEYDOWN, WPARAM(vk.0 as usize), LPARAM(0));
        }
    }

    /// What's in the window now (its frame too), whatever's over it: BGRA, and its size.
    pub fn grab(hwnd: HWND) -> (Vec<u32>, i32, i32) {
        use windows::Win32::Graphics::Gdi::*;
        use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
        unsafe {
            let mut r = RECT::default();
            let _ = GetWindowRect(hwnd, &mut r);
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            let (bitmap, px) = crate::snip::dib(w, h).unwrap();
            let dc = CreateCompatibleDC(None);
            let old = SelectObject(dc, bitmap.into());
            // (PW_RENDERFULLCONTENT: what the graphics card draws in it too.)
            let _ = PrintWindow(hwnd, dc, PRINT_WINDOW_FLAGS(2));
            let _ = GdiFlush();
            let out = px.iter().map(|p| p | 0xFF00_0000).collect();
            SelectObject(dc, old);
            let _ = DeleteDC(dc);
            let _ = DeleteObject(bitmap.into());
            (out, w, h)
        }
    }
}
