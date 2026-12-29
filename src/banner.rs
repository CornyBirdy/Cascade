//! Notification pop-ups: Windows' in shell mode, where its own banners
//! (Explorer's) are missing, and packages' (see `packages::notes`) in any mode.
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
//!
//! A package's can have both, and its app's icon: a row of buttons under the
//! text (Reply, its own, Dismiss), and a reply box in their place once Reply
//! (or the notification) is clicked. The box takes the keys while it's open and
//! hands them back to the window that had them; until then the banner takes
//! no focus. What arrives while you're typing waits its turn.

use windows::core::Result;
use windows::Win32::Foundation::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::backdrop::Backdrop;
use crate::gfx::{Align, Color, Fonts, Gfx, Painter};
use crate::notchpop::{Anchor, Pop};
use crate::notifications::Notif;
use crate::packages::notes::{Did, Note};
use crate::theme;

const W: f32 = 364.0;
const H: f32 = 96.0;
const PAD: f32 = 16.0;
const CLOSE: f32 = 26.0;
/// A package's: its app's icon, the most lines of its text, and its row of
/// buttons (the reply box is as tall).
const ICON: f32 = 32.0;
const LINES: f32 = 4.0;
const ROW: f32 = 32.0;
const GAP: f32 = 6.0;
/// How long a banner stays up, and one the package says is urgent.
const SHOW_MS: u32 = 6000;
const URGENT_MS: u32 = 20_000;
pub const TIMER_HIDE: usize = 1;
/// The longest reply.
const REPLY_MAX: usize = 1000;

pub enum Action {
    /// Open the app the notification came from (and remove it).
    Open(Notif),
    /// Something was done with a package's notification.
    Did(Notif, Did),
}

/// What's under the pointer.
#[derive(Clone, Copy, PartialEq)]
enum Hot {
    Close,
    Reply,
    /// One of the package's own buttons.
    Button(usize),
    Dismiss,
    /// The reply box, and Send in it.
    Field,
    Send,
    /// Anywhere else on it.
    Body,
}

/// The reply being typed.
#[derive(Default)]
struct Reply {
    text: String,
    /// The first half of a character that comes in two (an emoji).
    half: Option<u16>,
    /// It has the keys (clicking another window takes them away).
    keys: bool,
}

/// A notification's icon: its pixels, `px` square, and the bitmap made of
/// them for render target `generation`.
struct Icon {
    file: String,
    px: u32,
    pixels: Vec<u8>,
    bitmap: Option<(u32, windows::Win32::Graphics::Direct2D::ID2D1Bitmap)>,
}

pub struct Banner {
    pub hwnd: HWND,
    pop: Pop,
    item: Option<Notif>,
    icon: Option<Icon>,
    /// More arrived while this one was up.
    more: usize,
    /// They arrived while a reply was being typed.
    waiting: Vec<Notif>,
    reply: Option<Reply>,
    /// The window that had the keys before the reply box.
    before: HWND,
    /// How tall a package's text is, and the whole banner.
    text_h: f32,
    height: f32,
    hovered: Option<Hot>,
    /// Where the buttons are, as last drawn.
    hits: Vec<(Hot, f32, f32, f32, f32)>,
    /// Where it was last shown, and how wide it grew from.
    anchor: Anchor,
    k: f32,
    from_w: f32,
    tracking: bool,
    pub dirty: bool,
}

/// Where the text of a package's notification starts, and how wide it is.
fn text_box(icon: bool) -> (f32, f32) {
    let x = if icon { PAD + ICON + 12.0 } else { PAD };
    (x, W - x - PAD)
}

