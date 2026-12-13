//! The desktop switcher pop-up: switch virtual desktops (Ctrl+Win+Left or
//! Right, the taskbar's desktops widget, Task View) and a strip of your
//! desktops pops out of the notch for a moment, the one you're on now lit
//! and named. It's drawn as the notch's own pop-ups are (see `notchpop`):
//! on a screen without the notch it comes down from the top middle.
//!
//! It never takes the mouse or the keyboard, and fades out by itself.

use windows::core::Result;
use windows::Win32::Foundation::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::backdrop::Backdrop;
use crate::desktops::Desktops;
use crate::gfx::{Align, Color, Gfx};
use crate::notchpop::{Anchor, Pop};
use crate::spring::Spring;
use crate::theme;

const TILE_W: f32 = 104.0;
const TILE_H: f32 = 64.0;
const GAP: f32 = 10.0;
const PAD: f32 = 16.0;
/// The current desktop's name, under the tiles.
const NAME_H: f32 = 34.0;
/// How long it stays up after the last switch.
pub const SHOW_MS: u32 = 1100;
pub const TIMER_HIDE: usize = 1;

pub struct DeskOsd {
    pub hwnd: HWND,
    pop: Pop,
    desks: Desktops,
    /// Where the lit tile is, sliding from the desktop left to the one arrived at.
    lit: Spring,
    pub dirty: bool,
}

impl DeskOsd {
    pub fn new(hwnd: HWND, backdrop: Backdrop) -> Self {
        unsafe {
            // Clicks go through to whatever is under it.
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            SetWindowLongW(hwnd, GWL_EXSTYLE, (ex | WS_EX_TRANSPARENT.0 | WS_EX_NOACTIVATE.0) as i32);
        }
        Self {
            hwnd,
            pop: Pop::new(hwnd, backdrop),
            desks: Desktops::default(),
            lit: Spring::new(0.0, 500.0, 40.0),
            dirty: false,
        }
    }

    /// Takes up the notch's look (see `notchpop::set_style`).
    pub fn configure(&mut self) {
        self.pop.configure();
        self.dirty = true;
    }

    /// The desktops changed from `from` to `to`: show the strip out of
    /// `anchor`, growing from `from_w` wide, at scaling `k` (a switch, not
    /// just a rename or a new desktop).
    pub fn switched(&mut self, from: &Desktops, to: &Desktops, anchor: Anchor, k: f32, from_w: f32) {
        if to.names.len() < 2 {
            return;
        }
        if !self.pop.is_open() || self.desks.names.len() != to.names.len() {
            // Starts lit where you were, and slides to where you are.
            self.lit.snap(from.current.min(to.names.len() - 1) as f32);
        }
        self.desks = to.clone();
        self.pop.open(anchor, k, self.size(), from_w);
        self.lit.set(to.current as f32);
        unsafe {
            SetTimer(Some(self.hwnd), TIMER_HIDE, SHOW_MS, None);
        }
        self.dirty = true;
    }

    /// Time's up: back into the notch.
    pub fn on_timer(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_HIDE);
        }
        self.pop.close();
        self.dirty = true;
    }

    pub fn wants_frame(&self) -> bool {
        self.pop.visible() && (self.dirty || self.pop.wants_frame() || !self.lit.settled())
    }

    pub fn step(&mut self, dt: f32) -> bool {
        let a = self.pop.step(dt);
        self.lit.step(dt) || a
    }

    fn size(&self) -> (f32, f32) {
        let n = self.desks.names.len() as f32;
        (PAD * 2.0 + n * TILE_W + (n - 1.0) * GAP, PAD * 2.0 + TILE_H + NAME_H)
    }

    pub fn render(&mut self, gfx: &mut Gfx) -> Result<()> {
        self.dirty = false;
        let (w, _) = self.size();
        let desks = &self.desks;
        let lit_at = self.lit.value;
        self.pop.render(gfx, |p, f, alpha| {
            let r = 10.0;
            for i in 0..desks.names.len() {
                let tx = PAD + i as f32 * (TILE_W + GAP);
                // How lit this tile is, as the light slides along.
                let lit = (1.0 - (lit_at - i as f32).abs()).clamp(0.0, 1.0);
                p.rrect(tx, PAD, TILE_W, TILE_H, r, Color::white((0.08 + 0.08 * lit) * alpha));
                if lit > 0.0 {
                    let ring = theme::accent().alpha(lit * alpha);
                    p.stroke_rrect(tx + 1.0, PAD + 1.0, TILE_W - 2.0, TILE_H - 2.0, r, ring, 2.0);
                }
                let c = Color::white((0.55 + 0.4 * lit) * alpha);
                p.text(&(i + 1).to_string(), &f.big, tx, PAD, TILE_W, TILE_H, Align::Center, c);
            }
            let name = desks.names.get(desks.current).map(String::as_str).unwrap_or("");
            p.text(
                name,
                &f.body,
                PAD,
                PAD + TILE_H + 4.0,
                w - 2.0 * PAD,
                NAME_H - 4.0,
                Align::Center,
                Color::white(0.92 * alpha),
            );
        })
    }
}
