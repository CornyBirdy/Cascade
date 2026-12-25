//! Clock's sheets: the card that comes up over a page to add or edit a
//! timer or an alarm, to find a place for the World clock, or to pick a
//! sound. Times are typed (digits fill the part that's picked and move on),
//! scrolled over with the wheel, or stepped with the arrows and ▲ ▼.

use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VK_BACK, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT, VK_TAB, VK_UP,
};

use super::*;
use crate::clockdata::{Alarm, Timer};

// Ids within a sheet (added to `SH`).
const SAVE: u32 = 1;
const CANCEL: u32 = 2;
const DELETE: u32 = 3;
const START: u32 = 4;
const NAME: u32 = 5;
const SEG: u32 = 10;
const SEG_UP: u32 = 20;
const SEG_DOWN: u32 = 30;
const AM: u32 = 40;
const PM: u32 = 41;
const DAY: u32 = 50;
const DAYS: u32 = 60;
const SNOOZE: u32 = 70;
const SOUND: u32 = 80;
const RESULT: u32 = 100;
const PICK: u32 = 200;
const PLAY: u32 = 300;
const FILE: u32 = 400;
const SAME: u32 = 401;
const BACKDROP: u32 = 500;
const CARD: u32 = 501;

const SNOOZES: [u8; 5] = [5, 10, 15, 20, 30];
const DAY_LETTERS: [&str; 7] = ["M", "T", "W", "T", "F", "S", "S"];
/// Places offered before anything's typed.
const SUGGEST: [&str; 8] = ["London", "New York", "Tokyo", "Los Angeles", "Paris", "Singapore", "Dubai", "Auckland"];

/// Whose sound the sounds sheet picks.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum SoundFor {
    Alarms,
    Timers,
    /// The alarm being edited (the sheet under it).
    Alarm,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Field {
    None,
    Name,
    Seg(usize),
}

#[derive(Clone)]
enum Kind {
    Timer { id: Option<u64>, name: String, hms: [u32; 3] },
    Alarm { alarm: Alarm, new: bool },
    Place { query: String, found: Vec<(String, String, String)> },
    Sounds { whose: SoundFor, chosen: String, back: Option<Box<Sheet>> },
}

#[derive(Clone)]
pub(super) struct Sheet {
    kind: Kind,
    field: Field,
    /// Digits typed into the time part that's picked.
    typed: u8,
    pub(super) closing: bool,
}

impl Sheet {
    pub(super) fn timer(t: Option<&Timer>) -> Self {
        let (id, name, ms) = match t {
            Some(t) => (Some(t.id), t.name.clone(), t.total_ms),
            None => (None, String::new(), 5 * 60_000),
        };
        let s = ms / 1000;
        Self {
            kind: Kind::Timer { id, name, hms: [(s / 3600) as u32, (s / 60 % 60) as u32, (s % 60) as u32] },
            field: Field::Seg(1),
            typed: 0,
            closing: false,
        }
    }

    pub(super) fn alarm(a: Option<&Alarm>) -> Self {
        let (alarm, new) = match a {
            Some(a) => (a.clone(), false),
            None => {
                let l = clockdata::Local::now();
                // The next whole hour, every weekday, as a start.
                let hour = ((l.hour + 1) % 24) as u8;
                (Alarm { id: clockdata::new_id(), hour, minute: 0, days: clockdata::WEEKDAYS, ..Default::default() }, true)
            }
        };
        Self { kind: Kind::Alarm { alarm, new }, field: Field::Seg(0), typed: 0, closing: false }
    }

    pub(super) fn place() -> Self {
        Self { kind: Kind::Place { query: String::new(), found: Vec::new() }, field: Field::Name, typed: 0, closing: false }
    }

    pub(super) fn sounds(whose: SoundFor, current: &str) -> Self {
        Self {
            kind: Kind::Sounds { whose, chosen: current.to_string(), back: None },
            field: Field::None,
            typed: 0,
            closing: false,
        }
    }

    /// How many time parts it has, and each one's largest value.
    fn segs(&self, h24: bool) -> Vec<u32> {
        match &self.kind {
            Kind::Timer { .. } => vec![99, 59, 59],
            Kind::Alarm { .. } => vec![if h24 { 23 } else { 12 }, 59],
            _ => Vec::new(),
        }
    }

    /// Time part `i` as shown.
    fn seg(&self, i: usize, h24: bool) -> u32 {
        match &self.kind {
            Kind::Timer { hms, .. } => hms[i],
            Kind::Alarm { alarm, .. } if i == 0 => {
                if h24 {
                    alarm.hour as u32
                } else {
                    clockdata::h12(alarm.hour).0 as u32
                }
            }
            Kind::Alarm { alarm, .. } => alarm.minute as u32,
            _ => 0,
        }
    }

