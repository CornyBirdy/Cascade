//! The look shared by every Cascade surface (the notch's lip, the taskbar,
//! the Start menu, the panels and Alt+Tab): one of two themes, and your
//! accent colour. Picked in Settings > Personalisation, or `theme =` and
//! `accent =` in the config.
//!
//! - **Acrylic**: Windows 11's frosted glass with a fine edge lit along the top.
//! - **Liquid Glass**: Apple's liquid glass, as the web builds it from CSS
//!   and an SVG filter (liquidglassdesign.com's recipe, translated): a light
//!   blur, a faint white haze brighter at the top, a soft sheen from the top
//!   left (an ellipse 120% wide and 70% tall centred a quarter of the way
//!   along the top, fading out by 55%), the three inset lines of its rim (a
//!   lit top, a faint bottom, a hairline all round), and the edge bending
//!   what's behind it like a lens: within 24 px of the rim, the light is
//!   shifted by up to 30 px, falling off with the square of the distance in
//!   (the filter's displacement map). The bending is the one part that reads
//!   the screen; it can be turned off (Refraction), leaving a drawn band of
//!   light in its place, which costs no more than Acrylic. With Refraction on
//!   the glass is drawn on the GPU (see `glass`): what's behind each panel,
//!   bent by its curved edge, lightly blurred and lit along the rim, so the
//!   drawn band, fringes and shade step aside; where that can't work, DWM's
//!   blur with a ring of bent light round the edge (see `lens`).
//!
//! The accent colour (highlights: the app in front, toggles, progress,
//! today) is your Windows accent by default, or one picked from Windows'
//! own palette, and can tint the glass too, as Windows' *Show accent colour
//! on Start and taskbar* does.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, AtomicUsize, Ordering};

use windows::core::BOOL;
use windows::Win32::Graphics::Direct2D::ID2D1Brush;
use windows::Win32::Graphics::Dwm::DwmGetColorizationColor;

use crate::backdrop::Backdrop;
use crate::gfx::{Color, Painter};

/// The tones of a layered app (trial; Settings > Apps): four depths, from the
/// furthest back to the nearest, for dark or light. An app picks one for each
/// part of its window (see `files::Pal::layered`) so parts read as stacked.
/// - `sunken`: furthest back, framing the rest (title bar, status bar).
/// - `base`: the backdrop beside the content (navigation pane).
/// - `raised`: the surface at work (the list, the details pane).
/// - `overlay`: nearest, what sits on the rest (the active tab and address row).
#[derive(Clone, Copy)]
pub struct Surfaces {
    pub sunken: Color,
    pub base: Color,
    pub raised: Color,
    pub overlay: Color,
}

const fn grey(c: u32) -> Color {
    Color(((c >> 16) & 0xFF) as f32 / 255.0, ((c >> 8) & 0xFF) as f32 / 255.0, (c & 0xFF) as f32 / 255.0, 1.0)
}

pub const SURFACES_DARK: Surfaces =
    Surfaces { sunken: grey(0x141414), base: grey(0x1B1B1B), raised: grey(0x242424), overlay: grey(0x2F2F2F) };
pub const SURFACES_LIGHT: Surfaces =
    Surfaces { sunken: grey(0xE6E6E6), base: grey(0xF0F0F0), raised: grey(0xFFFFFF), overlay: grey(0xFAFAFA) };

pub fn surfaces(dark: bool) -> Surfaces {
    if dark {
        SURFACES_DARK
    } else {
        SURFACES_LIGHT
    }
}

/// Layered surfaces on or off (`app_layers`): 0 off, 1 on, 2 not read yet.
static LAYERS: AtomicU8 = AtomicU8::new(2);

/// Whether Cascade's apps use layered surfaces (Settings > Apps). Each app
/// is a process of its own, so the setting is read once, when first asked
/// for, and set again with `set_layers` if it changes (Settings does).
pub fn layers() -> bool {
    match LAYERS.load(Ordering::Relaxed) {
        2 => {
            let on = crate::config::Config::load().app_layers;
            LAYERS.store(on as u8, Ordering::Relaxed);
            on
        }
        v => v == 1,
    }
}

pub fn set_layers(on: bool) {
    LAYERS.store(on as u8, Ordering::Relaxed);
}

/// The dark apps' (Calculator, Disk viewer, Paint and the rest, which have
/// no light mode) window colour: the flat grey they have always had, or the
/// layered backdrop.
pub fn app_bg() -> Color {
    if layers() {
        SURFACES_DARK.base
    } else {
        Color(0.125, 0.125, 0.13, 1.0)
    }
}

/// A dark app's cards and panels: the surface at work, a step above the window.
pub fn app_panel() -> Color {
    if layers() {
        SURFACES_DARK.raised
    } else {
        Color(0.16, 0.16, 0.165, 1.0)
    }
}

/// A dark app's toolbars: layered, they sit on top (`overlay`); otherwise `flat`.
pub fn app_bar(flat: Color) -> Color {
    if layers() {
        SURFACES_DARK.overlay
    } else {
        flat
    }
}

// ------------------------------------------------------------ apps' look --
//
// Cascade's own apps (Calculator, Clock, Notepad, Paint, Media Player, Sound
// Recorder, Camera, the photo viewer) used to be one flat dark grey whatever
// was picked in Settings > Glass & colour. Each is a process of its own and
// read only the accent, so the theme, Corners, *Accent colour on the glass*
// and Windows' *Dark mode for apps* (on the same page) never reached them.
// `app()` is that page, read for an app: light or dark as Windows' apps are,
// Windows 11's Mica behind (the wallpaper, softly) where Windows has
// transparency on, the cards' finish from the theme (Acrylic: a fine lit
// edge; Liquid Glass: clearer, with a sheen and a lit rim), the corners
// picked, the accent tint, and Layered surfaces' depths. It's read again
// when the app comes to the front, so a change shows without reopening it.

/// How far forward a part of an app's window sits (see `AppStyle::surface`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Depth {
    /// The surface at work: cards, the canvas's frame, the keys' pad.
    Raised,
    /// Nearest: toolbars and what sits on the rest.
    Overlay,
}

/// What Cascade's apps look like now (see `app`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct AppStyle {
    /// Windows' apps are dark (Settings > Glass & colour > Dark mode for apps).
    pub dark: bool,
    /// The Liquid Glass theme (clearer surfaces with a sheen) rather than Acrylic.
    pub glass: bool,
    /// Layered surfaces (Settings > Apps): each depth its own tone, with shadows.
    pub layers: bool,
    /// The wallpaper shows softly behind the window, as Windows 11's Mica
    /// (Windows' Transparency effects on).
    pub mica: bool,
    /// Cards' corners (Corners: round, small or square).
    pub radius: f32,
    /// The accent, made to read on these surfaces, and text on it.
    pub accent: Color,
    pub on_accent: Color,
    /// The accent colour tints the window (Accent colour on the glass).
    pub tinted: bool,
    /// The window's own colour, where there's no Mica.
    pub window: Color,
    /// Mica's wash over the wallpaper.
    pub mica_tint: Color,
    /// Each depth's fill (see `Depth`): over Mica, see-through.
    pub sunken: Color,
    pub base: Color,
    pub raised: Color,
    pub overlay: Color,
    /// Menus and boxes over everything: always solid.
    pub popup: Color,
    /// Text and icons, at full strength (see `ink`).
    pub text: Color,
}

impl AppStyle {
    /// Text and icons at strength `a`: white on dark, near black on light.
    pub fn ink(&self, a: f32) -> Color {
        self.text.alpha(a)
    }

