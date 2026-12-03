//! Draws a window's picture bent into the genie (see `minanim`), a pixel
//! line at a time, into a frame that's put on the screen in one go.
//!
//! Done here rather than with a stack of DWM thumbnail slices: each slice
//! was its own update to DWM, so a frame often went to the screen with only
//! some of them moved (the picture torn into strips), a hundred updates a
//! frame left time for only a few frames, and each slice was resampled on
//! its own (blurred, smeared text). Here every line of the funnel is its own
//! width, so its sides are smooth, the picture is drawn 1:1 where it isn't
//! squeezed (sharp at its start and end), and squeezed lines are averaged,
//! not skipped (no shimmer).
//!
//! No Win32 here: it's plain pixels, so it can be tested on its own.

use crate::minmath::{Edge, GenieLines, Rect};

/// A picture of a window: premultiplied BGRA, as a 32-bit DIB holds it,
/// `w` × `h` pixels, row after row.
pub struct Picture {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u32>,
}

/// A frame being drawn: `w` × `h` pixels, row after row, whose top left is
/// at (`x`, `y`) on the screen.
pub struct Frame<'a> {
    pub px: &'a mut [u32],
    pub w: usize,
    pub h: usize,
    pub x: i32,
    pub y: i32,
}

/// Pixels drawn, in a frame's own terms: left, top, right, bottom (the right
/// and bottom just past the last).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bounds {
    pub l: usize,
    pub t: usize,
    pub r: usize,
    pub b: usize,
}

impl Bounds {
    fn grow(self, o: Bounds) -> Bounds {
        Bounds { l: self.l.min(o.l), t: self.t.min(o.t), r: self.r.max(o.r), b: self.b.max(o.b) }
    }

    pub fn union(a: Option<Bounds>, b: Option<Bounds>) -> Option<Bounds> {
        match (a, b) {
            (Some(a), Some(b)) => Some(a.grow(b)),
            (a, None) => a,
            (None, b) => b,
        }
    }
}

/// Clears `at` in `out` (what the last frame drew), ready for the next.
pub fn clear(out: &mut Frame, at: Option<Bounds>) {
    let Some(at) = at else { return };
    for y in at.t..at.b.min(out.h) {
        let row = y * out.w;
        out.px[row + at.l.min(out.w)..row + at.r.min(out.w)].fill(0);
    }
}

/// `a` to `b` by `w` (0 to 256), both premultiplied.
#[inline]
fn lerp(a: u32, b: u32, w: u32) -> u32 {
    let iw = 256 - w;
    let rb = (((a & 0x00FF_00FF) * iw + (b & 0x00FF_00FF) * w) >> 8) & 0x00FF_00FF;
    let ag = (((a >> 8) & 0x00FF_00FF) * iw + ((b >> 8) & 0x00FF_00FF) * w) & 0xFF00_FF00;
    rb | ag
}

/// A line of the picture: `len` pixels from `base`, `step` apart.
#[derive(Clone, Copy)]
struct Src<'a> {
    px: &'a [u32],
    base: usize,
    step: usize,
    len: usize,
}

impl Src<'_> {
    #[inline]
    fn at(&self, i: usize) -> u32 {
        self.px[self.base + i.min(self.len - 1) * self.step]
    }

    /// What covers `s0`..`s1` of the line (in its pixels): the pixels there
    /// averaged when it's squeezed, read between the two nearest when not.
    #[inline]
    fn sample(&self, s0: f32, s1: f32) -> u32 {
        if s1 - s0 <= 1.25 {
            let c = ((s0 + s1) * 0.5 - 0.5).max(0.0);
            let i = c as usize;
            let w = ((c - i as f32) * 256.0) as u32;
            return lerp(self.at(i), self.at(i + 1), w.min(256));
        }
        let i0 = s0.max(0.0) as usize;
        let i1 = (s1.ceil() as usize).min(self.len);
        let (mut c0, mut c1, mut c2, mut c3, mut total) = (0u32, 0u32, 0u32, 0u32, 0u32);
        for i in i0..i1 {
            let cover = (s1.min((i + 1) as f32) - s0.max(i as f32)).max(0.0);
            let w = (cover * 256.0) as u32;
            let p = self.at(i);
            c0 += (p & 0xFF) * w;
            c1 += ((p >> 8) & 0xFF) * w;
            c2 += ((p >> 16) & 0xFF) * w;
            c3 += (p >> 24) * w;
            total += w;
        }
        if total == 0 {
            return 0;
        }
        (c0 / total) | ((c1 / total) << 8) | ((c2 / total) << 16) | ((c3 / total) << 24)
    }
}

