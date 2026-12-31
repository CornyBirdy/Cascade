//! Settings > Cascade > Features (`Ctl::Features`): one list of everything
//! Cascade can do, so there's one place to look. What's built in
//! (`library::FEATURES`) has a switch; a package has one too once it's
//! installed, and Install until then. A search box, All / On / Installed /
//! Not installed and a tag each (`cascade_manifest::TAGS`) narrow it down.
//!
//! Rows stay short: a name, its tag and a line about it. The rest is behind
//! a word on the row, in a panel that opens under it: Preview (the feature's
//! picture, played once and again under the pointer) or, for a package
//! without one, Details (what it adds, its version, and Open and Remove).
//! What a package's buttons do is `packages`'s.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Mutex;
use std::time::Instant;

use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::WindowsAndMessaging::SetWindowTextW;

use super::packages::{knob_key, pkg_on, PkgPart, LIT_S};
use super::{
    aliases, draw_switch, ease, edit_text, hash_of, mix, page_icon, shown, tree, Change, Ctl, Hit, Settings, FADE_KNOB, LINE_H, PLAY_S,
};
use crate::gfx::{Align, Color, Fonts, Painter};
use crate::library::{self, Art};
use crate::menu::{self, Entry, Place};
use crate::packages::{self, catalog, Package};
use crate::theme;

use cascade_manifest::TAGS;

/// The key of the Features row, and of its search box among `Settings::edits`.
pub(super) const ROW: &str = "features";
pub(super) const FIND: &str = "features_find";

type Rect = (f32, f32, f32, f32);

/// Something to click on the page (a package's own buttons are `PkgPart`s).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum FtPart {
    /// The search box, and the × that empties it.
    Find,
    Clear,
    /// All, On, Installed, Not installed or Updates.
    Show(Show),
    /// The tags' drop-down, and the tag on row `0`.
    Tags,
    RowTag(usize),
    /// Add your own.
    Own,
    /// Show everything (when nothing matches).
    All,
    /// Row `0`'s switch (a built-in feature's), Preview or Details, Settings
    /// (on a page of these), and picture.
    Switch(usize),
    Panel(usize),
    Settings(usize),
    Picture(usize),
}

/// Which features are listed.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub(super) enum Show {
    #[default]
    All,
    On,
    /// The packages there are, those on first.
    Installed,
    New,
    Updates,
}

/// What a row is.
enum What {
    Built(&'static library::Card),
    /// An installed package (its place in `packages::all`), and whether it's
    /// among those turned off.
    Pkg(Box<Package>, usize, bool),
    /// One of Cascade's own packages, not installed (its place in `catalog::all`).
    Offer(&'static packages::Manifest, usize),
}

/// A row of the list.
struct Item {
    what: What,
    tag: usize,
    /// What the search box looks through, lower-case.
    text: String,
    /// Why it isn't working, for a package that isn't.
    problem: Option<String>,
    /// A package that signs in to something and hasn't yet.
    set_up: bool,
}

impl Item {
    fn name(&self) -> &str {
        match &self.what {
            What::Built(c) => c.name,
            What::Pkg(p, ..) => &p.m.name,
            What::Offer(m, _) => &m.name,
        }
    }

    fn about(&self) -> &str {
        match &self.what {
            What::Built(c) => c.desc,
            What::Pkg(p, ..) => &p.m.description,
            What::Offer(m, _) => &m.description,
        }
    }

    fn manifest(&self) -> Option<&packages::Manifest> {
        match &self.what {
            What::Built(_) => None,
            What::Pkg(p, ..) => Some(&p.m),
            What::Offer(m, _) => Some(m),
        }
    }

    /// The package it is ("" for a built-in feature).
    fn package(&self) -> &str {
        self.manifest().map_or("", |m| &m.id)
    }

    /// Its id among the panels that are open.
    fn id(&self) -> String {
        match &self.what {
            What::Built(c) => c.key.to_string(),
            _ => super::packages::row_key(self.package()).to_string(),
        }
    }

    fn on(&self, get: &dyn Fn(&str) -> String) -> bool {
        match &self.what {
            What::Built(c) => c.is_on(get),
            What::Pkg(p, _, off) => match packages::role(&p.m.role) {
                Some(r) => get(r.switch) == "true",
                None => !off,
            },
            What::Offer(..) => false,
        }
    }

    /// Its picture, if it has one to show.
    fn art(&self) -> Option<Art> {
        match &self.what {
            What::Built(c) => Some(c.art),
            _ => packages::role(&self.manifest()?.role)?.preview,
        }
    }

    fn badges(&self) -> &'static [&'static str] {
        match &self.what {
            What::Built(c) => c.badges,
            _ => &[],
        }
    }
}

/// The page's state, kept by the Settings window while it's open.
#[derive(Default)]
pub(super) struct FtUi {
    /// What the search box holds, and whether it's being typed in (its text
    /// box only covers the drawn hint then).
    query: String,
    typing: bool,
    show: Show,
    tag: Option<usize>,
    /// Panels opened, or closing (false), and since when: by `Item::id`.
    panels: Vec<(String, bool, Instant)>,
    /// Every row there is, until something changes (see `Settings::stale`),
    /// and where the ones listed go (for a width).
    items: Option<Rc<Vec<Item>>>,
    placed: Option<(u32, bool, Rc<Placed>)>,
    /// The search box, from the page's corner, as last laid out.
    find: Rect,
    /// A panel was moving when last looked (see `ft_tick`).
    moved: bool,
    /// Texts measured (their widths, and how many lines they wrap to), as
    /// every row on screen asks a few times a frame.
    sizes: RefCell<HashMap<u64, f32>>,
}

impl FtUi {
    /// Something changed: rows are read and laid out again.
    pub(super) fn stale(&mut self) {
        self.items = None;
        self.placed = None;
        self.sizes.borrow_mut().clear();
    }

    /// Measurement `key`, made with `size` the first time.
    fn size(&self, key: u64, size: impl FnOnce() -> f32) -> f32 {
        *self.sizes.borrow_mut().entry(key).or_insert_with(size)
    }

    /// Whether a panel is on its way open or shut.
    fn moving(&self) -> bool {
        self.panels.iter().any(|(_, _, t)| t.elapsed().as_secs_f32() < OPEN_S)
    }

