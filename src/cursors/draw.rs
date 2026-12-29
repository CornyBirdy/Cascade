//! Cascade's own mouse pointers, drawn from shapes rather than kept as
//! pictures, so every size is sharp and any colour works. Plain arithmetic
//! on numbers and pixels (no Windows in here), giving the files Windows
//! loads a pointer from: `.cur`, and `.ani` for the two that move.
//!
//! Shapes are laid out in a 32 x 32 box, the size of a pointer at 100%, and
//! painted from their distance to each pixel, which is what makes outlines
//! of any width and soft edges cheap.

/// What a pointer is for: Windows' seventeen, in the order of its own list
/// (and of the schemes in the registry).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    Arrow,
    Help,
    AppStarting,
    Wait,
    Crosshair,
    IBeam,
    NWPen,
    No,
    SizeNS,
    SizeWE,
    SizeNWSE,
    SizeNESW,
    SizeAll,
    UpArrow,
    Hand,
    Pin,
    Person,
}

pub const ROLES: [Role; 17] = [
    Role::Arrow,
    Role::Help,
    Role::AppStarting,
    Role::Wait,
    Role::Crosshair,
    Role::IBeam,
    Role::NWPen,
    Role::No,
    Role::SizeNS,
    Role::SizeWE,
    Role::SizeNWSE,
    Role::SizeNESW,
    Role::SizeAll,
    Role::UpArrow,
    Role::Hand,
    Role::Pin,
    Role::Person,
];

impl Role {
    /// Its value under `Control Panel\Cursors`.
    pub fn name(self) -> &'static str {
        match self {
            Role::Arrow => "Arrow",
            Role::Help => "Help",
            Role::AppStarting => "AppStarting",
            Role::Wait => "Wait",
            Role::Crosshair => "Crosshair",
            Role::IBeam => "IBeam",
            Role::NWPen => "NWPen",
            Role::No => "No",
            Role::SizeNS => "SizeNS",
            Role::SizeWE => "SizeWE",
            Role::SizeNWSE => "SizeNWSE",
            Role::SizeNESW => "SizeNESW",
            Role::SizeAll => "SizeAll",
            Role::UpArrow => "UpArrow",
            Role::Hand => "Hand",
            Role::Pin => "Pin",
            Role::Person => "Person",
        }
    }

    /// Windows' own file for it, in `%SystemRoot%\cursors` (the two without
    /// one are built into Windows).
    pub fn windows_file(self) -> Option<&'static str> {
        Some(match self {
            Role::Arrow => "aero_arrow.cur",
            Role::Help => "aero_helpsel.cur",
            Role::AppStarting => "aero_working.ani",
            Role::Wait => "aero_busy.ani",
            Role::Crosshair | Role::IBeam => return None,
            Role::NWPen => "aero_pen.cur",
            Role::No => "aero_unavail.cur",
            Role::SizeNS => "aero_ns.cur",
            Role::SizeWE => "aero_ew.cur",
            Role::SizeNWSE => "aero_nwse.cur",
            Role::SizeNESW => "aero_nesw.cur",
            Role::SizeAll => "aero_move.cur",
            Role::UpArrow => "aero_up.cur",
            Role::Hand => "aero_link.cur",
            Role::Pin => "aero_pin.cur",
            Role::Person => "aero_person.cur",
        })
    }

    pub fn moves(self) -> bool {
        matches!(self, Role::AppStarting | Role::Wait)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Shape {
    /// An arrow with a tail and soft corners.
    Rounded,
    /// A plump arrowhead with no tail.
    Soft,
    /// The classic arrow, corners as sharp as they come.
    Sharp,
    /// A disc, its middle being where it points.
    Dot,
}

impl Shape {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "rounded" => Shape::Rounded,
            "soft" => Shape::Soft,
            "sharp" => Shape::Sharp,
            "dot" => Shape::Dot,
            _ => return None,
        })
    }

    /// How round the corners of everything but the arrow are.
    fn round(self) -> f32 {
        if self == Shape::Sharp {
            0.0
        } else {
            0.8
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Finish {
    Solid,
    /// See-through, brighter along its rim.
    Glass,
    /// Only a line round the shape.
    Outline,
}

impl Finish {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "solid" => Finish::Solid,
            "glass" => Finish::Glass,
            "outline" => Finish::Outline,
            _ => return None,
        })
    }
}