    fn set_seg(&mut self, i: usize, v: u32, h24: bool) {
        match &mut self.kind {
            Kind::Timer { hms, .. } => hms[i] = v.min(if i == 0 { 99 } else { 59 }),
            Kind::Alarm { alarm, .. } if i == 0 => {
                alarm.hour = if h24 {
                    v.min(23) as u8
                } else {
                    let pm = alarm.hour >= 12;
                    (v.clamp(1, 12) % 12) as u8 + if pm { 12 } else { 0 }
                };
            }
            Kind::Alarm { alarm, .. } => alarm.minute = v.min(59) as u8,
            _ => {}
        }
    }

    /// The wheel or ▲ ▼ over time part `i`: one step, round the clock.
    pub(super) fn nudge(&mut self, i: usize, by: i32) {
        let h24 = h24_now();
        match &mut self.kind {
            Kind::Timer { hms, .. } => {
                let max = if i == 0 { 100 } else { 60 };
                hms[i] = (hms[i] as i32 + by).rem_euclid(max) as u32;
            }
            Kind::Alarm { alarm, .. } if i == 0 => alarm.hour = (alarm.hour as i32 + by).rem_euclid(24) as u8,
            Kind::Alarm { alarm, .. } => alarm.minute = (alarm.minute as i32 + by).rem_euclid(60) as u8,
            _ => {}
        }
        let _ = h24;
        self.field = Field::Seg(i);
        self.typed = 0;
    }

    /// A character typed: a digit into the picked time part, a letter into
    /// the name or the search.
    pub(super) fn typed(&mut self, c: char) -> bool {
        let h24 = h24_now();
        match self.field {
            Field::Seg(i) if c.is_ascii_digit() => {
                let max = self.segs(h24).get(i).copied().unwrap_or(59);
                let d = c.to_digit(10).unwrap_or(0);
                let mut v = if self.typed == 0 { d } else { self.seg(i, h24) * 10 + d };
                if v > max {
                    v = d;
                }
                self.set_seg(i, v, h24);
                self.typed += 1;
                // Two digits, or one that can't take another: on to the next.
                if self.typed >= 2 || v * 10 > max {
                    let n = self.segs(h24).len();
                    if i + 1 < n {
                        self.field = Field::Seg(i + 1);
                    }
                    self.typed = 0;
                }
                true
            }
            Field::Name if !c.is_control() => {
                if let Some(text) = self.text_mut() {
                    if text.chars().count() < 40 {
                        text.push(c);
                    }
                }
                self.searched();
                true
            }
            _ => false,
        }
    }

    fn text_mut(&mut self) -> Option<&mut String> {
        match &mut self.kind {
            Kind::Timer { name, .. } => Some(name),
            Kind::Alarm { alarm, .. } => Some(&mut alarm.label),
            Kind::Place { query, .. } => Some(query),
            Kind::Sounds { .. } => None,
        }
    }

    fn text(&self) -> &str {
        match &self.kind {
            Kind::Timer { name, .. } => name,
            Kind::Alarm { alarm, .. } => &alarm.label,
            Kind::Place { query, .. } => query,
            Kind::Sounds { .. } => "",
        }
    }

    /// The place search, after its text changed.
    fn searched(&mut self) {
        if let Kind::Place { query, found } = &mut self.kind {
            *found = crate::worldclock::search(query);
        }
    }

    /// The fields Tab moves through.
    fn fields(&self) -> Vec<Field> {
        match &self.kind {
            Kind::Timer { .. } => vec![Field::Seg(0), Field::Seg(1), Field::Seg(2), Field::Name],
            Kind::Alarm { .. } => vec![Field::Seg(0), Field::Seg(1), Field::Name],
            Kind::Place { .. } => vec![Field::Name],
            Kind::Sounds { .. } => Vec::new(),
        }
    }
}

fn h24_now() -> bool {
    clockdata::h24(&clockdata::load().settings)
}

impl Clock {
    pub(super) fn open_sheet(&mut self, s: Sheet) {
        self.sheet = Some(s);
        self.sheet_k.snap(0.0);
        self.sheet_k.set(1.0);
        self.caret = Instant::now();
    }

    fn close_sheet(&mut self) {
        self.preview.stop();
        self.previewing = None;
        if let Some(s) = &mut self.sheet {
            s.closing = true;
        }
        self.sheet_k.set(0.0);
    }

