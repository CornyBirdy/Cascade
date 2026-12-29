//! The widgets panel's cards from packages (see `packages::cards`): one
//! drawing for all of them, filled with what each package sent, so a
//! GitHub card and a Stripe card are the same kind of thing as the panel's
//! own. A card is `Card::Pkg(n)`, `n` naming a package's widget in a table
//! kept here for the life of the process (cards are small `Copy` values all
//! over the panel, and package widgets come and go with their packages).
//! Its name in `widgets_panel` and `widgets_style` is "<package>.<widget>".

use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use super::grid::Limits;
use super::{Card, Ctx, Sz, Target, Widgets, GREEN, ORANGE};
use crate::gfx::{Align, Color, Fonts, Painter};
use crate::packages::cards::{self, Row};

const RED: Color = Color(1.0, 0.46, 0.42, 1.0);
const HEAD: f32 = 34.0;
/// A row with a line under it, and one without.
const ROW: f32 = 38.0;
const ROW_FLAT: f32 = 28.0;
/// The big figure, its line under it, and the little graph.
const FIGURE: f32 = 40.0;
const SUB: f32 = 18.0;
const SPARK: f32 = 30.0;
/// Rows an unsized card lists at once.
const ROWS_MAX: usize = 5;

/// A package widget the panel knows, by its place in `SLOTS`.
#[derive(Clone)]
pub(super) struct Slot {
    pub pkg: String,
    pub widget: String,
    /// "<package>.<widget>", and what the Add widget sheet calls it.
    pub name: &'static str,
    pub title: &'static str,
    pub desc: &'static str,
    pub glyph: u32,
    pub limits: Limits,
}

static SLOTS: Mutex<Vec<Slot>> = Mutex::new(Vec::new());

fn leak(s: &str) -> &'static str {
    Box::leak(s.to_string().into_boxed_str())
}

/// The card for package `pkg`'s widget `w` (made the first time it's asked for).
fn slot_of(pkg: &str, w: &crate::packages::Widget) -> Card {
    let mut slots = SLOTS.lock().unwrap_or_else(|e| e.into_inner());
    let limits = limits_of(w);
    let glyph = crate::packages::glyph(&w.icon);
    if let Some(i) = slots.iter().position(|s| s.pkg == pkg && s.widget == w.id) {
        // An update may have renamed it: the new name, leaked only when it changed.
        let s = &mut slots[i];
        if s.title != w.name {
            s.title = leak(&w.name);
        }
        if s.desc != w.description {
            s.desc = leak(&w.description);
        }
        s.glyph = glyph;
        s.limits = limits;
        return Card::Pkg(i as u16);
    }
    slots.push(Slot {
        pkg: pkg.to_string(),
        widget: w.id.clone(),
        name: leak(&format!("{pkg}.{}", w.id)),
        title: leak(&w.name),
        desc: leak(&w.description),
        glyph,
        limits,
    });
    Card::Pkg((slots.len() - 1) as u16)
}

pub(super) fn slot(n: u16) -> Option<Slot> {
    SLOTS.lock().unwrap_or_else(|e| e.into_inner()).get(n as usize).cloned()
}

/// What a widget can be resized to: its manifest's, kept to the panel's
/// (two cells wide and one tall at the least, unless it says less).
fn limits_of(w: &crate::packages::Widget) -> Limits {
    let min = w.min.map_or((2, 1), |[a, b]| (a.clamp(1, 4), b.clamp(1, 9)));
    let max = w.max.map_or((4, 6), |[a, b]| (a.clamp(min.0, 4), b.clamp(min.1, 9)));
    Limits { min, max }
}

/// Every package widget that can go on the panel now (packages on and running).
pub(super) fn installed() -> Vec<Card> {
    crate::packages::widgets().iter().map(|(pkg, w)| slot_of(pkg, w)).collect()
}

/// "<package>.<widget>" as a card, if that package is on and has it.
pub(super) fn by_name(name: &str) -> Option<Card> {
    let (pkg, widget) = name.split_once('.')?;
    crate::packages::widgets().iter().find(|(p, w)| p == pkg && w.id == widget).map(|(p, w)| slot_of(p, w))
}

/// Every package widget for Settings' board: (name, label, glyph).
pub fn board_items() -> Vec<(&'static str, &'static str, u32)> {
    installed()
        .into_iter()
        .filter_map(|c| match c {
            Card::Pkg(n) => slot(n).map(|s| (s.name, s.title, s.glyph)),
            _ => None,
        })
        .collect()
}

