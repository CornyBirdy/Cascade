//! Highlights on the viewer's timeline (see `crate::highlight`), as Steam
//! shows a game's: an icon for each, a kill's crosshair or how many it makes
//! in the round, and what it was when it's pointed at. A click on one plays
//! from just before it. Where they'd be on top of each other the one that
//! matters most stands for the rest; zooming in parts them.

use super::*;
use crate::highlight::{spots, Highlight, Spot};

/// How big an icon is, how far from its middle it's still pointed at, and
/// how far apart two are at least.
const SIZE: f32 = 12.0;
const REACH: f32 = 9.0;
const APART: f32 = 16.0;
/// What it was, when pointed at: each line's height, and the room round them.
const LINE: f32 = 18.0;
const PAD: f32 = 7.0;

// The icons, drawn for this size (the icon font's are too fine to read at
// it): outlines in a box of 16 by 16, their holes going round the other way.
const SKULL: &str = "M8 1.2 C4.1 1.2 1.4 3.9 1.4 7.3 C1.4 9.5 2.5 11.1 4.1 12 L4.1 13.6 C4.1 14.4 4.6 14.9 5.4 14.9 \
    L10.6 14.9 C11.4 14.9 11.9 14.4 11.9 13.6 L11.9 12 C13.5 11.1 14.6 9.5 14.6 7.3 C14.6 3.9 11.9 1.2 8 1.2 Z \
    M5.4 6 C6.5 6 7.1 6.8 7.1 7.8 C7.1 8.8 6.4 9.5 5.4 9.5 C4.4 9.5 3.7 8.8 3.7 7.8 C3.7 6.8 4.4 6 5.4 6 Z \
    M10.6 6 C11.6 6 12.3 6.8 12.3 7.8 C12.3 8.8 11.6 9.5 10.6 9.5 C9.6 9.5 8.9 8.8 8.9 7.8 C8.9 6.8 9.6 6 10.6 6 Z";
const CROWN: &str = "M1.2 4.2 L4.9 7.4 L8 2 L11.1 7.4 L14.8 4.2 L13.4 13.4 L2.6 13.4 Z";
const TROPHY: &str = "M4 1.4 L12 1.4 L12 2.6 L14.8 2.6 C14.8 6 13.4 7.8 11.4 8.1 C10.8 9.2 9.9 9.9 8.9 10.1 L8.9 12.2 \
    L11.4 12.2 L11.4 14.4 L4.6 14.4 L4.6 12.2 L7.1 12.2 L7.1 10.1 C6.1 9.9 5.2 9.2 4.6 8.1 C2.6 7.8 1.2 6 1.2 2.6 \
    L4 2.6 Z";
const STAR: &str = "M8 1.3 L9.82 5.99 L14.85 6.28 L10.95 9.46 L12.23 14.32 L8 11.6 L3.77 14.32 L5.05 9.46 L1.15 6.28 \
    L6.18 5.99 Z";
const SIGHT: &str = "M8 3.1 C10.7 3.1 12.9 5.3 12.9 8 C12.9 10.7 10.7 12.9 8 12.9 C5.3 12.9 3.1 10.7 3.1 8 \
    C3.1 5.3 5.3 3.1 8 3.1 Z M8 1 L8 4.6 Z M8 11.4 L8 15 Z M1 8 L4.6 8 Z M11.4 8 L15 8 Z";

/// What a highlight's icon is.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Face {
    /// A crosshair (a kill).
    Sight,
    /// How many kills it makes in the round.
    Count(u32),
    /// One of the outlines above.
    Shape(&'static str),
    Tick,
    Dot,
}

fn face(h: &Highlight) -> Face {
    match h.kind.as_str() {
        "match" => Face::Shape(TROPHY),
        "mvp" => Face::Shape(STAR),
        "ace" => Face::Shape(CROWN),
        "multi" => Face::Count(h.count),
        "kill" => Face::Sight,
        "death" => Face::Shape(SKULL),
        "win" => Face::Tick,
        _ => Face::Dot,
    }
}

/// A crosshair about (`x`, `y`), `k` times its 16 by 16 box, its lines `w` wide.
/// (One path, so its lines don't show through each other.)
fn sight(p: &Painter, x: f32, y: f32, k: f32, c: Color, w: f32) {
    if let Some(g) = crate::maker::shape(p, SIGHT, x - 8.0 * k, y - 8.0 * k, k) {
        p.stroke_round(&g, c, w);
    }
}

