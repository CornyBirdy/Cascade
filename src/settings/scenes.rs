//! Settings > Scenes (`Ctl::Scenes`): the scenes as cards (its switch: comes
//! on by itself; its button: on or off now), ready-made ones to start from,
//! and the editor a card opens: a name and picture, When, Do, and what
//! happens after. See `crate::scenes` for what runs them.
//!
//! The editor works on a copy, saved when it's left (Done, back, another
//! page or closing the window), so a half-made scene never runs. A new one
//! left as it was opened is only made by Done. Its menus
//! are in `scenepick`: they wait for an answer, so they run once this
//! window's handler has returned, and come back as `scene_picked`.

use std::time::Instant;

use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::WindowsAndMessaging::{SendMessageW, SetWindowTextW, ShowWindow, SW_HIDE};

use super::{draw_switch, ease, edit_text, scenepick, tree, Ctl, Hit, Settings, FADE_KNOB};
use crate::gfx::{Align, Color, Fonts, Painter};
use crate::scenes::model::{setting, templates, Do, Kind, Scene};
use crate::theme;

/// The key of the Scenes row, and of the name's text box.
pub(super) const ROW: &str = "scenes";
/// The text box for what's typed (a message, a web address).
pub(super) const WORDS: &str = "scene_words";

/// Something to press on the page.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum ScPart {
    New,
    /// A scene's card (opens it), its switch and its button.
    Card(usize),
    Auto(usize),
    Turn(usize),
    /// Adds one of the ready-made scenes.
    Offer(usize),
    Back,
    Done,
    Delete,
    Icon,
    /// All of the conditions, or any.
    Mode,
    WhenChip(usize, usize),
    WhenDrop(usize),
    WhenAdd,
    DoChip(usize, usize),
    DoSwitch(usize),
    DoDrop(usize),
    DoAdd,
    /// The switches at the bottom: by itself, put back, say so.
    Itself,
    Restore,
    Say,
}

/// A part of the page, top to bottom.
#[derive(Clone, Copy, PartialEq)]
enum Block {
    Intro,
    Card(usize),
    OfferLabel,
    Offer(usize),
    // The editor.
    Head,
    Name,
    WhenLabel,
    When(usize),
    WhenAdd,
    DoLabel,
    Do(usize),
    DoAdd,
    AfterLabel,
    Itself,
    Restore,
    Say,
}

impl Block {
    fn h(self) -> f32 {
        match self {
            Block::Intro => 72.0,
            Block::Card(_) => 84.0,
            Block::Offer(_) => 64.0,
            Block::Head => 44.0,
            Block::Name => 64.0,
            Block::OfferLabel | Block::WhenLabel | Block::DoLabel | Block::AfterLabel => 40.0,
            Block::When(_) | Block::Do(_) => 56.0,
            Block::WhenAdd | Block::DoAdd => 48.0,
            Block::Itself | Block::Restore | Block::Say => 64.0,
        }
    }

    /// Drawn as a card.
    fn card(self) -> bool {
        !matches!(self, Block::Head | Block::OfferLabel | Block::WhenLabel | Block::DoLabel | Block::AfterLabel)
    }
}

const GAP: f32 = 4.0;
/// Where a card's words start, after its picture.
const TEXT_X: f32 = 56.0;
const BTN_H: f32 = 32.0;
/// The box a message or address is typed in.
const WORDS_W: f32 = 280.0;
/// A value's button is at most this wide.
const CHIP_MOST: f32 = 240.0;
/// How long Delete waits for its second click (seconds).
const CONFIRM_S: u64 = 4;

/// How something to press is drawn.
#[derive(Clone, Copy, PartialEq)]
enum Look {
    Plain,
    Primary,
    /// A value, with a chevron: opens a menu.
    Chip,
    /// Only a glyph.
    Glyph(u32),
    /// The whole card, with a plus.
    Add,
    /// The whole card, drawn by its block.
    Card,
}

struct Button {
    part: ScPart,
    rect: (f32, f32, f32, f32),
    label: String,
    look: Look,
}

/// The scene being edited: a copy of it.
pub(super) struct Edit {
    pub s: Scene,
    /// Not among the scenes yet.
    fresh: bool,
}

/// The page's state, kept by the Settings window while it's open.
#[derive(Default)]
pub(super) struct ScUi {
    edit: Option<Edit>,
    /// The thing to do whose words are being typed.
    words: Option<usize>,
    /// Delete was clicked once.
    confirm: Option<Instant>,
    /// Where the list was scrolled when a scene was opened.
    scrolled: f32,
}