fn data<'a>(ctx: &'a Ctx, s: &Slot) -> Option<&'a cards::Card> {
    ctx.pkgs.get(&(s.pkg.clone(), s.widget.clone()))
}

fn tone(t: &str) -> Option<Color> {
    match t {
        "good" => Some(GREEN),
        "bad" => Some(RED),
        "warn" => Some(ORANGE),
        _ => None,
    }
}

fn row_h(rows: &[Row]) -> f32 {
    if rows.iter().any(|r| !r.sub.is_empty()) {
        ROW
    } else {
        ROW_FLAT
    }
}

/// How tall an unsized package card is, for what it has to show.
pub(super) fn height(ctx: &Ctx, n: u16) -> f32 {
    let Some(s) = slot(n) else { return HEAD + 56.0 };
    let Some(c) = data(ctx, &s) else { return HEAD + 56.0 };
    if !c.error.is_empty() || (c.is_blank() && c.rows.is_empty()) {
        return HEAD + if c.setup { 84.0 } else { 56.0 };
    }
    let mut h = HEAD;
    if !c.value.is_empty() {
        h += FIGURE + if c.sub.is_empty() { 0.0 } else { SUB };
    }
    if c.spark.len() >= 2 {
        h += SPARK + 6.0;
    }
    h += c.rows.len().min(ROWS_MAX) as f32 * row_h(&c.rows);
    h + 8.0
}

/// "2 min ago" for a time in seconds since 1970 (nothing when not given).
fn ago(secs: u64) -> String {
    if secs == 0 {
        return String::new();
    }
    let t = UNIX_EPOCH + std::time::Duration::from_secs(secs);
    if t > SystemTime::now() {
        return "just now".into();
    }
    crate::panelinfo::ago(t)
}

/// A small line graph of `v` filling the box.
fn sparkline(p: &Painter, v: &[f32], x: f32, y: f32, w: f32, h: f32, c: Color) {
    let (lo, hi) = v.iter().fold((f32::MAX, f32::MIN), |(a, b), &x| (a.min(x), b.max(x)));
    let span = (hi - lo).max(f32::EPSILON);
    let step = w / (v.len() - 1) as f32;
    let pts: Vec<(f32, f32)> =
        v.iter().enumerate().map(|(i, &val)| (x + i as f32 * step, y + h - (val - lo) / span * h)).collect();
    let mut area = Vec::with_capacity(pts.len() + 2);
    area.push((x, y + h));
    area.extend_from_slice(&pts);
    area.push((x + w, y + h));
    p.polygon(&area, c.alpha(0.16));
    for seg in pts.windows(2) {
        p.line(seg[0].0, seg[0].1, seg[1].0, seg[1].1, c, 1.4);
    }
}