    /// A wash over a surface to show it's under the pointer or held
    /// (`a` as on dark; light mode's black washes are a little fainter).
    pub fn wash(&self, a: f32) -> Color {
        if self.dark {
            Color::white(a)
        } else {
            Color(0.0, 0.0, 0.0, a * 0.6)
        }
    }

    /// Hairlines between parts.
    pub fn line(&self) -> Color {
        if self.dark {
            Color::white(0.08)
        } else {
            Color(0.0, 0.0, 0.0, 0.08)
        }
    }

    /// A field's fill (a text box, a slider's track).
    pub fn field(&self) -> Color {
        if self.dark {
            Color::white(if self.mica { 0.07 } else { 0.06 })
        } else {
            Color::white(if self.mica { 0.75 } else { 1.0 })
        }
    }

    /// `depth`'s fill.
    pub fn fill(&self, depth: Depth) -> Color {
        match depth {
            Depth::Raised => self.raised,
            Depth::Overlay => self.overlay,
        }
    }

    /// The content beside a side bar, as Windows 11's apps lay it: a layer
    /// a step forward of the side bar, its top left corner rounded, running
    /// off the window's right and bottom edges. Flat colours (Layered
    /// surfaces off, no Mica): no layer, the window's colour runs on.
    pub fn content(&self, p: &Painter, x: f32, y: f32, w: f32, h: f32) {
        let fill = match (self.mica, self.layers, self.dark) {
            (true, _, true) => Color(0.23, 0.23, 0.23, if self.layers { 0.34 } else { 0.26 }),
            (true, _, false) => Color::white(if self.layers { 0.6 } else { 0.45 }),
            (false, true, _) => self.raised,
            (false, false, _) => return,
        };
        let r = self.radius.min(8.0);
        // Past the right and bottom edges, so only the top left corner shows round.
        p.rrect(x, y, w + r + 2.0, h + r + 2.0, r, fill);
        let line = p.px(1.0);
        p.stroke_rrect(x + line / 2.0, y + line / 2.0, w + r + 2.0, h + r + 2.0, r, self.line(), line);
        if self.layers && self.dark {
            // The layer's shadow on the side bar.
            for i in 1..=3 {
                let d = i as f32;
                p.line(x - d, y + r, x - d, y + h, Color(0.0, 0.0, 0.0, 0.07 / d), 1.0);
            }
        }
    }

    /// The fill of a page's body: a layer a step forward of the window
    /// (as `content`'s), or none where the window is one flat colour.
    fn sheet_fill(&self) -> Option<Color> {
        match (self.mica, self.layers, self.dark) {
            (true, _, true) => Some(Color(0.23, 0.23, 0.23, if self.layers { 0.30 } else { 0.22 })),
            (true, _, false) => Some(Color::white(if self.layers { 0.55 } else { 0.4 })),
            // Solid: halfway from the window to the cards, so both steps show.
            (false, true, _) => {
                let (a, b) = (self.base, self.raised);
                Some(Color(mix(a.0, b.0, 0.45), mix(a.1, b.1, 0.45), mix(a.2, b.2, 0.45), 1.0))
            }
            (false, false, _) => None,
        }
    }

    /// A page's body, for an app with no side bar (Clips, its importer and
    /// its settings): one layer a step forward of the header, rounded all
    /// round, that the page's cards then sit on. Layered, it casts a soft
    /// shadow just outside its edge (drawn as rings, so a see-through layer
    /// over Mica isn't darkened by it). The header stays on the window.
    pub fn sheet(&self, p: &Painter, x: f32, y: f32, w: f32, h: f32) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let Some(fill) = self.sheet_fill() else { return };
        let r = self.radius.min(12.0);
        let line = p.px(1.0);
        if self.layers {
            let k = if self.dark { 1.0 } else { 0.5 };
            for i in 1..=4 {
                let d = i as f32;
                p.stroke_rrect(
                    x - d + 0.5,
                    y - d * 0.5 + 0.5,
                    w + 2.0 * d - 1.0,
                    h + d * 1.5 - 1.0,
                    r + d,
                    Color(0.0, 0.0, 0.0, 0.07 * k / d),
                    1.0,
                );
            }
        }
        p.rrect(x, y, w, h, r, fill);
        // Lit along the top, as the cards' edges are.
        let (top, bottom) = if self.dark {
            (Color::white(0.08), Color::white(0.025))
        } else {
            (Color(0.0, 0.0, 0.0, 0.05), Color(0.0, 0.0, 0.0, 0.09))
        };
        if let Some(b) = p.linear(x, y, x, y + h.min(240.0), &[(0.0, top), (1.0, bottom)]) {
            p.stroke_rrect_with(x + line / 2.0, y + line / 2.0, w - line, h - line, r, &b, line);
        }
    }

    /// A raised disc `r` round on (cx, cy): the plate an empty page's icon
    /// (or a busy ring) stands on.
    pub fn disc(&self, p: &Painter, cx: f32, cy: f32, r: f32) {
        self.surface(p, cx - r, cy - r, 2.0 * r, 2.0 * r, r, Depth::Raised);
    }

    /// Windows 11's busy ring, `r` round on (cx, cy), `t` seconds in: an arc
    /// in the accent going round, growing and shrinking as it goes, over a
    /// faint track.
    pub fn spinner(&self, p: &Painter, cx: f32, cy: f32, r: f32, t: f32) {
        use std::f32::consts::{PI, TAU};
        let width = (r * 0.18).clamp(2.0, 3.5);
        p.stroke_circle(cx, cy, r, self.wash(0.08), width);
        let grow = 0.5 - 0.5 * (t * PI * 0.9).cos();
        let sweep = 0.35 + 3.4 * grow;
        let head = (t * TAU * 0.75 + grow * 2.2) % TAU;
        p.arc(cx, cy, r, head, head + sweep, self.accent, width);
    }

    /// The corner radius for something `h` high, no rounder than `most`.
    pub fn r(&self, h: f32, most: f32) -> f32 {
        self.radius.min(most).min(h / 2.0)
    }

    /// A card or panel at `depth`, `r` round: its fill, then the theme's
    /// finish. Acrylic: a fine edge, lit along the top. Liquid Glass: a sheen
    /// from the top left and a rim catching the light at two corners.
    /// Layered, raised parts cast a soft shadow, so they read as stacked.
    #[allow(clippy::too_many_arguments)]
    pub fn surface(&self, p: &Painter, x: f32, y: f32, w: f32, h: f32, r: f32, depth: Depth) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        if self.layers {
            let k = if self.dark { 1.0 } else { 0.45 };
            for i in 1..=3 {
                let d = i as f32;
                p.rrect(x - d * 0.5, y + d, w + d, h + d * 0.5, r + d, Color(0.0, 0.0, 0.0, 0.05 * k));
            }
        }
        p.rrect(x, y, w, h, r, self.fill(depth));
        let line = p.px(1.0);
        if self.glass {
            // The sheen, then the rim: bright at the top left, again (fainter)
            // at the bottom right, gone along the straight runs between.
            let s = if self.dark { 0.07 } else { 0.35 };
            let (rx, ry) = (w * 1.2, (h * 0.8).min(w * 1.2));
            if let Some(b) = p.elliptic(
                x + w * 0.25,
                y,
                rx,
                ry,
                &[(0.0, Color::white(s)), (0.55, Color::white(0.0)), (1.0, Color::white(0.0))],
            ) {
                p.fill_rrect_with(x, y, w, h, r, &b);
            }
            let (lit, back) = if self.dark { (0.30, 0.14) } else { (0.9, 0.5) };
            let run = w.min(h * 4.0);
            let stops = [
                (0.0, Color::white(lit)),
                (0.3, Color::white(0.0)),
                (0.7, Color::white(0.0)),
                (1.0, Color::white(back)),
            ];
            if let Some(b) = p.linear(x + w / 2.0 - run / 2.0, y, x + w / 2.0 + run / 2.0, y + h, &stops) {
                p.stroke_rrect_with(x + line / 2.0, y + line / 2.0, w - line, h - line, r, &b, line);
            }
            p.stroke_rrect(x + line / 2.0, y + line / 2.0, w - line, h - line, r, self.wash(0.05), line);
        } else {
            // Windows 11's control edge: lighter along the top than the bottom.
            let (top, bottom) = if self.dark {
                (Color::white(0.09), Color::white(0.03))
            } else {
                (Color(0.0, 0.0, 0.0, 0.05), Color(0.0, 0.0, 0.0, 0.11))
            };
            if let Some(b) = p.linear(x, y, x, y + h, &[(0.0, top), (1.0, bottom)]) {
                p.stroke_rrect_with(x + line / 2.0, y + line / 2.0, w - line, h - line, r, &b, line);
            }
        }
    }

    /// A pressable plate (a key, a button), `hot` under the pointer and
    /// `down` held: raised over the window, with the theme's edge; a step
    /// lighter when hot, sunk back a little when held.
    #[allow(clippy::too_many_arguments)]
    pub fn plate(&self, p: &Painter, x: f32, y: f32, w: f32, h: f32, r: f32, hot: bool, down: bool) {
        self.surface(p, x, y, w, h, r, Depth::Raised);
        if hot && !down {
            p.rrect(x, y, w, h, r, self.wash(0.05));
        } else if down {
            p.rrect(x, y, w, h, r, if self.dark { Color(0.0, 0.0, 0.0, 0.18) } else { Color(0.0, 0.0, 0.0, 0.05) });
        }
    }

    /// An accent-filled plate (the main thing to do): a touch of light from
    /// the top on the Liquid Glass theme.
    #[allow(clippy::too_many_arguments)]
    pub fn accent_plate(&self, p: &Painter, x: f32, y: f32, w: f32, h: f32, r: f32, hot: bool, down: bool) {
        let c = if down {
            self.accent.alpha(0.82)
        } else if hot {
            lighten(self.accent, 0.1)
        } else {
            self.accent
        };
        p.rrect(x, y, w, h, r, c);
        if self.glass && h > 6.0 {
            p.gradient_rrect(
                x,
                y,
                w,
                h,
                r,
                &[(0.0, Color::white(0.22)), (0.5, Color::white(0.0)), (1.0, Color::white(0.0))],
            );
        } else {
            let line = p.px(1.0);
            if let Some(b) = p.linear(x, y, x, y + h, &[(0.0, Color::white(0.12)), (1.0, Color(0.0, 0.0, 0.0, 0.12))]) {
                p.stroke_rrect_with(x + line / 2.0, y + line / 2.0, w - line, h - line, r, &b, line);
            }
        }
    }

    /// The window's own colour as 0x00BBGGRR, for its title bar.
    pub fn caption(&self) -> u32 {
        let c = if self.mica { self.mica_flat() } else { self.window };
        let u = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
        (u(c.2) << 16) | (u(c.1) << 8) | u(c.0)
    }

    /// Mica as a flat colour (what the title bar is painted, next to it).
    fn mica_flat(&self) -> Color {
        let t = self.mica_tint;
        let under = if self.dark { 0.16 } else { 0.85 };
        Color(mix(under, t.0, t.3), mix(under, t.1, t.3), mix(under, t.2, t.3), 1.0)
    }
}

