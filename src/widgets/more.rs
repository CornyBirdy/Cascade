//! The widgets panel's newer cards: Timers (the focus timer and a quick
//! countdown), World clocks, Storage, the Recycle Bin, Recent files
//! (Downloads and Screenshots) and Notes (to-dos and a quick note), with the
//! typing the Notes card takes.

use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::Globalization::{GetTimeFormatEx, TIME_NOSECONDS};

use super::{Action, Card, Ctx, Sz, Target, Widgets, GREEN, ORANGE};
use crate::gfx::{Align, Color, Fonts, Painter};
use crate::notes::{self, Todo};
use crate::panelinfo::{self, Needs};
use crate::theme;

const RED: Color = Color(1.0, 0.46, 0.42, 1.0);

/// Heights of the fixed-size cards, and rows of the others.
pub(super) const FOCUS_H: f32 = 116.0;
pub(super) const TIMER_H: f32 = 84.0;
pub(super) const RECYCLE_H: f32 = 128.0;
pub(super) const CLOCK_ROW: f32 = 44.0;
pub(super) const DRIVE_ROW: f32 = 42.0;
pub(super) const FILE_ROW: f32 = 36.0;
pub(super) const TODO_ROW: f32 = 28.0;
pub(super) const TODO_SHOWN: usize = 6;
pub(super) const NOTES_H: f32 = 34.0 + TODO_SHOWN as f32 * TODO_ROW + 44.0;
/// Clocks the World clocks card shows at most.
pub const CLOCKS_MAX: usize = 6;
/// The quick timer's choices (minutes).
const QUICK: [u32; 5] = [1, 5, 10, 15, 30];
/// How long the Recycle Bin's Empty stays armed for its second click.
const ARMED: Duration = Duration::from_secs(4);
const LINE_H: f32 = 18.0;

/// Where typing goes on the Notes card.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Typing {
    Todo,
    Note,
}

/// A glyph of Windows' icon font, centred on (cx, cy).
fn glyph(p: &Painter, f: &Fonts, code: u32, cx: f32, cy: f32, c: Color) {
    if let (Some(font), Some(ch)) = (&f.icons, char::from_u32(code)) {
        p.text(&ch.to_string(), font, cx - 10.0, cy - 10.0, 20.0, 20.0, Align::Center, c);
    }
}

/// A time as Windows writes it here (12 or 24 hour, as set), without seconds.
fn time_text(t: &SYSTEMTIME) -> String {
    let mut buf = [0u16; 64];
    let n = unsafe { GetTimeFormatEx(PCWSTR::null(), TIME_NOSECONDS, Some(t), PCWSTR::null(), Some(&mut buf)) };
    if n <= 1 {
        return format!("{:02}:{:02}", t.wHour, t.wMinute);
    }
    String::from_utf16_lossy(&buf[..(n - 1) as usize])
}

/// The order to-dos are listed in: still to do first, then the done ones,
/// each in the order they were added. Indexes into the list.
pub(super) fn todo_order(todos: &[Todo]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..todos.len()).filter(|&i| !todos[i].done).collect();
    order.extend((0..todos.len()).filter(|&i| todos[i].done));
    order
}

impl Widgets {
    /// What the cards in the panel need read when it opens.
    pub fn needs(&self) -> Needs {
        let has = |c: Card| self.cards.contains(&c);
        Needs {
            bin: has(Card::Recycle),
            files: has(Card::Files),
            drives: has(Card::Storage),
            battery: has(Card::System),
        }
    }

    /// Whether a card in the panel changes by itself each second (the
    /// timers and clocks): the panel then wants a tick while it's open.
    pub fn ticks(&self) -> bool {
        self.open
            && (self.cards.contains(&Card::Timer)
                || self.cards.contains(&Card::Focus)
                || self.cards.contains(&Card::Clocks))
    }

    /// Reads the to-dos and the note, when the Notes card is in the panel.
    pub(super) fn load_notes(&mut self) {
        if self.cards.contains(&Card::Notes) {
            self.todos = notes::load_todos();
            self.note = notes::load_note();
        }
        self.typing = None;
        self.draft.clear();
    }

    /// Typing stops (the panel closed, or a click went elsewhere): a to-do
    /// half written is kept, and the note is saved.
    pub(super) fn stop_typing(&mut self) {
        match self.typing.take() {
            Some(Typing::Todo) => self.add_draft(),
            Some(Typing::Note) => notes::save_note(&self.note),
            None => {}
        }
        self.dirty = true;
    }

    fn add_draft(&mut self) {
        let text = self.draft.trim().to_string();
        self.draft.clear();
        if !text.is_empty() {
            self.todos.push(Todo { text, done: false });
            notes::save_todos(&self.todos);
        }
    }

    /// A character typed while the panel is in front. True if it was taken.
    pub fn on_char(&mut self, ch: char) -> bool {
        let Some(typing) = self.typing else { return false };
        if ch.is_control() && ch != '\r' && ch != '\n' {
            return true;
        }
        match typing {
            Typing::Todo => {
                if ch == '\r' || ch == '\n' {
                    self.add_draft();
                } else if self.draft.chars().count() < notes::TODO_MAX {
                    self.draft.push(ch);
                }
            }
            Typing::Note => {
                let ch = if ch == '\r' { '\n' } else { ch };
                if self.note.chars().count() < notes::NOTE_MAX {
                    self.note.push(ch);
                }
            }
        }
        self.dirty = true;
        true
    }

