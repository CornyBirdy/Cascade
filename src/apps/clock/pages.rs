//! Clock's pages: each draws its body from `y` (already scrolled) in a
//! column `w` wide at `x`, and says how tall it came out.

use std::f32::consts::{FRAC_PI_2, TAU};

use windows::Win32::Foundation::SYSTEMTIME;

use super::*;
use crate::apps::empty_state;
use crate::worldclock;

const GAP: f32 = 16.0;
const RED: Color = Color(0.93, 0.33, 0.3, 1.0);
const GREEN: Color = Color(0.3, 0.75, 0.45, 1.0);

/// Columns of cards at least `min` wide that fit `w`, and their width.
fn grid(w: f32, min: f32) -> (usize, f32) {
    let cols = (((w + GAP) / (min + GAP)).floor() as usize).max(1);
    (cols, (w - GAP * (cols - 1) as f32) / cols as f32)
}

/// Where card `i` of a grid goes.
fn cell(i: usize, cols: usize, cw: f32, ch: f32, x: f32, y: f32) -> (f32, f32) {
    (x + (i % cols) as f32 * (cw + GAP), y + (i / cols) as f32 * (ch + GAP))
}

impl Clock {
    /// Buttons outside the page's body (scrolled under the header or off
    /// the bottom), or under a sheet, take no clicks.
    fn guard(&self, kit: &mut Kit, cy: f32) {
        kit.quiet(self.sheet.is_some() || cy < self.body.0 || cy > self.body.1);
    }

    fn card(&self, p: &Painter, x: f32, y: f32, w: f32, h: f32, hot: bool) {
        let st = style();
        let r = st.r(h, 12.0);
        st.surface(p, x, y, w, h, r, Depth::Raised);
        if hot {
            p.rrect(x, y, w, h, r, st.wash(0.035));
        }
    }

    /// The tile that adds another (a timer, an alarm, a place).
    #[allow(clippy::too_many_arguments)]
    fn add_tile(&self, p: &Painter, f: &Fonts, x: f32, y: f32, w: f32, h: f32, label: &str, kit: &mut Kit) {
        let st = style();
        let (hot, down) = kit.lit(super::ADD);
        let r = st.r(h, 12.0);
        p.rrect(x, y, w, h, r, st.wash(if down { 0.02 } else if hot { 0.05 } else { 0.025 }));
        let line = p.px(1.0);
        p.stroke_rrect(x + line / 2.0, y + line / 2.0, w - line, h - line, r, st.line(), line);
        let cy = y + h / 2.0;
        st.disc(p, x + w / 2.0, cy - 14.0, 20.0);
        p.glyph_at(0xE710, x + w / 2.0, cy - 14.0, 16.0, st.accent);
        p.text(label, &f.body, x, cy + 12.0, w, 24.0, Align::Center, st.ink(0.8));
        self.guard(kit, cy);
        kit.hit(x, y, w, h, super::ADD);
    }

    // -------------------------------------------------------- timers --

