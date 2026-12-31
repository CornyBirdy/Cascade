//! Drawing on a screenshot open big in Clips (Draw, or D): a pen, a
//! highlighter, arrows, boxes, circles and text over the picture, in six
//! colours and three sizes, and an eraser that takes away whole marks.
//! Undo and redo (Ctrl+Z, Ctrl+Y). Save (Ctrl+S) keeps what's drawn in a
//! file of its own beside the screenshot ("shot.png.json"), whose picture
//! stays as it was: Annotations in the viewer's header (or H) shows or hides it,
//! and it can be drawn on further. Save as new makes a picture of both, to
//! send on, and Copy (Ctrl+C) copies the picture as it's seen.
//!
//! Marks are in the picture's own pixels and only drawn over it, by the
//! same code in the window and on the picture that's saved. Nothing's lost
//! by leaving: with marks not saved, going back or closing the window asks
//! first, and Windows shutting down saves them.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use windows::core::PCWSTR;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, IDC_CROSS, IDC_IBEAM, IDC_SIZEALL};

use super::super::{Kit, Look, Mouse};
use super::{aim, Clips, SIDE, WELL, WELL_GAP, WM_APP};
use serde::{Deserialize, Serialize};

use crate::clips::Shot;
use crate::gfx::{Align, Color, Fonts, Gfx, Painter};

/// The buttons: Draw in the viewer's header, then the ones while drawing.
pub(super) const DRAW: u32 = 1200;
const LEAVE: u32 = 1201;
const COPY: u32 = 1202;
const NEW: u32 = 1203;
const SAVE: u32 = 1204;
const UNDO: u32 = 1205;
const REDO: u32 = 1206;
const KEEP_ON: u32 = 1207;
const DISCARD: u32 = 1208;
/// Shows or hides what's drawn on the one that's open.
pub(super) const SHOWN: u32 = 1209;
const TOOL: u32 = 1210;
const COLOUR: u32 = 1220;
const SIZE: u32 = 1230;

/// A drawing's been saved or copied (a boxed `Drawn`).
pub(super) const DRAWN: u32 = WM_APP + 20;

/// The room the tools take under the picture.
const ROOM: f32 = 56.0;
/// Most steps Undo goes back.
const STEPS: usize = 200;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Tool {
    Pen,
    Highlighter,
    Arrow,
    Box,
    Circle,
    Text,
    Eraser,
}

/// The tools: their names, icons, and how wide their buttons are with both.
const TOOLS: [(Tool, &str, u32, f32); 7] = [
    (Tool::Pen, "Pen", 0xE70F, 68.0),
    (Tool::Highlighter, "Highlighter", 0xE7E6, 110.0),
    (Tool::Arrow, "Arrow", 0xE72A, 80.0),
    (Tool::Box, "Box", 0xE739, 68.0),
    (Tool::Circle, "Circle", 0xEA3A, 80.0),
    (Tool::Text, "Text", 0xE8D2, 70.0),
    (Tool::Eraser, "Eraser", 0xE75C, 84.0),
];
/// How wide they are with only the icon.
const SLIM: f32 = 36.0;

const COLOURS: [Color; 6] = [
    Color(0.93, 0.20, 0.20, 1.0),
    Color(1.0, 0.84, 0.0, 1.0),
    Color(0.20, 0.78, 0.35, 1.0),
    Color(0.10, 0.52, 0.95, 1.0),
    Color(1.0, 1.0, 1.0, 1.0),
    Color(0.08, 0.08, 0.09, 1.0),
];

/// How thick lines are, and how tall text is, in thousandths of the
/// picture's longer side: a size looks the same on any screenshot.
const LINES: [f32; 3] = [2.0, 4.0, 8.0];
const LETTERS: [f32; 3] = [16.0, 26.0, 44.0];
/// The highlighter's lines, against the pen's; and how see-through they are.
const BROAD: f32 = 5.0;
const TINT: f32 = 0.42;
/// A line of text's height, against its letters'.
const LINE: f32 = 1.3;
/// `Fonts::big`'s size: text is drawn with it, scaled.
const BIG: f32 = 32.0;

type Point = (f32, f32);

/// What's drawn with: it stays as it was picked from one screenshot to the next.
pub(super) struct Pen {
    tool: Tool,
    /// By place in `COLOURS`; the highlighter has its own.
    colour: usize,
    tint: usize,
    size: usize,
}

impl Default for Pen {
    fn default() -> Self {
        Pen { tool: Tool::Pen, colour: 0, tint: 1, size: 1 }
    }
}

impl Pen {
    fn colour(&self) -> usize {
        if self.tool == Tool::Highlighter {
            self.tint
        } else {
            self.colour
        }
    }

    fn set_colour(&mut self, c: usize) {
        if self.tool == Tool::Highlighter {
            self.tint = c;
        } else {
            self.colour = c;
        }
    }

    /// What it leaves at `p`, on a picture with this `unit` (see `unit`).
    fn start(&self, p: Point, unit: f32) -> Option<Mark> {
        let what = match self.tool {
            Tool::Pen => What::Line(vec![p]),
            Tool::Highlighter => What::Tint(vec![p]),
            Tool::Arrow => What::Arrow(p, p),
            Tool::Box => What::Box(p, p),
            Tool::Circle => What::Circle(p, p),
            Tool::Text | Tool::Eraser => return None,
        };
        let width = LINES[self.size] * unit * if self.tool == Tool::Highlighter { BROAD } else { 1.0 };
        Some(Mark { what, colour: self.colour(), width })
    }
}

/// A thousandth of a picture's longer side, in its pixels.
fn unit((w, h): (u32, u32)) -> f32 {
    (w.max(h) as f32 / 1000.0).max(0.5)
}

/// One thing drawn, in the picture's pixels.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Mark {
    what: What,
    colour: usize,
    /// Its line's thickness, or its letters' size.
    width: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
enum What {
    Line(Vec<Point>),
    /// The highlighter's.
    Tint(Vec<Point>),
    /// From its tail to its tip.
    Arrow(Point, Point),
    /// Two corners.
    Box(Point, Point),
    Circle(Point, Point),
    /// From its top left, and how wide it came out.
    Text { at: Point, text: String, wide: f32 },
}

/// What's drawn on a screenshot, kept beside it (see `kept_path`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Kept {
    /// The picture's size: they're in its pixels.
    size: (u32, u32),
    /// They're shown.
    pub on: bool,
    marks: Vec<Mark>,
}

/// Where what's drawn on the screenshot at `path` is kept.
pub(super) fn kept_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".json");
    name.into()
}

impl Kept {
    /// What's drawn on the screenshot at `path`, whose picture is `size`.
    /// (Of another size it's of a picture that was there before: left alone.)
    pub fn read(path: &Path, size: (u32, u32)) -> Option<Kept> {
        let text = std::fs::read_to_string(kept_path(path)).ok()?;
        let mut kept: Kept = serde_json::from_str(&text).ok()?;
        kept.marks.retain(|m| match &m.what {
            What::Line(pts) | What::Tint(pts) => !pts.is_empty(),
            _ => true,
        });
        kept.marks.iter_mut().for_each(|m| m.colour = m.colour.min(COLOURS.len() - 1));
        (kept.size == size && !kept.marks.is_empty()).then_some(kept)
    }

    /// Whole beside it first, then swapped in, so there's never half of one.
    /// With nothing drawn there's nothing to keep.
    fn write(&self, path: &Path) -> std::io::Result<()> {
        let to = kept_path(path);
        if self.marks.is_empty() {
            return if to.exists() { std::fs::remove_file(&to) } else { Ok(()) };
        }
        let new = to.with_extension("json.new");
        std::fs::write(&new, serde_json::to_string(self)?)?;
        std::fs::rename(&new, &to)
    }

