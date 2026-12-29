//! The timing and shapes of the sign-in animation and Cascade's lock (see
//! `intro`): plain arithmetic, so it can be tested, and so the Motion
//! page's pictures play exactly what the screen does.
//!
//! Everything is a function of the time since the animation started: no
//! state, so nothing can be left part way (a part past its end is simply
//! at rest).

/// How Cascade comes in after you sign in (`login_style`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Style {
    /// The taskbar rises out of its edge, its apps pop in one after another,
    /// the notch drops in and the desktop's icons fade up column by column.
    Rise,
    /// As Rise, over the wallpaper coming into focus from a soft blur.
    Focus,
    /// As Rise, under a cover (the blurred wallpaper with the clock, like a
    /// lock screen) that lifts away.
    Lift,
    /// Everything fades up from black, without moving.
    Fade,
}

impl Style {
    pub const ALL: [Style; 4] = [Style::Rise, Style::Focus, Style::Lift, Style::Fade];

    pub fn parse(s: &str) -> Style {
        match s.trim() {
            "focus" => Style::Focus,
            "lift" => Style::Lift,
            "fade" => Style::Fade,
            _ => Style::Rise,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Style::Rise => "rise",
            Style::Focus => "focus",
            Style::Lift => "lift",
            Style::Fade => "fade",
        }
    }

    pub fn code(self) -> u8 {
        self as u8
    }

    pub fn from_code(c: u8) -> Style {
        Style::ALL.get(c as usize).copied().unwrap_or(Style::Rise)
    }

    /// Whether a cover goes over the desktop first (see `cover`).
    pub fn covered(self) -> bool {
        self != Style::Rise
    }

    /// Whether the parts move in (Fade only fades them).
    pub fn moves(self) -> bool {
        self != Style::Fade
    }
}

/// The clock on Cascade's lock cover (`lock_clock`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Clock {
    /// Large, in the middle, the date under it (as Windows 11 has it).
    Centre,
    /// Very large and bold, hours over minutes, at the left.
    Stacked,
    /// The time and date in the bottom left corner (as Windows 10 had it).
    Corner,
    /// No clock: just the picture.
    Off,
}

impl Clock {
    pub const ALL: [Clock; 4] = [Clock::Centre, Clock::Stacked, Clock::Corner, Clock::Off];

    pub fn parse(s: &str) -> Clock {
        match s.trim() {
            "stacked" => Clock::Stacked,
            "corner" => Clock::Corner,
            "off" => Clock::Off,
            _ => Clock::Centre,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Clock::Centre => "centre",
            Clock::Stacked => "stacked",
            Clock::Corner => "corner",
            Clock::Off => "off",
        }
    }

    pub fn code(self) -> u8 {
        self as u8
    }

    pub fn from_code(c: u8) -> Clock {
        Clock::ALL.get(c as usize).copied().unwrap_or(Clock::Centre)
    }
}

/// Where a part is: `lift` how far out of its place towards the edge it
/// comes from (0 in place, 1 its whole depth out), `alpha` how opaque,
/// `scale` how big (1 its own size).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Pose {
    pub lift: f32,
    pub alpha: f32,
    pub scale: f32,
}

impl Pose {
    pub const REST: Pose = Pose { lift: 0.0, alpha: 1.0, scale: 1.0 };
    /// Not there yet (waiting for the cover, or for the session to unlock).
    pub const HIDDEN: Pose = Pose { lift: 1.0, alpha: 0.0, scale: 0.3 };
}

/// The parts that come in.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Part {
    /// The taskbar (each screen's).
    Taskbar,
    /// App `i` of `n` on the taskbar.
    Icon(usize, usize),
    Notch,
    /// The desktop icons in column `c` (from the left).
    DeskIcons(usize),
}

/// How long the cover takes to go (seconds).
pub const COVER: f32 = 0.6;
/// How long Cascade's lock takes to come up (its picture fading in and its
/// clock rising into place).
pub const LOCK_IN: f32 = 0.55;
/// How long it then stays, so it's seen, before Windows locks.
pub const LOCK_HOLD: f32 = 0.45;
/// When every part is at rest, whatever the style.
pub const TOTAL: f32 = 1.2;

