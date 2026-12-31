//! The widgets panel's grid: Android-style cells that a card is resized to by
//! dragging its edge (it snaps to whole cells), and the packing that puts the
//! cards in it. Pure sums, so they are tested without a window.

/// One cell, in layout units, and the gap between two.
pub const CELL_W: f32 = 160.0;
pub const CELL_H: f32 = 60.0;
pub const GAP: f32 = 10.0;

/// A cell count, as a card's width or height.
pub type Cells = (u8, u8);

/// How long `n` cells (and the gaps between them) are, `cell` being one's length.
pub fn span(n: u8, cell: f32) -> f32 {
    let n = n.max(1) as f32;
    n * cell + (n - 1.0) * GAP
}

/// The whole cells nearest to a length `px`: where a dragged edge snaps to.
pub fn cells_for(px: f32, cell: f32) -> u8 {
    (((px + GAP) / (cell + GAP)).round().clamp(1.0, 250.0)) as u8
}

/// The fewest cells that hold a length `px` (a card's own idea of its height).
pub fn cells_fit(px: f32, cell: f32) -> u8 {
    (((px + GAP) / (cell + GAP) - 0.001).ceil().clamp(1.0, 250.0)) as u8
}

/// What a card can be resized to: its smallest and biggest.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Limits {
    pub min: Cells,
    pub max: Cells,
}

impl Limits {
    /// `size` brought inside the limits, and no wider than the panel (`cols`).
    pub fn clamp(self, size: Cells, cols: u8) -> Cells {
        let wide = self.max.0.min(cols.max(1)).max(1);
        (size.0.clamp(self.min.0.min(wide), wide), size.1.clamp(self.min.1, self.max.1))
    }
}

/// Where each card goes in a panel `cols` cells wide: its (column, row),
/// first place it fits scanning rows from the top, so a short card slips into
/// the gap a taller one leaves. Cards wider than the panel are narrowed to it.
pub fn pack(sizes: &[Cells], cols: usize) -> Vec<(usize, usize)> {
    pack_around(sizes, &vec![None; sizes.len()], cols)
}

/// As `pack`, with some put at a (column, row) of their own first: each
/// that fits across and covers none of those before it stays there, and
/// the rest are packed around them (as CSS grid does with placed items).
pub fn pack_around(sizes: &[Cells], fixed: &[Option<(usize, usize)>], cols: usize) -> Vec<(usize, usize)> {
    let cols = cols.max(1);
    let mut taken: Vec<Vec<bool>> = Vec::new();
    let mut out: Vec<Option<(usize, usize)>> = vec![None; sizes.len()];
    let fits = |taken: &Vec<Vec<bool>>, (col, row): (usize, usize), w: usize, h: usize| {
        (row..row + h).all(|r| taken.get(r).is_none_or(|line| line[col..col + w].iter().all(|t| !t)))
    };
    let take = |taken: &mut Vec<Vec<bool>>, (col, row): (usize, usize), w: usize, h: usize| {
        while taken.len() < row + h {
            taken.push(vec![false; cols]);
        }
        for line in &mut taken[row..row + h] {
            for t in &mut line[col..col + w] {
                *t = true;
            }
        }
    };
    for (k, &(w, h)) in sizes.iter().enumerate() {
        let (w, h) = ((w.max(1) as usize).min(cols), h.max(1) as usize);
        if let Some(at) = fixed.get(k).copied().flatten().filter(|a| a.0 + w <= cols && a.1 < 64) {
            if fits(&taken, at, w, h) {
                take(&mut taken, at, w, h);
                out[k] = Some(at);
            }
        }
    }
    for (k, &(w, h)) in sizes.iter().enumerate() {
        if out[k].is_some() {
            continue;
        }
        let (w, h) = ((w.max(1) as usize).min(cols), h.max(1) as usize);
        let mut row = 0;
        let at = 'find: loop {
            for col in 0..=cols - w {
                if fits(&taken, (col, row), w, h) {
                    break 'find (col, row);
                }
            }
            row += 1;
        };
        take(&mut taken, at, w, h);
        out[k] = Some(at);
    }
    out.into_iter().map(|a| a.unwrap_or_default()).collect()
}