/// Builds the apps' look from the config and Windows' own choices.
fn app_style(cfg: &crate::config::Config, dark: bool, transparency: bool) -> AppStyle {
    let glass = cfg.theme == "liquid_glass";
    let layers = cfg.app_layers;
    let mica = transparency;
    let (r, g, b) = base_accent();
    let base = Color(r, g, b, 1.0);
    // Windows draws its accent lighter on dark and darker on light, so it reads.
    let accent = if dark { lighten(base, 0.3) } else { darken(base, 0.12) };
    let lum = 0.2126 * accent.0 + 0.7152 * accent.1 + 0.0722 * accent.2;
    let on_accent = if lum > 0.55 { Color(0.0, 0.0, 0.0, 0.9) } else { Color::white(1.0) };
    let radius = match cfg.taskbar_corners.as_str() {
        "square" => 0.0,
        "small" => 4.0,
        _ if glass => 12.0,
        _ => 8.0,
    };
    let tinted = cfg.accent_glass;
    // With the accent on the glass, the window takes on a little of it.
    let tint = |c: Color, k: f32| {
        if tinted {
            let (ar, ag, ab) = if dark {
                (r * 0.45, g * 0.45, b * 0.45)
            } else {
                (mix(r, 1.0, 0.75), mix(g, 1.0, 0.75), mix(b, 1.0, 0.75))
            };
            Color(mix(c.0, ar, k), mix(c.1, ag, k), mix(c.2, ab, k), c.3)
        } else {
            c
        }
    };
    let s = surfaces(dark);
    let window = tint(
        if layers {
            s.base
        } else if dark {
            grey(0x202020)
        } else {
            grey(0xF3F3F3)
        },
        0.22,
    );
    // Liquid Glass lets more of the wallpaper through than Acrylic's frost.
    let mica_tint = tint(
        if dark {
            grey(0x202020).alpha(if glass { 0.66 } else { 0.84 })
        } else {
            grey(0xF3F3F3).alpha(if glass { 0.6 } else { 0.8 })
        },
        0.3,
    );
    let text = if dark { Color::white(1.0) } else { Color(0.06, 0.06, 0.07, 1.0) };
    let (sunken, base_c, raised, overlay) = match (mica, dark, layers) {
        // Over Mica, as Windows 11's apps: see-through layers, more opaque
        // nearer the front.
        (true, true, true) => (Color(0.0, 0.0, 0.0, 0.16), Color::white(0.0), Color::white(0.055), Color::white(0.085)),
        (true, true, false) => (Color::white(0.0), Color::white(0.0), Color::white(0.05), Color::white(0.05)),
        (true, false, true) => (Color(0.0, 0.0, 0.0, 0.035), Color::white(0.0), Color::white(0.72), Color::white(0.88)),
        (true, false, false) => (Color::white(0.0), Color::white(0.0), Color::white(0.7), Color::white(0.7)),
        // Solid: Layered surfaces' tones, or one flat colour with cards a step up.
        (false, _, true) => (s.sunken, s.base, s.raised, s.overlay),
        (false, true, false) => (window, window, grey(0x2B2B2B), grey(0x2B2B2B)),
        (false, false, false) => (window, window, grey(0xFBFBFB), grey(0xFBFBFB)),
    };
    let (sunken, base_c) = if mica { (sunken, base_c) } else { (tint(sunken, 0.22), tint(base_c, 0.22)) };
    let popup = if dark { grey(0x2C2C2C) } else { grey(0xF9F9F9) };
    AppStyle {
        dark,
        glass,
        layers,
        mica,
        radius,
        accent,
        on_accent,
        tinted,
        window,
        mica_tint,
        sunken,
        base: base_c,
        raised,
        overlay,
        popup,
        text,
    }
}

/// The apps' look for the settings window, which stays dark and sits on its
/// own Mica: the theme's finish (Acrylic or Liquid Glass) and Layered
/// surfaces as they are now. (Settings' own cards keep Acrylic's finish
/// whatever the theme; see `settings::card`.)
pub fn settings_style() -> AppStyle {
    let glass = THEMES[CURRENT.load(Ordering::Relaxed).min(THEMES.len() - 1)].key == "liquid_glass";
    let accent = self::accent();
    AppStyle {
        dark: true,
        glass,
        layers: layers(),
        mica: true,
        radius: 8.0,
        accent,
        on_accent: Color::white(1.0),
        tinted: false,
        window: SURFACES_DARK.base,
        mica_tint: SURFACES_DARK.sunken.alpha(0.95),
        sunken: Color::white(0.0),
        base: Color::white(0.0),
        raised: SURFACES_DARK.raised,
        overlay: SURFACES_DARK.overlay,
        popup: grey(0x2C2C2C),
        text: Color::white(1.0),
    }
}

