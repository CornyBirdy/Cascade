//! The sums behind Photos' 360° view (see `pano`): which pictures are
//! spheres laid out flat (equirectangular), how much of the sphere they
//! cover, what a point of the window looks at, and how the view moves.

use std::f32::consts::{FRAC_PI_2, PI, TAU};

/// The part of the whole sphere a picture covers, as fractions of a full
/// 360° x 180° picture (most cover all of it).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Cover {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

impl Cover {
    pub const ALL: Cover = Cover { left: 0.0, top: 0.0, width: 1.0, height: 1.0 };
}

/// What `GPano` tags (Google's, which 360 cameras and stitchers write) say.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Tags {
    pub projection: String,
    /// The whole sphere's size, then the picture's own size and place in it.
    pub full: Option<(f32, f32)>,
    pub size: Option<(f32, f32)>,
    pub at: Option<(f32, f32)>,
}

/// The value of XMP property `name`, written as an attribute
/// (`GPano:X="1"`) or an element (`<GPano:X>1</GPano:X>`).
fn tag<'a>(xmp: &'a str, name: &str) -> Option<&'a str> {
    let key = format!("GPano:{name}");
    let after = xmp.match_indices(&key).map(|(i, _)| &xmp[i + key.len()..]).find_map(|r| {
        let r = r.trim_start();
        if let Some(v) = r.strip_prefix('>') {
            return v.split('<').next();
        }
        let v = r.strip_prefix('=')?.trim_start();
        let quote = v.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        v[1..].split(quote).next()
    })?;
    Some(after.trim())
}

/// Reads the `GPano` tags out of the start of a picture file, if it has any.
pub fn tags(head: &[u8]) -> Option<Tags> {
    let at = head.windows(6).position(|w| w == b"GPano:")?;
    // The rest of the XMP is close by; what isn't text there does no harm.
    let end = head.len().min(at + 16 * 1024);
    let text = String::from_utf8_lossy(&head[at..end]);
    let num = |n: &str| tag(&text, n)?.parse::<f32>().ok().filter(|v| v.is_finite());
    let pair = |a: &str, b: &str| Some((num(a)?, num(b)?));
    Some(Tags {
        projection: tag(&text, "ProjectionType").unwrap_or_default().to_ascii_lowercase(),
        full: pair("FullPanoWidthPixels", "FullPanoHeightPixels"),
        size: pair("CroppedAreaImageWidthPixels", "CroppedAreaImageHeightPixels"),
        at: pair("CroppedAreaLeftPixels", "CroppedAreaTopPixels"),
    })
}

/// How much of a sphere a `w` x `h` picture covers, or None if it isn't one.
/// Without tags, a picture twice as wide as it's high is taken for a sphere.
pub fn cover(w: u32, h: u32, tags: Option<&Tags>) -> Option<Cover> {
    if w == 0 || h == 0 {
        return None;
    }
    let shape = w as f32 / h as f32;
    let whole = (shape - 2.0).abs() < 0.02;
    let Some(t) = tags.filter(|t| !t.projection.is_empty()) else {
        return (whole && w >= 1024).then_some(Cover::ALL);
    };
    if t.projection != "equirectangular" {
        return None;
    }
    if let (Some((fw, fh)), Some((cw, ch)), Some((x, y))) = (t.full, t.size, t.at) {
        // Only if they still fit the picture: an editor may have cropped it
        // and left the tags as they were.
        let fits = fw > 0.0 && fh > 0.0 && cw > 0.0 && ch > 0.0 && ((cw / ch) / shape - 1.0).abs() < 0.02;
        let c = Cover { left: x / fw, top: y / fh, width: cw / fw, height: ch / fh };
        let inside = c.left >= -0.001 && c.top >= -0.001 && c.left + c.width <= 1.001 && c.top + c.height <= 1.001;
        if fits && inside {
            return Some(c);
        }
    }
    if whole {
        return Some(Cover::ALL);
    }
    // All the way round but not all the way up and down, or the other way.
    Some(if shape > 2.0 {
        let height = 2.0 / shape;
        Cover { left: 0.0, top: (1.0 - height) / 2.0, width: 1.0, height }
    } else {
        let width = shape / 2.0;
        Cover { left: (1.0 - width) / 2.0, top: 0.0, width, height: 1.0 }
    })
}

