//! Picking several clips and screenshots in the gallery, to copy, favourite
//! or delete them together. The tick on a card (there under the pointer)
//! starts it, as do Ctrl+click, Shift+click and Ctrl+A; while anything is
//! picked a click on a card picks it (or lets it go), and the gallery's row
//! is what can be done with them.
//!
//! Only cards in the gallery can be picked: whatever is filtered out, folded
//! away or gone from the folder stops being picked (see `keep_picked`), so
//! nothing out of sight is ever deleted.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use super::super::{Kit, Look};
use super::{Clips, CARD, LOADED, TOP};
use crate::clips::{Item, Side};
use crate::gfx::{Align, Color, Fonts, Painter};

const CANCEL: u32 = 1100;
const ALL: u32 = 1101;
const FAVOURITE: u32 = 1102;
const COPY: u32 = 1103;
const DELETE: u32 = 1104;
/// The ticks on the cards: `TICK + n` is the `n`th card's.
pub(super) const TICK: u32 = 1 << 24;

/// How long Delete waits to be pressed again, with several picked.
const SURE: Duration = Duration::from_secs(4);

/// What's picked, by their files (they stay picked as the folder is read again).
#[derive(Default)]
pub(super) struct Picks {
    set: HashSet<PathBuf>,
    /// The last one picked or let go: Shift+click picks from here.
    anchor: Option<PathBuf>,
    /// Delete was pressed once, with several picked: when.
    sure: Option<Instant>,
}

/// The cards from `anchor` to the `n`th, either way round; only the `n`th
/// with no anchor among them.
fn span<'a>(order: &'a [PathBuf], anchor: Option<&Path>, n: usize) -> &'a [PathBuf] {
    if n >= order.len() {
        return &[];
    }
    let from = anchor.and_then(|a| order.iter().position(|p| p == a)).unwrap_or(n);
    &order[from.min(n)..=from.max(n)]
}

impl Picks {
    pub fn any(&self) -> bool {
        !self.set.is_empty()
    }

    pub fn has(&self, path: &Path) -> bool {
        self.set.contains(path)
    }

    pub fn clear(&mut self) {
        *self = Picks::default();
    }

    /// The tick (or Ctrl+click) on the `n`th card of `order`.
    fn toggle(&mut self, order: &[PathBuf], n: usize) {
        let Some(path) = order.get(n) else { return };
        if !self.set.remove(path) {
            self.set.insert(path.clone());
        }
        self.anchor = Some(path.clone());
        self.sure = None;
    }

    /// Shift+click: all from the last one to this.
    fn extend(&mut self, order: &[PathBuf], n: usize) {
        let span = span(order, self.anchor.as_deref(), n);
        self.set.extend(span.iter().cloned());
        if self.anchor.as_ref().is_none_or(|a| !order.contains(a)) {
            self.anchor = order.get(n).cloned();
        }
        self.sure = None;
    }

    /// Lets go of whatever isn't among `shown`.
    fn keep(&mut self, shown: &[PathBuf]) {
        if self.set.is_empty() {
            return;
        }
        let shown: HashSet<&PathBuf> = shown.iter().collect();
        let had = self.set.len();
        self.set.retain(|p| shown.contains(p));
        if self.set.len() != had {
            self.sure = None;
        }
    }

    /// The question's gone unanswered long enough. True: redraw.
    pub fn forget_sure(&mut self) -> bool {
        let late = self.sure.is_some_and(|t| t.elapsed() >= SURE);
        if late {
            self.sure = None;
        }
        late
    }

    pub fn asking(&self) -> bool {
        self.sure.is_some()
    }
}

/// "1 item", "12 items".
fn items_words(n: usize) -> String {
    format!("{n} item{}", if n == 1 { "" } else { "s" })
}

fn held(key: VIRTUAL_KEY) -> bool {
    unsafe { GetKeyState(key.0 as i32) < 0 }
}

impl Clips {
    /// A card (or its tick) was clicked. Opens it, unless it's picking.
    pub(super) fn card_press(&mut self, id: u32) {
        let (n, tick) = if id >= TICK { ((id - TICK) as usize, true) } else { ((id - CARD) as usize, false) };
        if held(VK_SHIFT) {
            self.picks.extend(&self.drawn, n);
        } else if tick || held(VK_CONTROL) || self.picks.any() {
            self.picks.toggle(&self.drawn, n);
        } else {
            self.open_card(n);
        }
    }

    /// What's picked, in the gallery's order.
    fn picked(&self) -> Vec<PathBuf> {
        self.drawn.iter().filter(|p| self.picks.has(p)).cloned().collect()
    }

    /// Everything in the gallery (not what's folded away).
    fn pick_all(&mut self) {
        self.picks.set.extend(self.drawn.iter().cloned());
        self.picks.sure = None;
    }