    /// A key pressed while the panel is in front (Backspace, Escape, Ctrl+V).
    /// True if it was taken; Escape with nothing being typed is left to close
    /// the panel.
    pub fn on_key(&mut self, vk: u16, ctrl: bool) -> bool {
        const VK_BACK: u16 = 0x08;
        const VK_ESCAPE: u16 = 0x1B;
        const VK_V: u16 = 0x56;
        let Some(typing) = self.typing else { return false };
        match vk {
            VK_BACK => {
                match typing {
                    Typing::Todo => notes::backspace(&mut self.draft, ctrl),
                    Typing::Note => notes::backspace(&mut self.note, ctrl),
                }
                self.dirty = true;
                true
            }
            VK_ESCAPE => {
                self.stop_typing();
                true
            }
            VK_V if ctrl => {
                let text = crate::tools::win::clipboard_text().unwrap_or_default();
                for ch in text.chars() {
                    match typing {
                        // One line for a to-do.
                        Typing::Todo if ch == '\n' || ch == '\r' => self.draft.push(' '),
                        Typing::Note if ch == '\r' => {}
                        _ => {
                            let _ = self.on_char(ch);
                        }
                    }
                }
                self.dirty = true;
                true
            }
            _ => false,
        }
    }

    /// The new cards' own clicks (tabs, to-dos, typing, the bin's Empty),
    /// and the actions the app does for them. None when it isn't one of theirs.
    pub(super) fn click_more(&mut self, t: Target) -> Option<Option<Action>> {
        // A click anywhere but the box being typed in ends the typing.
        let keeps = matches!(
            (t, self.typing),
            (Target::TodoInput, Some(Typing::Todo)) | (Target::NoteArea, Some(Typing::Note))
        );
        if self.typing.is_some() && !keeps {
            self.stop_typing();
        }
        if t != Target::BinEmpty {
            self.bin_armed = None;
        }
        let action = match t {
            Target::PomoToggle => Action::PomoToggle,
            Target::PomoReset => Action::PomoReset,
            Target::PomoSkip => Action::PomoSkip,
            Target::Quick(m) => Action::QuickStart(m),
            Target::QuickToggle => Action::QuickToggle,
            Target::QuickMore => Action::QuickMore,
            Target::QuickCancel => Action::QuickCancel,
            Target::OpenClock => Action::OpenClock,
            Target::Open(i) => Action::Open(i),
            Target::BinOpen => Action::OpenRecycleBin,
            Target::BinEmpty => {
                // The first click arms it; a second within a moment empties.
                if self.bin_armed.is_some_and(|t| t.elapsed() < ARMED) {
                    self.bin_armed = None;
                    self.dirty = true;
                    return Some(Some(Action::EmptyRecycleBin));
                }
                self.bin_armed = Some(Instant::now());
                self.dirty = true;
                return Some(None);
            }
            Target::FilesTab(i) => {
                self.files_tab = i;
                self.dirty = true;
                return Some(None);
            }
            Target::NotesTab(i) => {
                self.notes_tab = i;
                self.dirty = true;
                return Some(None);
            }
            Target::TodoToggle(i) => {
                if let Some(todo) = self.todos.get_mut(i) {
                    todo.done = !todo.done;
                    notes::save_todos(&self.todos);
                }
                self.dirty = true;
                return Some(None);
            }
            Target::TodoRemove(i) => {
                if i < self.todos.len() {
                    self.todos.remove(i);
                    notes::save_todos(&self.todos);
                }
                self.hovered = None;
                self.dirty = true;
                return Some(None);
            }
            Target::TodoClearDone => {
                self.todos.retain(|t| !t.done);
                notes::save_todos(&self.todos);
                self.hovered = None;
                self.dirty = true;
                return Some(None);
            }
            Target::TodoInput => {
                self.typing = Some(Typing::Todo);
                self.dirty = true;
                return Some(None);
            }
            Target::NoteArea => {
                self.typing = Some(Typing::Note);
                self.dirty = true;
                return Some(None);
            }
            _ => return None,
        };
        Some(Some(action))
    }

    /// What `Target::Open(i)` opens: a drive, a file, or a folder.
    pub fn open_target(&self, i: usize, ctx_info: &panelinfo::Info) -> Option<String> {
        const FOLDER: usize = 1000;
        const DRIVE: usize = 2000;
        if i >= DRIVE {
            return ctx_info.drives.get(i - DRIVE).map(|d| d.root.clone());
        }
        let (files, dir) = if self.files_tab == 0 {
            (&ctx_info.downloads, &ctx_info.downloads_dir)
        } else {
            (&ctx_info.screenshots, &ctx_info.screenshots_dir)
        };
        if i == FOLDER {
            return dir.as_ref().map(|d| d.to_string_lossy().into_owned());
        }
        files.get(i).map(|f| f.path.to_string_lossy().into_owned())
    }

    /// A small rounded button with a label; lit when the pointer is on it.
    #[allow(clippy::too_many_arguments)]
    fn pill(&mut self, p: &Painter, f: &Fonts, t: Target, x: f32, y: f32, w: f32, h: f32, label: &str, fill: Color) {
        let lit = self.hovered == Some(t);
        p.rrect(x, y, w, h, h / 2.0, if lit { fill.alpha((fill.3 + 0.08).min(1.0)) } else { fill });
        p.text(label, &f.small, x, y, w, h, Align::Center, Color::white(0.92));
        self.hits.push((t, x, y, w, h));
    }