/// Draws `src` stretched from `l` to `r` (in the frame's pixels across the
/// line, fractions and all) into the pixels `lo`..`hi` of that range that
/// are this band's, at `dst[base + i * step]` for pixel `i`. Its ends are
/// blended by how much of their pixel they cover, so the funnel's sides
/// are smooth. Which pixels it drew (`lo`..`hi` trimmed), if any.
#[allow(clippy::too_many_arguments)]
fn line(
    src: Src,
    l: f32,
    r: f32,
    lo: usize,
    hi: usize,
    dst: &mut [u32],
    base: usize,
    step: usize,
) -> Option<(usize, usize)> {
    if r - l < 0.01 || src.len == 0 {
        return None;
    }
    let first = (l.floor().max(0.0) as usize).max(lo);
    let last = (r.ceil().max(0.0) as usize).min(hi);
    if first >= last {
        return None;
    }
    let scale = src.len as f32 / (r - l);
    for i in first..last {
        let (a, b) = ((i as f32).max(l), ((i + 1) as f32).min(r));
        if b <= a {
            continue;
        }
        let mut p = src.sample((a - l) * scale, (b - l) * scale);
        let cover = b - a;
        if cover < 0.999 {
            p = lerp(0, p, (cover * 256.0) as u32);
        }
        dst[base + i * step] = p;
    }
    Some((first, last))
}

/// Draws `pic`, which sits at `place` on the screen (its own size), into
/// `out` as the genie `t` through its way into `button` past `edge`: `out`
/// clear where it draws. What it drew, if anything.
pub fn genie(pic: &Picture, place: Rect, button: Rect, edge: Edge, t: f32, out: &mut Frame) -> Option<Bounds> {
    if pic.w == 0 || pic.h == 0 || out.w == 0 || out.h == 0 {
        return None;
    }
    let lines = GenieLines::new(place, button, edge, t);
    let (fw, fh, fx, fy) = (out.w, out.h, out.x as f32, out.y as f32);
    // Which line of the picture is `from` of the way from its far side.
    let pick = |from: f32, len: usize| {
        let k = if edge.far_first() { from } else { 1.0 - from };
        ((k * len as f32) as usize).min(len - 1)
    };
    // Bands of the frame's rows, one per thread: each draws only its own
    // rows (whole lines for a taskbar above or below, the band's part of
    // every line for one at the side).
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(1, 4);
    let band = fh.div_ceil(threads).max(1);
    let draw = |y0: usize, rows: &mut [u32]| -> Option<Bounds> {
        let y1 = y0 + rows.len() / fw;
        let mut got: Option<Bounds> = None;
        if edge.rows() {
            for y in y0..y1 {
                let Some(ln) = lines.at(fy + y as f32 + 0.5) else { continue };
                let src = Src { px: &pic.px, base: pick(ln.from, pic.h) * pic.w, step: 1, len: pic.w };
                if let Some((a, b)) = line(src, ln.l - fx, ln.r - fx, 0, fw, rows, (y - y0) * fw, 1) {
                    got = Bounds::union(got, Some(Bounds { l: a, t: y, r: b, b: y + 1 }));
                }
            }
        } else {
            for x in 0..fw {
                let Some(ln) = lines.at(fx + x as f32 + 0.5) else { continue };
                let src = Src { px: &pic.px, base: pick(ln.from, pic.w), step: pic.w, len: pic.h };
                // This band's rows of the line: its row y0 + j is rows[x + j * fw].
                let (l, r) = (ln.l - fy - y0 as f32, ln.r - fy - y0 as f32);
                if let Some((a, b)) = line(src, l, r, 0, y1 - y0, rows, x, fw) {
                    let (a, b) = (a + y0, b + y0);
                    got = Bounds::union(got, Some(Bounds { l: x, t: a, r: x + 1, b }));
                }
            }
        }
        got
    };
    let px = &mut out.px[..fw * fh];
    if threads == 1 || fh < 64 {
        return draw(0, px);
    }
    std::thread::scope(|s| {
        let jobs: Vec<_> = px
            .chunks_mut(band * fw)
            .enumerate()
            .map(|(i, rows)| {
                let draw = &draw;
                s.spawn(move || draw(i * band, rows))
            })
            .collect();
        jobs.into_iter().fold(None, |acc, j| Bounds::union(acc, j.join().ok().flatten()))
    })
}

