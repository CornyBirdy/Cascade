//! VR screenshots that hold both eyes' views side by side (SteamVR's do):
//! telling them from ordinary ones, and taking one eye's half.
//!
//! The two halves are the same scene from a few centimetres apart, so each
//! patch of one is found in the other a little to the side. An ordinary
//! picture's halves aren't alike like that.

use std::path::Path;


/// Which eye's view is shown (`clips_eye`). The left half is the left eye's.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Eye {
    Left,
    Right,
}

impl Eye {
    pub fn of(word: &str) -> Eye {
        if word == "left" {
            Eye::Left
        } else {
            Eye::Right
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Eye::Left => "left",
            Eye::Right => "right",
        }
    }

    pub fn other(self) -> Eye {
        match self {
            Eye::Left => Eye::Right,
            Eye::Right => Eye::Left,
        }
    }

    /// What a button says of it.
    pub fn label(self) -> &'static str {
        match self {
            Eye::Left => "Left eye",
            Eye::Right => "Right eye",
        }
    }

    /// Its half of a picture `w` wide: the pixels, and how wide it is.
    pub fn half(self, px: &[u32], w: u32) -> (Vec<u32>, u32) {
        let (w, half) = (w as usize, w as usize / 2);
        let from = if self == Eye::Left { 0 } else { w - half };
        (px.chunks_exact(w).flat_map(|row| &row[from..from + half]).copied().collect(), half as u32)
    }
}

/// Whether the picture of the screenshot at `path` holds both eyes' views,
/// given its size: as SteamVR's name for it says, or else by `look`.
pub fn both(path: &Path, (w, h): (u32, u32), look: impl FnOnce() -> bool) -> bool {
    could_be(w, h) && (crate::clips::both_eyes(path).is_some() || look())
}

/// `eye`'s half of the screenshot at `path` as a card's thumbnail
/// (`px` square), if it's one with both eyes'. Call on a thread that has
/// COM.
pub fn thumbnail(path: &Path, eye: Eye, px: u32) -> Option<Vec<u8>> {
    let (w, h) = crate::clips::picture_size(path)?;
    if !could_be(w, h) {
        return None;
    }
    // Twice the size, as half of it is kept; the picture fills its width.
    let (side, one) = (2 * px as usize, px as usize);
    let px = crate::filesio::thumbnail(&path.to_string_lossy(), side as u32)?;
    let px: Vec<u32> = px.as_chunks::<4>().0.iter().map(|p| u32::from_le_bytes(*p)).collect();
    let high = (side * h as usize / w as usize).min(side);
    if !filled(&px, side, high) || !both(path, (w, h), || stereo(&px, side, (0, (side - high) / 2, side, high))) {
        return None;
    }
    let middle = &px[(side - one) / 2 * side..][..one * side];
    Some(eye.half(middle, side as u32).0.into_iter().flat_map(u32::to_le_bytes).collect())
}

/// Whether a thumbnail (`side` square) is of a picture `high` once it fills
/// the width, with nothing over and under it. Windows gives the file type's
/// icon when it can't make one, and half of that is no eye's view.
fn filled(px: &[u32], side: usize, high: usize) -> bool {
    let there = |x: usize, y: usize| px[y * side + x] >> 24 > 0;
    let (mid, bar) = (side / 2, (side - high) / 4);
    there(1, mid) && there(side - 2, mid) && !there(mid, bar) && !there(mid, side - 1 - bar)
}

/// Whether a picture this size could hold two eyes' views: each about as
/// wide as it's high. The shapes screens come in never do, so an ordinary
/// screenshot is told by its size alone.
pub fn could_be(w: u32, h: u32) -> bool {
    if w < 640 || h < 320 {
        return false;
    }
    let shape = w as f32 / h as f32;
    let screens = [16.0 / 9.0, 16.0 / 10.0, 64.0 / 27.0, 43.0 / 18.0, 12.0 / 5.0];
    (1.5..=2.6).contains(&shape) && screens.iter().all(|s| (shape / s - 1.0).abs() > 0.006)
}