    pub(super) fn draw_timers(&mut self, p: &Painter, f: &Fonts, x: f32, y0: f32, w: f32, kit: &mut Kit) -> f32 {
        let st = style();
        let now = Self::now();
        let mut y = y0;
        // Quick lengths: a timer that goes away once it's done.
        p.text("Quick timer", &f.label, x, y, 110.0, 32.0, Align::Left, st.ink(0.6));
        let mut cx = x + 100.0;
        for (i, m) in QUICK_MINUTES.iter().enumerate() {
            let label = format!("{m} min");
            let bw = p.measure(&label, &f.body) + 28.0;
            if cx + bw > x + w {
                break;
            }
            self.guard(kit, y + 16.0);
            kit.button(p, f, cx, y, bw, 32.0, &label, None, Look::Soft, QUICK + i as u32);
            cx += bw + 8.0;
        }
        y += 52.0;
        let (cols, cw) = grid(w, 250.0);
        let ch = 300.0;
        let n = self.data.timers.len();
        for i in 0..n {
            let (tx, ty) = cell(i, cols, cw, ch, x, y);
            if ty > self.body.1 || ty + ch < self.body.0 {
                continue;
            }
            self.draw_timer_card(p, f, tx, ty, cw, ch, i, now, kit);
        }
        let (tx, ty) = cell(n, cols, cw, ch, x, y);
        self.add_tile(p, f, tx, ty, cw, ch, "Add timer", kit);
        y += (n / cols + 1) as f32 * (ch + GAP);
        if n == 0 {
            p.text(
                "Timers you add stay here, ready to start again.",
                &f.body,
                x,
                y,
                w,
                22.0,
                Align::Left,
                st.ink(0.55),
            );
            y += 30.0;
        }
        y - y0
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_timer_card(
        &self,
        p: &Painter,
        f: &Fonts,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        i: usize,
        now: i64,
        kit: &mut Kit,
    ) {
        let st = style();
        let Some(t) = self.data.timers.get(i) else { return };
        let Some(ty) = &self.fonts else { return };
        let over = t.over(now).filter(|_| self.data.settings.overtime);
        let ringing = self.data.ringing.iter().any(|r| !r.alarm && r.id == t.id);
        self.card(p, x, y, w, h, false);
        if ringing {
            p.rrect(x, y, w, h, st.r(h, 12.0), st.accent.alpha(0.1));
        }
        let name = if t.name.is_empty() { clockdata::duration_words(t.total_ms) } else { t.name.clone() };
        p.text(&name, &f.title, x + 18.0, y + 14.0, w - 130.0, 24.0, Align::Left, st.ink(0.95));
        let sub = if t.quick { "Quick timer".to_string() } else { clockdata::duration_words(t.total_ms) };
        p.text(&sub, &f.small, x + 18.0, y + 38.0, w - 130.0, 16.0, Align::Left, st.ink(0.55));
        // Top right: delete, edit, the mini window.
        for (k, (glyph, id)) in [(0xE74D, T_DEL), (0xE70F, T_EDIT), (0xE8A7, T_MINI)].iter().enumerate() {
            let bx = x + w - 26.0 - k as f32 * 34.0;
            self.guard(kit, y + 30.0);
            kit.round(p, f, bx, y + 30.0, 15.0, *glyph, Look::Plain, id + i as u32);
        }
        // The ring: what's left of it runs down from twelve o'clock.
        let (cx, cy) = (x + w / 2.0, y + 150.0);
        let r = (w * 0.3).min(84.0);
        p.stroke_circle(cx, cy, r, st.wash(0.08), 8.0);
        if over.is_some() || t.done_at.is_some() {
            p.stroke_circle(cx, cy, r, RED, 8.0);
        } else {
            let left = 1.0 - t.progress(now);
            if left > 0.001 {
                p.arc(cx, cy, r, -FRAC_PI_2, -FRAC_PI_2 + left.min(0.9999) * TAU, st.accent, 8.0);
            }
        }
        let (text, ink) = match over {
            Some(ms) => (format!("\u{2212}{}", clockdata::hms(ms, false)), RED),
            None if t.done_at.is_some() => ("00:00".to_string(), RED),
            None => (clockdata::countdown(t.left(now)), st.ink(0.97)),
        };
        p.text(&text, &ty.count, cx - r, cy - 24.0, 2.0 * r, 48.0, Align::Center, ink);
        let state = if t.done_at.is_some() {
            "Done"
        } else if !t.running() && t.left_ms < t.total_ms {
            "Paused"
        } else {
            ""
        };
        p.text(state, &f.small, cx - r, cy + 22.0, 2.0 * r, 18.0, Align::Center, st.ink(0.55));
        // Under it: reset, play / pause (Restart once it's done), a minute more.
        let by = y + h - 36.0;
        self.guard(kit, by);
        let play = if t.running() { 0xE769 } else if t.done_at.is_some() { 0xE72C } else { 0xE768 };
        kit.round(p, f, cx, by, 22.0, play, Look::Accent, T_PLAY + i as u32);
        kit.round(p, f, cx - 60.0, by, 17.0, 0xE777, Look::Plain, T_RESET + i as u32);
        kit.button(p, f, cx + 40.0, by - 16.0, 70.0, 32.0, "+1 min", None, Look::Soft, T_MORE + i as u32);
    }

    // -------------------------------------------------------- alarms --

    pub(super) fn draw_alarms(&mut self, p: &Painter, f: &Fonts, x: f32, y0: f32, w: f32, kit: &mut Kit) -> f32 {
        let st = style();
        let now = Self::now();
        let local = clockdata::Local::now();
        let h24 = self.h24();
        let mut y = y0;
        let next = match self.data.next_alarm(local, now) {
            Some((mins, a)) => {
                let day = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]
                    [((local.weekday as i64 + (local.hour as i64 * 60 + local.minute as i64 + mins) / 1440) % 7) as usize];
                format!("Next alarm: {day} {} \u{b7} {}", clockdata::time_text(a.hour, a.minute, h24), clockdata::until_text(mins))
            }
            None => "No alarms are on".into(),
        };
        p.text(&next, &f.title, x, y, w, 26.0, Align::Left, st.ink(0.9));
        let note = if self.data.settings.wake {
            "They ring with Clock closed, and wake the PC from sleep (Settings)."
        } else {
            "They ring with Clock closed (the PC has to be awake)."
        };
        p.text(note, &f.small, x, y + 26.0, w, 18.0, Align::Left, st.ink(0.5));
        y += 60.0;
        let (cols, cw) = grid(w, 290.0);
        let ch = 136.0;
        let n = self.data.alarms.len();
        for i in 0..n {
            let (ax, ay) = cell(i, cols, cw, ch, x, y);
            let Some(a) = self.data.alarms.get(i).cloned() else { continue };
            let pos = self.switch_pos(a.id, a.on);
            if ay > self.body.1 || ay + ch < self.body.0 {
                continue;
            }
            let id = A_CARD + i as u32;
            let hot = kit.lit(id).0;
            self.card(p, ax, ay, cw, ch, hot);
            if self.data.ringing.iter().any(|r| r.alarm && r.id == a.id) {
                p.rrect(ax, ay, cw, ch, st.r(ch, 12.0), st.accent.alpha(0.1));
            }
            let ink = st.ink(if a.on || a.snoozed_until.is_some() { 0.97 } else { 0.5 });
            let (time, ampm) = time_parts(a.hour, a.minute, h24);
            if let Some(t) = &self.fonts {
                p.text(&time, &t.time, ax + 20.0, ay + 14.0, cw - 100.0, 42.0, Align::Left, ink);
                let tw = p.measure(&time, &t.time);
                p.text(ampm, &f.title, ax + 26.0 + tw, ay + 24.0, 40.0, 30.0, Align::Left, ink.alpha(0.7));
            }
            let label = if a.label.is_empty() { "Alarm" } else { a.label.as_str() };
            p.text(label, &f.title, ax + 20.0, ay + 62.0, cw - 40.0, 22.0, Align::Left, ink);
            p.text(&clockdata::days_text(a.days), &f.small, ax + 20.0, ay + 86.0, cw - 40.0, 16.0, Align::Left, st.ink(0.55));
            let when = if let Some(s) = a.snoozed_until {
                let m = ((s - now).max(0) + 59_999) / 60_000;
                format!("Snoozed \u{b7} rings {}", clockdata::until_text(m))
            } else if a.on {
                format!("Rings {}", clockdata::until_text(clockdata::minutes_until(&a, local)))
            } else {
                "Off".into()
            };
            let wc = if a.on || a.snoozed_until.is_some() { st.accent } else { st.ink(0.45) };
            p.text(&when, &f.label, ax + 20.0, ay + 106.0, cw - 40.0, 18.0, Align::Left, wc);
            self.guard(kit, ay + ch / 2.0);
            kit.hit(ax, ay, cw, ch, id);
            switch(p, ax + cw - 60.0, ay + 22.0, pos);
            self.guard(kit, ay + 32.0);
            kit.hit(ax + cw - 70.0, ay + 12.0, 60.0, 40.0, A_SWITCH + i as u32);
        }
        let (tx, ty) = cell(n, cols, cw, ch, x, y);
        self.add_tile(p, f, tx, ty, cw, ch, "Add alarm", kit);
        y += (n / cols + 1) as f32 * (ch + GAP);
        y - y0
    }