    /// A round button with a glyph.
    #[allow(clippy::too_many_arguments)]
    fn round(&mut self, p: &Painter, f: &Fonts, t: Target, cx: f32, cy: f32, r: f32, code: u32, solid: bool) {
        let lit = self.hovered == Some(t);
        if solid {
            p.circle(cx, cy, r, theme::accent().alpha(if lit { 1.0 } else { 0.88 }));
        } else {
            p.circle(cx, cy, r, Color::white(if lit { 0.16 } else { 0.08 }));
        }
        glyph(p, f, code, cx, cy, Color::white(0.95));
        self.hits.push((t, cx - r, cy - r, r * 2.0, r * 2.0));
    }

    /// Two tabs side by side at (x, y), the picked one lit.
    #[allow(clippy::too_many_arguments)]
    fn tabs(
        &mut self,
        p: &Painter,
        f: &Fonts,
        x: f32,
        y: f32,
        w: f32,
        names: [&str; 2],
        picked: u8,
        make: fn(u8) -> Target,
    ) {
        let h = 22.0;
        p.rrect(x, y, w, h, h / 2.0, Color::white(0.06));
        let half = w / 2.0;
        for (i, name) in names.iter().enumerate() {
            let tx = x + i as f32 * half;
            let t = make(i as u8);
            if picked as usize == i {
                p.rrect(tx + 2.0, y + 2.0, half - 4.0, h - 4.0, (h - 4.0) / 2.0, Color::white(0.16));
            } else if self.hovered == Some(t) {
                p.rrect(tx + 2.0, y + 2.0, half - 4.0, h - 4.0, (h - 4.0) / 2.0, Color::white(0.08));
            }
            let a = if picked as usize == i { 0.95 } else { 0.6 };
            p.text(name, &f.small, tx, y, half, h, Align::Center, Color::white(a));
            self.hits.push((t, tx, y, half, h));
        }
    }

    /// The focus timer's ring: its progress round (cx, cy), with its icon.
    fn focus_ring(&self, p: &Painter, f: &Fonts, ctx: &Ctx, cx: f32, cy: f32, r: f32) {
        let pomo = ctx.pomo;
        let c = if pomo.focus { theme::accent() } else { GREEN };
        let line = (r / 7.0).clamp(3.0, 4.0);
        p.stroke_circle(cx, cy, r, Color::white(0.12), line);
        let done = pomo.progress().clamp(0.0, 0.999);
        if done > 0.001 {
            let a0 = -std::f32::consts::FRAC_PI_2;
            p.arc(cx, cy, r, a0, a0 + done * std::f32::consts::TAU, c, line);
        }
        glyph(p, f, if pomo.focus { 0xE916 } else { 0xEC32 }, cx, cy, c);
    }

    /// Focus, to suit its size: the focus timer's ring, time and buttons
    /// (the same timer as the notch's, which shows it while it runs). A
    /// single row is just that; one cell wide it's the ring and time with play.
    pub(super) fn focus_card(&mut self, p: &Painter, f: &Fonts, ctx: &Ctx, x: f32, y: f32, s: Sz) {
        let (wd, h) = (s.w, s.h);
        let pomo = ctx.pomo;
        let play = if pomo.running() { 0xE769 } else { 0xE768 };
        let phase = match (pomo.focus, pomo.running()) {
            (true, true) => "Focus, running",
            (true, false) => "Focus",
            (false, true) => "Break, running",
            (false, false) => "Break",
        };
        if s.narrow() {
            let tall = s.ch >= 3;
            if !tall {
                // The ring, the time and play in a row.
                let cy = y + h / 2.0;
                self.focus_ring(p, f, ctx, x + 30.0, cy, 18.0);
                p.text(&pomo.label(), &f.title, x + 56.0, y, wd - 56.0 - 42.0, h, Align::Left, Color::white(0.95));
                self.round(p, f, Target::PomoToggle, x + wd - 24.0, cy, 14.0, play, true);
                return;
            }
            p.text("Focus", &f.label, x + 14.0, y + 6.0, 200.0, 26.0, Align::Left, Color::white(0.9));
            let cx = x + wd / 2.0;
            self.focus_ring(p, f, ctx, cx, y + 70.0, 26.0);
            p.text(&pomo.label(), &f.title, x + 6.0, y + 100.0, wd - 12.0, 28.0, Align::Center, Color::white(0.95));
            p.text(phase, &f.small, x + 6.0, y + 128.0, wd - 12.0, 16.0, Align::Center, Color::white(0.6));
            let cy = y + 162.0;
            self.round(p, f, Target::PomoToggle, cx - 36.0, cy, 16.0, play, true);
            self.round(p, f, Target::PomoReset, cx, cy, 14.0, 0xE72C, false);
            self.round(p, f, Target::PomoSkip, cx + 36.0, cy, 14.0, 0xE893, false);
            return;
        }
        if s.short() {
            let cy = y + h / 2.0;
            self.focus_ring(p, f, ctx, x + 36.0, cy, 20.0);
            p.text(phase, &f.small, x + 70.0, y + 7.0, 120.0, 16.0, Align::Left, Color::white(0.6));
            p.text(&pomo.label(), &f.big, x + 68.0, y + 17.0, 120.0, 40.0, Align::Left, Color::white(0.95));
            self.round(p, f, Target::PomoToggle, x + wd - 108.0, cy, 16.0, play, true);
            self.round(p, f, Target::PomoReset, x + wd - 70.0, cy, 14.0, 0xE72C, false);
            self.round(p, f, Target::PomoSkip, x + wd - 34.0, cy, 14.0, 0xE893, false);
            return;
        }
        p.text("Focus", &f.label, x + 14.0, y + 6.0, 200.0, 26.0, Align::Left, Color::white(0.9));

        let top = y + 34.0;
        let (rx, ry) = (x + 48.0, top + 40.0);
        self.focus_ring(p, f, ctx, rx, ry, 28.0);
        p.text(phase, &f.small, x + 90.0, top + 10.0, 120.0, 16.0, Align::Left, Color::white(0.6));
        p.text(&pomo.label(), &f.big, x + 88.0, top + 26.0, 120.0, 40.0, Align::Left, Color::white(0.95));
        self.round(p, f, Target::PomoToggle, x + wd - 108.0, ry, 16.0, play, true);
        self.round(p, f, Target::PomoReset, x + wd - 70.0, ry, 14.0, 0xE72C, false);
        self.round(p, f, Target::PomoSkip, x + wd - 34.0, ry, 14.0, 0xE893, false);
    }

