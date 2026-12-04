//! The shapes of the minimise and restore animations (see `minanim`), and of
//! the Motion page's pictures of them, kept apart from Win32 so they can be
//! tested on their own and the pictures can't drift from the real thing.
//!
//! Two styles:
//!
//! - **Windows**: the window shrinks towards its taskbar button and fades as
//!   it goes (and grows back out of it, solid by the time it lands), as
//!   Windows 11 does it.
//! - **Mac**: the genie. The window's far side stays put while the side
//!   nearest the button is pulled in towards it, so the window bends into a
//!   funnel whose neck is the button; then it pours down the funnel into the
//!   button. Drawn as thin strips, each a slice of the window at the width
//!   the funnel has where the slice is.
//!
//! Every time here runs from 0 (the window where it sits) to 1 (all the way
//! into its button). A restore plays the same thing backwards.

/// A rectangle, in any units (screen pixels, or a picture's).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub l: f32,
    pub t: f32,
    pub r: f32,
    pub b: f32,
}

impl Rect {
    pub fn new(l: f32, t: f32, r: f32, b: f32) -> Self {
        Rect { l, t, r, b }
    }

    pub fn w(&self) -> f32 {
        self.r - self.l
    }

    pub fn h(&self) -> f32 {
        self.b - self.t
    }

    fn cx(&self) -> f32 {
        (self.l + self.r) / 2.0
    }

    fn cy(&self) -> f32 {
        (self.t + self.b) / 2.0
    }
}

/// How a window goes into its button (or comes out of it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    Windows,
    Mac,
}

impl Style {
    /// From the config's `min_style` / `restore_style` (`windows` or `mac`).
    pub fn parse(s: &str) -> Self {
        if s.eq_ignore_ascii_case("mac") {
            Style::Mac
        } else {
            Style::Windows
        }
    }

    /// How long it takes, in seconds: the genie has further to go.
    pub fn secs(self, into: bool) -> f32 {
        match (self, into) {
            (Style::Windows, true) => 0.24,
            (Style::Windows, false) => 0.22,
            (Style::Mac, true) => 0.42,
            (Style::Mac, false) => 0.38,
        }
    }
}

/// Which side of its window the button is on (the side of the screen the
/// taskbar is on).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Bottom,
    Top,
    Left,
    Right,
}

impl Edge {
    /// The screen edge nearest `button` (on `screen`, the screen it's on).
    pub fn of(button: Rect, screen: Rect) -> Edge {
        let (x, y) = (button.cx(), button.cy());
        let d = [
            (y - screen.t, Edge::Top),
            (screen.b - y, Edge::Bottom),
            (x - screen.l, Edge::Left),
            (screen.r - x, Edge::Right),
        ];
        d.iter().fold(d[1], |best, &c| if c.0 < best.0 { c } else { best }).1
    }

    /// Screen (x, y) to (across, along): along runs towards the button.
    fn local(self, x: f32, y: f32) -> (f32, f32) {
        match self {
            Edge::Bottom => (x, y),
            Edge::Top => (x, -y),
            Edge::Right => (y, x),
            Edge::Left => (y, -x),
        }
    }

    /// A rect in (across, along) back on the screen.
    fn screen(self, u0: f32, u1: f32, w0: f32, w1: f32) -> Rect {
        match self {
            Edge::Bottom => Rect::new(u0, w0, u1, w1),
            Edge::Top => Rect::new(u0, -w1, u1, -w0),
            Edge::Right => Rect::new(w0, u0, w1, u1),
            Edge::Left => Rect::new(-w1, u0, -w0, u1),
        }
    }

    /// A rect's (across from, across to, along from, along to).
    fn span(self, r: Rect) -> (f32, f32, f32, f32) {
        let (a0, b0) = self.local(r.l, r.t);
        let (a1, b1) = self.local(r.r, r.b);
        (a0.min(a1), a0.max(a1), b0.min(b1), b0.max(b1))
    }

    /// Whether slices of the window run across it in rows (the button above
    /// or below), not in columns.
    pub fn rows(self) -> bool {
        matches!(self, Edge::Bottom | Edge::Top)
    }

    /// Whether the far side of the window (where slices start) is its top
    /// or left, so a slice's share of the window counts from there.
    pub fn far_first(self) -> bool {
        matches!(self, Edge::Bottom | Edge::Right)
    }
}

fn smooth(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn ease_in(t: f32) -> f32 {
    t * t
}

fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t) * (1.0 - t)
}