/// How a set of pointers looks. Colours are 0xRRGGBB.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Style {
    pub shape: Shape,
    pub finish: Finish,
    pub fill: u32,
    /// The outline's width, in 32nds of the pointer's box.
    pub edge: f32,
    /// The moving part of the busy ring.
    pub mark: u32,
}

impl Style {
    /// The outline's colour: whichever of black and white stands out from the fill.
    pub fn edge_colour(&self) -> u32 {
        if light(self.fill) {
            0x1A1A1A
        } else {
            0xFFFFFF
        }
    }
}

/// Whether black reads better than white on `c`.
fn light(c: u32) -> bool {
    let [r, g, b] = rgb(c);
    0.299 * r + 0.587 * g + 0.114 * b > 0.58
}

fn rgb(c: u32) -> [f32; 3] {
    [(c >> 16) & 0xFF, (c >> 8) & 0xFF, c & 0xFF].map(|v| v as f32 / 255.0)
}

// --------------------------------------------------------------- shapes --

type Pt = (f32, f32);

enum Prim {
    /// A closed polygon grown by a radius (which rounds its corners).
    Poly(Vec<Pt>, f32),
    /// A line with round ends: from, to, half its width.
    Line(Pt, Pt, f32),
    /// Part of a ring with round ends: centre, radius, half its width, the
    /// middle of the arc's angle and half its length (radians).
    Arc(Pt, f32, f32, f32, f32),
}

fn sub(a: Pt, b: Pt) -> Pt {
    (a.0 - b.0, a.1 - b.1)
}

fn dot(a: Pt, b: Pt) -> f32 {
    a.0 * b.0 + a.1 * b.1
}

fn len(a: Pt) -> f32 {
    dot(a, a).sqrt()
}

/// The distance from `p` to the segment a-b.
fn to_segment(p: Pt, a: Pt, b: Pt) -> f32 {
    let (pa, ba) = (sub(p, a), sub(b, a));
    let t = (dot(pa, ba) / dot(ba, ba).max(1e-9)).clamp(0.0, 1.0);
    len(sub(pa, (ba.0 * t, ba.1 * t)))
}

impl Prim {
    /// How far `p` is from its edge (negative inside).
    fn distance(&self, p: Pt) -> f32 {
        match self {
            Prim::Poly(pts, r) => {
                let (mut d, mut inside) = (f32::MAX, false);
                for (i, &a) in pts.iter().enumerate() {
                    let b = pts[(i + 1) % pts.len()];
                    d = d.min(to_segment(p, a, b));
                    if (a.1 > p.1) != (b.1 > p.1) && p.0 < (b.0 - a.0) * (p.1 - a.1) / (b.1 - a.1) + a.0 {
                        inside = !inside;
                    }
                }
                (if inside { -d } else { d }) - r
            }
            Prim::Line(a, b, r) => to_segment(p, *a, *b) - r,
            Prim::Arc(c, r, w, mid, half) => {
                let v = sub(p, *c);
                let turn = std::f32::consts::TAU;
                let off = (v.1.atan2(v.0) - mid).rem_euclid(turn);
                let off = off.min(turn - off);
                if off <= *half {
                    (len(v) - r).abs() - w
                } else {
                    let end = |a: f32| len(sub(v, (r * a.cos(), r * a.sin())));
                    end(mid - half).min(end(mid + half)) - w
                }
            }
        }
    }
}