    /// Saves what the sheet holds (its Save, or Enter).
    fn save_sheet(&mut self, start: bool) {
        let Some(s) = self.sheet.clone() else { return };
        let now = Self::now();
        match s.kind {
            Kind::Timer { id, name, hms } => {
                let total = (hms[0] as u64 * 3600 + hms[1] as u64 * 60 + hms[2] as u64) * 1000;
                if total == 0 {
                    return;
                }
                let name = name.trim().to_string();
                self.change(|d| match id.and_then(|id| d.timer_mut(id)) {
                    Some(t) => {
                        t.name = name;
                        if t.total_ms != total {
                            t.total_ms = total;
                            t.reset();
                        }
                        if start && !t.running() {
                            t.start(now);
                        }
                    }
                    None => {
                        let mut t = Timer::new(&name, total);
                        if start {
                            t.start(now);
                        }
                        d.timers.push(t);
                    }
                });
            }
            Kind::Alarm { mut alarm, .. } => {
                alarm.label = alarm.label.trim().to_string();
                alarm.on = true;
                alarm.snoozed_until = None;
                self.change(|d| match d.alarm_mut(alarm.id) {
                    Some(a) => {
                        // Rung already today at the old time: the new one can still ring.
                        alarm.rang = if a.hour == alarm.hour && a.minute == alarm.minute { a.rang } else { 0 };
                        *a = alarm;
                    }
                    None => d.alarms.push(alarm),
                });
            }
            Kind::Place { found, query } => {
                let first = found.first().cloned().or_else(|| suggestion(&query));
                if let Some((city, zone, _)) = first {
                    self.add_place(&city, &zone);
                } else {
                    return;
                }
            }
            Kind::Sounds { whose, chosen, back } => {
                match whose {
                    SoundFor::Alarms => self.change(|d| d.settings.alarm_sound = chosen),
                    SoundFor::Timers => self.change(|d| d.settings.timer_sound = chosen),
                    SoundFor::Alarm => {
                        if let Some(mut b) = back {
                            if let Kind::Alarm { alarm, .. } = &mut b.kind {
                                alarm.sound = chosen;
                            }
                            self.preview.stop();
                            self.previewing = None;
                            self.sheet = Some(*b);
                            return;
                        }
                    }
                }
            }
        }
        self.close_sheet();
    }

    fn add_place(&mut self, city: &str, zone: &str) {
        let entry = if crate::worldclock::zone_name(city) == Some(zone) {
            city.to_string()
        } else {
            format!("{city}={zone}")
        };
        self.change(|d| {
            if !d.places.contains(&entry) {
                d.places.push(entry);
            }
        });
    }

