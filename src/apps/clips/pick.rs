//! The gallery's row: which game it shows (a drop-down with a search box, as
//! there can be dozens), what the cards are grouped by and how big they are,
//! and the groups.

use std::collections::HashMap;

use windows::Win32::UI::Input::KeyboardAndMouse::*;

use super::super::{Kit, Look};
use super::{aim, glyph, Clips, View, CHIPS, FAV_CHIP, TOP, VIEW};
use crate::clips::Item;
use crate::gfx::{Align, Fonts, Painter};
use crate::theme::Depth;

const GAME_MENU: u32 = 80;
const GROUP_MENU: u32 = 81;
/// Anywhere outside an open drop-down (a click there closes it), and its own plate.
const OUTSIDE: u32 = 82;
const PLATE: u32 = 83;
const CLEAR: u32 = 84;
const SIZE_MENU: u32 = 85;
/// The open drop-down's rows, and the groups' headings (they fold).
const ROWS: u32 = 6000;
pub(super) const FOLD: u32 = 8000;

const ROW_H: f32 = 34.0;
const SEARCH_H: f32 = 44.0;
/// A group's heading.
pub(super) const HEAD: f32 = 40.0;

/// What the gallery's cards are grouped by (`clips_group`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum GroupBy {
    Nothing,
    Game,
    Time,
}

impl GroupBy {
    /// As they're offered: the setting's word, the row, and what the button says.
    const ALL: [(GroupBy, &'static str, &'static str, &'static str); 3] = [
        (GroupBy::Nothing, "none", "Nothing", ""),
        (GroupBy::Game, "game", "Game", "By game"),
        (GroupBy::Time, "time", "Time", "By time"),
    ];

    pub fn of(word: &str) -> GroupBy {
        Self::ALL.iter().find(|g| g.1 == word).map_or(GroupBy::Nothing, |g| g.0)
    }
}

/// The order the cards are in, under each heading (`clips_sort`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum SortBy {
    Newest,
    Oldest,
    Name,
    Largest,
}

impl SortBy {
    /// As they're offered: the setting's word, and the row.
    const ALL: [(SortBy, &'static str, &'static str); 4] = [
        (SortBy::Newest, "newest", "Newest first"),
        (SortBy::Oldest, "oldest", "Oldest first"),
        (SortBy::Name, "name", "Name (A to Z)"),
        (SortBy::Largest, "largest", "Largest first"),
    ];

    pub fn of(word: &str) -> SortBy {
        Self::ALL.iter().find(|s| s.1 == word).map_or(SortBy::Newest, |s| s.0)
    }
}

/// How big the gallery's cards are (`clips_size`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Size {
    Small,
    Medium,
    Large,
    Huge,
}

impl Size {
    /// Smallest first: the setting's word, the row, the narrowest a card
    /// gets, and how big its thumbnail is read.
    const ALL: [(Size, &'static str, &'static str, f32, u32); 4] = [
        (Size::Small, "small", "Small", 180.0, 256),
        (Size::Medium, "medium", "Medium", 250.0, 384),
        (Size::Large, "large", "Large", 350.0, 512),
        (Size::Huge, "huge", "Extra large", 500.0, 640),
    ];

    pub fn of(word: &str) -> Size {
        Self::ALL.iter().find(|s| s.1 == word).map_or(Size::Medium, |s| s.0)
    }

    fn row(self) -> &'static (Size, &'static str, &'static str, f32, u32) {
        &Self::ALL[self as usize]
    }

    fn label(self) -> &'static str {
        self.row().2
    }

    pub fn card_min(self) -> f32 {
        self.row().3
    }

    pub fn thumb_px(self) -> u32 {
        self.row().4
    }

    /// `by` sizes bigger (or, below zero, smaller), as far as there are.
    fn step(self, by: i32) -> Size {
        Self::ALL[(self as i32 + by).clamp(0, Self::ALL.len() as i32 - 1) as usize].0
    }
}

