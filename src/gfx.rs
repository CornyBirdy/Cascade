//! Drawing: Direct2D renders into a 32-bit DIB that `UpdateLayeredWindow`
//! hands to the compositor. Per-pixel alpha means fully transparent pixels
//! are click-through for free, so no mouse hook is needed.

use std::ffi::c_void;

use windows::core::{w, Interface, Result, BOOL};
use windows::Win32::Foundation::{COLORREF, D2DERR_RECREATE_TARGET, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::{
    UpdateLayeredWindow, UpdateLayeredWindowIndirect, ULW_ALPHA, UPDATELAYEREDWINDOWINFO,
};

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Color(pub f32, pub f32, pub f32, pub f32);

impl Color {
    pub const fn white(a: f32) -> Self {
        Color(1.0, 1.0, 1.0, a)
    }
    pub fn alpha(self, a: f32) -> Self {
        Color(self.0, self.1, self.2, self.3 * a)
    }
    fn d2d(self) -> D2D1_COLOR_F {
        D2D1_COLOR_F { r: self.0, g: self.1, b: self.2, a: self.3 }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Align {
    Left,
    Center,
    Right,
}

pub struct Fonts {
    pub title: IDWriteTextFormat,
    pub body: IDWriteTextFormat,
    pub small: IDWriteTextFormat,
    pub big: IDWriteTextFormat,
    pub num: IDWriteTextFormat,
    pub label: IDWriteTextFormat,
    /// For emoji (the emoji panel): big enough to see, drawn in colour.
    pub emoji: IDWriteTextFormat,
    /// Windows' own icon font (Segoe Fluent Icons, or Segoe MDL2 Assets on
    /// Windows 10), centred; none if neither is there.
    pub icons: Option<IDWriteTextFormat>,
}

struct Surface {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    /// The pixels (premultiplied BGRA, rows `width` pixels apart), handed to
    /// the GPU glass when the window is presented (see `glass::presented`).
    bits: *const u8,
    width: i32,
    height: i32,
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

/// The off-screen pixels behind one layered window.
#[derive(Default)]
pub struct Layer {
    surface: Option<Surface>,
}

impl Layer {
    /// Makes sure the backing bitmap can hold `width` x `height` pixels.
    fn ensure(&mut self, width: i32, height: i32) -> Result<HDC> {
        if let Some(s) = &self.surface {
            if s.width >= width && s.height >= height {
                return Ok(s.dc);
            }
        }
        self.surface = None;
        unsafe {
            let dc = CreateCompatibleDC(None);
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let bitmap = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
            let old = SelectObject(dc, bitmap.into());
            self.surface = Some(Surface { dc, bitmap, old, bits: bits as *const u8, width, height });
            Ok(dc)
        }
    }

    /// Frees the pixels (e.g. while the window is hidden).
    pub fn release(&mut self) {
        self.surface = None;
    }

    /// The device context holding its pixels (none before the first frame).
    pub fn dc(&self) -> Option<HDC> {
        self.surface.as_ref().map(|s| s.dc)
    }

    /// Whether it holds the last frame (so part of it can be redrawn).
    pub fn ready(&self) -> bool {
        self.surface.is_some()
    }
}

pub struct Gfx {
    pub factory: ID2D1Factory,
    dw: IDWriteFactory,
    rt: ID2D1DCRenderTarget,
    brush: ID2D1SolidColorBrush,
    pub fonts: Fonts,
    /// Bumped whenever the render target is recreated; bitmaps made by an
    /// older generation must be thrown away.
    pub generation: u32,
    /// Pixels per layout unit of the frame being drawn.
    scale: std::cell::Cell<f32>,
    /// Where the frame's (0, 0) lands on the render target: off its corner
    /// when only part of a frame is drawn (`begin_part`, `begin_dc_part`).
    /// `Painter::translate` moves from here, not from the target's corner.
    origin: std::cell::Cell<(f32, f32)>,
    /// Panels painted once and drawn from a bitmap since (see `Painter::cached`).
    cache: std::cell::RefCell<PanelCache>,
    /// Laid-out text by (text, font, box, alignment) hash, with the text to
    /// check it against (see `Painter::text`).
    layouts: std::cell::RefCell<std::collections::HashMap<u64, (String, IDWriteTextLayout)>>,
    /// Measured widths by (text, font) hash, with the text (see `measure`):
    /// a page laid out every frame measures the same labels again and again,
    /// and each measure lays the text out.
    widths: std::cell::RefCell<std::collections::HashMap<u64, (String, f32)>>,
    /// Windows' icon font at sizes other than `fonts.icons`' 16 px, made once
    /// each (see `Painter::icons_at`).
    icon_sizes: std::cell::RefCell<Vec<(u32, IDWriteTextFormat)>>,
}

/// Most laid-out strings kept before starting over (the Start menu's app
/// list is the biggest user).
const LAYOUTS: usize = 512;
/// Most measured widths kept before starting over.
const WIDTHS: usize = 2048;

/// One cached panel: its bitmap, how many pixels it holds, and when it was
/// last drawn.
struct Cached {
    key: u64,
    bitmap: ID2D1Bitmap,
    pixels: u32,
    used: u64,
}

/// Most panels and pixels kept (a few per surface; the Start menu and the
/// widgets panel are the big ones).
const CACHE_ITEMS: usize = 40;
const CACHE_PIXELS: u32 = 6_000_000;

#[derive(Default)]
struct PanelCache {
    items: Vec<Cached>,
    /// Keys drawn once without caching: a panel is cached the second time
    /// it's drawn the same, so one changing size every frame (the notch
    /// opening) never makes a bitmap.
    seen: Vec<u64>,
    tick: u64,
}

/// Windows' icon font, if it's installed (Segoe Fluent Icons, else Segoe MDL2 Assets).
fn icon_format(dw: &IDWriteFactory, size: f32) -> Option<IDWriteTextFormat> {
    unsafe {
        let mut fonts = None;
        dw.GetSystemFontCollection(&mut fonts, false).ok()?;
        let fonts = fonts?;
        for family in [w!("Segoe Fluent Icons"), w!("Segoe MDL2 Assets")] {
            let (mut at, mut there) = (0u32, BOOL(0));
            if fonts.FindFamilyName(family, &mut at, &mut there).is_ok() && there.as_bool() {
                let f = dw
                    .CreateTextFormat(
                        family,
                        None,
                        DWRITE_FONT_WEIGHT_NORMAL,
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        size,
                        w!(""),
                    )
                    .ok()?;
                f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER).ok()?;
                f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER).ok()?;
                return Some(f);
            }
        }
        None
    }
}

/// A text box's font (GDI) `px` tall: the family everything else Cascade
/// draws uses (Segoe UI Variable Text, on Windows 11), or Segoe UI where
/// that isn't installed, so typed text matches the text around it.
pub fn edit_font(px: i32, weight: i32) -> HFONT {
    static VARIABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let variable = *VARIABLE.get_or_init(|| unsafe {
        unsafe extern "system" fn found(
            _: *const LOGFONTW,
            _: *const TEXTMETRICW,
            _: u32,
            seen: windows::Win32::Foundation::LPARAM,
        ) -> i32 {
            *(seen.0 as *mut bool) = true;
            0
        }
        let mut lf = LOGFONTW { lfCharSet: DEFAULT_CHARSET, ..Default::default() };
        for (d, c) in lf.lfFaceName.iter_mut().zip("Segoe UI Variable Text".encode_utf16()) {
            *d = c;
        }
        let mut seen = false;
        let dc = GetDC(None);
        EnumFontFamiliesExW(
            dc,
            &lf,
            Some(found),
            windows::Win32::Foundation::LPARAM(&mut seen as *mut bool as isize),
            0,
        );
        ReleaseDC(None, dc);
        seen
    });
    let face = if variable { w!("Segoe UI Variable Text") } else { w!("Segoe UI") };
    unsafe {
        CreateFontW(
            -px,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            0,
            face,
        )
    }
}

fn text_format(dw: &IDWriteFactory, size: f32, weight: DWRITE_FONT_WEIGHT) -> Result<IDWriteTextFormat> {
    unsafe {
        let f = dw.CreateTextFormat(
            w!("Segoe UI Variable Text"),
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            w!(""),
        )?;
        f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
        let sign = dw.CreateEllipsisTrimmingSign(&f)?;
        let trimming =
            DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 };
        f.SetTrimming(&trimming, &sign)?;
        Ok(f)
    }
}

fn text_width(dw: &IDWriteFactory, text: &str, font: &IDWriteTextFormat) -> f32 {
    let wide: Vec<u16> = text.encode_utf16().collect();
    unsafe {
        let Ok(layout) = dw.CreateTextLayout(&wide, font, 10_000.0, 100.0) else { return 0.0 };
        let mut m = DWRITE_TEXT_METRICS::default();
        if layout.GetMetrics(&mut m).is_ok() {
            m.widthIncludingTrailingWhitespace
        } else {
            0.0
        }
    }
}

/// `text` laid out `w` wide, wrapping between words, top-aligned.
fn wrapped(dw: &IDWriteFactory, text: &str, font: &IDWriteTextFormat, w: f32, h: f32) -> Option<IDWriteTextLayout> {
    wrapped_as(dw, text, font, w, h, Align::Left)
}

/// As `wrapped`, each line set `align` across the box.
fn wrapped_as(
    dw: &IDWriteFactory,
    text: &str,
    font: &IDWriteTextFormat,
    w: f32,
    h: f32,
    align: Align,
) -> Option<IDWriteTextLayout> {
    let wide: Vec<u16> = text.encode_utf16().collect();
    let a = match align {
        Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
        Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
        Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
    };
    unsafe {
        let layout = dw.CreateTextLayout(&wide, font, w.max(1.0), h.max(1.0)).ok()?;
        layout.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP).ok()?;
        layout.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR).ok()?;
        layout.SetTextAlignment(a).ok()?;
        Some(layout)
    }
}