impl Banner {
    pub fn new(hwnd: HWND, backdrop: Backdrop) -> Self {
        Self {
            hwnd,
            pop: Pop::new(hwnd, backdrop),
            item: None,
            icon: None,
            more: 0,
            waiting: Vec::new(),
            reply: None,
            before: HWND::default(),
            text_h: 0.0,
            height: H,
            hovered: None,
            hits: Vec::new(),
            anchor: Anchor { edge: crate::gfx::Edge::Top, centre: 0, line: 0, span: (0, 0), flush: false },
            k: 1.0,
            from_w: 0.0,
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
    pub fn show(&mut self, n: Notif, anchor: Anchor, k: f32, from_w: f32, gfx: &Gfx) {
        let up = self.pop.is_open() && self.item.is_some();
        // The one that's up, said again (a chat with another message).
        let same = up && self.item.as_ref().is_some_and(|i| i.id == n.id);
        if up && self.reply.is_some() && !(same && n.note().is_some_and(|n| !n.reply.is_empty())) {
            self.waiting.retain(|w| w.id != n.id);
            self.waiting.push(n);
            return;
        }
        if !up {
            self.more = 0;
        } else if !same {
            self.more += 1;
        }
        (self.anchor, self.k, self.from_w) = (anchor, k, from_w);
        self.put(n, gfx);
    }

    /// Puts `n` on the banner, as big as it needs.
    fn put(&mut self, n: Notif, gfx: &Gfx) {
        self.height = H;
        self.text_h = 0.0;
        self.load_icon(n.note().map_or("", |n| n.icon.as_str()));
        if let Some(note) = n.note() {
            let small = &gfx.fonts.small;
            let p = gfx.painter();
            let (_, w) = text_box(self.icon.is_some());
            let line = p.wrap_height("Ag", small, w);
            // (A note with only text has it as its title.)
            let text = if note.title.is_empty() { "" } else { note.text.as_str() };
            // Whole lines, so the last one is never cut through.
            self.text_h = p.wrap_height(text, small, w).min(line * LINES);
            let text_h = if text.is_empty() { 0.0 } else { self.text_h + 4.0 };
            self.height = (52.0 + text_h).ceil().max(PAD + ICON) + 8.0 + ROW + 14.0;
        }
        self.item = Some(n);
        self.pop.open(self.anchor, self.k, (W, self.height), self.from_w);
        self.arm();
        self.dirty = true;
    }

    /// Reads the icon `file`, at the size it's drawn.
    fn load_icon(&mut self, file: &str) {
        let px = (ICON * self.k).round().max(1.0) as u32;
        if self.icon.as_ref().is_some_and(|i| i.file == file && i.px == px) {
            return;
        }
        self.icon = None;
        // An icon, not a photo: a big file would hold everything up.
        let small = std::fs::metadata(file).is_ok_and(|m| m.is_file() && m.len() < 2_000_000);
        if file.is_empty() || !small {
            return;
        }
        let Some((pixels, w, h)) = crate::viewer::load_pixels(std::path::Path::new(file)) else { return };
        let side = w.min(h).min(px);
        let pixels = crate::gfx::shrink(&pixels, w as usize, h as usize, side as usize, side as usize);
        // (Not square, or smaller than it's drawn: only as shrunk.)
        if side > 0 && pixels.len() == (side * side * 4) as usize {
            self.icon = Some(Icon { file: file.to_string(), px: side, pixels, bitmap: None });
        }
    }

    fn arm(&self) {
        let urgent = self.item.as_ref().and_then(|i| i.note()).is_some_and(|n| n.urgent);
        unsafe {
            SetTimer(Some(self.hwnd), TIMER_HIDE, if urgent { URGENT_MS } else { SHOW_MS }, None);
        }
    }

    /// Puts it away (the notification stays in the list).
    pub fn hide(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_HIDE);
        }
        self.end_reply();
        self.pop.close();
        self.dirty = true;
    }

    /// Done with this one: the ones that waited for it have their turn.
    fn next(&mut self, gfx: &Gfx) {
        self.end_reply();
        match self.waiting.pop() {
            Some(n) => {
                self.more = self.waiting.len();
                self.waiting.clear();
                self.put(n, gfx);
            }
            None => self.hide(),
        }
    }

    /// Notification `id` is gone (dismissed elsewhere): the banner goes too.
    pub fn gone(&mut self, id: u32, gfx: &Gfx) {
        self.waiting.retain(|n| n.id != id);
        if self.pop.is_open() && self.item.as_ref().is_some_and(|i| i.id == id) {
            self.next(gfx);
        }
    }

    pub fn on_timer(&mut self) {
        // Not while the pointer rests on it, or while there's a reply in it.
        if self.reply.is_some() {
            return;
        }
        if self.hovered.is_some() {
            self.arm();
            return;
        }
        self.hide();
    }

    fn hit(&self, x: i32, y: i32) -> Option<Hot> {
        let (lx, ly) = self.pop.client_to_content(x, y)?;
        if lx >= W - CLOSE - 8.0 && ly <= CLOSE + 8.0 {
            return Some(Hot::Close);
        }
        let on = |&&(_, x, y, w, h): &&(Hot, f32, f32, f32, f32)| lx >= x && lx < x + w && ly >= y && ly < y + h;
        Some(self.hits.iter().find(on).map_or(Hot::Body, |h| h.0))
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
        let on = self.hit(x, y);
        if on != self.hovered {
            self.hovered = on;
            self.dirty = true;
        }
    }

    pub fn on_leave(&mut self) {
        self.tracking = false;
        self.hovered = None;
        self.dirty = true;
        self.arm();
    }