    /// Timer, to suit its size: a quick countdown, with Clock (stopwatch,
    /// alarms, more timers) a click away on the wider ones.
    pub(super) fn timer_card(&mut self, p: &Painter, f: &Fonts, ctx: &Ctx, x: f32, y: f32, s: Sz) {
        let wd = s.w;
        p.text("Timer", &f.label, x + 14.0, y + 6.0, 200.0, 26.0, Align::Left, Color::white(0.9));
        if !s.narrow() {
            self.pill(
                p,
                f,
                Target::OpenClock,
                x + wd - 10.0 - 84.0,
                y + 8.0,
                84.0,
                22.0,
                "Open Clock",
                Color::white(0.07),
            );
        }
        self.quick_timer(p, f, ctx, x, y + 22.0, wd, s.narrow(), false);
    }

    /// The quick countdown: a divider at `y`, then its choices of minutes,
    /// or (when one's set) its time, progress and buttons. `tight` for one cell wide.
    #[allow(clippy::too_many_arguments)]
    fn quick_timer(&mut self, p: &Painter, f: &Fonts, ctx: &Ctx, x: f32, y: f32, wd: f32, tight: bool, head: bool) {
        let mut top = y;
        if head {
            p.rrect(x + 14.0, y, wd - 28.0, 1.0, 0.0, Color::white(0.07));
            top = y + 8.0;
            p.text("Timer", &f.small, x + 14.0, top, 120.0, 16.0, Align::Left, Color::white(0.6));
        }
        match ctx.quick {
            None => {
                // One cell wide only the first few choices fit.
                let choices = if tight { &QUICK[..3] } else { &QUICK[..] };
                let n = choices.len() as f32;
                let gap = 6.0;
                let w = (wd - 28.0 - gap * (n - 1.0)) / n;
                for (i, m) in choices.iter().enumerate() {
                    let bx = x + 14.0 + i as f32 * (w + gap);
                    let label = if tight { format!("{m}m") } else { format!("{m} min") };
                    self.pill(p, f, Target::Quick(*m), bx, top + 22.0, w, 28.0, &label, Color::white(0.08));
                }
            }
            Some(q) => {
                let c = if q.running() { theme::accent() } else { Color::white(0.5) };
                let play = if q.running() { 0xE769 } else { 0xE768 };
                if tight {
                    p.text(
                        &q.label(),
                        &f.title,
                        x + 14.0,
                        top + 16.0,
                        wd - 28.0,
                        28.0,
                        Align::Left,
                        Color::white(0.95),
                    );
                    let cy = top + 62.0;
                    self.round(p, f, Target::QuickToggle, x + wd / 2.0 - 36.0, cy, 14.0, play, false);
                    self.round(p, f, Target::QuickCancel, x + wd / 2.0 + 36.0, cy, 14.0, 0xE711, false);
                    return;
                }
                p.text(&q.label(), &f.title, x + 14.0, top + 20.0, 96.0, 30.0, Align::Left, Color::white(0.95));
                let (bx, bw) = (x + 104.0, wd - 104.0 - 14.0 - 3.0 * 34.0);
                p.rrect(bx, top + 33.0, bw, 5.0, 2.5, Color::white(0.14));
                p.rrect(bx, top + 33.0, (bw * q.progress().clamp(0.0, 1.0)).max(5.0), 5.0, 2.5, c);
                let cy = top + 35.0;
                self.round(p, f, Target::QuickToggle, x + wd - 14.0 - 15.0 - 68.0, cy, 14.0, play, false);
                // "+1" (a minute more).
                let (mx, t) = (x + wd - 14.0 - 15.0 - 34.0, Target::QuickMore);
                p.circle(mx, cy, 14.0, Color::white(if self.hovered == Some(t) { 0.16 } else { 0.08 }));
                p.text("+1", &f.label, mx - 14.0, cy - 14.0, 28.0, 28.0, Align::Center, Color::white(0.95));
                self.hits.push((t, mx - 14.0, cy - 14.0, 28.0, 28.0));
                self.round(p, f, Target::QuickCancel, x + wd - 14.0 - 15.0, cy, 14.0, 0xE711, false);
            }
        }
    }