/// Text measuring outside a frame, for laying things out before they're drawn.
pub struct Measure {
    dw: IDWriteFactory,
    pub body: IDWriteTextFormat,
    pub small: IDWriteTextFormat,
    /// As `Fonts::big` (page titles).
    pub big: IDWriteTextFormat,
}

impl Measure {
    pub fn new() -> Result<Self> {
        unsafe {
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let body = text_format(&dw, 13.0, DWRITE_FONT_WEIGHT_NORMAL)?;
            let small = text_format(&dw, 11.0, DWRITE_FONT_WEIGHT_NORMAL)?;
            let big = text_format(&dw, 32.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
            Ok(Self { dw, body, small, big })
        }
    }

    pub fn width(&self, text: &str, font: &IDWriteTextFormat) -> f32 {
        text_width(&self.dw, text, font)
    }

    /// How many lines `text` takes wrapped to `w` (at least one).
    pub fn lines(&self, text: &str, font: &IDWriteTextFormat, w: f32) -> usize {
        let mut m = DWRITE_TEXT_METRICS::default();
        match wrapped(&self.dw, text, font, w, 10_000.0) {
            Some(l) if unsafe { l.GetMetrics(&mut m) }.is_ok() => (m.lineCount as usize).max(1),
            _ => 1,
        }
    }
}

impl Gfx {
    pub fn new() -> Result<Self> {
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let rt = Self::create_target(&factory)?;
            let brush = rt.CreateSolidColorBrush(&Color::white(1.0).d2d(), None)?;
            let fonts = Fonts {
                title: text_format(&dw, 15.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?,
                body: text_format(&dw, 13.0, DWRITE_FONT_WEIGHT_NORMAL)?,
                small: text_format(&dw, 11.0, DWRITE_FONT_WEIGHT_NORMAL)?,
                big: text_format(&dw, 32.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?,
                num: text_format(&dw, 13.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?,
                label: text_format(&dw, 12.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?,
                emoji: text_format(&dw, 22.0, DWRITE_FONT_WEIGHT_NORMAL)?,
                icons: icon_format(&dw, 16.0),
            };
            Ok(Self {
                factory,
                dw,
                rt,
                brush,
                fonts,
                generation: 0,
                scale: std::cell::Cell::new(1.0),
                origin: std::cell::Cell::new((0.0, 0.0)),
                cache: Default::default(),
                layouts: Default::default(),
                widths: Default::default(),
                icon_sizes: Default::default(),
            })
        }
    }

    /// Cascade's font (Segoe UI Variable) at `size` px, for a surface that
    /// wants sizes other than `fonts`' own (Files, as Explorer sets it).
    pub fn font(&self, size: f32, semibold: bool) -> Option<IDWriteTextFormat> {
        let weight = if semibold { DWRITE_FONT_WEIGHT_SEMI_BOLD } else { DWRITE_FONT_WEIGHT_NORMAL };
        text_format(&self.dw, size, weight).ok()
    }

    /// Windows' icon font at `size` px, centred (none if it isn't there).
    pub fn icon_font(&self, size: f32) -> Option<IDWriteTextFormat> {
        icon_format(&self.dw, size)
    }

    fn create_target(factory: &ID2D1Factory) -> Result<ID2D1DCRenderTarget> {
        // Software rendering: the surfaces are small, and it avoids a GPU
        // readback every frame plus keeps the GPU asleep.
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
        };
        unsafe {
            let rt = factory.CreateDCRenderTarget(&props)?;
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            Ok(rt)
        }
    }

    /// Starts a frame of `width` x `height` pixels on `layer`, with drawing
    /// coordinates in layout units of `scale` pixels each.
    pub fn begin(&self, layer: &mut Layer, width: i32, height: i32, scale: f32) -> Result<()> {
        let dc = layer.ensure(width, height)?;
        self.begin_dc(dc, width, height, scale, Color(0.0, 0.0, 0.0, 0.0))
    }

    /// Starts a frame on any device context (used for the opaque preview popup).
    pub fn begin_dc(&self, dc: HDC, width: i32, height: i32, scale: f32, clear: Color) -> Result<()> {
        unsafe {
            self.rt.BindDC(dc, &RECT { left: 0, top: 0, right: width, bottom: height })?;
            self.rt.SetDpi(96.0 * scale, 96.0 * scale);
            self.scale.set(scale);
            self.rt.BeginDraw();
            self.origin.set((0.0, 0.0));
            self.rt.SetTransform(&windows_numerics::Matrix3x2::identity());
            self.rt.Clear(Some(&clear.d2d()));
        }
        Ok(())
    }

    /// Like `begin_dc`, but draws only `part` (pixels) of the window: drawing
    /// uses the whole window's coordinates and only what falls in `part` is
    /// drawn (onto a cleared `part`).
    pub fn begin_dc_part(&self, dc: HDC, part: RECT, scale: f32, clear: Color) -> Result<()> {
        unsafe {
            self.rt.BindDC(dc, &part)?;
            self.rt.SetDpi(96.0 * scale, 96.0 * scale);
            self.scale.set(scale);
            self.rt.BeginDraw();
            let (dx, dy) = (-part.left as f32 / scale, -part.top as f32 / scale);
            self.origin.set((dx, dy));
            self.rt.SetTransform(&windows_numerics::Matrix3x2::translation(dx, dy));
            self.rt.Clear(Some(&clear.d2d()));
        }
        Ok(())
    }

    /// Starts redrawing only `part` (pixels) of the last frame on `layer`, a
    /// frame `width` x `height` pixels in all. Drawing uses the whole frame's
    /// coordinates, as with `begin`; only what falls in `part` is drawn, onto
    /// a cleared `part`. Show it with `present_part`.
    pub fn begin_part(&self, layer: &mut Layer, width: i32, height: i32, part: RECT, scale: f32) -> Result<()> {
        let dc = layer.ensure(width, height)?;
        unsafe {
            self.rt.BindDC(dc, &part)?;
            self.rt.SetDpi(96.0 * scale, 96.0 * scale);
            self.scale.set(scale);
            self.rt.BeginDraw();
            // The target starts at the part's corner: a whole number of pixels,
            // so everything lands on the same pixels as in a full frame.
            let (dx, dy) = (-part.left as f32 / scale, -part.top as f32 / scale);
            self.origin.set((dx, dy));
            self.rt.SetTransform(&windows_numerics::Matrix3x2::translation(dx, dy));
            self.rt.Clear(Some(&Color(0.0, 0.0, 0.0, 0.0).d2d()));
        }
        Ok(())
    }

    /// Width of `text` in layout units (kept, so the same text is laid out once).
    pub fn measure(&self, text: &str, font: &IDWriteTextFormat) -> f32 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (text, font.as_raw() as usize).hash(&mut hasher);
        let key = hasher.finish();
        if let Some((t, w)) = self.widths.borrow().get(&key) {
            if t == text {
                return *w;
            }
        }
        let w = text_width(&self.dw, text, font);
        let mut widths = self.widths.borrow_mut();
        if widths.len() >= WIDTHS {
            widths.clear();
        }
        widths.insert(key, (text.to_string(), w));
        w
    }

    pub fn painter(&self) -> Painter<'_> {
        Painter { gfx: self, rt: &self.rt, origin: self.origin.get() }
    }

