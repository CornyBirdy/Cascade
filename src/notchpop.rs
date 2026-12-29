//! The notch's pop-up look and motion, for pop-ups that aren't the notch
//! itself: the snap layouts under a maximise button, a notification, the
//! desktop switch. Each one is drawn as the notch draws its own pop-ups
//! (volume, a device, a timer), so everything that pops up in Cascade looks
//! like it came out of the notch:
//!
//! - It hangs from a line: a screen edge (the notch's own spot), or the
//!   bottom of the thing it belongs to (a maximise button). Against that line
//!   it's flat, with square corners; only its free corners are round.
//! - In the notch's style: black with the notch's concave ears where it meets
//!   a screen edge (the classic notch), or the lip's glass panel, in the same
//!   glass, tint and corner radius as the lip.
//! - It grows out of the line on the notch's own springs, from the width of
//!   what it hangs from, its content laid out at full size so that growing
//!   uncovers it, and fading in as the notch's content does. Going, it
//!   shrinks back into the line.
//!
//! Off with `popup_animation` (or every animation, or Windows' Animation
//! effects): it's simply there, and simply gone.

use std::sync::Mutex;

use windows::core::Result;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{MonitorFromRect, MONITOR_DEFAULTTONULL};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::backdrop::Backdrop;
use crate::gfx::{Color, Edge, Fonts, Gfx, Layer, Painter};
use crate::spring::Spring;
use crate::theme;

/// Width of the concave flares joining the notch to the screen edge.
pub const EAR: f32 = 9.0;
/// The classic notch's colour.
pub const BLACK: Color = Color(0.0, 0.0, 0.0, 1.0);

/// The notch's springs: its size, its corners, and its content fading in.
/// The notch and every pop-up use these, so they move alike.
pub fn size_spring(v: f32) -> Spring {
    Spring::new(v, 420.0, 32.0).pixels()
}

pub fn radius_spring(v: f32) -> Spring {
    Spring::new(v, 420.0, 34.0).pixels()
}

pub fn fade_spring(v: f32) -> Spring {
    Spring::new(v, 260.0, 30.0)
}

/// How the notch looks, for pop-ups to look the same (set from the config).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    /// The lip (a glass panel) rather than the classic black notch.
    pub lip: bool,
    /// The Blur setting, the Tint slider and the panels' corner radius.
    pub acrylic: bool,
    pub opacity: f32,
    pub radius: f32,
    /// Whether pop-ups grow out (`popup_animation`, every animation, and
    /// Windows' Animation effects).
    pub animate: bool,
}

static STYLE: Mutex<Style> = Mutex::new(Style { lip: true, acrylic: true, opacity: 0.55, radius: 8.0, animate: true });

pub fn set_style(s: Style) {
    if let Ok(mut g) = STYLE.lock() {
        *g = s;
    }
}

pub fn style() -> Style {
    STYLE.lock().map(|g| *g).unwrap_or(Style { lip: true, acrylic: true, opacity: 0.55, radius: 8.0, animate: true })
}

/// Whether pop-ups grow out now (also checks Windows' Animation effects,
/// which can change while Cascade runs).
pub fn animates() -> bool {
    style().animate && crate::snapanim::windows_animates()
}

/// Where a pop-up hangs from (screen pixels).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Anchor {
    /// `Top`: it hangs down from `line`; `Bottom`: it stands up on it.
    pub edge: Edge,
    /// Its middle along the line, and the line.
    pub centre: i32,
    pub line: i32,
    /// How far along the line it may go (a screen's left and right).
    pub span: (i32, i32),
    /// Whether the line is a screen edge: the classic notch's ears flare into
    /// a screen edge, but not into a button.
    pub flush: bool,
}

/// Where everything is in one frame.
#[derive(Clone, Copy, Debug, Default)]
pub struct Frame {
    /// The window (screen pixels).
    pub pos: POINT,
    pub pw: i32,
    pub ph: i32,
    /// The body in the window, and where the content starts (layout units).
    pub bx: f32,
    pub by: f32,
    pub bw: f32,
    pub bh: f32,
    pub ox: f32,
    pub oy: f32,
}

