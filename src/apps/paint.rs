//! Paint (`cascade.exe --paint [picture]`), as Windows' own: a pencil, a
//! soft brush, an eraser, fill, a colour picker, lines, rectangles and
//! ellipses (filled or not), a palette and any colour, sizes, undo and redo
//! (Ctrl+Z, Ctrl+Y), zoom (Ctrl+wheel, or the buttons), and New, Open, Save
//! and Save as (PNG or JPEG). Ctrl+V pastes a picture from the clipboard as
//! a floating piece to drag into place (Enter or a click elsewhere puts it
//! down, Esc drops it), Ctrl+C copies the picture, and the menu at the end
//! of the bar resizes the canvas (cropping or stretching) and rotates or
//! flips the picture.
//!
//! With a pen or drawing tablet plugged in, a Pen group on the ribbon turns
//! on pen smoothing for the Pencil, Brush and Eraser (`penstab`), and its
//! menu sets the style (Smooth or Rope), the strength and the rest. The
//! settings are kept in Cascade's config (`paint_smooth*`).
//!
//! A picture that isn't saved is kept as a draft, and offered back by the
//! next window (see `drafts`, `recover`), which opens blank as ever.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VK_BACK, VK_CONTROL, VK_ESCAPE, VK_RETURN, VK_SHIFT, VK_TAB,
};

use super::penstab::{self, Stab, Style};
use super::recover::{Act, Recover};
use super::{App, Ctx, Kit, Look, Mouse, FRAME};
use crate::drafts::{self, Body, Keeper};
use crate::gfx::{Align, Color, Fonts, Painter};
use crate::theme::Depth;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Tool {
    Pencil,
    Brush,
    Eraser,
    Fill,
    Picker,
    Line,
    Rect,
    Ellipse,
}

const TOOLS: [(Tool, u32, &str); 8] = [
    (Tool::Pencil, 0xE70F, "Pencil"),
    (Tool::Brush, 0xE771, "Brush"),
    (Tool::Eraser, 0xE75C, "Eraser"),
    (Tool::Fill, 0xE8CF, "Fill"),
    (Tool::Picker, 0xEF3C, "Pick"),
    (Tool::Line, 0xE738, "Line"),
    (Tool::Rect, 0xE739, "Rectangle"),
    (Tool::Ellipse, 0xEA3A, "Ellipse"),
];

/// 0xRRGGBB.
const PALETTE: [u32; 14] = [
    0x000000, 0x7F7F7F, 0xFFFFFF, 0xC3C3C3, 0xED1C24, 0xFF7F27, 0xFFF200, 0x22B14C, 0x00A2E8, 0x3F48CC, 0xA349A4,
    0xB97A57, 0xFFAEC9, 0x99D9EA,
];

#[derive(Clone)]
struct Canvas {
    w: i32,
    h: i32,
    /// 0xAARRGGBB, opaque.
    px: Vec<u32>,
}

impl Canvas {
    fn new(w: i32, h: i32) -> Self {
        Canvas { w, h, px: vec![0xFFFF_FFFF; (w * h) as usize] }
    }

    fn get(&self, x: i32, y: i32) -> Option<u32> {
        (x >= 0 && y >= 0 && x < self.w && y < self.h).then(|| self.px[(y * self.w + x) as usize])
    }

    /// Blends `c` over a pixel, `a` (0..1) of the way.
    fn put(&mut self, x: i32, y: i32, c: u32, a: f32) {
        if x < 0 || y < 0 || x >= self.w || y >= self.h || a <= 0.0 {
            return;
        }
        let i = (y * self.w + x) as usize;
        if a >= 1.0 {
            self.px[i] = 0xFF00_0000 | c;
            return;
        }
        let d = self.px[i];
        let mix = |s: u32| {
            let (cs, ds) = (((c >> s) & 0xFF) as f32, ((d >> s) & 0xFF) as f32);
            ((ds + (cs - ds) * a).round() as u32) << s
        };
        self.px[i] = 0xFF00_0000 | mix(16) | mix(8) | mix(0);
    }

    /// A round dab of radius `r` at (cx, cy): hard, or soft at the edge.
    fn dab(&mut self, cx: f32, cy: f32, r: f32, c: u32, soft: bool) {
        let r = r.max(0.5);
        let (x0, x1) = ((cx - r - 1.0).floor() as i32, (cx + r + 1.0).ceil() as i32);
        let (y0, y1) = ((cy - r - 1.0).floor() as i32, (cy + r + 1.0).ceil() as i32);
        for y in y0..=y1 {
            for x in x0..=x1 {
                let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
                let a =
                    if soft { (1.0 - d / r).clamp(0.0, 1.0).powf(1.5) * 0.35 } else { (r + 0.5 - d).clamp(0.0, 1.0) };
                self.put(x, y, c, a);
            }
        }
    }

    /// Dabs along a line.
    fn stroke(&mut self, a: (f32, f32), b: (f32, f32), r: f32, c: u32, soft: bool) {
        let len = (b.0 - a.0).hypot(b.1 - a.1);
        let step = (r * if soft { 0.25 } else { 0.4 }).max(0.5);
        let n = (len / step).ceil().max(1.0) as i32;
        for i in 0..=n {
            let t = i as f32 / n as f32;
            self.dab(a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t, r, c, soft);
        }
    }

    fn rect(&mut self, a: (f32, f32), b: (f32, f32), r: f32, c: u32, fill: bool) {
        let (l, t, rr, bb) = (a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1));
        if fill {
            for y in t as i32..=bb as i32 {
                for x in l as i32..=rr as i32 {
                    self.put(x, y, c, 1.0);
                }
            }
        } else {
            self.stroke((l, t), (rr, t), r, c, false);
            self.stroke((rr, t), (rr, bb), r, c, false);
            self.stroke((rr, bb), (l, bb), r, c, false);
            self.stroke((l, bb), (l, t), r, c, false);
        }
    }

    fn ellipse(&mut self, a: (f32, f32), b: (f32, f32), r: f32, c: u32, fill: bool) {
        let (cx, cy) = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
        let (rx, ry) = (((b.0 - a.0) / 2.0).abs().max(0.5), ((b.1 - a.1) / 2.0).abs().max(0.5));
        if fill {
            for y in (cy - ry) as i32..=(cy + ry) as i32 {
                let dy = (y as f32 + 0.5 - cy) / ry;
                if dy.abs() > 1.0 {
                    continue;
                }
                let half = rx * (1.0 - dy * dy).sqrt();
                for x in (cx - half) as i32..=(cx + half) as i32 {
                    self.put(x, y, c, 1.0);
                }
            }
        } else {
            let n = ((rx + ry) * 2.0).max(24.0) as i32;
            let mut prev = (cx + rx, cy);
            for i in 1..=n {
                let t = i as f32 / n as f32 * std::f32::consts::TAU;
                let p = (cx + rx * t.cos(), cy + ry * t.sin());
                self.stroke(prev, p, r, c, false);
                prev = p;
            }
        }
    }

    /// Fills the area of one colour round (x, y) with `c`.
    fn fill(&mut self, x: i32, y: i32, c: u32) {
        let Some(target) = self.get(x, y) else { return };
        let c = 0xFF00_0000 | c;
        if target == c {
            return;
        }
        let near = |p: u32| {
            let d = |s: u32| (((p >> s) & 0xFF) as i32 - ((target >> s) & 0xFF) as i32).abs();
            d(16) + d(8) + d(0) < 24
        };
        let mut stack = vec![(x, y)];
        while let Some((x, y)) = stack.pop() {
            let row = (y * self.w) as usize;
            let mut l = x;
            while l > 0 && near(self.px[row + (l - 1) as usize]) {
                l -= 1;
            }
            let mut r = x;
            while r + 1 < self.w && near(self.px[row + (r + 1) as usize]) {
                r += 1;
            }
            for xx in l..=r {
                self.px[row + xx as usize] = c;
                for ny in [y - 1, y + 1] {
                    if ny >= 0 && ny < self.h && near(self.px[(ny * self.w + xx) as usize]) {
                        stack.push((xx, ny));
                    }
                }
            }
        }
    }

    fn bytes(&self) -> Vec<u8> {
        self.px.iter().flat_map(|p| p.to_le_bytes()).collect()
    }

    /// The canvas at `w`×`h`: cut off or extended with white (the picture
    /// stays at the top left), or stretched to fit.
    fn resized(&self, w: i32, h: i32, stretch: bool) -> Canvas {
        let mut out = Canvas::new(w, h);
        if stretch {
            for y in 0..h {
                let fy = ((y as f32 + 0.5) * self.h as f32 / h as f32 - 0.5).clamp(0.0, (self.h - 1) as f32);
                let (y0, ty) = (fy.floor() as i32, fy.fract());
                for x in 0..w {
                    let fx = ((x as f32 + 0.5) * self.w as f32 / w as f32 - 0.5).clamp(0.0, (self.w - 1) as f32);
                    let (x0, tx) = (fx.floor() as i32, fx.fract());
                    let at = |xx: i32, yy: i32| self.px[(yy.min(self.h - 1) * self.w + xx.min(self.w - 1)) as usize];
                    let (a, b, c, d) = (at(x0, y0), at(x0 + 1, y0), at(x0, y0 + 1), at(x0 + 1, y0 + 1));
                    let mix = |s: u32| {
                        let ch = |p: u32| ((p >> s) & 0xFF) as f32;
                        let top = ch(a) + (ch(b) - ch(a)) * tx;
                        let bottom = ch(c) + (ch(d) - ch(c)) * tx;
                        ((top + (bottom - top) * ty).round() as u32) << s
                    };
                    out.px[(y * w + x) as usize] = 0xFF00_0000 | mix(16) | mix(8) | mix(0);
                }
            }
        } else {
            for y in 0..h.min(self.h) {
                for x in 0..w.min(self.w) {
                    out.px[(y * w + x) as usize] = self.px[(y * self.w + x) as usize];
                }
            }
        }
        out
    }

    /// Turned a quarter, clockwise or not.
    fn rotated(&self, clockwise: bool) -> Canvas {
        let mut out = Canvas::new(self.h, self.w);
        for y in 0..self.h {
            for x in 0..self.w {
                let (nx, ny) = if clockwise { (self.h - 1 - y, x) } else { (y, self.w - 1 - x) };
                out.px[(ny * self.h + nx) as usize] = self.px[(y * self.w + x) as usize];
            }
        }
        out
    }

    /// Mirrored left to right, or top to bottom.
    fn flipped(&self, horizontal: bool) -> Canvas {
        let mut out = Canvas::new(self.w, self.h);
        for y in 0..self.h {
            for x in 0..self.w {
                let (nx, ny) = if horizontal { (self.w - 1 - x, y) } else { (x, self.h - 1 - y) };
                out.px[(ny * self.w + nx) as usize] = self.px[(y * self.w + x) as usize];
            }
        }
        out
    }

    /// `piece` laid over the canvas with its top left at (x, y).
    fn blit(&mut self, piece: &Canvas, x: i32, y: i32) {
        for py in 0..piece.h {
            for px in 0..piece.w {
                let (cx, cy) = (x + px, y + py);
                if cx >= 0 && cy >= 0 && cx < self.w && cy < self.h {
                    self.px[(cy * self.w + cx) as usize] = piece.px[(py * piece.w + px) as usize];
                }
            }
        }
    }
}