    /// Forgets the cached panels (see `Painter::cached`), e.g. after the
    /// theme changed.
    pub fn clear_cache(&self) {
        let mut c = self.cache.borrow_mut();
        c.items.clear();
        c.seen.clear();
    }

    /// Ends the frame, recreating the render target if Direct2D lost it.
    pub fn end(&mut self) -> Result<()> {
        unsafe {
            if let Err(e) = self.rt.EndDraw(None, None) {
                if e.code() == D2DERR_RECREATE_TARGET {
                    self.rt = Self::create_target(&self.factory)?;
                    self.brush = self.rt.CreateSolidColorBrush(&Color::white(1.0).d2d(), None)?;
                    self.generation += 1;
                    // The cached panels belonged to the old target.
                    self.clear_cache();
                }
                return Err(e);
            }
        }
        Ok(())
    }

    /// Ends the frame and shows `layer` at `pos` on screen.
    pub fn present(&mut self, layer: &Layer, hwnd: HWND, pos: POINT, width: i32, height: i32, alpha: u8) -> Result<()> {
        self.end()?;
        let Some(surface) = &layer.surface else { return Ok(()) };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: alpha,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let shown = unsafe {
            UpdateLayeredWindow(
                hwnd,
                None,
                Some(&pos),
                Some(&SIZE { cx: width, cy: height }),
                Some(surface.dc),
                Some(&POINT { x: 0, y: 0 }),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        };
        if shown.is_ok() {
            let stride = surface.width as usize * 4;
            crate::glass::presented(hwnd, pos, width, height, surface.bits, stride, alpha, None);
        }
        shown
    }

    /// Ends a `begin_part` frame and hands the compositor only that `part`
    /// of `layer` (the rest of the window keeps its pixels).
    pub fn present_part(
        &mut self,
        layer: &Layer,
        hwnd: HWND,
        pos: POINT,
        width: i32,
        height: i32,
        alpha: u8,
        part: RECT,
    ) -> Result<()> {
        let ended = self.end();
        unsafe { self.rt.SetTransform(&windows_numerics::Matrix3x2::identity()) };
        ended?;
        let Some(surface) = &layer.surface else { return Ok(()) };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: alpha,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let (size, src) = (SIZE { cx: width, cy: height }, POINT { x: 0, y: 0 });
        let info = UPDATELAYEREDWINDOWINFO {
            cbSize: std::mem::size_of::<UPDATELAYEREDWINDOWINFO>() as u32,
            hdcDst: HDC::default(),
            pptDst: &pos,
            psize: &size,
            hdcSrc: surface.dc,
            pptSrc: &src,
            crKey: COLORREF(0),
            pblend: &blend,
            dwFlags: ULW_ALPHA,
            prcDirty: &part,
        };
        if unsafe { UpdateLayeredWindowIndirect(hwnd, &info) }.as_bool() {
            let stride = surface.width as usize * 4;
            crate::glass::presented(hwnd, pos, width, height, surface.bits, stride, alpha, Some(part));
        }
        Ok(())
    }

    /// Uploads premultiplied BGRA pixels as a bitmap for this render target.
    pub fn bitmap(&self, width: u32, height: u32, pixels: &[u8]) -> Result<ID2D1Bitmap> {
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        unsafe {
            self.rt.CreateBitmap(
                D2D_SIZE_U { width, height },
                Some(pixels.as_ptr() as *const c_void),
                width * 4,
                &props,
            )
        }
    }
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h }
}

pub fn pt(x: f32, y: f32) -> windows_numerics::Vector2 {
    windows_numerics::Vector2 { X: x, Y: y }
}

/// Immediate-mode drawing helpers for one frame.
pub struct Painter<'a> {
    gfx: &'a Gfx,
    /// What it draws on: the frame, or a cached panel's bitmap (see `cached`).
    rt: &'a ID2D1RenderTarget,
    /// Where the frame's (0, 0) is on `rt` (see `Gfx::origin`).
    origin: (f32, f32),
}