pub struct Pop {
    pub hwnd: HWND,
    layer: Layer,
    backdrop: Backdrop,
    style: Style,
    /// Whether the backdrop blurs (false with Blur off, or the black notch).
    blurred: bool,
    w: Spring,
    h: Spring,
    r: Spring,
    fade: Spring,
    anchor: Anchor,
    k: f32,
    /// The content's size, and the width it grows from and back into.
    size: (f32, f32),
    from_w: f32,
    open: bool,
    visible: bool,
    last: Frame,
    pub dirty: bool,
}

impl Pop {
    pub fn new(hwnd: HWND, backdrop: Backdrop) -> Self {
        let mut p = Self {
            hwnd,
            layer: Layer::default(),
            backdrop,
            style: style(),
            blurred: false,
            w: size_spring(0.0),
            h: size_spring(0.0),
            r: radius_spring(0.0),
            fade: fade_spring(0.0),
            anchor: Anchor { edge: Edge::Top, centre: 0, line: 0, span: (0, 0), flush: false },
            k: 1.0,
            size: (0.0, 0.0),
            from_w: 0.0,
            open: false,
            visible: false,
            last: Frame::default(),
            dirty: false,
        };
        p.configure();
        p
    }

    /// Takes up the notch's current look.
    pub fn configure(&mut self) {
        self.style = style();
        // The classic notch is solid black: no blur behind it.
        self.blurred = self.style.lip
            && theme::style_backdrop(&self.backdrop, self.style.acrylic, self.style.opacity, self.style.radius);
        if !self.style.lip {
            self.backdrop.hide();
        }
        self.r.set(self.radius_for(self.size.1));
        self.dirty = true;
    }

    /// Corner radius for a pop-up `h` deep: the lip's, or the notch's
    /// pop-ups' (about two fifths of its depth, at most the open notch's).
    fn radius_for(&self, h: f32) -> f32 {
        if self.style.lip {
            self.style.radius
        } else {
            (h * 0.4).clamp(8.0, 30.0)
        }
    }

    /// Brings it out of `anchor`, `size` big (layout units at scaling `k`),
    /// growing from `from_w` wide. Already out, it moves and resizes to suit.
    pub fn open(&mut self, anchor: Anchor, k: f32, size: (f32, f32), from_w: f32) {
        let animate = animates();
        let fresh = !self.open || self.anchor.edge != anchor.edge || !self.visible;
        self.anchor = anchor;
        self.k = k.max(0.1);
        self.size = size;
        self.from_w = from_w.max(0.0);
        self.open = true;
        if fresh {
            self.w.snap(self.from_w.min(size.0));
            self.h.snap(0.0);
            self.r.snap(0.0);
            self.fade.snap(0.0);
        }
        self.w.set(size.0);
        self.h.set(size.1);
        self.r.set(self.radius_for(size.1));
        self.fade.set(1.0);
        if !animate {
            self.w.snap(size.0);
            self.h.snap(size.1);
            self.r.snap(self.radius_for(size.1));
            self.fade.snap(1.0);
        }
        if !self.visible {
            self.visible = true;
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            }
        }
        unsafe {
            // Over the notch, when it hangs from the notch's spot.
            let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
        self.dirty = true;
    }

    /// Shrinks it back into its line (it's hidden once there).
    pub fn close(&mut self) {
        if !self.open {
            return;
        }
        self.open = false;
        self.w.set(self.from_w.min(self.size.0));
        self.h.set(0.0);
        self.r.set(0.0);
        self.fade.set(0.0);
        if !animates() {
            self.hide_now();
        }
        self.dirty = true;
    }