/// A picture on the clipboard (a DIB: 24 or 32 bits), as a canvas. A 32-bit
/// picture with see-through parts is laid over white.
fn clipboard_picture(owner: HWND) -> Option<Canvas> {
    use windows::Win32::System::DataExchange::*;
    use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    const CF_DIB: u32 = 8;
    unsafe {
        if IsClipboardFormatAvailable(CF_DIB).is_err() || OpenClipboard(Some(owner)).is_err() {
            return None;
        }
        let mut found = None;
        if let Ok(h) = GetClipboardData(CF_DIB) {
            let g = windows::Win32::Foundation::HGLOBAL(h.0);
            let size = GlobalSize(g);
            let at = GlobalLock(g) as *const u8;
            if !at.is_null() && size > 40 {
                found = dib_canvas(std::slice::from_raw_parts(at, size));
            }
            let _ = GlobalUnlock(g);
        }
        let _ = CloseClipboard();
        found
    }
}

/// A DIB (header then pixels) as a canvas.
fn dib_canvas(b: &[u8]) -> Option<Canvas> {
    let u32_at = |o: usize| b.get(o..o + 4).map(|v| u32::from_le_bytes([v[0], v[1], v[2], v[3]]));
    let (head, w, h) = (u32_at(0)? as usize, u32_at(4)? as i32, u32_at(8)? as i32);
    let bits = b.get(14..16).map(|v| u16::from_le_bytes([v[0], v[1]]))? as usize;
    let compression = u32_at(16)?;
    let used = u32_at(32).unwrap_or(0) as usize;
    if head < 40 || w <= 0 || h == 0 || !(bits == 24 || bits == 32) || !(compression == 0 || compression == 3) {
        return None;
    }
    let (rows, top_down) = (h.unsigned_abs() as i32, h < 0);
    if w > 16000 || rows > 16000 {
        return None;
    }
    let masks = if compression == 3 && head == 40 { 12 } else { 0 };
    let start = head + masks + used * 4;
    let stride = (w as usize * bits).div_ceil(32) * 4;
    if b.len() < start + stride * rows as usize {
        return None;
    }
    let bytes = bits / 8;
    // A 32-bit picture whose alpha is all 0 has none (the byte is unused).
    let alpha =
        bits == 32 && (0..rows as usize).any(|y| (0..w as usize).any(|x| b[start + y * stride + x * 4 + 3] != 0));
    let mut c = Canvas::new(w, rows);
    for y in 0..rows as usize {
        let src = if top_down { y } else { rows as usize - 1 - y };
        for x in 0..w as usize {
            let o = start + src * stride + x * bytes;
            let a = if alpha { b[o + 3] as u32 } else { 255 };
            let ch = |v: u8| (v as u32 * a + 255 * (255 - a)) / 255;
            c.px[y * w as usize + x] = 0xFF00_0000 | ch(b[o + 2]) << 16 | ch(b[o + 1]) << 8 | ch(b[o]);
        }
    }
    Some(c)
}

/// A picture pasted, not yet put down: it's dragged into place.
struct Floating {
    piece: Canvas,
    /// Its top left on the canvas.
    at: (f32, f32),
    /// How big it's shown on the canvas (resized with the handles; the
    /// piece itself is only scaled to this when it's put down).
    size: (f32, f32),
    /// Where in it the pointer holds it, while it's dragged.
    grab: Option<(f32, f32)>,
    /// A handle being dragged (0..8, left to right then top to bottom, the
    /// middle one unused) and the piece's (left, top, right, bottom) when
    /// the drag began.
    resize: Option<(usize, (f32, f32, f32, f32))>,
}

/// The size of a handle on a pasted picture, in pixels (a bit more to hit).
const HANDLE: f32 = 10.0;

impl Floating {
    /// The handle at screen point (x, y), the picture drawn at (px, py) at `s`.
    fn handle_at(&self, px: f32, py: f32, s: f32, x: f32, y: f32) -> Option<usize> {
        let (w, h) = (self.size.0 * s, self.size.1 * s);
        let (fx, fy) = (px + self.at.0 * s, py + self.at.1 * s);
        (0..9).filter(|i| *i != 4).find(|i| {
            let (hx, hy) = (fx + w * (*i % 3) as f32 / 2.0, fy + h * (*i / 3) as f32 / 2.0);
            (x - hx).abs() <= HANDLE && (y - hy).abs() <= HANDLE
        })
    }

    /// Puts the piece down on `c`, where and as big as it's shown.
    fn lay_on(&self, c: &mut Canvas) {
        let (w, h) = ((self.size.0.round() as i32).max(1), (self.size.1.round() as i32).max(1));
        let (x, y) = (self.at.0.round() as i32, self.at.1.round() as i32);
        if (w, h) == (self.piece.w, self.piece.h) {
            c.blit(&self.piece, x, y);
        } else {
            c.blit(&self.piece.resized(w, h, true), x, y);
        }
    }

    /// Drags handle `i` (from the picture's `start` rectangle) to canvas
    /// point `at`: the corners keep its shape (Shift lets them go), the
    /// sides move one edge.
    fn drag_handle(&mut self, i: usize, start: (f32, f32, f32, f32), at: (f32, f32), free: bool) {
        let (mut l, mut t, mut r, mut b) = start;
        let (hx, hy) = (i % 3, i / 3);
        match hx {
            0 => l = at.0.min(r - 1.0),
            2 => r = at.0.max(l + 1.0),
            _ => {}
        }
        match hy {
            0 => t = at.1.min(b - 1.0),
            2 => b = at.1.max(t + 1.0),
            _ => {}
        }
        if hx != 1 && hy != 1 && !free {
            // A corner: both sides by the same factor, from the opposite corner.
            let (w0, h0) = (start.2 - start.0, start.3 - start.1);
            let k = ((r - l) / w0).max((b - t) / h0).max(1.0 / w0.min(h0));
            let (w, h) = (w0 * k, h0 * k);
            if hx == 0 {
                l = r - w;
            } else {
                r = l + w;
            }
            if hy == 0 {
                t = b - h;
            } else {
                b = t + h;
            }
        }
        self.at = (l, t);
        self.size = (r - l, b - t);
    }
}

/// The Resize canvas box: what's typed in each side, which is being typed in,
/// and whether the picture stretches to fit.
struct Dialog {
    size: [String; 2],
    field: usize,
    stretch: bool,
}

/// Pen smoothing's settings, as kept in Cascade's config.
struct PenSet {
    on: bool,
    style: Style,
    /// 1 to 100.
    strength: f32,
    /// Draw the rest of the line to the pen when it lifts.
    finish: bool,
    /// Show where the line is being pulled from.
    guide: bool,
    /// Smooth the mouse's strokes too.
    mouse: bool,
}

impl PenSet {
    fn load() -> PenSet {
        let c = crate::config::Config::load();
        PenSet {
            on: c.paint_smooth,
            style: Style::parse(&c.paint_smooth_style),
            strength: c.paint_smooth_strength,
            finish: c.paint_smooth_finish,
            guide: c.paint_smooth_guide,
            mouse: c.paint_smooth_mouse,
        }
    }

    fn put(key: &str, on: bool) {
        crate::config::Config::set(key, if on { "true" } else { "false" });
    }

    /// What the status line says while it's on ("Pen smoothing: Rope, 40").
    fn summary(&self) -> String {
        let style = match self.style {
            Style::Smooth => "Smooth",
            Style::Rope => "Rope",
        };
        format!("Pen smoothing: {style}, {:.0}", self.strength)
    }
}

/// Whether a pen is plugged in: a tablet Cascade's own driver has connected,
/// or a pen Windows knows (a Wacom, a pen screen, a laptop's pen).
fn pen_plugged_in() -> bool {
    use windows::Win32::UI::Controls::{
        POINTER_DEVICE_INFO, POINTER_DEVICE_TYPE_EXTERNAL_PEN, POINTER_DEVICE_TYPE_INTEGRATED_PEN,
    };
    use windows::Win32::UI::Input::Pointer::GetPointerDevices;
    if crate::tablet::connected() {
        return true;
    }
    unsafe {
        let mut n = 0u32;
        if GetPointerDevices(&mut n, None).is_err() || n == 0 {
            return false;
        }
        let mut list: Vec<POINTER_DEVICE_INFO> = (0..n).map(|_| POINTER_DEVICE_INFO::default()).collect();
        if GetPointerDevices(&mut n, Some(list.as_mut_ptr())).is_err() {
            return false;
        }
        list.iter().take(n as usize).any(|d| {
            d.pointerDeviceType == POINTER_DEVICE_TYPE_EXTERNAL_PEN
                || d.pointerDeviceType == POINTER_DEVICE_TYPE_INTEGRATED_PEN
        })
    }
}

/// Whether the mouse message being handled came from a pen: Windows marks
/// the ones it makes from pen input (and not touch), and Cascade's tablet
/// driver marks its own in mouse mode.
fn from_pen() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::GetMessageExtraInfo;
    const MI_WP_SIGNATURE: u32 = 0xFF51_5700;
    const TOUCH: u32 = 0x80;
    let extra = unsafe { GetMessageExtraInfo() }.0 as u32;
    (extra & 0xFFFF_FF00 == MI_WP_SIGNATURE && extra & TOUCH == 0) || extra == crate::tablet::PEN_MOUSE_TAG as u32
}