/// `c` moved `t` of the way towards black.
pub fn darken(c: Color, t: f32) -> Color {
    Color(c.0 * (1.0 - t), c.1 * (1.0 - t), c.2 * (1.0 - t), c.3)
}

thread_local! {
    static APP: std::cell::Cell<Option<AppStyle>> = const { std::cell::Cell::new(None) };
}

/// Windows' app mode and transparency (Settings > Personalisation > Colours):
/// (dark, transparency).
fn windows_mode() -> (bool, bool) {
    use windows::Win32::System::Registry::HKEY_CURRENT_USER;
    const KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize";
    let light = crate::winset::reg_dword(HKEY_CURRENT_USER, KEY, "AppsUseLightTheme");
    let clear = crate::winset::reg_dword(HKEY_CURRENT_USER, KEY, "EnableTransparency");
    (light == Some(0), clear != Some(0))
}

/// The apps' look now: read once, then kept (see `reload_app`).
pub fn app() -> AppStyle {
    APP.with(|a| match a.get() {
        Some(s) => s,
        None => {
            let s = read_app();
            a.set(Some(s));
            s
        }
    })
}

fn read_app() -> AppStyle {
    let cfg = crate::config::Config::load();
    set(&cfg.theme);
    set_accent(&cfg.accent, cfg.accent_glass);
    set_edge(cfg.theme_edge);
    set_refraction(cfg.refraction);
    set_layers(cfg.app_layers);
    let (dark, clear) = windows_mode();
    app_style(&cfg, dark, clear)
}

/// Reads the apps' look again (the config, or Windows' mode or accent, may
/// have changed): true if it's different now.
pub fn reload_app() -> bool {
    let new = read_app();
    APP.with(|a| a.replace(Some(new))) != Some(new)
}

/// What DWM puts behind a panel.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Glass {
    /// Frosted acrylic, like the Windows 11 taskbar.
    Acrylic,
    /// A plain blur with no frost or noise (Liquid Glass's).
    Blur,
    /// No blur: a solid panel (the Blur setting off).
    Solid,
    /// Clear glass: nothing blurred, what's behind seen sharp through a light
    /// tint, the glass shown by its edge bending the light (see `lens`). No
    /// theme uses it now; Liquid Glass is a light blur.
    #[allow(dead_code)]
    Clear,
}

/// How a panel's edge is drawn.
#[derive(Clone, Copy)]
pub enum Rim {
    /// One line, lighter along the top than the bottom (light from above).
    Lit(Color, Color),
    /// The web liquid glass's shine (its two inset box-shadows: 2px 2px 1px
    /// and -1px -1px 1px 1px of 50% white): bright along the top and left,
    /// and again along the bottom and right, fading where they meet, with a
    /// soft glow just inside and a hairline all round.
    Shine { lit: f32, back: f32, hairline: f32 },
}

/// What thick glass does to the light. Every effect is off at 0.
#[derive(Clone, Copy)]
pub struct Light {
    /// Light gathered just inside the rounded edge: (width, strength) of a
    /// band brightest at the rim that fades smoothly inwards, lit from above.
    pub lens: (f32, f32),
    /// Light split into colours along the edge: a cool fringe along the lit
    /// top, a warm one along the bottom.
    pub dispersion: f32,
    /// A soft reflection from the top left.
    pub sheen: f32,
    /// The glass's thickness seen from the front: a soft dark band just
    /// inside the edge, heaviest along the bottom.
    pub depth: f32,
}

const NONE: Light = Light { lens: (0.0, 0.0), dispersion: 0.0, sheen: 0.0, depth: 0.0 };

#[derive(Clone, Copy)]
pub struct Theme {
    /// Config value.
    pub key: &'static str,
    pub name: &'static str,
    pub about: &'static str,
    pub glass: Glass,
    /// Colour the glass is tinted with; the Tint sliders set how strongly.
    pub tint: (f32, f32, f32),
    /// Scales the Tint sliders, so light glass stays light.
    pub tint_scale: f32,
    /// Panel colour without blur.
    pub solid: (f32, f32, f32),
    /// A wash over the panel, top and bottom: the haze of the glass itself
    /// (it also keeps the pixels over the blur clickable, so neither end may
    /// be fully clear).
    pub film: (Color, Color),
    pub rim: Rim,
    pub light: Light,
    /// How the edge bends what's behind it, with Refraction on, where the
    /// GPU glass can't be used (see `lens`).
    pub refract: Option<crate::lens::Lens>,
    /// The glass drawn on the GPU, with Refraction on (see `glass`).
    pub gpu: Option<crate::glassmath::Look>,
    /// Highlights: the app in front, toggles, progress, today (filled in
    /// from the accent colour by `resolve`).
    pub accent: Color,
}

const fn white(a: f32) -> Color {
    Color(1.0, 1.0, 1.0, a)
}

const fn black(a: f32) -> Color {
    Color(0.0, 0.0, 0.0, a)
}

pub const THEMES: [Theme; 2] = [
    Theme {
        key: "acrylic",
        name: "Acrylic",
        about: "Frosted dark glass with a fine edge, lit along the top, like Windows 11. The default.",
        glass: Glass::Acrylic,
        // Neutral grey: any colour in it comes from the accent, if you want it.
        tint: (0.114, 0.114, 0.114),
        tint_scale: 1.0,
        solid: (0.133, 0.133, 0.133),
        film: (white(0.015), white(0.015)),
        rim: Rim::Lit(white(0.14), white(0.06)),
        light: NONE,
        refract: None,
        gpu: None,
        accent: Color(0.38, 0.67, 1.0, 1.0),
    },
    Theme {
        key: "liquid_glass",
        name: "Liquid Glass",
        about: "Apple's liquid glass: a light blur you can still see the page through, smeared and bent round its edge like a lens, with a fine lit rim.",
        glass: Glass::Blur,
        // A cool, light wash over the blur: enough that white text reads over
        // a bright wallpaper without it going grey and flat (the Tint slider
        // sets how much).
        // Neutral, not blue: glass has no colour of its own.
        tint: (0.15, 0.15, 0.16),
        tint_scale: 0.30,
        solid: (0.18, 0.18, 0.19),
        film: (white(0.025), white(0.012)),
        // The rim: a fine bright edge where the light catches the curve (the
        // top left and the bottom right), a faint glow inside it, and a
        // whisper of an outline all round so the shape reads on dark pages.
        rim: Rim::Shine { lit: 0.55, back: 0.3, hairline: 0.16 },
        // Light gathered in the curved edge, its colours split a little, a
        // soft highlight from the top left, and the glass's thickness as a
        // faint shade along the bottom inside.
        light: Light { lens: (9.0, 0.08), dispersion: 0.05, sheen: 0.06, depth: 0.06 },
        // 28 px of curved edge (all of a taskbar's height), bent up to 39 px,
        // with what's bent in softened first, colours split a little.
        refract: Some(crate::lens::Lens { band: 28.0, bend: 1.4, split: 0.08, soften: 5.0 }),
        // A 24 px curved edge (all of a taskbar's height) bending what's
        // behind up to 19 px in, its colours split a little; a light blur,
        // softer in the curve; a fine line of light where the curve faces
        // the top left (and fainter at the bottom right), next to none
        // round the rest of the edge (it read as a white outline); a little
        // more vivid.
        gpu: Some(crate::glassmath::Look {
            band: 24.0,
            bend: 0.8,
            split: 0.08,
            blur: 1.5,
            edge_blur: 1.2,
            key: 0.7,
            back: 0.35,
            ambient: 0.05,
            vivid: 1.25,
        }),
        accent: Color(0.38, 0.67, 1.0, 1.0),
    },
];