/// A polygon with its corners rounded to `r`, its sides staying where they
/// are: each side moved in by `r`, to be grown back out by it.
fn rounded(pts: &[Pt], r: f32) -> Prim {
    if r <= 0.0 {
        return Prim::Poly(pts.to_vec(), 0.0);
    }
    let n = pts.len();
    let area: f32 = (0..n).map(|i| pts[i].0 * pts[(i + 1) % n].1 - pts[(i + 1) % n].0 * pts[i].1).sum();
    let side = area.signum();
    // Each side as a point on it and its direction, moved in.
    let sides: Vec<(Pt, Pt)> = (0..n)
        .map(|i| {
            let (a, b) = (pts[i], pts[(i + 1) % n]);
            let d = sub(b, a);
            let l = len(d).max(1e-6);
            let d = (d.0 / l, d.1 / l);
            ((a.0 - d.1 * r * side, a.1 + d.0 * r * side), d)
        })
        .collect();
    let moved = (0..n)
        .map(|i| {
            let ((p, d), (q, e)) = (sides[(i + n - 1) % n], sides[i]);
            let cross = d.0 * e.1 - d.1 * e.0;
            if cross.abs() < 1e-4 {
                return q;
            }
            let pq = sub(q, p);
            let t = (pq.0 * e.1 - pq.1 * e.0) / cross;
            (p.0 + d.0 * t, p.1 + d.1 * t)
        })
        .collect();
    Prim::Poly(moved, r)
}

fn disc(c: Pt, r: f32) -> Prim {
    Prim::Line(c, c, r)
}

fn ring(c: Pt, r: f32, half: f32) -> Prim {
    Prim::Arc(c, r, half, 0.0, std::f32::consts::PI)
}

/// `pts` turned by `deg` (clockwise on screen) and moved to `c`.
fn placed(pts: &[Pt], deg: f32, c: Pt) -> Vec<Pt> {
    let (s, k) = deg.to_radians().sin_cos();
    pts.iter().map(|&(x, y)| (c.0 + x * k - y * s, c.1 + x * s + y * k)).collect()
}

#[derive(Clone, Copy, PartialEq)]
enum Ink {
    /// Filled and outlined, as the style has it.
    Body,
    /// In the outline's colour, on top.
    Detail,
    /// The busy ring's moving part.
    Mark,
}

struct Layer {
    ink: Ink,
    prims: Vec<Prim>,
}

fn body(prims: Vec<Prim>) -> Layer {
    Layer { ink: Ink::Body, prims }
}

const MID: Pt = (16.0, 16.0);

/// The pointing part, and where it points.
fn pointer(shape: Shape) -> (Vec<Layer>, Pt) {
    let at = |pts: &[Pt]| pts.iter().map(|p| (p.0 + 3.0, p.1 + 3.0)).collect::<Vec<Pt>>();
    // Rounding pulls the point in a little; it starts further out to make up for it.
    let arrow = [(0.0, 0.0), (0.0, 17.0), (3.9, 13.4), (6.5, 19.4), (9.3, 18.2), (6.7, 12.3), (12.1, 12.3)];
    match shape {
        Shape::Sharp => (vec![body(vec![rounded(&at(&arrow), 0.0)])], (3.0, 3.0)),
        Shape::Rounded => {
            let arrow = [(-0.5, -1.2), (-0.5, 17.6), (4.0, 13.6), (6.6, 19.8), (10.0, 18.3), (7.4, 12.6), (13.3, 12.6)];
            (vec![body(vec![rounded(&at(&arrow), 1.1)])], (3.0, 3.0))
        }
        Shape::Soft => {
            let head = [(-1.4, -1.4), (4.8, 17.4), (8.3, 8.3), (17.4, 4.8)];
            (vec![body(vec![rounded(&at(&head), 1.6)])], (3.0, 3.0))
        }
        Shape::Dot => (vec![body(vec![disc(MID, 5.5)])], MID),
    }
}

/// Both ways along a line at `deg`.
fn resize(shape: Shape, deg: f32) -> Prim {
    let pts = [
        (-11.0, 0.0),
        (-5.8, -5.2),
        (-5.8, -1.4),
        (5.8, -1.4),
        (5.8, -5.2),
        (11.0, 0.0),
        (5.8, 5.2),
        (5.8, 1.4),
        (-5.8, 1.4),
        (-5.8, 5.2),
    ];
    rounded(&placed(&pts, deg, MID), shape.round())
}

/// How long the busy ring takes to go round, in frames.
pub const FRAMES: usize = 24;