impl Painter<'_> {
    fn brush(&self, c: Color) -> &ID2D1SolidColorBrush {
        unsafe { self.gfx.brush.SetColor(&c.d2d()) };
        &self.gfx.brush
    }

    /// A length in layout units rounded to whole device pixels (at least one),
    /// so thin strokes land on the pixel grid instead of smearing across it.
    pub fn px(&self, w: f32) -> f32 {
        let k = self.gfx.scale.get();
        (w * k).round().max(1.0) / k
    }

    /// Device pixels to a layout unit.
    pub fn scale(&self) -> f32 {
        self.gfx.scale.get()
    }

    /// A coordinate rounded to a whole device pixel.
    pub fn snap(&self, v: f32) -> f32 {
        let k = self.gfx.scale.get();
        (v * k).round() / k
    }

    /// The centre line for a stroke `w` wide (already from `px`) near `v`, put
    /// so its edges fall on pixel boundaries.
    pub fn snap_line(&self, v: f32, w: f32) -> f32 {
        let k = self.gfx.scale.get();
        if (w * k).round() as i32 % 2 == 1 {
            ((v * k).floor() + 0.5) / k
        } else {
            (v * k).round() / k
        }
    }

    pub fn fill_geometry(&self, g: &ID2D1PathGeometry, c: Color) {
        unsafe { self.rt.FillGeometry(g, self.brush(c), None) };
    }

    pub fn stroke_geometry(&self, g: &ID2D1PathGeometry, c: Color, width: f32) {
        unsafe { self.rt.DrawGeometry(g, self.brush(c), width, None) };
    }

    /// Width of `text` in layout units.
    pub fn measure(&self, text: &str, font: &IDWriteTextFormat) -> f32 {
        self.gfx.measure(text, font)
    }

    pub fn rrect(&self, x: f32, y: f32, w: f32, h: f32, r: f32, c: Color) {
        let rr = D2D1_ROUNDED_RECT { rect: rect(x, y, w, h), radiusX: r, radiusY: r };
        unsafe { self.rt.FillRoundedRectangle(&rr, self.brush(c)) };
    }

    /// A rounded rect filled top to bottom with a gradient: `stops` are
    /// (position from 0 at the top to 1 at the bottom, colour), in order.
    pub fn gradient_rrect(&self, x: f32, y: f32, w: f32, h: f32, r: f32, stops: &[(f32, Color)]) {
        let stops: Vec<D2D1_GRADIENT_STOP> =
            stops.iter().map(|&(position, c)| D2D1_GRADIENT_STOP { position, color: c.d2d() }).collect();
        let rt = self.rt;
        unsafe {
            let Ok(collection) = rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP) else {
                return;
            };
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: pt(x, y), endPoint: pt(x, y + h) };
            let Ok(brush) = rt.CreateLinearGradientBrush(&props, None, &collection) else { return };
            let rr = D2D1_ROUNDED_RECT { rect: rect(x, y, w, h), radiusX: r, radiusY: r };
            rt.FillRoundedRectangle(&rr, &brush);
        }
    }

    fn stops(&self, stops: &[(f32, Color)]) -> Option<ID2D1GradientStopCollection> {
        let stops: Vec<D2D1_GRADIENT_STOP> =
            stops.iter().map(|&(position, c)| D2D1_GRADIENT_STOP { position, color: c.d2d() }).collect();
        unsafe { self.rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP).ok() }
    }

    /// A gradient running from (x0, y0) to (x1, y1); `stops` as in `gradient_rrect`.
    pub fn linear(&self, x0: f32, y0: f32, x1: f32, y1: f32, stops: &[(f32, Color)]) -> Option<ID2D1Brush> {
        let collection = self.stops(stops)?;
        let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: pt(x0, y0), endPoint: pt(x1, y1) };
        let b = unsafe { self.rt.CreateLinearGradientBrush(&props, None, &collection).ok()? };
        b.cast().ok()
    }

    /// A gradient spreading out from (cx, cy) to an ellipse of radii `rx`, `ry`.
    pub fn elliptic(&self, cx: f32, cy: f32, rx: f32, ry: f32, stops: &[(f32, Color)]) -> Option<ID2D1Brush> {
        let collection = self.stops(stops)?;
        let props = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
            center: pt(cx, cy),
            gradientOriginOffset: pt(0.0, 0.0),
            radiusX: rx,
            radiusY: ry,
        };
        let b = unsafe { self.rt.CreateRadialGradientBrush(&props, None, &collection).ok()? };
        b.cast().ok()
    }

    /// Sets how opaque everything `brush` paints is, so one gradient can be
    /// drawn at several strengths.
    pub fn fade(&self, brush: &ID2D1Brush, opacity: f32) {
        unsafe { brush.SetOpacity(opacity.clamp(0.0, 1.0)) };
    }

    pub fn fill_rrect_with(&self, x: f32, y: f32, w: f32, h: f32, r: f32, brush: &ID2D1Brush) {
        let rr = D2D1_ROUNDED_RECT { rect: rect(x, y, w, h), radiusX: r, radiusY: r };
        unsafe { self.rt.FillRoundedRectangle(&rr, brush) };
    }

    pub fn stroke_rrect_with(&self, x: f32, y: f32, w: f32, h: f32, r: f32, brush: &ID2D1Brush, width: f32) {
        let rr = D2D1_ROUNDED_RECT { rect: rect(x, y, w, h), radiusX: r, radiusY: r };
        unsafe { self.rt.DrawRoundedRectangle(&rr, brush, width, None) };
    }

    pub fn stroke_rrect(&self, x: f32, y: f32, w: f32, h: f32, r: f32, c: Color, width: f32) {
        let rr = D2D1_ROUNDED_RECT { rect: rect(x, y, w, h), radiusX: r, radiusY: r };
        unsafe { self.rt.DrawRoundedRectangle(&rr, self.brush(c), width, None) };
    }

    pub fn circle(&self, cx: f32, cy: f32, r: f32, c: Color) {
        let e = D2D1_ELLIPSE { point: pt(cx, cy), radiusX: r, radiusY: r };
        unsafe { self.rt.FillEllipse(&e, self.brush(c)) };
    }

    pub fn stroke_circle(&self, cx: f32, cy: f32, r: f32, c: Color, width: f32) {
        let e = D2D1_ELLIPSE { point: pt(cx, cy), radiusX: r, radiusY: r };
        unsafe { self.rt.DrawEllipse(&e, self.brush(c), width, None) };
    }

    /// The edge of the ellipse that fills the box (x, y, w, h).
    pub fn stroke_ellipse(&self, x: f32, y: f32, w: f32, h: f32, c: Color, width: f32) {
        let (rx, ry) = (w / 2.0, h / 2.0);
        let e = D2D1_ELLIPSE { point: pt(x + rx, y + ry), radiusX: rx, radiusY: ry };
        unsafe { self.rt.DrawEllipse(&e, self.brush(c), width, None) };
    }

    pub fn line(&self, x0: f32, y0: f32, x1: f32, y1: f32, c: Color, width: f32) {
        unsafe { self.rt.DrawLine(pt(x0, y0), pt(x1, y1), self.brush(c), width, None) };
    }

    /// Cascade's font at `size` (see `Gfx::font`), for text at sizes `Fonts` hasn't got.
    pub fn font(&self, size: f32, semibold: bool) -> Option<IDWriteTextFormat> {
        self.gfx.font(size, semibold)
    }

    pub fn image(&self, bmp: &ID2D1Bitmap, x: f32, y: f32, w: f32, h: f32, alpha: f32) {
        unsafe { self.rt.DrawBitmap(bmp, Some(&rect(x, y, w, h)), alpha, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None) };
    }

    /// A brush that paints `bmp` (for `textured_triangle`).
    pub fn bitmap_brush(&self, bmp: &ID2D1Bitmap) -> Option<ID2D1BitmapBrush> {
        let props = D2D1_BITMAP_BRUSH_PROPERTIES {
            extendModeX: D2D1_EXTEND_MODE_CLAMP,
            extendModeY: D2D1_EXTEND_MODE_CLAMP,
            interpolationMode: D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
        };
        unsafe { self.rt.CreateBitmapBrush(bmp, Some(&props), None).ok() }
    }

    /// Fills triangle `dst` with the triangle `src` of `brush`'s bitmap (its
    /// pixels), stretched to fit exactly. Triangles sharing corners meet
    /// edge to edge, so a mesh of them bends a picture with no gaps.
    pub fn textured_triangle(&self, brush: &ID2D1BitmapBrush, src: [(f32, f32); 3], dst: [(f32, f32); 3]) {
        let (u1, u2) = ((src[1].0 - src[0].0, src[1].1 - src[0].1), (src[2].0 - src[0].0, src[2].1 - src[0].1));
        let (v1, v2) = ((dst[1].0 - dst[0].0, dst[1].1 - dst[0].1), (dst[2].0 - dst[0].0, dst[2].1 - dst[0].1));
        let det = u1.0 * u2.1 - u2.0 * u1.1;
        if det.abs() < 1e-6 {
            return;
        }
        // The linear part taking u1 to v1 and u2 to v2 (row vectors, as Direct2D has them).
        let m11 = (v1.0 * u2.1 - v2.0 * u1.1) / det;
        let m21 = (v2.0 * u1.0 - v1.0 * u2.0) / det;
        let m12 = (v1.1 * u2.1 - v2.1 * u1.1) / det;
        let m22 = (v2.1 * u1.0 - v1.1 * u2.0) / det;
        let m31 = dst[0].0 - (src[0].0 * m11 + src[0].1 * m21);
        let m32 = dst[0].1 - (src[0].0 * m12 + src[0].1 * m22);
        let Some(g) = self.polygon_path(&dst) else { return };
        unsafe {
            brush.SetTransform(&windows_numerics::Matrix3x2 {
                M11: m11,
                M12: m12,
                M21: m21,
                M22: m22,
                M31: m31,
                M32: m32,
            });
            self.rt.FillGeometry(&g, brush, None);
        }
    }

    /// Draws what `f` draws without smoothing edges (pieces meet with no seams).
    pub fn aliased(&self, f: impl FnOnce()) {
        unsafe {
            let before = self.rt.GetAntialiasMode();
            self.rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
            f();
            self.rt.SetAntialiasMode(before);
        }
    }

    /// Draws a bitmap at its own pixel size, centred on (cx, cy) and snapped
    /// to whole pixels, so icons stay sharp.
    pub fn icon(&self, bmp: &ID2D1Bitmap, cx: f32, cy: f32, alpha: f32) {
        let k = self.gfx.scale.get();
        let size = unsafe { bmp.GetPixelSize() };
        let (w, h) = (size.width as f32 / k, size.height as f32 / k);
        let x = ((cx - w / 2.0) * k).round() / k;
        let y = ((cy - h / 2.0) * k).round() / k;
        self.image(bmp, x, y, w, h, alpha);
    }

    pub fn text(&self, s: &str, font: &IDWriteTextFormat, x: f32, y: f32, w: f32, h: f32, align: Align, c: Color) {
        if s.is_empty() || w <= 0.0 {
            return;
        }
        // Whole-pixel origin: grayscale text drawn between pixel rows is smeared.
        let (mut x, mut y, mut w, mut h) = (self.snap(x), self.snap(y), w, h);
        // The icon font's glyphs are drawn at the font's size however small the
        // box they're asked to sit in (a round button's is smaller than the
        // glyph), so a clip to that box cuts their edges off. Give them room
        // round the box instead, and no clip.
        let is_icon = self.gfx.fonts.icons.as_ref().is_some_and(|i| i.as_raw() == font.as_raw());
        if is_icon && matches!(align, Align::Center) {
            let room = 16.0;
            (x, y, w, h) = (x - room, y - room, w + 2.0 * room, h + 2.0 * room);
        }
        let Some(layout) = self.layout(s, font, w, h, align) else { return };
        let options = if is_icon { D2D1_DRAW_TEXT_OPTIONS_NONE } else { D2D1_DRAW_TEXT_OPTIONS_CLIP };
        unsafe {
            self.rt.DrawTextLayout(pt(x, y), &layout, self.brush(c), options);
        }
    }

    /// Like `text`, but colour fonts (emoji) keep their colours.
    pub fn text_colour(&self, s: &str, font: &IDWriteTextFormat, x: f32, y: f32, w: f32, h: f32, c: Color) {
        if s.is_empty() || w <= 0.0 {
            return;
        }
        let (x, y) = (self.snap(x), self.snap(y));
        let Some(layout) = self.layout(s, font, w, h, Align::Center) else { return };
        unsafe {
            self.rt.DrawTextLayout(
                pt(x, y),
                &layout,
                self.brush(c),
                D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
            );
        }
    }

    /// `s` laid out in a `w` x `h` box, made once and kept: laying text out
    /// is most of the cost of drawing it, and the same strings are drawn
    /// frame after frame (a scrolling app list, the labels of a panel).
    fn layout(&self, s: &str, font: &IDWriteTextFormat, w: f32, h: f32, align: Align) -> Option<IDWriteTextLayout> {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (s, font.as_raw() as usize, w.to_bits(), h.to_bits(), align as u8).hash(&mut hasher);
        let key = hasher.finish();
        let mut layouts = self.gfx.layouts.borrow_mut();
        if let Some((text, l)) = layouts.get(&key) {
            if text == s {
                return Some(l.clone());
            }
        }
        let wide: Vec<u16> = s.encode_utf16().collect();
        let a = match align {
            Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
            Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
            Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
        };
        let layout = unsafe {
            let l = self.gfx.dw.CreateTextLayout(&wide, font, w, h).ok()?;
            l.SetTextAlignment(a).ok()?;
            l
        };
        if layouts.len() >= LAYOUTS {
            layouts.clear();
        }
        layouts.insert(key, (s.to_string(), layout.clone()));
        Some(layout)
    }

    /// `s` wrapped to `w` (see `wrapped`), made once and kept as `layout` keeps its text.
    fn wrapped_layout(&self, s: &str, font: &IDWriteTextFormat, w: f32, h: f32) -> Option<IDWriteTextLayout> {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        ("wrap", s, font.as_raw() as usize, w.to_bits(), h.to_bits()).hash(&mut hasher);
        let key = hasher.finish();
        let mut layouts = self.gfx.layouts.borrow_mut();
        if let Some((text, l)) = layouts.get(&key) {
            if text == s {
                return Some(l.clone());
            }
        }
        let layout = wrapped(&self.gfx.dw, s, font, w, h)?;
        if layouts.len() >= LAYOUTS {
            layouts.clear();
        }
        layouts.insert(key, (s.to_string(), layout.clone()));
        Some(layout)
    }

    /// Left-aligned text wrapped between words to `w`, from the top of the
    /// box; what doesn't fit in `h` ends in an ellipsis.
    pub fn text_wrap(&self, s: &str, font: &IDWriteTextFormat, x: f32, y: f32, w: f32, h: f32, c: Color) {
        if s.is_empty() || w <= 0.0 {
            return;
        }
        let (x, y) = (self.snap(x), self.snap(y));
        let Some(layout) = self.wrapped_layout(s, font, w, h) else { return };
        unsafe {
            self.rt.PushAxisAlignedClip(&rect(x, y, w, h), D2D1_ANTIALIAS_MODE_ALIASED);
            self.rt.DrawTextLayout(pt(x, y), &layout, self.brush(c), D2D1_DRAW_TEXT_OPTIONS_NONE);
            self.rt.PopAxisAlignedClip();
        }
    }

    /// As `text_wrap`, each line centred across the box: for a message
    /// standing on its own (an empty page's).
    pub fn text_wrap_centred(&self, s: &str, font: &IDWriteTextFormat, x: f32, y: f32, w: f32, h: f32, c: Color) {
        if s.is_empty() || w <= 0.0 {
            return;
        }
        let (x, y) = (self.snap(x), self.snap(y));
        let Some(layout) = wrapped_as(&self.gfx.dw, s, font, w, h, Align::Center) else { return };
        unsafe {
            self.rt.PushAxisAlignedClip(&rect(x, y, w, h), D2D1_ANTIALIAS_MODE_ALIASED);
            self.rt.DrawTextLayout(pt(x, y), &layout, self.brush(c), D2D1_DRAW_TEXT_OPTIONS_NONE);
            self.rt.PopAxisAlignedClip();
        }
    }

    /// How tall `s` stands wrapped to `w` (for centring it before it's drawn).
    pub fn wrap_height(&self, s: &str, font: &IDWriteTextFormat, w: f32) -> f32 {
        if s.is_empty() {
            return 0.0;
        }
        let mut m = DWRITE_TEXT_METRICS::default();
        match wrapped(&self.gfx.dw, s, font, w, 10_000.0) {
            Some(l) if unsafe { l.GetMetrics(&mut m) }.is_ok() => m.height,
            _ => 0.0,
        }
    }

    /// Windows' icon font at `size` px (`fonts.icons` is 16 px), made once
    /// and kept; none if the font isn't installed.
    pub fn icons_at(&self, size: f32) -> Option<IDWriteTextFormat> {
        let key = (size * 4.0).round() as u32;
        let mut sizes = self.gfx.icon_sizes.borrow_mut();
        if let Some((_, f)) = sizes.iter().find(|(k, _)| *k == key) {
            return Some(f.clone());
        }
        let f = icon_format(&self.gfx.dw, size)?;
        if sizes.len() >= 16 {
            sizes.clear();
        }
        sizes.push((key, f.clone()));
        Some(f)
    }

    /// An icon glyph `size` px across, centred on (cx, cy).
    pub fn glyph_at(&self, code: u32, cx: f32, cy: f32, size: f32, c: Color) {
        let (Some(font), Some(ch)) = (self.icons_at(size), char::from_u32(code)) else { return };
        // A box well over the glyph, so its clip never shaves an edge off.
        let b = size * 2.0;
        self.text(&ch.to_string(), &font, cx - b / 2.0, cy - b / 2.0, b, b, Align::Center, c);
    }

    /// Makes a rectangle see-through but still clickable (a layered window
    /// ignores the mouse where it is fully transparent), so a DWM thumbnail
    /// under the window shows through.
    pub fn hole(&self, x: f32, y: f32, w: f32, h: f32) {
        unsafe {
            self.rt.PushAxisAlignedClip(&rect(x, y, w, h), D2D1_ANTIALIAS_MODE_ALIASED);
            self.rt.Clear(Some(&Color(0.0, 0.0, 0.0, 0.004).d2d()));
            self.rt.PopAxisAlignedClip();
        }
    }

    /// A slider's track with a level meter in it (as Discord's input
    /// sensitivity slider), centred on `cy`: `fill` up to the handle's place
    /// (`split`), grey past it, and the sound heard now (`level`) as a darker
    /// shade running along both. All 0 to 1.
    pub fn level_track(&self, x: f32, cy: f32, w: f32, split: f32, level: f32, fill: Color, alpha: f32) {
        const H: f32 = 6.0;
        let (y, r) = (cy - H / 2.0, H / 2.0);
        // Light enough for the shade to show on it.
        self.rrect(x, y, w, H, r, Color::white(0.30 * alpha));
        let filled = w * split.clamp(0.0, 1.0);
        if filled > 0.5 {
            self.rrect(x, y, filled, H, r, fill.alpha(alpha));
        }
        let heard = w * level.clamp(0.0, 1.0);
        if heard > 0.5 {
            self.rrect(x, y, heard, H, r, Color(0.0, 0.0, 0.0, 0.30 * alpha));
        }
    }

    pub fn clip(&self, x: f32, y: f32, w: f32, h: f32) {
        unsafe { self.rt.PushAxisAlignedClip(&rect(x, y, w, h), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE) };
    }

    pub fn unclip(&self) {
        unsafe { self.rt.PopAxisAlignedClip() };
    }

    /// Draws what `f` draws turned `degrees` clockwise round (cx, cy).
    pub fn rotated(&self, degrees: f32, cx: f32, cy: f32, f: impl FnOnce()) {
        unsafe {
            let mut before = windows_numerics::Matrix3x2::default();
            self.rt.GetTransform(&mut before);
            let turn =
                windows_numerics::Matrix3x2::rotation_around(degrees, windows_numerics::Vector2 { X: cx, Y: cy });
            self.rt.SetTransform(&(turn * before));
            f();
            self.rt.SetTransform(&before);
        }
    }

    /// A bitmap of BGRA pixels for this painter's target.
    pub fn bitmap(&self, width: u32, height: u32, pixels: &[u8]) -> Option<ID2D1Bitmap> {
        self.gfx.bitmap(width, height, pixels).ok()
    }

    /// Draws what `f` draws mirrored left to right round x = `cx`.
    pub fn flipped(&self, cx: f32, f: impl FnOnce()) {
        unsafe {
            let mut before = windows_numerics::Matrix3x2::default();
            self.rt.GetTransform(&mut before);
            let flip =
                windows_numerics::Matrix3x2::scale_around(-1.0, 1.0, windows_numerics::Vector2 { X: cx, Y: 0.0 });
            self.rt.SetTransform(&(flip * before));
            f();
            self.rt.SetTransform(&before);
        }
    }

    /// Draws what `f` draws scaled by `k` round (cx, cy).
    pub fn scaled(&self, k: f32, cx: f32, cy: f32, f: impl FnOnce()) {
        unsafe {
            let mut before = windows_numerics::Matrix3x2::default();
            self.rt.GetTransform(&mut before);
            let grow = windows_numerics::Matrix3x2::scale_around(k, k, windows_numerics::Vector2 { X: cx, Y: cy });
            self.rt.SetTransform(&(grow * before));
            f();
            self.rt.SetTransform(&before);
        }
    }

    /// Builds a path. `f` adds segments to an open sink.
    pub fn path(&self, f: impl FnOnce(&ID2D1GeometrySink)) -> Option<ID2D1PathGeometry> {
        unsafe {
            let g = self.gfx.factory.CreatePathGeometry().ok()?;
            let sink = g.Open().ok()?;
            sink.SetFillMode(D2D1_FILL_MODE_WINDING);
            f(&sink);
            sink.Close().ok()?;
            Some(g)
        }
    }

    fn polygon_path(&self, pts: &[(f32, f32)]) -> Option<ID2D1PathGeometry> {
        if pts.len() < 3 {
            return None;
        }
        self.path(|s| unsafe {
            s.BeginFigure(pt(pts[0].0, pts[0].1), D2D1_FIGURE_BEGIN_FILLED);
            for p in &pts[1..] {
                s.AddLine(pt(p.0, p.1));
            }
            s.EndFigure(D2D1_FIGURE_END_CLOSED);
        })
    }

    /// A tab as Windows 11 draws the one in front: `w` wide from `x`, from
    /// `y` down to `bottom`, its top corners rounded by `r` and its foot
    /// curving out by `r` on each side into what's below it.
    #[allow(clippy::too_many_arguments)]
    pub fn tab(&self, x: f32, y: f32, w: f32, bottom: f32, r: f32, c: Color) {
        let arc = |s: &ID2D1GeometrySink, px: f32, py: f32, dir: D2D1_SWEEP_DIRECTION| unsafe {
            s.AddArc(&D2D1_ARC_SEGMENT {
                point: pt(px, py),
                size: D2D_SIZE_F { width: r, height: r },
                rotationAngle: 0.0,
                sweepDirection: dir,
                arcSize: D2D1_ARC_SIZE_SMALL,
            });
        };
        let (cw, ccw) = (D2D1_SWEEP_DIRECTION_CLOCKWISE, D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE);
        if let Some(g) = self.path(|s| unsafe {
            s.BeginFigure(pt(x - r, bottom), D2D1_FIGURE_BEGIN_FILLED);
            arc(s, x, bottom - r, ccw);
            s.AddLine(pt(x, y + r));
            arc(s, x + r, y, cw);
            s.AddLine(pt(x + w - r, y));
            arc(s, x + w, y + r, cw);
            s.AddLine(pt(x + w, bottom - r));
            arc(s, x + w + r, bottom, ccw);
            s.EndFigure(D2D1_FIGURE_END_CLOSED);
        }) {
            self.fill_geometry(&g, c);
        }
    }

    /// A line through `pts` (back to the first, if `closed`), with round
    /// joins and ends as the icon font's strokes have: for the odd icon the
    /// font hasn't got, drawn to match it.
    pub fn polyline(&self, pts: &[(f32, f32)], closed: bool, c: Color, width: f32) {
        if pts.len() < 2 {
            return;
        }
        let Some(g) = self.path(|s| unsafe {
            s.BeginFigure(pt(pts[0].0, pts[0].1), D2D1_FIGURE_BEGIN_HOLLOW);
            for p in &pts[1..] {
                s.AddLine(pt(p.0, p.1));
            }
            s.EndFigure(if closed { D2D1_FIGURE_END_CLOSED } else { D2D1_FIGURE_END_OPEN });
        }) else {
            return;
        };
        self.stroke_round(&g, c, width);
    }

    /// A pen's line through `pts`: rounded through the points rather than
    /// cornered at them, with round ends. It's one shape, so a see-through
    /// colour doesn't add up where the line crosses itself. One point is a dot.
    pub fn pen_line(&self, pts: &[(f32, f32)], c: Color, width: f32) {
        let (Some(&first), Some(&last)) = (pts.first(), pts.last()) else { return };
        if pts.len() < 2 {
            self.circle(first.0, first.1, width / 2.0, c);
            return;
        }
        let Some(g) = self.path(|s| unsafe {
            s.BeginFigure(pt(first.0, first.1), D2D1_FIGURE_BEGIN_HOLLOW);
            // Each point pulls the line towards it, from half way to the next.
            for p in pts[1..].windows(2) {
                s.AddQuadraticBezier(&D2D1_QUADRATIC_BEZIER_SEGMENT {
                    point1: pt(p[0].0, p[0].1),
                    point2: pt((p[0].0 + p[1].0) / 2.0, (p[0].1 + p[1].1) / 2.0),
                });
            }
            s.AddLine(pt(last.0, last.1));
            s.EndFigure(D2D1_FIGURE_END_OPEN);
        }) else {
            return;
        };
        self.stroke_round(&g, c, width);
    }

    /// `stroke_geometry` with round joins and ends.
    pub fn stroke_round(&self, g: &ID2D1PathGeometry, c: Color, width: f32) {
        let props = D2D1_STROKE_STYLE_PROPERTIES {
            startCap: D2D1_CAP_STYLE_ROUND,
            endCap: D2D1_CAP_STYLE_ROUND,
            dashCap: D2D1_CAP_STYLE_ROUND,
            lineJoin: D2D1_LINE_JOIN_ROUND,
            miterLimit: 1.0,
            dashStyle: D2D1_DASH_STYLE_SOLID,
            dashOffset: 0.0,
        };
        unsafe {
            let style = self.gfx.factory.CreateStrokeStyle(&props, None).ok();
            self.rt.DrawGeometry(g, self.brush(c), width, style.as_ref());
        }
    }

    pub fn polygon(&self, pts: &[(f32, f32)], c: Color) {
        if let Some(g) = self.polygon_path(pts) {
            self.fill_geometry(&g, c);
        }
    }

    /// `polygon` with an edge `width` wide in `edge` round it, drawn under
    /// the fill, so it stands out over anything.
    pub fn polygon_edged(&self, pts: &[(f32, f32)], c: Color, edge: Color, width: f32) {
        if let Some(g) = self.polygon_path(pts) {
            self.stroke_geometry(&g, edge, width);
            self.fill_geometry(&g, c);
        }
    }

    /// An open arc around (cx, cy) from angle `a0` to `a1` (radians, clockwise).
    pub fn arc(&self, cx: f32, cy: f32, r: f32, a0: f32, a1: f32, c: Color, width: f32) {
        if let Some(g) = self.path(|s| unsafe {
            s.BeginFigure(pt(cx + r * a0.cos(), cy + r * a0.sin()), D2D1_FIGURE_BEGIN_HOLLOW);
            s.AddArc(&D2D1_ARC_SEGMENT {
                point: pt(cx + r * a1.cos(), cy + r * a1.sin()),
                size: D2D_SIZE_F { width: r, height: r },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                arcSize: if a1 - a0 > std::f32::consts::PI { D2D1_ARC_SIZE_LARGE } else { D2D1_ARC_SIZE_SMALL },
            });
            s.EndFigure(D2D1_FIGURE_END_OPEN);
        }) {
            self.stroke_geometry(&g, c, width);
        }
    }

    /// The notch silhouette against a screen edge: flat where it meets the
    /// edge, rounded corners on its free side and concave "ears" flaring
    /// into the edge. The edge runs along `base` (x for a side edge, y
    /// otherwise); the body starts `a` along it, is `len` long and reaches
    /// `depth` out from it.
    pub fn notch(&self, edge: Edge, base: f32, a: f32, len: f32, depth: f32, r: f32, ear: f32, c: Color) {
        let r = r.min(depth * 0.5).min(len * 0.5).max(0.0);
        let ear = ear.min(depth * 0.5).max(0.0);
        let (u0, u1) = (a, a + len);
        // Drawn as if against the top edge, then mapped onto the real one. A
        // mirrored mapping turns arcs the other way.
        let at = |u: f32, v: f32| match edge {
            Edge::Top => pt(u, base + v),
            Edge::Bottom => pt(u, base - v),
            Edge::Left => pt(base + v, u),
            Edge::Right => pt(base - v, u),
        };
        let mirrored = matches!(edge, Edge::Bottom | Edge::Left);
        let (cw, ccw) = if mirrored {
            (D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE, D2D1_SWEEP_DIRECTION_CLOCKWISE)
        } else {
            (D2D1_SWEEP_DIRECTION_CLOCKWISE, D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE)
        };
        let arc = |s: &ID2D1GeometrySink, u: f32, v: f32, rad: f32, dir: D2D1_SWEEP_DIRECTION| unsafe {
            s.AddArc(&D2D1_ARC_SEGMENT {
                point: at(u, v),
                size: D2D_SIZE_F { width: rad, height: rad },
                rotationAngle: 0.0,
                sweepDirection: dir,
                arcSize: D2D1_ARC_SIZE_SMALL,
            });
        };
        if let Some(g) = self.path(|s| unsafe {
            s.BeginFigure(at(u0 - ear, 0.0), D2D1_FIGURE_BEGIN_FILLED);
            s.AddLine(at(u1 + ear, 0.0));
            arc(s, u1, ear, ear, ccw);
            s.AddLine(at(u1, depth - r));
            arc(s, u1 - r, depth, r, cw);
            s.AddLine(at(u0 + r, depth));
            arc(s, u0, depth - r, r, cw);
            s.AddLine(at(u0, ear));
            arc(s, u0 - ear, 0.0, ear, ccw);
            s.EndFigure(D2D1_FIGURE_END_CLOSED);
        }) {
            self.fill_geometry(&g, c);
        }
    }

    /// Draws a `w` x `h` panel at (x, y) that `draw` paints (given where, and
    /// how opaque), from a bitmap of it when it was drawn the same (`key`, at
    /// the same scale and offset within the pixel) the time before: steady
    /// panels are painted once instead of every frame. `alpha` fades all of
    /// it; cached, `draw` paints at full strength and the bitmap is faded.
    pub fn cached(&self, key: u64, x: f32, y: f32, w: f32, h: f32, alpha: f32, draw: impl Fn(&Painter, f32, f32, f32)) {
        use std::hash::{Hash, Hasher};
        let k = self.gfx.scale.get();
        // From the pixel before (x, y), a pixel spare all round for smoothing.
        let (px, py) = ((x * k).floor() - 1.0, (y * k).floor() - 1.0);
        let (pw, ph) = (((x + w) * k - px).ceil() as u32 + 1, ((y + h) * k - py).ceil() as u32 + 1);
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (key, k.to_bits(), (x * k - px).to_bits(), (y * k - py).to_bits(), pw, ph).hash(&mut hasher);
        let key = hasher.finish();
        if pw == 0 || ph == 0 || pw.saturating_mul(ph) > CACHE_PIXELS / 2 || alpha <= 0.0 {
            draw(self, x, y, alpha);
            return;
        }
        let found = {
            let mut c = self.gfx.cache.borrow_mut();
            c.tick += 1;
            let tick = c.tick;
            match c.items.iter().position(|i| i.key == key) {
                Some(n) => {
                    c.items[n].used = tick;
                    Some(c.items[n].bitmap.clone())
                }
                None if c.seen.contains(&key) => None,
                None => {
                    // The first time: drawn as it is, and remembered.
                    if c.seen.len() >= 32 {
                        c.seen.remove(0);
                    }
                    c.seen.push(key);
                    drop(c);
                    draw(self, x, y, alpha);
                    return;
                }
            }
        };
        let bitmap = match found {
            Some(b) => b,
            None => match self.paint_cached(px, py, pw, ph, k, |p| draw(p, x, y, 1.0)) {
                Some(b) => {
                    let mut c = self.gfx.cache.borrow_mut();
                    c.seen.retain(|s| *s != key);
                    let used = c.tick;
                    c.items.push(Cached { key, bitmap: b.clone(), pixels: pw * ph, used });
                    // Least recently drawn first out, to keep within the limits.
                    while c.items.len() > CACHE_ITEMS || c.items.iter().map(|i| i.pixels).sum::<u32>() > CACHE_PIXELS {
                        let Some(oldest) = c.items.iter().enumerate().min_by_key(|(_, i)| i.used).map(|(n, _)| n)
                        else {
                            break;
                        };
                        c.items.remove(oldest);
                    }
                    b
                }
                None => {
                    draw(self, x, y, alpha);
                    return;
                }
            },
        };
        let dest = rect(px / k, py / k, pw as f32 / k, ph as f32 / k);
        unsafe {
            // Pixel for pixel, so it matches drawing it directly.
            self.rt.DrawBitmap(&bitmap, Some(&dest), alpha, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None);
        }
    }

    /// Paints `draw` (in the frame's coordinates) into a new `pw` x `ph`
    /// bitmap whose top-left is pixel (px, py) of the frame.
    fn paint_cached(
        &self,
        px: f32,
        py: f32,
        pw: u32,
        ph: u32,
        k: f32,
        draw: impl FnOnce(&Painter),
    ) -> Option<ID2D1Bitmap> {
        unsafe {
            let dips = D2D_SIZE_F { width: pw as f32 / k, height: ph as f32 / k };
            let pixels = D2D_SIZE_U { width: pw, height: ph };
            let target = self
                .rt
                .CreateCompatibleRenderTarget(
                    Some(&dips as *const _),
                    Some(&pixels as *const _),
                    None,
                    D2D1_COMPATIBLE_RENDER_TARGET_OPTIONS_NONE,
                )
                .ok()?;
            // As the window's own target draws text (on a see-through
            // bitmap ClearType would fringe).
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            target.BeginDraw();
            let origin = (-px / k, -py / k);
            target.SetTransform(&windows_numerics::Matrix3x2::translation(origin.0, origin.1));
            target.Clear(Some(&Color(0.0, 0.0, 0.0, 0.0).d2d()));
            draw(&Painter { gfx: self.gfx, rt: &target, origin });
            target.EndDraw(None, None).ok()?;
            target.GetBitmap().ok()
        }
    }

    /// Draws what `f` draws at `opacity`, all of it as one (where its parts
    /// overlap they don't add up), within (x, y, w, h).
    pub fn faded(&self, opacity: f32, x: f32, y: f32, w: f32, h: f32, f: impl FnOnce()) {
        if opacity >= 0.995 {
            f();
            return;
        }
        if opacity <= 0.005 {
            return;
        }
        let Ok(layer) = (unsafe { self.rt.CreateLayer(None) }) else {
            f();
            return;
        };
        let params = D2D1_LAYER_PARAMETERS {
            contentBounds: rect(x, y, w, h),
            geometricMask: core::mem::ManuallyDrop::new(None),
            maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            maskTransform: windows_numerics::Matrix3x2::identity(),
            opacity,
            opacityBrush: core::mem::ManuallyDrop::new(None),
            layerOptions: D2D1_LAYER_OPTIONS_NONE,
        };
        unsafe { self.rt.PushLayer(&params, &layer) };
        f();
        unsafe { self.rt.PopLayer() };
    }

    /// A bitmap `pw` x `ph` pixels of what `draw` paints from (0, 0), in
    /// layout units at this painter's scale (draw it with `image_px`).
    pub fn snapshot(&self, pw: u32, ph: u32, draw: impl FnOnce(&Painter)) -> Option<ID2D1Bitmap> {
        let k = self.gfx.scale.get();
        self.paint_cached(0.0, 0.0, pw, ph, k, draw)
    }

    /// Draws `bmp` (from `snapshot`) pixel for pixel, its corner at (x, y)
    /// rounded to a whole pixel.
    pub fn image_px(&self, bmp: &ID2D1Bitmap, x: f32, y: f32, alpha: f32) {
        let k = self.gfx.scale.get();
        let size = unsafe { bmp.GetPixelSize() };
        let (x, y) = (self.snap(x), self.snap(y));
        let dest = rect(x, y, size.width as f32 / k, size.height as f32 / k);
        unsafe { self.rt.DrawBitmap(bmp, Some(&dest), alpha, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None) };
    }

    /// Which render target this draws for: bitmaps made for an older one
    /// must be made again.
    pub fn generation(&self) -> u32 {
        self.gfx.generation
    }

    /// Which render target this is, among several (with `generation`: a
    /// bitmap made for one can't be drawn on another).
    pub fn target_id(&self) -> usize {
        windows::core::Interface::as_raw(self.rt) as usize
    }

    /// Moves everything drawn after it by (x, y); `translate(0.0, 0.0)` undoes it.
    /// It moves from the frame's own corner, which isn't the target's when only
    /// part of the frame is drawn (from the target's, that part's drawing landed
    /// outside it and the part stayed blank).
    pub fn translate(&self, x: f32, y: f32) {
        let (ox, oy) = self.origin;
        unsafe { self.rt.SetTransform(&windows_numerics::Matrix3x2::translation(ox + x, oy + y)) };
    }
}