    /// Draws them, the picture's corner at (`x`, `y`) and its pixels `k` big.
    pub fn draw(&self, p: &Painter, f: &Fonts, x: f32, y: f32, k: f32) {
        for m in &self.marks {
            m.draw(p, f, x, y, k);
        }
    }
}

/// The box round two corners, as (x, y, w, h).
fn boxed(a: Point, b: Point) -> (f32, f32, f32, f32) {
    (a.0.min(b.0), a.1.min(b.1), (a.0 - b.0).abs(), (a.1 - b.1).abs())
}

/// How far `p` is from the line from `a` to `b`.
fn off_line(p: Point, a: Point, b: Point) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let long = dx * dx + dy * dy;
    let t = if long > 0.0 { (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / long).clamp(0.0, 1.0) } else { 0.0 };
    (p.0 - a.0 - dx * t).hypot(p.1 - a.1 - dy * t)
}

/// How far `p` is from a line through `pts`.
fn off_path(p: Point, pts: &[Point]) -> f32 {
    match pts {
        [one] => off_line(p, *one, *one),
        _ => pts.windows(2).map(|s| off_line(p, s[0], s[1])).fold(f32::MAX, f32::min),
    }
}

/// `b`, moved so the shape from `a` is even (Shift): a square or a circle,
/// or an arrow straight along, up or at 45°.
fn even(a: Point, b: Point, arrow: bool) -> Point {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    if arrow {
        let step = std::f32::consts::FRAC_PI_4;
        let turn = (dy.atan2(dx) / step).round() * step;
        let long = dx.hypot(dy);
        return (a.0 + long * turn.cos(), a.1 + long * turn.sin());
    }
    let side = dx.abs().max(dy.abs());
    (a.0 + side.copysign(dx), a.1 + side.copysign(dy))
}

impl Mark {
    /// Whether the eraser, reaching `reach` round `p`, touches it.
    fn touched(&self, p: Point, reach: f32) -> bool {
        let reach = reach + self.width / 2.0;
        match &self.what {
            What::Line(pts) | What::Tint(pts) => off_path(p, pts) <= reach,
            What::Arrow(a, b) => off_line(p, *a, *b) <= reach,
            What::Box(a, b) => {
                off_path(p, &[*a, (b.0, a.1), *b, (a.0, b.1), *a]) <= reach
            }
            What::Circle(a, b) => {
                let (x, y, w, h) = boxed(*a, *b);
                let (rx, ry) = (w / 2.0, h / 2.0);
                let round: Vec<Point> = (0..=32)
                    .map(|i| {
                        let t = i as f32 / 32.0 * std::f32::consts::TAU;
                        (x + rx + rx * t.cos(), y + ry + ry * t.sin())
                    })
                    .collect();
                off_path(p, &round) <= reach
            }
            What::Text { at, text, wide } => {
                let high = text.lines().count().max(1) as f32 * self.width * LINE;
                p.0 >= at.0 && p.0 <= at.0 + wide && p.1 >= at.1 && p.1 <= at.1 + high
            }
        }
    }

    /// Too small to be meant: a click with a shape's tool.
    fn nothing(&self, unit: f32) -> bool {
        match &self.what {
            What::Arrow(a, b) | What::Box(a, b) | What::Circle(a, b) => (a.0 - b.0).hypot(a.1 - b.1) < 3.0 * unit,
            What::Text { text, .. } => text.trim().is_empty(),
            _ => false,
        }
    }

    /// The box what changed last is in, in the picture's pixels: a line's
    /// newest stretch, or all of a shape.
    fn fresh(&self) -> Option<(f32, f32, f32, f32)> {
        let (pts, room): (Vec<Point>, f32) = match &self.what {
            // (The curve before the newest point bends to it too.)
            What::Line(pts) | What::Tint(pts) => (pts[pts.len().saturating_sub(4)..].to_vec(), self.width),
            // The head's wider than the line.
            What::Arrow(a, b) => (vec![*a, *b], self.width * 4.0),
            What::Box(a, b) | What::Circle(a, b) => (vec![*a, *b], self.width),
            What::Text { .. } => return None,
        };
        let (x0, y0) = pts.iter().fold((f32::MAX, f32::MAX), |m, p| (m.0.min(p.0), m.1.min(p.1)));
        let (x1, y1) = pts.iter().fold((f32::MIN, f32::MIN), |m, p| (m.0.max(p.0), m.1.max(p.1)));
        Some((x0 - room, y0 - room, x1 - x0 + 2.0 * room, y1 - y0 + 2.0 * room))
    }

    /// Draws it, the picture's corner at (`x`, `y`) and its pixels `k` big.
    fn draw(&self, p: &Painter, f: &Fonts, x: f32, y: f32, k: f32) {
        let c = COLOURS[self.colour];
        let width = self.width * k;
        let to = |q: &Point| (x + q.0 * k, y + q.1 * k);
        match &self.what {
            What::Line(pts) => p.pen_line(&pts.iter().map(to).collect::<Vec<_>>(), c, width),
            What::Tint(pts) => p.pen_line(&pts.iter().map(to).collect::<Vec<_>>(), c.alpha(TINT), width),
            What::Arrow(a, b) => {
                let (a, b) = (to(a), to(b));
                let long = (b.0 - a.0).hypot(b.1 - a.1);
                if long < 0.5 {
                    return;
                }
                let (ux, uy) = ((b.0 - a.0) / long, (b.1 - a.1) / long);
                // A short arrow has a smaller head.
                let head = (width * 4.6).min(long * 0.8);
                let half = head * 0.52;
                // The line stops inside the head, so its end doesn't blunt the tip.
                let (nx, ny) = (b.0 - ux * head, b.1 - uy * head);
                p.pen_line(&[a, (nx + ux * head * 0.3, ny + uy * head * 0.3)], c, width);
                p.polygon(&[b, (nx - uy * half, ny + ux * half), (nx + uy * half, ny - ux * half)], c);
            }
            What::Box(a, b) => {
                let (bx, by, w, h) = boxed(to(a), to(b));
                p.stroke_rrect(bx, by, w, h, width.min(w / 2.0).min(h / 2.0), c, width);
            }
            What::Circle(a, b) => {
                let (bx, by, w, h) = boxed(to(a), to(b));
                p.stroke_ellipse(bx, by, w, h, c, width);
            }
            What::Text { at, text, .. } => {
                let (tx, ty) = to(at);
                let s = width / BIG;
                // A thin edge the other way, so it reads over anything.
                let dark = c.0 * 0.3 + c.1 * 0.59 + c.2 * 0.11 < 0.35;
                let edge = if dark { Color::white(0.5) } else { Color(0.0, 0.0, 0.0, 0.4) };
                for (n, line) in text.lines().enumerate() {
                    let ly = ty + n as f32 * width * LINE;
                    p.scaled(s, tx, ly, || {
                        let put = |dx: f32, dy: f32, c: Color| {
                            p.text(line, &f.big, tx + dx, ly + dy, 20_000.0, BIG * LINE, Align::Left, c);
                        };
                        for (dx, dy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0), (0.0, 1.5)] {
                            put(dx, dy, edge.alpha(0.6));
                        }
                        put(0.0, 0.0, c);
                    });
                }
            }
        }
    }
}

