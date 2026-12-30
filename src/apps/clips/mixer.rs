//! The viewer's Sound mixer: a panel that slides in at the right of the
//! picture (as Share does) from the Sound button on the bar, with a volume
//! slider for each app's track. What's set is what's heard with the video
//! and what saving, cutting and exporting take (see `mix`), and it's kept
//! with the clip (its side file) or, on the Timeline tab, with the timeline.
//!
//! Sliders take effect when they're let go (several apps at different
//! volumes need a Mix made again, which takes a moment).
//!
//! The list scrolls. On the Timeline tab it has every app of hours of play,
//! so the ones making a sound around the playhead come first: which those
//! are is read from the piece's own tracks (`crate::clips::sounding`), off
//! the window's thread, the first time each piece is shown with the panel open.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, PostMessageW};

use super::super::{Ctx, Kit, Look};
use super::{aim, Clips, STAGE_GAP, STAGE_IN, STAGE_RIM, WM_APP};
use crate::gfx::{Align, Fonts, Painter};
use crate::spring::Spring;
use crate::theme::Depth;

/// The Sound button on the bar, the panel's close and Reset.
pub(super) const MIXER: u32 = 950;
const MIXER_CLOSE: u32 = 951;
const MIX_RESET: u32 = 952;
/// Each app's mute button (`MIX_MUTE + n`, `n` its place in `apps`).
const MIX_MUTE: u32 = 960;
/// The ids the panel answers (`press` hands it these).
pub(super) const IDS: std::ops::RangeInclusive<u32> = MIXER..=MIX_MUTE + 31;

/// Which apps are heard when in a piece is known (lparam: a boxed `Heard`).
pub(super) const HEARD_DONE: u32 = WM_APP + 17;
/// The piece, and for each of its sound tracks the seconds it's heard in
/// (none: it couldn't be read).
pub(super) type Heard = (PathBuf, Vec<Vec<bool>>);
/// How near the playhead (seconds, either side) an app's sound has to be to
/// be playing there: a gap in speech or between songs doesn't move it.
const NEAR: f64 = 10.0;

/// A row's height, the step from one to the next, and a heading's.
const ROW_H: f32 = 56.0;
const ROW_STEP: f32 = 62.0;
const HEAD_H: f32 = 24.0;

/// The panel's width, with the gap to the picture (the same as Share's).
const MIXER_W: f32 = super::share::SHARE_W;

/// The mixer's state (it moves on `Anim::mixer`).
#[derive(Default)]
pub(super) struct Mixer {
    pub open: bool,
    /// The app whose slider is held.
    pub drag: Option<String>,
    /// Where each app's slider was drawn: its name, the track's left end, centre and length.
    rows: Vec<(String, f32, f32, f32)>,
    /// The pointer is over the panel (the rows keep their order under it).
    pub over: bool,
    /// Where the list was drawn: its top and bottom, and how far it scrolls.
    list: (f32, f32),
    max_scroll: f32,
    /// The apps playing around the playhead (None: not known yet).
    here: Option<BTreeSet<String>>,
    /// When each piece's tracks are heard, and the pieces being read.
    heard: HashMap<PathBuf, Vec<Vec<bool>>>,
    reading: HashSet<PathBuf>,
}

impl Mixer {
    /// Another timeline (or clip) is opened: what's known of the pieces goes.
    pub fn forget_heard(&mut self) {
        self.here = None;
        self.heard.clear();
        self.reading.clear();
    }
}

/// Whether a track heard in `secs` (a flag a second) is playing around `at`.
fn playing_near(secs: &[bool], at: f64) -> bool {
    let from = (at - NEAR).max(0.0) as usize;
    let to = ((at + NEAR).max(0.0) as usize + 1).min(secs.len());
    secs.get(from..to).is_some_and(|s| s.contains(&true))
}

impl Clips {
    pub(super) fn mixer_w(&self) -> f32 {
        MIXER_W * self.anim.mixer.value.clamp(0.0, 1.0)
    }