/// Where a window's picture really is in a screen grab of the spot it was
/// shown on (`with`) next to a grab of the same spot without it (`without`),
/// both `w` wide: inside `within` (where the picture was put), less any
/// rows and columns round its edge, up to `most` deep, that came out the
/// same in both, so see-through (a window's invisible resize borders, which
/// its picture may include). A row counts as see-through when nearly all of
/// it matches: one the window happens to share a colour with what's behind
/// it in places doesn't. If the two match nearly everywhere, the grab can't
/// be trusted, and `within` is kept as it is.
pub fn trim(with: &[u32], without: &[u32], w: usize, within: Bounds, most: usize) -> Bounds {
    let same = |x: usize, y: usize| (with[y * w + x] ^ without[y * w + x]) & 0x00FF_FFFF == 0;
    let share = |n: usize, of: usize| of > 0 && n * 10 >= of * 9;
    let row = |y: usize, l: usize, r: usize| share((l..r).filter(|&x| same(x, y)).count(), r - l);
    let col = |x: usize, t: usize, b: usize| share((t..b).filter(|&y| same(x, y)).count(), b - t);
    let Bounds { mut l, mut t, mut r, mut b } = within;
    if r <= l + 2 * most || b <= t + 2 * most {
        return within;
    }
    let total = (within.t..within.b)
        .flat_map(|y| (within.l..within.r).map(move |x| (x, y)))
        .filter(|&(x, y)| same(x, y))
        .count();
    if share(total, (within.r - within.l) * (within.b - within.t)) {
        return within;
    }
    for _ in 0..most {
        if !row(t, l, r) {
            break;
        }
        t += 1;
    }
    for _ in 0..most {
        if !row(b - 1, l, r) {
            break;
        }
        b -= 1;
    }
    for _ in 0..most {
        if !col(l, t, b) {
            break;
        }
        l += 1;
    }
    for _ in 0..most {
        if !col(r - 1, t, b) {
            break;
        }
        r -= 1;
    }
    Bounds { l, t, r, b }
}

/// The part `at` of a grab `w` wide as a picture, solid, its corners rounded
/// by `radius` (Windows 11 rounds a window's; 0 for none).
pub fn cut(grab: &[u32], w: usize, at: Bounds, radius: f32) -> Picture {
    let (pw, ph) = (at.r - at.l, at.b - at.t);
    let mut px = Vec::with_capacity(pw * ph);
    for y in at.t..at.b {
        px.extend(grab[y * w + at.l..y * w + at.r].iter().map(|p| p | 0xFF00_0000));
    }
    let mut pic = Picture { w: pw, h: ph, px };
    round(&mut pic, radius);
    pic
}