    // ----------------------------------------------------- stopwatch --

    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_stopwatch(
        &mut self,
        p: &Painter,
        f: &Fonts,
        x: f32,
        y0: f32,
        w: f32,
        _view: f32,
        kit: &mut Kit,
    ) -> f32 {
        let st = style();
        let now = Self::now();
        let watch = self.data.watch.clone();
        let t = watch.now(now);
        let mut y = y0 + 20.0;
        let cx = x + w / 2.0;
        self.draw_watch_time(p, cx, y + 60.0, w - 20.0, t, 1.0);
        y += 150.0;
        let running = watch.since.is_some();
        self.guard(kit, y + 10.0);
        kit.round(p, f, cx - 76.0, y + 10.0, 24.0, 0xE7C1, Look::Plain, W_LAP);
        kit.round(p, f, cx, y + 10.0, 32.0, if running { 0xE769 } else { 0xE768 }, Look::Accent, W_TOGGLE);
        kit.round(p, f, cx + 76.0, y + 10.0, 24.0, 0xE777, Look::Plain, W_RESET);
        y += 56.0;
        p.text("Space starts and stops \u{b7} L takes a lap \u{b7} R resets", &f.small, x, y, w, 18.0, Align::Center, st.ink(0.45));
        y += 34.0;
        if watch.laps.is_empty() {
            return y - y0;
        }
        // The laps, newest first, the fastest and slowest marked.
        let splits = watch.splits();
        let marks = splits.len() >= 3;
        let best = splits.iter().enumerate().min_by_key(|(_, s)| **s).map(|(i, _)| i);
        let worst = splits.iter().enumerate().max_by_key(|(_, s)| **s).map(|(i, _)| i);
        let lw = w.min(620.0);
        let lx = cx - lw / 2.0;
        let rows = splits.len() as f32;
        let lh = 44.0 + rows * 40.0;
        self.card(p, lx, y, lw, lh, false);
        let cols = [lx + 24.0, lx + lw * 0.42, lx + lw - 24.0];
        p.text("Lap", &f.label, cols[0], y + 10.0, 120.0, 24.0, Align::Left, st.ink(0.55));
        p.text("Lap time", &f.label, cols[1] - 60.0, y + 10.0, 160.0, 24.0, Align::Center, st.ink(0.55));
        p.text("Total", &f.label, cols[2] - 160.0, y + 10.0, 160.0, 24.0, Align::Right, st.ink(0.55));
        let mut ry = y + 44.0;
        for i in (0..splits.len()).rev() {
            if ry + 40.0 >= self.body.0 && ry <= self.body.1 {
                p.line(lx + 16.0, ry, lx + lw - 16.0, ry, st.line(), p.px(1.0));
                let (tag, c) = match (marks, Some(i) == best, Some(i) == worst) {
                    (true, true, _) => ("Fastest", GREEN),
                    (true, _, true) => ("Slowest", RED),
                    _ => ("", st.ink(0.92)),
                };
                p.text(&format!("{}", i + 1), &f.body, cols[0], ry, 60.0, 40.0, Align::Left, st.ink(0.75));
                if !tag.is_empty() {
                    p.text(tag, &f.small, cols[0] + 36.0, ry, 80.0, 40.0, Align::Left, c);
                }
                p.text(&clockdata::hms(splits[i], true), &f.num, cols[1] - 80.0, ry, 200.0, 40.0, Align::Center, c);
                p.text(&clockdata::hms(watch.laps[i], true), &f.body, cols[2] - 160.0, ry, 160.0, 40.0, Align::Right, st.ink(0.6));
            }
            ry += 40.0;
        }
        y += lh + 20.0;
        y - y0
    }