    pub(super) fn set_mixer(&mut self, on: bool) {
        if on == self.mixer.open {
            return;
        }
        // One panel at a time beside the picture.
        if on && self.share.open {
            self.set_share(false);
        }
        self.mixer.open = on;
        self.mixer.drag = None;
        if on {
            // From the top, with the rows where they go (not gliding there).
            self.anim.mixer_scroll.snap(0.0);
            self.anim.mixer_rows.clear();
        }
        aim(&mut self.anim.mixer, on as u32 as f32, self.anim.motion);
        self.place();
    }

    /// The Sound button's words: how the apps are set, in a few words.
    pub(super) fn sound_label(&self) -> String {
        if self.mixing() {
            return "Mixing\u{2026}".into();
        }
        let apps = self.apps();
        let off = apps.iter().filter(|(_, n)| self.vol(n) <= 0.0).count();
        let changed = apps.iter().any(|(_, n)| (self.vol(n) - 1.0).abs() > 0.001);
        if apps.len() > 1 && off == apps.len() {
            "No sound".into()
        } else if changed {
            "Sound \u{00B7} mixed".into()
        } else {
            "Sound".into()
        }
    }

    /// One of the panel's buttons was pressed.
    pub(super) fn mixer_press(&mut self, id: u32) {
        match id {
            MIXER => self.set_mixer(!self.mixer.open),
            MIXER_CLOSE => self.set_mixer(false),
            MIX_RESET => {
                self.vols.clear();
                self.tracks_changed();
                self.say("Every track at full volume");
            }
            id if id >= MIX_MUTE => {
                let Some((_, name)) = self.apps().get((id - MIX_MUTE) as usize).cloned() else { return };
                let to = if self.vol(&name) > 0.0 { 0.0 } else { 1.0 };
                self.set_vol(&name, to);
                self.tracks_changed();
                self.say(if to > 0.0 { format!("{name} back on") } else { format!("{name} muted") });
            }
            _ => {}
        }
    }

    /// Works out which apps are playing around the playhead, from the piece
    /// there (read the first time it's asked for, and the next one ahead).
    /// Until it's known, and while the pointer's over the list, it stays as it was.
    fn find_here(&mut self) {
        if self.tl.is_none() || !self.mixer.open {
            return;
        }
        let near: Vec<(PathBuf, f64)> = self.pieces.iter().skip(self.piece).take(2).cloned().collect();
        let Some((path, start)) = near.first() else { return };
        let Some(heard) = self.mixer.heard.get(path) else {
            self.read_heard(path);
            return;
        };
        if self.mixer.here.is_none() || !(self.mixer.over || self.mixer.drag.is_some()) {
            let apps = self.piece_apps.get(path).map(Vec::as_slice).unwrap_or_default();
            // After the Mix, a track for each app (one app alone: the Mix is it).
            let skip = usize::from(apps.len() > 1);
            let at = self.pos - start;
            let here = apps.iter().enumerate();
            let here = here.filter(|(i, _)| heard.get(i + skip).is_some_and(|s| playing_near(s, at)));
            self.mixer.here = Some(here.map(|(_, a)| a.clone()).collect());
        }
        if let Some((next, _)) = near.get(1) {
            self.read_heard(next);
        }
    }

    /// Reads when each of `path`'s tracks is heard, off this thread (once).
    fn read_heard(&mut self, path: &Path) {
        if self.mixer.heard.contains_key(path) || !self.mixer.reading.insert(path.to_path_buf()) {
            return;
        }
        let (hwnd, src) = (self.hwnd.0 as isize, path.to_path_buf());
        crate::named("clips heard", move || {
            unsafe {
                let _ = windows::Win32::System::Com::CoInitializeEx(
                    None,
                    windows::Win32::System::Com::COINIT_MULTITHREADED,
                );
            }
            let heard = crate::clips::sounding(&src).unwrap_or_else(|e| {
                crate::config::log(&format!("clips: couldn't read the sound of {}: {e}", src.display()));
                Vec::new()
            });
            let ptr: *mut Heard = Box::into_raw(Box::new((src, heard)));
            unsafe {
                if PostMessageW(Some(HWND(hwnd as *mut _)), HEARD_DONE, WPARAM(0), LPARAM(ptr as isize)).is_err() {
                    drop(Box::from_raw(ptr));
                }
            }
        });
    }