static CURRENT: AtomicUsize = AtomicUsize::new(0);
/// The Windows accent colour (0xRRGGBB).
static SYSTEM_ACCENT: AtomicU32 = AtomicU32::new(0x0078D4);

pub fn is_known(key: &str) -> bool {
    THEMES.iter().any(|t| t.key == key)
}

/// Switches to the theme named `key` (unknown names, the themes there used
/// to be among them, get Acrylic).
pub fn set(key: &str) {
    CURRENT.store(THEMES.iter().position(|t| t.key == key).unwrap_or(0), Ordering::Relaxed);
    refresh_accent();
}

/// Re-reads the Windows accent colour (it can change while Cascade runs).
pub fn refresh_accent() {
    let mut c = 0u32;
    let mut opaque = BOOL(0);
    if unsafe { DwmGetColorizationColor(&mut c, &mut opaque) }.is_ok() {
        SYSTEM_ACCENT.store(c & 0x00FF_FFFF, Ordering::Relaxed);
    }
}

// ------------------------------------------------------------ colour --

/// Windows' accent colours (Settings > Personalisation > Colours), for
/// picking one of your own: (0xRRGGBB, name).
pub const PALETTE: [(u32, &str); 24] = [
    (0xFFB900, "Yellow gold"),
    (0xF7630C, "Orange"),
    (0xDA3B01, "Rust"),
    (0xE81123, "Red"),
    (0xEA005E, "Rose"),
    (0xE3008C, "Plum"),
    (0xC239B3, "Orchid"),
    (0x881798, "Violet"),
    (0x744DA9, "Iris"),
    (0x8764B8, "Lavender"),
    (0x6B69D6, "Indigo"),
    (0x0078D4, "Blue"),
    (0x0063B1, "Navy"),
    (0x0099BC, "Cool blue"),
    (0x00B7C3, "Seafoam"),
    (0x038387, "Teal"),
    (0x00B294, "Mint"),
    (0x00CC6A, "Turf green"),
    (0x107C10, "Green"),
    (0x498205, "Meadow"),
    (0x7A7574, "Grey"),
    (0x68768A, "Steel"),
    (0x567C73, "Moss"),
    (0x847545, "Desert"),
];

/// The accent picked (`accent`: "windows", or "#RRGGBB"), or `u32::MAX`
/// for the Windows accent.
static ACCENT: AtomicU32 = AtomicU32::new(u32::MAX);
/// Whether the glass takes on the accent colour (`accent_glass`).
static ACCENT_GLASS: AtomicBool = AtomicBool::new(false);

/// `accent` as 0xRRGGBB, or None for the Windows accent ("windows", or
/// anything that isn't a colour).
pub fn parse_accent(value: &str) -> Option<u32> {
    let hex = value.trim().strip_prefix('#')?;
    (hex.len() == 6).then(|| u32::from_str_radix(hex, 16).ok()).flatten()
}

/// Sets the accent colour (`accent` in the config) and whether the glass
/// is tinted with it (`accent_glass`).
pub fn set_accent(value: &str, on_glass: bool) {
    ACCENT.store(parse_accent(value).unwrap_or(u32::MAX), Ordering::Relaxed);
    ACCENT_GLASS.store(on_glass, Ordering::Relaxed);
}

/// Whether the look follows the Windows accent colour (so it has to be
/// redrawn when that changes).
pub fn follows_accent() -> bool {
    ACCENT.load(Ordering::Relaxed) == u32::MAX
}

/// The accent colour as it is, before it's lightened for dark panels.
fn base_accent() -> (f32, f32, f32) {
    match ACCENT.load(Ordering::Relaxed) {
        u32::MAX => unpack(SYSTEM_ACCENT.load(Ordering::Relaxed)),
        c => unpack(c),
    }
}

/// The accent colour as picked, 0xRRGGBB (for what isn't drawn on a dark panel).
pub fn accent_rgb() -> u32 {
    match ACCENT.load(Ordering::Relaxed) {
        u32::MAX => SYSTEM_ACCENT.load(Ordering::Relaxed),
        c => c,
    }
}

/// The Windows accent colour now (for the settings page's sample of it).
pub fn windows_accent() -> Color {
    let (r, g, b) = unpack(SYSTEM_ACCENT.load(Ordering::Relaxed));
    Color(r, g, b, 1.0)
}

/// `t` with the accent colour filled in (and on its glass, if asked).
pub fn resolve(mut t: Theme) -> Theme {
    let (r, g, b) = base_accent();
    // Lighter, as Windows draws its accent on dark surfaces, so it reads.
    t.accent = lighten(Color(r, g, b, 1.0), 0.3);
    if ACCENT_GLASS.load(Ordering::Relaxed) {
        // Darkened behind the glass so white text stays readable.
        let tint = |base: (f32, f32, f32), k: f32| {
            (mix(base.0, r * k, 0.75), mix(base.1, g * k, 0.75), mix(base.2, b * k, 0.75))
        };
        t.tint = tint(t.tint, 0.42);
        t.solid = tint(t.solid, 0.34);
        t.film = (Color(r, g, b, t.film.0 .3.max(0.05)), Color(r, g, b, t.film.1 .3.max(0.012)));
    }
    edged(t)
}

/// `theme_edge` (1 = as designed), as f32 bits.
static EDGE: AtomicU32 = AtomicU32::new(0x3F80_0000); // 1.0

/// How strongly the glass's edge catches the light: its outline and the
/// light gathered along it (0 = none, 1 = as designed, 2 = twice as strong).
pub fn set_edge(k: f32) {
    EDGE.store(k.clamp(0.0, 2.0).to_bits(), Ordering::Relaxed);
}

/// `t` with its edge scaled by the Edge setting.
fn edged(mut t: Theme) -> Theme {
    let k = f32::from_bits(EDGE.load(Ordering::Relaxed));
    if (k - 1.0).abs() < 1e-3 {
        return t;
    }
    let c = |c: Color| Color(c.0, c.1, c.2, (c.3 * k).min(1.0));
    t.rim = match t.rim {
        Rim::Lit(a, b) => Rim::Lit(c(a), c(b)),
        Rim::Shine { lit, back, hairline } => Rim::Shine { lit: lit * k, back: back * k, hairline: hairline * k },
    };
    let l = &mut t.light;
    l.lens.1 *= k;
    l.dispersion *= k;
    l.depth *= k;
    t
}

fn unpack(c: u32) -> (f32, f32, f32) {
    let f = |s: u32| ((c >> s) & 0xFF) as f32 / 255.0;
    (f(16), f(8), f(0))
}

/// 0xAARRGGBB from a colour and an alpha.
pub fn pack((r, g, b): (f32, f32, f32), a: f32) -> u32 {
    let u = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    (u(a) << 24) | (u(r) << 16) | (u(g) << 8) | u(b)
}