    /// The stopwatch's time, centred on (cx, cy), no wider than `w`: big
    /// minutes and seconds, smaller hundredths.
    pub(super) fn draw_watch_time(&self, p: &Painter, cx: f32, cy: f32, w: f32, ms: u64, scale: f32) {
        let st = style();
        let Some(t) = &self.fonts else { return };
        let main = clockdata::hms(ms, false);
        let cents = format!(".{:02}", (ms % 1000) / 10);
        let (mw, cw) = (p.measure(&main, &t.huge), p.measure(&cents, &t.time));
        let whole = mw + cw + 4.0;
        let k = (w / whole).min(1.0) * scale;
        p.scaled(k, cx, cy, || {
            let x = cx - whole / 2.0;
            p.text(&main, &t.huge, x, cy - 44.0, mw + 8.0, 88.0, Align::Left, st.ink(0.98));
            p.text(&cents, &t.time, x + mw + 4.0, cy - 14.0, cw + 8.0, 50.0, Align::Left, st.ink(0.6));
        });
    }

    // --------------------------------------------------- world clock --

    pub(super) fn draw_world(&mut self, p: &Painter, f: &Fonts, x: f32, y0: f32, w: f32, kit: &mut Kit) -> f32 {
        let st = style();
        let mut y = y0;
        // The map, night shaded, the places pinned.
        let inner = w - 32.0;
        let mh = crate::worldmap::height_for(inner).min(300.0);
        let mw = mh * crate::worldmap::COLS as f32 / crate::worldmap::ROWS as f32;
        self.card(p, x, y, w, mh + 32.0, false);
        let (mx, my) = (x + (w - mw) / 2.0, y + 16.0);
        if let Some(utc) = worldclock::utc_at(self.compare) {
            let doy = (crate::ics::days_from_civil(utc.wYear as i32, utc.wMonth as u32, utc.wDay as u32)
                - crate::ics::days_from_civil(utc.wYear as i32, 1, 1)
                + 1) as u32;
            let hours = utc.wHour as f32 + utc.wMinute as f32 / 60.0;
            let sun = crate::worldmap::sun(doy, hours);
            let minute = crate::ics::days_from_civil(utc.wYear as i32, utc.wMonth as u32, utc.wDay as u32) as u64 * 1440
                + utc.wHour as u64 * 60
                + utc.wMinute as u64;
            let key = 0xC10C_0000_0000 ^ (minute << 2) ^ st.dark as u64 ^ ((st.accent.0 * 255.0) as u64) << 40;
            let ink = st.ink(1.0);
            let glow = st.accent.alpha(0.9);
            p.cached(key, mx, my, mw, mh, 1.0, |p, x, y, _| crate::worldmap::draw(p, x, y, mw, mh, sun, ink, glow));
        }
        for c in &self.places {
            let Some((lat, lon)) = worldclock::position(&c.label) else { continue };
            let (px, py) = crate::worldmap::to_xy(lat, lon, mx, my, mw, mh);
            p.circle(px, py, 5.5, st.popup);
            p.circle(px, py, 4.0, st.accent);
            if mw > 480.0 {
                let tw = p.measure(&c.label, &f.small) + 12.0;
                let lx = (px - tw / 2.0).clamp(mx, mx + mw - tw);
                p.rrect(lx, py - 26.0, tw, 18.0, 9.0, st.popup.alpha(0.9));
                p.text(&c.label, &f.small, lx, py - 26.0, tw, 18.0, Align::Center, st.ink(0.9));
            }
        }
        y += mh + 32.0 + GAP;
        // Compare: slide to see the time everywhere at another moment.
        let sh = 56.0;
        self.card(p, x, y, w, sh, false);
        p.text("Compare", &f.title, x + 18.0, y, 100.0, sh, Align::Left, st.ink(0.92));
        let (sx, sw) = (x + 120.0, (w - 120.0 - 200.0).max(80.0));
        let sy = y + sh / 2.0;
        self.slider = if sy > self.body.0 && sy < self.body.1 { (sx, sy, sw) } else { (0.0, 0.0, 0.0) };
        p.rrect(sx, sy - 2.0, sw, 4.0, 2.0, st.wash(0.14));
        let frac = (self.compare as f32 / (12.0 * 3_600_000.0) + 1.0) / 2.0;
        let mid = sx + sw / 2.0;
        let kx = sx + sw * frac;
        p.rrect(mid.min(kx), sy - 2.0, (kx - mid).abs(), 4.0, 2.0, st.accent);
        p.line(mid, sy - 7.0, mid, sy + 7.0, st.ink(0.3), 1.0);
        p.circle(kx, sy, 10.0, st.popup);
        p.circle(kx, sy, if self.slide.is_some() { 7.0 } else { 6.0 }, st.accent);
        let off = if self.compare == 0 {
            "Now".to_string()
        } else {
            let m = self.compare / 60_000;
            let sign = if m > 0 { "+" } else { "\u{2212}" };
            match (m.abs() / 60, m.abs() % 60) {
                (h, 0) => format!("{sign}{h} h"),
                (0, mm) => format!("{sign}{mm} min"),
                (h, mm) => format!("{sign}{h} h {mm}"),
            }
        };
        p.text(&off, &f.title, sx + sw + 16.0, y, 90.0, sh, Align::Left, st.ink(0.9));
        if self.compare != 0 {
            self.guard(kit, sy);
            kit.button(p, f, x + w - 78.0, sy - 16.0, 64.0, 32.0, "Now", None, Look::Soft, NOW);
        }
        y += sh + GAP;
        // The places: here first.
        let (cols, cw) = grid(w, 250.0);
        let ch = 118.0;
        let here = worldclock::local_at(self.compare);
        let analog = self.data.settings.analog;
        let h24 = self.h24();
        let n = self.places.len() + 1;
        for i in 0..n {
            let (px, py) = cell(i, cols, cw, ch, x, y);
            if py > self.body.1 || py + ch < self.body.0 {
                continue;
            }
            self.card(p, px, py, cw, ch, false);
            let (label, there) = if i == 0 {
                ("Here".to_string(), here)
            } else {
                let c = &self.places[i - 1];
                (c.label.clone(), c.at(self.compare))
            };
            p.text(&label, &f.title, px + 18.0, py + 14.0, cw - 130.0, 24.0, Align::Left, st.ink(0.95));
            let Some(t) = there else {
                p.text("Windows doesn't know this place", &f.small, px + 18.0, py + 40.0, cw - 36.0, 18.0, Align::Left, st.ink(0.5));
                continue;
            };
            let diff = match (&here, i) {
                (_, 0) => "Your time".to_string(),
                (Some(h), _) => diff_text(&t, h),
                (None, _) => String::new(),
            };
            p.text(&diff, &f.small, px + 18.0, py + 40.0, cw - 130.0, 18.0, Align::Left, st.ink(0.55));
            let day = (6..18).contains(&t.wHour);
            p.glyph_at(if day { 0xE706 } else { 0xE708 }, px + 28.0, py + ch - 28.0, 16.0, st.ink(0.55));
            let date = format!("{} {}", weekday(&t), t.wDay);
            p.text(&date, &f.small, px + 44.0, py + ch - 38.0, 100.0, 20.0, Align::Left, st.ink(0.55));
            if analog {
                face(p, px + cw - 56.0, py + ch / 2.0 + 4.0, 38.0, &t, day);
            } else if let Some(ty) = &self.fonts {
                let (time, ampm) = time_parts(t.wHour as u8, t.wMinute as u8, h24);
                let aw = if ampm.is_empty() { 0.0 } else { p.measure(ampm, &f.body) + 6.0 };
                p.text(&time, &ty.time, px + 18.0, py + ch - 54.0, cw - 36.0 - aw, 44.0, Align::Right, st.ink(0.97));
                p.text(ampm, &f.body, px + cw - 18.0 - aw, py + ch - 44.0, aw, 30.0, Align::Right, st.ink(0.6));
            }
            if i > 0 {
                let j = (i - 1) as u32;
                let glyphs = [(0xE711, P_DEL), (0xE70D, P_DOWN), (0xE70E, P_UP)];
                for (k, (g, id)) in glyphs.iter().enumerate() {
                    let bx = px + cw - 24.0 - k as f32 * 30.0;
                    if analog && k > 0 {
                        // Room for the face: just remove.
                        break;
                    }
                    self.guard(kit, py + 26.0);
                    kit.round(p, f, bx, py + 26.0, 13.0, *g, Look::Plain, id + j);
                }
            }
        }
        let (tx, ty) = cell(n, cols, cw, ch, x, y);
        self.add_tile(p, f, tx, ty, cw, ch, "Add a place", kit);
        y += (n / cols + 1) as f32 * (ch + GAP);
        y - y0
    }