    pub(super) fn keep_picked(&mut self) {
        self.picks.keep(&self.drawn);
    }

    /// The folder was read again: what's no longer in it isn't picked.
    pub(super) fn drop_gone_picks(&mut self) {
        if self.picks.any() {
            let there: Vec<PathBuf> =
                self.clips.iter().map(|c| c.path.clone()).chain(self.shots.iter().map(|s| s.path.clone())).collect();
            self.picks.keep(&there);
        }
    }

    /// A group's folded away: its cards are let go of.
    pub(super) fn unpick(&mut self, items: &[Item]) {
        for &i in items {
            let path = self.path_of(i).clone();
            self.picks.set.remove(&path);
        }
        self.picks.sure = None;
    }

    /// Whether every clip picked is a favourite already (None: no clip is picked).
    fn all_favourites(&self) -> Option<bool> {
        let mut clips = self.clips.iter().filter(|c| self.picks.has(&c.path)).peekable();
        clips.peek()?;
        Some(clips.all(|c| c.side.favorite))
    }

    /// Stars every clip picked, or (all starred already) takes the stars away.
    fn favourite_picked(&mut self) {
        let Some(all) = self.all_favourites() else { return };
        let fav = !all;
        let mut n = 0;
        for c in self.clips.iter_mut().filter(|c| self.picks.set.contains(&c.path)) {
            if c.side.favorite != fav {
                // The file as it is now, in case it's been written since.
                let mut side = Side::load(&c.path).unwrap_or_else(|| c.side.clone());
                side.favorite = fav;
                side.save(&c.path);
                c.side = side;
                n += 1;
            }
        }
        if !self.clips.iter().any(|c| c.side.favorite) {
            self.favs_only = false;
        }
        let s = if n == 1 { "" } else { "s" };
        self.say(if fav {
            format!("Added {n} clip{s} to Favourites")
        } else {
            format!("Took {n} clip{s} out of Favourites")
        });
    }

    /// The files picked, on the clipboard (as Explorer's Copy does).
    fn copy_picked(&mut self) {
        let files = self.picked();
        if files.is_empty() {
            return;
        }
        if crate::recui::copy_files(self.hwnd, &files) {
            self.say(format!("Copied {}: paste into a folder or a chat", items_words(files.len())));
        } else {
            self.say("Couldn't copy them");
        }
    }

    /// Sends what's picked to the Recycle Bin. Several are asked about first:
    /// Delete has to be pressed twice.
    fn delete_picked(&mut self) {
        let picked = self.picked();
        if picked.is_empty() {
            return;
        }
        if self.share.running.is_some() {
            self.say("Wait for the export to finish first");
            return;
        }
        if picked.len() > 1 && self.picks.sure.is_none_or(|t| t.elapsed() >= SURE) {
            self.picks.sure = Some(Instant::now());
            self.say(format!("Press Delete again to move {} to the Recycle Bin", items_words(picked.len())));
            return;
        }
        let files: Vec<String> = picked
            .iter()
            .flat_map(|p| {
                // A clip's side file goes with it.
                let side = self.clips.iter().any(|c| &c.path == p).then(|| Side::path_for(p));
                std::iter::once(p.clone()).chain(side)
            })
            .filter(|p| p.exists())
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        let hwnd = self.hwnd.0 as isize;
        crate::deskicons::delete_then(self.hwnd, &files, false, move || unsafe {
            // The gallery reads the folder again once they're gone.
            let _ = PostMessageW(Some(HWND(hwnd as *mut _)), LOADED, WPARAM(1), LPARAM(0));
        });
        self.picks.clear();
        self.forget_files(&picked);
        self.say(format!("{} moved to the Recycle Bin", items_words(picked.len())));
    }

    /// The row's buttons. True if `id` was one.
    pub(super) fn pick_press(&mut self, id: u32) -> bool {
        match id {
            CANCEL => self.picks.clear(),
            ALL => self.pick_all(),
            FAVOURITE => self.favourite_picked(),
            COPY => self.copy_picked(),
            DELETE => self.delete_picked(),
            _ => return false,
        }
        true
    }

    /// Keys over the gallery: Ctrl+A picks everything; with something picked,
    /// Esc lets go, Delete, Ctrl+C and F do as the row's buttons.
    pub(super) fn pick_key(&mut self, vk: u16) -> bool {
        if self.timeline_tab || self.shot.is_some() || self.menu_open() {
            return false;
        }
        let ctrl = held(VK_CONTROL);
        match VIRTUAL_KEY(vk) {
            VK_A if ctrl => self.pick_all(),
            _ if !self.picks.any() => return false,
            VK_ESCAPE | VK_BROWSER_BACK => self.picks.clear(),
            VK_DELETE => self.delete_picked(),
            VK_C if ctrl => self.copy_picked(),
            VK_F if !ctrl => self.favourite_picked(),
            _ => return false,
        }
        true
    }