    /// World clocks: the time in the places set in Settings, with how far
    /// ahead or behind each is (summer time included, from Windows' zones).
    /// As many as fit, the rest counted by the title.
    pub(super) fn clocks_card(&mut self, p: &Painter, f: &Fonts, x: f32, y: f32, s: Sz) {
        let wd = s.w;
        let head = if s.short() { 0.0 } else { 34.0 };
        if head > 0.0 {
            p.text("World clocks", &f.label, x + 14.0, y + 6.0, 200.0, 26.0, Align::Left, Color::white(0.9));
        }
        if self.clocks.is_empty() {
            let msg = "Add places in Settings > Widgets > World clocks.";
            let top = if s.short() { y + (s.h - 18.0) / 2.0 } else { y + head };
            p.text(
                msg,
                &f.small,
                x + 14.0,
                top,
                wd - 28.0,
                if s.short() { 18.0 } else { CLOCK_ROW },
                Align::Left,
                Color::white(0.55),
            );
            return;
        }
        let fit = (((s.h - head - 6.0) / CLOCK_ROW).floor() as usize).max(1);
        if self.clocks.len() > fit && head > 0.0 {
            let more = format!("+{}", self.clocks.len() - fit);
            p.text(&more, &f.small, x + wd - 14.0 - 40.0, y + 6.0, 40.0, 26.0, Align::Right, Color::white(0.45));
        }
        let first = if s.short() { y + (s.h - CLOCK_ROW) / 2.0 } else { y + head };
        for (i, clock) in self.clocks.iter().take(fit).enumerate() {
            let ry = first + i as f32 * CLOCK_ROW;
            if i > 0 {
                p.rrect(x + 14.0, ry, wd - 28.0, 1.0, 0.0, Color::white(0.06));
            }
            p.text(&clock.label, &f.label, x + 14.0, ry + 5.0, 190.0, 18.0, Align::Left, Color::white(0.95));
            let (time, line) = match clock.now() {
                Some(t) => {
                    // Night there (before 7 or after 7): a dimmer time.
                    let night = !(7..19).contains(&t.wHour);
                    (Some((time_text(&t), night)), crate::worldclock::difference(&t))
                }
                None => (None, "Not a place Cascade knows".to_string()),
            };
            p.text(&line, &f.small, x + 14.0, ry + 23.0, 200.0, 15.0, Align::Left, Color::white(0.5));
            match time {
                Some((t, night)) => {
                    let a = if night { 0.6 } else { 0.95 };
                    p.text(&t, &f.title, x + 14.0, ry, wd - 28.0, CLOCK_ROW, Align::Right, Color::white(a));
                }
                None => {
                    p.text("\u{2014}", &f.title, x + 14.0, ry, wd - 28.0, CLOCK_ROW, Align::Right, Color::white(0.4));
                }
            }
        }
    }

    /// Storage: each of the PC's drives with its free space (click one to
    /// open it in Files), as many as fit.
    pub(super) fn storage_card(&mut self, p: &Painter, f: &Fonts, ctx: &Ctx, x: f32, y: f32, s: Sz) {
        let wd = s.w;
        let head = if s.short() { 0.0 } else { 34.0 };
        if head > 0.0 {
            p.text("Storage", &f.label, x + 14.0, y + 6.0, 200.0, 26.0, Align::Left, Color::white(0.9));
        }
        let info = ctx.info;
        let fit = (((s.h - head - 6.0) / DRIVE_ROW).floor() as usize).max(1);
        let first = if s.short() { y + (s.h - DRIVE_ROW) / 2.0 + 2.0 } else { y + head };
        if info.drives.is_empty() {
            let msg = if info.has.drives { "No drives found" } else { "Reading drives\u{2026}" };
            p.text(msg, &f.body, x, first, wd, DRIVE_ROW, Align::Center, Color::white(0.5));
            return;
        }
        if info.drives.len() > fit && head > 0.0 {
            let more = format!("+{}", info.drives.len() - fit);
            p.text(&more, &f.small, x + wd - 14.0 - 40.0, y + 6.0, 40.0, 26.0, Align::Right, Color::white(0.45));
        }
        for (i, d) in info.drives.iter().take(fit).enumerate() {
            let ry = first + i as f32 * DRIVE_ROW;
            let t = Target::Open(2000 + i);
            if self.hovered == Some(t) {
                p.rrect(x + 6.0, ry - 2.0, wd - 12.0, DRIVE_ROW - 2.0, 8.0, Color::white(0.06));
            }
            let name = d.root.trim_end_matches('\\');
            let name = if d.label.is_empty() { name.to_string() } else { format!("{}  {name}", d.label) };
            p.text(&name, &f.label, x + 14.0, ry + 2.0, 150.0, 18.0, Align::Left, Color::white(0.95));
            let free = format!("{} free of {}", panelinfo::size(d.free), panelinfo::size(d.total));
            p.text(&free, &f.small, x + 14.0, ry + 2.0, wd - 28.0, 18.0, Align::Right, Color::white(0.6));
            let used = d.used();
            let c = if used > 0.9 { ORANGE } else { theme::accent() };
            p.rrect(x + 14.0, ry + 25.0, wd - 28.0, 6.0, 3.0, Color::white(0.12));
            p.rrect(x + 14.0, ry + 25.0, ((wd - 28.0) * used).max(6.0), 6.0, 3.0, c);
            self.hits.push((t, x + 6.0, ry - 2.0, wd - 12.0, DRIVE_ROW - 2.0));
        }
    }

    /// A bin with a lid, its top at `top` and centred on `cx`, filled as far as `fill`.
    fn bin_icon(&self, p: &Painter, cx: f32, top: f32, fill: f32, scale: f32) {
        let (bw, bh) = (34.0 * scale, 44.0 * scale);
        let c = Color::white(0.75);
        p.rrect(cx - bw / 2.0 - 4.0, top - 6.0, bw + 8.0, 4.0, 2.0, c);
        p.rrect(cx - 6.0, top - 10.0, 12.0, 4.0, 1.5, c);
        p.stroke_rrect(cx - bw / 2.0, top, bw, bh, 4.0, c, 1.6);
        if fill > 0.0 {
            let h = (bh - 4.0) * fill.clamp(0.06, 1.0);
            let fc = if fill > 0.9 { ORANGE } else { theme::accent() };
            p.rrect(cx - bw / 2.0 + 2.0, top + bh - 2.0 - h, bw - 4.0, h, 2.5, fc.alpha(0.85));
        }
    }