/// Text being typed.
struct Typing {
    at: Point,
    text: String,
    wide: f32,
    /// New, rather than one already there, picked up to change.
    new: bool,
}

/// What's being saved or copied.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Job {
    Copy,
    New,
}

/// How it went: where it is, and whether it's on the clipboard.
pub(super) struct Drawn {
    job: Job,
    made: Result<(PathBuf, bool), String>,
}

/// The marks on a screenshot, and what's going on with them.
#[derive(Default)]
pub(super) struct Drawing {
    marks: Vec<Arc<Mark>>,
    undo: Vec<Vec<Arc<Mark>>>,
    redo: Vec<Vec<Arc<Mark>>>,
    /// Being drawn, until the button's let go.
    now: Option<Mark>,
    typing: Option<Typing>,
    /// The eraser's down, and whether it has taken anything since.
    erasing: Option<bool>,
    /// The pointer's over the picture.
    over: bool,
    /// What the last move changed in the window (see `draw_moved`).
    part: Cell<Option<(f32, f32, f32, f32)>>,
    /// Leaving with marks not saved: it asks; and the window's what's closing.
    asking: bool,
    closing: bool,
    saving: Option<Job>,
}

impl Drawing {
    /// The marks are about to change: Undo comes back to how they are now.
    fn step(&mut self) {
        self.undo.push(self.marks.clone());
        if self.undo.len() > STEPS {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    fn add(&mut self, m: Mark) {
        self.step();
        self.marks.push(Arc::new(m));
    }

    fn undo(&mut self) {
        // What's being typed goes first (one picked up goes back as it was).
        if let Some(t) = self.typing.take() {
            if let (false, Some(was)) = (t.new, self.undo.pop()) {
                self.marks = was;
            }
            return;
        }
        if let Some(was) = self.undo.pop() {
            self.redo.push(std::mem::replace(&mut self.marks, was));
        }
    }

    fn redo(&mut self) {
        if let Some(next) = self.redo.pop() {
            self.undo.push(std::mem::replace(&mut self.marks, next));
        }
    }

    /// What's typed, or half drawn, becomes a mark like the others.
    fn settle(&mut self, pen: &Pen, unit: f32) {
        if let Some(m) = self.now.take().filter(|m| !m.nothing(unit)) {
            self.add(m);
        }
        self.erasing = None;
        let Some(t) = self.typing.take() else { return };
        let (m, new) = (t.mark(pen, unit), t.new);
        if m.nothing(unit) {
            return;
        }
        if new {
            self.add(m);
        } else {
            // (Its step was made as it was picked up.)
            self.marks.push(Arc::new(m));
        }
    }

    /// Takes away the marks round `p`.
    fn erase(&mut self, p: Point, reach: f32) {
        let Some(took) = self.erasing else { return };
        if !self.marks.iter().any(|m| m.touched(p, reach)) {
            return;
        }
        // One drag is one step.
        if !took {
            self.step();
            self.erasing = Some(true);
        }
        self.marks.retain(|m| !m.touched(p, reach));
    }

    /// The text at `p`, picked up to be changed.
    fn pick_up(&mut self, p: Point, pen: &mut Pen, unit: f32) -> bool {
        let text = |m: &Arc<Mark>| matches!(m.what, What::Text { .. }) && m.touched(p, 0.0);
        let Some(n) = self.marks.iter().rposition(text) else { return false };
        self.step();
        let m = self.marks.remove(n);
        let What::Text { at, text, wide } = &m.what else { return false };
        self.typing = Some(Typing { at: *at, text: text.clone(), wide: *wide, new: false });
        pen.colour = m.colour;
        let off = |s: &f32| (s * unit - m.width).abs();
        pen.size = (0..LETTERS.len()).min_by(|a, b| off(&LETTERS[*a]).total_cmp(&off(&LETTERS[*b]))).unwrap_or(1);
        true
    }
}

impl Typing {
    fn mark(&self, pen: &Pen, unit: f32) -> Mark {
        let text = self.text.trim_end().to_string();
        Mark { what: What::Text { at: self.at, text, wide: self.wide }, colour: pen.colour, width: LETTERS[pen.size] * unit }
    }
}

/// Where a drawing on `path` is saved as a new one: "<name> (edited).png"
/// beside it, or the next number that's free.
fn edited_path(path: &Path) -> PathBuf {
    let name = path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    // One drawn on before counts on, rather than being "(edited) (edited)".
    let base = match name.rfind(" (edited") {
        Some(at) if name.ends_with(')') => &name[..at],
        _ => &name,
    };
    let ext = path.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_else(|| "png".into());
    let mut to = path.with_file_name(format!("{base} (edited).{ext}"));
    let mut n = 2;
    while to.exists() {
        to = path.with_file_name(format!("{base} (edited {n}).{ext}"));
        n += 1;
    }
    to
}

/// The picture (premultiplied BGRA, `w` by `h`) with `marks` on it, opaque.
fn render(px: &[u32], w: u32, h: u32, marks: &[Arc<Mark>]) -> Option<Vec<u32>> {
    let mut gfx = Gfx::new().ok()?;
    unsafe {
        let (bitmap, out) = crate::snip::dib(w as i32, h as i32)?;
        let dc = CreateCompatibleDC(None);
        let old = SelectObject(dc, bitmap.into());
        let began = gfx.begin_dc(dc, w as i32, h as i32, 1.0, Color(0.0, 0.0, 0.0, 1.0)).is_ok();
        let drew = began && {
            let p = gfx.painter();
            let bytes = std::slice::from_raw_parts(px.as_ptr() as *const u8, px.len() * 4);
            let picture = p.bitmap(w, h, bytes);
            if let Some(b) = &picture {
                p.image(b, 0.0, 0.0, w as f32, h as f32, 1.0);
                for m in marks {
                    m.draw(&p, &gfx.fonts, 0.0, 0.0, 1.0);
                }
            }
            picture.is_some()
        };
        let ok = began && gfx.end().is_ok() && drew;
        let _ = GdiFlush();
        let made = ok.then(|| out.iter().map(|p| p | 0xFF00_0000).collect());
        SelectObject(dc, old);
        let _ = DeleteDC(dc);
        let _ = DeleteObject(bitmap.into());
        made
    }
}

/// Does `job` with `marks` on the picture. COM must be started on this thread.
fn carry_out(job: Job, path: &Path, picture: (Vec<u32>, u32, u32), marks: &[Arc<Mark>], copy: bool) -> Drawn {
    let (px, w, h) = picture;
    let copied = |px: &[u32]| unsafe { crate::snip::copy_image(None, px, w as i32, h as i32) };
    let made = match (render(&px, w, h, marks), job) {
        (None, _) => Err("it couldn't be drawn".to_string()),
        (Some(px), Job::Copy) if copied(&px) => Ok((path.to_path_buf(), true)),
        (Some(_), Job::Copy) => Err("the clipboard's busy".into()),
        (Some(px), Job::New) => {
            let to = edited_path(path);
            if unsafe { crate::snip::save_image(&to, &px, w as i32, h as i32) } {
                Ok((to, copy && copied(&px)))
            } else {
                let _ = std::fs::remove_file(&to);
                Err("it couldn't be written".into())
            }
        }
    };
    match &made {
        Ok((p, _)) => crate::config::log(&format!("clips: drawing ({job:?}) {}", p.display())),
        Err(e) => crate::config::log(&format!("clips: drawing ({job:?}) on {} failed: {e}", path.display())),
    }
    Drawn { job, made }
}

fn shift() -> bool {
    unsafe { GetKeyState(VK_SHIFT.0 as i32) < 0 }
}

impl Clips {
    /// A screenshot's being drawn on.
    pub(super) fn drawing(&self) -> bool {
        self.shot.as_ref().is_some_and(|v| v.drawing.is_some())
    }

    fn drawing_mut(&mut self) -> Option<&mut Drawing> {
        self.shot.as_mut()?.drawing.as_mut()
    }

    /// The room the tools take under the picture now (they come in, and go).
    pub(super) fn draw_room(&self) -> f32 {
        if self.shot.is_none() {
            return 0.0;
        }
        ROOM * self.anim.draw.value.clamp(0.0, 1.0)
    }

    pub(super) fn start_drawing(&mut self) {
        if self.shot_size().is_none() {
            self.say("The picture isn't read yet");
            return;
        }
        let marks = self.kept(|k| k.marks.iter().cloned().map(Arc::new).collect()).unwrap_or_default();
        if let Some(v) = &mut self.shot {
            v.drawing = Some(Drawing { marks, ..Default::default() });
        }
        self.drawn_changed();
        aim(&mut self.anim.draw, 1.0, self.anim.motion);
    }

    /// Back to looking at it; what's drawn and not saved goes.
    fn stop_drawing(&mut self) {
        if let Some(v) = &mut self.shot {
            v.drawing = None;
        }
        self.drawn_changed();
        aim(&mut self.anim.draw, 0.0, self.anim.motion);
    }

    /// Something of what's drawn on the one that's open.
    pub(super) fn kept<R>(&self, f: impl FnOnce(&Kept) -> R) -> Option<R> {
        let picture = self.shot.as_ref()?.picture.lock().unwrap_or_else(|e| e.into_inner());
        picture.as_ref()?.as_ref()?.kept.as_ref().map(f)
    }

    /// Keeps `kept` for the one that's open, here and on the disk.
    fn keep(&mut self, kept: Kept) -> std::io::Result<()> {
        let Some(v) = &self.shot else { return Ok(()) };
        kept.write(&v.shot.path)?;
        if let Some(Some(p)) = v.picture.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            p.kept = (!kept.marks.is_empty()).then_some(kept);
        }
        self.drawn_changed();
        Ok(())
    }

    /// Shows what's drawn on the one that's open, or hides it.
    pub(super) fn show_drawn(&mut self) {
        let Some(mut kept) = self.kept(Kept::clone) else { return };
        kept.on = !kept.on;
        if let Err(e) = self.keep(kept) {
            self.say(format!("Couldn't save that ({e})"));
        }
    }

    /// Something's drawn that isn't saved (or something saved is gone).
    fn unsaved(&self) -> bool {
        let Some(d) = self.shot.as_ref().and_then(|v| v.drawing.as_ref()) else { return false };
        let same = |k: &Kept| k.marks.iter().eq(d.marks.iter().map(|m| &**m));
        !self.kept(same).unwrap_or(d.marks.is_empty())
    }

    /// Save: what's drawn is kept with the screenshot, and shown on it.
    fn save_kept(&mut self) {
        self.settle_drawing();
        let Some(size) = self.shot_size() else { return };
        let Some(d) = self.drawing_mut().filter(|d| d.saving.is_none()) else { return };
        let closing = d.closing;
        let kept = Kept { size, on: true, marks: d.marks.iter().map(|m| (**m).clone()).collect() };
        let any = !kept.marks.is_empty();
        if !any && self.kept(|_| ()).is_none() {
            self.say("Nothing's drawn on it yet");
            return;
        }
        if let Err(e) = self.keep(kept) {
            crate::config::log(&format!("clips: couldn't keep a drawing ({e})"));
            self.say(format!("Couldn't save it ({e})"));
            return;
        }
        self.stop_drawing();
        self.say(if any { "Drawing saved" } else { "The drawing's gone from it" });
        if closing {
            self.close_window();
        }
    }

    fn settle_drawing(&mut self) {
        let Some(size) = self.shot_size() else { return };
        if let Some(d) = self.shot.as_mut().and_then(|v| v.drawing.as_mut()) {
            d.settle(&self.pen, unit(size));
        }
    }

    /// Done drawing (Cancel, Esc, Back): asks first, if there's something to lose.
    fn leave_drawing(&mut self) {
        self.settle_drawing();
        let unsaved = self.unsaved();
        let Some(d) = self.drawing_mut() else { return };
        if d.saving.is_some() {
            self.say("Wait for it to finish saving first");
        } else if !unsaved {
            self.stop_drawing();
        } else {
            d.asking = true;
            d.closing = false;
        }
    }

    /// The window's closing: true if it has to wait for an answer (or for
    /// a drawing to be saved).
    pub(super) fn draw_holds(&mut self) -> bool {
        self.settle_drawing();
        let unsaved = self.unsaved();
        let Some(d) = self.drawing_mut() else { return false };
        if d.saving.is_none() && !unsaved {
            return false;
        }
        d.asking = d.saving.is_none();
        d.closing = true;
        crate::appwin::redraw(self.hwnd);
        true
    }

    /// Windows is shutting down: what's drawn is saved.
    pub(super) fn draw_ending(&mut self) {
        self.settle_drawing();
        if self.unsaved() {
            self.save_kept();
        }
    }

    /// The screenshot that's open, a copy of its pixels, and the marks on it
    /// as it's seen (if any).
    #[allow(clippy::type_complexity)]
    fn drawn_on(&self) -> Option<(PathBuf, (Vec<u32>, u32, u32), Vec<Arc<Mark>>)> {
        let v = self.shot.as_ref()?;
        let marks = match &v.drawing {
            Some(d) => d.marks.clone(),
            None => self.kept(|k| k.marks.iter().filter(|_| k.on).cloned().map(Arc::new).collect())?,
        };
        if marks.is_empty() {
            return None;
        }
        let picture = v.picture.lock().unwrap_or_else(|e| e.into_inner());
        let (px, w, h) = picture.as_ref()?.as_ref()?.seen(self.eye);
        Some((v.shot.path.clone(), (px.into_owned(), w, h), marks))
    }

    /// Saves or copies it, on a thread.
    fn save_drawing(&mut self, job: Job) {
        self.settle_drawing();
        if self.drawing_mut().is_some_and(|d| d.saving.is_some()) {
            return;
        }
        let Some((path, picture, marks)) = self.drawn_on() else {
            self.say("Nothing's drawn on it yet");
            return;
        };
        // (Each screenshot goes on the clipboard too, if that's how it's set.)
        let copy = crate::config::Config::load().clips.shot_copy;
        let hwnd = self.hwnd.0 as isize;
        if let Some(d) = self.drawing_mut() {
            d.saving = Some(job);
        }
        crate::named("clips drawing", move || {
            unsafe {
                let _ = windows::Win32::System::Com::CoInitializeEx(
                    None,
                    windows::Win32::System::Com::COINIT_MULTITHREADED,
                );
            }
            let ptr = Box::into_raw(Box::new(carry_out(job, &path, picture, &marks, copy)));
            unsafe {
                if PostMessageW(Some(HWND(hwnd as *mut _)), DRAWN, WPARAM(0), LPARAM(ptr as isize)).is_err() {
                    drop(Box::from_raw(ptr));
                }
            }
        });
    }

    /// Copies it as it's seen, what's drawn on it too.
    pub(super) fn copy_drawn(&mut self) {
        self.save_drawing(Job::Copy);
    }

    /// It's saved or copied (or couldn't be).
    pub(super) fn drawn_done(&mut self, done: Drawn) {
        let mut closing = false;
        if let Some(d) = self.drawing_mut() {
            d.saving = None;
            d.asking = false;
            closing = std::mem::take(&mut d.closing);
        }
        let (path, copied) = match done.made {
            Ok(m) => m,
            Err(e) if done.job == Job::Copy => return self.say(format!("Couldn't copy it ({e})")),
            Err(e) => return self.say(format!("Couldn't save it ({e})")),
        };
        if done.job == Job::Copy {
            self.say("Copied with the drawing: paste it anywhere");
            // (Closing was asked for while it copied: what's not saved still asks.)
            if closing && !self.draw_holds() {
                self.close_window();
            }
            return;
        }
        self.say(if copied { "Saved as a new screenshot and copied" } else { "Saved as a new screenshot" });
        self.stop_drawing();
        if closing {
            self.close_window();
            return;
        }
        if let Some(s) = Shot::of(&path) {
            self.open_shot(s);
        }
        self.refresh();
    }

    /// The buttons here. True if `id` was one, or nothing else is to be
    /// done with a screenshot being drawn on.
    pub(super) fn draw_press(&mut self, id: u32) -> bool {
        if id == DRAW {
            self.start_drawing();
            return true;
        }
        if id == SHOWN {
            self.show_drawn();
            return true;
        }
        if !self.drawing() {
            return false;
        }
        match id {
            super::BACK | LEAVE => self.leave_drawing(),
            COPY => self.save_drawing(Job::Copy),
            SAVE => self.save_kept(),
            NEW => self.save_drawing(Job::New),
            DISCARD if self.drawing_mut().is_some_and(|d| d.saving.is_some()) => {}
            DISCARD => {
                let closing = self.drawing_mut().is_some_and(|d| d.closing);
                self.stop_drawing();
                if closing {
                    self.close_window();
                }
            }
            super::zoom::FIT => self.fit_picture(),
            KEEP_ON => {
                if let Some(d) = self.drawing_mut() {
                    d.asking = false;
                    d.closing = false;
                }
            }
            UNDO | REDO => {
                if let Some(d) = self.drawing_mut().filter(|d| d.saving.is_none()) {
                    if id == UNDO {
                        d.undo();
                    } else {
                        d.redo();
                    }
                }
            }
            id if (TOOL..TOOL + TOOLS.len() as u32).contains(&id) => {
                self.settle_drawing();
                self.pen.tool = TOOLS[(id - TOOL) as usize].0;
                if self.pen.tool == Tool::Text {
                    self.say("Click where the text goes, then type");
                }
            }
            id if (COLOUR..COLOUR + COLOURS.len() as u32).contains(&id) => {
                self.pen.set_colour((id - COLOUR) as usize);
            }
            id if (SIZE..SIZE + LINES.len() as u32).contains(&id) => self.pen.size = (id - SIZE) as usize,
            _ => {}
        }
        true
    }

    /// Keys while drawing: Ctrl+Z, Ctrl+Y, Ctrl+C, Ctrl+S; Esc steps back.
    pub(super) fn draw_key(&mut self, vk: u16) -> bool {
        let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
        let key = VIRTUAL_KEY(vk);
        let Some(d) = self.drawing_mut() else { return false };
        if d.asking {
            match key {
                VK_ESCAPE => return self.draw_press(KEEP_ON),
                VK_RETURN => return self.draw_press(SAVE),
                _ => return false,
            }
        }
        if let Some(t) = d.typing.as_mut().filter(|_| !ctrl) {
            match key {
                VK_RETURN if shift() => t.text.push('\n'),
                VK_RETURN | VK_ESCAPE => self.settle_drawing(),
                VK_BACK => {
                    t.text.pop();
                }
                _ => return false,
            }
            return true;
        }
        match key {
            VK_OEM_PLUS | VK_ADD if ctrl => {
                self.zoom_picture(true);
                true
            }
            VK_OEM_MINUS | VK_SUBTRACT if ctrl => {
                self.zoom_picture(false);
                true
            }
            VK_0 | VK_NUMPAD0 if ctrl => {
                self.fit_picture();
                true
            }
            VK_Z if ctrl && shift() => self.draw_press(REDO),
            VK_Z if ctrl => self.draw_press(UNDO),
            VK_Y if ctrl => self.draw_press(REDO),
            VK_C if ctrl => self.draw_press(COPY),
            VK_S if ctrl => self.draw_press(SAVE),
            // The line being drawn goes first.
            VK_ESCAPE if d.now.is_some() => {
                d.now = None;
                true
            }
            VK_ESCAPE | VK_BROWSER_BACK => self.draw_press(LEAVE),
            _ => false,
        }
    }

    /// What's typed goes in the text.
    pub(super) fn draw_char(&mut self, c: char) -> bool {
        let Some(d) = self.drawing_mut().filter(|d| !d.asking && d.saving.is_none()) else { return false };
        let Some(t) = &mut d.typing else { return false };
        if !c.is_control() && t.text.chars().count() < 500 {
            t.text.push(c);
        }
        true
    }

    /// The pointer over the picture: draws, erases, or puts text there.
    pub(super) fn draw_mouse(&mut self, ev: Mouse, x: f32, y: f32, w: f32, h: f32) -> bool {
        let (Some((rx, ry, rw, rh)), Some(size)) = (self.shot_rect(w, h), self.shot_size()) else { return false };
        let k = rw / size.0 as f32;
        let unit = unit(size);
        let at = ((x - rx) / k, (y - ry) / k);
        // (The stage's own edges too, looked at closer.)
        let Some(f) = self.shot_frame(w, h) else { return false };
        let (sx, sy, sw, sh) = f.stage;
        let inside = x >= rx.max(sx) && x < (rx + rw).min(sx + sw) && y >= ry.max(sy) && y < (ry + rh).min(sy + sh);
        // Space held, a drag moves the picture instead.
        let typing = self.shot.as_ref().and_then(|v| v.drawing.as_ref()).is_some_and(|d| d.typing.is_some());
        match ev {
            Mouse::Down if inside && !typing && unsafe { GetKeyState(VK_SPACE.0 as i32) } < 0 => {
                self.moving = true;
                self.anim.near.press(x, y);
                return false;
            }
            Mouse::Move if self.moving => return self.anim.near.drag(x, y, &f),
            Mouse::Up if self.moving => {
                self.moving = false;
                self.anim.near.release();
                return true;
            }
            _ => {}
        }
        let Some(d) = self.shot.as_mut().and_then(|v| v.drawing.as_mut()) else { return false };
        let pen = &mut self.pen;
        d.over = inside;
        d.part.set(None);
        if d.asking || d.saving.is_some() {
            return false;
        }
        // How far round the pointer the eraser reaches (window units, as pixels).
        let reach = 8.0 / k;
        match ev {
            Mouse::Down if inside => {
                let typed = d.typing.as_ref().is_some_and(|t| !t.text.trim().is_empty());
                d.settle(pen, unit);
                match pen.tool {
                    Tool::Eraser => {
                        d.erasing = Some(false);
                        d.erase(at, reach);
                    }
                    // A click elsewhere ends the text; the next starts another.
                    Tool::Text if !typed => {
                        if !d.pick_up(at, pen, unit) {
                            let up = LETTERS[pen.size] * unit * LINE / 2.0;
                            d.typing = Some(Typing { at: (at.0, at.1 - up), text: String::new(), wide: 0.0, new: true });
                        }
                    }
                    _ => d.now = pen.start(at, unit),
                }
                true
            }
            Mouse::Move => {
                if d.erasing.is_some() {
                    let before = d.marks.len();
                    d.erase(at, reach);
                    return d.marks.len() != before;
                }
                let Some(m) = &mut d.now else { return false };
                let before = m.fresh();
                match &mut m.what {
                    What::Line(pts) | What::Tint(pts) => {
                        // Closer together than the screen shows is only more to draw.
                        if pts.last().is_some_and(|l| (l.0 - at.0).hypot(l.1 - at.1) * k < 1.0) {
                            return false;
                        }
                        pts.push(at);
                    }
                    What::Arrow(a, b) => *b = if shift() { even(*a, at, true) } else { at },
                    What::Box(a, b) | What::Circle(a, b) => *b = if shift() { even(*a, at, false) } else { at },
                    What::Text { .. } => {}
                }
                if let (Some(a), Some(b)) = (before, m.fresh()) {
                    let (x0, y0) = (a.0.min(b.0), a.1.min(b.1));
                    let (x1, y1) = ((a.0 + a.2).max(b.0 + b.2), (a.1 + a.3).max(b.1 + b.3));
                    d.part.set(Some((rx + x0 * k - 2.0, ry + y0 * k - 2.0, (x1 - x0) * k + 4.0, (y1 - y0) * k + 4.0)));
                }
                true
            }
            Mouse::Up => {
                if let Some(m) = d.now.take().filter(|m| !m.nothing(unit)) {
                    d.add(m);
                }
                d.erasing = None;
                true
            }
            _ => false,
        }
    }

    /// The part of the window the last move changed, unless more is moving.
    pub(super) fn draw_moved(&self) -> Option<(f32, f32, f32, f32)> {
        let part = self.shot.as_ref()?.drawing.as_ref()?.part.take();
        part.filter(|_| !self.anim.busy())
    }

    pub(super) fn draw_cursor(&self) -> Option<PCWSTR> {
        if self.anim.near.dragging() || self.moving {
            return Some(IDC_SIZEALL);
        }
        let d = self.shot.as_ref()?.drawing.as_ref()?;
        let on = (d.over || d.now.is_some()) && !d.asking && d.saving.is_none();
        on.then_some(if self.pen.tool == Tool::Text { IDC_IBEAM } else { IDC_CROSS })
    }

    /// What's drawn, over the picture: that's at `r` (x, y, w, h), its
    /// pixels `k` big.
    pub(super) fn draw_marks(&mut self, p: &Painter, f: &Fonts, r: (f32, f32, f32, f32), k: f32) {
        let Some(size) = self.shot_size() else { return };
        let Some(d) = self.shot.as_mut().and_then(|v| v.drawing.as_mut()) else { return };
        let (x, y, w, h) = r;
        p.clip(x, y, w, h);
        for m in d.marks.iter().map(|m| &**m).chain(&d.now) {
            m.draw(p, f, x, y, k);
        }
        if let Some(t) = &mut d.typing {
            let high = LETTERS[self.pen.size] * unit(size);
            let wide = |s: &str| p.measure(s, &f.big) * high / BIG;
            t.wide = t.text.lines().map(wide).fold(0.0, f32::max);
            let m = Mark {
                what: What::Text { at: t.at, text: t.text.clone(), wide: t.wide },
                colour: self.pen.colour,
                width: high,
            };
            m.draw(p, f, x, y, k);
            // The caret, after the last line; and a frame, so an empty one shows.
            let lines = t.text.split('\n').count() as f32;
            let last = t.text.rsplit('\n').next().unwrap_or_default();
            let (tx, ty) = (x + t.at.0 * k, y + t.at.1 * k);
            let line = high * LINE * k;
            let cx = tx + wide(last) * k + 1.0;
            let c = COLOURS[self.pen.colour];
            p.rrect(cx, ty + (lines - 1.0) * line + line * 0.12, 2.0, line * 0.76, 1.0, c);
            let fw = (t.wide * k).max(12.0) + 14.0;
            p.stroke_rrect(tx - 6.5, ty - 2.5, fw + 1.0, lines * line + 5.0, 4.0, Color(0.0, 0.0, 0.0, 0.45), 1.0);
            p.stroke_rrect(tx - 5.5, ty - 1.5, fw - 1.0, lines * line + 3.0, 3.0, Color::white(0.7), 1.0);
        }
        p.unclip();
    }

    /// The header's buttons while drawing, from the right. Returns where
    /// they start.
    pub(super) fn draw_shot_head(&self, p: &Painter, f: &Fonts, w: f32, kit: &mut Kit) -> f32 {
        let Some(d) = self.shot.as_ref().and_then(|v| v.drawing.as_ref()) else { return w };
        // (While it asks, its answers are under the picture.)
        if d.asking {
            return w - 24.0;
        }
        let saving = |job| if d.saving == Some(job) { "Saving\u{2026}" } else { "" };
        let label = |job, idle: &'static str| Some(saving(job)).filter(|s| !s.is_empty()).unwrap_or(idle);
        let buttons = [
            ("Save", Some(0xE74E), Look::Accent, SAVE, 96.0),
            (label(Job::New, "Save as new"), Some(0xE792), Look::Key, NEW, 140.0),
            ("Copy", Some(0xE8C8), Look::Key, COPY, 100.0),
            ("Cancel", Some(0xE711), Look::Plain, LEAVE, 100.0),
        ];
        let mut x = w - 24.0;
        for (label, icon, look, id, bw) in buttons {
            x -= bw;
            kit.button(p, f, x, 16.0, bw, 32.0, label, icon, look, id);
            x -= 8.0;
        }
        x
    }

    /// Under the picture: the tools, colours, sizes, and undo and redo; or,
    /// leaving with something not saved, the question.
    pub(super) fn draw_tools(&mut self, p: &Painter, f: &Fonts, w: f32, h: f32, kit: &mut Kit) {
        let t = self.anim.draw.value.clamp(0.0, 1.0);
        let y = h - ROOM - 2.0;
        p.faded(t, 0.0, y, w, ROOM + 2.0, || {
            p.translate(0.0, (1.0 - t) * 24.0);
            match self.shot.as_ref().and_then(|v| v.drawing.as_ref()) {
                Some(d) if d.asking => self.draw_question(p, f, w, y, kit),
                Some(_) => self.draw_tool_row(p, f, w, y, kit),
                None => {}
            }
            p.translate(0.0, 0.0);
        });
    }

    fn draw_question(&self, p: &Painter, f: &Fonts, w: f32, y: f32, kit: &mut Kit) {
        let st = super::super::style();
        let text = "Save what you drew?";
        let tw = p.measure(text, &f.body);
        let buttons = [
            ("Keep drawing", Look::Plain, KEEP_ON, 116.0),
            ("Don't save", Look::Danger, DISCARD, 104.0),
            ("Save", Look::Accent, SAVE, 84.0),
        ];
        let total = 20.0 + tw + 20.0 + buttons.iter().map(|b| b.3 + 6.0).sum::<f32>();
        let mut x = ((w - total) / 2.0).max(8.0);
        self.well(p, x, y, total);
        p.text(text, &f.body, x + 20.0, y, tw + 4.0, WELL, Align::Left, st.ink(0.92));
        x += 40.0 + tw;
        for (label, look, id, bw) in buttons {
            kit.button(p, f, x, y + 6.0, bw, 32.0, label, None, look, id);
            x += bw + 6.0;
        }
    }

    fn draw_tool_row(&self, p: &Painter, f: &Fonts, w: f32, y: f32, kit: &mut Kit) {
        let st = super::super::style();
        let Some(d) = self.shot.as_ref().and_then(|v| v.drawing.as_ref()) else { return };
        let cy = y + WELL / 2.0;
        const DOT: f32 = 30.0;
        const KEY: f32 = 34.0;
        let colours_w = 8.0 + DOT * COLOURS.len() as f32;
        let sizes_w = 8.0 + KEY * LINES.len() as f32;
        let undo_w = 8.0 + 2.0 * KEY;
        let rest = colours_w + sizes_w + undo_w + 3.0 * WELL_GAP;
        let row = |slim: bool| {
            8.0 + TOOLS.iter().map(|t| if slim { SLIM } else { t.3 } + 2.0).sum::<f32>() - 2.0
        };
        // Too narrow for their names: the icons alone.
        let slim = row(false) + rest > w - 2.0 * SIDE;
        let tools_w = row(slim);
        let mut x = ((w - tools_w - rest) / 2.0).max(4.0);
        self.well(p, x, y, tools_w);
        let mut bx = x + 4.0;
        for (n, (tool, name, icon, full)) in TOOLS.into_iter().enumerate() {
            let bw = if slim { SLIM } else { full };
            let look = if tool == self.pen.tool { Look::Chosen } else { Look::Plain };
            let id = TOOL + n as u32;
            if tool == Tool::Arrow {
                // (The font's arrow points along; a drawn one goes up.)
                kit.button(p, f, bx, cy - 16.0, bw, 32.0, "", None, look, id);
                let tw = if slim { -8.0 } else { p.measure(name, &f.body) };
                let ix = bx + (bw - tw - 24.0) / 2.0;
                p.rotated(-45.0, ix + 8.0, cy, || p.glyph_at(icon, ix + 8.0, cy, 16.0, st.ink(0.92)));
                if !slim {
                    p.text(name, &f.body, ix + 24.0, cy - 16.0, tw + 4.0, 32.0, Align::Left, st.ink(0.92));
                }
            } else {
                kit.button(p, f, bx, cy - 16.0, bw, 32.0, if slim { "" } else { name }, Some(icon), look, id);
            }
            bx += bw + 2.0;
        }
        x += tools_w + WELL_GAP;
        self.well(p, x, y, colours_w);
        for (n, c) in COLOURS.into_iter().enumerate() {
            let id = COLOUR + n as u32;
            let cx = x + 4.0 + DOT * (n as f32 + 0.5);
            let (hot, down) = kit.lit(id);
            if n == self.pen.colour() {
                p.stroke_circle(cx, cy, 12.0, st.ink(0.9), 1.75);
            } else if hot {
                p.stroke_circle(cx, cy, 12.0, st.ink(0.3), 1.5);
            }
            let r = if down { 8.0 } else { 8.5 };
            p.circle(cx, cy, r, c);
            p.stroke_circle(cx, cy, r, st.ink(0.25), 1.0);
            kit.hit(cx - DOT / 2.0, cy - 16.0, DOT, 32.0, id);
        }
        x += colours_w + WELL_GAP;
        self.well(p, x, y, sizes_w);
        for n in 0..LINES.len() {
            let look = if n == self.pen.size { Look::Chosen } else { Look::Plain };
            let bx = x + 4.0 + KEY * n as f32;
            kit.button(p, f, bx, cy - 16.0, KEY, 32.0, "", None, look, SIZE + n as u32);
            p.circle(bx + KEY / 2.0, cy, 2.0 + 2.0 * n as f32, st.ink(0.9));
        }
        x += sizes_w + WELL_GAP;
        self.well(p, x, y, undo_w);
        let there = [d.typing.is_some() || !d.undo.is_empty(), !d.redo.is_empty()];
        for (n, (icon, id)) in [(0xE7A7, UNDO), (0xE7A6, REDO)].into_iter().enumerate() {
            let bx = x + 4.0 + KEY * n as f32;
            p.faded(if there[n] { 1.0 } else { 0.35 }, bx, cy - 16.0, KEY, 32.0, || {
                kit.button(p, f, bx, cy - 16.0, KEY, 32.0, "", Some(icon), Look::Plain, id);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(pts: &[Point]) -> Mark {
        Mark { what: What::Line(pts.to_vec()), colour: 0, width: 4.0 }
    }

    fn text(at: Point, words: &str) -> Mark {
        Mark { what: What::Text { at, text: words.into(), wide: 200.0 }, colour: 4, width: 40.0 }
    }

    #[test]
    fn the_eraser_takes_what_it_touches_and_nothing_else() {
        let l = line(&[(0.0, 0.0), (100.0, 0.0)]);
        assert!(l.touched((50.0, 6.0), 5.0) && !l.touched((50.0, 8.0), 5.0));
        let shape = |what| Mark { what, colour: 0, width: 4.0 };
        // Its edge, not what's inside it.
        let b = shape(What::Box((200.0, 100.0), (0.0, 0.0)));
        assert!(b.touched((0.0, 50.0), 5.0) && b.touched((100.0, 100.0), 5.0) && !b.touched((100.0, 50.0), 5.0));
        let c = shape(What::Circle((0.0, 0.0), (200.0, 100.0)));
        assert!(c.touched((100.0, 0.0), 5.0) && !c.touched((0.0, 0.0), 5.0) && !c.touched((100.0, 50.0), 5.0));
        let t = text((10.0, 10.0), "one\ntwo");
        assert!(t.touched((50.0, 100.0), 0.0) && !t.touched((50.0, 130.0), 0.0));
    }

    #[test]
    fn shift_keeps_shapes_even() {
        assert_eq!(even((10.0, 10.0), (50.0, -90.0), false), (110.0, -90.0));
        let (x, y) = even((0.0, 0.0), (100.0, 7.0), true);
        assert!(y.abs() < 0.001 && x > 99.0);
        let (x, y) = even((0.0, 0.0), (-50.0, 45.0), true);
        assert!((x + y).abs() < 0.001 && y > 0.0);
    }

    #[test]
    fn undo_and_redo_go_mark_by_mark() {
        let mut d = Drawing::default();
        let mut pen = Pen::default();
        d.add(line(&[(0.0, 0.0), (10.0, 0.0)]));
        d.add(line(&[(0.0, 50.0), (10.0, 50.0)]));
        d.add(text((0.0, 100.0), "hello"));
        // One drag of the eraser over two lines is one step.
        d.erasing = Some(false);
        d.erase((5.0, 0.0), 5.0);
        d.erase((5.0, 25.0), 5.0);
        d.erase((5.0, 50.0), 5.0);
        d.settle(&pen, 1.0);
        assert_eq!(d.marks.len(), 1);
        d.undo();
        assert_eq!(d.marks.len(), 3);
        d.redo();
        assert_eq!(d.marks.len(), 1);
        // Text picked up goes back as it was, or takes what's typed.
        assert!(d.pick_up((5.0, 110.0), &mut pen, 1.0));
        assert!(d.marks.is_empty() && pen.colour == 4 && pen.size == 2);
        d.undo();
        assert_eq!(*d.marks[0], text((0.0, 100.0), "hello"));
        d.pick_up((5.0, 110.0), &mut pen, 1.0);
        d.typing.as_mut().unwrap().text.push('!');
        d.settle(&pen, 1.0);
        assert!(matches!(&d.marks[0].what, What::Text { text, .. } if text == "hello!"));
        // A click with a shape's tool, or no words, leaves nothing.
        let marks = d.marks.len();
        d.now = Some(Mark { what: What::Box((5.0, 5.0), (6.0, 5.0)), colour: 0, width: 4.0 });
        d.typing = Some(Typing { at: (0.0, 0.0), text: "  ".into(), wide: 0.0, new: true });
        d.settle(&pen, 1.0);
        assert_eq!(d.marks.len(), marks);
    }

    #[test]
    fn a_drawing_is_saved_beside_the_original_by_the_next_free_name() {
        let dir = std::env::temp_dir().join(format!("cascade-edited-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let shot = dir.join("cs2 2026-12-22 14-23-05.png");
        let first = edited_path(&shot);
        assert_eq!(first.file_name().unwrap(), "cs2 2026-12-22 14-23-05 (edited).png");
        std::fs::write(&first, b"").unwrap();
        let second = edited_path(&first);
        assert_eq!(second.file_name().unwrap(), "cs2 2026-12-22 14-23-05 (edited 2).png");
        assert_eq!(edited_path(&shot), second);
        assert_eq!(edited_path(&dir.join("a.jpg")).file_name().unwrap(), "a (edited).jpg");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_drawing_kept_beside_its_screenshot_reads_back() {
        let dir = std::env::temp_dir().join(format!("cascade-kept-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let shot = dir.join("a.png");
        let mut kept = Kept { size: (1600, 900), on: false, marks: vec![line(&[(1.0, 2.0)]), text((3.0, 4.0), "hi")] };
        kept.write(&shot).unwrap();
        assert_eq!(Kept::read(&shot, (1600, 900)), Some(kept.clone()));
        assert_eq!(Kept::read(&shot, (800, 600)), None);
        // Nothing drawn any more: the file goes.
        kept.marks.clear();
        kept.write(&shot).unwrap();
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A screenshot drawn on with the mouse in a real window and saved: the
    /// new one has the line, the original's as it was, and Save keeps one apart.
    #[test]
    fn a_screenshot_is_drawn_on_and_saved() {
        use super::super::super::tests_window::*;
        use windows::core::w;
        use windows::Win32::UI::WindowsAndMessaging::*;
        let _alone = super::super::playback::tests::alone();
        let root = std::env::temp_dir().join(format!("cascade-draw-{}", std::process::id()));
        let dir = root.join("Screenshots").join("Test");
        std::fs::create_dir_all(&dir).unwrap();
        let (iw, ih) = (1600u32, 900u32);
        let grey = vec![0xFF60_6060u32; (iw * ih) as usize];
        com();
        let shot = dir.join("shot.png");
        assert!(unsafe { crate::snip::save_image(&shot, &grey, iw as i32, ih as i32) });
        let (folder, open) = (root.clone(), shot.clone());
        std::thread::spawn(move || {
            super::super::super::run(w!("CascadeDrawTest"), "Draw test", "Cascade.DrawTest", 1180, 780, |ctx| {
                let mut app = Clips::new(ctx, &Default::default(), folder, false);
                app.refresh_now();
                app.open_shot(Shot::of(&open).unwrap());
                Box::new(app)
            });
        });
        let hwnd = window(w!("CascadeDrawTest"));
        let press = |id: u32| unsafe {
            let _ = PostMessageW(Some(hwnd), super::super::tests::PRESS, WPARAM(id as usize), LPARAM(0));
        };
        let wait = |ms| std::thread::sleep(std::time::Duration::from_millis(ms));
        wait(1500);
        press(DRAW);
        wait(700);
        // Across the middle of the picture (its place in the window: see `shot_rect`).
        let (w, h) = crate::appwin::client(hwnd);
        let stage = (super::super::STAGE_IN, super::super::TOP, w - 2.0 * super::super::STAGE_IN, h - super::super::TOP - 16.0 - ROOM);
        let k = (stage.2 / iw as f32).min(stage.3 / ih as f32);
        let at = |x: f32, y: f32| {
            (stage.0 + (stage.2 - iw as f32 * k) / 2.0 + x * k, stage.1 + (stage.3 - ih as f32 * k) / 2.0 + y * k)
        };
        drag(hwnd, &[at(200.0, 450.0), at(600.0, 450.0), at(1000.0, 450.0), at(1400.0, 450.0)]);
        press(TOOL + 3);
        drag(hwnd, &[at(300.0, 100.0), at(500.0, 300.0), at(700.0, 350.0)]);
        wait(300);
        let until = |p: &std::path::Path, there: &dyn Fn(&[u32]) -> bool| {
            for _ in 0..100 {
                if let Some((px, w, h)) = crate::clips::load_picture(p) {
                    if (w, h) == (iw, ih) && there(&px) {
                        return true;
                    }
                }
                wait(100);
            }
            false
        };
        let red = |p: u32| (p >> 16) & 0xFF > 0xC0 && (p >> 8) & 0xFF < 0x60;
        let px_at = |px: &[u32], x: u32, y: u32| px[(y * iw + x) as usize];
        let drawn = |px: &[u32]| {
            red(px_at(px, 800, 450)) && red(px_at(px, 500, 100)) && red(px_at(px, 300, 200))
                // Nothing where nothing was drawn.
                && px_at(px, 800, 600) == 0xFF60_6060 && px_at(px, 500, 200) == 0xFF60_6060
        };
        press(NEW);
        let new = dir.join("shot (edited).png");
        let saved = until(&new, &drawn);
        let original = until(&shot, &|px| px.iter().all(|p| *p == 0xFF60_6060));
        // The new one's open now: a line kept with it, which leaves its picture
        // alone, and is hidden and shown again.
        wait(1200);
        press(DRAW);
        wait(700);
        drag(hwnd, &[at(200.0, 700.0), at(800.0, 700.0), at(1400.0, 700.0)]);
        press(SAVE);
        wait(900);
        let kept = Kept::read(&new, (iw, ih));
        let untouched = until(&new, &|px| drawn(px) && !red(px_at(px, 800, 700)));
        // Whether the line shows: any red in a strip round where it is.
        let shows = || {
            let (px, ww, wh) = grab(hwnd);
            let k = (stage.2 / iw as f32).min((stage.3 + ROOM) / ih as f32);
            let y = stage.1 + (stage.3 + ROOM) / 2.0 + 250.0 * k;
            let s = crate::appwin::scale(hwnd);
            // (The frame's title bar is over the window's own top.)
            let top = wh as f32 - h * s;
            let x = (ww / 2) as usize;
            (-12..12).any(|d| red(px[((top + y * s) as i32 + d) as usize * ww as usize + x]))
        };
        let shown = shows();
        press(SHOWN);
        wait(500);
        let hidden = !shows() && Kept::read(&new, (iw, ih)).is_some_and(|k| !k.on);
        press(SHOWN);
        wait(500);
        let again = shows();
        let files = std::fs::read_dir(&dir).unwrap().count();
        // Closing with something drawn asks, and stays open.
        press(DRAW);
        wait(700);
        drag(hwnd, &[at(200.0, 200.0), at(400.0, 200.0)]);
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        wait(700);
        let asked = unsafe { IsWindow(Some(hwnd)).as_bool() };
        press(DISCARD);
        wait(1000);
        let closed = unsafe { !IsWindow(Some(hwnd)).as_bool() };
        let _ = std::fs::remove_dir_all(&root);
        assert!(saved, "the drawing isn't on the new one");
        assert!(original, "the original changed");
        assert!(kept.is_some_and(|k| k.on && k.marks.len() == 1), "the line wasn't kept");
        assert!(untouched, "Save changed the picture");
        assert!(shown && hidden && again, "shown {shown}, hidden {hidden}, again {again}");
        assert_eq!(files, 3);
        assert!(asked && closed, "asked {asked}, closed {closed}");
    }
}