/// Each clip's and each screenshot's place by name or size.
#[derive(Default)]
pub(super) struct Ranks {
    clips: Vec<u32>,
    shots: Vec<u32>,
}

/// What the grouping's button says: what's picked, or what it's for.
fn button_label(group: GroupBy, sort: SortBy) -> String {
    let group = GroupBy::ALL.iter().find(|g| g.0 == group).map_or("", |g| g.3);
    let sort = SortBy::ALL.iter().find(|s| s.0 == sort && s.0 != SortBy::Newest).map_or("", |s| s.2);
    match (group, sort) {
        ("", "") => "Group and sort".into(),
        (one, "") | ("", one) => one.into(),
        (g, s) => format!("{g}, {}", s.to_lowercase().replace(" (a to z)", " (A to Z)")),
    }
}

/// Cards under one heading (none, when they aren't grouped).
pub(super) struct Group {
    pub title: String,
    pub items: Vec<Item>,
}

/// Which drop-down.
#[derive(Clone, Copy, PartialEq)]
enum Drop {
    Games,
    Group,
    Size,
}

/// An open drop-down (closing, it's still drawn while it fades: `Anim::menu`).
pub(super) struct Menu {
    kind: Drop,
    open: bool,
    /// What's typed in the search box.
    typed: String,
    /// The row the arrow keys are on.
    at: usize,
    /// The arrow keys moved: the list scrolls to it.
    moved: bool,
    max_scroll: f32,
}

/// A row of an open drop-down.
struct Row {
    label: String,
    count: Option<usize>,
    on: bool,
    /// What it picks (None: a heading over the ones below).
    pick: Option<Pick>,
}

#[derive(Clone)]
enum Pick {
    Game(Option<String>),
    Group(GroupBy),
    Sort(SortBy),
    Size(Size),
}

/// Whether every word typed is somewhere in the game's name ("long drive"
/// finds TheLongDrive).
fn matches(game: &str, typed: &str) -> bool {
    let game = game.to_lowercase();
    typed.to_lowercase().split_whitespace().all(|w| game.contains(w))
}

impl Clips {
    /// Works out where each comes by name or size, if that's the order.
    pub(super) fn rank(&mut self) {
        let (clips, shots) = (self.clips.len(), self.shots.len());
        self.ranks = Ranks { clips: vec![0; clips], shots: vec![0; shots] };
        let mut items = self.items(View::Both);
        match self.sort {
            SortBy::Newest | SortBy::Oldest => return,
            SortBy::Name => items.sort_by_cached_key(|&i| {
                let name = match i {
                    Item::Clip(i) => self.clips[i].name(),
                    Item::Shot(i) => self.shots[i].name(),
                };
                super::card_title(self.game_of(i), name).to_lowercase()
            }),
            SortBy::Largest => items.sort_by_key(|&i| {
                std::cmp::Reverse(match i {
                    Item::Clip(i) => self.clips[i].bytes,
                    Item::Shot(i) => self.shots[i].bytes,
                })
            }),
        }
        for (at, i) in items.into_iter().enumerate() {
            match i {
                Item::Clip(i) => self.ranks.clips[i] = at as u32,
                Item::Shot(i) => self.ranks.shots[i] = at as u32,
            }
        }
    }

    /// Puts `items` (the newest first) in the order picked.
    pub(super) fn sort_items(&self, items: &mut [Item]) {
        match self.sort {
            SortBy::Newest => {}
            SortBy::Oldest => items.reverse(),
            SortBy::Name | SortBy::Largest => items.sort_by_key(|&i| match i {
                Item::Clip(i) => self.ranks.clips[i],
                Item::Shot(i) => self.ranks.shots[i],
            }),
        }
    }