/// How often to look whether a pen came or went.
const PEN_LOOK: Duration = Duration::from_millis(1500);

struct Paint {
    canvas: Canvas,
    undo: Vec<Canvas>,
    redo: Vec<Canvas>,
    tool: Tool,
    colour: u32,
    size: f32,
    fill_shapes: bool,
    zoom: f32,
    /// Where the canvas was drawn: (x, y, scale).
    view: (f32, f32, f32),
    drag: Option<((f32, f32), (f32, f32))>,
    before: Option<Vec<u32>>,
    bmp: Option<ID2D1Bitmap>,
    path: Option<PathBuf>,
    /// The file's `drafts::stamp` when it was opened or saved.
    base: u64,
    /// What to call it until it has a file: a recovered picture's old name.
    named: Option<String>,
    dirty: bool,
    /// The draft of what isn't saved, and the ones other windows left behind.
    draft: Keeper,
    rec: Recover,
    hwnd: HWND,
    /// A pasted picture waiting to be put down, and its bitmap.
    floating: Option<Floating>,
    float_bmp: Option<ID2D1Bitmap>,
    dialog: Option<Dialog>,
    /// The pointer over the canvas, in canvas pixels (for the status line
    /// and the brush's outline), and the window's size when last drawn.
    pointer: Option<(f32, f32)>,
    win: (f32, f32),
    /// Pen smoothing's settings.
    pen: PenSet,
    /// A pen is plugged in (the Pen group shows), and when that was looked at.
    pen_here: bool,
    pen_looked: Instant,
    /// A stroke has come marked as the pen's: from now on, unmarked ones are
    /// the mouse's (before, there's no telling them apart).
    pen_seen: bool,
    /// The stroke being smoothed, and when its line last moved.
    stab: Option<Stab>,
    stab_at: Instant,
    /// The Pen smoothing menu is open: where it is (x, y, w, h), where its
    /// group sits on the ribbon, the strength slider's track (x, y, w) and
    /// whether the slider is held.
    pen_menu: bool,
    pen_rect: (f32, f32, f32, f32),
    pen_anchor: f32,
    pen_track: Option<(f32, f32, f32)>,
    pen_slide: bool,
}

/// The ribbon along the top (a card, with each group's name under it).
const BAR: f32 = 96.0;
/// The status line along the bottom.
const STATUS: f32 = 34.0;
/// Space between the window's edge and its cards.
const EDGE: f32 = 8.0;
/// Space round the canvas inside the workspace.
const MARGIN: f32 = 24.0;

/// The workspace the canvas sits in, sunk back under the ribbon: (x, y, w, h),
/// with `strip` left under it for the recovery strip.
fn workspace(w: f32, h: f32, strip: f32) -> (f32, f32, f32, f32) {
    (EDGE, BAR, (w - 2.0 * EDGE).max(40.0), (h - BAR - STATUS - strip).max(40.0))
}

/// Where the canvas can be shown: the workspace less its margin.
fn area(w: f32, h: f32, strip: f32) -> (f32, f32, f32, f32) {
    let (x, y, ww, wh) = workspace(w, h, strip);
    (x + MARGIN, y + MARGIN, (ww - 2.0 * MARGIN).max(20.0), (wh - 2.0 * MARGIN).max(20.0))
}
const T_TOOL: u32 = 100;
const T_COLOUR: u32 = 200;
const T_MORE: u32 = 250;
const T_SIZE_DOWN: u32 = 260;
const T_SIZE_UP: u32 = 261;
const T_FILLED: u32 = 262;
const T_NEW: u32 = 1;
const T_OPEN: u32 = 2;
const T_SAVE: u32 = 3;
const T_SAVE_AS: u32 = 4;
const T_UNDO: u32 = 5;
const T_REDO: u32 = 6;
const T_ZOOM_OUT: u32 = 7;
const T_ZOOM_IN: u32 = 8;
const T_IMAGE: u32 = 270;
const T_FIT: u32 = 271;
const T_DLG_BLOCK: u32 = 300;
const T_DLG_OK: u32 = 301;
const T_DLG_CANCEL: u32 = 302;
const T_DLG_W: u32 = 303;
const T_DLG_H: u32 = 304;
const T_DLG_STRETCH: u32 = 305;
const T_PEN: u32 = 320;
const T_PEN_MENU: u32 = 321;
const T_PEN_ON: u32 = 322;
const T_PEN_SMOOTH: u32 = 323;
const T_PEN_ROPE: u32 = 324;
const T_PEN_FINISH: u32 = 325;
const T_PEN_GUIDE: u32 = 326;
const T_PEN_MOUSE: u32 = 327;
/// The Pen smoothing menu's width.
const PEN_W: f32 = 320.0;
/// The biggest a side of the canvas can be.
const MAX_SIDE: i32 = 6000;

fn colour_of(c: u32) -> Color {
    Color(((c >> 16) & 255) as f32 / 255.0, ((c >> 8) & 255) as f32 / 255.0, (c & 255) as f32 / 255.0, 1.0)
}

impl Paint {
    fn to_canvas(&self, x: f32, y: f32) -> (f32, f32) {
        let (vx, vy, s) = self.view;
        ((x - vx) / s, (y - vy) / s)
    }

    /// The Pen group shows: a pen is (or was) there, or the mouse is smoothed too.
    fn pen_group(&self) -> bool {
        self.pen_here || self.pen_seen || self.pen.mouse
    }

    /// The paint tools' pen: its radius, colour and whether it's soft.
    fn ink(&self) -> (f32, u32, bool) {
        let c = if self.tool == Tool::Eraser { 0xFFFFFF } else { self.colour };
        (self.size / 2.0, c, self.tool == Tool::Brush)
    }

    /// Carries the stroke on to `to` (window pixels, where the smoothed line has got to).
    fn stroke_to(&mut self, to: (f32, f32)) {
        let Some((from, last)) = self.drag else { return };
        let at = self.to_canvas(to.0, to.1);
        let (r, c, soft) = self.ink();
        self.canvas.stroke(last, at, r, c, soft);
        self.drag = Some((from, at));
        self.changed();
    }

    /// Sets the strength from the slider at window x.
    fn slide_to(&mut self, x: f32) {
        if let Some((tx, _, tw)) = self.pen_track {
            let t = ((x - tx) / tw).clamp(0.0, 1.0);
            self.pen.strength = (1.0 + t * 99.0).round();
        }
    }

    fn pen_press(&mut self, id: u32) {
        let p = &mut self.pen;
        match id {
            T_PEN | T_PEN_ON => {
                p.on = !p.on;
                PenSet::put("paint_smooth", p.on);
            }
            T_PEN_MENU => self.pen_menu = !self.pen_menu,
            T_PEN_SMOOTH | T_PEN_ROPE => {
                p.style = if id == T_PEN_ROPE { Style::Rope } else { Style::Smooth };
                crate::config::Config::set("paint_smooth_style", p.style.name());
                // Picking a style means wanting it.
                if !p.on {
                    p.on = true;
                    PenSet::put("paint_smooth", true);
                }
            }
            T_PEN_FINISH => {
                p.finish = !p.finish;
                PenSet::put("paint_smooth_finish", p.finish);
            }
            T_PEN_GUIDE => {
                p.guide = !p.guide;
                PenSet::put("paint_smooth_guide", p.guide);
            }
            T_PEN_MOUSE => {
                p.mouse = !p.mouse;
                PenSet::put("paint_smooth_mouse", p.mouse);
            }
            _ => {}
        }
    }

