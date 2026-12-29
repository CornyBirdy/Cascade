//! A timer, the stopwatch or the focus timer on its own: in the small
//! window that stays on top of everything (dragged anywhere off its
//! buttons), or filling the screen.

use std::f32::consts::{FRAC_PI_2, TAU};

use super::*;

const RED: Color = Color(0.93, 0.33, 0.3, 1.0);

impl Clock {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_hero(&mut self, p: &Painter, f: &Fonts, w: f32, h: f32, hero: Hero, mini: bool, kit: &mut Kit) {
        let st = style();
        // Top right: back to the window, and (from the mini window) full screen.
        let r = if mini { 14.0 } else { 20.0 };
        kit.round(p, f, w - r - 10.0, r + 10.0, r, 0xE73F, Look::Plain, RESTORE);
        if mini {
            kit.round(p, f, w - 3.0 * r - 18.0, r + 10.0, r, 0xE740, Look::Plain, FULL);
        } else {
            p.text("Esc to leave full screen", &f.small, 0.0, h - 36.0, w, 20.0, Align::Center, st.ink(0.4));
        }
        let now = Self::now();
        match hero {
            Hero::Timer(id) => {
                let Some(i) = self.data.timers.iter().position(|t| t.id == id) else {
                    p.text("This timer was deleted", &f.title, 0.0, 0.0, w, h, Align::Center, st.ink(0.6));
                    return;
                };
                let t = self.data.timers[i].clone();
                let (cx, cy, rr) = if mini { (90.0, h / 2.0 + 6.0, 64.0) } else { (w / 2.0, h / 2.0 - 30.0, w.min(h) * 0.3) };
                let width = (rr * 0.09).max(6.0);
                let over = t.over(now).filter(|_| self.data.settings.overtime);
                p.stroke_circle(cx, cy, rr, st.wash(0.08), width);
                if t.done_at.is_some() {
                    p.stroke_circle(cx, cy, rr, RED, width);
                } else {
                    let left = 1.0 - t.progress(now);
                    if left > 0.001 {
                        p.arc(cx, cy, rr, -FRAC_PI_2, -FRAC_PI_2 + left.min(0.9999) * TAU, st.accent, width);
                    }
                }
                let (text, ink) = match over {
                    Some(ms) => (format!("\u{2212}{}", clockdata::hms(ms, false)), RED),
                    None => (clockdata::countdown(t.left(now)), st.ink(0.97)),
                };
                if let Some(ty) = &self.fonts {
                    let k = (rr * 1.45 / p.measure(&text, &ty.huge).max(1.0)).min(if mini { 0.6 } else { 4.0 });
                    p.scaled(k, cx, cy, || {
                        p.text(&text, &ty.huge, cx - 200.0, cy - 44.0, 400.0, 88.0, Align::Center, ink);
                    });
                }
                let name = if t.name.is_empty() { clockdata::duration_words(t.total_ms) } else { t.name.clone() };
                let play = if t.running() { 0xE769 } else if t.done_at.is_some() { 0xE72C } else { 0xE768 };
                if mini {
                    p.text(&name, &f.title, 172.0, 50.0, w - 182.0, 24.0, Align::Left, st.ink(0.95));
                    kit.round(p, f, 196.0, 130.0, 22.0, play, Look::Accent, T_PLAY + i as u32);
                    kit.round(p, f, 250.0, 130.0, 17.0, 0xE777, Look::Plain, T_RESET + i as u32);
                    kit.round(p, f, 296.0, 130.0, 17.0, 0xE710, Look::Plain, T_MORE + i as u32);
                } else {
                    if let Some(ty) = &self.fonts {
                        p.text(&name, &ty.title, 0.0, cy - rr - 70.0, w, 44.0, Align::Center, st.ink(0.9));
                    }
                    let by = cy + rr + 60.0;
                    kit.round(p, f, cx - 80.0, by, 26.0, 0xE777, Look::Plain, T_RESET + i as u32);
                    kit.round(p, f, cx, by, 36.0, play, Look::Accent, T_PLAY + i as u32);
                    kit.round(p, f, cx + 80.0, by, 26.0, 0xE710, Look::Plain, T_MORE + i as u32);
                }
            }
            Hero::Stopwatch => {
                let ms = self.data.watch.now(now);
                let running = self.data.watch.since.is_some();
                let (cy, by, sz) = if mini { (82.0, 150.0, 1.0) } else { (h / 2.0 - 50.0, h / 2.0 + w.min(h) * 0.22, 1.6) };
                self.draw_watch_time(p, w / 2.0, cy, if mini { w - 40.0 } else { w * 0.86 }, ms, if mini { 1.0 } else { 2.2 });
                let cx = w / 2.0;
                kit.round(p, f, cx - 64.0 * sz, by, 20.0 * sz, 0xE7C1, Look::Plain, W_LAP);
                kit.round(p, f, cx, by, 26.0 * sz, if running { 0xE769 } else { 0xE768 }, Look::Accent, W_TOGGLE);
                kit.round(p, f, cx + 64.0 * sz, by, 20.0 * sz, 0xE777, Look::Plain, W_RESET);
                if let Some(last) = self.data.watch.laps.last() {
                    let n = self.data.watch.laps.len();
                    let line = format!("Lap {n} \u{b7} {}", clockdata::hms(*last, true));
                    let ly = if mini { 112.0 } else { cy + 80.0 };
                    p.text(&line, &f.body, 0.0, ly, w, 20.0, Align::Center, st.ink(0.55));
                }
            }
            Hero::Focus => {
                let Some(focus) = self.focus.clone() else {
                    p.text("Focus is Cascade's: start Cascade", &f.title, 0.0, 0.0, w, h, Align::Center, st.ink(0.6));
                    return;
                };
                let (cx, cy, rr) = if mini { (90.0, h / 2.0 + 6.0, 64.0) } else { (w / 2.0, h / 2.0 - 30.0, w.min(h) * 0.3) };
                self.draw_focus_ring(p, f, cx, cy, rr, &focus, now);
                let play = if focus.ends_at.is_some() { 0xE769 } else { 0xE768 };
                if mini {
                    kit.round(p, f, 196.0, 120.0, 22.0, play, Look::Accent, F_TOGGLE);
                    kit.round(p, f, 250.0, 120.0, 17.0, 0xE777, Look::Plain, F_RESET);
                    kit.round(p, f, 296.0, 120.0, 17.0, 0xE893, Look::Plain, F_SKIP);
                } else {
                    let by = cy + rr + 60.0;
                    kit.round(p, f, cx - 80.0, by, 26.0, 0xE777, Look::Plain, F_RESET);
                    kit.round(p, f, cx, by, 36.0, play, Look::Accent, F_TOGGLE);
                    kit.round(p, f, cx + 80.0, by, 26.0, 0xE893, Look::Plain, F_SKIP);
                }
            }
        }
    }
}
