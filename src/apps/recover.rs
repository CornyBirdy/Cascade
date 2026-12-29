//! Offering unsaved work back, inside the app's own window. An app opens
//! blank as usual; when there's work left behind (see `drafts`), a slim
//! strip above its status line says so and stays until it's dismissed. The
//! app makes room for it, so it covers nothing. More than one is a list to
//! pick from, in place of the page. Once dismissed they're still there, for
//! a while, behind a small button on the status line.

use std::collections::HashMap;

use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;

use super::{style, Kit, Look};
use crate::drafts::{self, Meta};
use crate::gfx::{Align, Fonts, Painter};
use crate::theme::Depth;

/// The strip's height, and the space over it.
const STRIP: f32 = 38.0;
const GAP: f32 = 6.0;
const ROW: f32 = 68.0;
const ROW_GAP: f32 = 6.0;
/// The list's own title, over its rows.
const HEAD: f32 = 62.0;

/// Button ids (an app's own stay clear of `FIRST..`).
const FIRST: u32 = 9000;
const BLOCK: u32 = 9000;
const SHOW: u32 = 9001;
const DISMISS: u32 = 9002;
const BACK: u32 = 9003;
const LIST: u32 = 9004;
const TAKE: u32 = 9100;
const DELETE: u32 = 9200;
const END: u32 = 9300;

/// What a press asks of the app.
pub enum Act {
    /// Bring this draft back.
    Take(Meta),
    /// Only how it shows changed (the app's page may have to move).
    Shown,
}

pub struct Recover {
    app: &'static str,
    /// What one's called, and several ("note", "notes").
    one: &'static str,
    many: &'static str,
    list: Vec<Meta>,
    /// The strip is up, and the list is open.
    strip: bool,
    open: bool,
    scroll: f32,
    /// How far the list can scroll, as it was last drawn.
    most: f32,
    /// The row whose bin was pressed: once more deletes it.
    sure: Option<String>,
    thumbs: HashMap<String, Option<ID2D1Bitmap>>,
}

impl Recover {
    pub fn new(app: &'static str, one: &'static str, many: &'static str) -> Recover {
        let list = drafts::left(app);
        let strip = list.iter().any(|m| !m.seen);
        Recover { app, one, many, list, strip, open: false, scroll: 0.0, most: 0.0, sure: None, thumbs: HashMap::new() }
    }

    /// The room to leave for the strip, over the status line.
    pub fn height(&self) -> f32 {
        if self.strip && !self.open {
            STRIP + GAP
        } else {
            0.0
        }
    }

    /// The list is open, in place of the app's page.
    pub fn listing(&self) -> bool {
        self.open
    }

    pub fn close(&mut self) {
        self.open = false;
        self.sure = None;
    }

    /// The ones the strip is about.
    fn fresh(&self) -> impl Iterator<Item = &Meta> {
        self.list.iter().filter(|m| !m.seen)
    }

    /// The strip, `x` to `x + w`, its foot at `bottom` (the status line's top).
    pub fn draw_strip(&self, p: &Painter, f: &Fonts, x: f32, w: f32, bottom: f32, kit: &mut Kit) {
        if self.height() == 0.0 {
            return;
        }
        let n = self.fresh().count();
        let (text, button) = match self.fresh().next() {
            Some(m) if n == 1 => {
                let when = crate::panelinfo::ago(m.time());
                let what = match m.name() {
                    Some(name) => format!("{name} has changes that weren't saved"),
                    None if self.app == drafts::NOTEPAD => {
                        format!("You have a {} that wasn't saved: \u{201c}{}\u{201d}", self.one, m.preview)
                    }
                    None => format!("You have a {} that wasn't saved", self.one),
                };
                (format!("{what}  \u{b7}  {when}"), "Recover")
            }
            _ => (format!("You have {n} {} that weren't saved", self.many), "See them"),
        };
        strip(p, f, x, w, bottom, &text, button, (SHOW, DISMISS), kit);
    }