impl Widgets {
    /// A package's card: its title (and count, and when it was read), then
    /// its figure, graph and rows, as many as fit. One row tall it's only
    /// the figure, or the first row. Until the package has sent it, it says
    /// so; a problem shows instead of the rest, with Set up when the
    /// package's settings fix it.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn pkg_card(&mut self, p: &Painter, f: &Fonts, ctx: &Ctx, card: Card, x: f32, y: f32, s: Sz) {
        let Card::Pkg(n) = card else { return };
        let Some(slot) = slot(n) else { return };
        let c = data(ctx, &slot);
        let (wd, h) = (s.w, s.h);
        let short = s.short();
        let white = Color::white(0.92);
        // The title row: its glyph and name (opening the card's link), its
        // count, and on the right when it was read and a refresh button.
        let head = if short { 0.0 } else { HEAD };
        if !short {
            let title = c.map(|c| c.title.as_str()).filter(|t| !t.is_empty()).unwrap_or(slot.title);
            let link = c.is_some_and(|c| !c.link.is_empty());
            let lit = link && self.hovered == Some(Target::PkgHead(card));
            p.glyph_at(slot.glyph, x + 22.0, y + 19.0, 15.0, Color::white(if lit { 1.0 } else { 0.75 }));
            let tw = p.measure(title, &f.label).min(wd - 110.0).max(20.0);
            p.text(
                title,
                &f.label,
                x + 36.0,
                y + 6.0,
                tw + 4.0,
                26.0,
                Align::Left,
                Color::white(if lit { 1.0 } else { 0.9 }),
            );
            if link {
                self.hits.push((Target::PkgHead(card), x + 8.0, y + 4.0, tw + 36.0, 28.0));
            }
            if let Some(b) = c.map(|c| c.badge.as_str()).filter(|b| !b.is_empty()) {
                let bw = p.measure(b, &f.small) + 12.0;
                let bx = x + 40.0 + tw;
                p.rrect(bx, y + 11.0, bw, 16.0, 8.0, crate::theme::accent().alpha(0.85));
                p.text(b, &f.small, bx, y + 11.0, bw, 16.0, Align::Center, Color::white(0.97));
            }
            let rt = Target::PkgRefresh(card);
            let (rx, ry) = (x + wd - 22.0, y + 19.0);
            if self.hovered == Some(rt) {
                p.circle(rx, ry, 12.0, Color::white(0.10));
            }
            p.glyph_at(0xE72C, rx, ry, 12.0, Color::white(0.6));
            self.hits.push((rt, rx - 13.0, ry - 13.0, 26.0, 26.0));
            let when = c.map(|c| ago(c.updated)).unwrap_or_default();
            if !when.is_empty() && !s.narrow() {
                p.text(&when, &f.small, x + wd - 150.0, y + 6.0, 112.0, 26.0, Align::Right, Color::white(0.4));
            }
        }
        let body = (x, y + head, wd, h - head);
        let Some(c) = c else {
            let msg = format!("Waiting for {}\u{2026}", slot.title);
            p.text(
                &msg,
                &f.small,
                body.0 + 12.0,
                body.1,
                body.2 - 24.0,
                body.3.min(56.0),
                Align::Center,
                Color::white(0.5),
            );
            return;
        };
        if !c.error.is_empty() {
            self.pkg_problem(p, f, card, c, body, short);
            return;
        }
        if short {
            self.pkg_short(p, f, card, c, &slot, x, y, wd, h);
            return;
        }
        let mut cy = body.1;
        let bottom = y + h - 6.0;
        if !c.value.is_empty() {
            let font = if s.narrow() { &f.title } else { &f.big };
            let vw = p.measure(&c.value, font).min(wd - 28.0);
            p.text(&c.value, font, x + 14.0, cy, vw + 6.0, FIGURE, Align::Left, white);
            if !c.delta.is_empty() {
                let col = tone(&c.tone).unwrap_or(Color::white(0.6));
                let dx = x + 20.0 + vw;
                p.text(&c.delta, &f.num, dx, cy + 4.0, (x + wd - 14.0 - dx).max(0.0), FIGURE - 4.0, Align::Left, col);
            }
            cy += FIGURE;
            if !c.sub.is_empty() {
                p.text(&c.sub, &f.small, x + 14.0, cy - 4.0, wd - 28.0, SUB, Align::Left, Color::white(0.55));
                cy += SUB;
            }
        }
        if c.spark.len() >= 2 && cy + SPARK <= bottom {
            let col = tone(&c.tone).unwrap_or(crate::theme::accent());
            sparkline(p, &c.spark, x + 14.0, cy + 2.0, wd - 28.0, SPARK - 4.0, col);
            cy += SPARK + 6.0;
        }
        if c.rows.is_empty() {
            if c.value.is_empty() && c.spark.len() < 2 {
                let msg = if c.empty.is_empty() { "Nothing here" } else { &c.empty };
                p.text(
                    msg,
                    &f.body,
                    x + 12.0,
                    cy,
                    wd - 24.0,
                    (bottom - cy).clamp(24.0, 56.0),
                    Align::Center,
                    Color::white(0.5),
                );
            }
            return;
        }
        let rh = row_h(&c.rows);
        let fit = (((bottom - cy) / rh).floor().max(0.0) as usize).min(c.rows.len());
        for (i, r) in c.rows.iter().take(fit).enumerate() {
            self.pkg_row(p, f, card, i, r, x, cy + i as f32 * rh, wd, rh);
        }
    }

    /// One line of a package's card: its glyph, text and line under it,
    /// and its value on the right; lit under the pointer when it opens something.
    #[allow(clippy::too_many_arguments)]
    fn pkg_row(&mut self, p: &Painter, f: &Fonts, card: Card, i: usize, r: &Row, x: f32, y: f32, wd: f32, rh: f32) {
        let t = Target::PkgRow(card, i as u8);
        let clickable = !r.url.is_empty() || !r.action.is_empty();
        if clickable && self.hovered == Some(t) {
            p.rrect(x + 6.0, y, wd - 12.0, rh - 2.0, 8.0, Color::white(0.07));
        }
        let mut tx = x + 14.0;
        if !r.icon.is_empty() {
            let col = tone(&r.tone).unwrap_or(Color::white(0.7));
            p.glyph_at(crate::packages::glyph(&r.icon), x + 24.0, y + (rh - 2.0) / 2.0, 14.0, col);
            tx = x + 40.0;
        }
        let vw = if r.value.is_empty() { 0.0 } else { (p.measure(&r.value, &f.num) + 4.0).min(wd * 0.4) };
        let right = x + wd - 14.0;
        let tw = (right - tx - vw - 8.0).max(20.0);
        if r.sub.is_empty() {
            p.text(&r.text, &f.body, tx, y, tw, rh - 2.0, Align::Left, Color::white(0.92));
        } else {
            p.text(&r.text, &f.label, tx, y + 4.0, tw, 16.0, Align::Left, Color::white(0.95));
            p.text(&r.sub, &f.small, tx, y + 20.0, tw, 14.0, Align::Left, Color::white(0.5));
        }
        if !r.value.is_empty() {
            let col = tone(&r.tone).unwrap_or(Color::white(0.7));
            p.text(&r.value, &f.num, right - vw, y, vw, rh - 2.0, Align::Right, col);
        }
        if clickable {
            self.hits.push((t, x + 6.0, y, wd - 12.0, rh - 2.0));
        }
    }

    /// A package card that's one row tall: its glyph and its figure (or
    /// first row, or count), the whole of it opening its link.
    #[allow(clippy::too_many_arguments)]
    fn pkg_short(
        &mut self,
        p: &Painter,
        f: &Fonts,
        card: Card,
        c: &cards::Card,
        slot: &Slot,
        x: f32,
        y: f32,
        wd: f32,
        h: f32,
    ) {
        p.glyph_at(slot.glyph, x + 24.0, y + h / 2.0, 16.0, Color::white(0.75));
        let tx = x + 44.0;
        let room = (wd - 44.0 - 12.0).max(10.0);
        let (main, side, col) = if !c.value.is_empty() {
            (c.value.clone(), c.delta.clone(), tone(&c.tone).unwrap_or(Color::white(0.6)))
        } else if let Some(r) = c.rows.first() {
            (r.text.clone(), r.value.clone(), tone(&r.tone).unwrap_or(Color::white(0.6)))
        } else {
            let title = if c.title.is_empty() { slot.title.to_string() } else { c.title.clone() };
            let msg = if c.empty.is_empty() { String::new() } else { c.empty.clone() };
            (title, if c.badge.is_empty() { msg } else { c.badge.clone() }, Color::white(0.6))
        };
        let sw = if side.is_empty() { 0.0 } else { (p.measure(&side, &f.num) + 4.0).min(room * 0.45) };
        p.text(&main, &f.title, tx, y, room - sw - 6.0, h, Align::Left, Color::white(0.94));
        if sw > 0.0 {
            p.text(&side, &f.num, tx + room - sw, y, sw, h, Align::Right, col);
        }
        if !c.link.is_empty() {
            self.hits.push((Target::PkgHead(card), x, y, wd, h));
        }
    }

    /// What went wrong, and Set up when the package's settings fix it.
    fn pkg_problem(
        &mut self,
        p: &Painter,
        f: &Fonts,
        card: Card,
        c: &cards::Card,
        body: (f32, f32, f32, f32),
        short: bool,
    ) {
        let (x, y, wd, h) = body;
        let fix = c.setup;
        let bw = 84.0;
        let tw = if fix { wd - 28.0 - bw - 8.0 } else { wd - 28.0 };
        if short {
            p.glyph_at(0xE783, x + 24.0, y + h / 2.0, 15.0, ORANGE);
            p.text(&c.error, &f.small, x + 44.0, y, tw - 30.0, h, Align::Left, Color::white(0.75));
        } else {
            let th = p.wrap_height(&c.error, &f.small, tw).min(h - 12.0).max(16.0);
            p.text_wrap(&c.error, &f.small, x + 14.0, y + 4.0, tw, th + 2.0, Color::white(0.75));
        }
        if fix {
            let t = Target::PkgSetup(card);
            let (bx, by) = (x + wd - 14.0 - bw, if short { y + (h - 26.0) / 2.0 } else { y + 4.0 });
            let lit = self.hovered == Some(t);
            p.rrect(bx, by, bw, 26.0, 13.0, crate::theme::accent().alpha(if lit { 1.0 } else { 0.85 }));
            p.text("Set up", &f.small, bx, by, bw, 26.0, Align::Center, Color::white(0.97));
            self.hits.push((t, bx, by, bw, 26.0));
        }
    }

    /// What a click on a package card's part asks for (Cascade's window
    /// looks up the row's page or action in the cards it keeps).
    pub(super) fn pkg_click(&self, t: Target) -> Option<super::Action> {
        let card = match t {
            Target::PkgRow(c, _) | Target::PkgHead(c) | Target::PkgSetup(c) | Target::PkgRefresh(c) => c,
            _ => return None,
        };
        let Card::Pkg(n) = card else { return None };
        let s = slot(n)?;
        Some(super::Action::Pkg(match t {
            Target::PkgSetup(_) => PkgClick::Settings(s.pkg),
            Target::PkgRefresh(_) => PkgClick::Refresh(s.pkg, s.widget),
            Target::PkgHead(_) => PkgClick::Link(s.pkg, s.widget),
            Target::PkgRow(_, i) => PkgClick::Row(s.pkg, s.widget, i as usize),
            _ => return None,
        }))
    }
}