/// A screen edge (where the notch sits).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Edge {
    Top,
    Bottom,
    Left,
    Right,
}

impl Edge {
    pub fn parse(v: &str) -> Self {
        match v {
            "bottom" => Edge::Bottom,
            "left" => Edge::Left,
            "right" => Edge::Right,
            _ => Edge::Top,
        }
    }

    /// The left or right edge, where "along" runs down the screen.
    pub fn side(self) -> bool {
        matches!(self, Edge::Left | Edge::Right)
    }

    /// A rect given against the top edge (`u` along it, `v` out from it,
    /// `ul` by `vl`), placed against this edge running along `base`.
    pub fn rect(self, base: f32, u: f32, v: f32, ul: f32, vl: f32) -> (f32, f32, f32, f32) {
        match self {
            Edge::Top => (u, base + v, ul, vl),
            Edge::Bottom => (u, base - v - vl, ul, vl),
            Edge::Left => (base + v, u, vl, ul),
            Edge::Right => (base - v - vl, u, vl, ul),
        }
    }
}

/// Which source pixels (and how much of each) make up each of `dst`
/// output pixels when shrinking `src` pixels.
fn spans(src: usize, dst: usize) -> Vec<Vec<(usize, f32)>> {
    let r = src as f32 / dst as f32;
    (0..dst)
        .map(|i| {
            let (a, b) = (i as f32 * r, (i + 1) as f32 * r);
            let mut v = Vec::new();
            let mut j = a.floor() as usize;
            while (j as f32) < b && j < src {
                let cover = ((j + 1) as f32).min(b) - (j as f32).max(a);
                if cover > 0.0 {
                    v.push((j, cover / r));
                }
                j += 1;
            }
            v
        })
        .collect()
}