    pub fn on_click(&mut self, x: i32, y: i32, gfx: &Gfx) -> Option<Action> {
        // Off the body (its ears, or a corner while it grows), it's nothing.
        let hot = self.hit(x, y)?;
        if !self.pop.is_open() {
            return None;
        }
        if hot == Hot::Close {
            self.next(gfx);
            return None;
        }
        let item = self.item.clone()?;
        let Some(note) = item.note() else {
            self.hide();
            return Some(Action::Open(item));
        };
        let did = match hot {
            Hot::Reply | Hot::Field => {
                self.start_reply();
                return None;
            }
            // Clicked anywhere, it's for answering, if it can be.
            Hot::Body if self.reply.is_some() || !note.reply.is_empty() => {
                self.start_reply();
                return None;
            }
            Hot::Send => return self.send(gfx),
            Hot::Button(i) => Did::Action(note.actions.get(i)?.clone()),
            Hot::Dismiss => Did::Dismiss,
            _ => Did::Open,
        };
        self.next(gfx);
        Some(Action::Did(item, did))
    }

    // ------------------------------------------------------------- reply --

    /// Opens the reply box, or gives it the keys again.
    fn start_reply(&mut self) {
        if self.reply.as_ref().is_some_and(|r| r.keys) {
            return;
        }
        self.reply.get_or_insert_with(Reply::default).keys = true;
        self.dirty = true;
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_HIDE);
            let front = GetForegroundWindow();
            if front != self.hwnd {
                self.before = front;
            }
            let ex = GetWindowLongW(self.hwnd, GWL_EXSTYLE) as u32;
            SetWindowLongW(self.hwnd, GWL_EXSTYLE, (ex & !WS_EX_NOACTIVATE.0) as i32);
        }
        crate::launcher::force_foreground(self.hwnd);
    }

    /// The reply box closes: the keys go back to the window that had them.
    fn end_reply(&mut self) {
        if self.reply.take().is_none() {
            return;
        }
        self.dirty = true;
        unsafe {
            let ex = GetWindowLongW(self.hwnd, GWL_EXSTYLE) as u32;
            SetWindowLongW(self.hwnd, GWL_EXSTYLE, (ex | WS_EX_NOACTIVATE.0) as i32);
            let before = std::mem::take(&mut self.before);
            if GetForegroundWindow() == self.hwnd && IsWindow(Some(before)).as_bool() {
                crate::launcher::force_foreground(before);
            }
        }
    }

    /// Another window has the keys now. What's typed is kept for when it's
    /// clicked again; with nothing typed, the box closes.
    pub fn on_keys_lost(&mut self) {
        let Some(r) = &mut self.reply else { return };
        r.keys = false;
        self.dirty = true;
        if r.text.trim().is_empty() {
            self.end_reply();
            self.arm();
        }
    }

    pub fn replying(&self) -> bool {
        self.reply.is_some()
    }

    /// A character typed in the reply box (half of one, for an emoji).
    pub fn on_char(&mut self, unit: u16) {
        let Some(r) = &mut self.reply else { return };
        self.dirty = true;
        match unit {
            // Ctrl+V: the clipboard's text, on one line.
            0x16 => {
                let clip = crate::tools::win::clipboard_text().unwrap_or_default();
                for c in clip.chars() {
                    r.push(if c.is_control() { ' ' } else { c });
                }
            }
            // Ctrl+Backspace: all of it.
            0x7F => r.text.clear(),
            _ => r.unit(unit),
        }
    }

    /// A key pressed in the reply box.
    pub fn on_key(&mut self, vk: u16, gfx: &Gfx) -> Option<Action> {
        let r = self.reply.as_mut()?;
        self.dirty = true;
        match vk {
            0x08 => {
                r.text.pop();
            }
            0x0D => return self.send(gfx),
            0x1B => {
                if self.waiting.is_empty() {
                    self.end_reply();
                    self.arm();
                } else {
                    self.next(gfx);
                }
            }
            _ => {}
        }
        None
    }

    /// Sends what's typed.
    fn send(&mut self, gfx: &Gfx) -> Option<Action> {
        let text = self.reply.as_ref().map(|r| r.text.trim().to_string()).filter(|t| !t.is_empty())?;
        let item = self.item.clone()?;
        self.next(gfx);
        Some(Action::Did(item, Did::Reply(text)))
    }

    // ----------------------------------------------------------- drawing --

    pub fn wants_frame(&self) -> bool {
        self.dirty || self.pop.wants_frame()
    }

    pub fn step(&mut self, dt: f32) -> bool {
        self.pop.step(dt)
    }

    pub fn render(&mut self, gfx: &mut Gfx) -> Result<()> {
        self.dirty = false;
        // (Clicked, it still shows what it said as it shrinks away.)
        let Some(n) = self.item.clone() else { return self.pop.render(gfx, |_, _, _| {}) };
        let mut hits = Vec::new();
        let (hovered, more) = (self.hovered, self.more + self.waiting.len());
        let (reply, icon) = (self.reply.as_ref(), self.icon.as_mut());
        let (text_h, height) = (self.text_h, self.height);
        let shown = self.pop.render(gfx, |p, f, alpha| {
            let white = |a: f32| Color::white(a * alpha);
            if hovered.is_some() {
                p.rrect(6.0, 4.0, W - 12.0, height - 10.0, 10.0, white(0.04));
            }
            let app = if more > 0 { format!("{}  \u{b7}  {} more", n.app, more) } else { n.app.clone() };
            let (x, w) = text_box(icon.is_some());
            if let Some(b) = icon.and_then(|i| i.bitmap(p)) {
                p.image(&b, PAD, PAD, ICON, ICON, alpha);
            }
            p.text(&app, &f.small, x, 10.0, w - CLOSE, 18.0, Align::Left, white(0.6));
            p.text(&n.title, &f.body, x, 30.0, w, 22.0, Align::Left, white(0.95));
            match n.note() {
                None => p.text(&n.body, &f.small, x, 54.0, w, 34.0, Align::Left, white(0.72)),
                Some(note) => {
                    if !note.title.is_empty() {
                        p.text_wrap(&note.text, &f.small, x, 54.0, w, text_h, white(0.72));
                    }
                    let y = height - ROW - 14.0;
                    match reply {
                        Some(r) => draw_reply(p, f, r, note, y, hovered, alpha, &mut hits),
                        None => draw_buttons(p, f, note, y, hovered, alpha, &mut hits),
                    }
                }
            }
            // The ×, which only puts the banner away.
            let (cx, cy) = (W - CLOSE / 2.0 - 10.0, CLOSE / 2.0 + 6.0);
            if hovered == Some(Hot::Close) {
                p.rrect(cx - CLOSE / 2.0, cy - CLOSE / 2.0, CLOSE, CLOSE, 6.0, white(0.1));
            }
            let a = if hovered.is_some() { 0.8 } else { 0.4 };
            p.line(cx - 4.5, cy - 4.5, cx + 4.5, cy + 4.5, white(a), 1.3);
            p.line(cx + 4.5, cy - 4.5, cx - 4.5, cy + 4.5, white(a), 1.3);
        });
        self.hits = hits;
        shown
    }
}