/// A busy ring: the ring, and the part of it that moves, `t` (0 to 1) round.
fn spinner(c: Pt, r: f32, half: f32, t: f32) -> [Layer; 2] {
    let mid = t * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
    [
        body(vec![ring(c, r, half)]),
        Layer { ink: Ink::Mark, prims: vec![Prim::Arc(c, r, half, mid, 0.75)] },
    ]
}

/// Everything in a pointer, back to front, and where it points.
fn layers(role: Role, shape: Shape, t: f32) -> (Vec<Layer>, Pt) {
    let round = shape.round();
    let sharp = shape == Shape::Sharp;
    let with = |badge: Vec<Layer>| {
        let (mut l, hot) = pointer(shape);
        l.extend(badge);
        (l, hot)
    };
    // Where a small sign sits beside the pointer.
    let badge: Pt = if shape == Shape::Dot { (25.0, 24.0) } else { (22.5, 23.0) };
    let near = |x: f32, y: f32| (badge.0 + x, badge.1 + y);
    match role {
        Role::Arrow => pointer(shape),
        Role::Help => with(vec![body(vec![
            Prim::Arc(near(0.0, -3.2), 2.7, 1.1, -0.65, 2.1),
            Prim::Line(near(1.0, -0.9), near(0.0, 1.0), 1.1),
            disc(near(0.0, 4.6), 1.35),
        ])]),
        Role::AppStarting => with(spinner(badge, 4.4, 1.5, t).into()),
        Role::Wait => (spinner(MID, 8.5, 2.2, t).into(), MID),
        Role::Crosshair => {
            let arm = |a: Pt, b: Pt| Prim::Line(a, b, if sharp { 0.8 } else { 1.0 });
            let l = vec![
                arm((16.0, 5.0), (16.0, 12.0)),
                arm((16.0, 20.0), (16.0, 27.0)),
                arm((5.0, 16.0), (12.0, 16.0)),
                arm((20.0, 16.0), (27.0, 16.0)),
                disc(MID, 0.9),
            ];
            (vec![body(l)], MID)
        }
        Role::IBeam => {
            let bar = |x0: f32, y0: f32, x1: f32, y1: f32| {
                rounded(&[(x0, y0), (x1, y0), (x1, y1), (x0, y1)], if sharp { 0.0 } else { 0.7 })
            };
            let l = vec![bar(15.0, 7.0, 17.0, 25.0), bar(12.0, 6.0, 20.0, 8.0), bar(12.0, 24.0, 20.0, 26.0)];
            (vec![body(l)], MID)
        }
        Role::NWPen => {
            // Lying from its tip, up and to the right.
            // (its point further out when rounding would pull it in).
            let tip = if sharp { 0.0 } else { -1.2 };
            let pen = [(tip, 0.0), (6.0, -2.7), (22.0, -2.7), (22.0, 2.7), (6.0, 2.7)];
            let line = placed(&[(6.4, -2.5), (6.4, 2.5), (18.0, -2.5), (18.0, 2.5)], -45.0, (5.0, 27.0));
            let l = vec![
                body(vec![rounded(&placed(&pen, -45.0, (5.0, 27.0)), round)]),
                Layer {
                    ink: Ink::Detail,
                    prims: vec![Prim::Line(line[0], line[1], 0.5), Prim::Line(line[2], line[3], 0.5)],
                },
            ];
            (l, (5.0, 27.0))
        }
        Role::No => {
            let d = 6.2;
            let l = vec![ring(MID, 8.8, 1.7), Prim::Line((16.0 - d, 16.0 - d), (16.0 + d, 16.0 + d), 1.7)];
            (vec![body(l)], MID)
        }
        Role::SizeNS => (vec![body(vec![resize(shape, 90.0)])], MID),
        Role::SizeWE => (vec![body(vec![resize(shape, 0.0)])], MID),
        Role::SizeNWSE => (vec![body(vec![resize(shape, 45.0)])], MID),
        Role::SizeNESW => (vec![body(vec![resize(shape, -45.0)])], MID),
        Role::SizeAll => (vec![body(vec![resize(shape, 0.0), resize(shape, 90.0)])], MID),
        Role::UpArrow => {
            let up = [(16.0, 3.0), (22.6, 10.6), (17.5, 10.6), (17.5, 26.0), (14.5, 26.0), (14.5, 10.6), (9.4, 10.6)];
            (vec![body(vec![rounded(&up, round)])], (16.0, 3.0))
        }
        Role::Hand => {
            let palm = [(8.7, 15.0), (24.7, 15.0), (24.7, 21.5), (21.8, 28.5), (12.4, 28.5), (8.7, 23.0)];
            let hand = vec![
                Prim::Line((11.0, 5.6), (11.0, 18.0), 2.2),
                Prim::Line((15.2, 12.6), (15.2, 18.0), 2.1),
                Prim::Line((19.2, 13.2), (19.2, 18.0), 2.1),
                Prim::Line((22.8, 14.8), (22.8, 19.0), 1.9),
                Prim::Line((5.9, 17.6), (10.6, 23.4), 2.0),
                rounded(&palm, 1.6),
            ];
            let gap = |x: f32, y: f32| Prim::Line((x, y), (x, 18.2), 0.42);
            let l = vec![
                body(hand),
                Layer { ink: Ink::Detail, prims: vec![gap(13.15, 12.6), gap(17.2, 13.0), gap(21.1, 14.0)] },
            ];
            (l, (11.0, 3.5))
        }
        Role::Pin => with(vec![
            body(vec![
                disc(near(0.0, -1.8), 3.9),
                rounded(&[near(-3.6, -0.4), near(3.6, -0.4), near(0.0, 6.6)], round),
            ]),
            Layer { ink: Ink::Detail, prims: vec![disc(near(0.0, -1.8), 1.4)] },
        ]),
        Role::Person => with(vec![body(vec![
            disc(near(0.0, -3.4), 2.5),
            rounded(&[near(-4.4, 5.6), near(-4.4, 3.2), near(-2.2, 0.8), near(2.2, 0.8), near(4.4, 3.2), near(4.4, 5.6)], round),
        ])]),
    }
}