    /// Gone at once.
    pub fn hide_now(&mut self) {
        self.open = false;
        self.visible = false;
        self.h.snap(0.0);
        self.fade.snap(0.0);
        self.backdrop.hide();
        self.layer.release();
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn visible(&self) -> bool {
        self.visible
    }

    pub fn wants_frame(&self) -> bool {
        self.visible
            && (self.dirty || !self.w.settled() || !self.h.settled() || !self.r.settled() || !self.fade.settled())
    }

    pub fn step(&mut self, dt: f32) -> bool {
        let mut moving = self.w.step(dt);
        moving |= self.h.step(dt);
        moving |= self.r.step(dt);
        self.fade.step(dt) || moving
    }

    /// How far its content has faded in (0 to 1).
    pub fn alpha(&self) -> f32 {
        self.fade.value.clamp(0.0, 1.0)
    }

    /// Where it is and how big, now.
    pub fn frame(&self) -> Frame {
        let ear = if self.style.lip || !self.anchor.flush { 0.0 } else { EAR };
        layout(self.anchor, self.k, self.w.value, self.h.value, self.size, ear)
    }

    /// Screen point `p` in the content's layout units, as last drawn (None
    /// off the body).
    pub fn to_content(&self, p: POINT) -> Option<(f32, f32)> {
        let f = self.last;
        let (x, y) = ((p.x - f.pos.x) as f32 / self.k, (p.y - f.pos.y) as f32 / self.k);
        let on = x >= f.bx && x < f.bx + f.bw && y >= f.by && y < f.by + f.bh;
        (self.visible && on).then_some((x - f.ox, y - f.oy))
    }

    /// The same for a point in the window's client pixels.
    pub fn client_to_content(&self, x: i32, y: i32) -> Option<(f32, f32)> {
        let f = self.last;
        self.to_content(POINT { x: f.pos.x + x, y: f.pos.y + y })
    }

    /// Where it will be once fully out (screen pixels).
    pub fn full_rect(&self) -> RECT {
        let f = layout(self.anchor, self.k, self.size.0, self.size.1, self.size, 0.0);
        RECT { left: f.pos.x, top: f.pos.y, right: f.pos.x + f.pw, bottom: f.pos.y + f.ph }
    }

    /// Where its content is once fully out (screen pixels): what something
    /// on another thread can hit-test against.
    pub fn content_rect(&self) -> RECT {
        let f = layout(self.anchor, self.k, self.size.0, self.size.1, self.size, 0.0);
        let (x, y) = (f.pos.x + (f.ox * self.k).round() as i32, f.pos.y + (f.oy * self.k).round() as i32);
        let (w, h) = ((self.size.0 * self.k).round() as i32, (self.size.1 * self.k).round() as i32);
        RECT { left: x, top: y, right: x + w, bottom: y + h }
    }

    /// Draws a frame: the body in the notch's style, then `content` (given
    /// the painter, the fonts and how far it has faded in), laid out from
    /// (0, 0) at its full size and clipped to the body as it grows.
    pub fn render(&mut self, gfx: &mut Gfx, content: impl FnOnce(&Painter, &Fonts, f32)) -> Result<()> {
        self.dirty = false;
        if !self.visible {
            return Ok(());
        }
        if !self.open && self.h.value < 0.5 && self.h.settled() {
            self.hide_now();
            return Ok(());
        }
        let f = self.frame();
        self.last = f;
        let k = self.k;
        let lip = self.style.lip;
        let r = self.r.value;
        let a = self.anchor;
        // The panel runs past the line by more than its corner radius, so only
        // its free corners are round (the glass's too).
        let above = r + 2.0;
        let (fy, fh) = match a.edge {
            Edge::Bottom => (f.by, f.bh + above),
            _ => (f.by - above, f.bh + above),
        };
        let blurred = lip && self.blurred && self.alpha() > theme::GLASS_FROM * 0.5;
        let glass = blurred.then(|| {
            let px = |v: f32| (v * k).round() as i32;
            let body = RECT {
                left: f.pos.x + px(f.bx),
                top: f.pos.y + px(f.by),
                right: f.pos.x + px(f.bx + f.bw),
                bottom: f.pos.y + px(f.by + f.bh),
            };
            let full = RECT { top: f.pos.y + px(fy), bottom: f.pos.y + px(fy + fh), ..body };
            // Past a screen edge is off every screen; past a button is on one,
            // so there the glass keeps to the body, cut to the panel's shape.
            let strip = match a.edge {
                Edge::Bottom => RECT { top: body.bottom, ..full },
                _ => RECT { bottom: body.top, ..full },
            };
            let covered = !unsafe { MonitorFromRect(&strip, MONITOR_DEFAULTTONULL) }.is_invalid();
            if covered {
                let shape = RECT {
                    left: full.left - body.left,
                    top: full.top - body.top,
                    right: full.right - body.left,
                    bottom: full.bottom - body.top,
                };
                (body, Some((shape, px(r))))
            } else {
                (full, None)
            }
        });
        if glass.is_none() {
            self.backdrop.hide();
        }
        let alpha = self.alpha();
        gfx.begin(&mut self.layer, f.pw, f.ph, k)?;
        {
            let p = gfx.painter();
            if lip {
                theme::panel(&p, f.bx, fy, f.bw, fh, r, blurred, self.style.opacity, 0.97, 1.0);
            } else {
                let ear = if a.flush { EAR } else { 0.0 };
                let base = if a.edge == Edge::Bottom { f.ph as f32 / k } else { 0.0 };
                p.notch(a.edge, base, f.bx, f.bw, f.bh, r, ear, BLACK);
            }
            if alpha > 0.01 && f.bh > 4.0 && f.bw > 4.0 {
                p.clip(f.bx, f.by, f.bw, f.bh);
                p.translate(f.ox, f.oy);
                content(&p, &gfx.fonts, alpha);
                p.translate(0.0, 0.0);
                p.unclip();
            }
        }
        let shown = gfx.present(&self.layer, self.hwnd, f.pos, f.pw, f.ph, 255);
        // After the frame is on its way, so the two windows move together.
        if let Some((rect, shape)) = glass {
            if self.backdrop.track(rect, shape, self.hwnd) {
                self.dirty = true;
            }
        }
        shown
    }
}

/// Where a pop-up `bw` x `bh` (layout units at scaling `k`) is, hanging
/// from `a`, with `ear` wide flares, its content `size` big.
fn layout(a: Anchor, k: f32, bw: f32, bh: f32, size: (f32, f32), ear: f32) -> Frame {
    let bw = bw.max(1.0);
    let bh = bh.max(0.0);
    let mut pw = ((bw + 2.0 * ear) * k).ceil() as i32 + 2;
    if pw % 2 != 0 {
        pw += 1; // an even size about a whole-pixel centre never jitters
    }
    let ph = ((bh * k).ceil() as i32).max(1);
    let half = pw / 2;
    // Kept on the screen: near an end it grows away from the corner.
    let centre = a.centre.clamp(a.span.0 + half, (a.span.1 - half).max(a.span.0 + half));
    let pos = match a.edge {
        Edge::Bottom => POINT { x: centre - half, y: a.line - ph },
        _ => POINT { x: centre - half, y: a.line },
    };
    let (ww, wh) = (pw as f32 / k, ph as f32 / k);
    let (tw, th) = size;
    let (by, oy) = match a.edge {
        Edge::Bottom => (wh - bh, wh - th),
        _ => (0.0, 0.0),
    };
    Frame { pos, pw, ph, bx: ww / 2.0 - bw / 2.0, by, bw, bh, ox: ww / 2.0 - tw / 2.0, oy: (oy * k).round() / k }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(edge: Edge, centre: i32) -> Anchor {
        Anchor { edge, centre, line: 100, span: (0, 1000), flush: false }
    }

    #[test]
    fn hangs_from_its_line() {
        let f = layout(at(Edge::Top, 500), 1.0, 200.0, 50.0, (200.0, 80.0), 0.0);
        assert_eq!(f.pos.y, 100);
        assert_eq!((f.by, f.oy), (0.0, 0.0));
        // Standing on it, the content is laid out from its far end, so the
        // part nearest the line shows first as it grows.
        let f = layout(at(Edge::Bottom, 500), 1.0, 200.0, 50.0, (200.0, 80.0), 0.0);
        assert_eq!(f.pos.y + f.ph, 100);
        assert_eq!(f.by, 0.0);
        assert_eq!(f.oy, -30.0);
    }

    #[test]
    fn kept_on_the_screen() {
        for centre in [-50, 5, 500, 990, 1200] {
            let f = layout(at(Edge::Top, centre), 1.5, 300.0, 50.0, (300.0, 80.0), EAR);
            assert!(f.pos.x >= 0 && f.pos.x + f.pw <= 1000, "{centre}");
        }
    }

    #[test]
    fn content_centred_on_the_body() {
        let f = layout(at(Edge::Top, 500), 1.25, 120.0, 40.0, (300.0, 80.0), EAR);
        let body_mid = f.bx + f.bw / 2.0;
        let content_mid = f.ox + 150.0;
        assert!((body_mid - content_mid).abs() < 0.01);
    }
}