    /// The Pen smoothing menu, dropped from its group on the ribbon.
    fn draw_pen_menu(&mut self, p: &Painter, f: &Fonts, w: f32, kit: &mut Kit) {
        let st = super::style();
        let pad = 16.0;
        let iw = PEN_W - 2.0 * pad;
        let help = match self.pen.style {
            Style::Smooth => "Evens out a shaky line. It trails the pen a little, more as the strength goes up.",
            Style::Rope => "The line only moves once the pen pulls it, like a string, so small wobbles never reach it.",
        };
        let help_h = p.wrap_height(help, &f.small, iw).ceil() + 2.0;
        let mh = pad + 32.0 + 10.0 + 32.0 + 6.0 + help_h + 10.0 + 24.0 + 28.0 + 8.0 + 3.0 * 36.0 + 10.0;
        let x = self.pen_anchor.min(w - PEN_W - EDGE).max(EDGE);
        let y = BAR - 6.0;
        self.pen_rect = (x, y, PEN_W, mh);
        let r = st.r(mh, 10.0);
        for i in 1..=6 {
            let g = i as f32 * 2.0;
            p.rrect(x - g, y - g + 4.0, PEN_W + 2.0 * g, mh + 2.0 * g, r + g, Color(0.0, 0.0, 0.0, 0.04));
        }
        p.rrect(x, y, PEN_W, mh, r, st.popup);
        p.stroke_rrect(x + 0.5, y + 0.5, PEN_W - 1.0, mh - 1.0, r, st.line(), 1.0);
        let (lx, mut ry) = (x + pad, y + pad);
        // Title, and the switch for the whole thing.
        p.text("Pen smoothing", &f.title, lx, ry, iw - 60.0, 32.0, Align::Left, st.ink(0.95));
        switch(p, x + PEN_W - pad - 40.0, ry + 6.0, self.pen.on);
        kit.hit(x + PEN_W - pad - 56.0, ry, 56.0, 32.0, T_PEN_ON);
        ry += 32.0 + 10.0;
        // Style: two segments.
        p.text("Style", &f.body, lx, ry, 100.0, 32.0, Align::Left, st.ink(0.85));
        let (sw, sx) = (88.0, x + PEN_W - pad - 176.0);
        p.rrect(sx, ry, 2.0 * sw, 32.0, st.r(32.0, 6.0), st.wash(0.06));
        for (i, (style, label, id)) in
            [(Style::Smooth, "Smooth", T_PEN_SMOOTH), (Style::Rope, "Rope", T_PEN_ROPE)].iter().enumerate()
        {
            let bx = sx + i as f32 * sw;
            let picked = self.pen.style == *style;
            let (hot, _) = kit.lit(*id);
            if picked {
                p.rrect(bx + 2.0, ry + 2.0, sw - 4.0, 28.0, st.r(28.0, 5.0), st.accent);
            } else if hot {
                p.rrect(bx + 2.0, ry + 2.0, sw - 4.0, 28.0, st.r(28.0, 5.0), st.wash(0.07));
            }
            let ink = if picked { st.on_accent } else { st.ink(0.88) };
            p.text(label, &f.body, bx, ry, sw, 32.0, Align::Center, ink);
            kit.hit(bx, ry, sw, 32.0, *id);
        }
        ry += 32.0 + 6.0;
        p.text_wrap(help, &f.small, lx, ry, iw, help_h, st.ink(0.6));
        ry += help_h + 10.0;
        // Strength: what it means in this style, then the slider.
        let what = match self.pen.style {
            Style::Smooth => format!("{:.0}", self.pen.strength),
            Style::Rope => {
                format!("{:.0} \u{b7} {:.0} px rope", self.pen.strength, penstab::rope_px(self.pen.strength))
            }
        };
        p.text("Strength", &f.body, lx, ry, 120.0, 24.0, Align::Left, st.ink(0.85));
        p.text(&what, &f.body, lx + 120.0, ry, iw - 120.0, 24.0, Align::Right, st.ink(0.7));
        ry += 24.0;
        let (tx, tw, ty) = (lx + 8.0, iw - 16.0, ry + 14.0);
        let t = ((self.pen.strength - 1.0) / 99.0).clamp(0.0, 1.0);
        p.rrect(tx, ty - 2.0, tw, 4.0, 2.0, st.wash(0.18));
        p.rrect(tx, ty - 2.0, tw * t, 4.0, 2.0, st.accent);
        p.circle(tx + tw * t, ty, if self.pen_slide { 9.0 } else { 8.0 }, st.ink(0.95));
        p.circle(tx + tw * t, ty, if self.pen_slide { 4.0 } else { 5.0 }, st.accent);
        self.pen_track = Some((tx, ty, tw));
        ry += 28.0 + 8.0;
        p.line(lx, ry - 4.0, lx + iw, ry - 4.0, st.line(), 1.0);
        // The rest, a switch each.
        for (label, on, id) in [
            ("Finish the line at the pen when it lifts", self.pen.finish, T_PEN_FINISH),
            ("Show where the line is pulled from", self.pen.guide, T_PEN_GUIDE),
            ("Smooth the mouse too", self.pen.mouse, T_PEN_MOUSE),
        ] {
            let (hot, _) = kit.lit(id);
            if hot {
                p.rrect(lx - 6.0, ry, iw + 12.0, 36.0, st.r(36.0, 6.0), st.wash(0.05));
            }
            p.text(label, &f.body, lx, ry, iw - 52.0, 36.0, Align::Left, st.ink(0.85));
            switch(p, lx + iw - 40.0, ry + 8.0, on);
            kit.hit(lx - 6.0, ry, iw + 12.0, 36.0, id);
            ry += 36.0;
        }
    }

    fn snapshot(&mut self) {
        self.undo.push(self.canvas.clone());
        if self.undo.len() > 40 {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.dirty = true;
    }

    fn changed(&mut self) {
        self.bmp = None;
        self.draft.touch();
    }

    /// Whether there's anything here that would be lost (a pasted picture not
    /// put down yet counts).
    fn unsaved(&self) -> bool {
        self.dirty || self.floating.is_some()
    }

    /// Writes the draft if there are changes it doesn't have (or drops it, if
    /// there's nothing left to keep).
    fn keep_draft(&mut self) {
        if !self.draft.behind() {
            return;
        }
        if !self.unsaved() {
            self.draft.saved();
            return;
        }
        let mut c = self.canvas.clone();
        if let Some(f) = &self.floating {
            f.lay_on(&mut c);
        }
        // A picture with only a name keeps that, with no file to match (stamp 0).
        let named = self.named.as_ref().map(PathBuf::from);
        let base = if self.path.is_some() { self.base } else { 0 };
        let size = format!("{} \u{d7} {} px", c.w, c.h);
        self.draft.keep(self.path.as_ref().or(named.as_ref()), base, size, Body::Picture { px: c.px, w: c.w, h: c.h });
    }

    /// Done with what's in the window: saved, or left unsaved on purpose (its
    /// draft stays behind).
    fn let_go(&mut self) {
        if self.unsaved() {
            self.draft.let_go();
        } else {
            self.draft.saved();
        }
    }

    /// Shows `c` as a picture just opened.
    fn start_with(&mut self, c: Canvas) {
        self.canvas = c;
        self.undo.clear();
        self.redo.clear();
        self.floating = None;
        self.float_bmp = None;
        self.zoom = 0.0;
        self.changed();
    }

    /// Brings a draft back: here, if this window hasn't been used, or in one
    /// of its own.
    fn recover(&mut self, id: &str) {
        if self.unsaved() || self.path.is_some() || !self.undo.is_empty() {
            crate::appwin::launch(&["--paint", "--recover", id]);
            return;
        }
        let Some(m) = self.draft.adopt(id) else { return };
        let Some((px, w, h)) = drafts::picture(drafts::PAINT, &m) else {
            self.draft.put_back();
            return;
        };
        self.start_with(Canvas { w, h, px: px.into_iter().map(|p| p | 0xFF00_0000).collect() });
        self.path = m.target();
        self.named = m.name();
        self.base = m.stamp;
        self.dirty = true;
    }

    /// The picture's name (or what it was called), if it has one.
    fn name(&self) -> Option<String> {
        let file = self.path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned());
        file.or_else(|| self.named.clone())
    }

    /// Puts a pasted picture down where it is.
    fn commit(&mut self) {
        if let Some(f) = self.floating.take() {
            self.snapshot();
            f.lay_on(&mut self.canvas);
            self.float_bmp = None;
            self.changed();
        }
    }

    /// Pastes the clipboard's picture as a floating piece at the top left of
    /// what's showing; the canvas grows if it's too small for it.
    fn paste(&mut self) {
        let Some(piece) = clipboard_picture(self.hwnd) else { return };
        self.commit();
        if piece.w > self.canvas.w || piece.h > self.canvas.h {
            self.snapshot();
            self.canvas = self.canvas.resized(self.canvas.w.max(piece.w), self.canvas.h.max(piece.h), false);
            self.changed();
        }
        let (vx, vy, s) = self.view;
        let (ax, ay, _, _) = area(self.win.0, self.win.1, self.rec.height());
        // The top left of the visible canvas (the canvas's own, when it all shows).
        let at = (
            ((ax - vx) / s).max(0.0).min((self.canvas.w - piece.w) as f32),
            ((ay - vy) / s).max(0.0).min((self.canvas.h - piece.h) as f32),
        );
        self.float_bmp = None;
        let size = (piece.w as f32, piece.h as f32);
        self.floating = Some(Floating { piece, at, size, grab: None, resize: None });
        self.draft.touch();
    }

    /// The picture on the clipboard (a pasted piece waiting is put down first).
    fn copy(&mut self) {
        self.commit();
        unsafe {
            crate::snip::copy_image(Some(self.hwnd), &self.canvas.px, self.canvas.w, self.canvas.h);
        }
    }

    /// Replaces the canvas with `c` (undoable).
    fn replace(&mut self, c: Canvas) {
        self.snapshot();
        self.canvas = c;
        self.zoom = 0.0;
        self.changed();
    }

    fn apply_dialog(&mut self) {
        let Some(d) = self.dialog.take() else { return };
        let side = |s: &str| s.parse::<i32>().ok().filter(|v| *v >= 1).map(|v| v.min(MAX_SIDE));
        if let (Some(w), Some(h)) = (side(&d.size[0]), side(&d.size[1])) {
            if (w, h) != (self.canvas.w, self.canvas.h) {
                let c = self.canvas.resized(w, h, d.stretch);
                self.replace(c);
            }
        }
    }

    fn draw_dialog(&self, p: &Painter, f: &Fonts, w: f32, h: f32, kit: &mut Kit, d: &Dialog) {
        let st = super::style();
        // The rest of the window is out of reach while it's open.
        p.rrect(0.0, 0.0, w, h, 0.0, Color(0.0, 0.0, 0.0, if st.dark { 0.5 } else { 0.3 }));
        kit.hit(0.0, 0.0, w, h, T_DLG_BLOCK);
        let (cw, ch) = (340.0, 232.0);
        let (x, y) = ((w - cw) / 2.0, (h - ch) / 2.0);
        for i in 1..=6 {
            let g = i as f32 * 2.0;
            p.rrect(x - g, y - g + 4.0, cw + 2.0 * g, ch + 2.0 * g, st.r(ch, 10.0) + g, Color(0.0, 0.0, 0.0, 0.04));
        }
        let r = st.r(ch, 10.0);
        p.rrect(x, y, cw, ch, r, st.popup);
        p.stroke_rrect(x + 0.5, y + 0.5, cw - 1.0, ch - 1.0, r, st.line(), 1.0);
        p.text("Resize canvas", &f.title, x + 20.0, y + 12.0, cw - 40.0, 30.0, Align::Left, st.ink(0.95));
        for (i, label) in ["Width", "Height"].iter().enumerate() {
            let fy = y + 58.0 + i as f32 * 46.0;
            p.text(label, &f.body, x + 20.0, fy, 70.0, 34.0, Align::Left, st.ink(0.75));
            let on = d.field == i;
            p.rrect(x + 96.0, fy, 130.0, 34.0, 6.0, if on { st.field() } else { st.wash(0.06) });
            if on {
                p.rrect(x + 96.0, fy + 32.0, 130.0, 2.0, 1.0, st.accent);
            }
            let text = format!("{}{}", d.size[i], if on { "\u{2502}" } else { "" });
            p.text(&text, &f.body, x + 106.0, fy, 114.0, 34.0, Align::Left, st.ink(0.95));
            p.text("pixels", &f.small, x + 236.0, fy, 70.0, 34.0, Align::Left, st.ink(0.5));
            kit.hit(x + 96.0, fy, 130.0, 34.0, T_DLG_W + i as u32);
        }
        // Stretch the picture to fit, or cut it off / add white.
        let ty = y + 150.0;
        let (bx, by) = (x + 20.0, ty);
        p.rrect(bx, by, 18.0, 18.0, 4.0, if d.stretch { st.accent } else { st.wash(0.08) });
        p.stroke_rrect(bx + 0.5, by + 0.5, 17.0, 17.0, 4.0, st.ink(0.3), 1.0);
        if d.stretch {
            p.line(bx + 4.0, by + 9.0, bx + 8.0, by + 13.0, st.on_accent, 1.8);
            p.line(bx + 8.0, by + 13.0, bx + 14.5, by + 5.0, st.on_accent, 1.8);
        }
        p.text("Stretch the picture to fit", &f.body, bx + 28.0, by - 3.0, cw - 70.0, 24.0, Align::Left, st.ink(0.85));
        kit.hit(bx, by - 4.0, cw - 40.0, 26.0, T_DLG_STRETCH);
        kit.button(p, f, x + cw - 20.0 - 168.0, y + ch - 52.0, 80.0, 34.0, "Cancel", None, Look::Plain, T_DLG_CANCEL);
        kit.button(p, f, x + cw - 20.0 - 80.0, y + ch - 52.0, 80.0, 34.0, "OK", None, Look::Accent, T_DLG_OK);
    }

