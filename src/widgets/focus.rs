//! The widgets panel's Focus card: the focus timer (Pomodoro) with its buttons.

use super::{Ctx, Target, Widgets, CARD_W, GREEN};
use crate::gfx::{Align, Color, Fonts, Painter};
use crate::theme;

/// The card's height.
pub(super) const FOCUS_H: f32 = 116.0;

/// A glyph of Windows' icon font, centred on (cx, cy).
fn glyph(p: &Painter, f: &Fonts, code: u32, cx: f32, cy: f32, c: Color) {
    if let (Some(font), Some(ch)) = (&f.icons, char::from_u32(code)) {
        p.text(&ch.to_string(), font, cx - 10.0, cy - 10.0, 20.0, 20.0, Align::Center, c);
    }
}

impl Widgets {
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

    /// Focus: the focus timer (the same one as the notch's, which shows it
    /// while it runs), with its start, reset and skip buttons.
    pub(super) fn focus_card(&mut self, p: &Painter, f: &Fonts, ctx: &Ctx, x: f32, y: f32) {
        p.text("Focus", &f.label, x + 14.0, y + 6.0, 200.0, 26.0, Align::Left, Color::white(0.9));
        let pomo = ctx.pomo;
        let top = y + 34.0;
        let (rx, ry, r) = (x + 48.0, top + 40.0, 28.0);
        let c = if pomo.focus { theme::accent() } else { GREEN };
        p.stroke_circle(rx, ry, r, Color::white(0.12), 4.0);
        let done = pomo.progress().clamp(0.0, 0.999);
        if done > 0.001 {
            let a0 = -std::f32::consts::FRAC_PI_2;
            p.arc(rx, ry, r, a0, a0 + done * std::f32::consts::TAU, c, 4.0);
        }
        glyph(p, f, if pomo.focus { 0xE916 } else { 0xEC32 }, rx, ry, c);
        let phase = match (pomo.focus, pomo.running()) {
            (true, true) => "Focus, running",
            (true, false) => "Focus",
            (false, true) => "Break, running",
            (false, false) => "Break",
        };
        p.text(phase, &f.small, x + 90.0, top + 10.0, 120.0, 16.0, Align::Left, Color::white(0.6));
        p.text(&pomo.label(), &f.big, x + 88.0, top + 26.0, 120.0, 40.0, Align::Left, Color::white(0.95));
        let play = if pomo.running() { 0xE769 } else { 0xE768 };
        self.round(p, f, Target::PomoToggle, x + CARD_W - 108.0, ry, 16.0, play, true);
        self.round(p, f, Target::PomoReset, x + CARD_W - 70.0, ry, 14.0, 0xE72C, false);
        self.round(p, f, Target::PomoSkip, x + CARD_W - 34.0, ry, 14.0, 0xE893, false);
    }
}
