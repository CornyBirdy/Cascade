//! Things drawn by hand over something else: a pen's line, a highlighter's,
//! an arrow, a box, a circle or text. Clips draws them on screenshots
//! (`apps::clips::draw`) and Draw on screen on the screen itself
//! (`annotate`), in the same colours and by the same code.

use serde::{Deserialize, Serialize};

use crate::gfx::{Align, Color, Fonts, Painter};

pub type Point = (f32, f32);

pub const COLOURS: [Color; 6] = [
    Color(0.93, 0.20, 0.20, 1.0),
    Color(1.0, 0.84, 0.0, 1.0),
    Color(0.20, 0.78, 0.35, 1.0),
    Color(0.10, 0.52, 0.95, 1.0),
    Color(1.0, 1.0, 1.0, 1.0),
    Color(0.08, 0.08, 0.09, 1.0),
];

/// How see-through the highlighter's lines are.
const TINT: f32 = 0.42;

/// A line of text's height, against its letters'.
pub const LINE: f32 = 1.3;
/// `Fonts::big`'s size: text is drawn with it, scaled.
pub const BIG: f32 = 32.0;

/// One thing drawn, in the pixels of what's under it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Mark {
    pub what: What,
    pub colour: usize,
    /// Its line's thickness, or its letters' size.
    pub width: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum What {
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

/// The box round two corners, as (x, y, w, h).
pub fn boxed(a: Point, b: Point) -> (f32, f32, f32, f32) {
    (a.0.min(b.0), a.1.min(b.1), (a.0 - b.0).abs(), (a.1 - b.1).abs())
}

/// How far `p` is from the line from `a` to `b`.
pub fn off_line(p: Point, a: Point, b: Point) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let long = dx * dx + dy * dy;
    let t = if long > 0.0 { (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / long).clamp(0.0, 1.0) } else { 0.0 };
    (p.0 - a.0 - dx * t).hypot(p.1 - a.1 - dy * t)
}

/// How far `p` is from a line through `pts`.
pub fn off_path(p: Point, pts: &[Point]) -> f32 {
    match pts {
        [one] => off_line(p, *one, *one),
        _ => pts.windows(2).map(|s| off_line(p, s[0], s[1])).fold(f32::MAX, f32::min),
    }
}

/// `b`, moved so the shape from `a` is even (Shift): a square or a circle,
/// or an arrow straight along, up or at 45°.
pub fn even(a: Point, b: Point, arrow: bool) -> Point {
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
    pub fn touched(&self, p: Point, reach: f32) -> bool {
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
    pub fn nothing(&self, unit: f32) -> bool {
        match &self.what {
            What::Arrow(a, b) | What::Box(a, b) | What::Circle(a, b) => (a.0 - b.0).hypot(a.1 - b.1) < 3.0 * unit,
            What::Text { text, .. } => text.trim().is_empty(),
            _ => false,
        }
    }

    /// The box what changed last is in, in the picture's pixels: a line's
    /// newest stretch, or all of a shape.
    pub fn fresh(&self) -> Option<(f32, f32, f32, f32)> {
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
    pub fn draw(&self, p: &Painter, f: &Fonts, x: f32, y: f32, k: f32) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_eraser_takes_what_it_touches_and_nothing_else() {
        let l = Mark { what: What::Line(vec![(0.0, 0.0), (100.0, 0.0)]), colour: 0, width: 4.0 };
        assert!(l.touched((50.0, 6.0), 5.0) && !l.touched((50.0, 8.0), 5.0));
        let shape = |what| Mark { what, colour: 0, width: 4.0 };
        // Its edge, not what's inside it.
        let b = shape(What::Box((200.0, 100.0), (0.0, 0.0)));
        assert!(b.touched((0.0, 50.0), 5.0) && b.touched((100.0, 100.0), 5.0) && !b.touched((100.0, 50.0), 5.0));
        let c = shape(What::Circle((0.0, 0.0), (200.0, 100.0)));
        assert!(c.touched((100.0, 0.0), 5.0) && !c.touched((0.0, 0.0), 5.0) && !c.touched((100.0, 50.0), 5.0));
        let words = What::Text { at: (10.0, 10.0), text: "one\ntwo".into(), wide: 200.0 };
        let t = Mark { what: words, colour: 4, width: 40.0 };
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
}