/// How finely each half is looked at.
const GRID: usize = 128;
/// A patch, and how far apart patches are.
const PATCH: usize = 24;
const STEP: usize = 8;
/// How far to the side a patch is looked for (an eighth of the half and more:
/// near things sit furthest apart).
const REACH: isize = 24;

/// Whether the picture (BGRA pixels, `stride` a row; the part at `x`, `y`,
/// `w` by `h`) holds the same scene twice, side by side.
pub fn stereo(px: &[u32], stride: usize, (x, y, w, h): (usize, usize, usize, usize)) -> bool {
    alike(px, stride, (x, y, w, h)).is_some_and(|share| share >= 0.55)
}

/// The share of the left half's patches with something in them that are
/// found in the right half (none: too plain to tell).
fn alike(px: &[u32], stride: usize, (x, y, w, h): (usize, usize, usize, usize)) -> Option<f32> {
    let half = w / 2;
    if half < GRID || h < GRID || (y + h - 1) * stride + x + w > px.len() {
        return None;
    }
    let left = grey(px, stride, (x, y, half, h));
    let right = grey(px, stride, (x + w - half, y, half, h));
    let (mut told, mut found) = (0, 0);
    for ty in (0..=GRID - PATCH).step_by(STEP) {
        for tx in (0..=GRID - PATCH).step_by(STEP) {
            let Some(a) = patch(&left, tx, ty) else { continue };
            told += 1;
            let best = (-REACH..=REACH)
                .filter_map(|s| tx.checked_add_signed(s).filter(|&at| at + PATCH <= GRID))
                .filter_map(|at| patch(&right, at, ty))
                .map(|b| a.iter().zip(&b).map(|(a, b)| a * b).sum::<f32>())
                .fold(0.0, f32::max);
            found += (best > 0.6) as usize;
        }
    }
    (told >= 24).then_some(found as f32 / told as f32)
}

/// Part of a picture as `GRID` by `GRID` shades of grey (each the average of
/// what it covers), the dark ones drawn apart: VR games are often dim.
fn grey(px: &[u32], stride: usize, (x, y, w, h): (usize, usize, usize, usize)) -> Vec<f32> {
    let mut out = Vec::with_capacity(GRID * GRID);
    for gy in 0..GRID {
        let (y0, y1) = (y + gy * h / GRID, y + (gy + 1) * h / GRID);
        for gx in 0..GRID {
            let (x0, x1) = (x + gx * w / GRID, x + (gx + 1) * w / GRID);
            let mut sum = 0u64;
            for row in y0..y1 {
                for p in &px[row * stride + x0..row * stride + x1] {
                    sum += ((p & 255) + 2 * (p >> 8 & 255) + (p >> 16 & 255)) as u64;
                }
            }
            let mean = sum as f32 / ((y1 - y0) * (x1 - x0)) as f32 / 4.0;
            out.push(mean.sqrt());
        }
    }
    out
}