fn mix(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// `c` moved `t` of the way towards white.
pub fn lighten(c: Color, t: f32) -> Color {
    Color(mix(c.0, 1.0, t), mix(c.1, 1.0, t), mix(c.2, 1.0, t), c.3)
}

pub fn current() -> Theme {
    resolve(THEMES[CURRENT.load(Ordering::Relaxed).min(THEMES.len() - 1)])
}

static REFRACT: AtomicBool = AtomicBool::new(true);

/// Turns the bending of light round Liquid Glass's edge on or off (`refraction`).
pub fn set_refraction(on: bool) {
    REFRACT.store(on, Ordering::Relaxed);
}

/// How `t` bends light, if it does and Refraction is on. The Edge setting
/// scales how far.
fn lens_of(t: &Theme) -> Option<crate::lens::Lens> {
    let k = f32::from_bits(EDGE.load(Ordering::Relaxed));
    let lens =
        t.refract.filter(|_| REFRACT.load(Ordering::Relaxed) && matches!(t.glass, Glass::Blur | Glass::Clear))?;
    (k > 0.0).then_some(crate::lens::Lens { bend: lens.bend * k.min(1.5), split: lens.split * k, ..lens })
}

/// How `t`'s glass is drawn on the GPU, if it is and Refraction is on. The
/// Edge setting scales how far it bends and how much light the rim catches.
fn gpu_of(t: &Theme) -> Option<crate::glassmath::Look> {
    let k = f32::from_bits(EDGE.load(Ordering::Relaxed));
    let look = t.gpu.filter(|_| REFRACT.load(Ordering::Relaxed) && matches!(t.glass, Glass::Blur | Glass::Clear))?;
    (k > 0.0).then_some(crate::glassmath::Look {
        bend: look.bend * k.min(1.5),
        split: look.split * k,
        key: look.key * k,
        back: look.back * k,
        ambient: look.ambient * k,
        ..look
    })
}

/// Whether panels bend light (and so their rings, or their GPU glass, need
/// refreshing as what's behind them changes). `acrylic` is the Blur setting.
pub fn refracts(acrylic: bool) -> bool {
    blurs(acrylic) && lens_of(&current()).is_some()
}

/// Whether the glass is drawn on the GPU now (its edge is bent and lit
/// there, so the panel doesn't draw stand-ins for it).
fn gpu_live(t: &Theme) -> bool {
    gpu_of(t).is_some() && crate::glass::ready()
}

pub fn accent() -> Color {
    current().accent
}

/// The accent under the pointer.
pub fn accent_hover() -> Color {
    lighten(accent(), 0.15)
}

/// How far a panel fading in (or out) has to be shown for its glass to be
/// on. Below it the panel is too faint for the blur to look right, so it is
/// drawn solid; above it the blur follows the panel as it slides.
pub const GLASS_FROM: f32 = 0.3;

/// Whether panels blur what's behind them (`acrylic` is the Blur setting).
pub fn blurs(acrylic: bool) -> bool {
    let t = current();
    // Liquid Glass with Refraction on is glass whatever Blur says: with Blur
    // off it used to fall back to a clear, flat panel with only the drawn
    // tint and rim, so nothing under it was ever bent (the GPU glass never
    // started). Blur still decides for Acrylic, and for Liquid Glass with
    // Refraction off.
    let refracts = gpu_of(&t).is_some() || lens_of(&t).is_some();
    (acrylic || refracts) && t.glass != Glass::Solid
}

/// Sets up a panel's blur window for the current theme, with the Tint
/// slider at `opacity`. Returns whether the panel blurs (false with Blur
/// turned off).
pub fn style_backdrop(b: &Backdrop, acrylic: bool, opacity: f32, radius: f32) -> bool {
    style_blur(b, blurs(acrylic), opacity, radius)
}

/// `style_backdrop` for the notch's lip and the pop-ups that look like it:
/// always frosted in the Acrylic theme (see `lip_frost`).
pub fn style_lip(b: &Backdrop, acrylic: bool, opacity: f32, radius: f32) -> bool {
    let (blur, opacity) = lip_frost(current().glass, blurs(acrylic), opacity);
    style_blur(b, blur, opacity, radius)
}

/// The least tint on the lip's frost. DWM's acrylic with no tint at all is
/// clear, not frosted, and the open notch's white text has to read over a
/// bright window.
const LIP_TINT: f32 = 0.5;

/// Whether the lip blurs, and its tint, from what the other panels do. The
/// Acrylic theme's lip is frosted whatever Blur says: without it, it was a
/// nearly solid grey slab beside a see-through taskbar.
fn lip_frost(glass: Glass, blur: bool, opacity: f32) -> (bool, f32) {
    match glass {
        Glass::Acrylic => (true, opacity.max(LIP_TINT)),
        _ => (blur, opacity),
    }
}

fn style_blur(b: &Backdrop, blur: bool, opacity: f32, radius: f32) -> bool {
    let t = current();
    // Acrylic takes its tint from DWM. A plain blur gets none there (it is
    // painted in `panel` instead, so it looks the same on every Windows build).
    let tint = match t.glass {
        Glass::Acrylic => pack(t.tint, (opacity * t.tint_scale).min(1.0)),
        _ => pack(t.tint, 0.0),
    };
    b.set_lens(lens_of(&t).filter(|_| blur));
    b.set_glass(gpu_of(&t).filter(|_| blur && crate::glass::usable()));
    b.style(if blur { t.glass } else { Glass::Solid }, tint, radius);
    blur
}

/// An opaque backdrop in the theme's panel colour (for Alt+Tab, whose
/// backdrop also hosts the live previews, so it must always be there).
pub fn style_opaque(b: &Backdrop, radius: f32) {
    b.set_lens(None);
    b.set_glass(None);
    b.style(Glass::Acrylic, pack(current().solid, 1.0), radius);
}

/// Paints a panel in the current theme: over a live blur (`blurred`) the
/// theme's wash, otherwise a solid panel at `solid_alpha`; then the light
/// in and on it, and its edge. `alpha` fades all of it.
///
/// It's painted once into a bitmap and drawn from that while it stays the
/// same (see `Painter::cached`): the gradients and edge rings cost nothing
/// on frames where only what's on the panel moves.
#[allow(clippy::too_many_arguments)]
pub fn panel(
    p: &Painter,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    blurred: bool,
    opacity: f32,
    solid_alpha: f32,
    alpha: f32,
) {
    use std::hash::{Hash, Hasher};
    let mut t = current();
    if blurred && gpu_live(&t) {
        // The GPU glass bends and lights the edge itself: no drawn band,
        // fringes or shade, and only a faint outline (for screenshots,
        // which leave the GPU glass out).
        t.light = Light { sheen: t.light.sheen, ..NONE };
        if let Rim::Shine { hairline, .. } = t.rim {
            t.rim = Rim::Shine { lit: 0.0, back: 0.0, hairline: hairline * 0.4 };
        }
    }
    let mut key = std::collections::hash_map::DefaultHasher::new();
    (look(), w.to_bits(), h.to_bits(), r.to_bits(), blurred, opacity.to_bits(), solid_alpha.to_bits()).hash(&mut key);
    p.cached(key.finish(), x, y, w, h, alpha, |p, x, y, a| {
        paint(p, &t, x, y, w, h, r, blurred, opacity, solid_alpha, a)
    });
}

/// Everything the current look depends on (the theme, the accent and the
/// edge setting), for telling cached panels apart.
fn look() -> u64 {
    let parts = [
        CURRENT.load(Ordering::Relaxed) as u64,
        SYSTEM_ACCENT.load(Ordering::Relaxed) as u64,
        ACCENT.load(Ordering::Relaxed) as u64,
        ACCENT_GLASS.load(Ordering::Relaxed) as u64,
        EDGE.load(Ordering::Relaxed) as u64,
        REFRACT.load(Ordering::Relaxed) as u64,
        crate::glass::ready() as u64,
    ];
    parts.iter().fold(0xcbf2_9ce4_8422_2325, |h, &v| (h ^ v).wrapping_mul(0x0100_0000_01b3))
}

/// `panel` in theme `t`.
#[allow(clippy::too_many_arguments)]
pub fn paint(
    p: &Painter,
    t: &Theme,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    blurred: bool,
    opacity: f32,
    solid_alpha: f32,
    alpha: f32,
) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    // The body: what the glass does to the light coming through it.
    if blurred {
        if matches!(t.glass, Glass::Blur | Glass::Clear) {
            let (cr, cg, cb) = t.tint;
            p.rrect(x, y, w, h, r, Color(cr, cg, cb, (opacity * t.tint_scale).clamp(0.0, 1.0) * alpha));
        }
    } else {
        let (cr, cg, cb) = t.solid;
        p.rrect(x, y, w, h, r, Color(cr, cg, cb, solid_alpha * alpha));
    }
    let (top, bottom) = t.film;
    if top.3 > 0.0 || bottom.3 > 0.0 {
        p.gradient_rrect(x, y, w, h, r, &[(0.0, top.alpha(alpha)), (1.0, bottom.alpha(alpha))]);
    }

    let l = t.light;
    if l.sheen > 0.0 && h > 4.0 {
        sheen(p, x, y, w, h, r, l.sheen * alpha);
    }
    if l.depth > 0.0 && h > 6.0 {
        if let Some(b) = lit(p, x, y, w, h, &[(0.0, black(0.35)), (0.6, black(0.55)), (1.0, black(1.0))]) {
            edge_band(p, x, y, w, h, r, 7.0, l.depth * alpha, &b);
        }
    }
    if l.lens.1 > 0.0 && h > 6.0 {
        if let Some(b) =
            lit(p, x, y, w, h, &[(0.0, white(1.0)), (0.3, white(0.35)), (0.7, white(0.18)), (1.0, white(0.6))])
        {
            edge_band(p, x, y, w, h, r, l.lens.0, l.lens.1 * alpha, &b);
        }
    }
    if l.dispersion > 0.0 && h > 8.0 {
        dispersion(p, x, y, w, h, r, l.dispersion * alpha);
    }

    match t.rim {
        Rim::Lit(a, b) => {
            let line = p.px(1.0);
            let (lx, ly, lw, lh) = (x + line / 2.0, y + line / 2.0, w - line, h - line);
            if let Some(brush) = p.linear(x, y, x, y + h, &[(0.0, a.alpha(alpha)), (1.0, b.alpha(alpha))]) {
                p.stroke_rrect_with(lx, ly, lw, lh, r, &brush, line);
            }
        }
        Rim::Shine { lit, back, hairline } => shine_rim(p, x, y, w, h, r, lit * alpha, back * alpha, hairline * alpha),
    }
}