/// An icon about (`x`, `y`): one plain colour, part of the track.
fn draw_face(p: &Painter, face: Face, x: f32, y: f32, c: Color) {
    let k = SIZE / 16.0;
    match face {
        Face::Sight => sight(p, x, y, k, c, 1.2),
        Face::Count(n) => {
            if let Some(font) = p.font(11.5, true) {
                p.text(&n.to_string(), &font, x - SIZE, y - SIZE - 0.5, SIZE * 2.0, SIZE * 2.0, Align::Center, c);
            }
        }
        Face::Shape(d) => {
            if let Some(g) = crate::maker::shape(p, d, x - 8.0 * k, y - 8.0 * k, k) {
                p.fill_geometry(&g, c);
            }
        }
        Face::Tick => {
            let at = |a: f32, b: f32| (x + (a - 8.0) * k, y + (b - 8.0) * k);
            p.polyline(&[at(2.6, 8.6), at(6.4, 12.4), at(13.4, 4.4)], false, c, 1.6);
        }
        Face::Dot => p.circle(x, y, 2.5, c),
    }
}

impl Clips {
    pub(super) fn highlights(&self) -> &[Highlight] {
        self.open.as_ref().map_or(&[], |c| &c.side.highlights)
    }

    /// The icons in the part of the timeline showing, in a window `w` by
    /// `h`, each with where its middle is across.
    fn highlight_spots(&self, w: f32, h: f32) -> Vec<(f32, Spot)> {
        let all = self.highlights();
        if all.is_empty() || !self.marks_shown {
            return Vec::new();
        }
        let (tx, _, tw, _) = self.timeline(w, h);
        let (a, span) = self.view();
        let x = |t: f64| tx + tw * ((t - a) / span) as f32;
        let seen: Vec<usize> = (0..all.len()).filter(|&i| all[i].at >= a - 0.01 && all[i].at <= a + span + 0.01).collect();
        let at: Vec<(f32, u32)> = seen.iter().map(|&i| (x(all[i].at), all[i].rank())).collect();
        spots(&at, APART)
            .into_iter()
            .map(|s| (at[s.show].0, Spot { show: seen[s.show], all: s.all.iter().map(|&i| seen[i]).collect() }))
            .collect()
    }

    /// The highlight whose icon is under (`x`, `y`).
    pub(super) fn highlight_at(&self, x: f32, y: f32, w: f32, h: f32) -> Option<usize> {
        let (_, ty, _, th) = self.timeline(w, h);
        if (y - ty - th / 2.0).abs() > REACH {
            return None;
        }
        self.highlight_spots(w, h).into_iter().find(|(sx, _)| (sx - x).abs() <= REACH).map(|(_, s)| s.show)
    }

    pub(super) fn draw_highlights(&self, p: &Painter, w: f32, h: f32) {
        let st = crate::apps::style();
        let (_, ty, _, th) = self.timeline(w, h);
        let cy = ty + th / 2.0;
        let all = self.highlights();
        for (x, s) in self.highlight_spots(w, h) {
            // Quiet until it's pointed at.
            let over = self.hover_mark == Some(s.show);
            let c = st.ink(if over { 0.95 } else { 0.58 });
            // A line down the track at its moment, broken for the icon.
            let lw = p.px(1.0);
            let left = p.snap(x - lw / 2.0);
            let x = left + lw / 2.0;
            let line = st.ink(if over { 0.8 } else { 0.4 });
            let gap = SIZE / 2.0 + 2.0;
            p.rrect(left, ty, lw, cy - gap - ty, 0.0, line);
            p.rrect(left, cy + gap, lw, ty + th - cy - gap, 0.0, line);
            p.scaled(if over { 1.15 } else { 1.0 }, x, cy, || draw_face(p, face(&all[s.show]), x, cy, c));
        }
    }

    /// Whether an icon is in the way of words from `from` to `to` across.
    pub(super) fn highlight_over(&self, w: f32, h: f32, from: f32, to: f32) -> bool {
        self.highlight_spots(w, h).iter().any(|(x, _)| *x > from - SIZE && *x < to + SIZE)
    }