    pub(super) fn sheet_press(&mut self, id: u32) {
        let h24 = self.h24();
        let Some(s) = &mut self.sheet else { return };
        if s.closing {
            return;
        }
        self.caret = Instant::now();
        match id {
            CARD => {}
            BACKDROP | CANCEL => {
                // Out of a sound list for an alarm: back to the alarm.
                if let Kind::Sounds { back: Some(b), .. } = &s.kind {
                    let b = (**b).clone();
                    self.preview.stop();
                    self.previewing = None;
                    self.sheet = Some(b);
                    return;
                }
                self.close_sheet();
            }
            SAVE => self.save_sheet(false),
            START => self.save_sheet(true),
            DELETE => {
                let what = s.kind.clone();
                match what {
                    Kind::Timer { id: Some(id), .. } => {
                        self.change(|d| {
                            d.ringing.retain(|r| r.alarm || r.id != id);
                            d.timers.retain(|t| t.id != id);
                        });
                    }
                    Kind::Alarm { alarm, new: false } => {
                        self.change(|d| {
                            d.ringing.retain(|r| !r.alarm || r.id != alarm.id);
                            d.alarms.retain(|a| a.id != alarm.id);
                        });
                    }
                    _ => {}
                }
                self.close_sheet();
            }
            NAME => {
                s.field = Field::Name;
            }
            x if (SEG..SEG + 3).contains(&x) => {
                s.field = Field::Seg((x - SEG) as usize);
                s.typed = 0;
            }
            x if (SEG_UP..SEG_UP + 3).contains(&x) => s.nudge((x - SEG_UP) as usize, 1),
            x if (SEG_DOWN..SEG_DOWN + 3).contains(&x) => s.nudge((x - SEG_DOWN) as usize, -1),
            AM | PM => {
                if let Kind::Alarm { alarm, .. } = &mut s.kind {
                    let pm = id == PM;
                    alarm.hour = alarm.hour % 12 + if pm { 12 } else { 0 };
                }
            }
            x if (DAY..DAY + 7).contains(&x) => {
                if let Kind::Alarm { alarm, .. } = &mut s.kind {
                    alarm.days ^= 1 << (x - DAY);
                }
            }
            x if (DAYS..DAYS + 4).contains(&x) => {
                if let Kind::Alarm { alarm, .. } = &mut s.kind {
                    alarm.days = [0, clockdata::WEEKDAYS, clockdata::WEEKEND, clockdata::EVERY_DAY][(x - DAYS) as usize];
                }
            }
            x if (SNOOZE..SNOOZE + SNOOZES.len() as u32).contains(&x) => {
                if let Kind::Alarm { alarm, .. } = &mut s.kind {
                    alarm.snooze = SNOOZES[(x - SNOOZE) as usize];
                }
            }
            SOUND => {
                if let Kind::Alarm { alarm, .. } = &s.kind {
                    let back = Box::new(s.clone());
                    let current = alarm.sound.clone();
                    self.sheet = Some(Sheet {
                        kind: Kind::Sounds { whose: SoundFor::Alarm, chosen: current, back: Some(back) },
                        field: Field::None,
                        typed: 0,
                        closing: false,
                    });
                }
            }
            x if (RESULT..RESULT + 40).contains(&x) => {
                let i = (x - RESULT) as usize;
                let pick = match &s.kind {
                    Kind::Place { query, found } if query.trim().is_empty() => {
                        SUGGEST.get(i).and_then(|c| suggestion(c))
                    }
                    Kind::Place { found, .. } => found.get(i).cloned(),
                    _ => None,
                };
                if let Some((city, zone, _)) = pick {
                    self.add_place(&city, &zone);
                    self.close_sheet();
                }
            }
            x if (PICK..PICK + clockdata::SOUNDS.len() as u32).contains(&x) => {
                if let Kind::Sounds { chosen, .. } = &mut s.kind {
                    *chosen = clockdata::SOUNDS[(x - PICK) as usize].0.to_string();
                }
            }
            SAME => {
                if let Kind::Sounds { chosen, .. } = &mut s.kind {
                    chosen.clear();
                }
            }
            x if (PLAY..PLAY + clockdata::SOUNDS.len() as u32).contains(&x) => {
                let name = clockdata::SOUNDS[(x - PLAY) as usize].0.to_string();
                self.try_sound(name);
            }
            FILE => {
                let picked = crate::apps::pick_file(
                    "Choose a sound",
                    &[("Sounds", "*.wav;*.mp3;*.m4a;*.wma;*.aac;*.flac"), ("All files", "*.*")],
                );
                if let (Some(path), Some(Sheet { kind: Kind::Sounds { chosen, .. }, .. })) = (picked, &mut self.sheet) {
                    *chosen = path.to_string_lossy().into_owned();
                    let c = chosen.clone();
                    self.try_sound(c);
                }
            }
            _ => {}
        }
        let _ = h24;
    }

    /// Plays a sound once to hear it (again: stops it).
    fn try_sound(&mut self, name: String) {
        if self.previewing.as_deref() == Some(name.as_str()) && self.preview.playing() {
            self.preview.stop();
            self.previewing = None;
        } else {
            self.preview.play(&name, false);
            self.previewing = Some(name);
        }
    }

    pub(super) fn sheet_key(&mut self, vk: u16, shift: bool) -> bool {
        let ctrl = unsafe { GetKeyState(0x11) } < 0;
        let Some(s) = &mut self.sheet else { return false };
        self.caret = Instant::now();
        match vk {
            v if v == VK_ESCAPE.0 => self.sheet_press(CANCEL),
            v if v == VK_RETURN.0 => {
                let start = matches!(s.kind, Kind::Timer { id: None, .. });
                self.save_sheet(start);
            }
            v if v == VK_TAB.0 => {
                let fields = s.fields();
                if !fields.is_empty() {
                    let at = fields.iter().position(|f| *f == s.field).unwrap_or(0);
                    let n = fields.len();
                    s.field = fields[if shift { (at + n - 1) % n } else { (at + 1) % n }];
                    s.typed = 0;
                }
            }
            v if v == VK_BACK.0 => match s.field {
                Field::Name => {
                    if let Some(t) = s.text_mut() {
                        if ctrl {
                            let keep = t.trim_end().rfind(' ').map_or(0, |i| i + 1);
                            t.truncate(keep);
                        } else {
                            t.pop();
                        }
                    }
                    s.searched();
                }
                Field::Seg(i) => {
                    let h24 = h24_now();
                    let v = s.seg(i, h24) / 10;
                    s.set_seg(i, v, h24);
                    s.typed = 0;
                }
                Field::None => {}
            },
            v if v == VK_UP.0 || v == VK_DOWN.0 => {
                if let Field::Seg(i) = s.field {
                    s.nudge(i, if v == VK_UP.0 { 1 } else { -1 });
                }
            }
            v if v == VK_LEFT.0 || v == VK_RIGHT.0 => {
                if let Field::Seg(i) = s.field {
                    let n = s.segs(true).len();
                    let j = if v == VK_LEFT.0 { i.saturating_sub(1) } else { (i + 1).min(n - 1) };
                    s.field = Field::Seg(j);
                    s.typed = 0;
                }
            }
            _ => return false,
        }
        true
    }