/// When `part` starts moving and how long it takes (seconds).
fn timing(part: Part) -> (f32, f32) {
    match part {
        Part::Taskbar => (0.12, 0.5),
        Part::Icon(i, n) => {
            // One after another, but all of them within a third of a second.
            let step = (0.32 / n.max(1) as f32).min(0.04);
            (0.24 + step * i.min(n) as f32, 0.42)
        }
        Part::Notch => (0.2, 0.5),
        Part::DeskIcons(c) => (0.18 + 0.06 * c.min(8) as f32, 0.45),
    }
}

pub fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// Overshoots a little past 1 and settles back (a pop).
pub fn ease_out_back(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let c1 = 1.4;
    let c3 = c1 + 1.0;
    1.0 + c3 * (t - 1.0).powi(3) + c1 * (t - 1.0).powi(2)
}

pub fn smooth(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Where `part` is `t` seconds into the animation in `style`.
pub fn pose(style: Style, part: Part, t: f32) -> Pose {
    let (delay, length) = timing(part);
    let p = ((t - delay) / length).clamp(0.0, 1.0);
    if p >= 1.0 {
        return Pose::REST;
    }
    if !style.moves() {
        return Pose { lift: 0.0, alpha: smooth(p / 0.8), scale: 1.0 };
    }
    match part {
        Part::Taskbar | Part::Notch => Pose { lift: 1.0 - ease_out_cubic(p), alpha: smooth(p / 0.45), scale: 1.0 },
        Part::Icon(..) => {
            Pose { lift: 1.0 - ease_out_cubic(p), alpha: smooth(p / 0.35), scale: 0.3 + 0.7 * ease_out_back(p) }
        }
        Part::DeskIcons(_) => Pose { lift: 1.0 - ease_out_cubic(p), alpha: smooth(p / 0.6), scale: 1.0 },
    }
}

/// The cover over the desktop, `t` seconds in: how opaque it is and how far
/// it has lifted (a share of the screen's height).
pub fn cover(style: Style, t: f32) -> (f32, f32) {
    let p = (t / COVER).clamp(0.0, 1.0);
    match style {
        Style::Rise => (0.0, 0.0),
        Style::Focus => (1.0 - smooth(p), 0.0),
        Style::Fade => (1.0 - smooth(p / 0.85), 0.0),
        Style::Lift => {
            let up = smooth(p);
            (1.0 - smooth((p - 0.15) / 0.85), up * 0.35)
        }
    }
}

/// Cascade's lock coming up, `t` seconds after Lock: how opaque it is.
pub fn lock_in(t: f32) -> f32 {
    ease_out_cubic(t / (LOCK_IN * 0.6))
}

/// Cascade's lock's clock coming up, `t` seconds after Lock: how opaque it
/// is and how far below its place it still is (a share of the screen's
/// height). It follows the picture in and settles as the lock finishes.
pub fn lock_clock_in(t: f32) -> (f32, f32) {
    let p = ((t - LOCK_IN * 0.15) / (LOCK_IN * 0.85)).clamp(0.0, 1.0);
    (smooth(p / 0.7), 0.04 * (1.0 - ease_out_cubic(p)))
}

/// Blurs premultiplied BGRA pixels in place: a box `r` pixels each side,
/// across then down (three of these look like a Gaussian blur).
pub fn blur(px: &mut [u8], w: usize, h: usize, r: usize) {
    if w == 0 || h == 0 || r == 0 || px.len() < w * h * 4 {
        return;
    }
    let mut line = vec![0u32; w.max(h) * 4];
    // `get(i)` / `set(i)` reach pixel i of the run being blurred.
    let mut pass = |n: usize, at: &dyn Fn(usize) -> usize, px: &mut [u8]| {
        for i in 0..n {
            for c in 0..4 {
                line[i * 4 + c] = px[at(i) + c] as u32;
            }
        }
        let width = (2 * r + 1) as u32;
        let mut sum = [0u32; 4];
        let clamp = |i: isize| i.clamp(0, n as isize - 1) as usize;
        for k in -(r as isize)..=(r as isize) {
            let j = clamp(k);
            for c in 0..4 {
                sum[c] += line[j * 4 + c];
            }
        }
        for i in 0..n {
            for c in 0..4 {
                px[at(i) + c] = (sum[c] / width) as u8;
            }
            let out = clamp(i as isize - r as isize);
            let inn = clamp(i as isize + r as isize + 1);
            for c in 0..4 {
                sum[c] = sum[c] + line[inn * 4 + c] - line[out * 4 + c];
            }
        }
    };
    for y in 0..h {
        pass(w, &|x| (y * w + x) * 4, px);
    }
    for x in 0..w {
        pass(h, &|y| (y * w + x) * 4, px);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip() {
        for s in Style::ALL {
            assert_eq!(Style::parse(s.name()), s);
            assert_eq!(Style::from_code(s.code()), s);
        }
        for c in Clock::ALL {
            assert_eq!(Clock::parse(c.name()), c);
            assert_eq!(Clock::from_code(c.code()), c);
        }
        assert_eq!(Style::parse("nonsense"), Style::Rise);
        assert_eq!(Clock::parse(""), Clock::Centre);
    }

    #[test]
    fn everything_ends_at_rest() {
        let parts = [Part::Taskbar, Part::Notch, Part::Icon(0, 1), Part::Icon(39, 40), Part::DeskIcons(20)];
        for s in Style::ALL {
            for p in parts {
                assert_eq!(pose(s, p, TOTAL), Pose::REST, "{s:?} {p:?} isn't at rest by the end");
                assert_eq!(pose(s, p, 100.0), Pose::REST);
            }
            assert_eq!(cover(s, COVER).0, 0.0, "{s:?}'s cover is gone by its end");
        }
    }

    #[test]
    fn parts_start_unseen() {
        for s in Style::ALL {
            for p in [Part::Taskbar, Part::Notch, Part::Icon(3, 8), Part::DeskIcons(0)] {
                assert_eq!(pose(s, p, 0.0).alpha, 0.0, "{s:?} {p:?} shows at the start");
            }
        }
        assert_eq!(cover(Style::Focus, 0.0).0, 1.0);
        assert_eq!(cover(Style::Lift, 0.0), (1.0, 0.0));
    }

    #[test]
    fn fade_never_moves() {
        for k in 0..30 {
            let t = k as f32 * 0.05;
            for p in [Part::Taskbar, Part::Notch, Part::Icon(2, 5), Part::DeskIcons(1)] {
                let q = pose(Style::Fade, p, t);
                assert_eq!((q.lift, q.scale), (0.0, 1.0));
            }
        }
    }

    #[test]
    fn icons_come_one_after_another() {
        let t = 0.35;
        let a = pose(Style::Rise, Part::Icon(0, 6), t).alpha;
        let b = pose(Style::Rise, Part::Icon(5, 6), t).alpha;
        assert!(a > b);
        // Lots of apps still all start within a third of a second.
        assert!(timing(Part::Icon(199, 200)).0 <= 0.24 + 0.32 + 1e-4);
    }

    #[test]
    fn lift_stays_on_its_side() {
        for k in 0..=40 {
            let t = k as f32 * 0.03;
            for p in [Part::Taskbar, Part::Notch, Part::Icon(1, 4)] {
                let q = pose(Style::Rise, p, t);
                assert!((0.0..=1.0).contains(&q.lift), "{p:?} at {t} lifts {}", q.lift);
                assert!((0.0..=1.0).contains(&q.alpha));
            }
        }
        assert_eq!(lock_in(0.0), 0.0);
        assert_eq!(lock_in(LOCK_IN), 1.0);
        assert_eq!(lock_clock_in(0.0).0, 0.0);
        assert_eq!(lock_clock_in(LOCK_IN), (1.0, 0.0), "the clock is in place by the end");
    }

    #[test]
    fn blur_keeps_a_flat_picture_and_spreads_a_dot() {
        let (w, h) = (9, 7);
        let mut flat = vec![200u8; w * h * 4];
        blur(&mut flat, w, h, 2);
        assert!(flat.iter().all(|&v| v == 200));
        let mut dot = vec![0u8; w * h * 4];
        let mid = (3 * w + 4) * 4;
        dot[mid..mid + 4].copy_from_slice(&[250, 250, 250, 250]);
        blur(&mut dot, w, h, 1);
        assert!(dot[mid] > 0 && dot[mid] < 250);
        assert!(dot[mid + 4] > 0, "spreads to the next pixel");
        assert_eq!(dot[0], 0, "but not to the corner");
    }
}