fn knob(part: ScPart) -> &'static str {
    match part {
        ScPart::Itself => "scene_itself",
        ScPart::Restore => "scene_restore",
        ScPart::Say => "scene_say",
        // One per card: the list's switches, then the things to do.
        ScPart::Auto(k) => numbered("scene_auto", k),
        ScPart::DoSwitch(k) => numbered("scene_do", k),
        _ => "scene_knob",
    }
}

/// `name` and a number, as a key that lives as long as the window's do.
fn numbered(name: &'static str, k: usize) -> &'static str {
    thread_local! {
        static KEYS: std::cell::RefCell<std::collections::HashMap<(&'static str, usize), &'static str>> = Default::default();
    }
    KEYS.with(|m| *m.borrow_mut().entry((name, k)).or_insert_with(|| Box::leak(format!("{name}{k}").into_boxed_str())))
}

/// Whether what `d` sets is on or off, for the ones shown as a switch.
fn switch_of(d: &Do) -> Option<bool> {
    match d {
        Do::Set { key, value } if matches!(setting(key)?.kind, Kind::Switch(..)) => Some(value == "true"),
        Do::Screen { on } => Some(*on),
        _ => None,
    }
}

/// The switch at the right of a card at (x, y), `w` by `h`.
fn switch_at(x: f32, y: f32, w: f32, h: f32, right: f32) -> (f32, f32) {
    (x + w - right - 40.0, y + (h - 20.0) / 2.0)
}

impl Settings {
    /// Whether a scene is open in the editor.
    fn sc_editing(&self) -> bool {
        self.sc.borrow().edit.is_some()
    }

    fn sc_blocks(&self) -> Vec<Block> {
        let ui = self.sc.borrow();
        let Some(e) = &ui.edit else {
            let list = crate::scenes::list();
            let mut out = vec![Block::Intro];
            out.extend((0..list.len()).map(Block::Card));
            let offers: Vec<Block> = templates()
                .iter()
                .enumerate()
                .filter(|(_, (t, _))| !list.iter().any(|s| s.name.eq_ignore_ascii_case(&t.name)))
                .map(|(k, _)| Block::Offer(k))
                .collect();
            if !offers.is_empty() {
                out.push(Block::OfferLabel);
                out.extend(offers);
            }
            return out;
        };
        let mut out = vec![Block::Head, Block::Name, Block::WhenLabel];
        out.extend((0..e.s.when.len()).map(Block::When));
        out.extend([Block::WhenAdd, Block::DoLabel]);
        out.extend((0..e.s.does.len()).map(Block::Do));
        out.extend([Block::DoAdd, Block::AfterLabel]);
        if !e.s.when.is_empty() {
            out.push(Block::Itself);
        }
        // A moment runs it once: there's no end to put things back at.
        if !e.s.when.iter().any(|w| w.moment()) && !e.s.slots().is_empty() {
            out.push(Block::Restore);
        }
        out.push(Block::Say);
        out
    }

    /// The Scenes row's height.
    pub(super) fn sc_height(&self) -> f32 {
        self.sc_blocks().iter().map(|b| b.h() + GAP).sum::<f32>() - GAP
    }

    fn sc_width(&self, text: &str) -> f32 {
        self.measure.as_ref().map_or(text.len() as f32 * 7.0, |m| m.width(text, &m.body)).ceil()
    }

    /// What there is to press on block `b` at (x, y), `w` wide (its switch
    /// aside, see `sc_switch`).
    fn sc_buttons(&self, b: Block, x: f32, y: f32, w: f32) -> Vec<Button> {
        let h = b.h();
        let mid = y + (h - BTN_H) / 2.0;
        let one = |part, rect, label: &str, look| Button { part, rect, label: label.to_string(), look };
        let ui = self.sc.borrow();
        let edit = ui.edit.as_ref().map(|e| &e.s);
        match b {
            Block::Intro => vec![one(ScPart::New, (x + w - 16.0 - 112.0, mid, 112.0, BTN_H), "New scene", Look::Primary)],
            Block::Card(k) => {
                let list = crate::scenes::list();
                let Some(s) = list.get(k) else { return Vec::new() };
                let on = crate::scenes::on_now().contains(&s.id);
                let label = match (on, s.once()) {
                    (true, _) => "Turn off",
                    (_, true) => "Run now",
                    _ => "Turn on",
                };
                // Left of the switch's place, whether it has one or not, so the buttons line up.
                let bx = x + w - 16.0 - 40.0 - 20.0 - 92.0;
                vec![
                    one(ScPart::Turn(k), (bx, mid, 92.0, BTN_H), label, if on { Look::Primary } else { Look::Plain }),
                    one(ScPart::Card(k), (x, y, w, h), "", Look::Card),
                ]
            }
            Block::Offer(k) => vec![one(ScPart::Offer(k), (x + w - 16.0 - 80.0, mid, 80.0, BTN_H), "Add", Look::Plain)],
            Block::Head => {
                let armed = ui.confirm.is_some_and(|t| t.elapsed().as_secs() < CONFIRM_S);
                vec![
                    one(ScPart::Back, (x, mid, 120.0, BTN_H), "All scenes", Look::Glyph(0xE72B)),
                    one(ScPart::Done, (x + w - 88.0, mid, 88.0, BTN_H), "Done", Look::Primary),
                    one(
                        ScPart::Delete,
                        (x + w - 88.0 - 8.0 - 88.0, mid, 88.0, BTN_H),
                        if armed { "Delete?" } else { "Delete" },
                        if armed { Look::Primary } else { Look::Plain },
                    ),
                ]
            }
            Block::Name => {
                let icon = edit.map_or(0, |s| s.icon);
                vec![one(ScPart::Icon, (x + 12.0, y + 12.0, 40.0, 40.0), "", Look::Glyph(icon))]
            }
            Block::WhenLabel => {
                let Some(s) = edit.filter(|s| s.when.len() > 1) else { return Vec::new() };
                let label = if s.any { "Any of these" } else { "All of these" };
                vec![one(ScPart::Mode, (x + w - 116.0, y + 7.0, 116.0, 28.0), label, Look::Plain)]
            }
            Block::When(k) => {
                let Some(c) = edit.and_then(|s| s.when.get(k)) else { return Vec::new() };
                let mut out = vec![one(
                    ScPart::WhenDrop(k),
                    (x + w - 12.0 - 32.0, mid, 32.0, BTN_H),
                    "",
                    Look::Glyph(0xE711),
                )];
                let chips = c.chips(crate::clockdata::windows_24h());
                self.sc_chips(&mut out, chips, |n| ScPart::WhenChip(k, n), x + w - 12.0 - 32.0 - 8.0, mid);
                out
            }
            Block::WhenAdd => vec![one(ScPart::WhenAdd, (x, y, w, h), "Add when it comes on", Look::Add)],
            Block::Do(k) => {
                let Some(d) = edit.and_then(|s| s.does.get(k)) else { return Vec::new() };
                let mut out =
                    vec![one(ScPart::DoDrop(k), (x + w - 12.0 - 32.0, mid, 32.0, BTN_H), "", Look::Glyph(0xE711))];
                if switch_of(d).is_none() && ui.words != Some(k) {
                    self.sc_chips(&mut out, d.chips(), |n| ScPart::DoChip(k, n), x + w - 12.0 - 32.0 - 8.0, mid);
                }
                out
            }
            Block::DoAdd => vec![one(ScPart::DoAdd, (x, y, w, h), "Add something to do", Look::Add)],
            _ => Vec::new(),
        }
    }

    /// Values as buttons, the last ending at `right`.
    fn sc_chips(&self, out: &mut Vec<Button>, chips: Vec<String>, part: impl Fn(usize) -> ScPart, right: f32, y: f32) {
        let mut rx = right;
        for (n, label) in chips.into_iter().enumerate().rev() {
            let cw = (self.sc_width(&label) + 42.0).clamp(64.0, CHIP_MOST);
            rx -= cw;
            out.push(Button { part: part(n), rect: (rx, y, cw, BTN_H), label, look: Look::Chip });
            rx -= 6.0;
        }
    }

    /// The switch on block `b`: what it is, whether it's on, and where.
    fn sc_switch(&self, b: Block, x: f32, y: f32, w: f32) -> Option<(ScPart, bool, (f32, f32))> {
        let h = b.h();
        let ui = self.sc.borrow();
        let edit = ui.edit.as_ref().map(|e| &e.s);
        let at = |right| switch_at(x, y, w, h, right);
        Some(match b {
            Block::Card(k) => {
                let list = crate::scenes::list();
                let s = list.get(k).filter(|s| !s.when.is_empty())?;
                (ScPart::Auto(k), s.auto, at(16.0))
            }
            Block::Do(k) => (ScPart::DoSwitch(k), switch_of(edit?.does.get(k)?)?, at(12.0 + 32.0 + 12.0)),
            Block::Itself => (ScPart::Itself, edit?.auto, at(16.0)),
            Block::Restore => (ScPart::Restore, edit?.restore, at(16.0)),
            Block::Say => (ScPart::Say, edit?.say, at(16.0)),
            _ => return None,
        })
    }

    /// Where the page's text box `key` is; None while it isn't shown.
    pub(super) fn sc_box(&self, i: usize, key: &str) -> Option<(f32, f32, f32, f32)> {
        let words = self.sc.borrow().words;
        let (x, mut y, w, _) = self.ctl_rect(i, &Ctl::Scenes);
        for b in self.sc_blocks() {
            match b {
                Block::Name if key == ROW => return Some((x + 64.0, y + 16.0, w - 64.0 - 16.0, BTN_H)),
                Block::Do(k) if key == WORDS && words == Some(k) => {
                    let bx = x + w - 12.0 - 32.0 - 8.0 - WORDS_W;
                    return Some((bx, y + (b.h() - BTN_H) / 2.0, WORDS_W, BTN_H));
                }
                _ => {}
            }
            y += b.h() + GAP;
        }
        None
    }

    /// Draws the Scenes page's cards in `area` (row `i`).
    pub(super) fn paint_scenes(&self, p: &Painter, f: &Fonts, i: usize, area: (f32, f32, f32, f32)) {
        let (x, w) = (area.0, area.2);
        let mut y = area.1;
        let white = Color::white(0.95);
        let dim = Color::white(0.6);
        let faint = Color::white(0.45);
        let accent = theme::accent();
        let list = crate::scenes::list();
        let on_now = crate::scenes::on_now();
        let h24 = crate::clockdata::windows_24h();
        let offers = templates();
        for b in self.sc_blocks() {
            let h = b.h();
            let buttons = self.sc_buttons(b, x, y, w);
            let switch = self.sc_switch(b, x, y, w);
            if b.card() {
                // A card that's a button lights up all over.
                let lit = buttons
                    .iter()
                    .filter(|n| matches!(n.look, Look::Card | Look::Add))
                    .map(|n| self.glow(Hit::Scene(i, n.part)))
                    .fold(0.0, f32::max);
                self.card(p, x, y, w, h, 6.0, lit);
                if !theme::layers() {
                    p.stroke_rrect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, 6.0, Color(0.0, 0.0, 0.0, 0.22), 1.0);
                }
            }
            // Room for words: up to the first thing on the right.
            let left = buttons
                .iter()
                .filter(|n| !matches!(n.look, Look::Card | Look::Add) && n.rect.0 > x + TEXT_X)
                .map(|n| n.rect.0)
                .chain(switch.map(|(_, _, (sx, _))| sx))
                .chain(self.sc_words_x(b, x, w))
                .fold(x + w - 4.0, f32::min);
            let tw = (left - 12.0 - (x + TEXT_X)).max(40.0);
            let icon = |glyph: u32, c: Color| {
                p.circle(x + 30.0, y + h / 2.0, 18.0, Color::white(0.06));
                crate::ui::fluent(p, f, glyph, x + 30.0, y + h / 2.0, 16.0, c, || {});
            };
            let two = |title: &str, desc: &str| {
                let ty = y + (h - 40.0) / 2.0;
                p.text(title, &f.body, x + TEXT_X, ty, tw, 20.0, Align::Left, white);
                p.text(desc, &f.small, x + TEXT_X, ty + 21.0, tw, 18.0, Align::Left, dim);
            };
            let label = |t: &str| p.text(t, &f.label, x + 2.0, y + 12.0, w / 2.0, 22.0, Align::Left, Color::white(0.9));
            match b {
                Block::Intro => {
                    icon(0xE945, white);
                    two(
                        "When something happens, Cascade does what you picked",
                        "A game opens, it's late, a call starts: a scene changes your settings, then puts them back.",
                    );
                }
                Block::OfferLabel => label("Start from one of these"),
                Block::Card(k) => {
                    let Some(s) = list.get(k) else { continue };
                    let on = on_now.contains(&s.id);
                    if on {
                        p.stroke_rrect(x + 0.75, y + 0.75, w - 1.5, h - 1.5, 6.0, accent.alpha(0.8), 1.5);
                    }
                    icon(s.icon, if on { accent } else { white });
                    p.text(&s.name, &f.body, x + TEXT_X, y + 11.0, tw, 20.0, Align::Left, white);
                    let nw = p.measure(&s.name, &f.body);
                    let state = if on {
                        Some(("On now", accent))
                    } else if !s.when.is_empty() && !s.auto {
                        Some(("By hand only", faint))
                    } else {
                        None
                    };
                    if let Some((t, c)) = state {
                        let sx = x + TEXT_X + nw + 10.0;
                        p.text(t, &f.small, sx, y + 11.0, (left - 12.0 - sx).max(0.0), 20.0, Align::Left, c);
                    }
                    p.text(&s.when_text(h24), &f.small, x + TEXT_X, y + 33.0, tw, 18.0, Align::Left, dim);
                    p.text(&s.does_text(), &f.small, x + TEXT_X, y + 53.0, tw, 18.0, Align::Left, faint);
                }
                Block::Offer(k) => {
                    let Some((s, about)) = offers.get(k) else { continue };
                    icon(s.icon, dim);
                    two(&s.name, about);
                }
                Block::Head => {}
                Block::Name => self.sc_paint_box(p, i, ROW),
                Block::WhenLabel => label("When"),
                Block::DoLabel => label("Do"),
                Block::AfterLabel => label("And then"),
                Block::When(k) | Block::Do(k) => {
                    let ui = self.sc.borrow();
                    let Some(s) = ui.edit.as_ref().map(|e| &e.s) else { continue };
                    let (glyph, title) = if let Block::When(_) = b {
                        let Some(c) = s.when.get(k) else { continue };
                        (c.icon(), c.title())
                    } else {
                        let Some(d) = s.does.get(k) else { continue };
                        (d.icon(), d.title())
                    };
                    icon(glyph, white);
                    p.text(title, &f.body, x + TEXT_X, y, tw, h, Align::Left, white);
                    if matches!(b, Block::Do(_)) && ui.words == Some(k) {
                        drop(ui);
                        self.sc_paint_box(p, i, WORDS);
                    }
                }
                Block::WhenAdd | Block::DoAdd => {}
                Block::Itself => {
                    icon(0xE945, white);
                    two("Come on by itself", "Off: only when you turn it on, here or from the right-click menu.");
                }
                Block::Restore => {
                    icon(0xE7A7, white);
                    two("Put things back when it ends", "Anything you change yourself meanwhile stays as you left it.");
                }
                Block::Say => {
                    icon(0xE8BD, white);
                    two("Say so in the notch", "A short message as it comes on, and as it ends.");
                }
            }
            for n in &buttons {
                self.sc_paint_button(p, f, i, n);
            }
            if let Some((part, on, (sx, sy))) = switch {
                let key = knob(part);
                let t = {
                    let mut knobs = self.knobs.borrow_mut();
                    let e = knobs.entry(key).or_insert((on as u8 as f32, on as u8 as f32));
                    e.1 = on as u8 as f32;
                    ease(e.0)
                };
                let hit = Hit::Scene(i, part);
                let held = self.fade(key, FADE_KNOB, self.pressed == Some(hit));
                draw_switch(p, sx, sy, t, self.glow(hit), held);
            }
            y += h + GAP;
        }
    }

    /// Where the typing box starts on block `b`, if it's on it.
    fn sc_words_x(&self, b: Block, x: f32, w: f32) -> Option<f32> {
        match b {
            Block::Do(k) if self.sc.borrow().words == Some(k) => Some(x + w - 12.0 - 32.0 - 8.0 - WORDS_W),
            _ => None,
        }
    }

    /// The box a text box sits on.
    fn sc_paint_box(&self, p: &Painter, i: usize, key: &str) {
        let Some((bx, by, bw, bh)) = self.sc_box(i, key) else { return };
        p.rrect(bx, by, bw, bh, 6.0, Color(0.17, 0.17, 0.17, 1.0));
        p.stroke_rrect(bx + 0.5, by + 0.5, bw - 1.0, bh - 1.0, 6.0, Color::white(0.12), 1.0);
    }

    fn sc_paint_button(&self, p: &Painter, f: &Fonts, i: usize, n: &Button) {
        let (bx, by, bw, bh) = n.rect;
        let hit = Hit::Scene(i, n.part);
        let held = self.pressed == Some(hit);
        let lit = self.glow(hit);
        let white = Color::white(0.95);
        let fill = match n.look {
            Look::Card | Look::Add => None,
            Look::Primary => Some(theme::accent().alpha(if held { 0.8 } else { 0.9 + 0.1 * lit })),
            // Quiet until it's pointed at.
            Look::Glyph(_) if n.part != ScPart::Icon => Some(Color::white(if held { 0.04 } else { 0.07 * lit })),
            _ => Some(Color::white(if held { 0.035 } else { 0.06 + 0.035 * lit })),
        };
        if let Some(c) = fill {
            p.rrect(bx, by, bw, bh, 5.0, c);
            if !matches!(n.look, Look::Glyph(_)) || n.part == ScPart::Icon {
                p.stroke_rrect(bx + 0.5, by + 0.5, bw - 1.0, bh - 1.0, 5.0, Color::white(0.08), 1.0);
            }
        }
        let cy = by + bh / 2.0;
        match n.look {
            Look::Card => {}
            Look::Add => {
                let c = theme::accent();
                crate::ui::fluent(p, f, 0xE710, bx + 30.0, cy, 14.0, c, || {});
                p.text(&n.label, &f.body, bx + TEXT_X, by, bw - TEXT_X - 16.0, bh, Align::Left, white);
            }
            Look::Glyph(g) if n.label.is_empty() => {
                let c = Color::white(0.7 + 0.25 * lit);
                let size = if n.part == ScPart::Icon { 18.0 } else { 12.0 };
                crate::ui::fluent(p, f, g, bx + bw / 2.0, cy, size, c, || {});
            }
            Look::Glyph(g) => {
                crate::ui::fluent(p, f, g, bx + 18.0, cy, 12.0, white, || {});
                p.text(&n.label, &f.body, bx + 36.0, by, bw - 40.0, bh, Align::Left, white);
            }
            Look::Chip => {
                p.text(&n.label, &f.body, bx + 12.0, by, bw - 38.0, bh, Align::Left, white);
                let (vx, vy) = (bx + bw - 16.0, cy);
                p.line(vx - 4.0, vy - 2.0, vx, vy + 2.0, Color::white(0.6), 1.5);
                p.line(vx, vy + 2.0, vx + 4.0, vy - 2.0, Color::white(0.6), 1.5);
            }
            Look::Plain | Look::Primary => p.text(&n.label, &f.body, bx, by, bw, bh, Align::Center, white),
        }
    }

    /// What the pointer's on in the Scenes row `i`.
    pub(super) fn sc_hit(&self, i: usize, area: (f32, f32, f32, f32), lx: f32, ly: f32) -> Option<Hit> {
        let inside = |(x, y, w, h): (f32, f32, f32, f32)| lx >= x && lx < x + w && ly >= y && ly < y + h;
        let mut y = area.1;
        for b in self.sc_blocks() {
            let h = b.h();
            if inside((area.0, y, area.2, h)) {
                // (A card's own button is last, under the rest.)
                if let Some((part, _, (sx, sy))) = self.sc_switch(b, area.0, y, area.2) {
                    if inside((sx - 6.0, sy - 8.0, 52.0, 36.0)) {
                        return Some(Hit::Scene(i, part));
                    }
                }
                let hit = self.sc_buttons(b, area.0, y, area.2).into_iter().find(|n| inside(n.rect));
                return hit.map(|n| Hit::Scene(i, n.part));
            }
            y += h + GAP;
        }
        None
    }

    /// The name of the scene being edited.
    pub(super) fn sc_name(&self) -> String {
        self.sc.borrow().edit.as_ref().map(|e| e.s.name.clone()).unwrap_or_default()
    }

    fn sc_edit_box(&self, key: &str) -> Option<HWND> {
        self.edits.iter().find(|(_, k, _)| *k == key).map(|(h, ..)| *h)
    }

    /// Takes what's in the text boxes, and closes the typing one.
    pub(super) fn sc_take_boxes(&self) {
        let (name, words) = (self.sc_edit_box(ROW).map(edit_text), self.sc_edit_box(WORDS));
        let typed = words.map(edit_text);
        {
            let mut ui = self.sc.borrow_mut();
            let at = ui.words.take();
            let Some(e) = &mut ui.edit else { return };
            if let Some(n) = name {
                e.s.name = n.trim().to_string();
            }
            if let (Some(t), Some(d)) = (typed, at.and_then(|k| e.s.does.get_mut(k))) {
                match d {
                    Do::Say { text } => *text = t.trim().to_string(),
                    Do::Web { url } => *url = t.trim().to_string(),
                    _ => {}
                }
            }
            if at.is_none() {
                return;
            }
        }
        // (Not borrowed: hiding it takes the focus from it, which comes back here.)
        if let Some(h) = words {
            unsafe {
                let _ = ShowWindow(h, SW_HIDE);
            }
        }
        self.fit_dirty.set(true);
        self.invalidate();
    }

    /// One of the page's text boxes lost the focus. False if `key` isn't one.
    pub(super) fn sc_commit(&self, key: &str) -> bool {
        if key != ROW && key != WORDS {
            return false;
        }
        self.sc_take_boxes();
        true
    }

    /// Leaves the editor, keeping the scene. `done`: by its Done button.
    pub(super) fn sc_leave(&self, done: bool) {
        if !self.sc_editing() {
            return;
        }
        self.sc_take_boxes();
        let Some(e) = self.sc.borrow_mut().edit.take() else { return };
        self.fit_dirty.set(true);
        self.invalidate();
        let mut s = e.s;
        s.does.retain(|d| !matches!(d, Do::Say { text: t } | Do::Web { url: t } if t.is_empty()));
        // New scene, then away again with nothing changed: it was never made.
        if e.fresh && !done && s.untouched() {
            return;
        }
        if s.name.is_empty() {
            s.name = "Scene".into();
        }
        let mut list = crate::scenes::list().to_vec();
        match list.iter_mut().find(|o| o.id == s.id) {
            Some(o) if *o == s => return,
            Some(o) => *o = s,
            None => list.push(s),
        }
        crate::scenes::save(list);
    }

    /// Sizes the page again after what's on it changed.
    fn sc_refresh(&mut self, get: &dyn Fn(&str) -> String) {
        self.hovered = None;
        self.refit(get, crate::update::current());
        self.place_edits();
        self.invalidate();
    }

    /// Opens a scene in the editor (it slides in).
    fn sc_open(&mut self, s: Scene, fresh: bool, get: &dyn Fn(&str) -> String) {
        if let Some(h) = self.sc_edit_box(ROW) {
            unsafe {
                let _ = SetWindowTextW(h, &windows::core::HSTRING::from(s.name.as_str()));
            }
        }
        let blank = fresh && s.does.is_empty();
        {
            let mut ui = self.sc.borrow_mut();
            ui.edit = Some(Edit { s, fresh });
            ui.words = None;
            ui.confirm = None;
            ui.scrolled = self.scroll_to;
        }
        self.sc_turn_page(1.0, 0.0);
        self.sc_refresh(get);
        // A new one's name is there to type over.
        if let Some(h) = self.sc_edit_box(ROW).filter(|_| blank) {
            unsafe {
                let _ = SetFocus(Some(h));
                // EM_SETSEL, all of it.
                SendMessageW(h, 0x00B1, Some(WPARAM(0)), Some(LPARAM(-1)));
            }
        }
    }

    /// The other half of the page comes in from the side.
    fn sc_turn_page(&mut self, dir: f32, scroll: f32) {
        self.page_since = Instant::now();
        self.page_dir = if self.motion.get() { dir } else { 0.0 };
        self.knobs.borrow_mut().retain(|k, _| !k.starts_with("scene_"));
        self.scroll = scroll;
        self.scroll_to = scroll;
    }

    /// Back, on this page: out of the editor. False if it isn't open.
    pub(super) fn sc_back(&mut self, get: &dyn Fn(&str) -> String) -> bool {
        if self.section != tree::SCENES || !self.sc_editing() {
            return false;
        }
        self.sc_leave(false);
        self.sc_to_list(get);
        true
    }

    fn sc_to_list(&mut self, get: &dyn Fn(&str) -> String) {
        let y = self.sc.borrow().scrolled;
        self.sc_turn_page(-1.0, 0.0);
        self.sc_refresh(get);
        self.scroll = y.clamp(0.0, self.max_scroll());
        self.scroll_to = self.scroll;
    }

    /// Whether the page needs drawing again by itself: Delete waits.
    pub(super) fn sc_moving(&self) -> bool {
        self.sc.borrow().confirm.is_some_and(|t| t.elapsed().as_secs() <= CONFIRM_S)
    }

    /// Opens the menu for `part`, under what was pressed.
    fn sc_menu(&self, i: usize, part: ScPart) {
        let (x, mut y, w, _) = self.ctl_rect(i, &Ctl::Scenes);
        let mut rect = None;
        for b in self.sc_blocks() {
            rect = rect.or(self.sc_buttons(b, x, y, w).into_iter().find(|n| n.part == part).map(|n| (n.rect, n.look)));
            y += b.h() + GAP;
        }
        let (Some(((bx, by, bw, bh), look)), Some(scene)) =
            (rect, self.sc.borrow().edit.as_ref().map(|e| e.s.clone()))
        else {
            return;
        };
        // A menu as wide as the whole card would be lost in it.
        let bw = if look == Look::Add { 320.0 } else { bw };
        let k = self.k;
        let mut a = POINT { x: (bx * k) as i32, y: (by * k) as i32 };
        let mut b = POINT { x: ((bx + bw) * k) as i32, y: ((by + bh) * k) as i32 };
        unsafe {
            let _ = ClientToScreen(self.hwnd, &mut a);
            let _ = ClientToScreen(self.hwnd, &mut b);
        }
        scenepick::ask(scene, part, RECT { left: a.x, top: a.y, right: b.x, bottom: b.y });
    }

    /// Starts typing the words of thing to do `k`.
    fn sc_type(&mut self, k: usize, get: &dyn Fn(&str) -> String) {
        let text = match self.sc.borrow().edit.as_ref().and_then(|e| e.s.does.get(k)) {
            Some(Do::Say { text }) => text.clone(),
            Some(Do::Web { url }) => url.clone(),
            _ => return,
        };
        self.sc.borrow_mut().words = Some(k);
        self.sc_refresh(get);
        if let Some(h) = self.sc_edit_box(WORDS) {
            unsafe {
                let _ = SetWindowTextW(h, &windows::core::HSTRING::from(text.as_str()));
                let _ = SetFocus(Some(h));
                SendMessageW(h, 0x00B1, Some(WPARAM(0)), Some(LPARAM(-1)));
            }
        }
    }

    /// A menu came back: `s` is the scene with what was picked in it.
    pub fn scene_picked(&mut self, s: Scene, get: &dyn Fn(&str) -> String) {
        let typed = {
            let mut ui = self.sc.borrow_mut();
            let Some(e) = ui.edit.as_mut().filter(|e| e.s.id == s.id) else { return };
            let added = s.does.len() > e.s.does.len();
            e.s.icon = s.icon;
            e.s.when = s.when;
            e.s.does = s.does;
            // Something to type: straight into it.
            e.s.does.last().filter(|d| added && d.typed()).map(|_| e.s.does.len() - 1)
        };
        self.sc_refresh(get);
        if let Some(k) = typed {
            self.sc_type(k, get);
        }
    }

    /// Changes the scene being edited.
    fn sc_change(&mut self, get: &dyn Fn(&str) -> String, f: impl FnOnce(&mut Scene)) {
        if let Some(e) = &mut self.sc.borrow_mut().edit {
            f(&mut e.s);
        }
        self.sc_refresh(get);
    }

    /// Something on the Scenes page was pressed.
    pub(super) fn sc_press(&mut self, i: usize, part: ScPart, get: &dyn Fn(&str) -> String) {
        // What was being typed is done with.
        self.sc_take_boxes();
        if part != ScPart::Delete {
            self.sc.borrow_mut().confirm = None;
        }
        let list = crate::scenes::list();
        match part {
            ScPart::New => {
                self.sc_open(Scene::blank(crate::scenes::new_id()), true, get);
            }
            ScPart::Offer(k) => {
                if let Some((s, _)) = templates().into_iter().nth(k) {
                    self.sc_open(Scene { id: crate::scenes::new_id(), ..s }, true, get);
                }
            }
            ScPart::Card(k) => {
                if let Some(s) = list.get(k) {
                    self.sc_open(s.clone(), false, get);
                }
            }
            ScPart::Auto(k) => {
                let mut list = list.to_vec();
                if let Some(s) = list.get_mut(k) {
                    s.auto = !s.auto;
                    crate::scenes::save(list);
                }
                self.invalidate();
            }
            ScPart::Turn(k) => {
                if let Some(s) = list.get(k) {
                    crate::msg::post(crate::msg::SCENES, crate::scenes::FLIP, s.id as isize);
                }
            }
            ScPart::Back => {
                self.sc_back(get);
            }
            ScPart::Done => {
                self.sc_leave(true);
                self.sc_to_list(get);
            }
            ScPart::Delete => {
                let armed = self.sc.borrow().confirm.is_some_and(|t| t.elapsed().as_secs() < CONFIRM_S);
                if !armed {
                    self.sc.borrow_mut().confirm = Some(Instant::now());
                    self.invalidate();
                    return;
                }
                let gone = {
                    let mut ui = self.sc.borrow_mut();
                    ui.confirm = None;
                    ui.edit.take()
                };
                if let Some(e) = gone.filter(|e| !e.fresh) {
                    crate::scenes::save(list.iter().filter(|s| s.id != e.s.id).cloned().collect());
                }
                self.sc_to_list(get);
            }
            ScPart::Mode => self.sc_change(get, |s| s.any = !s.any),
            ScPart::Itself => self.sc_change(get, |s| s.auto = !s.auto),
            ScPart::Restore => self.sc_change(get, |s| s.restore = !s.restore),
            ScPart::Say => self.sc_change(get, |s| s.say = !s.say),
            ScPart::WhenDrop(k) => self.sc_change(get, |s| {
                if k < s.when.len() {
                    s.when.remove(k);
                }
            }),
            ScPart::DoDrop(k) => {
                // The switches after it move up: they start where they are.
                self.knobs.borrow_mut().retain(|k, _| !k.starts_with("scene_do"));
                self.sc_change(get, |s| {
                    if k < s.does.len() {
                        s.does.remove(k);
                    }
                });
            }
            ScPart::DoSwitch(k) => self.sc_change(get, |s| match s.does.get_mut(k) {
                Some(Do::Set { value, .. }) => *value = (value != "true").to_string(),
                Some(Do::Screen { on }) => *on = !*on,
                _ => {}
            }),
            ScPart::DoChip(k, _) if self.sc.borrow().edit.as_ref().and_then(|e| e.s.does.get(k)).is_some_and(Do::typed) => {
                self.sc_type(k, get)
            }
            ScPart::Icon | ScPart::WhenChip(..) | ScPart::WhenAdd | ScPart::DoChip(..) | ScPart::DoAdd => {
                self.sc_menu(i, part)
            }
        }
    }
}