    /// The cards under their headings: a game each (the one with the first
    /// card first), or how long ago. One group with no heading, when it's off.
    pub(super) fn groups(&self, items: Vec<Item>) -> Vec<Group> {
        match self.group {
            GroupBy::Nothing => vec![Group { title: String::new(), items }],
            GroupBy::Game => {
                let mut place: HashMap<&str, usize> = HashMap::new();
                let mut out: Vec<Group> = Vec::new();
                for i in items {
                    let game = self.game_of(i).as_str();
                    let at = *place.entry(game).or_insert(out.len());
                    if at == out.len() {
                        let title = if game.is_empty() { "No game".into() } else { game.to_string() };
                        out.push(Group { title, items: Vec::new() });
                    }
                    out[at].items.push(i);
                }
                out
            }
            GroupBy::Time => {
                let today = crate::calendar::now().div_euclid(crate::ics::DAY);
                let frame = |i: &Item| crate::clips::time_frame(crate::clips::local_day(self.made(*i)), today);
                let mut items = items;
                if self.sort != SortBy::Newest {
                    items.sort_by_key(|&i| std::cmp::Reverse(self.made(i)));
                }
                let mut out = Vec::new();
                let mut rest = items.as_slice();
                // They're the newest first, so each heading's are together:
                // where it ends is found without reading every date.
                while let Some(first) = rest.first() {
                    let title = frame(first);
                    let n = rest.partition_point(|i| frame(i) == title).max(1);
                    out.push(Group { title, items: rest[..n].to_vec() });
                    rest = &rest[n..];
                }
                // Then each heading's cards in the order picked.
                out.iter_mut().for_each(|g: &mut Group| self.sort_items(&mut g.items));
                if self.sort == SortBy::Oldest {
                    out.reverse();
                }
                out
            }
        }
    }

    fn menu_rows(&self) -> Vec<Row> {
        let Some(m) = &self.menu else { return Vec::new() };
        let row = |label: &str, on, pick| Row { label: label.into(), count: None, on, pick };
        if m.kind == Drop::Size {
            let mut rows = vec![row("Thumbnail size", false, None)];
            rows.extend(Size::ALL.iter().map(|s| row(s.2, s.0 == self.size, Some(Pick::Size(s.0)))));
            return rows;
        }
        if m.kind == Drop::Group {
            let mut rows = vec![row("Group by", false, None)];
            rows.extend(GroupBy::ALL.iter().map(|g| row(g.2, g.0 == self.group, Some(Pick::Group(g.0)))));
            rows.push(row("Sort by", false, None));
            rows.extend(SortBy::ALL.iter().map(|s| row(s.2, s.0 == self.sort, Some(Pick::Sort(s.0)))));
            return rows;
        }
        let items = self.items(self.view);
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for &i in &items {
            *counts.entry(self.game_of(i).as_str()).or_default() += 1;
        }
        let mut rows = Vec::new();
        if m.typed.trim().is_empty() {
            rows.push(Row {
                label: "All games".into(),
                count: Some(items.len()),
                on: self.filter.is_none(),
                pick: Some(Pick::Game(None)),
            });
        }
        rows.extend(self.chip_games().into_iter().filter(|g| matches(g, &m.typed)).map(|g| Row {
            count: counts.get(g.as_str()).copied(),
            on: self.filter.as_ref() == Some(&g),
            pick: Some(Pick::Game(Some(g.clone()))),
            label: g,
        }));
        rows
    }

    pub(super) fn menu_open(&self) -> bool {
        self.menu.as_ref().is_some_and(|m| m.open)
    }

    fn open_menu(&mut self, kind: Drop) {
        self.menu = Some(Menu { kind, open: true, typed: String::new(), at: 0, moved: false, max_scroll: 0.0 });
        // The keys start on the one picked, in sight.
        let at = self.menu_rows().iter().position(|r| r.on).unwrap_or(0);
        if let Some(m) = &mut self.menu {
            (m.at, m.moved) = (at, true);
        }
        self.anim.menu.snap(0.0);
        self.anim.menu_scroll.snap(0.0);
        aim(&mut self.anim.menu, 1.0, self.anim.motion);
    }