    // --------------------------------------------------------- focus --

    pub(super) fn draw_focus(&mut self, p: &Painter, f: &Fonts, x: f32, y0: f32, w: f32, kit: &mut Kit) -> f32 {
        let st = style();
        let mut y = y0;
        let Some(focus) = self.focus.clone() else {
            empty_state(
                p,
                f,
                x,
                y,
                w,
                360.0,
                0xE82F,
                "Focus is Cascade's",
                "The focus timer is the notch's own. Once Cascade has run, it shows here.",
                false,
            );
            return 380.0;
        };
        let now = Self::now();
        let wide = w >= 760.0;
        let lw = if wide { (w - GAP) * 0.5 } else { w };
        let lh = 400.0;
        self.card(p, x, y, lw, lh, false);
        let (cx, cy) = (x + lw / 2.0, y + 190.0);
        self.draw_focus_ring(p, f, cx, cy, 120.0, &focus, now);
        let by = y + lh - 56.0;
        self.guard(kit, by);
        let play = if focus.ends_at.is_some() { 0xE769 } else { 0xE768 };
        kit.round(p, f, cx - 76.0, by, 22.0, 0xE777, Look::Plain, F_RESET);
        kit.round(p, f, cx, by, 30.0, play, Look::Accent, F_TOGGLE);
        kit.round(p, f, cx + 76.0, by, 22.0, 0xE893, Look::Plain, F_SKIP);
        let lens = format!(
            "{} min focus, {} min break \u{b7} the notch's focus timer (lengths in Settings > Notch)",
            focus.focus_ms / 60_000,
            focus.break_ms / 60_000
        );
        p.text(&lens, &f.small, x + 12.0, y + lh - 24.0, lw - 24.0, 18.0, Align::Center, st.ink(0.5));
        // The daily goal.
        let (gx, gy, gw) = if wide { (x + lw + GAP, y, w - lw - GAP) } else { (x, y + lh + GAP, w) };
        let gh = 400.0;
        self.card(p, gx, gy, gw, gh, false);
        let goal = self.data.settings.focus_goal;
        let today = clockdata::Local::now();
        let date = today.date();
        let mins = self.focus_days.iter().find(|(d, _)| *d == date).map_or(0, |(_, m)| *m);
        if let Some(t) = &self.fonts {
            p.text("Daily goal", &t.head, gx + 20.0, gy + 14.0, gw - 40.0, 28.0, Align::Left, st.ink(0.95));
        }
        let line = if goal == 0 {
            format!("{} today", minutes_words(mins))
        } else {
            format!("{} of {} today", minutes_words(mins), minutes_words(goal))
        };
        p.text(&line, &f.body, gx + 20.0, gy + 44.0, gw - 40.0, 22.0, Align::Left, st.ink(0.75));
        if goal > 0 {
            let bw = gw - 40.0;
            p.rrect(gx + 20.0, gy + 74.0, bw, 8.0, 4.0, st.wash(0.1));
            let k = (mins as f32 / goal as f32).clamp(0.0, 1.0);
            if k > 0.0 {
                p.rrect(gx + 20.0, gy + 74.0, (bw * k).max(8.0), 8.0, 4.0, if k >= 1.0 { GREEN } else { st.accent });
            }
            let streak = streak(&self.focus_days, goal, &date);
            let s = match streak {
                0 => "Meet it today to start a streak".to_string(),
                1 => "1 day in a row".to_string(),
                n => format!("{n} days in a row"),
            };
            p.text(&s, &f.small, gx + 20.0, gy + 88.0, bw, 18.0, Align::Left, st.ink(0.55));
        }
        // The goal's length.
        let mut cx2 = gx + 20.0;
        let goals = ["Off", "30 min", "1 h", "2 h", "3 h", "4 h"];
        let values = [0, 30, 60, 120, 180, 240];
        for (i, g) in goals.iter().enumerate() {
            let bw = p.measure(g, &f.body) + 24.0;
            if cx2 + bw > gx + gw - 20.0 {
                break;
            }
            let look = if values[i] == goal { Look::Chosen } else { Look::Soft };
            self.guard(kit, gy + 134.0);
            kit.button(p, f, cx2, gy + 118.0, bw, 32.0, g, None, look, F_GOAL + i as u32);
            cx2 += bw + 6.0;
        }
        // The last seven days.
        let days: Vec<(String, u32)> = (0..7)
            .rev()
            .map(|back| {
                let dk = today.day_key() / 1440 - back;
                let (yy, mm, dd) = crate::ics::civil_from_days(dk);
                let d = format!("{yy:04}-{mm:02}-{dd:02}");
                let m = self.focus_days.iter().find(|(x, _)| *x == d).map_or(0, |(_, m)| *m);
                let wd = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"][((today.weekday as i64 - back).rem_euclid(7)) as usize];
                (wd.to_string(), m)
            })
            .collect();
        let top = days.iter().map(|(_, m)| *m).max().unwrap_or(0).max(goal).max(30) as f32;
        let (cx0, cy0, chh) = (gx + 20.0, gy + 176.0, 170.0);
        let slot = (gw - 40.0) / 7.0;
        if goal > 0 {
            let gyl = cy0 + chh - chh * goal as f32 / top;
            p.line(cx0, gyl, gx + gw - 20.0, gyl, st.accent.alpha(0.45), 1.0);
        }
        for (i, (label, m)) in days.iter().enumerate() {
            let bx = cx0 + i as f32 * slot + slot * 0.25;
            let bh = (chh * *m as f32 / top).max(if *m > 0 { 4.0 } else { 2.0 });
            let c = if goal > 0 && *m >= goal { GREEN } else if i == 6 { st.accent } else { st.ink(0.35) };
            p.rrect(bx, cy0 + chh - bh, slot * 0.5, bh, 3.0, c);
            p.text(label, &f.small, cx0 + i as f32 * slot, cy0 + chh + 4.0, slot, 18.0, Align::Center, st.ink(0.55));
        }
        y += if wide { lh } else { lh + GAP + gh };
        y + GAP - y0
    }