    /// How far open the panel of row `id` is.
    fn open(&self, id: &str, motion: bool) -> f32 {
        let Some((_, open, at)) = self.panels.iter().find(|(p, ..)| p == id) else { return 0.0 };
        let t = if motion { ease(at.elapsed().as_secs_f32() / OPEN_S) } else { 1.0 };
        if *open {
            t
        } else {
            1.0 - t
        }
    }
}

/// The queued action (`winset::queue`) that drops the tags down: a menu
/// waits for its answer, so it opens once this window's handler has returned.
pub const TAG_PICK: &str = "features_tag";

/// The menu to open, and the box it drops down from (screen pixels).
static ASKED: Mutex<Option<(Vec<Entry>, RECT)>> = Mutex::new(None);

/// Opens the menu asked for: the tag picked (`Some(None)`: all of them).
pub fn pick_tag(owner: HWND) -> Option<Option<usize>> {
    let (list, at) = ASKED.lock().unwrap_or_else(|e| e.into_inner()).take()?;
    menu::set_anchor(at);
    picked_tag(menu::show(owner, list, Place::Cursor))
}

/// The tags' menu: every one, then each of `tags`, with what `count` gives
/// for it. Item 1 is all of them, and tag `t` is `t + 2` (see `picked_tag`).
fn tag_menu(tags: &[usize], now: Option<usize>, count: &dyn Fn(Option<usize>) -> usize) -> Vec<Entry> {
    let entry = |t: Option<usize>| {
        Entry::Item(menu::Item {
            id: t.map_or(1, |t| t + 2),
            text: t.map_or(EVERY_TAG, tag_name).into(),
            hint: count(t).to_string(),
            checked: t == now,
            enabled: true,
            ..Default::default()
        })
    };
    let mut out = vec![entry(None), Entry::Separator];
    out.extend(tags.iter().map(|&t| entry(Some(t))));
    out
}

fn picked_tag(id: usize) -> Option<Option<usize>> {
    Some(id.checked_sub(1)?.checked_sub(1))
}

/// What the drop-down says when no tag's picked, and the button beside the count.
const EVERY_TAG: &str = "All categories";
const OWN: &str = "Add your own";

/// How long a panel takes to open.
const OPEN_S: f32 = 0.2;
const GAP: f32 = 4.0;
const BAR_H: f32 = 36.0;
/// On and Off over the installed packages.
const HEAD_H: f32 = 28.0;
/// Between things side by side over the list.
const GAP_X: f32 = 8.0;
/// A row, closed, with one line about it.
const ROW_H: f32 = 62.0;
/// Where a row's text starts, and the room at its right.
const TEXT_X: f32 = 56.0;
const PAD: f32 = 16.0;
/// A picture's widest, and its shape (as the cards elsewhere in Settings).
const PIC_W: f32 = 300.0;
const PIC_K: f32 = 0.44;

/// A part of the page, top to bottom.
#[derive(Clone, Copy, PartialEq)]
enum Block {
    /// The search box and the tags' drop-down.
    Bar,
    /// All / On / Installed / Not installed, how many there are, and Add your own.
    Filters,
    /// What's being done, or happened, to a package that has no row now (just removed, or filtered out).
    Status,
    /// Over the installed packages that are on (or off).
    Head(bool),
    /// Row `0` of the items.
    Item(usize),
    /// Nothing matches.
    None,
}

/// What's listed: each part, how far down it is and how tall.
struct Placed {
    blocks: Vec<(Block, f32, f32)>,
    h: f32,
}

/// How a row's button is drawn.
#[derive(Clone, Copy, PartialEq)]
enum Look {
    /// A word in the accent colour.
    Word,
    Plain,
    Primary,
}

struct Button {
    hit: Hit,
    at: Rect,
    label: String,
    look: Look,
}

/// A line of a panel: how far down, how tall, its text and how bright.
type Line = (f32, f32, String, f32);

/// A row's panel, measured from its top left: its picture, its lines (from
/// `x`, `w` wide), the pills under them and its buttons.
struct Panel {
    h: f32,
    pic: Option<Rect>,
    x: f32,
    w: f32,
    lines: Vec<Line>,
    badges_y: f32,
    buttons_y: f32,
}

fn inside((x, y, w, h): Rect, lx: f32, ly: f32) -> bool {
    lx >= x && lx < x + w && ly >= y && ly < y + h
}

/// How bright `c` looks, 0 to 1.
fn brightness(c: Color) -> f32 {
    0.3 * c.0 + 0.59 * c.1 + 0.11 * c.2
}

/// Accent `c` as text on the dark page: a dark accent (grey, black) is
/// lightened until it can be read.
fn readable(c: Color) -> Color {
    const LEAST: f32 = 0.6;
    let b = brightness(c);
    if b < LEAST {
        theme::lighten(c, (LEAST - b) / (1.0 - b))
    } else {
        c
    }
}

/// The page a built-in feature's own settings are on.
fn home(c: &library::Card) -> usize {
    tree::home_of(c.key).unwrap_or(tree::page_for(c.page))
}

/// The name of tag `t` ("Other" past the end).
fn tag_name(t: usize) -> &'static str {
    TAGS.get(t).copied().unwrap_or("Other")
}

/// Whether row text `text` has every word of `query`.
fn matches(text: &str, query: &str) -> bool {
    query.to_lowercase().split_whitespace().all(|w| text.contains(w))
}

/// Puts the rows of `list` that are on before those that are off (each lot stays in order).
fn on_first(list: &mut [usize], items: &[Item], get: &dyn Fn(&str) -> String) {
    list.sort_by_key(|&k| !items[k].on(get));
}

/// Every feature, built in or a package, by tag: what's built in, then
/// Cascade's own packages (which stay put when they're installed), then others.
fn items(pkgs: Vec<Package>, off: &[String], get: &dyn Fn(&str) -> String) -> Vec<Item> {
    let words = |name: &str, about: &str, tag: usize, key: &str, more: &str| {
        format!("{name} {about} {} {} {more}", tag_name(tag), aliases(key)).to_lowercase()
    };
    let of = |m: &packages::Manifest| {
        let cards: Vec<&str> = m.widgets.iter().map(|w| w.name.as_str()).collect();
        let key = packages::role(&m.role).map_or("", |r| r.switch);
        words(&m.name, &m.description, packages::tag(m), key, &format!("{} package {}", cards.join(" "), m.publisher))
    };
    let mut out: Vec<Item> = library::FEATURES
        .iter()
        .filter(|c| shown(c.page, c.key, get))
        .map(|c| Item {
            what: What::Built(c),
            tag: c.tag,
            text: words(c.name, c.desc, c.tag, c.key, &c.badges.join(" ")),
            problem: None,
            set_up: false,
        })
        .collect();
    for (k, m) in catalog::all().iter().enumerate() {
        if !pkgs.iter().any(|p| p.m.id == m.id) {
            let (tag, text) = (packages::tag(m), of(m));
            out.push(Item { what: What::Offer(m, k), tag, text, problem: None, set_up: false });
        }
    }
    for (k, p) in pkgs.into_iter().enumerate() {
        out.push(Item {
            tag: p.tag(),
            text: of(&p.m),
            problem: Settings::pkg_problem(&p),
            set_up: packages::options::needs_setup(&p),
            what: What::Pkg(Box::new(p.clone()), k, !pkg_on(&p, off, get)),
        });
    }
    let place = |i: &Item| match &i.what {
        What::Built(_) => (0, 0),
        _ => (1, catalog::all().iter().position(|m| m.id == i.package()).unwrap_or(usize::MAX)),
    };
    // (Stable: the features stay in their own order.)
    out.sort_by_key(|i| (i.tag, place(i)));
    out
}

impl Settings {
    fn ft_items(&self, get: &dyn Fn(&str) -> String) -> Rc<Vec<Item>> {
        if let Some(l) = &self.ft.borrow().items {
            return l.clone();
        }
        let (pkgs, off) = self.pkg_list();
        let list = Rc::new(items(pkgs, &off, get));
        self.ft.borrow_mut().items = Some(list.clone());
        list
    }

    /// Whether a newer version of row `it` is out.
    fn ft_update(&self, it: &Item) -> bool {
        matches!(&it.what, What::Pkg(p, ..) if self.pkg_update(p).is_some())
    }

    /// The rows the filters leave.
    fn ft_listed(&self, items: &[Item], get: &dyn Fn(&str) -> String) -> Vec<usize> {
        let tag = self.ft.borrow().tag;
        let mut list = self.ft_untagged(items, get);
        list.retain(|&k| tag.is_none_or(|t| items[k].tag == t));
        if self.ft.borrow().show == Show::Installed {
            on_first(&mut list, items, get);
        }
        list
    }

    /// The rows the filters leave, whatever their tag.
    fn ft_untagged(&self, items: &[Item], get: &dyn Fn(&str) -> String) -> Vec<usize> {
        let ui = self.ft.borrow();
        items
            .iter()
            .enumerate()
            .filter(|(_, it)| match ui.show {
                Show::All => true,
                Show::On => it.on(get),
                Show::Installed => matches!(it.what, What::Pkg(..)),
                Show::New => matches!(it.what, What::Offer(..)),
                Show::Updates => self.ft_update(it),
            })
            .filter(|(_, it)| matches(&it.text, &ui.query))
            .map(|(k, _)| k)
            .collect()
    }