    pub(super) fn close_menu(&mut self) {
        if let Some(m) = &mut self.menu {
            m.open = false;
        }
        aim(&mut self.anim.menu, 0.0, self.anim.motion);
    }

    /// Closed and faded: it goes (each tick).
    pub(super) fn menu_gone(&mut self) {
        if self.menu.as_ref().is_some_and(|m| !m.open) && self.anim.menu.value < 0.01 {
            self.menu = None;
        }
    }

    fn take(&mut self, pick: Pick) {
        self.close_menu();
        match pick {
            Pick::Game(g) => {
                if g != self.filter {
                    self.filter = g;
                    self.reset_view();
                }
            }
            Pick::Group(g) => {
                if g != self.group {
                    self.group = g;
                    self.folded.clear();
                    self.reset_view();
                    if let Some(v) = GroupBy::ALL.iter().find(|v| v.0 == g) {
                        crate::config::Config::set("clips_group", v.1);
                    }
                }
            }
            Pick::Size(s) => self.set_size(s),
            Pick::Sort(s) => {
                if s != self.sort {
                    self.sort = s;
                    self.rank();
                    self.reset_view();
                    if let Some(v) = SortBy::ALL.iter().find(|v| v.0 == s) {
                        crate::config::Config::set("clips_sort", v.1);
                    }
                }
            }
        }
    }

    /// Makes the cards `size`, and remembers it. What's in the middle of
    /// the view stays in view.
    fn set_size(&mut self, size: Size) {
        if size == self.size {
            return;
        }
        if self.scroll > 0.0 {
            self.reveal = self.middle.clone();
        }
        self.size = size;
        self.thumbs.set_size(size.thumb_px());
        self.anim.quick = true;
        crate::config::Config::set("clips_size", size.row().1);
    }

    /// Ctrl and the wheel over the gallery: a size a notch, as in Explorer.
    pub(super) fn size_wheel(&mut self, delta: i32) {
        // (A touchpad turns it a little at a time.)
        self.size_turn += delta;
        let notches = self.size_turn / 120;
        self.size_turn -= notches * 120;
        if notches != 0 {
            self.set_size(self.size.step(notches));
        }
    }

    /// The row's buttons and the drop-downs'. True if `id` was one.
    pub(super) fn menu_press(&mut self, id: u32) -> bool {
        match id {
            GAME_MENU | GROUP_MENU | SIZE_MENU => {
                let kind = match id {
                    GAME_MENU => Drop::Games,
                    GROUP_MENU => Drop::Group,
                    _ => Drop::Size,
                };
                if self.menu.as_ref().is_some_and(|m| m.open && m.kind == kind) {
                    self.close_menu();
                } else {
                    self.open_menu(kind);
                }
            }
            OUTSIDE => self.close_menu(),
            PLATE => {}
            CLEAR => self.typed_now(String::new()),
            FAV_CHIP => {
                self.favs_only = !self.favs_only;
                self.reset_view();
            }
            id if (ROWS..FOLD).contains(&id) => {
                if let Some(pick) = self.menu_rows().get((id - ROWS) as usize).and_then(|r| r.pick.clone()) {
                    self.take(pick);
                }
            }
            id if (FOLD..super::CARD).contains(&id) => {
                let group = self.groups(self.cards()).into_iter().nth((id - FOLD) as usize);
                if let Some(g) = group {
                    if !self.folded.remove(&g.title) {
                        self.unpick(&g.items);
                        self.folded.insert(g.title);
                    }
                }
            }
            _ => return false,
        }
        true
    }

    /// The search box says `typed` now: the list starts over.
    fn typed_now(&mut self, typed: String) {
        if let Some(m) = &mut self.menu {
            m.typed = typed;
            (m.at, m.moved) = (0, true);
        }
    }

