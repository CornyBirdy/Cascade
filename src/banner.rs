//! Notification pop-ups in shell mode: Windows' own banners are Explorer's.
//! A new notification pops out of the notch as the notch's own pop-ups do
//! (see `notchpop`), in the notch's black or the lip's glass: the app, the
//! title and the text. With the notch off (or on a side edge) it comes down
//! from the top middle of the main screen in the same way. Click it to open the
//! app (the notification goes, as in Windows); its × only puts the banner
//! away (the notification stays in the widgets panel's list). It goes by
//! itself after a few seconds, unless the pointer is resting on it. Do Not
//! Disturb keeps it quiet.
//!
//! What Windows' banners have that this can't: an app's own buttons and
//! quick-reply box. Windows lets other programs read notifications, but only
//! the notification platform (Explorer's) can press their buttons.

use windows::core::Result;
use windows::Win32::Foundation::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::backdrop::Backdrop;
use crate::gfx::{Align, Color, Gfx};
use crate::notchpop::{Anchor, Pop};
use crate::notifications::Notif;

const W: f32 = 364.0;
const H: f32 = 96.0;
const PAD: f32 = 16.0;
const CLOSE: f32 = 26.0;
/// How long a banner stays up.
const SHOW_MS: u32 = 6000;
pub const TIMER_HIDE: usize = 1;

pub enum Action {
    /// Open the app the notification came from (and remove it).
    Open(Notif),
}

pub struct Banner {
    pub hwnd: HWND,
    pop: Pop,
    item: Option<Notif>,
    /// More arrived while this one was up.
    more: usize,
    hovered: bool,
    over_close: bool,
    tracking: bool,
    pub dirty: bool,
}

impl Banner {
    pub fn new(hwnd: HWND, backdrop: Backdrop) -> Self {
        Self {
            hwnd,
            pop: Pop::new(hwnd, backdrop),
            item: None,
            more: 0,
            hovered: false,
            over_close: false,
            tracking: false,
            dirty: false,
        }
    }

    /// Takes up the notch's look (see `notchpop::set_style`).
    pub fn configure(&mut self) {
        self.pop.configure();
        self.dirty = true;
    }

    /// Shows `n`, out of `anchor` (the notch's spot), growing from `from_w`
    /// wide (the notch's width), at scaling `k`.
    pub fn show(&mut self, n: Notif, anchor: Anchor, k: f32, from_w: f32) {
        if self.pop.is_open() && self.item.is_some() {
            self.more += 1;
        } else {
            self.more = 0;
        }
        self.item = Some(n);
        self.pop.open(anchor, k, (W, H), from_w);
        self.arm();
        self.dirty = true;
    }

    fn arm(&self) {
        unsafe {
            SetTimer(Some(self.hwnd), TIMER_HIDE, SHOW_MS, None);
        }
    }

    /// Puts it away (the notification stays in the list).
    pub fn hide(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_HIDE);
        }
        self.pop.close();
        self.dirty = true;
    }

    pub fn on_timer(&mut self) {
        // Not while the pointer rests on it.
        if self.hovered {
            self.arm();
            return;
        }
        self.hide();
    }

    fn close_hit(&self, x: i32, y: i32) -> bool {
        self.pop.client_to_content(x, y).is_some_and(|(lx, ly)| lx >= W - CLOSE - 8.0 && ly <= CLOSE + 8.0)
    }

    pub fn on_move(&mut self, x: i32, y: i32) {
        unsafe {
            if !self.tracking {
                let mut t = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: self.hwnd,
                    dwHoverTime: 0,
                };
                self.tracking = TrackMouseEvent(&mut t).is_ok();
            }
        }
        let close = self.close_hit(x, y);
        let on = self.pop.client_to_content(x, y).is_some();
        if on != self.hovered || close != self.over_close {
            self.hovered = on;
            self.over_close = close;
            self.dirty = true;
        }
    }

    pub fn on_leave(&mut self) {
        self.tracking = false;
        self.hovered = false;
        self.over_close = false;
        self.dirty = true;
        self.arm();
    }

    pub fn on_click(&mut self, x: i32, y: i32) -> Option<Action> {
        // Off the body (its ears, or a corner while it grows), it's nothing.
        self.pop.client_to_content(x, y)?;
        if self.close_hit(x, y) {
            self.hide();
            return None;
        }
        let item = self.item.clone();
        self.hide();
        item.map(Action::Open)
    }

    pub fn wants_frame(&self) -> bool {
        self.dirty || self.pop.wants_frame()
    }

    pub fn step(&mut self, dt: f32) -> bool {
        self.pop.step(dt)
    }

    pub fn render(&mut self, gfx: &mut Gfx) -> Result<()> {
        self.dirty = false;
        // (Clicked, it has no notification left, but still shrinks away.)
        let item = self.item.clone();
        let (hovered, over_close, more) = (self.hovered, self.over_close, self.more);
        self.pop.render(gfx, |p, f, alpha| {
            let Some(n) = item else { return };
            let white = |a: f32| Color::white(a * alpha);
            if hovered {
                p.rrect(6.0, 4.0, W - 12.0, H - 10.0, 10.0, white(0.04));
            }
            let app = if more > 0 { format!("{}  \u{b7}  {} more", n.app, more) } else { n.app.clone() };
            p.text(&app, &f.small, PAD, 10.0, W - PAD * 2.0 - CLOSE, 18.0, Align::Left, white(0.6));
            p.text(&n.title, &f.body, PAD, 30.0, W - PAD * 2.0, 22.0, Align::Left, white(0.95));
            p.text(&n.body, &f.small, PAD, 54.0, W - PAD * 2.0, 34.0, Align::Left, white(0.72));
            // The ×, which only puts the banner away.
            let (cx, cy) = (W - CLOSE / 2.0 - 10.0, CLOSE / 2.0 + 6.0);
            if over_close {
                p.rrect(cx - CLOSE / 2.0, cy - CLOSE / 2.0, CLOSE, CLOSE, 6.0, white(0.1));
            }
            let a = if hovered { 0.8 } else { 0.4 };
            p.line(cx - 4.5, cy - 4.5, cx + 4.5, cy + 4.5, white(a), 1.3);
            p.line(cx + 4.5, cy - 4.5, cx - 4.5, cy + 4.5, white(a), 1.3);
        })
    }
}