    /// The Recycle Bin: how much is in it and how full it is, Open (in
    /// Files), and Empty (a second click within a moment empties it for good).
    /// A cell shows the bin and its count; more room adds the size, the fill
    /// bar and the buttons.
    pub(super) fn recycle_card(&mut self, p: &Painter, f: &Fonts, ctx: &Ctx, x: f32, y: f32, s: Sz) {
        let (wd, h) = (s.w, s.h);
        let bin = ctx.info.bin;
        let fill = bin.and_then(|b| b.fill()).unwrap_or(if bin.is_some_and(|b| b.items > 0) { 0.3 } else { 0.0 });
        let title = bin.map(|b| match b.items {
            0 => "Empty".to_string(),
            1 => "1 item".to_string(),
            n => format!("{n} items"),
        });
        let armed = self.bin_armed.is_some_and(|t| t.elapsed() < ARMED);
        if s.short() {
            self.bin_icon(p, x + 28.0, y + h / 2.0 - 12.0, fill, 0.6);
            let Some(b) = bin else {
                p.text("Recycle Bin", &f.label, x + 52.0, y, wd - 60.0, h, Align::Left, Color::white(0.7));
                return;
            };
            let tw = if s.narrow() { wd - 56.0 } else { 130.0 };
            p.text(
                title.as_deref().unwrap_or(""),
                &f.label,
                x + 52.0,
                y + 8.0,
                tw,
                22.0,
                Align::Left,
                Color::white(0.95),
            );
            p.text(&panelinfo::size(b.bytes), &f.small, x + 52.0, y + 31.0, tw, 18.0, Align::Left, Color::white(0.6));
            if !s.narrow() {
                let by = y + (h - 26.0) / 2.0;
                let mut bx = x + wd - 12.0;
                if b.items > 0 {
                    let (label, w, fill) =
                        if armed { ("Sure?", 60.0, RED.alpha(0.85)) } else { ("Empty", 64.0, Color::white(0.09)) };
                    bx -= w;
                    self.pill(p, f, Target::BinEmpty, bx, by, w, 26.0, label, fill);
                    bx -= 6.0;
                }
                self.pill(p, f, Target::BinOpen, bx - 60.0, by, 60.0, 26.0, "Open", Color::white(0.09));
            }
            return;
        }
        p.text("Recycle Bin", &f.label, x + 14.0, y + 6.0, 200.0, 26.0, Align::Left, Color::white(0.9));
        if s.narrow() {
            // A column: the bin, how much is in it, and (with room) the buttons.
            self.bin_icon(p, x + wd / 2.0, y + 50.0, fill, 1.0);
            let Some(b) = bin else {
                let msg = if ctx.info.has.bin { "Can't read" } else { "Reading\u{2026}" };
                p.text(msg, &f.small, x + 6.0, y + 104.0, wd - 12.0, 18.0, Align::Center, Color::white(0.55));
                return;
            };
            p.text(
                title.as_deref().unwrap_or(""),
                &f.label,
                x + 6.0,
                y + 100.0,
                wd - 12.0,
                20.0,
                Align::Center,
                Color::white(0.95),
            );
            if h >= 150.0 {
                p.text(
                    &panelinfo::size(b.bytes),
                    &f.small,
                    x + 6.0,
                    y + 120.0,
                    wd - 12.0,
                    16.0,
                    Align::Center,
                    Color::white(0.6),
                );
            }
            if h >= 200.0 {
                let by = y + h - 34.0;
                self.pill(p, f, Target::BinOpen, x + 14.0, by, 56.0, 24.0, "Open", Color::white(0.09));
                if b.items > 0 {
                    let (label, fill) = if armed { ("Sure?", RED.alpha(0.85)) } else { ("Empty", Color::white(0.09)) };
                    self.pill(p, f, Target::BinEmpty, x + wd - 14.0 - 62.0, by, 62.0, 24.0, label, fill);
                }
            }
            return;
        }
        // A bin, filled as far as it is.
        self.bin_icon(p, x + 44.0, y + 44.0, fill, 1.0);
        let tx = x + 90.0;
        let tw = wd - 90.0 - 14.0;
        let Some(b) = bin else {
            let msg = if ctx.info.has.bin { "Can't read the Recycle Bin" } else { "Reading\u{2026}" };
            p.text(msg, &f.body, tx, y + 36.0, tw, 24.0, Align::Left, Color::white(0.55));
            return;
        };
        p.text(title.as_deref().unwrap_or(""), &f.title, tx, y + 34.0, tw, 24.0, Align::Left, Color::white(0.95));
        let mut line = panelinfo::size(b.bytes);
        if let Some(fr) = b.fill() {
            line += &format!(" \u{b7} {:.0}% of its space", fr * 100.0);
        }
        p.text(&line, &f.small, tx, y + 58.0, tw, 16.0, Align::Left, Color::white(0.6));
        if let Some(fr) = b.fill() {
            p.rrect(tx, y + 80.0, tw, 5.0, 2.5, Color::white(0.12));
            let fc = if fr > 0.9 { ORANGE } else { theme::accent() };
            p.rrect(tx, y + 80.0, (tw * fr).max(5.0), 5.0, 2.5, fc);
        }
        let by = y + h - 34.0;
        self.pill(p, f, Target::BinOpen, tx, by, 70.0, 24.0, "Open", Color::white(0.09));
        if b.items > 0 {
            let (label, w, fill) =
                if armed { ("Empty for good?", 120.0, RED.alpha(0.85)) } else { ("Empty", 76.0, Color::white(0.09)) };
            self.pill(p, f, Target::BinEmpty, tx + 78.0, by, w, 24.0, label, fill);
        }
    }

