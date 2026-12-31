//! Where the desktop's icons go, worked out without touching Windows (see
//! `deskicons`, which draws them). Everything's in the icons' window's
//! logical units.
//!
//! Each icon has a place of its own, kept as the screen it's on and how far it
//! is from that screen's corner. So it stays put when another icon goes, when
//! the taskbar moves and when the resolution changes for a while (a game), and
//! an icon on a screen that's unplugged waits on the main one until it's back.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub const CELL_W: f32 = 80.0;
pub const CELL_H: f32 = 90.0;
pub const MARGIN: f32 = 6.0;

pub type Pt = (f32, f32);

/// A screen's free area (without its taskbar).
#[derive(Clone, Debug, PartialEq)]
pub struct Area {
    /// Which screen: Windows' name for the monitor.
    pub key: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// An icon's place: its screen, and how far from the corner of its free area.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Spot {
    pub screen: String,
    pub x: f32,
    pub y: f32,
}

/// The places kept, by the icon's path in lower case.
pub type Spots = HashMap<String, Spot>;

/// Where an icon would like to be.
pub enum Want<'a> {
    /// Its kept place.
    Kept(&'a Spot),
    /// Here, or the nearest free cell (a file dropped there).
    At(Pt),
    /// Anywhere: the first free cell.
    Any,
}

/// Where an icon ended up, and whether that's its place from now on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placed {
    pub at: Pt,
    pub keep: bool,
}

fn overlap(a: Pt, b: Pt) -> bool {
    (a.0 - b.0).abs() < CELL_W - 1.0 && (a.1 - b.1).abs() < CELL_H - 1.0
}

fn far(a: Pt, b: Pt) -> f32 {
    (a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)
}

impl Area {
    /// Its cells, down each column from the left.
    fn cells(&self) -> impl Iterator<Item = Pt> + '_ {
        let count = |len: f32, cell: f32| (((len - 2.0 * MARGIN) / cell).floor() as usize).max(1);
        let (cols, rows) = (count(self.w, CELL_W), count(self.h, CELL_H));
        (0..cols * rows)
            .map(move |i| (self.x + MARGIN + (i / rows) as f32 * CELL_W, self.y + MARGIN + (i % rows) as f32 * CELL_H))
    }

    fn nearest(&self, want: Pt, taken: &[Pt]) -> Option<Pt> {
        self.cells()
            .filter(|c| !taken.iter().any(|t| overlap(*c, *t)))
            .min_by(|a, b| far(*a, want).total_cmp(&far(*b, want)))
    }

    fn clamp(&self, p: Pt) -> Pt {
        (p.0.min(self.x + self.w - CELL_W).max(self.x), p.1.min(self.y + self.h - CELL_H).max(self.y))
    }

    /// How far a point is outside it (0 inside).
    fn outside(&self, p: Pt) -> f32 {
        let near = (p.0.clamp(self.x, self.x + self.w.max(0.0)), p.1.clamp(self.y, self.y + self.h.max(0.0)));
        far(p, near)
    }
}

/// The screen an icon at `p` is on: where its middle is, or the nearest.
fn home(areas: &[Area], p: Pt) -> Option<&Area> {
    let mid = (p.0 + CELL_W / 2.0, p.1 + CELL_H / 2.0);
    areas.iter().min_by(|a, b| a.outside(mid).total_cmp(&b.outside(mid)))
}

/// The free cell nearest `want`, on its own screen if there's one there.
fn free_near(areas: &[Area], want: Pt, taken: &[Pt]) -> Option<Pt> {
    let home = home(areas, want)?;
    home.nearest(want, taken).or_else(|| areas.iter().find_map(|a| a.nearest(want, taken)))
}

/// Where an icon let go at `want` goes: right there, or (`align`) the nearest
/// free cell. Always wholly on a screen.
pub fn settle(areas: &[Area], want: Pt, taken: &[Pt], align: bool) -> Pt {
    let Some(home) = home(areas, want) else { return want };
    if !align {
        return home.clamp(want);
    }
    // (With every cell of every screen taken, on top of another.)
    free_near(areas, want, taken).or_else(|| home.nearest(want, &[])).unwrap_or(want)
}

