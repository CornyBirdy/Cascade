//! The boards in Settings (`Ctl::Board`): which taskbar widgets show and
//! on which side, which cards the widgets panel has and in what order, and
//! Start's left column. Each is laid out like the thing it sets up: the
//! taskbar board is a strip with its two sides around the apps, the panel's
//! is the cards in their order. Under it, an Add strip holds what's left
//! out. A tile is a small pill: click × to take it off, click one in Add to
//! put it on, or drag it anywhere.
//!
//! Lanes are only as tall as their tiles need (a row each, more as they
//! wrap), so a board takes little room; while a tile is dragged, each lane
//! it could land in has room for one more. Pure sums here, so they're
//! tested without a window.

use crate::gfx::{Align, Color, Fonts, Painter};
use crate::theme;

/// A tile, the gap between tiles, and the room round them in a lane.
pub const TILE_W: f32 = 112.0;
pub const TILE_H: f32 = 32.0;
pub const TILE_GAP: f32 = 6.0;
const PAD: f32 = 8.0;
/// A lane's name, over its tiles, and the gap between lanes.
const TITLE: f32 = 22.0;
pub const LANE_GAP: f32 = 8.0;
/// The taskbar board's apps, between its two sides.
const APPS_W: f32 = 76.0;

pub type Rect = (f32, f32, f32, f32);

/// How the lanes sit: the taskbar's first two side by side (the bar's left
/// and right of its apps), the rest one under another.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Shape {
    /// Two lanes side by side with the apps between, then the Add lane.
    Bar,
    /// Lanes one under another.
    Stack,
}

/// Tiles a row of a lane `w` wide.
pub fn per_row(w: f32) -> usize {
    (((w - 2.0 * PAD + TILE_GAP) / (TILE_W + TILE_GAP)).floor().max(1.0)) as usize
}

fn lane_h(rows: usize) -> f32 {
    TITLE + rows.max(1) as f32 * (TILE_H + TILE_GAP) - TILE_GAP + PAD
}

fn rows_for(n: usize, w: f32) -> usize {
    n.div_ceil(per_row(w)).max(1)
}

/// The lanes' widths for a board `w` wide (one each, by its place).
fn widths(shape: Shape, w: f32, lanes: usize) -> Vec<f32> {
    match shape {
        Shape::Bar => {
            let half = ((w - APPS_W) / 2.0).max(TILE_W + 2.0 * PAD);
            (0..lanes).map(|j| if j < 2 { half } else { w }).collect()
        }
        Shape::Stack => vec![w; lanes],
    }
}

/// How many tiles each lane makes room for: what it holds, and while a
/// tile is being dragged one more in each lane but the last (Add, which
/// the tile never needs room in: it shrinks).
fn room(counts: &[usize], dragging: bool) -> Vec<usize> {
    let last = counts.len().saturating_sub(1);
    counts.iter().enumerate().map(|(j, &n)| if dragging && j < last { n + 1 } else { n }).collect()
}

/// Each lane's box (x, y, w, h) on a board at (x, y), `w` wide, whose lanes
/// hold `counts` tiles.
pub fn lanes(shape: Shape, area: (f32, f32, f32), counts: &[usize], dragging: bool) -> Vec<Rect> {
    let (x, y, w) = area;
    let ws = widths(shape, w, counts.len());
    let room = room(counts, dragging);
    let mut out = Vec::with_capacity(counts.len());
    match shape {
        Shape::Bar if counts.len() >= 3 => {
            let rows = rows_for(room[0], ws[0]).max(rows_for(room[1], ws[1]));
            let h = lane_h(rows);
            out.push((x, y, ws[0], h));
            out.push((x + w - ws[1], y, ws[1], h));
            let mut ly = y + h + LANE_GAP;
            for j in 2..counts.len() {
                let lh = lane_h(rows_for(room[j], ws[j]));
                out.push((x, ly, ws[j], lh));
                ly += lh + LANE_GAP;
            }
        }
        _ => {
            let mut ly = y;
            for j in 0..counts.len() {
                let lh = lane_h(rows_for(room[j], ws[j]));
                out.push((x, ly, ws[j], lh));
                ly += lh + LANE_GAP;
            }
        }
    }
    out
}

/// How tall the lanes of a board `w` wide are, all told.
pub fn height(shape: Shape, w: f32, counts: &[usize], dragging: bool) -> f32 {
    let l = lanes(shape, (0.0, 0.0, w), counts, dragging);
    l.iter().map(|r| r.1 + r.3).fold(0.0, f32::max)
}