    /// A piece was read (kept only if it's still wanted: see `forget_heard`).
    pub(super) fn heard_done(&mut self, (path, heard): Heard) {
        if self.mixer.reading.remove(&path) {
            self.mixer.heard.insert(path, heard);
        }
    }

    /// Whether (x, y) is on the panel, in a window `w` wide.
    fn over_mixer(&self, x: f32, y: f32, w: f32) -> bool {
        let (top, bottom) = self.mixer.list;
        self.mixer.open && x >= w - MIXER_W && y >= top && y < bottom
    }

    /// The wheel over the list scrolls it. True: the mixer took it.
    pub(super) fn mixer_wheel(&mut self, delta: i32, ctx: &Ctx) -> bool {
        let mut c = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut c);
            let _ = ScreenToClient(self.hwnd, &mut c);
        }
        if !self.over_mixer(c.x as f32 / ctx.k, c.y as f32 / ctx.k, ctx.size().0) {
            return false;
        }
        let to = (self.anim.mixer_scroll.target - delta as f32 * 0.6).clamp(0.0, self.mixer.max_scroll);
        aim(&mut self.anim.mixer_scroll, to, self.anim.motion);
        true
    }

    fn set_vol(&mut self, name: &str, v: f32) {
        let v = ((v * 100.0).round() / 100.0).clamp(0.0, 1.0);
        if (v - 1.0).abs() < 0.001 {
            self.vols.remove(name);
        } else {
            self.vols.insert(name.to_string(), v);
        }
    }

    /// A slider held and dragged (it takes effect when it's let go). Some:
    /// the mixer took it (true to redraw).
    pub(super) fn mixer_mouse(&mut self, ev: super::Mouse, x: f32, y: f32, w: f32) -> Option<bool> {
        self.mixer.over = self.over_mixer(x, y, w);
        let level = |x0: f32, w: f32| ((x - x0) / w).clamp(0.0, 1.0);
        if let Some(name) = self.mixer.drag.clone() {
            let row = self.mixer.rows.iter().find(|r| r.0 == name).cloned();
            match ev {
                super::Mouse::Move => {
                    if let Some((_, x0, _, w)) = row {
                        self.set_vol(&name, level(x0, w));
                    }
                }
                super::Mouse::Up => {
                    self.mixer.drag = None;
                    self.tracks_changed();
                    self.say(format!("{name} at {}%", (self.vol(&name) * 100.0).round()));
                }
                _ => {}
            }
            return Some(true);
        }
        if !self.mixer.over || !matches!(ev, super::Mouse::Down) {
            return None;
        }
        let hit =
            self.mixer.rows.iter().find(|(_, x0, cy, w)| x >= x0 - 8.0 && x <= x0 + w + 8.0 && (y - cy).abs() <= 12.0);
        let (name, x0, _, w) = hit.cloned()?;
        self.set_vol(&name, level(x0, w));
        self.mixer.drag = Some(name);
        Some(true)
    }

    /// The Sound button on the bar, left of Edit or Done (which starts at
    /// `right`): lit while its panel's open. Returns where it starts.
    /// Only its icon where the bar's other buttons (up to `left`) need the room.
    pub(super) fn draw_sound_button(&mut self, p: &Painter, f: &Fonts, left: f32, right: f32, y: f32, kit: &mut Kit) -> f32 {
        let mut label = self.sound_label();
        let mut bw = (p.measure(&label, &f.body) + 56.0).clamp(112.0, 180.0);
        if right - bw - 8.0 - left < 44.0 {
            label.clear();
            bw = 36.0;
        }
        let x = right - 8.0 - bw;
        let look = if self.mixer.open { Look::Chosen } else { Look::Soft };
        let all_off = self.apps().len() > 1 && self.apps().iter().all(|(_, n)| self.vol(n) <= 0.0);
        let icon = if all_off { 0xE74F } else { 0xE767 };
        kit.button(p, f, x, y + (super::WELL - 36.0) / 2.0, bw, 36.0, &label, Some(icon), look, MIXER);
        x
    }

    /// The panel, from `top` down to the viewer's bar.
    pub(super) fn draw_mixer(&mut self, p: &Painter, f: &Fonts, w: f32, h: f32, top: f32, kit: &mut Kit) {
        let e = self.anim.mixer.value.clamp(0.0, 1.0);
        self.mixer.rows.clear();
        if e < 0.005 {
            return;
        }
        let st = super::super::style();
        let pw = MIXER_W - STAGE_IN;
        let x = w - MIXER_W + (1.0 - e) * 40.0;
        let y0 = top - STAGE_RIM;
        let ph = h - self.panel_h() - STAGE_GAP + STAGE_RIM - y0;
        if ph < 80.0 {
            return;
        }
        self.find_here();
        // The list's rows, each app with its place in `apps` (its mute
        // button's id): on the timeline, those playing at the playhead first.
        let apps: Vec<(usize, String)> = self.apps().into_iter().map(|(_, n)| n).enumerate().collect();
        let (here, rest): (Vec<_>, Vec<_>) = match &self.mixer.here {
            Some(set) if self.tl.is_some() => apps.iter().cloned().partition(|(_, n)| set.contains(n)),
            _ => (Vec::new(), apps.clone()),
        };
        let split = !here.is_empty() && !rest.is_empty();
        let mut heads: Vec<(f32, &str)> = Vec::new();
        let mut places: Vec<(usize, String, f32)> = Vec::new();
        let mut len = 0.0;
        for (group, head) in [(here, "Playing here"), (rest, "Not playing here")] {
            if split {
                heads.push((len, head));
                len += HEAD_H;
            }
            for (n, name) in group {
                places.push((n, name, len));
                len += ROW_STEP;
            }
        }
        let changed = apps.len() > 1 && apps.iter().any(|(_, n)| (self.vol(n) - 1.0).abs() > 0.001);
        let lines = if apps.len() < 2 { 72.0 } else { 36.0 };
        // The list, from under the note to the panel's end (or to the button under it).
        let top = y0 + 12.0 + 34.0 + lines + 8.0;
        let bottom = (y0 + ph - 8.0 - if changed { 40.0 } else { 0.0 }).max(top);
        self.mixer.list = (top, bottom);
        self.mixer.max_scroll = (len - (ROW_STEP - ROW_H) - (bottom - top)).max(0.0);
        if self.anim.mixer_scroll.target > self.mixer.max_scroll {
            aim(&mut self.anim.mixer_scroll, self.mixer.max_scroll, self.anim.motion);
        }
        let scroll = self.anim.mixer_scroll.value;
        for (_, name, at) in &mut places {
            let motion = self.anim.motion;
            let s = self.anim.mixer_rows.entry(name.clone()).or_insert_with(|| Spring::new(*at, 420.0, 40.0).pixels());
            aim(s, *at, motion);
            *at = s.value;
        }
        let mut rows = Vec::new();
        // Closing, it's only a picture: it takes no clicks.
        let closing = !self.mixer.open;
        kit.quiet(closing);
        p.faded(e, x - 8.0, y0 - 8.0, pw + 16.0, ph + 16.0, || {
            st.surface(p, x, y0, pw, ph, st.radius.min(10.0), Depth::Raised);
            p.clip(x, y0, pw, ph);
            let (cx, cw) = (x + 14.0, pw - 28.0);
            let mut y = y0 + 12.0;
            p.text("Sound", &f.body, cx + 2.0, y, cw - 40.0, 28.0, Align::Left, st.ink(0.95));
            kit.round(p, f, x + pw - 26.0, y + 14.0, 14.0, 0xE711, Look::Plain, MIXER_CLOSE);
            y += 34.0;
            let note = if apps.len() < 2 && self.tl.is_some() {
                "The timeline gives each app a track of its own from now on. Minutes recorded before have the sound mixed together only, so there's nothing to set for them."
            } else if apps.len() < 2 {
                "This clip has its sound mixed together in one track, so there's nothing to set. Clips record each app as a track of its own when more than one is making sound."
            } else if self.tl.is_some() {
                "What you hear is what's saved and exported. Older minutes without an app's own track play the mixed sound."
            } else {
                "What you hear is what's saved and exported. It's kept with this clip."
            };
            p.text_wrap(note, &f.small, cx + 2.0, y, cw - 4.0, lines, st.ink(0.6));
            p.clip(x, top, pw, bottom - top);
            for (at, head) in &heads {
                let y = top + at - scroll;
                p.text(head, &f.small, cx + 2.0, y, cw - 4.0, HEAD_H - 4.0, Align::Left, st.ink(0.6));
            }
            for (n, name, at) in &places {
                let y = top + at - scroll;
                if y + ROW_H <= top || y >= bottom {
                    continue;
                }
                let v = self.vol(name);
                self.mixer_plate(p, cx, y, cw, ROW_H);
                // The app, how loud, and its mute button; the slider under them.
                let icon = if v <= 0.0 { 0xE74F } else { 0xE767 };
                let look = if v <= 0.0 { Look::Chosen } else { Look::Plain };
                // (Scrolled half out of the list, the button takes no clicks: they'd land outside it.)
                let whole = y + 12.0 >= top && y + 44.0 <= bottom;
                kit.quiet(closing || !whole);
                kit.round(p, f, cx + 22.0, y + 28.0, 16.0, icon, look, MIX_MUTE + *n as u32);
                kit.quiet(closing);
                let (tx, tw) = (cx + 48.0, cw - 48.0 - 56.0);
                p.text(name, &f.small, tx, y + 6.0, tw, 18.0, Align::Left, st.ink(0.85));
                let pct = format!("{}%", (v * 100.0).round());
                p.text(&pct, &f.small, tx + tw + 8.0, y + 6.0, 44.0, 44.0, Align::Right, st.ink(0.7));
                let ty = y + 38.0;
                let held = self.mixer.drag.as_deref() == Some(name.as_str());
                p.rrect(tx, ty - 2.0, tw, 4.0, 2.0, st.wash(0.16));
                p.rrect(tx, ty - 2.0, tw * v, 4.0, 2.0, st.accent);
                p.circle(tx + tw * v, ty, if held { 7.5 } else { 6.0 }, st.ink(0.95));
                rows.push((name.clone(), tx, ty, tw));
            }
            p.unclip();
            // How far down the list it is, when there's more than fits.
            let (view, max) = (bottom - top, self.mixer.max_scroll);
            if max > 0.5 && view > 40.0 {
                let bar = (view * view / (view + max)).max(24.0);
                let by = top + (view - bar) * (scroll / max).clamp(0.0, 1.0);
                p.rrect(x + pw - 7.0, by, 3.0, bar, 1.5, st.ink(0.3));
            }
            if changed && y0 + ph - 42.0 >= top {
                let by = y0 + ph - 42.0;
                kit.button(p, f, cx, by, cw, 32.0, "All at full volume", Some(0xE72C), Look::Plain, MIX_RESET);
            }
            p.unclip();
        });
        kit.quiet(false);
        self.mixer.rows = rows;
    }

    /// A group's faint inset plate (as Share's).
    fn mixer_plate(&self, p: &Painter, x: f32, y: f32, w: f32, h: f32) {
        let st = super::super::style();
        let r = st.r(44.0, 10.0).max(if st.radius > 0.0 { 4.0 } else { 0.0 });
        p.rrect(x, y, w, h, r, st.wash(0.045));
        let line = p.px(1.0);
        p.stroke_rrect(x + line / 2.0, y + line / 2.0, w - line, h - line, r, st.line(), line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playing_around_the_playhead() {
        // Heard in seconds 30 to 34 of a minute.
        let secs: Vec<bool> = (0..60).map(|s| (30..35).contains(&s)).collect();
        assert!(playing_near(&secs, 32.0));
        assert!(playing_near(&secs, 21.0));
        assert!(playing_near(&secs, 44.0));
        assert!(!playing_near(&secs, 5.0));
        assert!(!playing_near(&secs, 50.0));
        // Past its end, and nothing known.
        assert!(!playing_near(&secs, 90.0));
        assert!(!playing_near(&[], 3.0));
    }
}