/// The first free cell, down the main screen's columns and then the others'.
fn first_free(areas: &[Area], taken: &[Pt]) -> Pt {
    areas
        .iter()
        .find_map(|a| a.cells().find(|c| !taken.iter().any(|t| overlap(*c, *t))))
        .or_else(|| areas.first().and_then(|a| a.cells().last()))
        .unwrap_or((0.0, 0.0))
}

/// The place to keep for an icon at `p`.
pub fn spot(areas: &[Area], p: Pt) -> Option<Spot> {
    home(areas, p).map(|a| Spot { screen: a.key.clone(), x: p.0 - a.x, y: p.1 - a.y })
}

/// A monitor's model and connector, out of Windows' name for it
/// (`\\?\DISPLAY#GSM5B09#5&1a2b&0&UID4352#{...}`). The part between them can
/// change with a graphics driver update.
fn model(key: &str) -> Option<(&str, &str)> {
    let mut parts = key.split('#').skip(1);
    let (model, instance) = (parts.next()?, parts.next()?);
    Some((model, instance.rsplit('&').next()?))
}

/// The screen a kept place is on, if it's plugged in.
fn screen<'a>(areas: &'a [Area], key: &str) -> Option<&'a Area> {
    areas.iter().find(|a| a.key == key).or_else(|| {
        let m = model(key)?;
        areas
            .iter()
            .find(|a| model(&a.key) == Some(m))
            .or_else(|| areas.iter().find(|a| model(&a.key).is_some_and(|n| n.0 == m.0)))
    })
}

/// Every icon in columns, in order, with no gaps (Auto arrange icons).
pub fn flow(areas: &[Area], n: usize) -> Vec<Pt> {
    let mut out: Vec<Pt> = areas.iter().flat_map(|a| a.cells()).take(n).collect();
    let last = out.last().copied().unwrap_or_default();
    out.resize(n, last);
    out
}

/// Where every icon goes. Those with a place get it before new ones look for
/// a free cell. The main screen is the first of `areas`.
pub fn layout(areas: &[Area], wants: &[Want], align: bool) -> Vec<Placed> {
    let mut out = vec![Placed { at: (0.0, 0.0), keep: false }; wants.len()];
    let mut taken: Vec<Pt> = Vec::with_capacity(wants.len());
    let mut put = |i: usize, at: Pt, keep: bool, taken: &mut Vec<Pt>| {
        out[i] = Placed { at, keep };
        taken.push(at);
    };
    let mut away = Vec::new();
    for (i, w) in wants.iter().enumerate() {
        if let Want::Kept(s) = w {
            match screen(areas, &s.screen) {
                Some(a) => {
                    // (Brought onto the screen first, so a screen that's smaller for now doesn't hand it to the next.)
                    let want = a.clamp((a.x + s.x, a.y + s.y));
                    let at = settle(areas, want, &taken, align);
                    put(i, at, false, &mut taken);
                }
                None => away.push(i),
            }
        }
    }
    for (i, w) in wants.iter().enumerate() {
        if let Want::At(p) = w {
            let at = free_near(areas, *p, &taken).unwrap_or(*p);
            put(i, at, true, &mut taken);
        }
    }
    for (i, w) in wants.iter().enumerate() {
        if let Want::Any = w {
            let at = first_free(areas, &taken);
            put(i, at, true, &mut taken);
        }
    }
    // Their screen isn't there: a free cell for now, and their place is kept for when it is.
    for i in away {
        let at = first_free(areas, &taken);
        put(i, at, false, &mut taken);
    }
    out
}

/// Keeps `spot` for `path`. A place left behind by an icon that's gone
/// (`here` says which are still there) is given up to it.
pub fn keep(spots: &mut Spots, path: String, spot: Spot, here: impl Fn(&str) -> bool) {
    spots.retain(|p, s| here(p) || s.screen != spot.screen || !overlap((s.x, s.y), (spot.x, spot.y)));
    spots.insert(path, spot);
}