    /// The small button on the status line that opens the list, its right
    /// end at `right`: only while there's something in it and no strip.
    /// Answers where it starts.
    pub fn draw_button(&self, p: &Painter, f: &Fonts, right: f32, y: f32, h: f32, kit: &mut Kit) -> f32 {
        if self.list.is_empty() || self.strip || self.open {
            return right;
        }
        let label = format!("Unsaved {} ({})", self.many, self.list.len());
        let w = p.measure(&label, &f.body) + 40.0;
        kit.button(p, f, right - w, y, w, h, &label, Some(0xE81C), Look::Plain, LIST);
        right - w
    }

    /// The list, over the app's page.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_list(&mut self, p: &Painter, f: &Fonts, x: f32, y: f32, w: f32, h: f32, kit: &mut Kit) {
        if !self.open {
            return;
        }
        let st = style();
        // Nothing under it can be clicked.
        kit.hit(x, y, w, h, BLOCK);
        kit.button(p, f, x + 12.0, y + 12.0, 34.0, 34.0, "", Some(0xE72B), Look::Plain, BACK);
        let tx = x + 56.0;
        let title = format!("Unsaved {}", self.many);
        p.text(&title, &f.title, tx, y + 8.0, w - 72.0, 24.0, Align::Left, st.ink(0.95));
        let kept = format!("Kept on this PC for {} days, then deleted", drafts::KEEP_DAYS);
        p.text(&kept, &f.small, tx, y + 32.0, w - 72.0, 18.0, Align::Left, st.ink(0.6));
        let (top, tall) = (y + HEAD, h - HEAD - 8.0);
        self.most = (self.list.len() as f32 * (ROW + ROW_GAP) - ROW_GAP + 8.0 - tall).max(0.0);
        self.scroll = self.scroll.clamp(0.0, self.most);
        p.clip(x + 1.0, top - 2.0, w - 2.0, tall + 2.0);
        let pictures = self.app != drafts::NOTEPAD;
        for (i, m) in self.list.iter().enumerate() {
            let ry = top + 2.0 + i as f32 * (ROW + ROW_GAP) - self.scroll;
            if ry + ROW < top || ry > top + tall {
                continue;
            }
            let (rx, rw) = (x + 14.0, w - 28.0);
            st.surface(p, rx, ry, rw, ROW, st.r(ROW, 8.0), Depth::Raised);
            // A picture's small copy, or a note's icon.
            let mut lx = rx + 14.0;
            if pictures {
                let (bw, bh) = (84.0, ROW - 16.0);
                let app = self.app;
                let bmp = self.thumbs.entry(m.id.clone()).or_insert_with(|| {
                    let (px, tw, th) = drafts::thumbnail(app, m)?;
                    p.bitmap(tw, th, &px)
                });
                if let Some(b) = bmp {
                    let size = unsafe { b.GetPixelSize() };
                    let (tw, th) = (size.width as f32, size.height as f32);
                    let k = (bw / tw).min(bh / th);
                    let (tw, th) = (tw * k, th * k);
                    p.image(b, lx + (bw - tw) / 2.0, ry + (ROW - th) / 2.0, tw, th, 1.0);
                }
                lx += bw + 14.0;
            } else {
                p.glyph_at(0xE70B, lx + 10.0, ry + ROW / 2.0, 20.0, st.ink(0.7));
                lx += 34.0;
            }
            let sure = self.sure.as_deref() == Some(m.id.as_str());
            let right = rx + rw - 12.0;
            let bin = if sure { 74.0 } else { 34.0 };
            let take = 86.0;
            let tw = right - bin - take - 18.0 - lx;
            // What it was, then how it ended and when.
            let (title, more) = match m.name() {
                Some(n) => (n, m.preview.as_str()),
                None if pictures => ("Untitled".to_string(), m.preview.as_str()),
                None => (m.preview.clone(), ""),
            };
            p.text(&title, &f.body, lx, ry + 12.0, tw, 22.0, Align::Left, st.ink(0.95));
            let how = if m.discarded { "Closed without saving" } else { "Cut off before it was saved" };
            let mut about = format!("{how}  \u{b7}  {}", crate::panelinfo::ago(m.time()));
            if !more.is_empty() {
                about = format!("{about}  \u{b7}  {more}");
            }
            p.text(&about, &f.small, lx, ry + 35.0, tw, 18.0, Align::Left, st.ink(0.6));
            // Rows scrolled half out keep their buttons out of the title.
            if ry >= top - 4.0 && ry + ROW <= top + tall + 4.0 {
                let by = ry + (ROW - 34.0) / 2.0;
                let i = i as u32;
                kit.button(p, f, right - bin - 6.0 - take, by, take, 34.0, "Recover", None, Look::Key, TAKE + i);
                if sure {
                    kit.button(p, f, right - bin, by, bin, 34.0, "Delete?", None, Look::Danger, DELETE + i);
                } else {
                    kit.button(p, f, right - bin, by, bin, 34.0, "", Some(0xE74D), Look::Plain, DELETE + i);
                }
            }
        }
        p.unclip();
    }

    /// Whether a button is one of these.
    pub fn owns(id: u32) -> bool {
        (FIRST..END).contains(&id)
    }

    pub fn press(&mut self, id: u32) -> Act {
        let sure = self.sure.take();
        match id {
            SHOW => {
                let fresh: Vec<Meta> = self.fresh().cloned().collect();
                match <[Meta; 1]>::try_from(fresh) {
                    Ok([m]) => return self.take(m),
                    Err(_) => self.show_list(),
                }
            }
            DISMISS => {
                drafts::dismiss(self.app, &mut self.list);
                self.strip = false;
            }
            LIST => self.show_list(),
            BACK => self.open = false,
            TAKE..DELETE => {
                if let Some(m) = self.list.get((id - TAKE) as usize).cloned() {
                    return self.take(m);
                }
            }
            DELETE..END => {
                if let Some(m) = self.list.get((id - DELETE) as usize).cloned() {
                    if sure.as_deref() == Some(m.id.as_str()) {
                        drafts::forget(self.app, &m.id);
                        self.drop_row(&m.id);
                    } else {
                        self.sure = Some(m.id);
                    }
                }
            }
            _ => {}
        }
        Act::Shown
    }

    /// Opens the list, looked up afresh (another window may have taken some).
    fn show_list(&mut self) {
        self.list = drafts::left(self.app);
        self.thumbs.clear();
        self.scroll = 0.0;
        self.open = !self.list.is_empty();
        self.strip = self.strip && self.fresh().count() > 0;
    }

    fn take(&mut self, m: Meta) -> Act {
        self.drop_row(&m.id);
        self.open = false;
        Act::Take(m)
    }

    fn drop_row(&mut self, id: &str) {
        self.list.retain(|m| m.id != id);
        self.strip = self.strip && self.fresh().count() > 0;
        self.open &= !self.list.is_empty();
    }

    pub fn wheel(&mut self, delta: i32) -> bool {
        self.scroll = (self.scroll - delta as f32 * 0.6).clamp(0.0, self.most);
        self.open
    }
}