    /// All, On, Installed and Not installed (and Updates while there are any), with their labels.
    fn ft_shows(&self, items: &[Item]) -> Vec<(Show, String)> {
        let mut out = vec![
            (Show::All, "All".to_string()),
            (Show::On, "On".to_string()),
            (Show::Installed, "Installed".to_string()),
            (Show::New, "Not installed".to_string()),
        ];
        let n = items.iter().filter(|it| self.ft_update(it)).count();
        if n > 0 || self.ft.borrow().show == Show::Updates {
            out.push((Show::Updates, format!("Updates ({n})")));
        }
        out
    }

    /// The tags that have something under them.
    fn ft_tags(items: &[Item]) -> Vec<usize> {
        (0..=TAGS.len()).filter(|t| items.iter().any(|i| i.tag == *t)).collect()
    }

    fn ft_width(&self, s: &str, small: bool) -> f32 {
        let Some(m) = &self.measure else { return s.len() as f32 * 6.5 };
        self.ft.borrow().size(hash_of((s, small)), || m.width(s, if small { &m.small } else { &m.body }))
    }

    /// How many lines `s` takes in the small text, wrapped to `w`.
    fn ft_lines(&self, s: &str, w: f32) -> usize {
        let Some(m) = &self.measure else { return 1 };
        self.ft.borrow().size(hash_of((s, w.to_bits())), || m.lines(s, &m.small, w) as f32) as usize
    }

    /// Where the search box and, at its right, the tags' drop-down go.
    fn ft_bar(&self, x: f32, y: f32, w: f32) -> (Rect, Rect) {
        // (As wide as its longest choice, so it stays put whatever's picked.)
        let longest = (0..=TAGS.len()).map(tag_name).chain([EVERY_TAG]).map(|t| self.ft_width(t, false));
        let tw = (longest.fold(0.0, f32::max) + 52.0).ceil();
        ((x, y, (w - tw - GAP_X).max(80.0), BAR_H), (x + w - tw, y, tw, BAR_H))
    }

    /// Where All / On / Installed / Not installed go on the line under it.
    fn ft_segs(&self, items: &[Item], x: f32, y: f32, w: f32) -> Vec<(Show, String, Rect)> {
        let shows = self.ft_shows(items);
        // Closer together where a narrow window would have them under Add your own.
        let words: f32 = shows.iter().map(|(_, l)| self.ft_width(l, false).ceil()).sum();
        let room = w - self.ft_own(x, y, w).2 - GAP_X;
        let pad = ((room - words) / shows.len() as f32).floor().clamp(12.0, 28.0);
        let mut sx = x;
        let place = |(show, label): (Show, String)| {
            let sw = self.ft_width(&label, false).ceil() + pad;
            sx += sw;
            (show, label, (sx - sw, y, sw, BAR_H))
        };
        shows.into_iter().map(place).collect()
    }

    /// The line about a row: what it does, or (in its colour) what's being
    /// done to it, what just happened, or what's wrong.
    fn ft_line(&self, it: &Item) -> (String, Color, usize) {
        let bad = Color(1.0, 0.6, 0.5, 1.0);
        let id = it.package();
        if !id.is_empty() {
            let (busy, said) = {
                let ui = self.pkg.borrow();
                (ui.busy_on.as_deref() == Some(id), ui.status.clone().filter(|s| s.on.as_deref() == Some(id)))
            };
            if let Some(text) = self.pkg_progress().filter(|_| busy) {
                return (text, readable(theme::accent()), 1);
            }
            if let Some(s) = said {
                return (s.text, if s.wrong { bad } else { Color::white(0.8) }, 2);
            }
            if let Some(text) = &it.problem {
                return (text.clone(), bad, 2);
            }
        }
        (it.about().to_string(), Color::white(0.6), 2)
    }

    /// The buttons at the right of row `k`, `h` tall at (x, y), from the
    /// right, and where its switch goes (none: it isn't installed).
    fn ft_buttons(&self, i: usize, k: usize, it: &Item, (x, y, w, h): Rect, on: bool) -> (Vec<Button>, Option<Rect>) {
        let mut list: Vec<(Hit, &str, Look)> = Vec::new();
        let mut switch = Some((x + w - PAD - 40.0, y + (h - 20.0) / 2.0, 40.0, 20.0));
        match &it.what {
            What::Built(c) => {
                if home(c) != tree::FEATURES {
                    list.push((Hit::Ft(i, FtPart::Settings(k)), "Settings", Look::Word));
                }
            }
            What::Pkg(p, n, _) => {
                if self.pkg_update(p).is_some() {
                    list.push((Hit::Pkg(i, PkgPart::Update(*n)), "Update", Look::Primary));
                }
                if on && packages::has_settings(p) {
                    // Packages that sign in to something are set up here first.
                    let label = if it.set_up { "Set up" } else { "Settings" };
                    list.push((Hit::Pkg(i, PkgPart::Settings(*n)), label, Look::Word));
                } else if on && packages::role(&p.m.role).is_some() {
                    list.push((Hit::Ft(i, FtPart::Settings(k)), "Settings", Look::Word));
                }
            }
            What::Offer(_, n) => {
                switch = None;
                let look = if self.pkg.borrow().busy.is_some() { Look::Plain } else { Look::Primary };
                list.push((Hit::Pkg(i, PkgPart::Get(*n)), "Install", look));
            }
        }
        if self.ft_more(it, w) {
            let open = self.ft.borrow().panels.iter().any(|(p, open, _)| *open && *p == it.id());
            let label = match (open, it.art()) {
                (true, _) => "Hide",
                (_, Some(_)) => "Preview",
                _ => "Details",
            };
            list.push((Hit::Ft(i, FtPart::Panel(k)), label, Look::Word));
        }
        // (The switch's room first.)
        let mut rx = x + w - PAD - if switch.is_some() { 40.0 + 12.0 } else { 0.0 };
        let mut out = Vec::new();
        for (hit, label, look) in list {
            let bw = match look {
                Look::Word => (self.ft_width(label, false) + 16.0).ceil(),
                _ => (self.ft_width(label, false) + 28.0).ceil().max(80.0),
            };
            rx -= bw;
            out.push(Button { hit, at: (rx, y + (h - 32.0) / 2.0, bw, 32.0), label: label.to_string(), look });
            rx -= if look == Look::Word { 2.0 } else { 8.0 };
        }
        (out, switch)
    }

    /// Whether what a package says about itself is too long for its row.
    fn ft_long(&self, m: &packages::Manifest, w: f32) -> bool {
        // (The narrowest its text gets: beside Update, Settings, Details and a switch.)
        self.ft_lines(&m.description, (w * 0.5).max(60.0)) > 2
    }

    /// Whether a row has a panel to open.
    fn ft_more(&self, it: &Item, w: f32) -> bool {
        match &it.what {
            What::Offer(m, _) => {
                !m.widgets.is_empty() || m.options.iter().any(|o| o.secret()) || self.ft_long(m, w)
            }
            _ => true,
        }
    }