    /// The gallery's row while picking: how many and how big, then what can
    /// be done with them.
    pub(super) fn draw_pick_row(&mut self, p: &Painter, f: &Fonts, w: f32, kit: &mut Kit) {
        let st = super::super::style();
        let mut bytes = 0;
        bytes += self.clips.iter().filter(|c| self.picks.has(&c.path)).map(|c| c.bytes).sum::<u64>();
        bytes += self.shots.iter().filter(|s| self.picks.has(&s.path)).map(|s| s.bytes).sum::<u64>();
        let n = self.picks.set.len();
        kit.round(p, f, 39.0, TOP + 15.0, 15.0, 0xE711, Look::Plain, CANCEL);
        let words = format!("{n} selected \u{00B7} {}", crate::appwin::size_text(bytes));
        let fav = self.all_favourites();
        let delete = if self.picks.asking() { format!("Delete {n}?") } else { "Delete".to_string() };
        // From the right: Delete, Copy, Favourite, Select all.
        let buttons = [
            Some((delete.as_str(), 0xE74D, Look::Danger, DELETE)),
            Some(("Copy", 0xE8C8, Look::Key, COPY)),
            fav.map(|all| {
                if all {
                    ("Unfavourite", 0xE735, Look::Key, FAVOURITE)
                } else {
                    ("Favourite", 0xE734, Look::Key, FAVOURITE)
                }
            }),
            Some(("Select all", 0xE8B3, Look::Key, ALL)),
        ];
        let mut x = w - 24.0;
        for (label, icon, look, id) in buttons.into_iter().flatten() {
            let bw = p.measure(label, &f.body) + 24.0 + 30.0;
            x -= bw;
            kit.button(p, f, x, TOP, bw, 30.0, label, Some(icon), look, id);
            x -= 8.0;
        }
        p.text(&words, &f.body, 64.0, TOP, (x - 64.0).max(0.0), 30.0, Align::Left, st.ink(0.95));
    }

    /// The tick in the top right of a card's picture (which ends at `right`,
    /// starting at `top`), `shown` of the way there.
    pub(super) fn draw_tick(p: &Painter, f: &Fonts, right: f32, top: f32, on: bool, shown: f32) {
        if shown <= 0.01 {
            return;
        }
        let st = super::super::style();
        let (cx, cy) = (right - 18.0, top + 18.0);
        if on {
            p.circle(cx, cy, 12.0, st.accent.alpha(shown));
            super::glyph(p, f, 0xE73E, cx - 7.0, cy - 7.0, 14.0, st.on_accent.alpha(shown));
        } else {
            p.circle(cx, cy, 12.0, Color(0.0, 0.0, 0.0, 0.5 * shown));
        }
        p.stroke_rrect(cx - 11.0, cy - 11.0, 22.0, 22.0, 11.0, Color::white(0.9 * shown), 1.5);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(PathBuf::from).collect()
    }

    fn picked<'a>(picks: &Picks, order: &'a [PathBuf]) -> Vec<&'a str> {
        order.iter().filter(|p| picks.has(p)).filter_map(|p| p.to_str()).collect()
    }

    #[test]
    fn shift_picks_from_the_last_one_either_way() {
        let order = files(&["a", "b", "c", "d", "e"]);
        let mut picks = Picks::default();
        picks.toggle(&order, 2);
        picks.extend(&order, 4);
        assert_eq!(picked(&picks, &order), ["c", "d", "e"]);
        // Still from "c", and what was picked stays.
        picks.extend(&order, 0);
        assert_eq!(picked(&picks, &order), ["a", "b", "c", "d", "e"]);
    }

    #[test]
    fn shift_with_nothing_picked_picks_the_one() {
        let order = files(&["a", "b", "c"]);
        let mut picks = Picks::default();
        picks.extend(&order, 1);
        assert_eq!(picked(&picks, &order), ["b"]);
        picks.extend(&order, 2);
        assert_eq!(picked(&picks, &order), ["b", "c"]);
        // A card that isn't there picks nothing.
        picks.extend(&order, 9);
        assert_eq!(picked(&picks, &order), ["b", "c"]);
    }

    #[test]
    fn what_is_not_shown_is_not_picked() {
        let order = files(&["a", "b", "c"]);
        let mut picks = Picks::default();
        picks.toggle(&order, 0);
        picks.toggle(&order, 2);
        picks.keep(&files(&["a", "b"]));
        assert_eq!(picked(&picks, &order), ["a"]);
        picks.toggle(&order, 0);
        assert!(!picks.any());
    }
}