    /// The focus timer's ring: what's left of the phase, in the accent for
    /// focus and green for a break, with the time and the phase in it.
    pub(super) fn draw_focus_ring(&self, p: &Painter, f: &Fonts, cx: f32, cy: f32, r: f32, focus: &Focus, now: i64) {
        let st = style();
        let left = focus.left(now);
        let frac = left as f32 / focus.phase_ms().max(1) as f32;
        let c = if focus.focus { st.accent } else { GREEN };
        let width = (r * 0.08).max(5.0);
        p.stroke_circle(cx, cy, r, st.wash(0.08), width);
        if frac > 0.001 {
            p.arc(cx, cy, r, -FRAC_PI_2, -FRAC_PI_2 + frac.min(0.9999) * TAU, c, width);
        }
        if let Some(t) = &self.fonts {
            let font = if r > 90.0 { &t.huge } else { &t.count };
            let k = if r > 90.0 { (r * 1.5 / p.measure("00:00", font)).min(1.0) } else { 1.0 };
            p.scaled(k, cx, cy, || {
                p.text(&clockdata::countdown(left), font, cx - r, cy - r * 0.35, 2.0 * r, r * 0.7, Align::Center, st.ink(0.97));
            });
        }
        let phase = match (focus.focus, focus.ends_at.is_some()) {
            (true, true) => "Focusing",
            (true, false) => "Focus",
            (false, true) => "On a break",
            (false, false) => "Break",
        };
        p.text(phase, &f.title, cx - r, cy + r * 0.32, 2.0 * r, 24.0, Align::Center, c);
    }