    /// What's in a row's panel, `w` wide (None: nothing to show).
    fn ft_panel(&self, it: &Item, w: f32, on: bool) -> Option<Panel> {
        let all = w - TEXT_X - PAD;
        let pic = it.art().map(|_| {
            let pw = PIC_W.min(all);
            (TEXT_X, 4.0, pw, (pw * PIC_K).round())
        });
        let mut texts: Vec<(String, f32)> = Vec::new();
        let mut actions = 0;
        if let Some(m) = it.manifest() {
            if !m.widgets.is_empty() {
                let cards = m.widgets.iter().map(|w| w.name.as_str()).collect::<Vec<_>>().join(", ");
                texts.push((format!("Widgets: {cards}"), 0.55));
            }
        }
        match &it.what {
            What::Built(_) => {}
            What::Pkg(p, n, _) => {
                texts.push((self.pkg_state(p), 0.55));
                actions = self.pkg_actions(p, *n, on).len();
            }
            What::Offer(m, _) => {
                if m.options.iter().any(|o| o.secret()) {
                    texts.push(("Has settings to fill in once it's installed.".into(), 0.55));
                }
            }
        }
        if pic.is_none() && texts.is_empty() {
            return None;
        }
        // Beside the picture if there's room, else under it.
        let (x, tw, mut y) = match pic {
            Some((_, _, pw, _)) if all - pw - PAD >= 200.0 => (TEXT_X + pw + PAD, all - pw - PAD, 4.0),
            Some((_, py, _, ph)) => (TEXT_X, all, py + ph + 8.0),
            None => (TEXT_X, all, 0.0),
        };
        let lines = texts
            .into_iter()
            .map(|(text, bright)| {
                let n = self.ft_lines(&text, tw);
                let (top, h) = (y, n as f32 * LINE_H + 2.0);
                y += h + 6.0;
                (top, h, text, bright)
            })
            .collect();
        let badges_y = y;
        if !it.badges().is_empty() {
            y += 26.0;
        }
        let buttons_y = y + 4.0;
        if actions > 0 {
            y = buttons_y + 32.0;
        }
        let h = y.max(pic.map_or(0.0, |(_, py, _, ph)| py + ph)) + 14.0;
        Some(Panel { h, pic, x, w: tw, lines, badges_y, buttons_y })
    }

    /// The buttons of a package's panel, whose top left is (x, y).
    fn ft_actions(&self, i: usize, it: &Item, panel: &Panel, x: f32, y: f32, on: bool) -> Vec<Button> {
        let What::Pkg(p, n, _) = &it.what else { return Vec::new() };
        let mut bx = x + panel.x;
        self.pkg_actions(p, *n, on)
            .into_iter()
            .map(|(part, label)| {
                let bw = 92.0;
                let look = if label.ends_with('?') { Look::Primary } else { Look::Plain };
                let at = (bx, y + panel.buttons_y, bw, 32.0);
                bx += bw + 8.0;
                Button { hit: Hit::Pkg(i, part), at, label: label.into(), look }
            })
            .collect()
    }

    /// The room a row has for its text: up to its buttons.
    fn ft_text_w(&self, i: usize, k: usize, it: &Item, w: f32, on: bool) -> f32 {
        let (buttons, switch) = self.ft_buttons(i, k, it, (0.0, 0.0, w, ROW_H), on);
        let left = buttons.iter().map(|b| b.at.0).chain(switch.map(|s| s.0)).fold(w - PAD, f32::min);
        (left - 12.0 - TEXT_X).max(40.0)
    }

    /// How tall a row is without its panel. What a package says about itself
    /// can be a paragraph: two lines of it show, and the rest as its panel opens.
    fn ft_row_h(&self, i: usize, k: usize, it: &Item, w: f32, on: bool) -> f32 {
        let (text, _, most) = self.ft_line(it);
        // (How far a job is changes as it goes: it stays on one line.)
        if most == 1 {
            return ROW_H;
        }
        let all = self.ft_lines(&text, self.ft_text_w(i, k, it, w, on));
        let more = all.saturating_sub(most) as f32 * self.ft.borrow().open(&it.id(), self.motion.get());
        ROW_H + ((all.min(most) - 1) as f32 + more) * LINE_H
    }

    /// Where everything on the page goes, `w` wide.
    fn ft_placed(&self, w: f32, get: &dyn Fn(&str) -> String) -> Rc<Placed> {
        let known = self.pkg_updates_known();
        if let Some((pw, pk, placed)) = &self.ft.borrow().placed {
            if *pw == w.to_bits() && *pk == known {
                return placed.clone();
            }
        }
        let items = self.ft_items(get);
        let listed = self.ft_listed(&items, get);
        let mut blocks = Vec::new();
        let mut y = 0.0;
        let mut add = |b: Block, h: f32, gap: f32| {
            blocks.push((b, y, h));
            y += h + gap;
        };
        add(Block::Bar, BAR_H, 8.0);
        add(Block::Filters, BAR_H, 12.0);
        let orphan = {
            let ui = self.pkg.borrow();
            let on = ui.busy_on.as_deref().or(ui.status.as_ref().and_then(|s| s.on.as_deref()));
            on.is_some_and(|id| !listed.iter().any(|&k| items[k].package() == id))
        };
        if orphan {
            add(Block::Status, 24.0, 4.0);
        }
        let motion = self.motion.get();
        let heads = self.ft.borrow().show == Show::Installed;
        let mut head = None;
        for &k in &listed {
            let it = &items[k];
            let on = it.on(get);
            if heads && head.replace(on) != Some(on) {
                add(Block::Head(on), HEAD_H, 2.0);
            }
            let open = self.ft.borrow().open(&it.id(), motion);
            let panel = if open > 0.0 { self.ft_panel(it, w, on).map_or(0.0, |p| p.h * open) } else { 0.0 };
            add(Block::Item(k), self.ft_row_h(0, k, it, w, on) + panel, GAP);
        }
        if listed.is_empty() {
            add(Block::None, 110.0, 0.0);
        }
        let placed = Rc::new(Placed { blocks, h: y });
        let find = self.ft_bar(0.0, 0.0, w).0;
        let mut ui = self.ft.borrow_mut();
        ui.find = find;
        ui.placed = Some((w.to_bits(), known, placed.clone()));
        placed
    }

    /// The Features row's height.
    pub(super) fn ft_height(&self, get: &dyn Fn(&str) -> String) -> f32 {
        self.ft_placed(self.content_w(), get).h
    }

    /// Where the search box's text box goes on row `i`: only while it's
    /// typed in or holds something (until then its hint is drawn there).
    pub(super) fn ft_find_rect(&self, i: usize) -> Option<Rect> {
        let (x, y, ..) = self.ctl_rect(i, &Ctl::Features);
        let ui = self.ft.borrow();
        let (fx, fy, fw, fh) = ui.find;
        (ui.typing || !ui.query.is_empty()).then_some((x + fx + 30.0, y + fy + 2.0, fw - 30.0 - 30.0, fh - 4.0))
    }

    /// What the search box holds (for its text box, when it's made).
    pub(super) fn ft_query(&self) -> String {
        self.ft.borrow().query.clone()
    }

    fn ft_edit(&self) -> Option<HWND> {
        self.edits.iter().find(|(_, key, _)| *key == FIND).map(|(h, ..)| *h)
    }

    /// The search box was left: empty, it goes back to its hint.
    pub(super) fn ft_left(&self) {
        self.ft.borrow_mut().typing = false;
        self.place_edits();
        self.redraw();
    }

    /// A text box of the window's changed as it was typed in: the search box lists what matches.
    pub fn box_typed(&mut self, edit: HWND) {
        if self.ft_edit() != Some(edit) {
            return;
        }
        let text = edit_text(edit).trim().to_string();
        if self.ft.borrow().query != text {
            self.ft_said();
            self.ft.borrow_mut().query = text;
            self.hovered = None;
            self.invalidate();
        }
    }

    /// Panels opening and closing: true while the page needs frames.
    pub(super) fn ft_tick(&self) -> bool {
        let mut ui = self.ft.borrow_mut();
        let moving = ui.moving();
        // (Once more after the last step, for where it ends up.)
        let step = moving || ui.moved;
        ui.moved = moving;
        if step {
            ui.panels.retain(|(_, open, at)| *open || at.elapsed().as_secs_f32() < OPEN_S);
            ui.placed = None;
            self.fit_dirty.set(true);
        }
        step
    }