/// The web liquid glass's shine: a line lit along the top and left edges
/// and another along the bottom and right, fading out where the two meet
/// (the top right and bottom left), each with a softer glow a pixel further
/// in, standing in for the blur on the box-shadows. On a long, low bar the
/// diagonal is kept steep, so the light runs along the edges rather than
/// sweeping across the whole bar.
#[allow(clippy::too_many_arguments)]
fn shine_rim(p: &Painter, x: f32, y: f32, w: f32, h: f32, r: f32, lit: f32, back: f32, hairline: f32) {
    let line = p.px(1.0);
    if hairline > 0.0 {
        p.stroke_rrect(x + line / 2.0, y + line / 2.0, w - line, h - line, r, white(hairline.min(1.0)), line);
    }
    let run = w.min(h * 6.0);
    // Bright at two opposite corners, where the edge curves into the light, and
    // gone along the straight run between them (the hairline keeps the shape).
    let stops = |k: f32| {
        [(0.0, white((lit * k).min(1.0))), (0.26, white(0.0)), (0.74, white(0.0)), (1.0, white((back * k).min(1.0)))]
    };
    // From the top-left corner to the bottom-right one, over `run`.
    let (x0, y0, x1, y1) = (x + w / 2.0 - run / 2.0, y, x + w / 2.0 + run / 2.0, y + h);
    // A fine, crisp line on the edge, and a faint, softer one just inside it.
    for (inset, k, width) in [(line * 0.75, 1.0, line * 1.3), (line * 2.2, 0.28, line * 2.0)] {
        if w <= 2.0 * inset || h <= 2.0 * inset {
            break;
        }
        if let Some(b) = p.linear(x0, y0, x1, y1, &stops(k)) {
            p.stroke_rrect_with(
                x + inset,
                y + inset,
                w - 2.0 * inset,
                h - 2.0 * inset,
                (r - inset).max(0.0),
                &b,
                width,
            );
        }
    }
}

/// A gradient lit from above (a little from the left): `stops` run from the
/// top of the panel to its bottom, the same on a wide bar and a tall panel.
fn lit(p: &Painter, x: f32, y: f32, w: f32, h: f32, stops: &[(f32, Color)]) -> Option<ID2D1Brush> {
    let tilt = h * 0.25;
    p.linear(x + w / 2.0 - tilt, y, x + w / 2.0 + tilt, y + h, stops)
}

/// Light in a band `width` wide just inside the edge, at `strength`,
/// brightest at the rim and fading smoothly inwards (`brush` gives its
/// colours across the panel). Drawn as rings a pixel apart, each fainter
/// than the one outside it, so the light falls off evenly instead of
/// reading as a border.
fn edge_band(p: &Painter, x: f32, y: f32, w: f32, h: f32, r: f32, width: f32, strength: f32, brush: &ID2D1Brush) {
    let step = p.px(1.0);
    let rings = width / step;
    // Small panels (the lip) only have room for the outer part.
    let room = ((w.min(h) / 2.0 - step) / step).floor().max(0.0);
    let n = rings.min(room).min(32.0) as usize;
    for i in 0..n {
        let u = (i as f32 + 0.5) / rings;
        let a = strength * (1.0 - u).max(0.0).powf(2.4);
        if a < 0.002 {
            break;
        }
        let inset = step * (i as f32 + 0.5);
        p.fade(brush, a);
        p.stroke_rrect_with(x + inset, y + inset, w - 2.0 * inset, h - 2.0 * inset, (r - inset).max(0.0), brush, step);
    }
    p.fade(brush, 1.0);
}

/// The colours split off where thick glass bends light: a cool fringe just
/// inside the lit top edge and a warm one along the bottom.
fn dispersion(p: &Painter, x: f32, y: f32, w: f32, h: f32, r: f32, s: f32) {
    let step = p.px(1.0);
    let cool = Color(0.55, 0.82, 1.0, 1.0);
    let warm = Color(1.0, 0.70, 0.42, 1.0);
    let fringes = [
        (2.5, [(0.0, cool.alpha(s)), (0.35, cool.alpha(s * 0.15)), (1.0, cool.alpha(0.0))]),
        (3.5, [(0.0, warm.alpha(0.0)), (0.65, warm.alpha(s * 0.15)), (1.0, warm.alpha(s * 0.8))]),
    ];
    for (k, stops) in fringes {
        let inset = step * k;
        if w <= 2.0 * inset || h <= 2.0 * inset {
            break;
        }
        if let Some(b) = lit(p, x, y, w, h, &stops) {
            p.stroke_rrect_with(x + inset, y + inset, w - 2.0 * inset, h - 2.0 * inset, (r - inset).max(0.0), &b, step);
        }
    }
}

/// A polished surface reflecting the room: a broad soft highlight from the
/// top left.
fn sheen(p: &Painter, x: f32, y: f32, w: f32, h: f32, r: f32, s: f32) {
    // radial-gradient(120% 70% at 25% 0%, white, transparent 55%), as the
    // web recipe has it; on a long, low bar the ellipse is kept from
    // stretching thin (no taller than it is wide).
    let (rx, ry) = (w * 1.2, (h * 0.7).min(w * 1.2));
    if let Some(b) = p.elliptic(x + w * 0.25, y, rx, ry, &[(0.0, white(s)), (0.55, white(0.0)), (1.0, white(0.0))]) {
        p.fill_rrect_with(x, y, w, h, r, &b);
    }
}