/// The icon the arrow key pointing `(dx, dy)` goes to from icon `from`: the
/// nearest that way, where being off to the side counts as further.
pub fn toward(at: &[Pt], from: usize, dx: f32, dy: f32) -> Option<usize> {
    let o = *at.get(from)?;
    let score = |p: &Pt| {
        let (x, y) = (p.0 - o.0, p.1 - o.1);
        let (ahead, aside) = (x * dx + y * dy, (x * dy - y * dx).abs());
        (ahead > 1.0 && aside <= ahead * 2.0).then_some(ahead + aside * 3.0)
    };
    at.iter().enumerate().filter_map(|(i, p)| Some((i, score(p)?))).min_by(|a, b| a.1.total_cmp(&b.1)).map(|(i, _)| i)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIN: &str = r"\\?\DISPLAY#GSM5B09#5&1a2b&0&UID4352#{e6f0}";

    fn area(key: &str, x: f32, w: f32, h: f32) -> Area {
        Area { key: key.into(), x, y: 0.0, w, h }
    }

    /// Two screens side by side: 3 rows by 10 columns, and 2 by 5.
    fn two() -> Vec<Area> {
        vec![area(MAIN, 0.0, 820.0, 290.0), area("B", 820.0, 420.0, 200.0)]
    }

    fn cell(c: usize, r: usize) -> Pt {
        (MARGIN + c as f32 * CELL_W, MARGIN + r as f32 * CELL_H)
    }

    fn ats(p: &[Placed]) -> Vec<Pt> {
        p.iter().map(|p| p.at).collect()
    }

    #[test]
    fn new_icons_fill_the_columns_and_stay() {
        let p = layout(&two(), &[Want::Any, Want::Any, Want::Any, Want::Any], true);
        assert_eq!(ats(&p), [cell(0, 0), cell(0, 1), cell(0, 2), cell(1, 0)]);
        assert!(p.iter().all(|p| p.keep));
        assert_eq!(ats(&p), flow(&two(), 4));
    }

    #[test]
    fn a_gap_stays_until_something_new_comes() {
        let a = two();
        let (s0, s2) = (spot(&a, cell(0, 0)).unwrap(), spot(&a, cell(0, 2)).unwrap());
        let p = layout(&a, &[Want::Kept(&s0), Want::Kept(&s2)], true);
        assert_eq!(ats(&p), [cell(0, 0), cell(0, 2)]);
        let p = layout(&a, &[Want::Any, Want::Kept(&s0), Want::Kept(&s2)], true);
        assert_eq!(p[0], Placed { at: cell(0, 1), keep: true });
        assert!(!p[1].keep);
    }

    #[test]
    fn dropped_on_the_grid_or_right_there() {
        let a = two();
        assert_eq!(settle(&a, (400.0, 110.0), &[], true), cell(5, 1));
        assert_eq!(settle(&a, (400.0, 110.0), &[], false), (400.0, 110.0));
        // The cell's taken: one next to it.
        let next = settle(&a, (400.0, 110.0), &[cell(5, 1)], true);
        assert!(!overlap(next, cell(5, 1)) && far(next, cell(5, 1)).sqrt() <= CELL_H);
        // On the other screen, and never off the edge or half on two.
        let other = settle(&a, (1000.0, 50.0), &[], true);
        assert_eq!(spot(&a, other).unwrap().screen, "B");
        assert_eq!(settle(&a, (5000.0, -90.0), &[], false), (1240.0 - CELL_W, 0.0));
        assert_eq!(settle(&a, (790.0, 50.0), &[], false).0, 820.0);
    }

    #[test]
    fn a_file_dropped_on_an_icon_goes_beside_it() {
        let a = two();
        let s = spot(&a, cell(3, 1)).unwrap();
        for align in [true, false] {
            let p = layout(&a, &[Want::At(cell(3, 1)), Want::Kept(&s)], align);
            assert_eq!(p[1].at, cell(3, 1));
            assert!(!overlap(p[0].at, p[1].at) && p[0].keep);
        }
    }

    #[test]
    fn a_screen_that_comes_and_goes() {
        let a = two();
        let at = settle(&a, (1000.0, 50.0), &[], true);
        let s = spot(&a, at).unwrap();
        let p = layout(&a[..1], &[Want::Kept(&s), Want::Any], true);
        assert_eq!(p[1], Placed { at: cell(0, 0), keep: true });
        assert_eq!(p[0], Placed { at: cell(0, 1), keep: false });
        assert_eq!(layout(&a, &[Want::Kept(&s)], true)[0].at, at);
    }

    #[test]
    fn a_smaller_screen_for_a_while() {
        let s = spot(&two(), cell(9, 2)).unwrap();
        // (The other screen's at the same place in the window.)
        let small = [area(MAIN, 0.0, 420.0, 200.0), area("B", 420.0, 420.0, 200.0)];
        let p = layout(&small, &[Want::Kept(&s)], true)[0];
        assert_eq!(p, Placed { at: cell(4, 1), keep: false });
        assert_eq!(layout(&two(), &[Want::Kept(&s)], true)[0].at, cell(9, 2));
    }

    #[test]
    fn the_same_monitor_under_a_new_name() {
        let s = spot(&two(), cell(4, 1)).unwrap();
        let renamed = |key: &str| vec![area("A", 0.0, 420.0, 290.0), area(key, 420.0, 820.0, 290.0)];
        for key in [r"\\?\DISPLAY#GSM5B09#7&9f9f&0&UID4352#{e6f0}", r"\\?\DISPLAY#GSM5B09#7&9f9f&0&UID1#{e6f0}"] {
            let p = layout(&renamed(key), &[Want::Kept(&s)], true)[0].at;
            assert_eq!(p, (420.0 + cell(4, 1).0, cell(4, 1).1));
        }
        // Another monitor isn't it.
        let p = layout(&renamed(r"\\?\DISPLAY#DEL1234#7&9f9f&0&UID4352#{e6f0}"), &[Want::Kept(&s)], true)[0].at;
        assert_eq!(p, cell(0, 0));
    }

    #[test]
    fn more_icons_than_room() {
        let a = two();
        let n = a.iter().map(|a| a.cells().count()).sum::<usize>();
        let wants: Vec<Want> = (0..n + 5).map(|_| Want::Any).collect();
        let p = ats(&layout(&a, &wants, true));
        for i in 0..n {
            assert!(!p[..i].iter().any(|q| overlap(*q, p[i])));
        }
        assert_eq!(flow(&a, n + 5).len(), n + 5);
        assert_eq!(settle(&a, cell(2, 2), &p, true), cell(2, 2));
        assert!(layout(&[], &[Want::Any], true).len() == 1 && flow(&[], 2).len() == 2);
    }

    #[test]
    fn a_gone_icons_place_is_given_up() {
        let a = two();
        let mut spots = Spots::new();
        let at = |c, r| spot(&a, cell(c, r)).unwrap();
        keep(&mut spots, "gone".into(), at(1, 1), |_| true);
        keep(&mut spots, "gone too".into(), at(2, 1), |_| true);
        keep(&mut spots, "new".into(), at(1, 1), |p| p == "new");
        assert!(!spots.contains_key("gone") && spots.contains_key("gone too"));
        assert_eq!(spots["new"], at(1, 1));
    }

    #[test]
    fn arrows_go_to_the_nearest_that_way() {
        let at = [cell(0, 0), cell(0, 1), cell(1, 0), cell(5, 1)];
        assert_eq!(toward(&at, 0, 0.0, 1.0), Some(1));
        assert_eq!(toward(&at, 0, 1.0, 0.0), Some(2));
        // One just off to the side beats one far along the row, but not one right beside it.
        assert_eq!(toward(&at, 1, 1.0, 0.0), Some(2));
        assert_eq!(toward(&[cell(0, 1), cell(1, 0), cell(2, 1)], 0, 1.0, 0.0), Some(2));
        assert_eq!(toward(&at, 0, -1.0, 0.0), None);
        assert_eq!(toward(&at, 9, 1.0, 0.0), None);
    }
}
