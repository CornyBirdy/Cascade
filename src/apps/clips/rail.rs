//! The gallery's timeline: a bar down its right side that scrolls it, with
//! what's where along it beside it (Today, Last week, November; the games or
//! the letters, when that's the order). Drag it, or press anywhere along it;
//! a bubble by the pointer says which day (or game, name or size) is there.

use super::super::Mouse;
use super::{aim, card_title, pick, sheet, Clips, CHIPS, TOP};
use crate::clips::{day_words, local_day, Item};
use crate::gfx::{Align, Fonts, Painter};
use crate::theme::Depth;

/// The room it takes at the gallery's right: with its words, and (in a
/// narrow window) only the bar.
const WIDE: f32 = 84.0;
const THIN: f32 = 18.0;
/// The least space from one word's middle to the next.
const APART: f32 = 18.0;
/// How near a word a press has to be to go right to it.
const NEAR: f32 = 8.0;
/// How far a press moves before it's a drag.
const SLIP: f32 = 3.0;

/// Somewhere along the gallery with a name.
#[derive(Clone, Debug, PartialEq)]
struct Stop {
    /// How far down the gallery it starts (pixels), and where that is on the bar.
    at: f32,
    y: f32,
    label: String,
    /// It's put on the bar before the others (a new year).
    first: bool,
    /// There's room for its word.
    shown: bool,
}

#[derive(Default)]
pub(super) struct Rail {
    stops: Vec<Stop>,
    /// The bar: its top and length, its handle's length, and how far the
    /// gallery scrolls (0: there's no bar).
    top: f32,
    len: f32,
    handle: f32,
    max: f32,
    /// The bar's middle, and the left edge of its words.
    x: f32,
    left: f32,
    held: Option<Held>,
    /// Where the pointer is on it.
    over: Option<f32>,
}

/// It's pressed: where on the handle, where it went down, and whether it's moved since.
struct Held {
    grab: f32,
    from: f32,
    moved: bool,
}

impl Rail {
    /// Where on the bar the handle's middle is with the gallery `at` pixels down.
    fn y_of(&self, at: f32) -> f32 {
        let part = if self.max > 0.0 { (at / self.max).clamp(0.0, 1.0) } else { 0.0 };
        self.top + self.handle / 2.0 + part * (self.len - self.handle)
    }

    /// How far down the gallery is with the handle's middle at `y`.
    fn at_of(&self, y: f32) -> f32 {
        ((y - self.top - self.handle / 2.0) / (self.len - self.handle).max(1.0)).clamp(0.0, 1.0) * self.max
    }

    /// Whether the handle's held (or the bar pressed).
    pub fn held(&self) -> bool {
        self.held.is_some()
    }

    /// Works out which stops' words have room: new years first, then the
    /// rest from the top.
    fn fit(&mut self) {
        let ys: Vec<f32> = self.stops.iter().map(|s| self.y_of(s.at)).collect();
        let mut taken: Vec<f32> = Vec::new();
        for first in [true, false] {
            for (s, &y) in self.stops.iter_mut().zip(&ys) {
                s.y = y;
                if s.first == first && taken.iter().all(|t| (t - y).abs() >= APART) {
                    s.shown = true;
                    taken.push(y);
                }
            }
        }
    }
}

/// The word by the bar for a heading of the grouping by time: shorter, and
/// a month's year only where it's another one than the last (`year`, first
/// today's). Whether it's a new year too.
fn short(title: &str, year: &mut String) -> (String, bool) {
    match title {
        "Earlier this week" => return ("This week".into(), false),
        "Earlier this month" => return ("This month".into(), false),
        _ => {}
    }
    let Some((month, y)) = title.split_once(' ').filter(|(_, y)| y.parse::<i32>().is_ok()) else {
        return (title.into(), false);
    };
    let month: String = month.chars().take(3).collect();
    if *year == y {
        return (month, false);
    }
    *year = y.into();
    (format!("{month} {y}"), true)
}

impl Clips {
    /// The room to leave at the gallery's right, in a window `w` wide.
    pub(super) fn rail_w(w: f32) -> f32 {
        if w >= 760.0 {
            WIDE
        } else {
            THIN
        }
    }

    /// Where the gallery's parts start, from its headings (`heads`: a group
    /// and how far down it is) or, with none, the cards themselves.
    fn rail_stops(&self, groups: &[pick::Group], heads: &[(usize, f32)], spots: &[(Item, usize, f32)]) -> Vec<Stop> {
        let today = crate::calendar::now().div_euclid(crate::ics::DAY);
        let stop = |at, label: String, first| Stop { at, y: 0.0, label, first, shown: false };
        let mut year = crate::ics::civil_from_days(today).0.to_string();
        if self.group == pick::GroupBy::Game {
            return heads.iter().map(|&(k, at)| stop(at, groups[k].title.clone(), false)).collect();
        }
        if self.group == pick::GroupBy::Time {
            let named = heads.iter().map(|&(k, at)| (at, short(&groups[k].title, &mut year)));
            return named.map(|(at, (label, first))| stop(at, label, first)).collect();
        }
        // Not grouped: where the day's part (or the name's letter) changes.
        let part = |i: Item| match self.sort {
            pick::SortBy::Newest | pick::SortBy::Oldest => crate::clips::time_frame(local_day(self.made(i)), today),
            pick::SortBy::Name => {
                let c = self.title_of(i).chars().next().unwrap_or(' ');
                if c.is_alphabetic() { c.to_uppercase().collect() } else { "#".into() }
            }
            pick::SortBy::Largest => String::new(),
        };
        let mut out = Vec::new();
        let mut rest = spots;
        while let Some(&(i, _, at)) = rest.first() {
            let title = part(i);
            // They're in order, so each part's are together.
            let n = rest.partition_point(|s| part(s.0) == title).max(1);
            if !title.is_empty() {
                let (label, first) = short(&title, &mut year);
                out.push(stop(at, label, first));
            }
            rest = &rest[n..];
        }
        out
    }