    /// Recent files: the newest in Downloads or Screenshots; a click opens
    /// one, Open folder shows the folder in Files. As many as fit; one row
    /// tall it's the newest, with no tabs.
    pub(super) fn files_card(&mut self, p: &Painter, f: &Fonts, ctx: &Ctx, x: f32, y: f32, s: Sz) {
        let (wd, h) = (s.w, s.h);
        let info = ctx.info;
        let (files, dir, what) = if self.files_tab == 0 {
            (&info.downloads, &info.downloads_dir, "Downloads")
        } else {
            (&info.screenshots, &info.screenshots_dir, "Screenshots")
        };
        let short = s.short();
        if !short {
            p.text("Recent files", &f.label, x + 14.0, y + 6.0, 200.0, 26.0, Align::Left, Color::white(0.9));
            self.tabs(
                p,
                f,
                x + wd - 10.0 - 180.0,
                y + 8.0,
                180.0,
                ["Downloads", "Screenshots"],
                self.files_tab,
                Target::FilesTab,
            );
        }
        let head = if short { 0.0 } else { 36.0 };
        // The Open folder button takes the card's bottom, from two rows tall.
        let foot = if short || dir.is_none() { 4.0 } else { 40.0 };
        let fit = (((h - head - foot) / FILE_ROW).floor() as usize).max(1);
        let top = if short { y + (h - FILE_ROW) / 2.0 } else { y + head };
        if files.is_empty() {
            let msg = if info.has.files { format!("Nothing in {what} yet") } else { "Reading\u{2026}".to_string() };
            p.text(&msg, &f.body, x, top, wd, FILE_ROW, Align::Center, Color::white(0.5));
        }
        let code = if self.files_tab == 0 { 0xE8A5 } else { 0xEB9F };
        for (i, file) in files.iter().take(fit).enumerate() {
            let ry = top + i as f32 * FILE_ROW;
            let t = Target::Open(i);
            if self.hovered == Some(t) {
                p.rrect(x + 6.0, ry, wd - 12.0, FILE_ROW - 2.0, 8.0, Color::white(0.07));
            }
            glyph(p, f, code, x + 26.0, ry + FILE_ROW / 2.0 - 1.0, Color::white(0.7));
            let tw = wd - 48.0 - 14.0;
            p.text(&file.name, &f.label, x + 46.0, ry + 3.0, tw, 16.0, Align::Left, Color::white(0.95));
            let line = format!("{} \u{b7} {}", panelinfo::ago(file.modified), panelinfo::size(file.bytes));
            p.text(&line, &f.small, x + 46.0, ry + 19.0, tw, 14.0, Align::Left, Color::white(0.5));
            self.hits.push((t, x + 6.0, ry, wd - 12.0, FILE_ROW - 2.0));
        }
        if dir.is_some() && !short {
            self.pill(p, f, Target::Open(1000), x + 14.0, y + h - 32.0, 110.0, 24.0, "Open folder", Color::white(0.09));
        }
    }