impl Icon {
    fn bitmap(&mut self, p: &Painter) -> Option<windows::Win32::Graphics::Direct2D::ID2D1Bitmap> {
        if self.bitmap.as_ref().is_none_or(|(g, _)| *g != p.generation()) {
            self.bitmap = p.bitmap(self.px, self.px, &self.pixels).map(|b| (p.generation(), b));
        }
        self.bitmap.as_ref().map(|(_, b)| b.clone())
    }
}

impl Reply {
    fn push(&mut self, c: char) {
        if self.text.chars().count() < REPLY_MAX {
            self.text.push(c);
        }
    }

    /// Half a character, or a whole one: Windows sends an emoji as two.
    fn unit(&mut self, unit: u16) {
        let first = self.half.take();
        if (0xD800..0xDC00).contains(&unit) {
            self.half = Some(unit);
            return;
        }
        for c in char::decode_utf16(first.into_iter().chain([unit])).flatten() {
            if !c.is_control() {
                self.push(c);
            }
        }
    }
}

/// How wide each button is, `room` between them all: as wide as its text
/// wants, the widest giving way when they don't fit.
fn widths(want: &[f32], room: f32) -> Vec<f32> {
    let mut sorted = want.to_vec();
    sorted.sort_by(f32::total_cmp);
    let (mut left, mut max) = (room, f32::MAX);
    for (i, w) in sorted.iter().enumerate() {
        // An even share of what the narrower ones left.
        let share = left / (sorted.len() - i) as f32;
        if *w > share {
            max = share;
            break;
        }
        left -= w;
    }
    want.iter().map(|w| w.min(max)).collect()
}