/// A patch of `g`, each row's own brightness taken out (sky over ground is
/// in both halves of any landscape) and scaled to length 1. None if there's
/// next to nothing in it.
fn patch(g: &[f32], x: usize, y: usize) -> Option<[f32; PATCH * PATCH]> {
    let mut out = [0.0; PATCH * PATCH];
    for (row, line) in out.as_chunks_mut::<PATCH>().0.iter_mut().enumerate() {
        let from = &g[(y + row) * GRID + x..][..PATCH];
        let mean = from.iter().sum::<f32>() / PATCH as f32;
        for (o, v) in line.iter_mut().zip(from) {
            *o = v - mean;
        }
    }
    let size = out.iter().map(|v| v * v).sum::<f32>().sqrt();
    if size < 0.15 * PATCH as f32 {
        return None;
    }
    out.iter_mut().for_each(|v| *v /= size);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up room: blocks of different sizes and shades, each nearer or
    /// further. `eye` is how far to the side it's seen from.
    fn room(w: usize, h: usize, eye: f32, seed: u32) -> Vec<u32> {
        let mut px = vec![0xFF30_3030u32; w * h];
        let mut n = seed;
        let mut next = |most: usize| {
            n = n.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (n >> 8) as usize % most
        };
        for k in 0..240 {
            let (x, y, bw, bh, grey) = (next(w), next(h), 12 + next(w / 8), 12 + next(h / 8), 20 + next(200) as u32);
            // Later ones are nearer, so they move more between the eyes.
            let x = x as f32 + eye * w as f32 * (0.01 + 0.08 * k as f32 / 240.0);
            for row in y..(y + bh).min(h) {
                for col in (x.max(0.0) as usize)..((x + bw as f32).max(0.0) as usize).min(w) {
                    px[row * w + col] = 0xFF00_0000 | grey * 0x01_0101;
                }
            }
        }
        px
    }

    fn beside(a: &[u32], b: &[u32], w: usize) -> Vec<u32> {
        a.chunks(w).zip(b.chunks(w)).flat_map(|(a, b)| a.iter().chain(b)).copied().collect()
    }

    #[test]
    fn tells_a_vr_screenshot_from_an_ordinary_one() {
        let (w, h) = (600, 600);
        let (left, right) = (room(w, h, 0.5, 7), room(w, h, -0.5, 7));
        let whole = (0, 0, 2 * w, h);
        assert!(stereo(&beside(&left, &right, w), 2 * w, whole));
        // Two different places, the same one mirrored, and one wide one.
        assert!(!stereo(&beside(&left, &room(w, h, 0.0, 99), w), 2 * w, whole));
        let mirrored: Vec<u32> = left.chunks(w).flat_map(|r| r.iter().rev()).copied().collect();
        assert!(!stereo(&beside(&left, &mirrored, w), 2 * w, whole));
        assert!(!stereo(&room(2 * w, h, 0.0, 7), 2 * w, whole));
        // Nothing in it to go by: a black screen, or bands of sky and ground.
        assert!(!stereo(&vec![0xFF00_0000; 2 * w * h], 2 * w, whole));
        let bands: Vec<u32> = (0..2 * w * h).map(|i| 0xFF00_0000 | (i / (2 * w) / 4) as u32).collect();
        assert!(!stereo(&bands, 2 * w, whole));
    }

    #[test]
    fn an_icon_is_no_eyes_view() {
        let of = |w: usize, h: usize| -> Vec<u32> {
            let inside = |at: usize, size: usize| at.abs_diff(64) <= size / 2;
            (0..128 * 128).map(|i| if inside(i % 128, w) && inside(i / 128, h) { 0xFF12_3456 } else { 0 }).collect()
        };
        assert!(filled(&of(128, 64), 128, 64) && filled(&of(128, 84), 128, 84));
        assert!(!filled(&of(90, 120), 128, 64) && !filled(&of(128, 128), 128, 64));
    }

    #[test]
    fn screens_shapes_are_never_taken_for_vr() {
        for (w, h) in [(1920, 1080), (2560, 1440), (3840, 2160), (1366, 768), (1920, 1200), (2560, 1080), (3440, 1440), (5120, 1440)] {
            assert!(!could_be(w, h), "{w}x{h}");
        }
        // SteamVR's, from a few headsets.
        for (w, h) in [(4677, 2338), (4032, 2240), (3664, 1920), (4128, 2208), (4320, 2160)] {
            assert!(could_be(w, h), "{w}x{h}");
        }
    }

    #[test]
    fn each_eye_gets_its_own_half() {
        let px = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
        assert_eq!(Eye::Left.half(&px, 5), (vec![1, 2, 6, 7], 2));
        assert_eq!(Eye::Right.half(&px, 5), (vec![4, 5, 9, 10], 2));
        for eye in [Eye::Left, Eye::Right] {
            let mut s = crate::capture::settings::Settings::default();
            s.set("clips_eye", eye.word());
            assert_eq!(Eye::of(&s.eye), eye);
        }
        assert_eq!(Eye::of(&crate::capture::settings::Settings::default().eye), Eye::Right);
    }
}