    fn image_menu(&mut self) {
        use crate::menu::{item, show, Entry, Place};
        let paste = {
            let mut e = item(2, "Paste");
            if let Entry::Item(i) = &mut e {
                i.hint = "Ctrl+V".into();
            }
            e
        };
        let copy = {
            let mut e = item(3, "Copy picture");
            if let Entry::Item(i) = &mut e {
                i.hint = "Ctrl+C".into();
            }
            e
        };
        let entries = vec![
            item(1, "Resize canvas\u{2026}"),
            Entry::Separator,
            paste,
            copy,
            Entry::Separator,
            item(4, "Rotate right"),
            item(5, "Rotate left"),
            item(6, "Flip horizontal"),
            item(7, "Flip vertical"),
            Entry::Separator,
            item(8, "Clear to the colour"),
        ];
        self.commit();
        match show(self.hwnd, entries, Place::Cursor) {
            1 => {
                self.dialog = Some(Dialog {
                    size: [self.canvas.w.to_string(), self.canvas.h.to_string()],
                    field: 0,
                    stretch: false,
                })
            }
            2 => self.paste(),
            3 => self.copy(),
            4 => self.replace(self.canvas.rotated(true)),
            5 => self.replace(self.canvas.rotated(false)),
            6 => self.replace(self.canvas.flipped(true)),
            7 => self.replace(self.canvas.flipped(false)),
            8 => {
                let mut c = Canvas::new(self.canvas.w, self.canvas.h);
                c.px.fill(0xFF00_0000 | self.colour);
                self.replace(c);
            }
            _ => {}
        }
    }

    fn save(&mut self, ask: bool) -> bool {
        self.commit();
        let path = match (&self.path, ask) {
            (Some(p), false) => p.clone(),
            _ => {
                let name = self.name().unwrap_or("Untitled.png".into());
                match super::save_path(self.hwnd, &name, &[("PNG", "*.png"), ("JPEG", "*.jpg")], "png") {
                    Some(p) => p,
                    None => return false,
                }
            }
        };
        let ok = unsafe { crate::snip::save_image(&path, &self.canvas.px, self.canvas.w, self.canvas.h) };
        if ok {
            self.base = drafts::stamp(&path);
            self.path = Some(path);
            self.named = None;
            self.dirty = false;
            self.draft.saved();
        }
        ok
    }

    fn open(&mut self, path: PathBuf) {
        let base = drafts::stamp(&path);
        if let Some((px, w, h)) = crate::viewer::load_pixels(&path) {
            let mut c = Canvas::new(w as i32, h as i32);
            for (i, p) in px.as_chunks::<4>().0.iter().enumerate() {
                // Over white, as it would print.
                let a = p[3] as u32;
                let ch = |v: u8| (v as u32 + (255 - a)).min(255);
                c.px[i] = 0xFF00_0000 | ch(p[2]) << 16 | ch(p[1]) << 8 | ch(p[0]);
            }
            self.let_go();
            self.start_with(c);
            self.base = base;
            self.path = Some(path);
            self.named = None;
            self.dirty = false;
        }
    }

    fn keep_going(&mut self) -> bool {
        if !self.unsaved() {
            return true;
        }
        // Safe on the disk before the question: it can wait there for hours.
        self.keep_draft();
        self.draft.finish();
        use windows::Win32::UI::WindowsAndMessaging::*;
        let r = unsafe {
            MessageBoxW(Some(self.hwnd), w!("Save your picture first?"), w!("Paint"), MB_YESNOCANCEL | MB_ICONQUESTION)
        };
        match r {
            IDYES => self.save(false),
            IDNO => true,
            _ => false,
        }
    }
}