    /// Whether a panel's picture is playing.
    pub(super) fn ft_playing(&self, get: &dyn Fn(&str) -> String) -> bool {
        let Some(i) = self.rows().iter().position(|r| matches!(r.ctl, Ctl::Features)) else { return false };
        let items = self.ft_items(get);
        items.iter().enumerate().any(|(k, it)| it.art().is_some_and(|a| self.ft_play(i, k, it, a) > 0.0))
    }

    /// How far through its animation the picture in row `k`'s panel is
    /// (0: still): once as it opens, and while the pointer's on it.
    fn ft_play(&self, i: usize, k: usize, it: &Item, art: Art) -> f32 {
        if !library::moves(art) || !self.motion.get() {
            return 0.0;
        }
        let since = {
            let ui = self.ft.borrow();
            let id = it.id();
            match ui.panels.iter().find(|(p, open, _)| *open && *p == id) {
                Some((_, _, at)) => at.elapsed().as_secs_f32(),
                None => return 0.0,
            }
        };
        if since < PLAY_S {
            return (since / PLAY_S).max(0.001);
        }
        self.play(Hit::Ft(i, FtPart::Picture(k)))
    }

    /// Draws the page in `area` (row `i`).
    pub(super) fn paint_features(
        &self,
        p: &Painter,
        f: &Fonts,
        i: usize,
        area: Rect,
        get: &dyn Fn(&str) -> String,
        wall: Option<&ID2D1Bitmap>,
    ) {
        let (x, w) = (area.0, area.2);
        let items = self.ft_items(get);
        let placed = self.ft_placed(w, get);
        for &(b, at, h) in &placed.blocks {
            let y = area.1 + at;
            if y + h < 0.0 || y > self.ch {
                continue;
            }
            match b {
                Block::Bar => self.ft_paint_bar(p, f, i, x, y, w),
                Block::Filters => {
                    let n = placed.blocks.iter().filter(|(b, ..)| matches!(b, Block::Item(_))).count();
                    let (every, installed) = {
                        let ui = self.ft.borrow();
                        (ui.tag.is_none() && ui.query.is_empty(), ui.show == Show::Installed)
                    };
                    let on = |pkg: bool| {
                        items.iter().filter(|it| it.on(get) && (!pkg || matches!(it.what, What::Pkg(..)))).count()
                    };
                    let text = if n == items.len() {
                        format!("{n} features, {} on", on(false))
                    } else if every && installed {
                        format!("{n} packages, {} on", on(true))
                    } else {
                        format!("{n} of {}", items.len())
                    };
                    self.ft_paint_filters(p, f, i, &items, &text, (x, y, w));
                }
                Block::Status => {
                    let said = self.pkg.borrow().status.clone();
                    if let Some(text) = self.pkg_progress() {
                        p.text(&text, &f.small, x + 2.0, y, w - 4.0, h, Align::Left, readable(theme::accent()));
                    } else if let Some(s) = said {
                        let c = if s.wrong { Color(1.0, 0.6, 0.5, 1.0) } else { Color::white(0.8) };
                        p.text(&s.text, &f.small, x + 2.0, y, w - 4.0, h, Align::Left, c);
                    }
                }
                Block::Head(on) => {
                    let text = if on { "On" } else { "Off" };
                    p.text(text, &f.label, x + 2.0, y, w - 4.0, h, Align::Left, Color::white(0.8));
                }
                Block::Item(k) => self.ft_paint_item(p, f, i, k, &items[k], (x, y, w, h), get, wall),
                Block::None => {
                    let c = Color::white(0.6);
                    p.text("Nothing matches that.", &f.body, x, y + 24.0, w, 22.0, Align::Center, c);
                    let at = self.ft_all(x, y, w);
                    self.ft_word(p, f, Hit::Ft(i, FtPart::All), "Show everything", at);
                }
            }
        }
    }

    /// Where Add your own is, at the right of the line under the search box.
    fn ft_own(&self, x: f32, y: f32, w: f32) -> Rect {
        let ow = (self.ft_width(OWN, false) + 28.0).ceil();
        (x + w - ow, y, ow, BAR_H)
    }

    /// Where Show everything is when nothing matches.
    fn ft_all(&self, x: f32, y: f32, w: f32) -> Rect {
        (x + (w - 140.0) / 2.0, y + 50.0, 140.0, 30.0)
    }

    /// A word to click, in the accent colour.
    fn ft_word(&self, p: &Painter, f: &Fonts, hit: Hit, label: &str, (x, y, w, h): Rect) {
        let lit = self.glow(hit);
        if lit > 0.0 {
            p.rrect(x, y, w, h, 5.0, Color::white(0.06 * lit));
        }
        let held = if self.pressed == Some(hit) { 0.7 } else { 0.9 + 0.1 * lit };
        p.text(label, &f.body, x, y, w, h, Align::Center, readable(theme::accent()).alpha(held));
    }

    /// The search box and the tags' drop-down.
    fn ft_paint_bar(&self, p: &Painter, f: &Fonts, i: usize, x: f32, y: f32, w: f32) {
        let ((bx, by, bw, bh), tags) = self.ft_bar(x, y, w);
        let (query, typing, tag) = {
            let ui = self.ft.borrow();
            (ui.query.clone(), ui.typing, ui.tag)
        };
        // The search box, as the one over the sidebar (its text box sits on it while it's in use).
        p.rrect(bx, by, bw, bh, 5.0, super::BOX_BG);
        p.stroke_rrect(bx + 0.5, by + 0.5, bw - 1.0, bh - 1.0, 5.0, Color::white(0.06), 1.0);
        let line = mix(Color::white(0.16), theme::accent(), self.fade(FIND, 0, typing));
        p.rrect(bx + 1.0, by + bh - 1.0, bw - 2.0, 1.0, 0.5, line);
        p.stroke_circle(bx + 17.0, by + 17.0, 5.0, Color::white(0.55), 1.5);
        p.line(bx + 20.5, by + 20.5, bx + 24.0, by + 24.0, Color::white(0.55), 1.5);
        if query.is_empty() && !typing {
            p.text("Search features", &f.body, bx + 36.0, by, bw - 44.0, bh, Align::Left, Color::white(0.5));
        }
        if !query.is_empty() {
            let (cx, cy) = (bx + bw - 17.0, by + bh / 2.0);
            let lit = self.glow(Hit::Ft(i, FtPart::Clear));
            p.circle(cx, cy, 11.0, Color::white(0.08 * lit));
            let c = Color::white(0.6 + 0.3 * lit);
            p.line(cx - 4.0, cy - 4.0, cx + 4.0, cy + 4.0, c, 1.4);
            p.line(cx - 4.0, cy + 4.0, cx + 4.0, cy - 4.0, c, 1.4);
        }
        // The tag listed, in a drop-down box like Windows' (lit up while it leaves anything out).
        let (cx, cy, cw, ch) = tags;
        let hit = Hit::Ft(i, FtPart::Tags);
        let lit = self.glow(hit);
        p.rrect(cx, cy, cw, ch, 5.0, Color::white(if self.pressed == Some(hit) { 0.035 } else { 0.06 + 0.035 * lit }));
        let on = self.fade(ROW, 0, tag.is_some());
        let line = mix(Color::white(0.08), readable(theme::accent()), on);
        p.stroke_rrect(cx + 0.5, cy + 0.5, cw - 1.0, ch - 1.0, 5.0, line, 1.0);
        let label = tag.map_or(EVERY_TAG, tag_name);
        p.text(label, &f.body, cx + 12.0, cy, cw - 40.0, ch, Align::Left, Color::white(0.9));
        let (vx, vy) = (cx + cw - 18.0, cy + ch / 2.0);
        p.line(vx - 4.0, vy - 2.0, vx, vy + 2.0, Color::white(0.6), 1.5);
        p.line(vx, vy + 2.0, vx + 4.0, vy - 2.0, Color::white(0.6), 1.5);
    }