    /// Keys while a drop-down is open; Ctrl+F opens the games'.
    pub(super) fn menu_key(&mut self, vk: u16) -> bool {
        let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
        if !self.menu_open() {
            if ctrl && VIRTUAL_KEY(vk) == VK_F && !self.timeline_tab && self.shot.is_none() && !self.picks.any() {
                self.open_menu(Drop::Games);
                return true;
            }
            return false;
        }
        let rows = self.menu_rows();
        let Some(m) = &mut self.menu else { return false };
        // The rows the keys can be on: not the headings.
        let picks = |n: &usize| rows.get(*n).is_some_and(|r| r.pick.is_some());
        match VIRTUAL_KEY(vk) {
            VK_ESCAPE if !m.typed.is_empty() => self.typed_now(String::new()),
            VK_ESCAPE => self.close_menu(),
            VK_DOWN => (m.at, m.moved) = ((m.at + 1..rows.len()).find(picks).unwrap_or(m.at), true),
            VK_UP => (m.at, m.moved) = ((0..m.at).rev().find(picks).unwrap_or(m.at), true),
            VK_RETURN => {
                if let Some(pick) = rows.get(m.at).and_then(|r| r.pick.clone()) {
                    self.take(pick);
                }
            }
            VK_BACK => {
                let mut t = m.typed.clone();
                if ctrl {
                    t.clear();
                }
                t.pop();
                self.typed_now(t);
            }
            // (Letters come as characters, see `menu_char`.)
            _ => return false,
        }
        true
    }

    /// A character typed while a drop-down is open: into its search box.
    pub(super) fn menu_char(&mut self, c: char) -> bool {
        let Some(m) = self.menu.as_ref().filter(|m| m.open) else { return false };
        if m.kind == Drop::Games && !c.is_control() && m.typed.chars().count() < 60 {
            self.typed_now(format!("{}{c}", m.typed));
        }
        true
    }

    /// The wheel, while a drop-down is open: its list's.
    pub(super) fn menu_wheel(&mut self, delta: i32) -> bool {
        let Some(m) = self.menu.as_ref().filter(|m| m.open) else { return false };
        let to = (self.anim.menu_scroll.target - delta as f32 * 0.6).clamp(0.0, m.max_scroll);
        aim(&mut self.anim.menu_scroll, to, self.anim.motion);
        true
    }

    /// A drop-down's button: what's picked, and an arrow.
    #[allow(clippy::too_many_arguments)]
    fn draw_drop(&self, p: &Painter, f: &Fonts, kit: &mut Kit, x: f32, w: f32, icon: u32, label: &str, id: u32) {
        let st = super::super::style();
        kit.button(p, f, x, TOP, w, 30.0, "", None, Look::Key, id);
        glyph(p, f, icon, x + 11.0, TOP + 7.0, 16.0, st.ink(0.7));
        p.text(label, &f.body, x + 35.0, TOP, w - 35.0 - 30.0, 30.0, Align::Left, st.ink(0.95));
        glyph(p, f, 0xE70D, x + w - 25.0, TOP + 8.0, 14.0, st.ink(0.6));
    }