    // ------------------------------------------------------ settings --

    pub(super) fn draw_settings(&mut self, p: &Painter, f: &Fonts, x: f32, y0: f32, w: f32, kit: &mut Kit) -> f32 {
        let st = style();
        let mut y = y0;
        let s = self.data.settings.clone();
        let row = |p: &Painter, y: f32, title: &str, text: &str| -> f32 {
            let h = if text.is_empty() { 60.0 } else { 72.0 };
            self.card(p, x, y, w, h, false);
            let ty = if text.is_empty() { y } else { y + 12.0 };
            let th = if text.is_empty() { h } else { 24.0 };
            p.text(title, &f.body, x + 20.0, ty, w * 0.55, th, Align::Left, st.ink(0.95));
            if !text.is_empty() {
                p.text(text, &f.small, x + 20.0, y + 38.0, w * 0.55, 18.0, Align::Left, st.ink(0.55));
            }
            h
        };
        let heading = |p: &Painter, y: f32, text: &str| {
            p.text(text, &f.label, x + 2.0, y, w, 30.0, Align::Left, st.ink(0.75));
        };
        // Choices on the right of a row: (labels, which is on, first id).
        let chips = |p: &Painter, kit: &mut Kit, y: f32, h: f32, labels: &[&str], on: usize, id: u32| {
            let widths: Vec<f32> = labels.iter().map(|l| p.measure(l, &f.body) + 26.0).collect();
            let mut bx = x + w - 20.0 - widths.iter().sum::<f32>() - 6.0 * (labels.len() - 1) as f32;
            for (i, l) in labels.iter().enumerate() {
                let look = if i == on { Look::Chosen } else { Look::Soft };
                self.guard(kit, y + h / 2.0);
                kit.button(p, f, bx, y + (h - 32.0) / 2.0, widths[i], 32.0, l, None, look, id + i as u32);
                bx += widths[i] + 6.0;
            }
        };
        let toggle = |p: &Painter, kit: &mut Kit, y: f32, h: f32, on: bool, id: u32| {
            switch(p, x + w - 60.0, y + (h - 20.0) / 2.0, if on { 1.0 } else { 0.0 });
            self.guard(kit, y + h / 2.0);
            kit.hit(x + w - 70.0, y + h / 2.0 - 20.0, 60.0, 40.0, id);
        };
        heading(p, y, "Time");
        y += 32.0;
        let win = if clockdata::windows_24h() { "As Windows (24-hour)" } else { "As Windows (12-hour)" };
        let h = row(p, y, "Time format", "Alarms, the World clock and the notch");
        let on = match s.clock24 {
            None => 0,
            Some(false) => 1,
            Some(true) => 2,
        };
        chips(p, kit, y, h, &[win, "12-hour", "24-hour"], on, S_FORMAT);
        y += h + 6.0;
        let h = row(p, y, "World clock faces", "");
        chips(p, kit, y, h, &["Digital", "Analogue"], s.analog as usize, S_FACE);
        y += h + 20.0;
        heading(p, y, "Ringing");
        y += 32.0;
        let sound_row = |p: &Painter, kit: &mut Kit, y: f32, title: &str, name: &str, id: u32| -> f32 {
            let h = row(p, y, title, &sound_name(name));
            self.guard(kit, y + h / 2.0);
            kit.button(p, f, x + w - 120.0, y + (h - 32.0) / 2.0, 100.0, 32.0, "Change", None, Look::Soft, id);
            h
        };
        y += sound_row(p, kit, y, "Alarm sound", &s.alarm_sound, S_ALARM_SOUND) + 6.0;
        y += sound_row(p, kit, y, "Timer sound", &s.timer_sound, S_TIMER_SOUND) + 6.0;
        let h = row(p, y, "Ring for", "Then it stops and goes in notifications as missed");
        let rings = [1u8, 5, 10, 20, 30];
        let on = rings.iter().position(|&m| m == s.ring_minutes).unwrap_or(2);
        chips(p, kit, y, h, &["1 min", "5 min", "10 min", "20 min", "30 min"], on, S_RING);
        y += h + 6.0;
        let h = row(p, y, "Ring during Quiet hours", "Off: they wait silently in notifications");
        toggle(p, kit, y, h, s.ring_in_quiet, S_QUIET);
        y += h + 6.0;
        let h = row(p, y, "Wake the PC for alarms", "From sleep, when Windows allows wake timers (it does by default)");
        toggle(p, kit, y, h, s.wake, S_WAKE);
        y += h + 6.0;
        let h = row(p, y, "Count past zero", "A finished timer counts up until you dismiss it");
        toggle(p, kit, y, h, s.overtime, S_OVER);
        y += h + 6.0;
        let h = row(p, y, "Show in the notch", "Running timers, and an alarm in the next hour, while the notch rests");
        toggle(p, kit, y, h, s.notch, S_NOTCH);
        y += h + 20.0;
        heading(p, y, "Keys");
        y += 32.0;
        let keys = [
            ("Space", "Start or stop the stopwatch, a timer or focus"),
            ("L / R", "Stopwatch: lap / reset"),
            ("Ctrl+N", "Add a timer, an alarm or a place"),
            ("Ctrl+1 to 5", "Go to a page"),
            ("F11", "Full screen (Esc to leave)"),
            ("Start search", "\u{201c}timer 10 min\u{201d}, \u{201c}alarm 7am\u{201d}"),
        ];
        let kh = 16.0 + keys.len() as f32 * 30.0;
        self.card(p, x, y, w, kh, false);
        for (i, (k, d)) in keys.iter().enumerate() {
            let ry = y + 8.0 + i as f32 * 30.0;
            p.text(k, &f.num, x + 20.0, ry, 130.0, 30.0, Align::Left, st.ink(0.9));
            p.text(d, &f.body, x + 160.0, ry, w - 180.0, 30.0, Align::Left, st.ink(0.65));
        }
        y += kh + GAP;
        y - y0
    }
}