/// Windows style, `t` through it: where the whole picture is, and how solid
/// (0 to 1). Into the button it speeds up as it goes, the sides closing in a
/// little faster than the top and bottom, fading on the way; out of it the
/// other way round, solid well before it lands so it meets the window itself.
pub fn windows(place: Rect, button: Rect, into: bool, t: f32) -> (Rect, f32) {
    let t = t.clamp(0.0, 1.0);
    let (tp, ts) = if into { (ease_in(t), ease_in(t).sqrt().min(1.0)) } else { (ease_out(t), ease_out(t)) };
    let (a, b) = if into { (place, button) } else { (button, place) };
    let lerp = |x: f32, y: f32, k: f32| x + (y - x) * k;
    let cx = lerp(a.cx(), b.cx(), tp);
    let cy = lerp(a.cy(), b.cy(), tp);
    let w = lerp(a.w(), b.w(), ts);
    let h = lerp(a.h(), b.h(), tp);
    let rect = Rect::new(cx - w / 2.0, cy - h / 2.0, cx + w / 2.0, cy + h / 2.0);
    let opacity = if into { 1.0 - 0.75 * t } else { (140.0 + 115.0 * (t.min(0.6) / 0.6)) / 255.0 };
    (rect, opacity)
}

/// A slice of the window in the genie: `from`..`to` of the way across the
/// window from its far side (0) to the side nearest the button (1), drawn at
/// `dst`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Strip {
    pub from: f32,
    pub to: f32,
    pub dst: Rect,
}

/// How many slices a window `len` long (towards the button) is cut into:
/// one every few pixels, so the funnel's sides look smooth, but not so many
/// that every frame is a chore.
pub fn strips_for(len: f32, most: usize) -> usize {
    ((len / 7.0).ceil() as usize).clamp(12, most.max(12))
}

/// Whether the genie can be played from `place` into `button` past `edge`
/// (there's room between the window's far side and the button to bend in).
pub fn genie_fits(place: Rect, button: Rect, edge: Edge) -> bool {
    let (_, _, far, near) = edge.span(place);
    let (_, _, entry, _) = edge.span(button);
    near - far > 8.0 && entry - far > 24.0 && place.w() > 8.0 && place.h() > 8.0
}

/// The genie's shape at one moment (`t` through it), in the edge's own
/// (across, along) terms: what `genie` cuts into slices and `genie_line`
/// reads a line at a time, so the two can't disagree.
struct Funnel {
    /// The window's across span, and its along span (far side to near side).
    u0: f32,
    u1: f32,
    far: f32,
    len: f32,
    /// The button's across span, and where it ends along.
    bu0: f32,
    bu1: f32,
    exit: f32,
    /// From the far side to where the button begins.
    reach: f32,
    /// How far the window has poured towards the button, and how bent it is.
    shift: f32,
    bend: f32,
}

impl Funnel {
    fn new(place: Rect, button: Rect, edge: Edge, t: f32) -> Funnel {
        let t = t.clamp(0.0, 1.0);
        let (u0, u1, far, near) = edge.span(place);
        let (bu0, bu1, entry, exit) = edge.span(button);
        // First the window bends (its near side pulled in), then it pours in;
        // the two overlap a little, as the Mac's does.
        let pour = ease_in(((t - 0.28) / 0.72).clamp(0.0, 1.0));
        Funnel {
            u0,
            u1,
            far,
            len: (near - far).max(1.0),
            bu0,
            bu1,
            exit,
            reach: (entry - far).max(1.0),
            shift: pour * (exit - far),
            bend: smooth(t / 0.45),
        }
    }

    /// The funnel's across span at `w` along.
    fn side(&self, w: f32) -> (f32, f32) {
        let k = smooth((w - self.far) / self.reach) * self.bend;
        (self.u0 + (self.bu0 - self.u0) * k, self.u1 + (self.bu1 - self.u1) * k)
    }
}

fn genie_opacity(t: f32) -> f32 {
    1.0 - 0.35 * smooth((t.clamp(0.0, 1.0) - 0.75) / 0.25)
}