impl App for Paint {
    fn draw(&mut self, p: &Painter, f: &Fonts, w: f32, h: f32, kit: &mut Kit) {
        let st = super::style();
        self.win = (w, h);
        // The ribbon: a card along the top, its groups side by side, each
        // named under it, hairlines between them, as Windows 11's Paint.
        let r = st.r(BAR, 10.0);
        st.surface(p, EDGE, EDGE, w - 2.0 * EDGE, BAR - 2.0 * EDGE, r, Depth::Overlay);
        let (by, bh) = (16.0, 38.0);
        let cap_y = by + bh + 6.0;
        let mut x = EDGE + 10.0;
        let group = |p: &Painter, x0: f32, x1: f32, name: &str| {
            p.text(name, &f.small, x0, cap_y, x1 - x0, 18.0, Align::Center, st.ink(0.55));
        };
        let sep = |p: &Painter, x: f32| p.line(x, by + 2.0, x, cap_y + 14.0, st.line(), 1.0);
        // File.
        let g0 = x;
        for (id, g) in [(T_NEW, 0xE710), (T_OPEN, 0xE8E5), (T_SAVE, 0xE74E), (T_SAVE_AS, 0xE792)] {
            kit.button(p, f, x, by, 38.0, bh, "", Some(g), Look::Plain, id);
            x += 40.0;
        }
        group(p, g0, x, "File");
        sep(p, x + 5.0);
        x += 12.0;
        // Undo and redo, by the file commands as Paint has them.
        let g0 = x;
        kit.button(p, f, x, by, 38.0, bh, "", Some(0xE7A7), Look::Plain, T_UNDO);
        kit.button(p, f, x + 40.0, by, 38.0, bh, "", Some(0xE7A6), Look::Plain, T_REDO);
        x += 80.0;
        group(p, g0, x, "Edit");
        sep(p, x + 5.0);
        x += 12.0;
        // Tools.
        let g0 = x;
        for (i, (t, g, _)) in TOOLS.iter().enumerate() {
            let look = if self.tool == *t { Look::Chosen } else { Look::Plain };
            // Fill is drawn as a bucket of the colour in use (the icon font has
            // none), and Line as the font's dash turned to a slant, so it isn't
            // read as a minus.
            let drawn = matches!(*t, Tool::Fill | Tool::Line);
            let glyph = if drawn { None } else { Some(*g) };
            kit.button(p, f, x, by, 38.0, bh, "", glyph, look, T_TOOL + i as u32);
            let (cx, cy) = (x + 19.0, by + bh / 2.0);
            match *t {
                Tool::Fill => bucket(p, cx, cy, colour_of(self.colour), st.ink(0.92)),
                Tool::Line => p.rotated(-45.0, cx, cy, || p.glyph_at(*g, cx, cy, 16.0, st.ink(0.92))),
                _ => {}
            }
            x += 40.0;
        }
        if matches!(self.tool, Tool::Rect | Tool::Ellipse) {
            let look = if self.fill_shapes { Look::Chosen } else { Look::Plain };
            let label = if self.fill_shapes { "Filled" } else { "Outline" };
            kit.button(p, f, x + 2.0, by, 74.0, bh, label, None, look, T_FILLED);
            x += 78.0;
        }
        group(p, g0, x, "Tools");
        sep(p, x + 5.0);
        x += 12.0;
        // Size: smaller, a dot the size of the pen, bigger.
        let g0 = x;
        kit.button(p, f, x, by, 30.0, bh, "", Some(0xE738), Look::Plain, T_SIZE_DOWN);
        let well = 40.0;
        p.rrect(x + 33.0, by + 2.0, well, bh - 4.0, st.r(bh, 6.0), st.field());
        p.circle(x + 33.0 + well / 2.0, by + bh / 2.0, (self.size / 2.0).clamp(1.5, 15.0), st.ink(0.9));
        kit.button(p, f, x + 76.0, by, 30.0, bh, "", Some(0xE710), Look::Plain, T_SIZE_UP);
        x += 106.0;
        group(p, g0, x, &format!("Size {:.0} px", self.size));
        sep(p, x + 5.0);
        x += 12.0;
        // Pen smoothing, with a pen there: the switch, and its menu.
        if self.pen_group() {
            let g0 = x;
            let look = if self.pen.on { Look::Chosen } else { Look::Plain };
            kit.button(p, f, x, by, 92.0, bh, "Smooth", Some(0xEDC6), look, T_PEN);
            let look = if self.pen_menu { Look::Chosen } else { Look::Plain };
            kit.button(p, f, x + 94.0, by, 26.0, bh, "", Some(0xE70D), look, T_PEN_MENU);
            self.pen_anchor = x;
            x += 120.0;
            group(p, g0, x, "Pen");
            sep(p, x + 5.0);
            x += 12.0;
        }
        // Colours: the one in use, big, then the palette in two rows, then any colour.
        let g0 = x;
        let cur = colour_of(self.colour);
        p.circle(x + 19.0, by + bh / 2.0, 17.0, cur);
        p.stroke_circle(x + 19.0, by + bh / 2.0, 17.0, st.ink(0.25), 1.0);
        p.stroke_circle(x + 19.0, by + bh / 2.0, 20.0, st.accent, 1.5);
        x += 46.0;
        for (i, c) in PALETTE.iter().enumerate() {
            let (cx, cy) = (x + (i / 2) as f32 * 22.0 + 10.0, by + 8.0 + (i % 2) as f32 * 22.0);
            let id = T_COLOUR + i as u32;
            let (hot, _) = kit.lit(id);
            let picked = *c == self.colour;
            p.circle(cx, cy, if hot { 9.0 } else { 8.0 }, colour_of(*c));
            p.stroke_circle(cx, cy, if hot { 9.0 } else { 8.0 }, st.ink(0.2), 1.0);
            if picked {
                p.stroke_circle(cx, cy, 11.0, st.accent, 1.5);
            }
            kit.hit(cx - 10.0, cy - 10.0, 20.0, 20.0, id);
        }
        x += 7.0 * 22.0 + 2.0;
        kit.button(p, f, x, by, 38.0, bh, "", Some(0xE790), Look::Plain, T_MORE);
        x += 40.0;
        group(p, g0, x, "Colours");
        sep(p, x + 5.0);
        x += 12.0;
        // The picture's own menu: resize canvas, paste, copy, rotate, flip.
        let g0 = x;
        kit.button(p, f, x, by, 38.0, bh, "", Some(0xE7A8), Look::Plain, T_IMAGE);
        x += 40.0;
        group(p, g0, x, "Image");

        // The workspace, sunk back, and the canvas on it, fitted (or at the
        // zoom asked for), lifted off it by a soft shadow.
        let (wx, wy, ww, wh) = workspace(w, h, self.rec.height());
        let well = if st.dark { Color(0.0, 0.0, 0.0, 0.22) } else { Color(0.0, 0.0, 0.0, 0.05) };
        p.rrect(wx, wy, ww, wh, st.r(wh, 10.0), well);
        let line = p.px(1.0);
        p.stroke_rrect(wx + line / 2.0, wy + line / 2.0, ww - line, wh - line, st.r(wh, 10.0), st.line(), line);
        let (ax, ay, aw, ah) = area(w, h, self.rec.height());
        let (cw, ch) = (self.canvas.w as f32, self.canvas.h as f32);
        let fit = (aw / cw).min(ah / ch).min(1.0);
        let s = if self.zoom > 0.0 { self.zoom } else { fit };
        let (dw, dh) = (cw * s, ch * s);
        let (dx, dy) = (ax + (aw - dw).max(0.0) / 2.0, ay + (ah - dh).max(0.0) / 2.0);
        self.view = (dx, dy, s);
        p.clip(wx + 1.0, wy + 1.0, ww - 2.0, wh - 2.0);
        let shade = if st.dark { 0.07 } else { 0.035 };
        for i in 1..=6 {
            let d = i as f32 * 2.0;
            p.rrect(
                dx - d * 0.5,
                dy - d * 0.5 + d * 0.6,
                dw + d,
                dh + d,
                d,
                Color(0.0, 0.0, 0.0, shade / (i as f32).sqrt()),
            );
        }
        if self.bmp.is_none() {
            self.bmp = p.bitmap(self.canvas.w as u32, self.canvas.h as u32, &self.canvas.bytes());
        }
        if let Some(b) = &self.bmp {
            p.image(b, dx, dy, dw, dh, 1.0);
        }
        p.stroke_rrect(dx - 0.5, dy - 0.5, dw + 1.0, dh + 1.0, 0.0, Color(0.0, 0.0, 0.0, 0.12), 1.0);
        // The pen's outline where it would land, for the tools that paint.
        // While smoothing, that's where the line has got to, not the pen.
        if let (Some((px, py)), true) =
            (self.pointer, matches!(self.tool, Tool::Pencil | Tool::Brush | Tool::Eraser) && self.floating.is_none())
        {
            let (sx, sy) = self.stab.map_or((dx + px * s, dy + py * s), |sb| sb.pos);
            let rr = (self.size / 2.0 * s).max(2.0);
            p.stroke_circle(sx, sy, rr, Color(0.0, 0.0, 0.0, 0.55), 1.0);
            p.stroke_circle(sx, sy, rr + 1.0, Color::white(0.7), 1.0);
        }
        // Smoothing: a line from the pen to where it's pulling the line from.
        if let (Some(sb), true) = (self.stab, self.pen.guide) {
            if sb.lag() > 1.5 {
                p.line(sb.pos.0, sb.pos.1, sb.pen.0, sb.pen.1, st.accent.alpha(0.85), 1.5);
                p.circle(sb.pos.0, sb.pos.1, 2.5, st.accent);
                p.circle(sb.pen.0, sb.pen.1, 3.5, Color::white(0.9));
                p.circle(sb.pen.0, sb.pen.1, 2.5, st.accent);
            }
        }
        p.unclip();
        // A pasted picture, over the canvas, with a dashed edge to say it's loose.
        if let Some(fl) = &self.floating {
            if self.float_bmp.is_none() {
                self.float_bmp = p.bitmap(fl.piece.w as u32, fl.piece.h as u32, &fl.piece.bytes());
            }
            let (fx, fy) = (dx + fl.at.0 * s, dy + fl.at.1 * s);
            let (fw, fh) = (fl.size.0 * s, fl.size.1 * s);
            p.clip(ax, ay, aw, ah);
            if let Some(b) = &self.float_bmp {
                p.image(b, fx, fy, fw, fh, 1.0);
            }
            p.stroke_rrect(fx - 0.5, fy - 0.5, fw + 1.0, fh + 1.0, 0.0, st.accent, 1.5);
            p.unclip();
            // Handles to resize it by: the corners and the middle of each side.
            for i in (0..9).filter(|i| *i != 4) {
                let (hx, hy) = (fx + fw * (i % 3) as f32 / 2.0, fy + fh * (i / 3) as f32 / 2.0);
                p.circle(hx, hy, 6.5, Color::white(1.0));
                p.circle(hx, hy, 4.5, st.accent);
            }
        }

        // The status line: the picture, where the pointer is, its size; the zoom at the right.
        let sy = h - STATUS;
        let name = self.name().unwrap_or("Untitled".into());
        let mut parts: Vec<(u32, String)> =
            vec![(0xE8A5, format!("{}{name}", if self.dirty { "\u{2022} " } else { "" }))];
        if let Some((px, py)) = self.pointer {
            parts.push((0xE7C9, format!("{}, {} px", px.floor() as i32, py.floor() as i32)));
        }
        parts.push((0xE740, format!("{} \u{d7} {} px", self.canvas.w, self.canvas.h)));
        if self.pen.on && self.pen_group() {
            parts.push((0xEDC6, self.pen.summary()));
        }
        if self.floating.is_some() {
            parts.push((
                0xE7C3,
                "Drag into place or by its handles (Shift: any shape), Enter puts it down, Esc drops it".into(),
            ));
        }
        let zx = w - EDGE - 196.0;
        let room = self.rec.draw_button(p, f, zx - 8.0, sy + 3.0, 28.0, kit);
        let mut tx = EDGE + 8.0;
        for (g, t) in &parts {
            if let (Some(font), Some(c)) = (&f.icons, char::from_u32(*g)) {
                p.text(&c.to_string(), font, tx, sy, 16.0, STATUS, Align::Center, st.ink(0.55));
            }
            tx += 22.0;
            p.text(t, &f.small, tx, sy, (room - tx - 8.0).max(40.0), STATUS, Align::Left, st.ink(0.65));
            tx += p.measure(t, &f.small) + 20.0;
        }
        kit.button(p, f, zx, sy + 3.0, 30.0, 28.0, "", Some(0xE71F), Look::Plain, T_ZOOM_OUT);
        p.text(&format!("{:.0}%", s * 100.0), &f.small, zx + 30.0, sy, 56.0, STATUS, Align::Center, st.ink(0.8));
        kit.button(p, f, zx + 86.0, sy + 3.0, 30.0, 28.0, "", Some(0xE8A3), Look::Plain, T_ZOOM_IN);
        kit.button(p, f, zx + 120.0, sy + 3.0, 76.0, 28.0, "Fit", Some(0xE9A6), Look::Plain, T_FIT);
        self.rec.draw_strip(p, f, wx, ww, sy, kit);
        if self.rec.listing() {
            p.rrect(wx, wy, ww, wh, st.r(wh, 10.0), st.window.alpha(1.0));
            self.rec.draw_list(p, f, wx, wy, ww, wh, kit);
        }
        if self.pen_menu && self.pen_group() {
            self.draw_pen_menu(p, f, w, kit);
        } else {
            self.pen_menu = false;
            self.pen_track = None;
        }
        if let Some(d) = &self.dialog {
            self.draw_dialog(p, f, w, h, kit, d);
        }
    }