fn draw_buttons(
    p: &Painter,
    f: &Fonts,
    note: &Note,
    y: f32,
    hovered: Option<Hot>,
    alpha: f32,
    hits: &mut Vec<(Hot, f32, f32, f32, f32)>,
) {
    let mut list = Vec::new();
    if !note.reply.is_empty() {
        list.push((Hot::Reply, "Reply"));
    }
    list.extend(note.actions.iter().enumerate().map(|(i, a)| (Hot::Button(i), a.as_str())));
    list.push((Hot::Dismiss, "Dismiss"));
    let room = W - PAD * 2.0 - GAP * (list.len() - 1) as f32;
    let want: Vec<f32> = list.iter().map(|(_, s)| (p.measure(s, &f.small) + 26.0).max(56.0)).collect();
    let mut x = PAD;
    for (i, ((hot, label), w)) in list.into_iter().zip(widths(&want, room)).enumerate() {
        let on = hovered == Some(hot);
        // The first is what it's for: answering, or the package's main button.
        let fill = if i == 0 && hot != Hot::Dismiss {
            theme::accent().alpha(alpha * if on { 1.0 } else { 0.88 })
        } else {
            Color::white(alpha * if on { 0.15 } else { 0.09 })
        };
        p.rrect(x, y, w, ROW, 8.0, fill);
        p.text(label, &f.small, x + 8.0, y, w - 16.0, ROW, Align::Center, Color::white(0.95 * alpha));
        hits.push((hot, x, y, w, ROW));
        x += w + GAP;
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_reply(
    p: &Painter,
    f: &Fonts,
    r: &Reply,
    note: &Note,
    y: f32,
    hovered: Option<Hot>,
    alpha: f32,
    hits: &mut Vec<(Hot, f32, f32, f32, f32)>,
) {
    let (x, w) = (PAD, W - PAD * 2.0);
    let accent = theme::accent();
    p.rrect(x, y, w, ROW, 8.0, Color::white(alpha * if r.keys { 0.11 } else { 0.08 }));
    if r.keys {
        p.rrect(x + 6.0, y + ROW - 2.0, w - 12.0, 2.0, 1.0, accent.alpha(alpha));
    }
    let (tx, room) = (x + 12.0, w - 24.0 - ROW);
    if r.text.is_empty() {
        p.text(&note.reply, &f.label, tx + 3.0, y, room - 3.0, ROW, Align::Left, Color::white(0.4 * alpha));
    }
    // Longer than the box, the end of it shows: where you're typing.
    let tw = p.measure(&r.text, &f.label);
    let from = tx - (tw + 2.0 - room).max(0.0);
    p.clip(tx - 1.0, y, room + 2.0, ROW);
    p.text(&r.text, &f.label, from, y, tw + 40.0, ROW, Align::Left, Color::white(0.95 * alpha));
    if r.keys {
        p.line(from + tw + 1.0, y + 8.0, from + tw + 1.0, y + ROW - 8.0, Color::white(0.95 * alpha), 1.2);
    }
    p.unclip();
    // Send.
    let (sx, ready) = (x + w - ROW, !r.text.trim().is_empty());
    if hovered == Some(Hot::Send) && ready {
        p.rrect(sx + 3.0, y + 3.0, ROW - 6.0, ROW - 8.0, 6.0, Color::white(0.12 * alpha));
    }
    let c = if ready { accent.alpha(alpha) } else { Color::white(0.35 * alpha) };
    p.glyph_at(0xE724, sx + ROW / 2.0, y + ROW / 2.0 - 1.0, 14.0, c);
    hits.push((Hot::Send, sx, y, ROW, ROW));
    hits.push((Hot::Field, x, y, w - ROW, ROW));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_share_the_row() {
        assert_eq!(widths(&[60.0, 80.0], 300.0), [60.0, 80.0]);
        // The long one gives way, the short ones don't.
        assert_eq!(widths(&[60.0, 200.0, 70.0], 250.0), [60.0, 120.0, 70.0]);
        assert_eq!(widths(&[200.0, 60.0, 150.0], 200.0), [70.0, 60.0, 70.0]);
        let even = widths(&[100.0, 100.0, 100.0], 150.0);
        assert!(even.iter().all(|w| (w - 50.0).abs() < 0.01));
        assert!(widths(&[90.0, 80.0, 70.0, 60.0], 120.0).iter().all(|w| (w - 30.0).abs() < 0.01));
    }

    #[test]
    fn types_emoji() {
        let mut r = Reply::default();
        for unit in "ok \u{1F44D}\u{8}\r!".encode_utf16() {
            r.unit(unit);
        }
        assert_eq!(r.text, "ok \u{1F44D}!");
        // Half an emoji on its own is nothing.
        r.unit(0xD83D);
        r.unit(b'a' as u16);
        assert_eq!(r.text, "ok \u{1F44D}!a");
    }
}