    /// The gallery's row: the game, the grouping, the cards' size and the
    /// favourites at the left; both, clips or screenshots at the right.
    pub(super) fn draw_row(&mut self, p: &Painter, f: &Fonts, w: f32, kit: &mut Kit) {
        let icons = w >= 1000.0;
        let wide = |v: &(View, &str, &str, Option<u32>)| {
            p.measure(v.2, &f.body) + 28.0 + if icons && v.3.is_some() { 22.0 } else { 0.0 }
        };
        let mut vx = w - 24.0 - View::ALL.iter().map(wide).sum::<f32>() - 2.0 * 4.0;
        let end = vx - 16.0;
        for (k, v) in View::ALL.iter().enumerate() {
            let (vw, on) = (wide(v), self.view == v.0);
            self.choice(p, f, kit, vx, TOP, vw, 30.0, v.2, v.3.filter(|_| icons), on, VIEW + k as u32, None);
            vx += vw + 4.0;
        }
        let around = 35.0 + 32.0;
        // In a narrow window the size's button, then the grouping's too, are
        // only their icon and arrow.
        let mut group = button_label(self.group, self.sort);
        let mut gw = p.measure(&group, &f.body) + around;
        let mut size = self.size.label();
        let mut sw = p.measure(size, &f.body) + around;
        if end - 24.0 - gw - sw - 16.0 < 150.0 {
            size = "";
            sw = around - 2.0;
        }
        if end - 24.0 - gw - sw - 16.0 < 150.0 {
            group.clear();
            gw = around - 2.0;
        }
        let game = self.filter.clone().unwrap_or_else(|| "All games".into());
        // A long name gives way to what's beside it.
        let most = (end - 24.0 - gw - sw - 16.0).clamp(120.0, 300.0);
        let w1 = (p.measure(&game, &f.body) + around).clamp(150.0_f32.min(most), most);
        self.draw_drop(p, f, kit, 24.0, w1, 0xE7FC, &game, GAME_MENU);
        let mut x = 24.0 + w1 + 8.0;
        (self.group_x, self.group_w) = (x, gw);
        self.draw_drop(p, f, kit, x, gw, 0xE8CB, &group, GROUP_MENU);
        x += gw + 8.0;
        (self.size_x, self.size_w) = (x, sw);
        self.draw_drop(p, f, kit, x, sw, 0xE8A9, size, SIZE_MENU);
        x += sw + 8.0;
        let fw = p.measure("Favourites", &f.body) + 28.0 + 22.0;
        if self.view != View::Shots && self.clips.iter().any(|c| c.side.favorite) && x + fw <= end {
            self.choice(p, f, kit, x, TOP, fw, 30.0, "Favourites", Some(0xE735), self.favs_only, FAV_CHIP, None);
        }
    }