/// Shrinks premultiplied BGRA pixels by averaging the area each output pixel
/// covers: sharp, without the jagged edges plain scaling gives.
pub fn shrink(src: &[u8], sw: usize, sh: usize, dw: usize, dh: usize) -> Vec<u8> {
    if dw >= sw && dh >= sh {
        return src.to_vec();
    }
    let (dw, dh) = (dw.min(sw).max(1), dh.min(sh).max(1));
    let (xs, ys) = (spans(sw, dw), spans(sh, dh));
    // Horizontal pass into floats, then vertical.
    let mut tmp = vec![0f32; sh * dw * 4];
    for y in 0..sh {
        for (x, span) in xs.iter().enumerate() {
            let out = &mut tmp[(y * dw + x) * 4..][..4];
            for &(sx, f) in span {
                let base = (y * sw + sx) * 4;
                for (c, o) in out.iter_mut().enumerate() {
                    *o += src[base + c] as f32 * f;
                }
            }
        }
    }
    let mut out = vec![0u8; dw * dh * 4];
    for (y, span) in ys.iter().enumerate() {
        for x in 0..dw {
            let mut acc = [0f32; 4];
            for &(sy, f) in span {
                let base = (sy * dw + x) * 4;
                for (c, a) in acc.iter_mut().enumerate() {
                    *a += tmp[base + c] * f;
                }
            }
            for (c, a) in acc.iter().enumerate() {
                out[(y * dw + x) * 4 + c] = a.round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::shrink;

    #[test]
    fn shrink_averages_area() {
        // 2x2 -> 1x1: the average of the four pixels.
        let src = [0, 0, 0, 0, 100, 100, 100, 100, 200, 200, 200, 200, 100, 100, 100, 100];
        assert_eq!(shrink(&src, 2, 2, 1, 1), vec![100, 100, 100, 100]);
        // A solid image stays solid at a fractional ratio.
        let solid = vec![255u8; 96 * 96 * 4];
        assert!(shrink(&solid, 96, 96, 36, 36).iter().all(|&v| v == 255));
    }
}