/// Rounds `pic`'s corners by `radius`, the edge of the curve blended.
fn round(pic: &mut Picture, radius: f32) {
    let r = radius.min(pic.w as f32 / 2.0).min(pic.h as f32 / 2.0);
    if r < 1.0 {
        return;
    }
    let n = r.ceil() as usize;
    for j in 0..n {
        for i in 0..n {
            // Distance of this pixel's middle from the curve's centre.
            let (dx, dy) = (r - (i as f32 + 0.5), r - (j as f32 + 0.5));
            let d = (dx * dx + dy * dy).sqrt();
            let cover = (r - d + 0.5).clamp(0.0, 1.0);
            if cover >= 1.0 {
                continue;
            }
            let k = (cover * 256.0) as u32;
            for (x, y) in [(i, j), (pic.w - 1 - i, j), (i, pic.h - 1 - j), (pic.w - 1 - i, pic.h - 1 - j)] {
                let p = &mut pic.px[y * pic.w + x];
                *p = lerp(0, *p, k);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(w: usize, h: usize) -> Picture {
        let px = (0..w * h).map(|i| 0xFF00_0000 | ((i % 251) as u32) | (((i / w) as u32 & 0xFF) << 8)).collect();
        Picture { w, h, px }
    }

    fn frame_for(px: &mut [u32], w: usize, h: usize) -> Frame<'_> {
        Frame { px, w, h, x: 100, y: 50 }
    }

    const SCREEN_W: usize = 400;
    const SCREEN_H: usize = 300;

    fn place() -> Rect {
        // 120 × 80 at (140, 70) on the screen: (40, 20) in the frame.
        Rect::new(140.0, 70.0, 260.0, 150.0)
    }

    #[test]
    fn starts_as_the_picture_itself() {
        let pic = picture(120, 80);
        let edges = [
            (Edge::Bottom, Rect::new(180.0, 320.0, 200.0, 340.0)),
            (Edge::Top, Rect::new(180.0, 50.0, 200.0, 60.0)),
            (Edge::Right, Rect::new(480.0, 100.0, 495.0, 115.0)),
            (Edge::Left, Rect::new(100.0, 100.0, 110.0, 115.0)),
        ];
        for (edge, button) in edges {
            let mut px = vec![0u32; SCREEN_W * SCREEN_H];
            let mut f = frame_for(&mut px, SCREEN_W, SCREEN_H);
            let got = genie(&pic, place(), button, edge, 0.0, &mut f).unwrap();
            assert_eq!(got, Bounds { l: 40, t: 20, r: 160, b: 100 }, "{edge:?}");
            for y in 0..80 {
                for x in 0..120 {
                    assert_eq!(px[(20 + y) * SCREEN_W + 40 + x], pic.px[y * 120 + x], "{edge:?} at {x},{y}");
                }
            }
            // Nothing outside it.
            let drawn = px.iter().filter(|&&p| p != 0).count();
            assert_eq!(drawn, 120 * 80, "{edge:?}");
        }
    }

    #[test]
    fn bends_inside_the_frame_and_vanishes_at_the_end() {
        let pic = picture(120, 80);
        let button = Rect::new(180.0, 320.0, 200.0, 340.0);
        for t in [0.2, 0.5, 0.8] {
            let mut px = vec![0u32; SCREEN_W * SCREEN_H];
            let mut f = frame_for(&mut px, SCREEN_W, SCREEN_H);
            let got = genie(&pic, place(), button, Edge::Bottom, t, &mut f).unwrap();
            // Never wider than the window, never past the button.
            assert!(got.l >= 40 && got.r <= 160, "{t}: {got:?}");
            assert!(got.b <= (340 - 50) as usize, "{t}: {got:?}");
            // Its near end narrower than its far end.
            let row_w = |y: usize| px[y * SCREEN_W..(y + 1) * SCREEN_W].iter().filter(|&&p| p != 0).count();
            assert!(row_w(got.b - 1) < row_w(got.t), "{t}");
        }
        let mut px = vec![0u32; SCREEN_W * SCREEN_H];
        let mut f = frame_for(&mut px, SCREEN_W, SCREEN_H);
        assert_eq!(genie(&pic, place(), button, Edge::Bottom, 1.0, &mut f), None);
    }

    #[test]
    fn clearing_leaves_nothing_behind() {
        let pic = picture(120, 80);
        let button = Rect::new(180.0, 320.0, 200.0, 340.0);
        let mut px = vec![0u32; SCREEN_W * SCREEN_H];
        let mut f = frame_for(&mut px, SCREEN_W, SCREEN_H);
        let a = genie(&pic, place(), button, Edge::Bottom, 0.3, &mut f);
        clear(&mut f, a);
        assert!(px.iter().all(|&p| p == 0));
    }

    #[test]
    fn squeezed_lines_average() {
        // Black and white stripes squeezed 4:1 come out grey, not one or the other.
        let src: Vec<u32> = (0..64).map(|i| if i % 2 == 0 { 0xFFFF_FFFF } else { 0xFF00_0000 }).collect();
        let s = Src { px: &src, base: 0, step: 1, len: 64 };
        let p = s.sample(8.0, 12.0);
        let g = (p >> 8) & 0xFF;
        assert!((120..=135).contains(&g), "{p:08x}");
        assert_eq!(p >> 24, 0xFF);
    }

    #[test]
    fn finds_the_window_in_a_grab() {
        // A 100 × 80 grab: the window is 80 × 72 at (10, 0), the picture
        // put at (4, 0) with see-through borders 6 wide at the sides and 8
        // at the bottom. The background is noise; the window is noise too.
        let (w, h) = (100, 80);
        let without: Vec<u32> = (0..w * h).map(|i| (i as u32).wrapping_mul(2_654_435_761) & 0xFF_FFFF).collect();
        let mut with = without.clone();
        for y in 0..72 {
            for x in 10..90 {
                with[y * w + x] = ((y * w + x) as u32).wrapping_mul(40_503) & 0xFF_FFFF;
            }
        }
        // A few of the window's pixels happen to match what's behind.
        for x in [12, 40, 70] {
            with[x] = without[x];
        }
        let within = Bounds { l: 4, t: 0, r: 96, b: 80 };
        assert_eq!(trim(&with, &without, w, within, 24), Bounds { l: 10, t: 0, r: 90, b: 72 });
        // The window never left (the two grabs match): kept as it was put.
        assert_eq!(trim(&with, &with, w, within, 24), within);
    }

    #[test]
    fn cuts_a_rounded_solid_picture() {
        let grab: Vec<u32> = vec![0x0012_3456; 50 * 40];
        let pic = cut(&grab, 50, Bounds { l: 5, t: 5, r: 45, b: 35 }, 8.0);
        assert_eq!((pic.w, pic.h), (40, 30));
        assert_eq!(pic.px[15 * 40 + 20], 0xFF12_3456);
        // The very corner is gone, the middle of each edge isn't.
        assert_eq!(pic.px[0], 0);
        assert_eq!(pic.px[39], 0);
        assert_eq!(pic.px[29 * 40], 0);
        assert_eq!(pic.px[20], 0xFF12_3456);
        assert_eq!(pic.px[15 * 40], 0xFF12_3456);
    }
}