    // ------------------------------------------------------ drawing --

    pub(super) fn draw_sheet(&mut self, p: &Painter, f: &Fonts, w: f32, h: f32, kit: &mut Kit) {
        let Some(s) = self.sheet.clone() else { return };
        let st = style();
        let k = self.sheet_k.value.clamp(0.0, 1.0);
        p.rrect(0.0, 0.0, w, h, 0.0, Color(0.0, 0.0, 0.0, 0.38 * k));
        kit.quiet(s.closing);
        kit.hit(0.0, 0.0, w, h, SH + BACKDROP);
        let (sw, sh): (f32, f32) = match &s.kind {
            Kind::Timer { .. } => (480.0, 400.0),
            Kind::Alarm { .. } => (520.0, 610.0),
            Kind::Place { .. } => (540.0, 520.0),
            Kind::Sounds { whose, .. } => (560.0, if *whose == SoundFor::Alarm { 420.0 } else { 380.0 }),
        };
        let sw = sw.min(w - 32.0);
        let x = (w - sw) / 2.0;
        let y = ((h - sh) / 2.0).max(16.0) + (1.0 - k) * 28.0;
        let r = st.r(sh, 14.0);
        p.faded(k, 0.0, 0.0, w, h, || {
            st.surface(p, x, y, sw, sh, r, Depth::Overlay);
            p.rrect(x, y, sw, sh, r, st.popup);
            let line = p.px(1.0);
            p.stroke_rrect(x + line / 2.0, y + line / 2.0, sw - line, sh - line, r, st.line(), line);
            kit.hit(x, y, sw, sh, SH + CARD);
            match &s.kind {
                Kind::Timer { id, .. } => self.draw_timer_sheet(p, f, &s, *id, x, y, sw, sh, kit),
                Kind::Alarm { alarm, new } => self.draw_alarm_sheet(p, f, &s, alarm, *new, x, y, sw, sh, kit),
                Kind::Place { query, found } => self.draw_place_sheet(p, f, &s, query, found, x, y, sw, sh, kit),
                Kind::Sounds { whose, chosen, .. } => self.draw_sounds_sheet(p, f, *whose, chosen, x, y, sw, sh, kit),
            }
        });
        kit.quiet(false);
    }

    fn sheet_title(&self, p: &Painter, x: f32, y: f32, w: f32, text: &str) {
        if let Some(t) = &self.fonts {
            p.text(text, &t.head, x + 24.0, y + 18.0, w - 48.0, 30.0, Align::Left, style().ink(0.97));
        }
    }

    /// The time parts: each a box with its digits (outlined in the accent
    /// while picked), ▲ above and ▼ below, its name under.
    #[allow(clippy::too_many_arguments)]
    fn draw_segs(&mut self, p: &Painter, f: &Fonts, s: &Sheet, cx: f32, y: f32, labels: &[&str], kit: &mut Kit) -> f32 {
        let st = style();
        let h24 = self.h24();
        let n = labels.len();
        let (bw, bh, gap) = (100.0, 84.0, 30.0);
        let total = n as f32 * bw + (n - 1) as f32 * gap;
        let x0 = cx - total / 2.0;
        let blink = (self.caret.elapsed().as_millis() / 530).is_multiple_of(2);
        for (i, label) in labels.iter().enumerate() {
            let bx = x0 + i as f32 * (bw + gap);
            let by = y + 26.0;
            kit.round(p, f, bx + bw / 2.0, y + 10.0, 13.0, 0xE70E, Look::Plain, SH + SEG_UP + i as u32);
            let on = s.field == Field::Seg(i);
            let r = st.r(bh, 10.0);
            p.rrect(bx, by, bw, bh, r, st.field());
            if on {
                p.stroke_rrect(bx + 1.0, by + 1.0, bw - 2.0, bh - 2.0, r, st.accent, 2.0);
            } else {
                p.stroke_rrect(bx + 0.5, by + 0.5, bw - 1.0, bh - 1.0, r, st.line(), 1.0);
            }
            let v = s.seg(i, h24);
            let text = if i == 0 && matches!(s.kind, Kind::Alarm { .. }) && !h24 { format!("{v}") } else { format!("{v:02}") };
            if let Some(t) = &self.fonts {
                let c = if on && s.typed > 0 && blink { st.accent } else { st.ink(0.97) };
                p.text(&text, &t.huge, bx, by, bw, bh, Align::Center, c);
            }
            kit.hit(bx, by, bw, bh, SH + SEG + i as u32);
            self.segs.push((bx, by, bw, bh, i));
            kit.round(p, f, bx + bw / 2.0, by + bh + 16.0, 13.0, 0xE70D, Look::Plain, SH + SEG_DOWN + i as u32);
            p.text(label, &f.small, bx, by + bh + 32.0, bw, 18.0, Align::Center, st.ink(0.55));
            if i + 1 < n {
                if let Some(t) = &self.fonts {
                    p.text(":", &t.time, bx + bw, by, gap, bh - 6.0, Align::Center, st.ink(0.5));
                }
            }
        }
        26.0 + bh + 52.0
    }