    /// The line under the search box; `count` is how many are listed.
    fn ft_paint_filters(&self, p: &Painter, f: &Fonts, i: usize, items: &[Item], count: &str, (x, y, w): (f32, f32, f32)) {
        let show = self.ft.borrow().show;
        // All / On / Not installed, as Settings' segmented buttons are.
        let segs = self.ft_segs(items, x, y, w);
        let (Some(first), Some(last)) = (segs.first(), segs.last()) else { return };
        let (sx, sw) = (first.2 .0, last.2 .0 + last.2 .2 - first.2 .0);
        p.rrect(sx, y, sw, BAR_H, 6.0, Color::white(0.06));
        p.stroke_rrect(sx + 0.5, y + 0.5, sw - 1.0, BAR_H - 1.0, 6.0, Color::white(0.10), 1.0);
        for (k, (s, label, (gx, gy, gw, gh))) in segs.iter().enumerate() {
            let on = self.fade(FIND, 1 + k, *s == show);
            let lit = self.glow(Hit::Ft(i, FtPart::Show(*s)));
            if on > 0.0 {
                p.rrect(gx + 3.0, gy + 3.0, gw - 6.0, gh - 6.0, 4.0, theme::accent().alpha(on));
            }
            let c = Color::white((0.75 + 0.15 * lit).max(on));
            p.text(label, &f.body, *gx, *gy, *gw, *gh, Align::Center, c);
        }
        let own = self.ft_own(x, y, w);
        let left = sx + sw + 14.0;
        // (A narrow window has no room for the count.)
        if left + self.ft_width(count, true) + 8.0 <= own.0 {
            p.text(count, &f.small, left, y, own.0 - left, BAR_H, Align::Left, Color::white(0.55));
        }
        let hit = Hit::Ft(i, FtPart::Own);
        self.ft_paint_button(p, f, &Button { hit, at: own, label: OWN.into(), look: Look::Plain });
    }

    /// Where row `it`'s tag goes, after its name (None: no room for it).
    fn ft_tag_rect(&self, it: &Item, x: f32, y: f32, tw: f32) -> Option<Rect> {
        let at = self.ft_width(it.name(), false) + 10.0;
        let w = (self.ft_width(tag_name(it.tag), true) + 14.0).ceil();
        (at + w <= tw).then_some((x + TEXT_X + at.ceil(), y + 12.0, w, 18.0))
    }