/// The genie, `t` through it, the window cut into `n` slices; the slices
/// already in the button are left out, so near the end there are none.
/// Also how solid the picture is (it fades a little as it disappears in).
pub fn genie(place: Rect, button: Rect, edge: Edge, t: f32, n: usize) -> (Vec<Strip>, f32) {
    let n = n.max(1);
    let f = Funnel::new(place, button, edge, t);
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let (a, b) = (i as f32 / n as f32, (i + 1) as f32 / n as f32);
        let (w0, mut w1) = (f.far + a * f.len + f.shift, f.far + b * f.len + f.shift);
        if w0 >= f.exit {
            break;
        }
        let mut to = b;
        if w1 > f.exit {
            // Half in the button: only the part still outside shows.
            to = a + (b - a) * (f.exit - w0) / (w1 - w0);
            w1 = f.exit;
        }
        let (l, r) = f.side((w0 + w1) / 2.0);
        out.push(Strip { from: a, to, dst: edge.screen(l, r, w0, w1) });
    }
    (out, genie_opacity(t))
}

/// One line of the genie's picture: the line `from` of the way across the
/// window from its far side (0) to the side nearest the button (1), drawn
/// stretched from `l` to `r` across (screen x for a taskbar above or below,
/// screen y for one at the side).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Line {
    pub from: f32,
    pub l: f32,
    pub r: f32,
}

/// Reads the genie a screen line at a time, for drawing it pixel row by
/// pixel row (a smooth funnel, where slices make steps): `t` through it,
/// what's on the screen line whose middle is `at` (screen y for a taskbar
/// above or below, screen x for one at the side). None where the line misses
/// the picture (past its far side, or already in the button).
pub struct GenieLines {
    f: Funnel,
    edge: Edge,
}

impl GenieLines {
    pub fn new(place: Rect, button: Rect, edge: Edge, t: f32) -> GenieLines {
        GenieLines { f: Funnel::new(place, button, edge, t), edge }
    }

    pub fn opacity(t: f32) -> f32 {
        genie_opacity(t)
    }

    pub fn at(&self, at: f32) -> Option<Line> {
        let w = match self.edge {
            Edge::Bottom | Edge::Right => at,
            Edge::Top | Edge::Left => -at,
        };
        let from = (w - self.f.far - self.f.shift) / self.f.len;
        if !(0.0..1.0).contains(&from) || w >= self.f.exit {
            return None;
        }
        let (l, r) = self.f.side(w);
        Some(Line { from, l, r })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLACE: Rect = Rect { l: 200.0, t: 100.0, r: 1000.0, b: 700.0 };
    const BUTTON: Rect = Rect { l: 560.0, t: 1040.0, r: 600.0, b: 1080.0 };
    const SCREEN: Rect = Rect { l: 0.0, t: 0.0, r: 1920.0, b: 1080.0 };

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.5
    }

    #[test]
    fn finds_the_taskbar_edge() {
        assert_eq!(Edge::of(BUTTON, SCREEN), Edge::Bottom);
        assert_eq!(Edge::of(Rect::new(560.0, 0.0, 600.0, 40.0), SCREEN), Edge::Top);
        assert_eq!(Edge::of(Rect::new(0.0, 500.0, 40.0, 540.0), SCREEN), Edge::Left);
        assert_eq!(Edge::of(Rect::new(1880.0, 500.0, 1920.0, 540.0), SCREEN), Edge::Right);
    }

    #[test]
    fn windows_style_starts_and_ends_in_place() {
        let (r, o) = windows(PLACE, BUTTON, true, 0.0);
        assert_eq!(r, PLACE);
        assert!(close(o * 255.0, 255.0));
        let (r, _) = windows(PLACE, BUTTON, true, 1.0);
        assert_eq!(r, BUTTON);
        // Out of the button: lands where the window is, solid.
        let (r, o) = windows(PLACE, BUTTON, false, 1.0);
        assert_eq!(r, PLACE);
        assert!(close(o * 255.0, 255.0));
        let (r, _) = windows(PLACE, BUTTON, false, 0.0);
        assert_eq!(r, BUTTON);
    }

    #[test]
    fn genie_starts_as_the_window() {
        let buttons = [
            (Edge::Bottom, BUTTON),
            (Edge::Top, Rect::new(560.0, 0.0, 600.0, 40.0)),
            (Edge::Left, Rect::new(0.0, 500.0, 40.0, 540.0)),
            (Edge::Right, Rect::new(1880.0, 500.0, 1920.0, 540.0)),
        ];
        for (edge, button) in buttons {
            let (strips, o) = genie(PLACE, button, edge, 0.0, 40);
            assert_eq!(strips.len(), 40, "{edge:?}");
            assert!(close(o, 1.0));
            // Every slice the window's full width, the slices end to end
            // covering the window exactly.
            let (mut l, mut t, mut r, mut b) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
            for s in &strips {
                l = l.min(s.dst.l);
                t = t.min(s.dst.t);
                r = r.max(s.dst.r);
                b = b.max(s.dst.b);
                if edge.rows() {
                    assert!(close(s.dst.l, PLACE.l) && close(s.dst.r, PLACE.r));
                } else {
                    assert!(close(s.dst.t, PLACE.t) && close(s.dst.b, PLACE.b));
                }
            }
            assert!(close(l, PLACE.l) && close(t, PLACE.t) && close(r, PLACE.r) && close(b, PLACE.b), "{edge:?}");
        }
    }