/// A small sample of theme `t` for the settings page: Cascade's own taskbar
/// in the theme's glass, over a desktop with a window behind it, so what the
/// glass does to what's behind it (frosts it, or shows it clear) can be seen.
pub fn preview(p: &Painter, t: &Theme, x: f32, y: f32, w: f32, h: f32, r: f32) {
    // The desktop: a dusk sky over two flat hills.
    p.rrect(x, y, w, h, r, Color(0.20, 0.30, 0.52, 1.0));
    p.rrect(x, y + h * 0.58, w, h * 0.42, r, Color(0.20, 0.40, 0.36, 1.0));
    p.rrect(x + w * 0.46, y + h * 0.66, w * 0.54, h * 0.34, r, Color(0.14, 0.30, 0.30, 1.0));
    p.circle(x + w * 0.84, y + h * 0.22, h * 0.11, Color(1.0, 0.80, 0.52, 1.0));
    // A window behind the bar: a title bar, then lines of text, the sort of
    // detail glass is meant to show through (or hide).
    let (wx, wy, ww, wh) = (x + w * 0.10, y + h * 0.10, w * 0.56, h * 0.66);
    p.rrect(wx, wy, ww, wh, 4.0, Color(0.95, 0.96, 0.98, 1.0));
    p.rrect(wx, wy, ww, h * 0.13, 4.0, Color(0.27, 0.34, 0.62, 1.0));
    for (i, k) in [0.82, 0.62, 0.74, 0.5].iter().enumerate() {
        p.rrect(
            wx + ww * 0.08,
            wy + h * (0.20 + 0.105 * i as f32),
            ww * 0.84 * k,
            h * 0.045,
            1.5,
            Color(0.55, 0.58, 0.66, 1.0),
        );
    }
    // The bar, in the theme's glass over all that.
    let (bx, bh) = (x + w * 0.08, h * 0.27);
    let (by, bw) = (y + h - bh - h * 0.09, w * 0.84);
    let br = bh / 2.0;
    let opacity = 0.55;
    let (cr, cg, cb) = t.tint;
    match t.glass {
        // Frost hides the window; a light blur mostly shows it.
        Glass::Acrylic => {
            p.rrect(bx, by, bw, bh, br, Color(cr, cg, cb, (0.55 + opacity * t.tint_scale * 0.4).min(0.95)));
            p.rrect(bx, by, bw, bh, br, white(0.04));
        }
        Glass::Blur => p.rrect(bx, by, bw, bh, br, Color(cr, cg, cb, 0.25 + opacity * t.tint_scale * 0.5)),
        Glass::Clear => p.rrect(bx, by, bw, bh, br, Color(cr, cg, cb, opacity * t.tint_scale)),
        Glass::Solid => {}
    }
    paint(p, t, bx, by, bw, bh, br, t.glass != Glass::Solid, opacity, 1.0, 1.0);
    // Its apps: flat coloured squares, the one in front with its dash under it.
    let icon = bh * 0.52;
    let gap = icon * 0.45;
    let start = bx + (bw - (4.0 * icon + 3.0 * gap)) / 2.0;
    let colours = [t.accent, Color(0.96, 0.96, 0.97, 1.0), Color(0.99, 0.62, 0.30, 1.0), Color(0.46, 0.80, 0.52, 1.0)];
    for (i, c) in colours.iter().enumerate() {
        let ix = start + i as f32 * (icon + gap);
        p.rrect(ix, by + (bh - icon) / 2.0 - 1.0, icon, icon, icon * 0.28, *c);
    }
    p.rrect(start + icon / 2.0 - 4.0, by + bh - 4.0, 8.0, 2.0, 1.0, t.accent);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_unique_and_default_first() {
        assert_eq!(THEMES[0].key, "acrylic");
        for (i, a) in THEMES.iter().enumerate() {
            assert!(THEMES.iter().skip(i + 1).all(|b| b.key != a.key), "duplicate theme {}", a.key);
        }
    }

    #[test]
    fn glass_stays_clickable() {
        // Over a blur, the film is all that keeps the panel's pixels from
        // being fully clear (and so clicking through).
        for t in THEMES.iter().filter(|t| t.glass != Glass::Solid) {
            assert!(t.film.0 .3 > 0.0 && t.film.1 .3 > 0.0, "{} has a clear film", t.key);
        }
    }

    #[test]
    fn the_lip_is_always_frosted_in_acrylic() {
        // Blur off and Tint at 0: still frosted, with a tint for the text.
        assert_eq!(lip_frost(Glass::Acrylic, false, 0.0), (true, LIP_TINT));
        // A stronger Tint is kept.
        assert_eq!(lip_frost(Glass::Acrylic, true, 0.8), (true, 0.8));
        // Liquid Glass goes by the settings, as before.
        assert_eq!(lip_frost(Glass::Blur, false, 0.0), (false, 0.0));
        assert_eq!(lip_frost(Glass::Blur, true, 0.2), (true, 0.2));
    }

    #[test]
    fn pack_round_trips() {
        assert_eq!(pack((1.0, 0.0, 0.0), 1.0), 0xFFFF_0000);
        assert_eq!(pack((0.0, 0.0, 1.0), 0.0), 0x0000_00FF);
        let (r, g, b) = unpack(0x00_80_40_20);
        assert_eq!(pack((r, g, b), 0.0), 0x0080_4020);
    }

    #[test]
    fn apps_follow_what_was_picked() {
        let mut cfg = crate::config::Config::default();
        // Light or dark as Windows' apps are.
        let light = app_style(&cfg, false, true);
        let dark = app_style(&cfg, true, true);
        assert!(light.text.0 < 0.2 && dark.text.0 > 0.9);
        assert!(!light.dark && dark.dark);
        // The corners picked, Liquid Glass rounder than Acrylic.
        cfg.taskbar_corners = "square".into();
        assert_eq!(app_style(&cfg, true, true).radius, 0.0);
        cfg.taskbar_corners = "round".into();
        cfg.theme = "acrylic".into();
        let acrylic = app_style(&cfg, true, true);
        cfg.theme = "liquid_glass".into();
        let glass = app_style(&cfg, true, true);
        assert!(glass.glass && !acrylic.glass && glass.radius > acrylic.radius);
        // Liquid Glass lets more of the wallpaper through.
        assert!(glass.mica_tint.3 < acrylic.mica_tint.3);
        // Without Windows' transparency, no Mica, and solid surfaces.
        let solid = app_style(&cfg, true, false);
        assert!(!solid.mica && solid.raised.3 == 1.0 && solid.window.3 == 1.0);
    }

    #[test]
    fn layers_stand_forward() {
        let mut cfg = crate::config::Config::default();
        cfg.app_layers = true;
        for dark in [true, false] {
            let s = app_style(&cfg, dark, true);
            // Over Mica, nearer the front is more opaque.
            assert!(s.overlay.3 >= s.raised.3 && s.raised.3 > s.base.3, "dark {dark}");
        }
    }

    #[test]
    fn reads_accents() {
        assert_eq!(parse_accent("#0078D4"), Some(0x0078D4));
        assert_eq!(parse_accent(" #ffb900 "), Some(0xFFB900));
        assert_eq!(parse_accent("windows"), None);
        assert_eq!(parse_accent("#12345"), None);
        assert!(PALETTE.iter().all(|(c, _)| *c <= 0xFF_FFFF));
    }
}
