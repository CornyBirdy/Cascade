//! Pen smoothing for Paint: where the line goes while the pen (or the mouse)
//! moves, so a shaky hand still draws a clean line.
//!
//! Two styles, as drawing apps have them:
//! - **Smooth**: the line eases after the pen, by time rather than by how
//!   often the pen reports, so a fast tablet and a slow one feel the same. The
//!   higher the strength, the further it trails and the steadier it is. The
//!   line keeps easing in while the pen is held still (Paint ticks it).
//! - **Rope**: the line stays put until the pen is a rope's length away, then
//!   is pulled along behind it ("lazy mouse"). Wobbles shorter than the rope
//!   never reach the line, which makes slow curves and lettering clean.
//!
//! Positions are window pixels, so the feel doesn't change with the zoom.

/// How the line follows the pen.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Style {
    Smooth,
    Rope,
}

impl Style {
    pub fn parse(v: &str) -> Style {
        if v == "rope" {
            Style::Rope
        } else {
            Style::Smooth
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Style::Smooth => "smooth",
            Style::Rope => "rope",
        }
    }
}

/// How long (seconds) Smooth takes to close about two thirds of the gap, at
/// `strength` 1 to 100.
pub fn trail_secs(strength: f32) -> f32 {
    let t = (strength / 100.0).clamp(0.0, 1.0);
    0.004 + 0.2 * t.powf(1.6)
}

/// The rope's length (window pixels) at `strength` 1 to 100.
pub fn rope_px(strength: f32) -> f32 {
    let t = (strength / 100.0).clamp(0.0, 1.0);
    4.0 + 76.0 * t.powf(1.3)
}

/// One stroke's smoothing: where the pen is and where the line has got to.
#[derive(Clone, Copy, Debug)]
pub struct Stab {
    pub style: Style,
    pub strength: f32,
    /// Where the line has got to.
    pub pos: (f32, f32),
    /// Where the pen is.
    pub pen: (f32, f32),
}

impl Stab {
    /// A stroke starting at `at` (the line starts under the pen).
    pub fn new(style: Style, strength: f32, at: (f32, f32)) -> Stab {
        Stab { style, strength, pos: at, pen: at }
    }

    /// The pen moved to `to`, `dt` seconds after the line last moved: where
    /// the line is now.
    pub fn feed(&mut self, to: (f32, f32), dt: f32) -> (f32, f32) {
        self.pen = to;
        match self.style {
            Style::Smooth => self.settle(dt),
            Style::Rope => {
                let (dx, dy) = (to.0 - self.pos.0, to.1 - self.pos.1);
                let d = dx.hypot(dy);
                let r = rope_px(self.strength);
                if d > r {
                    let k = (d - r) / d;
                    self.pos = (self.pos.0 + dx * k, self.pos.1 + dy * k);
                }
                self.pos
            }
        }
    }

    /// Time passed with the pen where it was (`dt` seconds): Smooth eases the
    /// line on towards it; the rope stays where it is.
    pub fn settle(&mut self, dt: f32) -> (f32, f32) {
        if self.style == Style::Smooth {
            let k = 1.0 - (-dt.max(0.0) / trail_secs(self.strength)).exp();
            self.pos = (self.pos.0 + (self.pen.0 - self.pos.0) * k, self.pos.1 + (self.pen.1 - self.pos.1) * k);
        }
        self.pos
    }

    /// How far (window pixels) the line is behind the pen.
    pub fn lag(&self) -> f32 {
        (self.pen.0 - self.pos.0).hypot(self.pen.1 - self.pos.1)
    }

    /// Whether the line still has somewhere to go on its own (Smooth only:
    /// the rope never moves without the pen).
    pub fn moving(&self) -> bool {
        self.style == Style::Smooth && self.lag() > 0.05
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rope_holds_still_inside_its_length() {
        let mut s = Stab::new(Style::Rope, 50.0, (100.0, 100.0));
        let r = rope_px(50.0);
        // A wobble shorter than the rope leaves the line where it is.
        assert_eq!(s.feed((100.0 + r * 0.9, 100.0), 0.01), (100.0, 100.0));
        assert_eq!(s.feed((100.0, 100.0 - r * 0.5), 0.01), (100.0, 100.0));
        // Past it, the line is pulled to a rope's length behind the pen.
        let p = s.feed((100.0 + r + 30.0, 100.0), 0.01);
        assert!((p.0 - 130.0).abs() < 1e-3 && (p.1 - 100.0).abs() < 1e-3);
        assert!((s.lag() - r).abs() < 1e-3);
        assert!(!s.moving());
    }

    #[test]
    fn smooth_trails_then_catches_up() {
        let mut s = Stab::new(Style::Smooth, 60.0, (0.0, 0.0));
        let p = s.feed((100.0, 0.0), 0.008);
        assert!(p.0 > 0.0 && p.0 < 50.0, "trails the pen: {p:?}");
        assert!(s.moving());
        for _ in 0..200 {
            s.settle(1.0 / 60.0);
        }
        assert!(s.lag() < 0.05);
        assert!(!s.moving());
    }

    #[test]
    fn smooth_is_paced_by_time_not_reports() {
        // One report after 20 ms lands where four reports 5 ms apart do.
        let mut a = Stab::new(Style::Smooth, 40.0, (0.0, 0.0));
        let mut b = a;
        a.feed((50.0, 0.0), 0.02);
        for _ in 0..4 {
            b.feed((50.0, 0.0), 0.005);
        }
        assert!((a.pos.0 - b.pos.0).abs() < 1e-3);
    }

    #[test]
    fn stronger_is_steadier() {
        assert!(trail_secs(90.0) > trail_secs(20.0));
        assert!(rope_px(90.0) > rope_px(20.0));
        assert!(trail_secs(1.0) < 0.01);
        assert_eq!(Style::parse(Style::Rope.name()), Style::Rope);
        assert_eq!(Style::parse("anything"), Style::Smooth);
    }
}