// ------------------------------------------------------------- painting --

/// A picture: RGBA, not multiplied by its alpha, top row first.
pub struct Picture {
    pub size: usize,
    pub rgba: Vec<u8>,
    /// The pixel it points with.
    pub hot: (u16, u16),
}

/// `role`'s pointer, `size` pixels square, `t` (0 to 1) through its turn.
pub fn picture(role: Role, style: &Style, size: usize, t: f32) -> Picture {
    let (layers, hot) = layers(role, style.shape, t);
    let k = size as f32 / 32.0;
    let edge = rgb(style.edge_colour());
    let fill = rgb(style.fill);
    let mut rgba = vec![0u8; size * size * 4];
    for y in 0..size {
        for x in 0..size {
            let p = ((x as f32 + 0.5) / k, (y as f32 + 0.5) / k);
            // Multiplied by alpha while the layers go on.
            let mut out = [0.0f32; 4];
            let mut over = |c: [f32; 3], a: f32| {
                for i in 0..3 {
                    out[i] = c[i] * a + out[i] * (1.0 - a);
                }
                out[3] = a + out[3] * (1.0 - a);
            };
            for l in &layers {
                let d = l.prims.iter().map(|s| s.distance(p)).fold(f32::MAX, f32::min);
                // How much of the pixel is within `w` of the shape.
                let within = |w: f32| ((w - d) * k + 0.5).clamp(0.0, 1.0);
                let whole = within(style.edge);
                if whole == 0.0 {
                    continue;
                }
                match l.ink {
                    Ink::Body => {
                        let inner = within(0.0);
                        match style.finish {
                            Finish::Solid => {
                                over(edge, whole);
                                over(fill, inner);
                            }
                            Finish::Glass => {
                                // Lit from above: more there at the top, and a bright rim.
                                over(edge, (whole - inner).max(0.0) * 0.85);
                                over(fill, inner * (0.62 - 0.3 * p.1 / 32.0));
                                let rim = (1.0 - (d + 0.6).abs() / 0.7).clamp(0.0, 1.0);
                                over([1.0; 3], inner * rim * 0.45);
                            }
                            Finish::Outline => {
                                over(edge, (whole - inner).max(0.0));
                                over(fill, (inner - within(-1.5)).max(0.0));
                            }
                        }
                    }
                    // Lines inside a hollow shape are drawn in its own colour.
                    Ink::Detail if style.finish == Finish::Outline => over(fill, within(0.0)),
                    Ink::Detail => over(edge, within(0.0)),
                    Ink::Mark => over(rgb(style.mark), within(0.0)),
                }
            }
            let a = out[3];
            if a > 0.0 {
                let at = (y * size + x) * 4;
                for i in 0..3 {
                    rgba[at + i] = (out[i] / a * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                }
                rgba[at + 3] = (a * 255.0 + 0.5) as u8;
            }
        }
    }
    let px = |v: f32| ((v * k) as u16).min(size as u16 - 1);
    Picture { size, rgba, hot: (px(hot.0), px(hot.1)) }
}

// ---------------------------------------------------------------- files --

/// The sizes a still pointer's file holds: Windows takes the nearest one to
/// the size it shows (pointer size and screen scale), and stretches it.
const SIZES: [usize; 9] = [32, 40, 48, 64, 80, 96, 128, 192, 256];
/// The moving ones stop sooner: Windows won't load an `.ani` whose frames
/// have a 128 px picture beside these (its own go up to 64).
const MOVING: [usize; 4] = [32, 48, 64, 96];

fn u16s(out: &mut Vec<u8>, v: &[u16]) {
    v.iter().for_each(|v| out.extend(v.to_le_bytes()));
}

fn u32s(out: &mut Vec<u8>, v: &[u32]) {
    v.iter().for_each(|v| out.extend(v.to_le_bytes()));
}

/// A `.cur` file of `pictures`.
pub fn cur(pictures: &[Picture]) -> Vec<u8> {
    // Each picture: a bitmap header, the colours, then a mask a bit a pixel
    // (set: leave the screen alone), rows from the bottom up.
    let blobs: Vec<Vec<u8>> = pictures
        .iter()
        .map(|p| {
            let n = p.size;
            let row = n.div_ceil(32) * 4;
            let mut b = Vec::with_capacity(40 + n * n * 4 + row * n);
            u32s(&mut b, &[40, n as u32, 2 * n as u32]);
            u16s(&mut b, &[1, 32]);
            u32s(&mut b, &[0, (n * n * 4 + row * n) as u32, 0, 0, 0, 0]);
            for y in (0..n).rev() {
                for px in p.rgba[y * n * 4..(y + 1) * n * 4].as_chunks::<4>().0 {
                    b.extend([px[2], px[1], px[0], px[3]]);
                }
            }
            for y in (0..n).rev() {
                let mut bits = vec![0u8; row];
                for x in 0..n {
                    if p.rgba[(y * n + x) * 4 + 3] == 0 {
                        bits[x / 8] |= 0x80 >> (x % 8);
                    }
                }
                b.extend(bits);
            }
            b
        })
        .collect();
    let mut out = Vec::new();
    u16s(&mut out, &[0, 2, pictures.len() as u16]);
    let mut at = 6 + 16 * pictures.len();
    for (p, b) in pictures.iter().zip(&blobs) {
        // 256 doesn't fit in a byte: 0 stands for it.
        let side = p.size as u8;
        out.extend([side, side, 0, 0]);
        u16s(&mut out, &[p.hot.0, p.hot.1]);
        u32s(&mut out, &[b.len() as u32, at as u32]);
        at += b.len();
    }
    blobs.iter().for_each(|b| out.extend(b));
    out
}

/// An `.ani` file of `.cur` files, each shown for `ticks` 60ths of a second.
pub fn ani(frames: &[Vec<u8>], ticks: u32) -> Vec<u8> {
    let chunk = |id: &[u8; 4], data: &[u8]| {
        let mut c = id.to_vec();
        u32s(&mut c, &[data.len() as u32]);
        c.extend(data);
        if data.len() % 2 == 1 {
            c.push(0);
        }
        c
    };
    let n = frames.len() as u32;
    let mut head = Vec::new();
    // Its size, frames, steps, then unused ones, the speed, and "frames are cursors".
    u32s(&mut head, &[36, n, n, 0, 0, 0, 0, ticks, 1]);
    let mut list = b"fram".to_vec();
    frames.iter().for_each(|f| list.extend(chunk(b"icon", f)));
    let mut riff = b"ACON".to_vec();
    riff.extend(chunk(b"anih", &head));
    riff.extend(chunk(b"LIST", &list));
    chunk(b"RIFF", &riff)
}

/// `role`'s whole file: (its extension, its bytes).
pub fn file(role: Role, style: &Style) -> (&'static str, Vec<u8>) {
    let still = |sizes: &[usize], t: f32| cur(&sizes.iter().map(|&s| picture(role, style, s, t)).collect::<Vec<_>>());
    if role.moves() {
        let frames: Vec<_> = (0..FRAMES).map(|f| still(&MOVING, f as f32 / FRAMES as f32)).collect();
        ("ani", ani(&frames, 2))
    } else {
        ("cur", still(&SIZES, 0.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STYLE: Style = Style { shape: Shape::Rounded, finish: Finish::Solid, fill: 0x111111, edge: 1.1, mark: 0x0078D4 };

    fn alpha(p: &Picture, x: usize, y: usize) -> u8 {
        p.rgba[(y * p.size + x) * 4 + 3]
    }

    #[test]
    fn every_pointer_points_with_a_pixel_it_draws() {
        for shape in [Shape::Rounded, Shape::Soft, Shape::Sharp, Shape::Dot] {
            for role in ROLES {
                for size in [32, 48, 128] {
                    let p = picture(role, &Style { shape, ..STYLE }, size, 0.0);
                    let (hx, hy) = (p.hot.0 as usize, p.hot.1 as usize);
                    // The busy ring points with the middle of its hole.
                    if role != Role::Wait {
                        assert!(alpha(&p, hx, hy) > 60, "{role:?} {shape:?} at {size}: nothing where it points");
                    }
                    // Nothing runs off the picture's corners.
                    assert_eq!(alpha(&p, size - 1, 0), 0, "{role:?} {shape:?}");
                    assert_eq!(alpha(&p, 0, 0), 0, "{role:?} {shape:?}");
                }
            }
        }
    }

    #[test]
    fn the_edge_stands_out_from_the_fill() {
        assert_eq!(Style { fill: 0xFFFFFF, ..STYLE }.edge_colour(), 0x1A1A1A);
        assert_eq!(Style { fill: 0x111111, ..STYLE }.edge_colour(), 0xFFFFFF);
        let p = picture(Role::Arrow, &STYLE, 128, 0.0);
        // Well inside the arrow: the fill, solid.
        let at = (40 * 128 + 20) * 4;
        assert_eq!(p.rgba[at..at + 4], [0x11, 0x11, 0x11, 255]);
    }

    #[test]
    fn files_are_laid_out_as_windows_reads_them() {
        let (ext, f) = file(Role::Arrow, &STYLE);
        assert_eq!(ext, "cur");
        assert_eq!(f[..6], [0, 0, 2, 0, SIZES.len() as u8, 0]);
        // The last picture ends where the file does, and starts with a bitmap header.
        let e = &f[6 + 16 * (SIZES.len() - 1)..];
        let int = |b: &[u8]| u32::from_le_bytes(b[..4].try_into().unwrap()) as usize;
        let (size, at) = (int(&e[8..]), int(&e[12..]));
        assert_eq!(at + size, f.len());
        assert_eq!(int(&f[at..]), 40);

        let (ext, f) = file(Role::Wait, &STYLE);
        assert_eq!(ext, "ani");
        assert_eq!((&f[..4], &f[8..16]), (&b"RIFF"[..], &b"ACONanih"[..]));
        assert_eq!(int(&f[4..]) + 8, f.len());
        assert_eq!(int(&f[24..]), FRAMES);
    }
}