/// "+9 h", "Tomorrow, −2 h 30": how far `there` is from `here`.
fn diff_text(there: &SYSTEMTIME, here: &SYSTEMTIME) -> String {
    let mins = |t: &SYSTEMTIME| {
        crate::ics::days_from_civil(t.wYear as i32, t.wMonth as u32, t.wDay as u32) * 1440
            + t.wHour as i64 * 60
            + t.wMinute as i64
    };
    let ahead = mins(there) - mins(here);
    let day = if there.wDay == here.wDay {
        "Today"
    } else if ahead > 0 {
        "Tomorrow"
    } else {
        "Yesterday"
    };
    if ahead == 0 {
        return format!("{day}, same time");
    }
    let sign = if ahead > 0 { "+" } else { "\u{2212}" };
    match (ahead.abs() / 60, ahead.abs() % 60) {
        (h, 0) => format!("{day}, {sign}{h} h"),
        (h, m) => format!("{day}, {sign}{h} h {m:02}"),
    }
}

fn weekday(t: &SYSTEMTIME) -> &'static str {
    ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"][t.wDayOfWeek as usize % 7]
}

/// An analogue clock face `r` round on (cx, cy): light by day, dark by night.
pub(super) fn face(p: &Painter, cx: f32, cy: f32, r: f32, t: &SYSTEMTIME, day: bool) {
    let st = style();
    let (plate, ink) = if day { (Color(0.97, 0.97, 0.96, 1.0), Color(0.1, 0.1, 0.12, 1.0)) } else { (Color(0.13, 0.14, 0.17, 1.0), Color(0.95, 0.95, 0.97, 1.0)) };
    p.circle(cx, cy, r, plate);
    p.stroke_circle(cx, cy, r, st.line(), 1.0);
    for i in 0..12 {
        let a = i as f32 / 12.0 * TAU;
        let (inner, width) = if i % 3 == 0 { (r * 0.78, 2.0) } else { (r * 0.86, 1.0) };
        p.line(cx + a.sin() * inner, cy - a.cos() * inner, cx + a.sin() * r * 0.93, cy - a.cos() * r * 0.93, ink.alpha(0.6), width);
    }
    let m = t.wMinute as f32 + t.wSecond as f32 / 60.0;
    let h = (t.wHour % 12) as f32 + m / 60.0;
    let hand = |a: f32, len: f32, width: f32, c: Color| {
        p.line(cx, cy, cx + a.sin() * len, cy - a.cos() * len, c, width);
    };
    hand(h / 12.0 * TAU, r * 0.5, 3.0, ink);
    hand(m / 60.0 * TAU, r * 0.75, 2.0, ink);
    p.circle(cx, cy, 2.5, st.accent);
}

/// "1 h 30 min", "45 min".
fn minutes_words(m: u32) -> String {
    clockdata::duration_words(m as u64 * 60_000)
}

/// Days in a row the goal was met, up to today (today counts once it's met).
fn streak(days: &[(String, u32)], goal: u32, today: &str) -> u32 {
    let met = |d: &str| days.iter().any(|(x, m)| x == d && *m >= goal);
    let key = |d: &str| -> Option<i64> {
        let mut it = d.split('-');
        let y = it.next()?.parse().ok()?;
        let m = it.next()?.parse().ok()?;
        let dd = it.next()?.parse().ok()?;
        Some(crate::ics::days_from_civil(y, m, dd))
    };
    let Some(t) = key(today) else { return 0 };
    let start = if met(today) { t } else { t - 1 };
    let mut n = 0;
    loop {
        let (y, m, d) = crate::ics::civil_from_days(start - n as i64);
        if !met(&format!("{y:04}-{m:02}-{d:02}")) {
            return n;
        }
        n += 1;
    }
}

/// A sound's name as shown ("Chimes", or a file's name).
pub(super) fn sound_name(name: &str) -> String {
    if let Some((_, shown)) = clockdata::SOUNDS.iter().find(|(stem, _)| *stem == name) {
        return shown.to_string();
    }
    if name.is_empty() || name == "none" {
        return "None".into();
    }
    std::path::Path::new(name).file_stem().map_or_else(|| name.to_string(), |s| s.to_string_lossy().into_owned())
}
