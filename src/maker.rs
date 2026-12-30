//! The maker's mark: the CornyBirdy bird, drawn from its outline (no image
//! files in the repo), beside the name at the right of Settings > System > About.

use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_BEZIER_SEGMENT, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED,
};
use windows::Win32::Graphics::Direct2D::ID2D1PathGeometry;

use crate::gfx::{pt, Color, Painter};

pub const URL: &str = "https://github.com/CornyBirdy";

/// The outline's own box: left, top, width, height.
const BOX: (f32, f32, f32, f32) = (154.0, 54.0, 904.0, 688.0);

/// The outline, as SVG path data: absolute M, L, C and Z only.
const OUTLINE: &str = "M756.28 122.09 L706.47 165.39 C676.21 130.58 626.06 120.98 585.08 142.16 C544.11 163.35 522.93 209.81 533.83 254.63 C544.73 299.45 584.87 331.00 631.00 331.00 L770.00 331.00 C858.91 331.00 910.30 450.54 844.00 528.50 C912.55 606.26 862.89 731.00 775.00 731.00 L500.00 731.00 L542.22 641.38 C551.81 621.03 565.20 607.01 586.86 594.64 C626.28 572.15 676.88 537.21 704.01 497.00 L770.00 497.00 C795.58 497.00 817.75 477.48 819.83 450.91 C822.14 421.57 798.90 397.00 770.00 397.00 L631.00 397.00 C554.43 397.00 487.79 344.62 469.70 270.22 C451.61 195.82 486.76 118.69 554.78 83.53 C622.80 48.37 706.05 64.31 756.28 122.09 Z \
    M775.00 663.00 C801.82 663.00 823.61 641.44 824.01 614.73 C824.42 587.48 802.41 565.00 775.00 565.00 L696.77 565.00 C668.25 565.00 643.32 580.81 631.16 606.61 L604.60 663.00 L775.00 663.00 Z \
    M192.30 60.30 L433.46 217.56 C429.73 272.28 448.88 326.09 486.32 366.17 C523.76 406.25 576.15 429.00 631.00 429.00 L706.40 429.00 C682.77 474.27 669.08 502.57 603.80 546.43 C500.65 615.73 426.19 618.02 387.00 622.50 C462.92 552.58 496.38 529.88 539.80 514.20 C459.36 527.15 406.63 520.95 386.30 475.20 L468.60 476.15 C530.33 476.86 569.94 484.03 593.20 492.50 C540.56 453.98 472.16 452.19 439.91 451.82 C397.24 451.32 376.91 446.59 338.24 428.14 L271.50 396.30 L366.35 396.75 C437.49 397.09 482.89 406.25 509.40 417.30 C446.63 367.30 362.74 372.73 323.71 372.55 C282.03 372.35 262.60 367.02 226.54 345.88 L164.30 309.40 L263.55 310.35 C337.99 311.06 392.73 321.47 429.30 333.90 C403.91 315.11 359.91 292.82 297.52 287.59 C251.69 283.75 233.85 274.22 208.30 239.91 L164.20 180.70 L257.45 216.10 C327.39 242.65 382.11 272.47 420.50 298.10 C388.12 257.64 345.63 226.53 297.30 206.16 C255.78 188.67 240.94 173.88 223.10 132.22 L192.30 60.30 Z \
    M522.94 618.99 C471.94 639.25 431.30 644.00 404.95 646.76 C358.78 651.59 333.50 667.56 265.00 728.00 C357.00 726.00 430.94 702.99 522.94 618.99 Z \
    M652.00 307.00 C677.40 273.61 718.67 209.55 823.99 193.37 C876.06 185.37 968.57 185.60 996.00 270.00 C856.11 160.98 747.26 263.04 652.00 307.00 Z \
    M872.00 244.00 C898.00 253.33 924.00 262.67 950.00 272.00 C939.67 305.44 877.33 304.23 872.00 244.00 Z \
    M849.63 349.65 C890.86 316.77 928.49 316.97 958.64 301.90 C984.71 288.87 1001.33 266.34 1030.98 291.26 C1065.83 320.54 1046.31 354.53 1038.00 372.00 C1039.34 321.15 984.53 305.51 939.24 360.49 C888.30 422.33 932.47 472.63 865.04 525.84 C885.72 493.95 891.21 462.79 888.24 432.84 C883.86 388.49 862.62 363.70 849.63 349.65 Z";

#[derive(Debug, PartialEq)]
pub(crate) enum Step {
    Move([f32; 2]),
    Line([f32; 2]),
    Curve([f32; 6]),
    Close,
}

/// Reads path data into steps; None if it isn't all M, L, C and Z.
pub(crate) fn steps(d: &str) -> Option<Vec<Step>> {
    fn take<const N: usize>(first: &str, words: &mut std::str::SplitWhitespace) -> Option<[f32; N]> {
        let mut v = [0.0; N];
        v[0] = first.parse().ok()?;
        for n in &mut v[1..] {
            *n = words.next()?.parse().ok()?;
        }
        Some(v)
    }
    let mut out = Vec::new();
    let mut words = d.split_whitespace();
    while let Some(w) = words.next() {
        let (op, first) = w.split_at_checked(1)?;
        out.push(match op {
            "M" => Step::Move(take(first, &mut words)?),
            "L" => Step::Line(take(first, &mut words)?),
            "C" => Step::Curve(take(first, &mut words)?),
            "Z" => Step::Close,
            _ => return None,
        });
    }
    Some(out)
}

/// How tall the mark is when it's `w` wide.
pub fn height(w: f32) -> f32 {
    w * BOX.3 / BOX.2
}

/// Draws the mark `w` wide with its top left at (x, y).
pub fn draw(p: &Painter, x: f32, y: f32, w: f32, c: Color) {
    let k = w / BOX.2;
    if let Some(g) = shape(p, OUTLINE, x - BOX.0 * k, y - BOX.1 * k, k) {
        p.fill_geometry(&g, c);
    }
}

/// An outline (`d`: absolute M, L, C and Z only, each number a word of its
/// own) with its (0, 0) at (x, y), `k` times its own size.
pub fn shape(p: &Painter, d: &str, x: f32, y: f32, k: f32) -> Option<ID2D1PathGeometry> {
    let steps = steps(d)?;
    let at = |px: f32, py: f32| pt(x + px * k, y + py * k);
    p.path(|s| unsafe {
        for step in &steps {
            match *step {
                Step::Move([a, b]) => s.BeginFigure(at(a, b), D2D1_FIGURE_BEGIN_FILLED),
                Step::Line([a, b]) => s.AddLine(at(a, b)),
                Step::Curve([a, b, c, d, e, f]) => {
                    s.AddBezier(&D2D1_BEZIER_SEGMENT { point1: at(a, b), point2: at(c, d), point3: at(e, f) })
                }
                Step::Close => s.EndFigure(D2D1_FIGURE_END_CLOSED),
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outline_reads_and_every_figure_closes() {
        let s = steps(OUTLINE).expect("only M, L, C and Z");
        let open = s.iter().filter(|s| matches!(s, Step::Move(_))).count();
        let closed = s.iter().filter(|s| **s == Step::Close).count();
        assert_eq!((open, closed), (7, 7));
        assert_eq!(s.last(), Some(&Step::Close));
    }
}