/// How many rows the placed cards use.
pub fn rows_used(sizes: &[Cells], places: &[(usize, usize)]) -> usize {
    sizes.iter().zip(places).map(|(s, p)| p.1 + s.1.max(1) as usize).max().unwrap_or(0)
}

/// "2x3" -> (2, 3).
pub fn parse_cells(text: &str) -> Option<Cells> {
    let (w, h) = text.trim().split_once(['x', 'X'])?;
    let (w, h) = (w.trim().parse::<u8>().ok()?, h.trim().parse::<u8>().ok()?);
    (w >= 1 && h >= 1 && w <= 12 && h <= 24).then_some((w, h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placed_cards_stay_and_the_rest_go_round() {
        // A 1x1 at the right of the first row; the others fill around it.
        let sizes = [(1, 1), (1, 1), (2, 1), (1, 1)];
        let at = pack_around(&sizes, &[None, Some((1, 0)), None, Some((1, 0))], 2);
        // The second keeps its cell; the fourth covers it, so it flows.
        assert_eq!(at, vec![(0, 0), (1, 0), (0, 1), (0, 2)]);
        // Too wide for where it asked: it flows too.
        assert_eq!(pack_around(&[(2, 1)], &[Some((1, 0))], 2), vec![(0, 0)]);
        assert_eq!(pack(&sizes, 2), vec![(0, 0), (1, 0), (0, 1), (0, 2)]);
    }

    #[test]
    fn two_cells_are_the_old_card_width() {
        assert_eq!(span(2, CELL_W), 330.0);
        assert_eq!(span(1, CELL_H), CELL_H);
    }

    #[test]
    fn edges_snap_to_whole_cells() {
        assert_eq!(cells_for(100.0, CELL_W), 1);
        assert_eq!(cells_for(250.0, CELL_W), 2);
        assert_eq!(cells_for(330.0, CELL_W), 2);
        assert_eq!(cells_for(span(3, CELL_H) + 20.0, CELL_H), 3);
        // Heights going the other way.
        for n in 1..=8u8 {
            assert_eq!(cells_for(span(n, CELL_H), CELL_H), n);
            assert_eq!(cells_fit(span(n, CELL_H), CELL_H), n);
            assert_eq!(cells_fit(span(n, CELL_H) + 1.0, CELL_H), n + 1);
        }
    }

    #[test]
    fn old_card_heights_round_up_to_cells() {
        assert_eq!(cells_fit(128.0, CELL_H), 2);
        assert_eq!(cells_fit(260.0, CELL_H), 4);
        assert_eq!(cells_fit(34.0 + 5.0 * 52.0 + 6.0, CELL_H), 5);
    }

    #[test]
    fn packing_fills_gaps_below_a_shorter_neighbour() {
        // Panel two cells wide: a 1x2, a 1x3 beside it, then a 1x1 that fits under the first.
        let sizes = [(1, 2), (1, 3), (1, 1), (2, 1)];
        let places = pack(&sizes, 2);
        assert_eq!(places, vec![(0, 0), (1, 0), (0, 2), (0, 3)]);
        assert_eq!(rows_used(&sizes, &places), 4);
    }

    #[test]
    fn a_wide_card_is_narrowed_to_the_panel() {
        let places = pack(&[(4, 2), (2, 1)], 2);
        assert_eq!(places, vec![(0, 0), (0, 2)]);
    }

    #[test]
    fn limits_keep_a_card_inside() {
        let l = Limits { min: (1, 1), max: (4, 6) };
        assert_eq!(l.clamp((9, 9), 4), (4, 6));
        assert_eq!(l.clamp((4, 2), 2), (2, 2));
        assert_eq!(l.clamp((0, 0), 2), (1, 1));
        let lists = Limits { min: (2, 1), max: (4, 8) };
        assert_eq!(lists.clamp((1, 3), 2), (2, 3));
    }

    #[test]
    fn sizes_parse() {
        assert_eq!(parse_cells("2x3"), Some((2, 3)));
        assert_eq!(parse_cells("auto"), None);
        assert_eq!(parse_cells("0x2"), None);
    }
}