    /// The button beside the bookmarks that shows them or hides them: a
    /// crosshair, crossed out and faint while they're hidden.
    pub(super) fn draw_highlights_button(&self, p: &Painter, f: &Fonts, x: f32, y: f32, kit: &mut Kit) {
        let st = crate::apps::style();
        let on = self.marks_shown;
        kit.button(p, f, x, y, 32.0, 32.0, "", None, if on { Look::Chosen } else { Look::Plain }, HIGHLIGHTS);
        let (cx, cy) = (x + 16.0, y + 16.0);
        let c = st.ink(if on { 0.92 } else { 0.5 });
        sight(p, cx, cy, 1.0, c, 1.3);
        if !on {
            p.polyline(&[(cx - 7.0, cy + 7.0), (cx + 7.0, cy - 7.0)], false, c, 1.3);
        }
    }

    /// Shows the highlights on the timeline or hides them, from here on.
    pub(super) fn show_highlights(&mut self, on: bool) {
        self.marks_shown = on;
        self.hover_mark = None;
        crate::config::Config::set("clips_highlights_shown", &on.to_string());
        self.say(if on { "Highlights shown" } else { "Highlights hidden" }.to_string());
    }

    /// What's under the pointer, said below the track (above it is the
    /// picture, a window of its own that nothing here can be drawn over).
    pub(super) fn draw_highlight_words(&self, p: &Painter, f: &Fonts, w: f32, h: f32) {
        let Some(over) = self.hover_mark.filter(|_| self.drag.is_none()) else { return };
        let Some((x, s)) = self.highlight_spots(w, h).into_iter().find(|(_, s)| s.show == over) else { return };
        let st = crate::apps::style();
        let all = self.highlights();
        let (_, ty, _, th) = self.timeline(w, h);
        let y = ty + th + 5.0;
        // As many as there's room for in the panel.
        let room = (((h - 8.0 - y - PAD * 2.0) / LINE) as usize).max(1);
        let mut lines: Vec<String> =
            s.all.iter().map(|&i| format!("{} \u{00B7} {}", all[i].title, hms(all[i].at))).collect();
        if lines.len() > room {
            let more = lines.len() - (room - 1);
            lines.truncate(room - 1);
            lines.push(format!("{more} more: zoom in to see them"));
        }
        let tw = lines.iter().map(|l| p.measure(l, &f.small)).fold(0.0, f32::max);
        let (bw, bh) = (tw + 24.0, lines.len() as f32 * LINE + PAD * 2.0);
        let bx = (x - bw / 2.0).clamp(16.0, (w - 16.0 - bw).max(16.0));
        let r = st.r(bh, 8.0);
        p.rrect(bx, y, bw, bh, r, crate::theme::surfaces(st.dark).overlay);
        st.surface(p, bx, y, bw, bh, r, Depth::Overlay);
        for (n, l) in lines.iter().enumerate() {
            p.text(l, &f.small, bx + 12.0, y + PAD + n as f32 * LINE, tw + 2.0, LINE, Align::Left, st.ink(0.92));
        }
    }

    /// Takes highlight `i` away (right-clicked): from the clip, or from the
    /// session it's in (the Timeline tab).
    pub(super) fn drop_highlight(&mut self, i: usize) {
        if i >= self.highlights().len() {
            return;
        }
        let Some(clip) = &mut self.open else { return };
        let gone = clip.side.highlights.remove(i);
        if self.tl.is_none() {
            clip.side.save(&clip.path);
        }
        self.hover_mark = None;
        if let Some(g) = self.seg_at(gone.at).and_then(|n| self.tl.as_mut()?.get_mut(n)) {
            let own = g.own(gone.at);
            let same = |h: &Highlight| (h.at - own).abs() < 0.06 && h.title == gone.title;
            g.sess.highlights.retain(|h| !same(h));
            // The session as it is on disk now (a game still playing adds to it).
            if let Some(mut now) = Session::load(&g.dir) {
                now.highlights.retain(|h| !same(h));
                now.save(&g.dir);
            }
        }
        self.say(format!("{} at {} removed", gone.title, hms(gone.at)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_outline_reads() {
        for d in [SIGHT, SKULL, CROWN, TROPHY, STAR] {
            assert!(crate::maker::steps(d).is_some_and(|s| s.last() == Some(&crate::maker::Step::Close)), "{d}");
        }
    }
}