    #[test]
    fn genie_bends_towards_the_button_then_pours_in() {
        let (strips, _) = genie(PLACE, BUTTON, Edge::Bottom, 0.4, 60);
        // The far side (top) keeps its width; the near side narrows towards the button.
        let top = strips.first().unwrap().dst;
        let bottom = strips.last().unwrap().dst;
        assert!(top.w() > PLACE.w() * 0.95);
        assert!(bottom.w() < top.w() * 0.8);
        assert!(bottom.cx() < top.cx(), "leans towards the button, left of the window's middle");
        // Nothing is drawn past the button.
        for t in [0.3, 0.6, 0.9] {
            let (strips, _) = genie(PLACE, BUTTON, Edge::Bottom, t, 60);
            assert!(strips.iter().all(|s| s.dst.b <= BUTTON.b + 0.01));
            // Slices in the button are the button's width.
            for s in strips.iter().filter(|s| s.dst.t >= BUTTON.t) {
                assert!(close(s.dst.l, BUTTON.l) && close(s.dst.r, BUTTON.r));
            }
        }
        // All the way in: nothing left.
        assert!(genie(PLACE, BUTTON, Edge::Bottom, 1.0, 60).0.is_empty());
    }

    #[test]
    fn genie_slices_cover_the_window_in_order() {
        let (strips, _) = genie(PLACE, BUTTON, Edge::Bottom, 0.7, 50);
        for pair in strips.windows(2) {
            assert!(close(pair[0].to, pair[1].from));
            assert!(close(pair[0].dst.b, pair[1].dst.t));
        }
        // The last slice may be cut short by the button; none is empty.
        assert!(strips.iter().all(|s| s.to > s.from && s.dst.h() > 0.0));
    }

    #[test]
    fn genie_needs_room() {
        assert!(genie_fits(PLACE, BUTTON, Edge::Bottom));
        // The button's on the far side of a window covering the screen: no funnel.
        assert!(!genie_fits(Rect::new(0.0, 1030.0, 1920.0, 1080.0), BUTTON, Edge::Bottom));
    }

    #[test]
    fn lines_match_the_slices() {
        let buttons = [
            (Edge::Bottom, BUTTON),
            (Edge::Top, Rect::new(560.0, 0.0, 600.0, 40.0)),
            (Edge::Left, Rect::new(0.0, 500.0, 40.0, 540.0)),
            (Edge::Right, Rect::new(1880.0, 500.0, 1920.0, 540.0)),
        ];
        for (edge, button) in buttons {
            for t in [0.0, 0.3, 0.6, 0.85] {
                let (strips, _) = genie(PLACE, button, edge, t, 200);
                let lines = GenieLines::new(PLACE, button, edge, t);
                for s in &strips {
                    let d = s.dst;
                    let (mid, l, r) =
                        if edge.rows() { ((d.t + d.b) / 2.0, d.l, d.r) } else { ((d.l + d.r) / 2.0, d.t, d.b) };
                    let line = lines.at(mid).expect("a line where a slice is");
                    assert!(close(line.l, l) && close(line.r, r), "{edge:?} {t}");
                    // The same share of the window (the slice's middle).
                    let want = (s.from + s.to) / 2.0;
                    assert!((line.from - want).abs() < 0.01, "{edge:?} {t}: {} vs {want}", line.from);
                }
            }
        }
        // Outside the window: nothing.
        let lines = GenieLines::new(PLACE, BUTTON, Edge::Bottom, 0.0);
        assert!(lines.at(PLACE.t - 5.0).is_none() && lines.at(PLACE.b + 5.0).is_none());
        assert_eq!(lines.at(PLACE.t + 0.5).map(|l| (l.l, l.r)), Some((PLACE.l, PLACE.r)));
    }

    #[test]
    fn slices_every_few_pixels() {
        assert_eq!(strips_for(10.0, 120), 12);
        assert_eq!(strips_for(700.0, 120), 100);
        assert_eq!(strips_for(5000.0, 120), 120);
    }
}