    /// A group's heading at `y`: its name, how many, and an arrow (it folds).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_heading(
        &mut self,
        p: &Painter,
        f: &Fonts,
        kit: &mut Kit,
        k: usize,
        g: &Group,
        y: f32,
        w: f32,
        (top, bottom): (f32, f32),
    ) {
        let st = super::super::style();
        let id = FOLD + k as u32;
        let (hot, _) = kit.lit(id);
        let hv = self.anim.glow(id, hot as u32 as f32).min(1.0);
        if hv > 0.01 {
            p.rrect(24.0, y + 2.0, w - 48.0, HEAD - 8.0, st.r(HEAD - 8.0, 6.0), st.wash(0.05 * hv));
        }
        let arrow = if self.folded.contains(&g.title) { 0xE76C } else { 0xE70D };
        glyph(p, f, arrow, 32.0, y + 11.0, 14.0, st.ink(0.6));
        let tw = p.measure(&g.title, &f.body).min(w - 160.0);
        p.text(&g.title, &f.body, 56.0, y + 2.0, tw + 4.0, HEAD - 8.0, Align::Left, st.ink(0.95));
        p.text(&g.items.len().to_string(), &f.small, 56.0 + tw + 10.0, y + 2.0, 60.0, HEAD - 8.0, Align::Left, st.ink(0.55));
        // Only the part that's in view takes clicks.
        let (a, b) = ((y + 2.0).max(top), (y + HEAD - 6.0).min(bottom));
        if b > a {
            kit.hit(24.0, a, w - 48.0, b - a, id);
        }
    }

    /// The open drop-down, over the gallery.
    pub(super) fn draw_menu(&mut self, p: &Painter, f: &Fonts, w: f32, h: f32, kit: &mut Kit) {
        let e = self.anim.menu.value.clamp(0.0, 1.0);
        if self.menu.is_none() || e < 0.01 {
            return;
        }
        let rows = self.menu_rows();
        let Some(m) = &mut self.menu else { return };
        let st = super::super::style();
        let (x, mw): (f32, f32) = match m.kind {
            Drop::Games => (24.0, 340.0),
            Drop::Group => (self.group_x, 190.0),
            Drop::Size => (self.size_x, 180.0),
        };
        let mw = mw.min(w - x - 24.0);
        let y = TOP + CHIPS - 8.0;
        let head = if m.kind == Drop::Games { SEARCH_H } else { 6.0 };
        let list = (rows.len().max(1) as f32 * ROW_H).min(10.0 * ROW_H).min(h - y - head - 6.0 - 16.0);
        if list < ROW_H {
            return;
        }
        let mh = head + list + 6.0;
        m.max_scroll = (rows.len() as f32 * ROW_H - list).max(0.0);
        // The row the keys are on stays in sight.
        let mut to = self.anim.menu_scroll.target.clamp(0.0, m.max_scroll);
        if std::mem::take(&mut m.moved) {
            let top = m.at as f32 * ROW_H;
            to = to.clamp((top + ROW_H - list).max(0.0), top.max(0.0)).min(m.max_scroll);
        }
        if to != self.anim.menu_scroll.target {
            aim(&mut self.anim.menu_scroll, to, self.anim.motion);
        }
        let scroll = self.anim.menu_scroll.value.clamp(0.0, m.max_scroll);
        let (at, games, typed, most) = (m.at, m.kind == Drop::Games, m.typed.clone(), m.max_scroll);
        // Fading out, it's only a picture.
        kit.quiet(!m.open);
        // A click anywhere else closes it, but the row's own drop-downs still answer.
        kit.hit(0.0, 0.0, w, h, OUTSIDE);
        kit.hit(24.0, TOP, self.group_x - 8.0 - 24.0, 30.0, GAME_MENU);
        kit.hit(self.group_x, TOP, self.group_w, 30.0, GROUP_MENU);
        kit.hit(self.size_x, TOP, self.size_w, 30.0, SIZE_MENU);
        kit.hit(x, y, mw, mh, PLATE);
        p.faded(e, x - 8.0, y - 8.0, mw + 16.0, mh + 24.0, || {
            p.translate(0.0, (e - 1.0) * 8.0);
            let r = st.r(mh, 10.0);
            // Solid under the surface: the cards don't show through it.
            p.rrect(x, y, mw, mh, r, crate::theme::surfaces(st.dark).overlay);
            st.surface(p, x, y, mw, mh, r, Depth::Overlay);
            if games {
                let (bx, by, bw) = (x + 6.0, y + 6.0, mw - 12.0);
                p.rrect(bx, by, bw, 32.0, 6.0, st.wash(0.06));
                p.stroke_rrect(bx + 0.5, by + 0.5, bw - 1.0, 31.0, 6.0, st.accent, 1.2);
                glyph(p, f, 0xE721, bx + 10.0, by + 8.0, 16.0, st.ink(0.6));
                let (tx, room) = (bx + 34.0, bw - 34.0 - 34.0);
                if typed.is_empty() {
                    p.text("Search games", &f.body, tx + 4.0, by, room, 32.0, Align::Left, st.ink(0.5));
                } else {
                    p.text(&typed, &f.body, tx, by, room, 32.0, Align::Left, st.ink(0.95));
                    kit.round(p, f, bx + bw - 17.0, by + 16.0, 11.0, 0xE711, Look::Plain, CLEAR);
                }
                p.rrect(tx + 1.0 + p.measure(&typed, &f.body).min(room), by + 7.0, 1.5, 18.0, 0.5, st.ink(0.9));
            }
            let top = y + head;
            if rows.is_empty() {
                p.text("No game by that name", &f.body, x + 18.0, top, mw - 36.0, ROW_H, Align::Left, st.ink(0.6));
            }
            p.clip(x, top, mw, list);
            for (n, r) in rows.iter().enumerate() {
                let ry = top + n as f32 * ROW_H - scroll;
                if ry + ROW_H <= top || ry >= top + list {
                    continue;
                }
                if r.pick.is_none() {
                    p.text(&r.label, &f.small, x + 18.0, ry + 4.0, mw - 38.0, ROW_H - 4.0, Align::Left, st.ink(0.55));
                    continue;
                }
                let id = ROWS + n as u32;
                let (hot, down) = kit.lit(id);
                let a = if down { 0.05 } else if hot { 0.09 } else if n == at { 0.06 } else { 0.0 };
                if a > 0.0 {
                    p.rrect(x + 6.0, ry + 1.0, mw - 12.0, ROW_H - 2.0, st.r(ROW_H, 6.0), st.wash(a));
                }
                if r.on {
                    p.rrect(x + 6.0, ry + 9.0, 3.0, ROW_H - 18.0, 1.5, st.accent);
                }
                let right = x + mw - 20.0;
                p.text(&r.label, &f.body, x + 18.0, ry, mw - 38.0 - 52.0, ROW_H, Align::Left, st.ink(0.95));
                if let Some(c) = r.count {
                    p.text(&c.to_string(), &f.small, right - 50.0, ry, 50.0, ROW_H, Align::Right, st.ink(0.55));
                }
                let (a, b) = (ry.max(top), (ry + ROW_H).min(top + list));
                kit.hit(x + 6.0, a, mw - 12.0, b - a, id);
            }
            p.unclip();
            // More than fits: a bar at the side shows where it is.
            if most > 0.5 {
                let bar = (list * list / (list + most)).max(24.0);
                p.rrect(x + mw - 8.0, top + (list - bar) * scroll / most, 3.0, bar, 1.5, st.ink(0.35));
            }
            p.translate(0.0, 0.0);
        });
        kit.quiet(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_takes_words_in_any_order_and_case() {
        assert!(matches("TheLongDrive", "long drive"));
        assert!(matches("Tom Clancy's Rainbow Six Siege", "siege RAIN"));
        assert!(matches("cs2", "  "));
        assert!(!matches("cs2", "siege"));
    }

    #[test]
    fn the_grouping_is_remembered_by_a_word_the_settings_know() {
        for (group, word, ..) in GroupBy::ALL {
            let mut s = crate::capture::settings::Settings::default();
            s.set("clips_group", word);
            assert_eq!(GroupBy::of(&s.group), group);
        }
        for (sort, word, _) in SortBy::ALL {
            let mut s = crate::capture::settings::Settings::default();
            s.set("clips_sort", word);
            assert_eq!(SortBy::of(&s.sort), sort);
        }
        assert_eq!(SortBy::of("something else"), SortBy::Newest);
    }

    #[test]
    fn sizes_are_remembered_and_step_as_far_as_there_are() {
        for (size, word, ..) in Size::ALL {
            let mut s = crate::capture::settings::Settings::default();
            s.set("clips_size", word);
            assert_eq!(Size::of(&s.size), size);
            assert_eq!(size.row().0, size);
        }
        assert_eq!(Size::of("something else"), Size::Medium);
        assert_eq!(Size::Medium.step(1), Size::Large);
        assert_eq!(Size::Small.step(-3), Size::Small);
        assert_eq!(Size::Large.step(5), Size::Huge);
    }

    #[test]
    fn the_button_says_what_is_picked() {
        assert_eq!(button_label(GroupBy::Nothing, SortBy::Newest), "Group and sort");
        assert_eq!(button_label(GroupBy::Time, SortBy::Newest), "By time");
        assert_eq!(button_label(GroupBy::Nothing, SortBy::Name), "Name (A to Z)");
        assert_eq!(button_label(GroupBy::Game, SortBy::Oldest), "By game, oldest first");
        assert_eq!(button_label(GroupBy::Game, SortBy::Name), "By game, name (A to Z)");
    }
}