    fn title_of(&self, i: Item) -> String {
        let name = match i {
            Item::Clip(i) => self.clips[i].name(),
            Item::Shot(i) => self.shots[i].name(),
        };
        card_title(self.game_of(i), name)
    }

    /// What the bubble says of card `i`: its day, or what else they're in order of.
    fn rail_words(&self, i: Item) -> String {
        match self.sort {
            pick::SortBy::Newest | pick::SortBy::Oldest => {
                let today = crate::calendar::now().div_euclid(crate::ics::DAY);
                let day = day_words(local_day(self.made(i)), today);
                if self.group == pick::GroupBy::Game {
                    format!("{} \u{00B7} {day}", self.game_of(i))
                } else {
                    day
                }
            }
            pick::SortBy::Name => self.title_of(i),
            pick::SortBy::Largest => crate::appwin::size_text(match i {
                Item::Clip(i) => self.clips[i].bytes,
                Item::Shot(i) => self.shots[i].bytes,
            }),
        }
    }

    /// The bar, over the gallery's right side (the cards leave it room).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_rail(
        &mut self,
        p: &Painter,
        f: &Fonts,
        w: f32,
        h: f32,
        groups: &[pick::Group],
        heads: &[(usize, f32)],
        spots: &[(Item, usize, f32)],
    ) {
        if self.max_scroll <= 0.0 {
            // (Nothing to scroll: no bar.)
            self.rail = Rail::default();
            return;
        }
        let st = super::super::style();
        let (_, sy, _, sh) = sheet(w, h);
        let view = sh.max(1.0);
        let len = (sh - 24.0).max(40.0);
        let stops = self.rail_stops(groups, heads, spots);
        let wide = Self::rail_w(w) == WIDE;
        let r = &mut self.rail;
        (r.stops, r.top, r.len, r.max) = (stops, sy + 12.0, len, self.max_scroll);
        r.x = w - 23.0;
        r.left = w - 24.0 - if wide { WIDE - 8.0 } else { THIN - 4.0 };
        r.handle = (len * view / (view + self.max_scroll)).clamp(28.0, len * 0.7);
        r.fit();
        let r = &self.rail;
        let lit = r.over.is_some() || r.held();
        let g = self.anim.glow(super::GL_RAIL, lit as u32 as f32).min(1.0);
        let r = &self.rail;
        let bx = r.x;
        p.rrect(bx - 1.0, r.top, 2.0, r.len, 1.0, st.wash(0.08 + 0.06 * g));
        // Its words, the part in view brighter; a mark for one with no room.
        let here = r.stops.iter().rposition(|s| s.at <= self.scroll + 1.0).unwrap_or(0);
        for (k, s) in r.stops.iter().enumerate() {
            if wide && s.shown {
                let ink = if k == here { 0.95 } else { 0.5 + 0.15 * g };
                let right = bx - 12.0;
                p.text(&s.label, &f.small, r.left, s.y - 9.0, right - r.left, 18.0, Align::Right, st.ink(ink));
            }
            let mark = if s.shown { 0.45 } else { 0.25 };
            p.circle(bx, s.y, 2.0, st.ink(mark));
        }
        // The handle.
        let mid = r.y_of(self.scroll);
        let hw = 4.0 + 3.0 * g;
        let c = if r.held() { st.accent } else { st.ink(0.45 + 0.25 * g) };
        p.rrect(bx - hw / 2.0, mid - r.handle / 2.0, hw, r.handle, hw / 2.0, c);
        // What's where the pointer is.
        let Some(y) = r.over.filter(|_| g > 0.01) else { return };
        let y = y.clamp(r.top, r.top + r.len);
        let words = match r.stops.iter().find(|s| !r.held() && s.shown && (s.y - y).abs() <= NEAR) {
            // (Its word's right there.)
            Some(_) if wide => return,
            Some(s) => s.label.clone(),
            None => {
                let at = if r.held() { self.scroll } else { r.at_of(y) };
                let n = spots.partition_point(|s| s.2 < at - 1.0).min(spots.len().saturating_sub(1));
                match spots.get(n) {
                    Some(s) => self.rail_words(s.0),
                    None => return,
                }
            }
        };
        let tw = p.measure(&words, &f.body).min(260.0);
        let (bw, bh) = (tw + 26.0, 32.0);
        let x = r.left - 10.0 - bw;
        let y = (y - bh / 2.0).clamp(sy + 6.0, (sy + sh - bh - 6.0).max(sy + 6.0));
        p.faded(g, x - 8.0, y - 8.0, bw + 16.0, bh + 24.0, || {
            let r = st.r(bh, 8.0);
            p.rrect(x, y, bw, bh, r, crate::theme::surfaces(st.dark).overlay);
            st.surface(p, x, y, bw, bh, r, Depth::Overlay);
            p.text(&words, &f.body, x + 13.0, y, tw + 2.0, bh - 1.0, Align::Left, st.ink(0.95));
        });
    }

    /// The pointer on the bar: pressed, dragged along or over it. None: not its business.
    pub(super) fn rail_mouse(&mut self, ev: Mouse, x: f32, y: f32) -> Option<bool> {
        if self.rail.max <= 0.0 || self.timeline_tab || self.shot.is_some() || self.menu_open() {
            self.rail.held = None;
            return self.rail.over.take().map(|_| true);
        }
        let r = &self.rail;
        let on = x >= r.left && (TOP + CHIPS..=r.top + r.len + 12.0).contains(&y);
        match ev {
            Mouse::Down if on => {
                let mid = r.y_of(self.scroll);
                let on_handle = (y - mid).abs() <= r.handle / 2.0 && x >= r.x - 12.0;
                let word = r.stops.iter().find(|s| s.shown && (s.y - y).abs() <= NEAR).map(|s| s.at.min(r.max));
                let to = if on_handle { None } else { Some(word.unwrap_or_else(|| r.at_of(y))) };
                self.rail.held = Some(Held { grab: if on_handle { y - mid } else { 0.0 }, from: y, moved: false });
                self.rail.over = Some(y);
                if let Some(to) = to {
                    self.rail_go(to);
                }
                Some(true)
            }
            Mouse::Move if r.held() => {
                let Some(held) = &mut self.rail.held else { return None };
                held.moved |= (y - held.from).abs() > SLIP;
                let (moved, grab) = (held.moved, held.grab);
                self.rail.over = Some(y);
                if moved {
                    let to = self.rail.at_of(y - grab);
                    self.anim.scroll.snap(to);
                    self.anim.quick = true;
                }
                Some(true)
            }
            Mouse::Up if self.rail.held.take().is_some() => {
                self.rail.over = on.then_some(y);
                Some(true)
            }
            Mouse::Move => {
                let was = std::mem::replace(&mut self.rail.over, on.then_some(y));
                (on || was.is_some()).then_some(true)
            }
            _ => None,
        }
    }

    /// The gallery goes to `to`: it glides there if it's near, or it's
    /// there at once (the cards on the way aren't worth reading).
    fn rail_go(&mut self, to: f32) {
        let far = (to - self.scroll).abs() > 3.0 * self.rail.len;
        if far {
            self.anim.scroll.snap(to);
            self.anim.quick = true;
        } else {
            aim(&mut self.anim.scroll, to, self.anim.motion);
        }
    }

    /// The pointer left the window. True: the bar was lit.
    pub(super) fn rail_left(&mut self) -> bool {
        !self.rail.held() && self.rail.over.take().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rail(stops: &[(f32, bool)]) -> Rail {
        let stops = stops.iter().map(|&(at, first)| Stop { at, y: 0.0, label: String::new(), first, shown: false });
        Rail { stops: stops.collect(), top: 100.0, len: 600.0, handle: 40.0, max: 9000.0, ..Default::default() }
    }

    #[test]
    fn the_handle_goes_where_the_pointer_is_and_back() {
        let r = rail(&[]);
        assert_eq!((r.y_of(0.0), r.y_of(9000.0)), (120.0, 680.0));
        for at in [0.0, 1234.0, 9000.0] {
            assert!((r.at_of(r.y_of(at)) - at).abs() < 0.1);
        }
        assert_eq!((r.at_of(0.0), r.at_of(5000.0)), (0.0, 9000.0));
    }

    #[test]
    fn words_that_would_touch_are_left_out_but_not_a_new_year() {
        // The second is a hair under the first; the fourth is a new year just under the third.
        let mut r = rail(&[(0.0, false), (100.0, false), (4000.0, false), (4100.0, true), (8000.0, false)]);
        r.fit();
        let shown: Vec<bool> = r.stops.iter().map(|s| s.shown).collect();
        assert_eq!(shown, [true, false, false, true, true]);
    }

    #[test]
    fn a_month_says_its_year_only_when_it_changes() {
        let mut year = "2026".to_string();
        let titles = ["Today", "Earlier this month", "November 2026", "December 2025", "May 2025", "June 2024"];
        let said: Vec<(String, bool)> = titles.iter().map(|t| short(t, &mut year)).collect();
        let want = [
            ("Today", false),
            ("This month", false),
            ("Nov", false),
            ("Dec 2025", true),
            ("May", false),
            ("Jun 2024", true),
        ];
        assert_eq!(said, want.map(|(l, f)| (l.to_string(), f)));
    }
}
