//! Going from one picture to the next (Clips' screenshots, Photos): the one
//! shown slides off one side as the next comes in from the other, joined
//! edge to edge. The next has to be read first, so it waits (the old one
//! staying put) until `start`. Turning round half way goes on from where
//! the pictures are.

use crate::spring::Spring;

/// The spring's whole way: its tolerance is a tenth of a unit, so on any
/// screen it comes to rest within half a pixel or so.
const WAY: f32 = 2000.0;

pub struct Slide {
    way: Spring,
    /// The side the next one comes from: 1 the right, -1 the left.
    side: f32,
    /// Where the old one set off from (0 the middle, in stage widths).
    from: f32,
}

impl Default for Slide {
    fn default() -> Self {
        let mut way = Spring::new(WAY, 420.0, 41.0).pixels();
        way.snap(WAY);
        Slide { way, side: 1.0, from: 0.0 }
    }
}

impl Slide {
    /// Where the old picture and the new one are, in stage widths from the middle.
    pub fn places(&self) -> (f32, f32) {
        let t = self.way.value / WAY;
        let old = self.from + (-self.side - self.from) * t;
        (old, old + self.side)
    }

    /// On to another, from the right (`forward`) or the left. `shown`: the
    /// new one of the last time was there already, so it's what leaves now
    /// (otherwise it never came, and the old one's still the old one).
    pub fn leave(&mut self, forward: bool, shown: bool) {
        let (old, new) = self.places();
        self.from = if shown { new } else { old };
        self.side = if forward { 1.0 } else { -1.0 };
        self.way.snap(0.0);
    }

    /// The new one's been read: off they go.
    pub fn start(&mut self) {
        self.way.set(WAY);
    }

    /// No slide: the new one's simply there.
    pub fn rest(&mut self) {
        self.way.snap(WAY);
    }

    /// The new one is in its place.
    pub fn done(&self) -> bool {
        self.way.settled() && self.way.target == WAY
    }

    /// The new one's within a pixel of its place (the spring's last stretch
    /// takes a while, and can't be seen).
    pub fn landed(&self) -> bool {
        self.way.target == WAY && (WAY - self.way.value).abs() < 1.0
    }

    /// Still moving (one that waits isn't).
    pub fn moving(&self) -> bool {
        !self.way.settled()
    }

    pub fn step(&mut self, dt: f32) {
        self.way.step(dt);
    }
}

/// Where to go on to when the picture at `at` of `n` is deleted: the next
/// one, `forward` or back as they were being gone through (at that end, the
/// other way). With it, whether it's forward.
pub fn after(at: usize, n: usize, forward: bool) -> Option<(usize, bool)> {
    let next = (at + 1 < n).then_some((at + 1, true));
    let last = at.checked_sub(1).map(|b| (b, false));
    if forward {
        next.or(last)
    } else {
        last.or(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_deleted_one_gives_way_to_the_next_the_way_you_were_going() {
        assert_eq!(after(3, 10, true), Some((4, true)));
        assert_eq!(after(3, 10, false), Some((2, false)));
        // At an end there's only the other way.
        assert_eq!(after(9, 10, true), Some((8, false)));
        assert_eq!(after(0, 10, false), Some((1, true)));
        assert_eq!(after(0, 1, true), None);
        assert_eq!(after(0, 1, false), None);
    }

    fn run(s: &mut Slide, frames: usize) {
        for _ in 0..frames {
            s.step(1.0 / 60.0);
        }
    }

    #[test]
    fn the_next_picture_comes_from_the_side_pressed() {
        let mut s = Slide::default();
        assert!(s.done() && !s.moving());
        s.leave(true, true);
        // Being read: the old one stays, the new one's off to the right.
        run(&mut s, 30);
        assert_eq!(s.places(), (0.0, 1.0));
        assert!(!s.done() && !s.moving());
        s.start();
        assert!(!s.landed());
        let mut last = s.places();
        let mut frames = 0;
        while !s.done() {
            run(&mut s, 1);
            let now = s.places();
            assert!(now.1 <= last.1 + 0.001 && (now.1 - now.0 - 1.0).abs() < 0.001);
            last = now;
            frames += 1;
        }
        assert!((s.places().1).abs() < 0.001 && (s.places().0 + 1.0).abs() < 0.001);
        assert!((12..45).contains(&frames) && s.landed(), "{frames} frames");
        s.leave(false, true);
        assert!((s.places().1 + 1.0).abs() < 0.001);
    }

    #[test]
    fn turning_round_half_way_never_jumps() {
        let mut s = Slide::default();
        s.leave(true, true);
        s.start();
        run(&mut s, 6);
        let (_, new) = s.places();
        assert!(new > 0.05 && new < 0.95);
        // The one coming in becomes the old one, right where it is.
        s.leave(false, true);
        assert!((s.places().0 - new).abs() < 0.0001);
        // Pressed again before the next was read: the same one still leaves.
        s.leave(true, false);
        assert!((s.places().0 - new).abs() < 0.0001 && (s.places().1 - new - 1.0).abs() < 0.0001);
        s.start();
        run(&mut s, 120);
        assert!(s.done() && s.places().1.abs() < 0.001);
    }
}