/// A click on a package's card: (package, widget) and what was clicked.
#[derive(Clone, Debug, PartialEq)]
pub enum PkgClick {
    /// A row (by its place): its page, or its action told to the package.
    Row(String, String, usize),
    /// The title (or a one-row card): the card's link.
    Link(String, String),
    Refresh(String, String),
    Settings(String),
}

impl PkgClick {
    /// What to do about it, given the cards sent so far: a page to open,
    /// or a line for the package (and which), or its settings to open.
    pub fn resolve(&self, store: &cards::Store) -> Option<Resolved> {
        let card = |p: &String, w: &String| store.get(&(p.clone(), w.clone()));
        Some(match self {
            PkgClick::Settings(p) => Resolved::Settings(p.clone()),
            PkgClick::Refresh(p, w) => Resolved::Tell(p.clone(), format!("refresh {w}")),
            PkgClick::Link(p, w) => Resolved::Open(card(p, w)?.link.clone()).filter_empty()?,
            PkgClick::Row(p, w, i) => {
                let r = card(p, w)?.rows.get(*i)?;
                if !r.url.is_empty() {
                    Resolved::Open(r.url.clone())
                } else if !r.action.is_empty() {
                    Resolved::Tell(p.clone(), format!("click {w}\t{}", r.action))
                } else {
                    return None;
                }
            }
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Resolved {
    Open(String),
    Tell(String, String),
    Settings(String),
}

impl Resolved {
    fn filter_empty(self) -> Option<Self> {
        match &self {
            Resolved::Open(u) if u.is_empty() || !cards::safe_link(u) => None,
            _ => Some(self),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_from_manifest() {
        let w = |min, max| crate::packages::Widget { id: "a".into(), name: "A".into(), min, max, ..Default::default() };
        assert_eq!(limits_of(&w(None, None)), Limits { min: (2, 1), max: (4, 6) });
        assert_eq!(limits_of(&w(Some([1, 1]), Some([9, 20]))), Limits { min: (1, 1), max: (4, 9) });
        // A max under the min is lifted to it.
        assert_eq!(limits_of(&w(Some([3, 2]), Some([2, 1]))), Limits { min: (3, 2), max: (3, 2) });
    }

    #[test]
    fn clicks_resolve() {
        let mut store = cards::Store::new();
        let card = cards::Card::parse(
            r#"{"link":"https://x.test/","rows":[{"text":"a","url":"https://x.test/a"},{"text":"b","action":"go"},{"text":"c"}]}"#,
        )
        .unwrap();
        store.insert(("gh".into(), "prs".into()), card);
        let row = |i| PkgClick::Row("gh".into(), "prs".into(), i).resolve(&store);
        assert_eq!(row(0), Some(Resolved::Open("https://x.test/a".into())));
        assert_eq!(row(1), Some(Resolved::Tell("gh".into(), "click prs\tgo".into())));
        assert_eq!(row(2), None);
        assert_eq!(row(9), None);
        assert_eq!(
            PkgClick::Link("gh".into(), "prs".into()).resolve(&store),
            Some(Resolved::Open("https://x.test/".into()))
        );
        assert_eq!(PkgClick::Link("gh".into(), "none".into()).resolve(&store), None);
    }

    #[test]
    fn ago_reads_seconds() {
        assert_eq!(ago(0), "");
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
        assert_eq!(ago(now + 100), "just now");
        assert_eq!(ago(now - 180), "3 min ago");
    }
}