    /// Notes: to-dos (click one to tick it, × to remove it, type in the box
    /// to add one) and a quick note (click it and type). One row tall there
    /// are no tabs: the first to-do and the box to add one.
    pub(super) fn notes_card(&mut self, p: &Painter, f: &Fonts, x: f32, y: f32, s: Sz) {
        let (wd, h) = (s.w, s.h);
        let short = s.short();
        if !short {
            p.text("Notes", &f.label, x + 14.0, y + 6.0, 200.0, 26.0, Align::Left, Color::white(0.9));
            self.tabs(
                p,
                f,
                x + wd - 10.0 - 150.0,
                y + 8.0,
                150.0,
                ["To-dos", "Note"],
                self.notes_tab,
                Target::NotesTab,
            );
        }
        let caret = |text: &str, on: bool| if on { format!("{text}\u{258F}") } else { text.to_string() };
        if self.notes_tab == 1 && !short {
            let (ax, ay, aw, ah) = (x + 12.0, y + 36.0, wd - 24.0, h - 36.0 - 12.0);
            let typing = self.typing == Some(Typing::Note);
            let lit = typing || self.hovered == Some(Target::NoteArea);
            p.rrect(ax, ay, aw, ah, 8.0, Color::white(if lit { 0.09 } else { 0.05 }));
            if typing {
                p.stroke_rrect(ax + 0.5, ay + 0.5, aw - 1.0, ah - 1.0, 8.0, theme::accent().alpha(0.8), 1.0);
            }
            if self.note.is_empty() && !typing {
                p.text(
                    "Click to write a quick note",
                    &f.body,
                    ax + 10.0,
                    ay + 8.0,
                    aw - 20.0,
                    LINE_H,
                    Align::Left,
                    Color::white(0.4),
                );
            } else {
                // The end of a long note stays in sight.
                let text = caret(&self.note, typing);
                let tw = aw - 20.0;
                let lines: f32 = text.split('\n').map(|line| (p.measure(line, &f.body) / tw).ceil().max(1.0)).sum();
                let tall = lines * LINE_H;
                let room = ah - 16.0;
                let shift = (tall - room).max(0.0);
                p.clip(ax, ay + 4.0, aw, ah - 8.0);
                p.text_wrap(&text, &f.body, ax + 10.0, ay + 8.0 - shift, tw, tall + LINE_H, Color::white(0.92));
                p.unclip();
            }
            self.hits.push((Target::NoteArea, ax, ay, aw, ah));
            return;
        }
        let order = todo_order(&self.todos);
        let top = if short { y + 2.0 } else { y + 36.0 };
        // The rows have what's above the new to-do's box (and its 42 below the list).
        let fit = if short { 1 } else { (((h - 36.0 - 42.0) / TODO_ROW).floor() as usize).max(1) };
        if self.todos.is_empty() {
            let area = if short { 26.0 } else { TODO_ROW * 2.0 };
            p.text("Nothing to do", &f.body, x, top, wd, area, Align::Center, Color::white(0.45));
        }
        let more = order.len().saturating_sub(fit);
        let shown = if more > 0 && fit > 1 { fit - 1 } else { order.len().min(fit) };
        let more = order.len() - shown;
        for (row, &i) in order.iter().take(shown).enumerate() {
            let todo = &self.todos[i];
            let ry = top + row as f32 * TODO_ROW;
            let (toggle, remove) = (Target::TodoToggle(i), Target::TodoRemove(i));
            let hot = matches!(self.hovered, Some(t) if t == toggle || t == remove);
            if hot {
                p.rrect(x + 6.0, ry, wd - 12.0, TODO_ROW - 2.0, 7.0, Color::white(0.06));
            }
            let (bx, by) = (x + 16.0, ry + (TODO_ROW - 2.0) / 2.0 - 7.0);
            if todo.done {
                p.rrect(bx, by, 14.0, 14.0, 3.5, theme::accent());
                let ink = Color(0.03, 0.08, 0.14, 1.0);
                p.line(bx + 3.0, by + 7.5, bx + 6.0, by + 10.5, ink, 1.6);
                p.line(bx + 6.0, by + 10.5, bx + 11.0, by + 4.0, ink, 1.6);
            } else {
                p.stroke_rrect(bx + 0.5, by + 0.5, 13.0, 13.0, 3.5, Color::white(0.6), 1.2);
            }
            let tw = wd - 40.0 - 36.0;
            let a = if todo.done { 0.4 } else { 0.92 };
            p.text(&todo.text, &f.body, x + 40.0, ry, tw, TODO_ROW - 2.0, Align::Left, Color::white(a));
            if todo.done {
                let lw = p.measure(&todo.text, &f.body).min(tw);
                let ly = ry + (TODO_ROW - 2.0) / 2.0;
                p.line(x + 40.0, ly, x + 40.0 + lw, ly, Color::white(0.4), 1.0);
            }
            if hot {
                let (cx, cy) = (x + wd - 24.0, ry + (TODO_ROW - 2.0) / 2.0);
                if self.hovered == Some(remove) {
                    p.circle(cx, cy, 10.0, Color::white(0.12));
                }
                let c = Color::white(0.7);
                p.line(cx - 3.5, cy - 3.5, cx + 3.5, cy + 3.5, c, 1.3);
                p.line(cx - 3.5, cy + 3.5, cx + 3.5, cy - 3.5, c, 1.3);
            }
            self.hits.push((remove, x + wd - 36.0, ry, 24.0, TODO_ROW - 2.0));
            self.hits.push((toggle, x + 6.0, ry, wd - 12.0, TODO_ROW - 2.0));
        }
        if more > 0 && !short {
            let ry = top + shown as f32 * TODO_ROW;
            let msg = format!("{more} more");
            p.text(&msg, &f.small, x + 40.0, ry, 200.0, TODO_ROW - 2.0, Align::Left, Color::white(0.45));
        }
        // The box a new to-do is typed into, and Clear done beside it.
        let any_done = self.todos.iter().any(|t| t.done) && !short;
        let clear_w = if any_done { 78.0 } else { 0.0 };
        let (ix, iy, iw, ih) = (x + 12.0, y + h - 38.0, wd - 24.0 - clear_w, 28.0);
        let typing = self.typing == Some(Typing::Todo);
        let lit = typing || self.hovered == Some(Target::TodoInput);
        p.rrect(ix, iy, iw, ih, 8.0, Color::white(if lit { 0.10 } else { 0.06 }));
        if typing {
            p.stroke_rrect(ix + 0.5, iy + 0.5, iw - 1.0, ih - 1.0, 8.0, theme::accent().alpha(0.8), 1.0);
        }
        glyph(p, f, 0xE710, ix + 16.0, iy + ih / 2.0, Color::white(0.6));
        if self.draft.is_empty() && !typing {
            p.text("Add a to-do", &f.body, ix + 32.0, iy, iw - 40.0, ih, Align::Left, Color::white(0.4));
        } else {
            // The end of a long one stays in sight.
            let text = caret(&self.draft, typing);
            let room = iw - 40.0;
            let over = (p.measure(&text, &f.body) - room).max(0.0);
            p.clip(ix + 30.0, iy, room + 2.0, ih);
            p.text(&text, &f.body, ix + 32.0 - over, iy, room + over + 4.0, ih, Align::Left, Color::white(0.95));
            p.unclip();
        }
        self.hits.push((Target::TodoInput, ix, iy, iw, ih));
        if any_done {
            let cx = ix + iw + 6.0;
            self.pill(
                p,
                f,
                Target::TodoClearDone,
                cx,
                iy + 2.0,
                clear_w - 6.0,
                ih - 4.0,
                "Clear done",
                Color::white(0.07),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn done_todos_sink() {
        let t = |text: &str, done| Todo { text: text.into(), done };
        let todos = vec![t("a", true), t("b", false), t("c", true), t("d", false)];
        assert_eq!(todo_order(&todos), vec![1, 3, 0, 2]);
    }
}