/// Where tile `k` of a lane goes: rows fill left to right, then the next down.
pub fn tile_at(lane: Rect, k: usize) -> (f32, f32) {
    let per = per_row(lane.2);
    let (row, col) = (k / per, k % per);
    (lane.0 + PAD + col as f32 * (TILE_W + TILE_GAP), lane.1 + TITLE + row as f32 * (TILE_H + TILE_GAP))
}

/// The lane and place a tile dropped at (x, y) goes to, given the lanes'
/// boxes and what they hold without it. Off every lane: the nearest one.
pub fn drop_slot(rects: &[Rect], lanes: &[Vec<&'static str>], x: f32, y: f32) -> (usize, usize) {
    let dist = |r: &Rect| {
        let dx = (r.0 - x).max(x - (r.0 + r.2)).max(0.0);
        let dy = (r.1 - y).max(y - (r.1 + r.3)).max(0.0);
        dx * dx + dy * dy
    };
    let j = (0..rects.len().min(lanes.len())).min_by(|&a, &b| dist(&rects[a]).total_cmp(&dist(&rects[b]))).unwrap_or(0);
    let lane = rects[j];
    let k = (0..lanes[j].len())
        .filter(|&k| {
            let (tx, ty) = tile_at(lane, k);
            let row_y = ty + TILE_H / 2.0;
            // Rows above the pointer's, and tiles left of it in its own row.
            (y > ty + TILE_H + TILE_GAP / 2.0)
                || ((y - row_y).abs() <= (TILE_H + TILE_GAP) / 2.0 && tx + TILE_W / 2.0 < x)
        })
        .count();
    (j, k)
}

/// A lane: its box and name, quieter for the Add lane.
pub fn draw_lane(p: &Painter, f: &Fonts, r: Rect, name: &str, hint: &str, add: bool) {
    let fill = if add { 0.015 } else { 0.035 };
    p.rrect(r.0, r.1, r.2, r.3, 10.0, Color::white(fill));
    if add {
        p.stroke_rrect(r.0 + 0.5, r.1 + 0.5, r.2 - 1.0, r.3 - 1.0, 10.0, Color::white(0.045), 1.0);
    } else {
        p.stroke_rrect(r.0 + 0.5, r.1 + 0.5, r.2 - 1.0, r.3 - 1.0, 10.0, Color::white(0.07), 1.0);
    }
    let nw = p.measure(name, &f.small) + 4.0;
    p.text(name, &f.small, r.0 + PAD + 2.0, r.1 + 2.0, nw, TITLE - 2.0, Align::Left, Color::white(0.55));
    if !hint.is_empty() {
        let hx = r.0 + PAD + 2.0 + nw + 6.0;
        p.text(
            hint,
            &f.small,
            hx,
            r.1 + 2.0,
            (r.0 + r.2 - PAD - hx).max(0.0),
            TITLE - 2.0,
            Align::Left,
            Color::white(0.3),
        );
    }
}

/// The taskbar's apps between the bar's two sides: a few faint app buttons.
pub fn draw_apps(p: &Painter, f: &Fonts, left: Rect, right: Rect) {
    let (x0, x1) = (left.0 + left.2, right.0);
    let cx = (x0 + x1) / 2.0;
    let cy = left.1 + TITLE + (left.3 - TITLE - PAD) / 2.0;
    for i in 0..3 {
        let bx = cx - 26.0 + i as f32 * 18.0;
        p.rrect(bx - 7.0, cy - 7.0, 14.0, 14.0, 3.5, Color::white(if i == 1 { 0.14 } else { 0.08 }));
    }
    p.text("Apps", &f.small, x0, left.1 + 2.0, x1 - x0, TITLE - 2.0, Align::Center, Color::white(0.3));
}

/// A tile: its glyph and name, and on the right × (on a lane, under the
/// pointer) or + (in Add).
#[allow(clippy::too_many_arguments)]
pub fn draw_tile(
    p: &Painter,
    f: &Fonts,
    x: f32,
    y: f32,
    label: &str,
    glyph: Option<u32>,
    drawn: &dyn Fn(&Painter, f32, f32, Color),
    add: bool,
    hot: bool,
    lifted: bool,
) {
    let r = TILE_H / 2.0;
    if lifted {
        p.rrect(x + 2.0, y + 4.0, TILE_W, TILE_H, r, Color(0.0, 0.0, 0.0, 0.35));
        p.rrect(x, y, TILE_W, TILE_H, r, Color(0.20, 0.20, 0.22, 1.0));
    }
    let bg = match (add, hot) {
        (_, true) => 0.13,
        (true, false) => 0.045,
        (false, false) => 0.085,
    };
    p.rrect(x, y, TILE_W, TILE_H, r, Color::white(bg));
    if lifted {
        p.stroke_rrect(x + 0.75, y + 0.75, TILE_W - 1.5, TILE_H - 1.5, r, theme::accent(), 1.5);
    }
    let a = if add { 0.6 } else { 1.0 };
    let ink = Color::white(0.92 * a);
    let (gx, gy) = (x + 17.0, y + TILE_H / 2.0);
    match glyph {
        Some(g) => p.glyph_at(g, gx, gy, 14.0, ink),
        None => drawn(p, gx, gy, ink),
    }
    p.text(label, &f.small, x + 32.0, y, TILE_W - 32.0 - 24.0, TILE_H, Align::Left, Color::white(0.86 * a));
    let (bx, by) = (x + TILE_W - 15.0, y + TILE_H / 2.0);
    if add {
        p.glyph_at(0xE710, bx, by, 10.0, if hot { theme::accent() } else { Color::white(0.5) });
    } else if hot && !lifted {
        p.glyph_at(0xE711, bx, by, 9.0, Color::white(0.7));
    }
}

/// Where a dragged tile would land, outlined.
pub fn draw_slot(p: &Painter, x: f32, y: f32) {
    let r = TILE_H / 2.0;
    p.rrect(x, y, TILE_W, TILE_H, r, theme::accent().alpha(0.14));
    p.stroke_rrect(x + 0.75, y + 0.75, TILE_W - 1.5, TILE_H - 1.5, r, theme::accent(), 1.5);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lanes_fit_their_tiles() {
        let w = 2.0 * PAD + 3.0 * TILE_W + 2.0 * TILE_GAP;
        assert_eq!(per_row(w), 3);
        // Three tiles fit a row; a fourth wraps.
        let one = lanes(Shape::Stack, (0.0, 0.0, w), &[3, 0], false);
        let two = lanes(Shape::Stack, (0.0, 0.0, w), &[4, 0], false);
        assert!(two[0].3 > one[0].3);
        // An empty lane still has one row; while dragging, a full one has room for one more.
        assert_eq!(one[1].3, lane_h(1));
        assert_eq!(lanes(Shape::Stack, (0.0, 0.0, w), &[3, 0], true)[0].3, lane_h(2));
        assert_eq!(height(Shape::Stack, w, &[3, 0], false), one[1].1 + one[1].3);
        let (x0, y0) = tile_at(two[0], 0);
        let (x3, y3) = tile_at(two[0], 3);
        assert_eq!(x3, x0);
        assert!(y3 > y0);
    }

    #[test]
    fn the_bar_has_two_sides() {
        let l = lanes(Shape::Bar, (0.0, 0.0, 700.0), &[2, 3, 4], false);
        assert_eq!(l.len(), 3);
        // Side by side, the same height, with the apps between; Add under both.
        assert_eq!(l[0].1, l[1].1);
        assert_eq!(l[0].3, l[1].3);
        assert!(l[0].0 + l[0].2 < l[1].0);
        assert!(l[2].1 > l[0].1 + l[0].3);
        assert_eq!(l[2].2, 700.0);
    }

    #[test]
    fn tiles_drop_between_others() {
        let rects = lanes(Shape::Stack, (0.0, 0.0, 600.0), &[2, 1], false);
        let lanes = vec![vec!["media", "system"], vec!["weather"]];
        let (x0, y0) = tile_at(rects[0], 0);
        // Left of the first tile's middle: first. Past the second: last.
        assert_eq!(drop_slot(&rects, &lanes, x0 + 10.0, y0 + 10.0), (0, 0));
        assert_eq!(drop_slot(&rects, &lanes, x0 + 2.0 * (TILE_W + TILE_GAP), y0 + 10.0), (0, 2));
        // Lower down, the Add lane; far below everything, still the nearest lane.
        assert_eq!(drop_slot(&rects, &lanes, 10.0, rects[1].1 + 10.0).0, 1);
        assert_eq!(drop_slot(&rects, &lanes, 10.0, 999.0).0, 1);
        // On a wrapped lane: the second row's start comes after the first row.
        let w = 2.0 * PAD + 3.0 * TILE_W + 2.0 * TILE_GAP;
        let rects = super::lanes(Shape::Stack, (0.0, 0.0, w), &[4, 0], false);
        let lanes = vec![vec!["a", "b", "c", "d"], vec![]];
        let (x3, y3) = tile_at(rects[0], 3);
        assert_eq!(drop_slot(&rects, &lanes, x3 + 4.0, y3 + 4.0), (0, 3));
        let (xa, ya) = tile_at(rects[0], 0);
        assert_eq!(drop_slot(&rects, &lanes, xa + 4.0, ya + 4.0), (0, 0));
    }
}