/// Whether the left and right ends of a picture (BGRA, `w` x `h`) meet, as a
/// whole sphere's do. Two eyes' views side by side (VR screenshots) and
/// ordinary pictures can be twice as wide as they're high too, but theirs don't.
pub fn ends_meet(px: &[u8], w: usize, h: usize) -> bool {
    /// How many pieces each end is compared in, from top to bottom.
    const PIECES: usize = 64;
    if w < 4 || h < PIECES || px.len() < w * h * 4 {
        return false;
    }
    let mean = |x: usize, piece: usize, c: usize| {
        let (from, to) = (piece * h / PIECES, (piece + 1) * h / PIECES);
        let sum: u32 = (from..to).map(|y| px[(y * w + x) * 4 + c] as u32 + px[(y * w + x + 1) * 4 + c] as u32).sum();
        sum as f32 / (2 * (to - from)) as f32
    };
    // Next to each other on a sphere, so all but the odd piece is the same
    // (a sixteenth of them may differ: a rough stitch, or something thin).
    let differs = |p: usize| {
        (0..3).any(|c| {
            let (a, b) = (mean(0, p, c), mean(w - 2, p, c));
            (a - b).abs() > 3.0 + 0.1 * a.max(b)
        })
    };
    (0..PIECES).filter(|&p| differs(p)).count() <= PIECES / 16
}

/// Where the view looks: turned right and up (radians), and how many
/// radians the window's shorter side takes in.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct View {
    pub yaw: f32,
    pub pitch: f32,
    pub fov: f32,
}

pub const FOV: f32 = 75.0 / 180.0 * PI;
const FOV_MIN: f32 = 12.0 / 180.0 * PI;
const FOV_MAX: f32 = 250.0 / 180.0 * PI;

impl View {
    pub const START: View = View { yaw: 0.0, pitch: 0.0, fov: FOV };

    /// How far behind the sphere's middle the eye is. 0 (in the middle)
    /// keeps straight lines straight, as a camera does, but can't see far
    /// round; 1 (on the sphere) can see nearly all of it, bent into a ball.
    /// Zooming out slides from one to the other.
    pub fn back(&self) -> f32 {
        let t = ((self.fov.to_degrees() - 80.0) / 90.0).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }

    /// How far from the middle of the picture plane the window's shorter
    /// side ends, in units where a small angle is its own size.
    pub fn reach(&self) -> f32 {
        let (d, half) = (self.back(), self.fov / 2.0);
        (1.0 + d) * half.sin() / (d + half.cos())
    }

    /// The direction seen at (x, y) from the window's middle (right and up,
    /// 1 being half its shorter side), as a place in a full flat picture
    /// (0 to 1 across and down). The shader does the same sums.
    #[cfg(test)]
    pub fn look(&self, x: f32, y: f32) -> (f32, f32) {
        let (d, k) = (self.back(), self.reach());
        let (px, py) = (x * k, y * k);
        let r = px.hypot(py);
        let phi = (r / (1.0 + d)).atan();
        let angle = phi + (d * phi.sin()).asin();
        let m = if r > 1e-5 { angle.sin() / r } else { 1.0 };
        let (cx, cy, cz) = (px * m, py * m, angle.cos());
        let (sp, cp) = self.pitch.sin_cos();
        let (sy, cyaw) = self.yaw.sin_cos();
        let (vy, vz) = (cy * cp + cz * sp, cz * cp - cy * sp);
        let (vx, vz) = (cx * cyaw + vz * sy, vz * cyaw - cx * sy);
        (0.5 + vx.atan2(vz) / TAU, 0.5 - vy.atan2(vx.hypot(vz)) / PI)
    }
}

/// How quickly the view settles after a key, the wheel, or a flick (seconds).
const SETTLE: f32 = 0.07;
const GLIDE: f32 = 0.28;

/// The view as it moves: where it is, and where it's going.
pub struct Look {
    pub now: View,
    aim: View,
    tau: f32,
}

impl Look {
    /// Starts zoomed out a little and settles in.
    pub fn new(moves: bool) -> Look {
        let now = if moves { View { fov: 2.0 * FOV, ..View::START } } else { View::START };
        Look { now, aim: View::START, tau: 0.16 }
    }

    /// Radians a pixel in the middle covers, `short` being the window's shorter side in pixels.
    fn per_px(&self, short: f32) -> f32 {
        self.now.reach() / (short.max(1.0) / 2.0)
    }