    /// A one-line text box (a name, the search), with its caret while it's picked.
    #[allow(clippy::too_many_arguments)]
    fn draw_field(&self, p: &Painter, f: &Fonts, s: &Sheet, x: f32, y: f32, w: f32, hint: &str, icon: Option<u32>, kit: &mut Kit) {
        let st = style();
        let h = 40.0;
        let on = s.field == Field::Name;
        let r = st.r(h, 6.0);
        p.rrect(x, y, w, h, r, st.field());
        p.stroke_rrect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, r, st.line(), 1.0);
        if on {
            p.rrect(x + r, y + h - 2.0, w - 2.0 * r, 2.0, 1.0, st.accent);
        }
        let tx = x + if icon.is_some() { 38.0 } else { 12.0 };
        if let Some(g) = icon {
            p.glyph_at(g, x + 20.0, y + h / 2.0, 14.0, st.ink(0.6));
        }
        let text = s.text();
        if text.is_empty() {
            p.text(hint, &f.body, tx, y, w - (tx - x) - 12.0, h, Align::Left, st.ink(0.45));
        } else {
            p.text(text, &f.body, tx, y, w - (tx - x) - 12.0, h, Align::Left, st.ink(0.95));
        }
        if on && (self.caret.elapsed().as_millis() / 530).is_multiple_of(2) {
            let cx = tx + if text.is_empty() { 0.0 } else { p.measure(text, &f.body) } + 1.0;
            p.line(cx, y + 10.0, cx, y + h - 10.0, st.ink(0.9), 1.0);
        }
        kit.hit(x, y, w, h, SH + NAME);
    }

    /// The row of buttons at a sheet's foot: Delete on the left (when
    /// editing), the rest on the right.
    #[allow(clippy::too_many_arguments)]
    fn draw_foot(&self, p: &Painter, f: &Fonts, x: f32, y: f32, w: f32, delete: bool, buttons: &[(&str, Look, u32)], kit: &mut Kit) {
        let by = y - 56.0;
        p.line(x, by - 12.0, x + w, by - 12.0, style().line(), p.px(1.0));
        if delete {
            kit.button(p, f, x + 20.0, by, 96.0, 36.0, "Delete", Some(0xE74D), Look::Plain, SH + DELETE);
        }
        let mut bx = x + w - 20.0;
        for (label, look, id) in buttons.iter().rev() {
            let bw = p.measure(label, &f.body) + 40.0;
            bx -= bw;
            kit.button(p, f, bx, by, bw, 36.0, label, None, *look, SH + id);
            bx -= 8.0;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_timer_sheet(&mut self, p: &Painter, f: &Fonts, s: &Sheet, id: Option<u64>, x: f32, y: f32, w: f32, h: f32, kit: &mut Kit) {
        let st = style();
        self.sheet_title(p, x, y, w, if id.is_some() { "Edit timer" } else { "New timer" });
        let segs_h = self.draw_segs(p, f, s, x + w / 2.0, y + 64.0, &["hours", "minutes", "seconds"], kit);
        let fy = y + 64.0 + segs_h + 6.0;
        self.draw_field(p, f, s, x + 24.0, fy, w - 48.0, "Name (optional), e.g. Pasta", None, kit);
        p.text(
            "Type the numbers, scroll over them, or use the arrow keys and Tab",
            &f.small,
            x + 24.0,
            fy + 46.0,
            w - 48.0,
            18.0,
            Align::Left,
            st.ink(0.5),
        );
        if id.is_some() {
            self.draw_foot(p, f, x, y + h, w, true, &[("Cancel", Look::Soft, CANCEL), ("Save", Look::Accent, SAVE)], kit);
        } else {
            self.draw_foot(
                p,
                f,
                x,
                y + h,
                w,
                false,
                &[("Cancel", Look::Soft, CANCEL), ("Save", Look::Soft, SAVE), ("Start", Look::Accent, START)],
                kit,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_alarm_sheet(&mut self, p: &Painter, f: &Fonts, s: &Sheet, a: &Alarm, new: bool, x: f32, y: f32, w: f32, h: f32, kit: &mut Kit) {
        let st = style();
        let h24 = self.h24();
        self.sheet_title(p, x, y, w, if new { "New alarm" } else { "Edit alarm" });
        let shift = if h24 { 0.0 } else { 40.0 };
        let segs_h = self.draw_segs(p, f, s, x + w / 2.0 - shift, y + 64.0, &["hour", "minute"], kit);
        if !h24 {
            // AM and PM, stacked beside the minutes.
            let ax = x + w / 2.0 - shift + 115.0 + 16.0;
            let pm = a.hour >= 12;
            kit.button(p, f, ax, y + 92.0, 64.0, 38.0, "AM", None, if pm { Look::Soft } else { Look::Chosen }, SH + AM);
            kit.button(p, f, ax, y + 136.0, 64.0, 38.0, "PM", None, if pm { Look::Chosen } else { Look::Soft }, SH + PM);
        }
        let mut cy = y + 64.0 + segs_h + 6.0;
        self.draw_field(p, f, s, x + 24.0, cy, w - 48.0, "Name (optional), e.g. Gym", None, kit);
        cy += 54.0;
        let mins = clockdata::minutes_until(a, clockdata::Local::now());
        p.text(
            &format!("Repeat \u{b7} {} \u{b7} rings {}", clockdata::days_text(a.days), clockdata::until_text(mins)),
            &f.label,
            x + 24.0,
            cy,
            w - 48.0,
            20.0,
            Align::Left,
            st.ink(0.7),
        );
        cy += 26.0;
        for (i, l) in DAY_LETTERS.iter().enumerate() {
            let on = a.days & (1 << i) != 0;
            let bx = x + 24.0 + i as f32 * 46.0;
            kit.button(p, f, bx, cy, 40.0, 36.0, l, None, if on { Look::Accent } else { Look::Soft }, SH + DAY + i as u32);
        }
        cy += 44.0;
        let mut bx = x + 24.0;
        for (i, l) in ["Once", "Weekdays", "Weekends", "Every day"].iter().enumerate() {
            let bw = p.measure(l, &f.small) + 22.0;
            kit.button(p, f, bx, cy, bw, 28.0, l, None, Look::Plain, SH + DAYS + i as u32);
            bx += bw + 4.0;
        }
        cy += 40.0;
        p.text("Snooze", &f.label, x + 24.0, cy, 80.0, 32.0, Align::Left, st.ink(0.7));
        let mut bx = x + 100.0;
        for (i, m) in SNOOZES.iter().enumerate() {
            let l = format!("{m} min");
            let bw = p.measure(&l, &f.body) + 22.0;
            let look = if a.snooze == *m { Look::Chosen } else { Look::Soft };
            kit.button(p, f, bx, cy, bw, 32.0, &l, None, look, SH + SNOOZE + i as u32);
            bx += bw + 6.0;
        }
        cy += 44.0;
        p.text("Sound", &f.label, x + 24.0, cy, 80.0, 32.0, Align::Left, st.ink(0.7));
        let name = if a.sound.is_empty() {
            format!("{} (Settings')", super::pages::sound_name(&self.data.settings.alarm_sound))
        } else {
            super::pages::sound_name(&a.sound)
        };
        p.text(&name, &f.body, x + 100.0, cy, w - 240.0, 32.0, Align::Left, st.ink(0.9));
        kit.button(p, f, x + w - 124.0, cy, 100.0, 32.0, "Change", None, Look::Soft, SH + SOUND);
        self.draw_foot(p, f, x, y + h, w, !new, &[("Cancel", Look::Soft, CANCEL), ("Save", Look::Accent, SAVE)], kit);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_place_sheet(
        &mut self,
        p: &Painter,
        f: &Fonts,
        s: &Sheet,
        query: &str,
        found: &[(String, String, String)],
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        kit: &mut Kit,
    ) {
        let st = style();
        self.sheet_title(p, x, y, w, "Add a place");
        self.draw_field(p, f, s, x + 24.0, y + 62.0, w - 48.0, "Search for a city or time zone", Some(0xE721), kit);
        let list: Vec<(String, String, String)> = if query.trim().is_empty() {
            SUGGEST.iter().filter_map(|c| suggestion(c)).collect()
        } else {
            found.to_vec()
        };
        let mut ry = y + 116.0;
        let rows = ((h - 116.0 - 84.0) / 42.0).floor().max(1.0) as usize;
        if query.trim().is_empty() {
            p.text("Suggestions", &f.label, x + 24.0, ry, w - 48.0, 20.0, Align::Left, st.ink(0.55));
            ry += 24.0;
        } else if list.is_empty() {
            p.text("No city or time zone by that name", &f.body, x + 24.0, ry, w - 48.0, 30.0, Align::Left, st.ink(0.55));
        }
        for (i, (city, _, shown)) in list.iter().take(rows).enumerate() {
            let id = SH + RESULT + i as u32;
            let (hot, _) = kit.lit(id);
            if hot {
                p.rrect(x + 16.0, ry, w - 32.0, 40.0, 6.0, st.wash(0.06));
            }
            p.text(city, &f.body, x + 28.0, ry, w * 0.4, 40.0, Align::Left, st.ink(0.95));
            p.text(shown, &f.small, x + 28.0 + w * 0.36, ry, w * 0.64 - 56.0, 40.0, Align::Right, st.ink(0.5));
            kit.hit(x + 16.0, ry, w - 32.0, 40.0, id);
            ry += 42.0;
        }
        self.draw_foot(p, f, x, y + h, w, false, &[("Cancel", Look::Soft, CANCEL)], kit);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_sounds_sheet(&mut self, p: &Painter, f: &Fonts, whose: SoundFor, chosen: &str, x: f32, y: f32, w: f32, h: f32, kit: &mut Kit) {
        let st = style();
        let title = match whose {
            SoundFor::Alarms => "Alarm sound",
            SoundFor::Timers => "Timer sound",
            SoundFor::Alarm => "This alarm's sound",
        };
        self.sheet_title(p, x, y, w, title);
        let col_w = (w - 48.0 - 12.0) / 2.0;
        let mut top = y + 62.0;
        if whose == SoundFor::Alarm {
            let on = chosen.is_empty();
            let label = format!("Settings' alarm sound ({})", super::pages::sound_name(&self.data.settings.alarm_sound));
            radio(p, f, x + 24.0, top, w - 48.0, &label, on, kit.lit(SH + SAME).0);
            kit.hit(x + 24.0, top, w - 48.0, 36.0, SH + SAME);
            top += 42.0;
        }
        let half = clockdata::SOUNDS.len().div_ceil(2);
        for (i, (stem, name)) in clockdata::SOUNDS.iter().enumerate() {
            let (col, row) = (i / half, i % half);
            let rx = x + 24.0 + col as f32 * (col_w + 12.0);
            let ry = top + row as f32 * 40.0;
            let id = SH + PICK + i as u32;
            radio(p, f, rx, ry, col_w - 40.0, name, chosen == *stem, kit.lit(id).0);
            kit.hit(rx, ry, col_w - 40.0, 36.0, id);
            let playing = self.previewing.as_deref() == Some(*stem) && self.preview.playing();
            kit.round(p, f, rx + col_w - 18.0, ry + 18.0, 15.0, if playing { 0xE71A } else { 0xE768 }, Look::Plain, SH + PLAY + i as u32);
        }
        let fy = top + half as f32 * 40.0 + 8.0;
        let custom = !chosen.is_empty() && !clockdata::SOUNDS.iter().any(|(s, _)| *s == chosen);
        kit.button(p, f, x + 24.0, fy, 150.0, 34.0, "Choose a file\u{2026}", Some(0xE8E5), Look::Soft, SH + FILE);
        if custom {
            p.text(&super::pages::sound_name(chosen), &f.body, x + 186.0, fy, w - 210.0, 34.0, Align::Left, st.accent);
        }
        self.draw_foot(p, f, x, y + h, w, false, &[("Cancel", Look::Soft, CANCEL), ("Done", Look::Accent, SAVE)], kit);
    }
}

/// A row with a round radio button and its label.
#[allow(clippy::too_many_arguments)]
fn radio(p: &Painter, f: &Fonts, x: f32, y: f32, w: f32, label: &str, on: bool, hot: bool) {
    let st = style();
    if hot {
        p.rrect(x - 6.0, y, w + 6.0, 36.0, 6.0, st.wash(0.05));
    }
    let (cx, cy) = (x + 10.0, y + 18.0);
    if on {
        p.circle(cx, cy, 9.0, st.accent);
        p.circle(cx, cy, 4.0, st.on_accent);
    } else {
        p.stroke_circle(cx, cy, 8.5, st.ink(0.6), 1.2);
    }
    p.text(label, &f.body, x + 28.0, y, w - 28.0, 36.0, Align::Left, st.ink(0.92));
}

/// A suggested place: (city, Windows time zone, the zone as shown).
fn suggestion(city: &str) -> Option<(String, String, String)> {
    let zone = crate::worldclock::zone_name(city)?;
    Some((city.to_string(), zone.to_string(), zone.to_string()))
}