    fn press(&mut self, id: u32, ctx: &Ctx) {
        if self.dialog.is_some() {
            match id {
                T_DLG_OK => self.apply_dialog(),
                T_DLG_CANCEL => self.dialog = None,
                T_DLG_W | T_DLG_H => {
                    if let Some(d) = &mut self.dialog {
                        d.field = (id - T_DLG_W) as usize;
                    }
                }
                T_DLG_STRETCH => {
                    if let Some(d) = &mut self.dialog {
                        d.stretch = !d.stretch;
                    }
                }
                _ => {}
            }
            ctx.redraw();
            return;
        }
        if Recover::owns(id) {
            if let Act::Take(m) = self.rec.press(id) {
                self.recover(&m.id);
            }
            ctx.redraw();
            return;
        }
        // Anything on the ribbon goes back to the picture first.
        self.rec.close();
        if (T_PEN..=T_PEN_MOUSE).contains(&id) {
            self.pen_press(id);
            ctx.redraw();
            return;
        }
        // Anything else closes the Pen smoothing menu.
        self.pen_menu = false;
        // A pasted picture is put down before anything else happens (undo drops it).
        if self.floating.is_some()
            && !matches!(
                id,
                T_ZOOM_OUT | T_ZOOM_IN | T_FIT | T_SIZE_DOWN | T_SIZE_UP | T_FILLED | T_MORE | T_IMAGE | T_UNDO
            )
            && !(T_COLOUR..T_COLOUR + 14).contains(&id)
        {
            self.commit();
        }
        match id {
            T_UNDO if self.floating.is_some() => {
                self.floating = None;
                self.float_bmp = None;
                self.draft.touch();
            }
            T_IMAGE => self.image_menu(),
            T_NEW if self.keep_going() => {
                self.let_go();
                self.start_with(Canvas::new(1280, 720));
                self.path = None;
                self.named = None;
                self.dirty = false;
            }
            T_OPEN if self.keep_going() => {
                if let Some(p) = super::pick_file(
                    "Open a picture",
                    &[("Pictures", "*.png;*.jpg;*.jpeg;*.bmp;*.gif;*.tif;*.tiff;*.webp;*.heic")],
                ) {
                    self.open(p);
                }
            }
            T_SAVE => {
                self.save(false);
            }
            T_SAVE_AS => {
                self.save(true);
            }
            T_UNDO => {
                if let Some(c) = self.undo.pop() {
                    self.redo.push(std::mem::replace(&mut self.canvas, c));
                    self.dirty = true;
                    self.changed();
                }
            }
            T_REDO => {
                if let Some(c) = self.redo.pop() {
                    self.undo.push(std::mem::replace(&mut self.canvas, c));
                    self.dirty = true;
                    self.changed();
                }
            }
            T_ZOOM_OUT => self.zoom = (if self.zoom > 0.0 { self.zoom } else { self.view.2 } / 1.25).max(0.05),
            T_ZOOM_IN => self.zoom = (if self.zoom > 0.0 { self.zoom } else { self.view.2 } * 1.25).min(16.0),
            T_FIT => self.zoom = 0.0,
            T_SIZE_DOWN => self.size = (self.size - if self.size > 10.0 { 4.0 } else { 1.0 }).max(1.0),
            T_SIZE_UP => self.size = (self.size + if self.size >= 10.0 { 4.0 } else { 1.0 }).min(80.0),
            T_FILLED => self.fill_shapes = !self.fill_shapes,
            T_MORE => {
                if let Some(c) = pick(ctx.hwnd, self.colour) {
                    self.colour = c;
                }
            }
            x if (T_TOOL..T_TOOL + 8).contains(&x) => self.tool = TOOLS[(x - T_TOOL) as usize].0,
            x if (T_COLOUR..T_COLOUR + 14).contains(&x) => self.colour = PALETTE[(x - T_COLOUR) as usize],
            _ => {}
        }
        ctx.redraw();
    }

    fn mouse(&mut self, ev: Mouse, x: f32, y: f32, _: &Ctx) -> bool {
        // The list of unsaved pictures covers the canvas.
        if self.rec.listing() {
            return false;
        }
        let at = self.to_canvas(x, y);
        // Where the pointer is on the canvas, for the status line and the
        // pen's outline: a redraw only when it moves a whole canvas pixel (or
        // leaves the canvas).
        let (wx, wy, ww, wh) = workspace(self.win.0, self.win.1, self.rec.height());
        let over = x >= wx
            && y >= wy
            && x < wx + ww
            && y < wy + wh
            && at.0 >= 0.0
            && at.1 >= 0.0
            && at.0 < self.canvas.w as f32
            && at.1 < self.canvas.h as f32;
        let was = self.pointer;
        self.pointer = over.then_some(at);
        let moved = match (was, self.pointer) {
            (Some(a), Some(b)) => {
                a.0.floor() != b.0.floor()
                    || a.1.floor() != b.1.floor()
                    || matches!(self.tool, Tool::Pencil | Tool::Brush | Tool::Eraser)
                        && ((a.0 - b.0).abs() + (a.1 - b.1).abs()) * self.view.2 >= 1.0
            }
            (None, None) => false,
            _ => true,
        };
        let (r, c, soft) = self.ink();
        if self.dialog.is_some() {
            return false;
        }
        // The first stroke marked as a pen's shows the Pen group, if it wasn't.
        let pen = matches!(ev, Mouse::Down | Mouse::Move) && from_pen();
        let mut moved = moved;
        if pen && !self.pen_seen {
            self.pen_seen = true;
            moved = true;
        }
        // The Pen smoothing menu: its slider, and a click anywhere else closes it.
        if self.pen_menu {
            let (mx, my, mw, mh) = self.pen_rect;
            let on_track = self
                .pen_track
                .is_some_and(|(tx, ty, tw)| x >= tx - 10.0 && x <= tx + tw + 10.0 && (y - ty).abs() <= 14.0);
            match ev {
                Mouse::Down if on_track => {
                    self.pen_slide = true;
                    self.slide_to(x);
                    return true;
                }
                Mouse::Down => {
                    if !(x >= mx && y >= my && x < mx + mw && y < my + mh) {
                        self.pen_menu = false;
                    }
                    return true;
                }
                Mouse::Move if self.pen_slide => {
                    self.slide_to(x);
                    return true;
                }
                Mouse::Up if self.pen_slide => {
                    self.pen_slide = false;
                    crate::config::Config::set("paint_smooth_strength", &format!("{:.0}", self.pen.strength));
                    return true;
                }
                _ => {}
            }
        }
        // A pasted picture: dragged where it's held; a click elsewhere puts it down.
        let (vx, vy, vs) = self.view;
        if let Some(fl) = &mut self.floating {
            match ev {
                Mouse::Down if y >= BAR => {
                    if let Some(i) = fl.handle_at(vx, vy, vs, x, y) {
                        fl.resize = Some((i, (fl.at.0, fl.at.1, fl.at.0 + fl.size.0, fl.at.1 + fl.size.1)));
                        return true;
                    }
                    let inside =
                        at.0 >= fl.at.0 && at.1 >= fl.at.1 && at.0 < fl.at.0 + fl.size.0 && at.1 < fl.at.1 + fl.size.1;
                    if inside {
                        fl.grab = Some((at.0 - fl.at.0, at.1 - fl.at.1));
                        return true;
                    }
                    self.commit();
                }
                Mouse::Move if fl.resize.is_some() => {
                    if let Some((i, start)) = fl.resize {
                        let free = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
                        fl.drag_handle(i, start, at, free);
                    }
                    return true;
                }
                Mouse::Move if fl.grab.is_some() => {
                    if let Some((gx, gy)) = fl.grab {
                        fl.at = (at.0 - gx, at.1 - gy);
                    }
                    return true;
                }
                Mouse::Up if fl.grab.is_some() || fl.resize.is_some() => {
                    fl.grab = None;
                    fl.resize = None;
                    self.draft.touch();
                    return true;
                }
                _ => {}
            }
        }
        match ev {
            Mouse::Down => {
                if y < BAR {
                    return false;
                }
                match self.tool {
                    Tool::Fill => {
                        self.snapshot();
                        self.canvas.fill(at.0 as i32, at.1 as i32, self.colour);
                    }
                    Tool::Picker => {
                        if let Some(p) = self.canvas.get(at.0 as i32, at.1 as i32) {
                            self.colour = p & 0xFF_FFFF;
                            self.tool = Tool::Pencil;
                        }
                    }
                    _ => {
                        self.snapshot();
                        self.before = Some(self.canvas.px.clone());
                        self.drag = Some((at, at));
                        if matches!(self.tool, Tool::Pencil | Tool::Brush | Tool::Eraser) {
                            self.canvas.dab(at.0, at.1, r, c, soft);
                            // Smoothed: a pen's stroke, or the mouse's if that's asked
                            // for (or there's a pen but its strokes can't be told
                            // from the mouse's yet).
                            let smooth = self.pen.on && (pen || self.pen.mouse || (self.pen_here && !self.pen_seen));
                            self.stab = smooth.then(|| Stab::new(self.pen.style, self.pen.strength, (x, y)));
                            self.stab_at = Instant::now();
                        }
                    }
                }
                self.changed();
                true
            }
            Mouse::Move => {
                let Some((from, last)) = self.drag else { return moved };
                match self.tool {
                    Tool::Pencil | Tool::Brush | Tool::Eraser if self.stab.is_some() => {
                        let dt = self.stab_at.elapsed().as_secs_f32();
                        self.stab_at = Instant::now();
                        if let Some(to) = self.stab.as_mut().map(|s| s.feed((x, y), dt)) {
                            self.stroke_to(to);
                        }
                        return true;
                    }
                    Tool::Pencil | Tool::Brush | Tool::Eraser => {
                        self.canvas.stroke(last, at, r, c, soft);
                        self.drag = Some((from, at));
                    }
                    Tool::Line | Tool::Rect | Tool::Ellipse => {
                        // Drawn afresh over what was there, as it's dragged.
                        if let Some(b) = &self.before {
                            self.canvas.px.copy_from_slice(b);
                        }
                        match self.tool {
                            Tool::Line => self.canvas.stroke(from, at, r, c, false),
                            Tool::Rect => self.canvas.rect(from, at, r, c, self.fill_shapes),
                            _ => self.canvas.ellipse(from, at, r, c, self.fill_shapes),
                        }
                        self.drag = Some((from, at));
                    }
                    _ => return false,
                }
                self.changed();
                true
            }
            Mouse::Up => {
                // A smoothed line catches up with the pen, if that's asked for.
                if let Some(s) = self.stab.take() {
                    if self.pen.finish && s.lag() > 0.5 {
                        self.stroke_to(s.pen);
                    }
                }
                self.drag = None;
                self.before = None;
                true
            }
            Mouse::RightDown => false,
        }
    }

    fn wheel(&mut self, delta: i32, _: &Ctx) -> bool {
        if self.rec.listing() {
            return self.rec.wheel(delta);
        }
        if unsafe { GetKeyState(VK_CONTROL.0 as i32) } >= 0 {
            return false;
        }
        let base = if self.zoom > 0.0 { self.zoom } else { self.view.2 };
        self.zoom = (base * if delta > 0 { 1.15 } else { 1.0 / 1.15 }).clamp(0.05, 16.0);
        true
    }