    /// Turns by (dx, dy) pixels: the picture follows the pointer, up to
    /// straight up and straight down.
    fn turned(&self, dx: f32, dy: f32, short: f32) -> (f32, f32) {
        let k = self.per_px(short);
        // Looking up or down, a turn moves the middle less: made up for, to a point.
        let yaw = self.now.yaw - dx * k / self.now.pitch.cos().max(0.5);
        (yaw, (self.now.pitch + dy * k).clamp(-FRAC_PI_2, FRAC_PI_2))
    }

    /// Dragged by (dx, dy) pixels.
    pub fn drag(&mut self, dx: f32, dy: f32, short: f32) {
        (self.now.yaw, self.now.pitch) = self.turned(dx, dy, short);
        (self.aim.yaw, self.aim.pitch) = (self.now.yaw, self.now.pitch);
    }

    /// Let go while moving at (vx, vy) pixels a second: it glides on.
    pub fn fling(&mut self, vx: f32, vy: f32, short: f32) {
        (self.aim.yaw, self.aim.pitch) = self.turned(vx * GLIDE, vy * GLIDE, short);
        self.tau = GLIDE;
    }

    /// Turns by a share of what's in view (the arrow keys).
    pub fn nudge(&mut self, right: f32, up: f32) {
        let step = self.aim.fov.min(PI / 2.0);
        self.aim.yaw += right * step;
        self.aim.pitch = (self.aim.pitch + up * step).clamp(-FRAC_PI_2, FRAC_PI_2);
        self.tau = SETTLE;
    }

    /// Zooms in by `factor` (out, below 1).
    pub fn zoom(&mut self, factor: f32) {
        self.aim.fov = (self.aim.fov / factor).clamp(FOV_MIN, FOV_MAX);
        self.tau = SETTLE;
    }

    /// Back to how it started, the short way round.
    pub fn reset(&mut self) {
        self.now.yaw = (self.now.yaw + PI).rem_euclid(TAU) - PI;
        self.aim = View::START;
        self.tau = 0.12;
    }

