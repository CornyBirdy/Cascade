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

/// A dark app's side and status bars and its title bar: layered, furthest
/// back (`sunken`); otherwise `flat`.
pub fn app_sunken(flat: Color) -> Color {
    if layers() {
        SURFACES_DARK.sunken
    } else {
        flat
    }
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
    let t = current();
    let blur = blurs(acrylic);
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
    fn pack_round_trips() {
        assert_eq!(pack((1.0, 0.0, 0.0), 1.0), 0xFFFF_0000);
        assert_eq!(pack((0.0, 0.0, 1.0), 0.0), 0x0000_00FF);
        let (r, g, b) = unpack(0x00_80_40_20);
        assert_eq!(pack((r, g, b), 0.0), 0x0080_4020);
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