    fn key(&mut self, vk: u16, ctx: &Ctx) -> bool {
        // The list of unsaved pictures: Esc leaves it, and nothing reaches
        // the picture behind it.
        if self.rec.listing() {
            if vk == VK_ESCAPE.0 {
                self.rec.close();
            }
            return true;
        }
        // The Resize canvas box takes the keys while it's open.
        if let Some(d) = &mut self.dialog {
            match vk {
                v if v == VK_RETURN.0 => self.apply_dialog(),
                v if v == VK_ESCAPE.0 => self.dialog = None,
                v if v == VK_TAB.0 => d.field = 1 - d.field,
                v if v == VK_BACK.0 => {
                    d.size[d.field].pop();
                }
                _ => {}
            }
            return true;
        }
        if self.floating.is_some() {
            match vk {
                v if v == VK_RETURN.0 => {
                    self.commit();
                    return true;
                }
                v if v == VK_ESCAPE.0 || v == 0x2E => {
                    self.floating = None;
                    self.float_bmp = None;
                    self.draft.touch();
                    return true;
                }
                _ => {}
            }
        }
        if self.pen_menu && vk == VK_ESCAPE.0 {
            self.pen_menu = false;
            return true;
        }
        let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
        let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
        if !ctrl {
            // [ and ] change the size of the pen.
            return match vk {
                0xDB => {
                    self.press(T_SIZE_DOWN, ctx);
                    true
                }
                0xDD => {
                    self.press(T_SIZE_UP, ctx);
                    true
                }
                _ => false,
            };
        }
        match vk {
            0x43 => self.copy(),
            0x56 => self.paste(),
            // Ctrl + and -, Ctrl+0 to fit.
            0xBB | 0x6B => self.press(T_ZOOM_IN, ctx),
            0xBD | 0x6D => self.press(T_ZOOM_OUT, ctx),
            0x30 | 0x60 => self.zoom = 0.0,
            0x53 if shift => self.press(T_SAVE_AS, ctx),
            _ => {
                let id = match vk as u8 {
                    b'Z' => T_UNDO,
                    b'Y' => T_REDO,
                    b'S' => T_SAVE,
                    b'O' => T_OPEN,
                    b'N' => T_NEW,
                    _ => return false,
                };
                self.press(id, ctx);
                return true;
            }
        }
        true
    }

    fn char(&mut self, c: char, _: &Ctx) -> bool {
        let Some(d) = &mut self.dialog else { return false };
        if c.is_ascii_digit() && d.size[d.field].len() < 4 {
            d.size[d.field].push(c);
        }
        true
    }

    fn closing(&mut self, _: &Ctx) -> bool {
        let go = self.keep_going();
        if go {
            self.let_go();
        }
        go
    }

    fn ending(&mut self) {
        self.keep_draft();
        self.draft.finish();
    }

    /// Every frame while a smoothed line is still easing after the pen;
    /// otherwise now and then, to see whether a pen came or went.
    fn tick_ms(&self) -> u32 {
        if self.drag.is_some() && self.stab.is_some_and(|s| s.moving()) {
            FRAME
        } else {
            PEN_LOOK.as_millis() as u32
        }
    }

    fn tick(&mut self, _: &Ctx) -> bool {
        let mut redraw = false;
        if self.drag.is_some() {
            if let Some(s) = self.stab.as_mut().filter(|s| s.moving()) {
                let dt = self.stab_at.elapsed().as_secs_f32();
                let to = s.settle(dt);
                self.stab_at = Instant::now();
                self.stroke_to(to);
                redraw = true;
            }
        }
        // Not in the middle of a stroke: copying the picture could be felt.
        if self.drag.is_none() && self.draft.due() {
            self.keep_draft();
        }
        if self.pen_looked.elapsed() >= PEN_LOOK {
            self.pen_looked = Instant::now();
            let here = pen_plugged_in();
            if here != self.pen_here {
                self.pen_here = here;
                redraw = true;
            }
        }
        redraw
    }

    fn leave(&mut self) -> bool {
        self.pointer.take().is_some()
    }
}

/// An on/off switch, 40 by 20, as Settings draws them.
fn switch(p: &Painter, x: f32, y: f32, on: bool) {
    let st = super::style();
    let (sw, sh) = (40.0, 20.0);
    if on {
        p.rrect(x, y, sw, sh, sh / 2.0, st.accent);
    } else {
        p.stroke_rrect(x + 0.5, y + 0.5, sw - 1.0, sh - 1.0, sh / 2.0, st.ink(0.6), 1.0);
    }
    let kx = if on { x + sw - sh / 2.0 } else { x + sh / 2.0 };
    p.circle(kx, y + sh / 2.0, if on { 6.0 } else { 5.0 }, if on { st.on_accent } else { st.ink(0.8) });
}

/// The Fill tool's icon. Windows' icon font has no paint bucket, so it's
/// drawn to match the font's outline icons: a bucket tipped to pour, with
/// its handle over the rim, and a drop of the colour in use falling from it.
fn bucket(p: &Painter, cx: f32, cy: f32, paint: Color, ink: Color) {
    // Points round an arc (degrees, clockwise from the right).
    let arc = |out: &mut Vec<(f32, f32)>, x: f32, y: f32, r: f32, a0: f32, a1: f32, n: usize| {
        for i in 0..=n {
            let a = (a0 + (a1 - a0) * i as f32 / n as f32).to_radians();
            out.push((x + r * a.cos(), y + r * a.sin()));
        }
    };
    let k = 1.08;
    let (ox, oy) = (cx - 1.3, cy + 1.1);
    let at = |pts: Vec<(f32, f32)>| pts.into_iter().map(|(x, y)| (ox + x * k, oy + y * k)).collect::<Vec<_>>();
    let tilt = 38.0f32;
    p.rotated(tilt, ox, oy, || {
        // The bucket: the rim across the top, the sides coming in to a rounded foot.
        let mut body = vec![(-4.6, -2.6)];
        arc(&mut body, -2.0, 3.0, 1.6, 180.0, 90.0, 6);
        arc(&mut body, 2.0, 3.0, 1.6, 90.0, 0.0, 6);
        body.push((4.6, -2.6));
        p.polyline(&at(body), true, ink, 1.1);
        // The handle, arched over the rim.
        let mut handle = Vec::new();
        arc(&mut handle, 0.0, -2.6, 4.6, 180.0, 360.0, 16);
        p.polyline(&at(handle), false, ink, 1.1);
    });
    // The drop, under the rim's low end (where the tilt took it).
    let t = tilt.to_radians();
    let (lx, ly) = (4.6 * k, -2.6 * k);
    let (lx, ly) = (ox + lx * t.cos() - ly * t.sin(), oy + lx * t.sin() + ly * t.cos());
    let (dx, dy) = (lx + 0.6, ly + 4.0);
    let mut drop = vec![(dx, dy - 3.4)];
    arc(&mut drop, dx, dy, 1.9, -25.0, 205.0, 12);
    p.polygon(&drop, paint);
    // A colour close to the background (white on light, black on dark) gets
    // a faint edge, so the drop still shows.
    let lum = 0.2126 * paint.0 + 0.7152 * paint.1 + 0.0722 * paint.2;
    let ink_lum = 0.2126 * ink.0 + 0.7152 * ink.1 + 0.0722 * ink.2;
    if (lum - (1.0 - ink_lum)).abs() < 0.25 {
        p.polyline(&drop, true, ink.alpha(0.6), 0.8);
    }
}

/// Windows' colour picker, starting at `c` (0xRRGGBB).
fn pick(owner: HWND, c: u32) -> Option<u32> {
    use windows::Win32::UI::Controls::Dialogs::*;
    let mut custom = [0x00FF_FFFFu32; 16];
    let bgr = |c: u32| ((c & 0xFF) << 16) | (c & 0xFF00) | ((c >> 16) & 0xFF);
    let mut cc = CHOOSECOLORW {
        lStructSize: std::mem::size_of::<CHOOSECOLORW>() as u32,
        hwndOwner: owner,
        rgbResult: COLORREF(bgr(c)),
        lpCustColors: custom.as_mut_ptr() as *mut COLORREF,
        Flags: CC_RGBINIT | CC_FULLOPEN,
        ..Default::default()
    };
    unsafe { ChooseColorW(&mut cc).as_bool() }.then(|| bgr(cc.rgbResult.0))
}

/// `cascade.exe --paint [picture]`, or `--paint --recover <draft>`.
pub fn run(file: Option<String>, recover: Option<String>) {
    super::run(w!("CascadePaint"), "Paint", "Cascade.Paint", 1280, 820, |ctx| {
        let mut p = Paint {
            canvas: Canvas::new(1280, 720),
            undo: Vec::new(),
            redo: Vec::new(),
            tool: Tool::Brush,
            colour: 0x000000,
            size: 6.0,
            fill_shapes: false,
            zoom: 0.0,
            view: (0.0, 0.0, 1.0),
            drag: None,
            before: None,
            bmp: None,
            path: None,
            base: 0,
            named: None,
            dirty: false,
            draft: Keeper::new(drafts::PAINT),
            rec: Recover::new(drafts::PAINT, "picture", "pictures"),
            hwnd: ctx.hwnd,
            floating: None,
            float_bmp: None,
            dialog: None,
            pointer: None,
            win: (1280.0, 820.0),
            pen: PenSet::load(),
            pen_here: pen_plugged_in(),
            pen_looked: Instant::now(),
            pen_seen: false,
            stab: None,
            stab_at: Instant::now(),
            pen_menu: false,
            pen_rect: (0.0, 0.0, 0.0, 0.0),
            pen_anchor: 0.0,
            pen_track: None,
            pen_slide: false,
        };
        if let Some(f) = file.filter(|f| !f.is_empty()) {
            p.open(PathBuf::from(f));
        }
        if let Some(id) = recover {
            p.recover(&id);
            // That one's in hand now: the strip is for any others.
            p.rec = Recover::new(drafts::PAINT, "picture", "pictures");
        }
        Box::new(p)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pasted_picture_is_laid_where_and_as_big_as_its_shown() {
        let mut piece = Canvas::new(2, 2);
        piece.px.fill(0xFF00_00FF);
        let mut f = Floating { piece, at: (3.0, 1.0), size: (2.0, 2.0), grab: None, resize: None };
        let blue = |c: &Canvas| c.px.iter().filter(|p| **p == 0xFF00_00FF).count();
        let mut c = Canvas::new(8, 4);
        f.lay_on(&mut c);
        assert_eq!((blue(&c), c.get(3, 1), c.get(2, 1)), (4, Some(0xFF00_00FF), Some(0xFFFF_FFFF)));
        // Stretched, and partly off the edge.
        f.size = (4.0, 4.0);
        f.at = (6.0, 0.0);
        let mut c = Canvas::new(8, 4);
        f.lay_on(&mut c);
        assert_eq!(blue(&c), 8);
    }
}
