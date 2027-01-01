//! The part that Clip picks on the Timeline tab: from where it's playing, as
//! long as the clip key saves (`clips_seconds`), ready to save or to change.
//! The timeline comes closer to it, so that both its ends can be got hold of
//! (a minute of an hour is a sliver), and goes back as it was afterwards.

use std::time::{Duration, Instant};

use super::{Clips, ZOOM_MIN};

/// How long the timeline takes to come closer, or to go back.
const WHILE: Duration = Duration::from_millis(260);

/// What's shown of the timeline: where it starts and how long it is.
type View = (f64, f64);

/// The timeline on its way from one view to another (`None`: all of it).
pub(super) struct Closer {
    from: View,
    to: Option<View>,
    since: Instant,
}

/// `secs` from `at`, within `from` to `to`: earlier if it would run past the
/// end, and all there is if that's shorter.
fn part(at: f64, secs: f64, (from, to): (f64, f64)) -> (f64, f64) {
    let a = at.min(to - secs).max(from);
    (a, (a + secs).min(to))
}

/// The view that shows `a` to `b` well, of a timeline `len` long now shown
/// as `now`: that one if it does already, else the part in its middle third.
fn close_to((a, b): (f64, f64), now: View, len: f64) -> Option<View> {
    let (long, keep) = (b - a, (now.1 < len).then_some(now));
    if a >= now.0 && b <= now.0 + now.1 && long >= now.1 / 6.0 {
        return keep;
    }
    let span = (long * 3.0).max(ZOOM_MIN);
    (span < len).then(|| (((a + b - span) / 2.0).clamp(0.0, len - span), span))
}

/// A view on the way from one to another, `t` (0 to 1) of it: each step
/// looks as long as the last, as with the wheel.
fn between(from: View, to: View, t: f64) -> View {
    let span = from.1 * (to.1 / from.1).powf(t);
    // (As far along as its length is.)
    let by = if (to.1 - from.1).abs() < 0.001 { t } else { (span - from.1) / (to.1 - from.1) };
    (from.0 + (to.0 - from.0) * by, span)
}

impl Clips {
    /// The game's session on the Timeline tab that's on at `t`, as a part of it.
    fn session_at(&self, t: f64) -> Option<(f64, f64)> {
        let g = self.tl.as_ref()?.get(self.seg_at(t)?)?;
        Some((g.at, g.end))
    }

    /// Clip on the Timeline tab: a part as long as the clip key saves, from
    /// where it's playing, within the game that's on there.
    pub(super) fn pick_part(&mut self) {
        let Some(within) = self.session_at(self.pos) else { return };
        let secs = crate::config::Config::load().clips.seconds as f64;
        let (a, b) = part(self.pos, secs, within);
        self.sel = (a, Some(b));
        self.zoom_was = Some(self.to_be());
        self.show_part_picked();
    }

    /// The part just picked, ending where it's playing instead.
    pub(super) fn end_part(&mut self) {
        let Some(within) = self.session_at(self.pos) else { return };
        let long = self.sel_end() - self.sel.0;
        let (a, b) = part(self.pos - long, long, within);
        self.sel = (a, Some(b));
        self.show_part_picked();
    }

    /// Start (or End) on the Timeline tab, past the part's other end: the
    /// part moves there, as long as it is. True if it did.
    pub(super) fn move_part(&mut self, start: bool) -> bool {
        let (a, b) = (self.sel.0, self.sel_end());
        let past = if start { self.pos > b - 1.0 } else { self.pos < a + 1.0 };
        let Some(within) = self.session_at(self.pos).filter(|_| past) else { return false };
        let (a, b) = part(if start { self.pos } else { self.pos - (b - a) }, b - a, within);
        self.sel = (a, Some(b));
        self.show_part_picked();
        true
    }

    /// The timeline comes as close as it takes to see the part picked well.
    pub(super) fn show_part_picked(&mut self) {
        let len = self.len.max(0.001);
        let to = close_to((self.sel.0, self.sel_end()), self.to_be().unwrap_or((0.0, len)), len);
        self.go_closer(to);
    }

    /// Out of picking: the timeline as it was before, where it's playing in sight.
    pub(super) fn view_back(&mut self) {
        let Some(was) = self.zoom_was.take() else { return };
        let to = was.filter(|v| v.1 < self.len).map(|(a, span)| {
            let seen = self.pos >= a && self.pos <= a + span;
            ((if seen { a } else { self.pos - span / 2.0 }).clamp(0.0, self.len - span), span)
        });
        self.go_closer(to);
    }

    /// The view there'll be once it's there.
    fn to_be(&self) -> Option<View> {
        self.closer.as_ref().map_or(self.zoom, |c| c.to)
    }

    fn go_closer(&mut self, to: Option<View>) {
        if to == self.to_be() {
            return;
        }
        if !self.anim.motion {
            self.zoom = to;
            self.anim.track_fresh = true;
        } else {
            self.closer = Some(Closer { from: self.view(), to, since: Instant::now() });
        }
    }

    /// A step of the way there. True while it's moving.
    pub(super) fn closer_tick(&mut self) -> bool {
        let Some(c) = &self.closer else { return false };
        let t = (c.since.elapsed().as_secs_f64() / WHILE.as_secs_f64()).min(1.0);
        let whole = (0.0, self.len.max(0.001));
        if t < 1.0 {
            self.zoom = Some(between(c.from, c.to.unwrap_or(whole), 1.0 - (1.0 - t).powi(3)));
        } else {
            self.zoom = c.to;
            self.closer = None;
        }
        // (The handles and the playhead are where the timeline has them.)
        self.anim.track_fresh = true;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_starts_where_its_playing() {
        assert_eq!(part(100.0, 60.0, (0.0, 3600.0)), (100.0, 160.0));
        // At the very end it's the last minute, as the clip key saves.
        assert_eq!(part(3600.0, 60.0, (0.0, 3600.0)), (3540.0, 3600.0));
        // Only of the game that's on.
        assert_eq!(part(470.0, 60.0, (200.0, 500.0)), (440.0, 500.0));
        assert_eq!(part(470.0, 600.0, (200.0, 500.0)), (200.0, 500.0));
        assert_eq!(part(150.0, 60.0, (200.0, 500.0)), (200.0, 260.0));
    }

    #[test]
    fn the_timeline_comes_as_close_as_it_takes() {
        let all = (0.0, 3600.0);
        assert_eq!(close_to((1000.0, 1060.0), all, 3600.0), Some((940.0, 180.0)));
        assert_eq!(close_to((3540.0, 3600.0), all, 3600.0), Some((3420.0, 180.0)));
        // All of it already, or close enough: as it is.
        assert_eq!(close_to((0.0, 3600.0), all, 3600.0), None);
        assert_eq!(close_to((1000.0, 1700.0), all, 3600.0), None);
        assert_eq!(close_to((1000.0, 1060.0), (900.0, 300.0), 3600.0), Some((900.0, 300.0)));
        // A short timeline has nothing to come closer to.
        assert_eq!(close_to((10.0, 70.0), (0.0, 120.0), 120.0), None);
        let (a, span) = between(all, (940.0, 180.0), 0.5);
        assert!(a > 0.0 && a < 940.0 && span > 180.0 && span < 3600.0 && a + span >= 1060.0);
        assert_eq!(between(all, (940.0, 180.0), 0.0), all);
    }
}
