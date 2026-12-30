//! Highlights on the viewer's timeline (see `crate::highlight`), as Steam
//! shows a game's: an icon for each, a kill's crosshair or how many it makes
//! in the round, and what it was when it's pointed at. A click on one plays
//! from just before it. Where they'd be on top of each other the one that
//! matters most stands for the rest; zooming in parts them.

use super::*;
use crate::highlight::{spots, Highlight, Spot};

/// An icon's radius, and how far apart two are at least.
const R: f32 = 9.5;
const APART: f32 = 20.0;
/// What it was, when pointed at: each line's height, and the room round them.
const LINE: f32 = 18.0;
const PAD: f32 = 7.0;

/// A highlight's colour, and what's on its icon: a glyph, or a number.
fn face(h: &Highlight) -> (Color, Result<u32, String>) {
    let gold = Color(0.98, 0.74, 0.18, 1.0);
    let red = Color(0.90, 0.30, 0.27, 1.0);
    match h.kind.as_str() {
        "match" => (gold, Ok(0xE735)), // a star
        "mvp" => (gold, Ok(0xE734)),   // a star's outline
        "ace" => (gold, Err(h.count.to_string())),
        "multi" => (red, Err(h.count.to_string())),
        "kill" => (red, Ok(0xE81D)),                          // a crosshair
        "death" => (Color(0.42, 0.44, 0.48, 1.0), Ok(0xE711)), // a cross
        "win" => (Color(0.24, 0.66, 0.38, 1.0), Ok(0xE73E)),  // a tick
        _ => (Color(0.35, 0.50, 0.85, 1.0), Ok(0xEA3B)),      // a dot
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
        if all.is_empty() {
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
        if (y - ty - th / 2.0).abs() > R + 1.0 {
            return None;
        }
        self.highlight_spots(w, h).into_iter().find(|(sx, _)| (sx - x).abs() <= R + 1.0).map(|(_, s)| s.show)
    }

    pub(super) fn draw_highlights(&self, p: &Painter, f: &Fonts, w: f32, h: f32) {
        let st = crate::apps::style();
        let (_, ty, _, th) = self.timeline(w, h);
        let cy = ty + th / 2.0;
        let all = self.highlights();
        for (x, s) in self.highlight_spots(w, h) {
            let (c, on) = face(&all[s.show]);
            let k = if self.hover_mark == Some(s.show) { 1.15 } else { 1.0 };
            p.scaled(k, x, cy, || {
                // A ring of the panel's colour, so neighbours and the track stand apart from it.
                p.circle(x, cy, R + 1.5, crate::theme::surfaces(st.dark).overlay);
                p.circle(x, cy, R, c);
                match &on {
                    Ok(code) => p.glyph_at(*code, x, cy, 11.0, Color::white(1.0)),
                    Err(n) => p.text(n, &f.small, x - R, cy - R - 0.5, R * 2.0, R * 2.0, Align::Center, Color::white(1.0)),
                }
            });
        }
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
