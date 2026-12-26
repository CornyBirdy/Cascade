//! The viewer's Sound mixer: a panel that slides in at the right of the
//! picture (as Share does) from the Sound button on the bar, with a volume
//! slider for each app's track. What's set is what's heard with the video
//! and what saving, cutting and exporting take (see `mix`), and it's kept
//! with the clip (its side file) or, on the Timeline tab, with the timeline.
//!
//! Sliders take effect when they're let go (several apps at different
//! volumes need a Mix made again, which takes a moment).

use super::super::{Kit, Look};
use super::{aim, Clips, STAGE_GAP, STAGE_IN, STAGE_RIM};
use crate::gfx::{Align, Fonts, Painter};
use crate::theme::Depth;

/// The Sound button on the bar, the panel's close and Reset.
pub(super) const MIXER: u32 = 950;
const MIXER_CLOSE: u32 = 951;
const MIX_RESET: u32 = 952;
/// Each app's mute button (`MIX_MUTE + n`, `n` its place in `apps`).
const MIX_MUTE: u32 = 960;
/// The ids the panel answers (`press` hands it these).
pub(super) const IDS: std::ops::RangeInclusive<u32> = MIXER..=MIX_MUTE + 31;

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
    pub(super) fn mixer_mouse(&mut self, ev: super::Mouse, x: f32, y: f32) -> Option<bool> {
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
        if !self.mixer.open || !matches!(ev, super::Mouse::Down) {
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
    pub(super) fn draw_sound_button(&mut self, p: &Painter, f: &Fonts, right: f32, y: f32, kit: &mut Kit) -> f32 {
        let label = self.sound_label();
        let bw = (p.measure(&label, &f.body) + 56.0).clamp(112.0, 180.0);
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
        let apps = self.apps();
        let mut rows = Vec::new();
        // Closing, it's only a picture: it takes no clicks.
        kit.quiet(!self.mixer.open);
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
            let lines = if apps.len() < 2 { 72.0 } else { 36.0 };
            p.text_wrap(note, &f.small, cx + 2.0, y, cw - 4.0, lines, st.ink(0.6));
            y += lines + 8.0;
            for (n, (_, name)) in apps.iter().enumerate() {
                if y + 56.0 > y0 + ph - 8.0 {
                    break;
                }
                let v = self.vol(name);
                self.mixer_plate(p, cx, y, cw, 56.0);
                // The app, how loud, and its mute button; the slider under them.
                let icon = if v <= 0.0 { 0xE74F } else { 0xE767 };
                let look = if v <= 0.0 { Look::Chosen } else { Look::Plain };
                kit.round(p, f, cx + 22.0, y + 28.0, 16.0, icon, look, MIX_MUTE + n as u32);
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
                y += 62.0;
            }
            if apps.len() > 1 && apps.iter().any(|(_, n)| (self.vol(n) - 1.0).abs() > 0.001) && y + 36.0 < y0 + ph {
                kit.button(p, f, cx, y + 2.0, cw, 32.0, "All at full volume", Some(0xE72C), Look::Plain, MIX_RESET);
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