/// A slim strip across the foot of a page: what happened, one thing to do
/// about it, and a cross to be rid of it.
#[allow(clippy::too_many_arguments)]
pub fn strip(
    p: &Painter,
    f: &Fonts,
    x: f32,
    w: f32,
    bottom: f32,
    text: &str,
    button: &str,
    (act, dismiss): (u32, u32),
    kit: &mut Kit,
) {
    let st = style();
    let y = bottom - STRIP;
    st.surface(p, x, y, w, STRIP, st.r(STRIP, 8.0), Depth::Raised);
    // A click on the strip itself does nothing to the page.
    kit.hit(x, y - GAP, w, STRIP + GAP, BLOCK);
    p.glyph_at(0xE81C, x + 22.0, y + STRIP / 2.0, 16.0, st.accent);
    let bw = p.measure(button, &f.body) + 28.0;
    let bx = x + w - 6.0 - 28.0 - 6.0 - bw;
    p.text(text, &f.body, x + 42.0, y, bx - x - 54.0, STRIP, Align::Left, st.ink(0.88));
    kit.button(p, f, bx, y + 5.0, bw, 28.0, button, None, Look::Key, act);
    kit.button(p, f, x + w - 34.0, y + 5.0, 28.0, 28.0, "", Some(0xE711), Look::Plain, dismiss);
}

/// The room `strip` takes, for an app that shows one of its own.
pub const STRIP_ROOM: f32 = STRIP + GAP;