    /// Moves on by `dt` seconds; false once it's where it was going.
    pub fn step(&mut self, dt: f32) -> bool {
        let k = 1.0 - (-dt / self.tau).exp();
        let mut left = 0.0f32;
        for (v, to) in [
            (&mut self.now.yaw, self.aim.yaw),
            (&mut self.now.pitch, self.aim.pitch),
            (&mut self.now.fov, self.aim.fov),
        ] {
            *v += (to - *v) * k;
            left = left.max((to - *v).abs());
        }
        // Under a tenth of a pixel or so.
        if left < self.now.fov * 1e-4 {
            self.now = self.aim;
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: (f32, f32), b: (f32, f32)) {
        assert!((a.0 - b.0).abs() < 1e-3 && (a.1 - b.1).abs() < 1e-3, "{a:?} isn't {b:?}");
    }

    #[test]
    fn which_pictures_are_spheres() {
        assert_eq!(cover(7680, 3840, None), Some(Cover::ALL));
        assert_eq!(cover(15520, 7760, None), Some(Cover::ALL));
        // Shrunk to an odd size.
        assert_eq!(cover(1025, 512, None), Some(Cover::ALL));
        assert_eq!(cover(4000, 3000, None), None);
        assert_eq!(cover(1920, 1080, None), None);
        // Icons and strips the same shape.
        assert_eq!(cover(200, 100, None), None);
        assert_eq!(cover(0, 0, None), None);
    }

    #[test]
    fn a_spheres_ends_meet() {
        let (w, h) = (512usize, 256usize);
        let make = |f: &dyn Fn(f32, f32) -> f32| -> Vec<u8> {
            (0..w * h)
                .flat_map(|i| {
                    let v = f((i % w) as f32 / w as f32, (i / w) as f32 / h as f32).clamp(0.0, 255.0) as u8;
                    [v, v, v, 255]
                })
                .collect()
        };
        // Hills all the way round, under a sky.
        let hills = |u: f32, v: f32| if v > 0.5 + 0.1 * (u * TAU * 3.0 + 1.0).sin() { 60.0 + 80.0 * v } else { 210.0 };
        assert!(ends_meet(&make(&hills), w, h));
        // The same hills, not all the way round; and dimly lit.
        let some = |u: f32, v: f32| hills(u * 0.55, v);
        assert!(!ends_meet(&make(&some), w, h));
        assert!(!ends_meet(&make(&|u, v| some(u, v) * 0.15), w, h));
        assert!(!ends_meet(&[0; 16], w, h));
    }

    #[test]
    fn reads_tags() {
        let attrs = br#"\xFF\xE1junk<rdf:Description xmlns:GPano="http://ns.google.com/photos/1.0/panorama/"
            GPano:ProjectionType="equirectangular" GPano:FullPanoWidthPixels="8000" GPano:FullPanoHeightPixels="4000"
            GPano:CroppedAreaImageWidthPixels="4000" GPano:CroppedAreaImageHeightPixels="1000"
            GPano:CroppedAreaLeftPixels="2000" GPano:CroppedAreaTopPixels="1500"/>"#;
        let t = tags(attrs).unwrap();
        assert_eq!(t.projection, "equirectangular");
        let part = Cover { left: 0.25, top: 0.375, width: 0.5, height: 0.25 };
        assert_eq!(cover(4000, 1000, Some(&t)), Some(part));
        // Cropped since: the tags' place no longer fits.
        let c = cover(4000, 1500, Some(&t)).unwrap();
        assert_eq!((c.left, c.width), (0.0, 1.0));
        let elements = b"<GPano:ProjectionType>equirectangular</GPano:ProjectionType>";
        let t = tags(elements).unwrap();
        assert_eq!(cover(6000, 3000, Some(&t)), Some(Cover::ALL));
        let t = tags(b"GPano:ProjectionType='cylindrical'").unwrap();
        assert_eq!(cover(6000, 3000, Some(&t)), None);
        assert_eq!(tags(b"nothing here"), None);
    }

    #[test]
    fn the_middle_is_where_it_looks() {
        near(View::START.look(0.0, 0.0), (0.5, 0.5));
        near(View { yaw: FRAC_PI_2, ..View::START }.look(0.0, 0.0), (0.75, 0.5));
        near(View { pitch: PI / 4.0, ..View::START }.look(0.0, 0.0), (0.5, 0.25));
        // Right of the middle is further right, above it further up.
        let v = View::START;
        assert!(v.look(0.5, 0.0).0 > 0.5 && v.look(0.0, 0.5).1 < 0.5);
    }

    #[test]
    fn the_short_side_takes_in_the_field_of_view() {
        for deg in [12.0f32, 60.0, 75.0, 110.0, 150.0, 179.0] {
            let v = View { fov: deg.to_radians(), ..View::START };
            let (top, bottom) = (v.look(0.0, 1.0).1, v.look(0.0, -1.0).1);
            assert!(((bottom - top) * 180.0 - deg).abs() < 0.1, "{deg}: {top} {bottom}");
        }
        // All of it stays in front of the eye, wide windows' corners too.
        let mut fov = FOV_MIN;
        while fov <= FOV_MAX {
            let v = View { fov, ..View::START };
            let (u, w) = v.look(4.0, 1.0);
            assert!(v.reach() > 0.0 && u.is_finite() && w.is_finite(), "{fov}");
            fov += 0.01;
        }
    }

    #[test]
    fn drags_glides_and_settles() {
        let mut l = Look::new(false);
        assert!(!l.step(0.016));
        // The point in the middle follows the pointer.
        let k = l.now.reach() / 500.0;
        l.drag(100.0, 0.0, 1000.0);
        assert!((l.now.yaw + 100.0 * k).abs() < 1e-5);
        assert!(!l.step(0.016), "a drag alone doesn't move on");
        // Never past straight up.
        l.drag(0.0, 1e6, 1000.0);
        assert_eq!(l.now.pitch, FRAC_PI_2);
        l.reset();
        l.fling(-500.0, 0.0, 1000.0);
        let from = l.now.yaw;
        let frames = (0..600).take_while(|_| l.step(1.0 / 60.0)).count();
        assert!(l.now.yaw > from && (10..599).contains(&frames), "{frames}");
        for _ in 0..100 {
            l.zoom(1.5);
        }
        assert!((0..1000).any(|_| !l.step(0.1)));
        assert_eq!(l.now.fov, FOV_MIN);
    }

    #[test]
    fn resets_the_short_way_round() {
        let mut l = Look::new(false);
        l.drag(-1e5, 0.0, 1000.0);
        assert!(l.now.yaw > TAU);
        l.reset();
        assert!(l.now.yaw.abs() <= PI);
    }
}