    #[allow(clippy::too_many_arguments)]
    fn ft_paint_item(
        &self,
        p: &Painter,
        f: &Fonts,
        i: usize,
        k: usize,
        it: &Item,
        (x, y, w, h): Rect,
        get: &dyn Fn(&str) -> String,
        wall: Option<&ID2D1Bitmap>,
    ) {
        let on = it.on(get);
        let accent = theme::accent();
        let row_h = self.ft_row_h(i, k, it, w, on);
        self.card(p, x, y, w, h, 6.0, 0.0);
        if !theme::layers() {
            p.stroke_rrect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, 6.0, Color(0.0, 0.0, 0.0, 0.22), 1.0);
        }
        let id = it.package();
        let lit_up = {
            let ui = self.pkg.borrow();
            ui.lit.as_ref().is_some_and(|(l, t)| !id.is_empty() && l == id && t.elapsed().as_secs_f32() < LIT_S)
        };
        if lit_up {
            p.stroke_rrect(x + 1.0, y + 1.0, w - 2.0, h - 2.0, 6.0, accent, 2.0);
        }
        let ink = if on { readable(accent) } else { Color::white(0.6) };
        let (cx, cy) = (x + 30.0, y + row_h / 2.0);
        let glyph = match &it.what {
            What::Built(c) => library::glyph(c.art),
            What::Pkg(p, ..) => p.glyph(),
            What::Offer(m, _) => packages::glyph(&m.icon),
        };
        match &it.what {
            What::Built(c) if glyph == 0 => page_icon(p, f, tree::page_for(c.page), cx, cy, ink),
            _ => crate::ui::fluent(p, f, glyph, cx, cy, 16.0, ink, || {}),
        }
        // Its name, its tag, and the line about it.
        let tw = self.ft_text_w(i, k, it, w, on);
        p.text(it.name(), &f.body, x + TEXT_X, y + 11.0, tw, 20.0, Align::Left, Color::white(0.95));
        if let Some((gx, gy, gw, gh)) = self.ft_tag_rect(it, x, y, tw) {
            let lit = self.glow(Hit::Ft(i, FtPart::RowTag(k)));
            p.rrect(gx, gy, gw, gh, gh / 2.0, Color::white(0.06 + 0.05 * lit));
            let c = Color::white(0.6 + 0.3 * lit);
            p.text(tag_name(it.tag), &f.small, gx, gy, gw, gh, Align::Center, c);
        }
        let (text, tone, most) = self.ft_line(it);
        if most == 1 {
            p.text(&text, &f.small, x + TEXT_X, y + 32.0, tw, 18.0, Align::Left, tone);
        } else {
            p.text_wrap(&text, &f.small, x + TEXT_X, y + 33.0, tw, row_h - ROW_H + LINE_H + 2.0, tone);
        }
        let (buttons, switch) = self.ft_buttons(i, k, it, (x, y, w, row_h), on);
        for b in &buttons {
            self.ft_paint_button(p, f, b);
        }
        if let Some((sx, sy, ..)) = switch {
            let (key, hit) = match &it.what {
                What::Pkg(p, n, _) => (knob_key(p), Hit::Pkg(i, PkgPart::Switch(*n))),
                What::Built(c) => (c.key, Hit::Ft(i, FtPart::Switch(k))),
                What::Offer(..) => return,
            };
            // Eased, as the settings' own switches are.
            let t = {
                let mut knobs = self.knobs.borrow_mut();
                let e = knobs.entry(key).or_insert((on as u8 as f32, on as u8 as f32));
                e.1 = on as u8 as f32;
                ease(e.0)
            };
            let held = self.fade(key, FADE_KNOB, self.pressed == Some(hit));
            draw_switch(p, sx, sy, t, self.glow(hit), held);
        }
        // Its panel, as far open as it is.
        if h <= row_h + 0.5 {
            return;
        }
        let Some(panel) = self.ft_panel(it, w, on) else { return };
        let py = y + row_h;
        p.clip(x, py, w, h - row_h);
        if let (Some((ax, ay, aw, ah)), Some(art)) = (panel.pic, it.art()) {
            let (ax, ay) = (x + ax, py + ay);
            let t = self.ft_play(i, k, it, art);
            if t > 0.0 {
                library::art(p, f, art, ax, ay, aw, ah, t, get, wall);
            } else {
                self.thumb(p, hash_of((ROW, it.id(), wall.is_some())), ax, ay, aw, ah, |q, tw, th| {
                    library::art(q, f, art, 0.0, 0.0, tw, th, 0.0, get, wall)
                });
            }
            p.stroke_rrect(ax + 0.5, ay + 0.5, aw - 1.0, ah - 1.0, 4.0, Color::white(0.10), 1.0);
        }
        for (ly, lh, text, bright) in &panel.lines {
            p.text_wrap(text, &f.small, x + panel.x, py + ly, panel.w, *lh, Color::white(*bright));
        }
        let mut bx = x + panel.x;
        for b in it.badges() {
            let bw = self.ft_width(b, true) + 16.0;
            p.rrect(bx, py + panel.badges_y, bw, 20.0, 10.0, Color(0.94, 0.70, 0.35, 0.14));
            let c = Color(0.96, 0.78, 0.5, 1.0);
            p.text(b, &f.small, bx, py + panel.badges_y, bw, 20.0, Align::Center, c);
            bx += bw + 6.0;
        }
        for b in self.ft_actions(i, it, &panel, x, py, on) {
            self.ft_paint_button(p, f, &b);
        }
        p.unclip();
    }

    fn ft_paint_button(&self, p: &Painter, f: &Fonts, b: &Button) {
        let (x, y, w, h) = b.at;
        if b.look == Look::Word {
            self.ft_word(p, f, b.hit, &b.label, b.at);
            return;
        }
        let held = self.pressed == Some(b.hit);
        let lit = self.glow(b.hit);
        let fill = if b.look == Look::Primary {
            theme::accent().alpha(if held { 0.8 } else { 0.9 + 0.1 * lit })
        } else {
            Color::white(if held { 0.035 } else { 0.06 + 0.035 * lit })
        };
        p.rrect(x, y, w, h, 5.0, fill);
        p.stroke_rrect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, 5.0, Color::white(0.08), 1.0);
        p.text(&b.label, &f.body, x, y, w, h, Align::Center, Color::white(0.95));
    }

    /// What the pointer's on in the Features row `i`.
    pub(super) fn ft_hit(&self, i: usize, area: Rect, lx: f32, ly: f32, get: &dyn Fn(&str) -> String) -> Option<Hit> {
        let (x, w) = (area.0, area.2);
        if lx < x || lx >= x + w {
            return None;
        }
        let placed = self.ft_placed(w, get);
        let &(b, at, _) = placed.blocks.iter().find(|&&(_, at, h)| ly >= area.1 + at && ly < area.1 + at + h)?;
        let y = area.1 + at;
        let items = self.ft_items(get);
        let part = match b {
            Block::Bar => {
                let (find, tags) = self.ft_bar(x, y, w);
                if inside(find, lx, ly) {
                    let clear = !self.ft.borrow().query.is_empty() && lx >= find.0 + find.2 - 30.0;
                    Some(if clear { FtPart::Clear } else { FtPart::Find })
                } else {
                    inside(tags, lx, ly).then_some(FtPart::Tags)
                }
            }
            Block::Filters => {
                let segs = self.ft_segs(&items, x, y, w);
                let show = segs.iter().find(|(.., r)| inside(*r, lx, ly)).map(|(s, ..)| FtPart::Show(*s));
                show.or_else(|| inside(self.ft_own(x, y, w), lx, ly).then_some(FtPart::Own))
            }
            Block::None => inside(self.ft_all(x, y, w), lx, ly).then_some(FtPart::All),
            Block::Status | Block::Head(_) => None,
            Block::Item(k) => {
                let it = &items[k];
                let on = it.on(get);
                let row_h = self.ft_row_h(i, k, it, w, on);
                if ly >= y + row_h {
                    let panel = self.ft_panel(it, w, on)?;
                    let top = y + row_h;
                    let buttons = self.ft_actions(i, it, &panel, x, top, on);
                    if let Some(b) = buttons.iter().find(|b| inside(b.at, lx, ly)) {
                        return Some(b.hit);
                    }
                    let (ax, ay, aw, ah) = panel.pic?;
                    return inside((x + ax, top + ay, aw, ah), lx, ly).then_some(Hit::Ft(i, FtPart::Picture(k)));
                }
                let (buttons, switch) = self.ft_buttons(i, k, it, (x, y, w, row_h), on);
                if let Some(b) = buttons.iter().find(|b| inside(b.at, lx, ly)) {
                    return Some(b.hit);
                }
                if switch.is_some_and(|(sx, sy, sw, sh)| inside((sx - 6.0, sy - 8.0, sw + 12.0, sh + 16.0), lx, ly)) {
                    return Some(match &it.what {
                        What::Pkg(_, n, _) => Hit::Pkg(i, PkgPart::Switch(*n)),
                        _ => Hit::Ft(i, FtPart::Switch(k)),
                    });
                }
                let tw = self.ft_text_w(i, k, it, w, on);
                self.ft_tag_rect(it, x, y, tw).filter(|r| inside(*r, lx, ly)).map(|_| FtPart::RowTag(k))
            }
        };
        part.map(|part| Hit::Ft(i, part))
    }

    /// Something on the page was pressed: what to change.
    pub(super) fn ft_press(&mut self, i: usize, part: FtPart, get: &dyn Fn(&str) -> String) -> Option<Change> {
        let items = self.ft_items(get);
        let mut change = None;
        match part {
            FtPart::Find => {
                self.ft.borrow_mut().typing = true;
                self.place_edits();
                if let Some(e) = self.ft_edit() {
                    unsafe {
                        let _ = SetFocus(Some(e));
                    }
                }
                self.redraw();
                return None;
            }
            FtPart::Picture(_) => return None,
            FtPart::Clear => self.ft_find(""),
            FtPart::Show(s) => {
                self.ft_said();
                self.ft.borrow_mut().show = s;
            }
            FtPart::Tags => {
                self.ft_ask(i, &items, get);
                return None;
            }
            FtPart::RowTag(k) => {
                self.ft_said();
                self.ft.borrow_mut().tag = Some(items.get(k)?.tag);
                self.scroll_to = 0.0;
            }
            FtPart::Own => {
                self.open_page(tree::PACKAGES, get);
                return None;
            }
            FtPart::All => self.ft_everything(),
            FtPart::Switch(k) => {
                let What::Built(c) = &items.get(k)?.what else { return None };
                change = c.flipped(get).map(|v| Change::Set(c.key, v));
            }
            FtPart::Panel(k) => {
                let id = items.get(k)?.id();
                let mut ui = self.ft.borrow_mut();
                let open = ui.panels.iter().any(|(p, open, _)| *open && *p == id);
                ui.panels.retain(|(p, ..)| *p != id);
                ui.panels.push((id, !open, Instant::now()));
            }
            FtPart::Settings(k) => {
                // The page its settings are on, its own setting lit up.
                let (page, key) = match &items.get(k)?.what {
                    What::Built(c) => (home(c), c.key),
                    What::Pkg(p, ..) => (tree::by_key(packages::role(&p.m.role)?.page)?, ""),
                    What::Offer(..) => return None,
                };
                self.scrolled.insert(self.section, self.scroll_to);
                self.jump(page, key, get);
                return None;
            }
        }
        debug_assert!(matches!(self.rows().get(i).map(|r| r.ctl.clone()), Some(Ctl::Features)));
        self.invalidate();
        change
    }

    /// Has the tags drop down from their box, each with how many it would list.
    fn ft_ask(&self, i: usize, items: &[Item], get: &dyn Fn(&str) -> String) {
        let (x, y, w, _) = self.ctl_rect(i, &Ctl::Features);
        let (bx, by, bw, bh) = self.ft_bar(x, y, w).1;
        let k = self.k;
        let mut a = POINT { x: (bx * k) as i32, y: (by * k) as i32 };
        let mut b = POINT { x: ((bx + bw) * k) as i32, y: ((by + bh) * k) as i32 };
        unsafe {
            let _ = ClientToScreen(self.hwnd, &mut a);
            let _ = ClientToScreen(self.hwnd, &mut b);
        }
        let list = tag_menu(&Self::ft_tags(items), self.ft.borrow().tag, &|t| {
            self.ft_untagged(items, get).iter().filter(|&&k| t.is_none_or(|t| items[k].tag == t)).count()
        });
        *ASKED.lock().unwrap_or_else(|e| e.into_inner()) =
            Some((list, RECT { left: a.x, top: a.y, right: b.x, bottom: b.y }));
        crate::winset::queue(TAG_PICK);
    }

    /// Tag `t` was picked from the drop-down (None: all of them).
    pub fn tag_picked(&mut self, t: Option<usize>) {
        self.ft_said();
        self.ft.borrow_mut().tag = t;
        self.hovered = None;
        self.invalidate();
    }

    /// Another list was asked for: what just happened to a package is old news.
    fn ft_said(&self) {
        let mut ui = self.pkg.borrow_mut();
        if ui.status.as_ref().is_some_and(|s| s.on.is_some()) {
            ui.status = None;
        }
    }

    /// Puts `text` in the search box.
    fn ft_find(&self, text: &str) {
        self.ft.borrow_mut().query = text.to_string();
        if let Some(e) = self.ft_edit() {
            unsafe {
                let _ = SetWindowTextW(e, &windows::core::HSTRING::from(text));
            }
        }
        self.place_edits();
    }

    /// Takes every filter off.
    fn ft_everything(&self) {
        {
            let mut ui = self.ft.borrow_mut();
            ui.show = Show::All;
            ui.tag = None;
        }
        self.ft_find("");
    }

    /// Shows package `id`'s row on the Features page, which is open:
    /// scrolled to, and outlined for a moment.
    pub(super) fn ft_light(&mut self, id: &str, get: &dyn Fn(&str) -> String) {
        self.pkg.borrow_mut().lit = Some((id.to_string(), Instant::now()));
        self.ft_everything();
        self.invalidate();
        self.refit(get, crate::update::current());
        let placed = self.ft_placed(self.content_w(), get);
        let items = self.ft_items(get);
        let row = placed.blocks.iter().find(|(b, ..)| matches!(b, Block::Item(k) if items[*k].package() == id));
        if let Some(&(_, at, _)) = row {
            self.scroll_to = (at - 60.0).clamp(0.0, self.max_scroll());
        }
    }

    /// Settings opened on the Features page for package `n` of `packages::all()`.
    pub fn light_package(&mut self, n: usize, get: &dyn Fn(&str) -> String) {
        self.pkg.borrow_mut().forget();
        if let Some(p) = packages::all().get(n) {
            self.ft_light(&p.m.id, get);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn list(pkgs: Vec<Package>, off: &[String]) -> Vec<Item> {
        items(pkgs, off, &|k: &str| if k == "clips" { "true".into() } else { Config::default().get(k) })
    }

    fn installed(id: &str) -> Package {
        Package { m: catalog::get(id).unwrap().clone(), dir: Some("nowhere".into()), dev: None }
    }

    #[test]
    fn everything_is_in_one_list_with_a_tag() {
        let all = list(vec![installed("steam")], &[]);
        for c in library::FEATURES.iter().filter(|c| shown(c.page, c.key, &|k: &str| Config::default().get(k))) {
            assert_eq!(all.iter().filter(|i| i.id() == c.key).count(), 1, "{}", c.key);
        }
        // Every one of Cascade's own packages is there once, installed or not.
        for m in catalog::all() {
            let rows: Vec<&Item> = all.iter().filter(|i| i.package() == m.id).collect();
            assert_eq!(rows.len(), 1, "{}", m.id);
            assert_eq!(matches!(rows[0].what, What::Pkg(..)), m.id == "steam");
        }
        // Built-in features all have a tag and a picture to preview.
        assert!(library::FEATURES.iter().all(|c| c.tag < TAGS.len()));
        assert!(all.iter().filter(|i| i.package().is_empty()).all(|i| i.art().is_some()));
        assert!(all.windows(2).all(|w| w[0].tag <= w[1].tag));
    }

    #[test]
    fn installing_a_package_doesnt_move_its_row() {
        let at = |l: &[Item]| l.iter().position(|i| i.package() == "discord");
        assert_eq!(at(&list(vec![], &[])), at(&list(vec![installed("discord")], &[])));
    }

    #[test]
    fn installed_packages_that_are_on_come_first() {
        let get = |k: &str| Config::default().get(k);
        let all = list(vec![installed("discord"), installed("steam"), installed("stocks")], &["steam".to_string()]);
        let mut rows: Vec<usize> = (0..all.len()).filter(|&k| matches!(all[k].what, What::Pkg(..))).collect();
        let before = rows.clone();
        on_first(&mut rows, &all, &get);
        assert_eq!(all[*rows.last().unwrap()].package(), "steam");
        // The others keep their order.
        let others = |l: &[usize]| l.iter().copied().filter(|&k| all[k].package() != "steam").collect::<Vec<_>>();
        assert_eq!(others(&rows), others(&before));
    }

    #[test]
    fn a_package_is_on_unless_turned_off() {
        let get = |k: &str| Config::default().get(k);
        let on = |l: &[Item]| l.iter().find(|i| i.package() == "steam").unwrap().on(&get);
        assert!(on(&list(vec![installed("steam")], &[])));
        assert!(!on(&list(vec![installed("steam")], &["steam".to_string()])));
        assert!(!on(&list(vec![], &[])));
    }

    #[test]
    fn a_package_without_a_tag_is_filed_under_other() {
        let mut p = installed("steam");
        // One of Cascade's own from before they had tags goes by the list's.
        p.m.tag = String::new();
        assert_eq!(tag_name(p.tag()), "Gaming");
        p.m.id = "someone-elses".into();
        assert_eq!(tag_name(p.tag()), "Other");
        assert!(Settings::ft_tags(&list(vec![p], &[])).contains(&TAGS.len()));
    }

    #[test]
    fn the_search_box_finds_by_name_tag_and_widgets() {
        let all = list(vec![], &[]);
        let found = |q: &str| all.iter().filter(|i| matches(&i.text, q)).map(|i| i.name().to_string()).collect::<Vec<_>>();
        assert!(found("wobbly").contains(&"Wobbly windows".to_string()));
        assert!(found("GAMING steam").contains(&"Steam".to_string()));
        assert!(found("wishlist").contains(&"Steam".to_string()));
        assert!(found("zzzzqq").is_empty());
        assert_eq!(found("  ").len(), all.len());
    }

    #[test]
    fn words_can_be_read_with_a_dark_accent() {
        for c in [Color(0.3, 0.3, 0.3, 1.0), Color(0.0, 0.0, 0.0, 1.0), Color(0.3, 0.3, 0.9, 1.0)] {
            assert!(brightness(readable(c)) > 0.59);
        }
        let light = Color(0.4, 0.8, 0.9, 1.0);
        assert_eq!(brightness(readable(light)), brightness(light));
    }

    #[test]
    fn the_tags_menu_gives_back_the_tag_picked() {
        let list = tag_menu(&[0, 3], Some(3), &|t| t.map_or(9, |t| t + 1));
        let items: Vec<&menu::Item> =
            list.iter().filter_map(|e| if let Entry::Item(i) = e { Some(i) } else { None }).collect();
        assert_eq!(items.iter().map(|i| picked_tag(i.id)).collect::<Vec<_>>(), [Some(None), Some(Some(0)), Some(Some(3))]);
        assert_eq!(items.iter().map(|i| i.checked).collect::<Vec<_>>(), [false, false, true]);
        assert_eq!(items[2].hint, "4");
        // Left without a pick: nothing changes.
        assert_eq!(picked_tag(0), None);
    }

    #[test]
    fn clips_shows_its_picture() {
        let clips = packages::all().into_iter().find(|p| p.m.role == "clips").unwrap();
        let all = list(vec![clips], &[]);
        assert_eq!(all.iter().find(|i| i.package() == "clips").unwrap().art(), Some(Art::Clips));
        // Only the package: its own switch isn't listed beside it.
        assert!(!all.iter().any(|i| i.id() == "clips_capture"));
    }
}
