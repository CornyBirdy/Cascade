//! Photos (`cascade.exe --view <picture>`): a quick picture viewer. Windows'
//! Photos app is a Store app, which can't open without Explorer, so in shell
//! mode pictures open here (and anywhere, with `photo_viewer = cascade`).
//! It decodes with Windows' own image codecs (WIC), so whatever Windows can
//! read it shows: JPEG, PNG, GIF, BMP, TIFF, WebP, HEIC and RAW with their
//! extensions installed.
//!
//! Wheel or +/- to zoom (at the pointer), drag to move around, double-click
//! or 0 / 1 for fit and 100%; Left / Right (or Page Up / Down, Home, End)
//! for the other pictures in the folder, sliding in from that side; R / Shift+R to rotate; F11 for
//! fullscreen; Delete to recycle (Ctrl+Z brings it back); Ctrl+C to copy the picture; right-click
//! for Open with, Show in Files, Set as wallpaper, Save rotation and more.
//!
//! A 360° photo (equirectangular: tagged as one, or twice as wide as it's
//! high with ends that meet) also has View in 360° (the button in the bar, the menu or the 3
//! key): it's wrapped round you and you look about from the middle of it
//! (see `pano`). Drag or the arrow keys turn the view, the wheel zooms (all
//! the way out it's a little planet), Esc goes back to the flat picture.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::time::Instant;

use windows::core::{w, HSTRING};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::appwin::{self, size_text};
use crate::gfx::{Align, Color, Gfx, Painter};
use crate::pano::{self, Sphere, Upload};
use crate::panomath::{self, Cover};
use crate::slide::{after, Slide};
use crate::undelete::{After, Back, Deletes, Undo};

const BAR_H: f32 = 34.0;
/// The biggest side a picture is kept at (Direct2D's limit, and memory).
const MAX_SIDE: u32 = 8192;
const EXTS: [&str; 16] = [
    ".jpg", ".jpeg", ".jpe", ".jfif", ".png", ".gif", ".bmp", ".dib", ".tif", ".tiff", ".webp", ".heic", ".heif",
    ".avif", ".ico", ".jxr",
];

pub fn is_picture(path: &str) -> bool {
    let e = crate::filesio::ext_of(path);
    EXTS.contains(&e.as_str())
}

/// Whether Cascade's viewer opens `path` rather than its usual app: a
/// picture, in shell mode (Photos can't open there) or when asked for.
pub fn should_handle(path: &str) -> bool {
    if !is_picture(path) {
        return false;
    }
    match crate::config::Config::load().photo_viewer.as_str() {
        "cascade" => true,
        "windows" => false,
        _ => crate::shellmode::active(),
    }
}

struct Picture {
    pixels: Vec<u8>,
    w: u32,
    h: u32,
    /// Its real size (before any shrinking to fit memory).
    full: (u32, u32),
    /// It could be a 360° photo, and how much of the sphere it has.
    pano: Option<Cover>,
    /// It surely is one, so the bar has the button for it.
    sure: bool,
}

/// A picture file as BGRA pixels and its size (for Paint).
pub(crate) fn load_pixels(path: &Path) -> Option<(Vec<u8>, u32, u32)> {
    decode(path).map(|p| (p.pixels, p.w, p.h))
}

impl Picture {
    /// Finds out whether it's a 360° photo (its tags are near the start of its file, `path`).
    fn find_pano(&mut self, path: &Path) {
        use std::io::Read;
        let mut head = Vec::new();
        if let Ok(f) = std::fs::File::open(path) {
            let _ = f.take(512 * 1024).read_to_end(&mut head);
        }
        let tags = panomath::tags(&head).filter(|t| !t.projection.is_empty());
        self.pano = panomath::cover(self.w, self.h, tags.as_ref());
        self.sure = self.pano.is_some()
            && (tags.is_some() || panomath::ends_meet(&self.pixels, self.w as usize, self.h as usize));
    }
}

/// Decodes `path` to premultiplied BGRA (on the calling thread).
fn decode(path: &Path) -> Option<Picture> {
    decode_to(path, MAX_SIDE)
}

/// Decodes `path` to premultiplied BGRA, no side over `most` (on the calling thread).
fn decode_to(path: &Path, most: u32) -> Option<Picture> {
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let dec = wic
            .CreateDecoderFromFilename(
                &HSTRING::from(path.as_os_str()),
                None,
                GENERIC_READ,
                WICDecodeMetadataCacheOnDemand,
            )
            .ok()?;
        let frame = dec.GetFrame(0).ok()?;
        let (mut w, mut h) = (0u32, 0u32);
        frame.GetSize(&mut w, &mut h).ok()?;
        let full = (w, h);
        // The orientation the camera saved (EXIF), applied as Windows' own viewers do.
        let source: IWICBitmapSource = match orientation(&frame) {
            Some(t) if t != WICBitmapTransformRotate0 => {
                let r = wic.CreateBitmapFlipRotator().ok()?;
                r.Initialize(&frame, t).ok()?;
                r.cast().ok()?
            }
            _ => frame.cast().ok()?,
        };
        let (mut w, mut h) = (0u32, 0u32);
        source.GetSize(&mut w, &mut h).ok()?;
        let source: IWICBitmapSource = if w.max(h) > most {
            let k = most as f64 / w.max(h) as f64;
            let (nw, nh) = (((w as f64 * k) as u32).max(1), ((h as f64 * k) as u32).max(1));
            let s = wic.CreateBitmapScaler().ok()?;
            s.Initialize(&source, nw, nh, WICBitmapInterpolationModeFant).ok()?;
            w = nw;
            h = nh;
            s.cast().ok()?
        } else {
            source
        };
        let conv = wic.CreateFormatConverter().ok()?;
        conv.Initialize(
            &source,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )
        .ok()?;
        let mut pixels = vec![0u8; w as usize * h as usize * 4];
        conv.CopyPixels(std::ptr::null(), w * 4, &mut pixels).ok()?;
        Some(Picture { pixels, w, h, full, pano: None, sure: false })
    }
}

use windows::core::Interface;

/// The EXIF orientation of a frame, as a rotation to apply.
unsafe fn orientation(frame: &IWICBitmapFrameDecode) -> Option<WICBitmapTransformOptions> {
    let reader = frame.GetMetadataQueryReader().ok()?;
    let mut v = windows::Win32::System::Com::StructuredStorage::PROPVARIANT::default();
    for q in [w!("/app1/ifd/{ushort=274}"), w!("/ifd/{ushort=274}")] {
        if reader.GetMetadataByName(q, &mut v).is_ok() {
            let o = u16::try_from(&v).unwrap_or(1);
            return Some(match o {
                3 => WICBitmapTransformRotate180,
                6 => WICBitmapTransformRotate90,
                8 => WICBitmapTransformRotate270,
                _ => WICBitmapTransformRotate0,
            });
        }
    }
    None
}

struct State {
    hwnd: HWND,
    gfx: Option<Gfx>,
    files: Vec<PathBuf>,
    at: usize,
    pic: Option<Picture>,
    bmp: Option<ID2D1Bitmap>,
    failed: bool,
    /// Zoom (None: fit the window), where the picture's centre is from the window's, and turns of 90°.
    zoom: Option<f32>,
    pan: (f32, f32),
    turns: u8,
    drag: Option<(f32, f32, (f32, f32))>,
    fullscreen: Option<(WINDOW_STYLE, RECT)>,
    bytes: u64,
    generation: u32,
    /// Going from one picture to the next (Windows' animations on), the one
    /// on its way out (it stays until the next is read), both as they're
    /// drawn, and the way they were last gone through.
    motion: bool,
    slide: Slide,
    old: Option<Shown>,
    flat: Option<(FlatKey, ID2D1Bitmap, ID2D1Bitmap)>,
    moved: Instant,
    forward: bool,
    /// What's been deleted here, to bring back (Ctrl+Z), and what the bar
    /// says about it for a while.
    deletes: Deletes,
    said: Option<(String, Instant)>,
    /// When the file in view was last written (to show it again once edited).
    modified: Option<std::time::SystemTime>,
    /// The 360° view while it's on, and the child window it draws in (made the first time).
    sphere: Option<Sphere>,
    stage: HWND,
    /// Counts the pictures shown in 360°, so a sharper copy only goes to the one it's of.
    wraps: u32,
    /// The pointer's last places and when (window pixels, newest last), to
    /// carry on turning the view when it's let go.
    trail: Vec<(Instant, f32, f32)>,
    /// The bar's 360° button, where it was drawn, and whether the pointer's on it.
    button: Option<(f32, f32, f32, f32)>,
    hot: bool,
}

/// A picture as it was in the window: its bitmap and size, and how it was
/// zoomed, moved and turned.
#[derive(Clone)]
struct Shown {
    bmp: ID2D1Bitmap,
    size: (f32, f32),
    scale: f32,
    pan: (f32, f32),
    turns: u8,
}

impl Shown {
    /// Draws it in an area `w` by `h`.
    fn draw(&self, p: &Painter, w: f32, h: f32) {
        let (dw, dh) = (self.size.0 * self.scale, self.size.1 * self.scale);
        let (cx, cy) = (w / 2.0 + self.pan.0, h / 2.0 + self.pan.1);
        p.rotated(self.turns as f32 * 90.0, cx, cy, || {
            p.image(&self.bmp, cx - dw / 2.0, cy - dh / 2.0, dw, dh, 1.0)
        });
    }
}

/// What a slide's pictures were drawn for: the area's size, and the new
/// one's scale, place and turn (zoomed as it slides, they're drawn again).
type FlatKey = (u32, u32, f32, (f32, f32), u8);

/// The timer that moves a slide on.
const SLIDE: usize = 1;
/// The timer that ends what the bar says, and how long that's there (ms).
const SAID: usize = 2;
const SAY: u32 = 10_000;
/// The gap between two pictures that slide by.
const BETWEEN: f32 = 24.0;

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|s| s.try_borrow_mut().ok()?.as_mut().map(f))
}

/// The pictures in `path`'s folder, in Explorer's order.
fn siblings(path: &Path) -> Vec<PathBuf> {
    let Some(dir) = path.parent() else { return vec![path.to_path_buf()] };
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|r| r.flatten().map(|e| e.path()).filter(|p| is_picture(&p.to_string_lossy())).collect())
        .unwrap_or_default();
    v.sort_by(|a, b| {
        let (wa, wb): (Vec<u16>, Vec<u16>) = (a.as_os_str().encode_wide_null(), b.as_os_str().encode_wide_null());
        unsafe {
            windows::Win32::UI::Shell::StrCmpLogicalW(
                windows::core::PCWSTR(wa.as_ptr()),
                windows::core::PCWSTR(wb.as_ptr()),
            )
        }
        .cmp(&0)
    });
    if !v.iter().any(|p| p == path) {
        v.push(path.to_path_buf());
    }
    v
}

trait WideNull {
    fn encode_wide_null(&self) -> Vec<u16>;
}

impl WideNull for std::ffi::OsStr {
    fn encode_wide_null(&self) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        self.encode_wide().chain([0]).collect()
    }
}

const LOADED: u32 = WM_APP + 1;
/// A delete has finished, and what was deleted is back (lparam: a boxed `Back`).
const DELETED: u32 = WM_APP + 2;
const RESTORED: u32 = WM_APP + 3;

static DECODED: std::sync::Mutex<Option<(u32, Option<Picture>)>> = std::sync::Mutex::new(None);
/// The 360° photo in view at its full size is on the graphics card (see `State::sharpen`).
const SHARPER: u32 = WM_APP + 4;
static SHARP: std::sync::Mutex<Option<(u32, Upload)>> = std::sync::Mutex::new(None);

impl State {
    fn path(&self) -> Option<&PathBuf> {
        self.files.get(self.at)
    }

    fn show(&mut self, at: usize) {
        if self.files.is_empty() {
            return;
        }
        self.at = at.min(self.files.len() - 1);
        self.zoom = None;
        self.pan = (0.0, 0.0);
        self.turns = 0;
        self.failed = false;
        self.generation = self.generation.wrapping_add(1);
        let Some(path) = self.path().cloned() else { return };
        let meta = std::fs::metadata(&path).ok();
        self.bytes = meta.as_ref().map_or(0, |m| m.len());
        self.modified = meta.and_then(|m| m.modified().ok());
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        unsafe {
            let _ = SetWindowTextW(self.hwnd, &HSTRING::from(format!("{name} \u{2014} Photos")));
        }
        // Decoded on a thread of its own: a big picture never freezes the window.
        let (generation, hwnd) = (self.generation, self.hwnd.0 as isize);
        std::thread::spawn(move || unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let mut pic = decode(&path);
            if let Some(p) = &mut pic {
                p.find_pano(&path);
            }
            *DECODED.lock().unwrap_or_else(|e| e.into_inner()) = Some((generation, pic));
            let _ = PostMessageW(Some(HWND(hwnd as *mut _)), LOADED, WPARAM(0), LPARAM(0));
        });
        appwin::redraw(self.hwnd);
    }

    /// The picture in the window now, as it's drawn there.
    fn shown(&self) -> Option<Shown> {
        let (bmp, pic) = (self.bmp.clone()?, self.pic.as_ref()?);
        let (w, h) = appwin::client(self.hwnd);
        let h = if self.fullscreen.is_some() { h + BAR_H } else { h };
        let scale = self.scale(w, h);
        Some(Shown { bmp, size: (pic.w as f32, pic.h as f32), scale, pan: self.pan, turns: self.turns })
    }

    /// Shows the picture at `at`, coming in from the right (`forward`) or the left.
    fn slide_to(&mut self, at: usize, forward: bool) {
        // (In 360° the old one stays round you until the next is read.)
        if self.motion && self.sphere.is_none() {
            // (Not read yet: the one before it is still the one that leaves.)
            let shown = self.shown();
            if self.old.is_some() || shown.is_some() {
                self.slide.leave(forward, shown.is_some());
                self.old = shown.or(self.old.take());
                self.pic = None;
                self.bmp = None;
            }
            self.flat = None;
        }
        self.show(at);
    }

    /// Moves a slide on by the time since the last step.
    fn slid(&mut self) {
        let dt = self.moved.elapsed().as_secs_f32().min(0.05);
        self.moved = Instant::now();
        self.slide.step(dt);
        if self.slide.done() {
            self.slide_ends();
        }
        appwin::redraw(self.hwnd);
    }

    fn slide_ends(&mut self) {
        self.slide.rest();
        self.old = None;
        self.flat = None;
        unsafe {
            let _ = KillTimer(Some(self.hwnd), SLIDE);
        }
    }

    fn decoded(&mut self) {
        let Some((generation, pic)) = DECODED.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
        if generation != self.generation {
            return;
        }
        self.failed = pic.is_none();
        self.bmp = pic.as_ref().and_then(|p| self.gfx.as_ref()?.bitmap(p.w, p.h, &p.pixels).ok());
        self.pic = pic;
        if self.old.is_some() {
            if self.failed {
                self.slide_ends();
            } else {
                self.slide.start();
                self.moved = Instant::now();
                unsafe {
                    // (The shortest there is: about one a frame at 60 Hz.)
                    SetTimer(Some(self.hwnd), SLIDE, USER_TIMER_MINIMUM, None);
                }
            }
        }
        // From one 360° photo to the next it stays wrapped round you.
        if self.sphere.is_some() {
            self.wrap();
        }
        appwin::redraw(self.hwnd);
    }

    /// Shows the picture in 360°, or goes back to flat if it isn't one or can't be.
    fn wrap(&mut self) {
        let Some((pic, cover)) = self.pic.as_ref().and_then(|p| Some((p, p.pano?))) else { return self.flatten() };
        let flat = (pic.w, pic.h, pic.pixels.as_slice());
        let moves = self.motion;
        let made = match self.sphere.as_mut() {
            Some(s) => s.set(flat, cover, moves),
            None => self.make_stage().and_then(|stage| {
                self.stage = stage;
                Sphere::new(stage, flat, cover, moves).map(|s| self.sphere = Some(s))
            }),
        };
        if let Err(e) = made {
            crate::config::log(&format!("photos: no 360 view: {e}"));
            crate::winset::tell("The 360\u{b0} view couldn't start on this PC's graphics.".into());
            return self.flatten();
        }
        self.wraps = self.wraps.wrapping_add(1);
        // (Turned on as a picture was still sliding in.)
        self.slide_ends();
        self.drag = None;
        self.trail.clear();
        // Its first frame's there before its window is.
        self.draw_sphere();
        if self.sphere.is_some() {
            unsafe {
                let _ = ShowWindow(self.stage, SW_SHOWNA);
            }
            self.sharpen();
        }
        appwin::redraw(self.hwnd);
    }

    fn flatten(&mut self) {
        self.sphere = None;
        self.drag = None;
        if !self.stage.is_invalid() {
            unsafe {
                // Its window goes too: a new view needs one nothing has drawn in.
                let _ = DestroyWindow(self.stage);
            }
            self.stage = HWND::default();
        }
        appwin::redraw(self.hwnd);
    }

    fn toggle_sphere(&mut self) {
        if self.sphere.is_some() {
            self.flatten();
        } else if self.is_pano() {
            self.wrap();
        }
    }

    fn is_pano(&self) -> bool {
        self.pic.as_ref().is_some_and(|p| p.pano.is_some())
    }

    /// The child window the 360° view draws in: the mouse goes through it to this one.
    fn make_stage(&self) -> Result<HWND, String> {
        unsafe {
            let class = w!("CascadePhotoSphere");
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(stage_proc),
                hInstance: appwin::instance(),
                lpszClassName: class,
                ..Default::default()
            };
            RegisterClassExW(&wc);
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                w!(""),
                WS_CHILD | WS_CLIPSIBLINGS,
                0,
                0,
                8,
                8,
                Some(self.hwnd),
                None,
                Some(appwin::instance()),
                None,
            )
            .map_err(|e| e.to_string())
        }
    }

    /// Draws the 360° view's next frame, over all of the window but its bar.
    fn draw_sphere(&mut self) {
        let Some(sphere) = self.sphere.as_mut() else { return };
        let mut r = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut r);
        }
        let bar = match (self.fullscreen.is_some(), &self.said) {
            (false, _) => BAR_H,
            // Room at the foot for what there's no bar to say in.
            (true, Some(_)) => 60.0,
            (true, None) => 0.0,
        };
        let bar = (bar * appwin::scale(self.hwnd)).round() as i32;
        let (w, h) = (r.right, r.bottom - bar);
        if w <= 0 || h <= 0 {
            return;
        }
        let fov = sphere.look.now.fov;
        unsafe {
            let mut at = RECT::default();
            let _ = GetClientRect(self.stage, &mut at);
            if (at.right, at.bottom) != (w, h) {
                let _ = SetWindowPos(self.stage, None, 0, 0, w, h, SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOCOPYBITS);
            }
        }
        match sphere.frame(w as u32, h as u32) {
            Ok(moving) => {
                if moving {
                    appwin::redraw(self.stage);
                }
                if sphere.look.now.fov != fov && bar > 0 {
                    // The bar says how much is in view.
                    let part = RECT { top: h, ..r };
                    unsafe {
                        let _ = InvalidateRect(Some(self.hwnd), Some(&part), false);
                    }
                }
            }
            Err(e) => {
                crate::config::log(&format!("photos: the 360 view stopped: {e}"));
                self.flatten();
            }
        }
    }

    /// A 360° photo spreads over far more than the window shows, so one
    /// that was shrunk to be shown flat is read again at its full size, on a
    /// thread (if there's memory to spare).
    fn sharpen(&self) {
        let (Some(sphere), Some(p), Some(path)) = (&self.sphere, &self.pic, self.path().cloned()) else { return };
        let big = p.full.0.max(p.full.1).min(pano::MOST);
        if big <= p.w.max(p.h) {
            return;
        }
        let k = big as f64 / p.w.max(p.h) as f64;
        // Its pixels, and as much again while they go to the card.
        let need = (p.pixels.len() as f64 * k * k * 2.0) as u64 + (1 << 30);
        if free_memory() < need {
            return;
        }
        let (maker, wraps, hwnd) = (sphere.maker(), self.wraps, self.hwnd.0 as isize);
        std::thread::spawn(move || unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let maker = maker;
            let Some(pic) = decode_to(&path, big) else { return };
            match maker.upload(pic.w, pic.h, &pic.pixels) {
                Ok(up) => {
                    *SHARP.lock().unwrap_or_else(|e| e.into_inner()) = Some((wraps, up));
                    let _ = PostMessageW(Some(HWND(hwnd as *mut _)), SHARPER, WPARAM(0), LPARAM(0));
                }
                Err(e) => {
                    crate::config::log(&format!("photos: 360 view kept at {MAX_SIDE} px, no room for {big} ({e})"))
                }
            }
        });
    }

    fn sharpened(&mut self) {
        let Some((wraps, up)) = SHARP.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
        let Some(sphere) = self.sphere.as_mut().filter(|_| wraps == self.wraps) else { return };
        if let Err(e) = sphere.sharpen(up) {
            crate::config::log(&format!("photos: the 360 view's full size: {e}"));
        }
        appwin::redraw(self.stage);
    }

    /// The 360° view's shorter side in window pixels (what a drag is measured by).
    fn short_side(&self) -> f32 {
        let (w, h) = appwin::client(self.hwnd);
        w.min(if self.fullscreen.is_some() { h } else { h - BAR_H }).max(1.0)
    }

    /// Changes how the 360° view looks, and shows it.
    fn look(&mut self, f: impl FnOnce(&mut panomath::Look)) {
        if let Some(s) = self.sphere.as_mut() {
            f(&mut s.look);
            appwin::redraw(self.stage);
        }
    }

    /// Let go of the 360° view: it glides on as fast as it was going.
    fn let_go(&mut self) {
        let now = Instant::now();
        let recent = |t: &(Instant, f32, f32)| now.duration_since(t.0).as_secs_f32() < 0.09;
        let (Some(first), Some(last)) = (self.trail.iter().find(|t| recent(t)).copied(), self.trail.last().copied())
        else {
            return;
        };
        let dt = last.0.duration_since(first.0).as_secs_f32();
        if dt > 0.005 && recent(&last) && self.motion {
            let short = self.short_side();
            self.look(|l| l.fling((last.1 - first.1) / dt, (last.2 - first.2) / dt, short));
        }
    }

    fn on_button(&self, x: f32, y: f32) -> bool {
        self.button.is_some_and(|(bx, by, bw, bh)| x >= bx && x < bx + bw && y >= by && y < by + bh)
    }

    /// How big the picture is drawn (window pixels per picture pixel).
    fn scale(&self, w: f32, h: f32) -> f32 {
        let Some(p) = &self.pic else { return 1.0 };
        let (pw, ph) = if self.turns % 2 == 1 { (p.h as f32, p.w as f32) } else { (p.w as f32, p.h as f32) };
        // Shrunk to fit, never blown up past 100% when fitting.
        let fit = (w / pw).min((h - BAR_H) / ph).min(1.0);
        let k = appwin::scale(self.hwnd);
        // 100% is one picture pixel per screen pixel.
        let real = |z: f32| z / k;
        self.zoom.map_or(fit, real)
    }

    fn zoom_at(&mut self, factor: f32, cx: f32, cy: f32) {
        if self.pic.is_none() {
            return;
        }
        let (w, h) = appwin::client(self.hwnd);
        let k = appwin::scale(self.hwnd);
        let old = self.scale(w, h);
        let new = (old * factor).clamp(0.02, 40.0);
        // Keep the point under the pointer where it is.
        let (mx, my) = (w / 2.0 + self.pan.0, (h - BAR_H) / 2.0 + self.pan.1);
        let r = new / old;
        self.pan.0 += (cx - mx) * (1.0 - r);
        self.pan.1 += (cy - my) * (1.0 - r);
        self.zoom = Some(new * k);
        appwin::redraw(self.hwnd);
    }

    fn step(&mut self, by: isize) {
        let n = self.files.len() as isize;
        if n > 0 {
            self.forward = by > 0;
            let to = (self.at as isize + by).rem_euclid(n) as usize;
            if n == 1 {
                self.show(to);
            } else {
                self.slide_to(to, by > 0);
            }
        }
    }

    fn delete(&mut self) {
        let Some(path) = self.path().cloned() else { return };
        self.deletes.delete(self.hwnd, &[path.to_string_lossy().into_owned()], DELETED);
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        self.say(format!("{name} moved to the Recycle Bin    Ctrl+Z brings it back"));
        // On to the next, the way they were being gone through.
        let next = after(self.at, self.files.len(), self.forward);
        self.files.remove(self.at);
        let Some((at, forward)) = next else {
            unsafe {
                let _ = DestroyWindow(self.hwnd);
            }
            return;
        };
        self.slide_to(if forward { at - 1 } else { at }, forward);
    }

    /// Says `text` in the bar for a while.
    fn say(&mut self, text: String) {
        self.said = Some((text, Instant::now()));
        unsafe {
            SetTimer(Some(self.hwnd), SAID, SAY, None);
        }
        self.draw_sphere();
        appwin::redraw(self.hwnd);
    }

    /// Ctrl+Z: the last one deleted comes back, and is shown.
    fn undo(&mut self) {
        match self.deletes.undo(self.hwnd, RESTORED) {
            Undo::Started => self.say("Bringing it back\u{2026}".into()),
            Undo::Nothing => self.say("Nothing to undo".into()),
        }
    }

    fn deleted(&mut self) {
        if self.deletes.gone(self.hwnd, RESTORED) == After::ForGood {
            self.say("Deleted for good: the Recycle Bin couldn't take it".into());
        }
    }

    fn restored(&mut self, back: Back) {
        let Some(path) = back.files.first().map(PathBuf::from) else {
            self.say("Couldn't bring it back: it's no longer in the Recycle Bin, or its name is taken".into());
            return;
        };
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        self.say(format!("{name} is back"));
        // Its place among the others, as the folder has them now.
        let cur = self.path().cloned();
        self.files = siblings(&path);
        let place = |p: &Path| self.files.iter().position(|f| f == p);
        let (at, was) = (place(&path).unwrap_or(0), cur.and_then(|c| place(&c)));
        self.at = was.unwrap_or(at);
        self.slide_to(at, was.is_none_or(|w| at > w));
    }

    fn copy(&self) {
        let Some(p) = &self.pic else { return };
        // Straight alpha, as the clipboard's pictures are.
        let px: Vec<u32> = p
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| {
                let a = c[3] as u32;
                let un = |v: u8| (v as u32 * 255 + a / 2).checked_div(a).unwrap_or(0).min(255);
                (a << 24) | (un(c[2]) << 16) | (un(c[1]) << 8) | un(c[0])
            })
            .collect();
        unsafe {
            crate::snip::copy_image(Some(self.hwnd), &px, p.w as i32, p.h as i32);
        }
    }

    /// Opens the picture (turned as it's shown) in the editor: pen,
    /// highlighter, eraser, crop and turning; Save writes over the file.
    fn edit(&self) {
        let (Some(p), Some(path)) = (&self.pic, self.path()) else { return };
        if p.full.0.max(p.full.1) > MAX_SIDE {
            crate::winset::tell("This picture is too big to edit here without shrinking it.".into());
            return;
        }
        let straight: Vec<u32> = p
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| {
                let a = c[3] as u32;
                let un = |v: u8| (v as u32 * 255 + a / 2).checked_div(a).unwrap_or(0).min(255);
                (a << 24) | (un(c[2]) << 16) | (un(c[1]) << 8) | un(c[0])
            })
            .collect();
        let (w, h) = (p.w as usize, p.h as usize);
        let (mut px, mut nw, mut nh) = (straight, w, h);
        for _ in 0..self.turns % 4 {
            // A quarter clockwise: (x, y) goes to (h - 1 - y, x).
            let mut out = vec![0u32; nw * nh];
            for y in 0..nh {
                for x in 0..nw {
                    out[x * nh + (nh - 1 - y)] = px[y * nw + x];
                }
            }
            px = out;
            std::mem::swap(&mut nw, &mut nh);
        }
        crate::snipedit::open_photo(px, nw as i32, nh as i32, path.clone());
    }

    /// The file was written (by the editor, or another program): show it again.
    fn reload_if_changed(&mut self) {
        let Some(path) = self.path().cloned() else { return };
        let now = std::fs::metadata(&path).ok().and_then(|m| m.modified().ok());
        if now.is_some() && now != self.modified {
            let at = self.at;
            self.show(at);
        }
    }

    fn toggle_fullscreen(&mut self) {
        unsafe {
            match self.fullscreen.take() {
                Some((style, r)) => {
                    SetWindowLongW(self.hwnd, GWL_STYLE, style.0 as i32);
                    let _ = SetWindowPos(
                        self.hwnd,
                        Some(HWND_NOTOPMOST),
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        SWP_FRAMECHANGED,
                    );
                }
                None => {
                    let style = WINDOW_STYLE(GetWindowLongW(self.hwnd, GWL_STYLE) as u32);
                    let mut r = RECT::default();
                    let _ = GetWindowRect(self.hwnd, &mut r);
                    self.fullscreen = Some((style, r));
                    let mut mi =
                        MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
                    let _ = GetMonitorInfoW(MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST), &mut mi);
                    let m = mi.rcMonitor;
                    SetWindowLongW(self.hwnd, GWL_STYLE, (WS_POPUP | WS_VISIBLE | WS_CLIPCHILDREN).0 as i32);
                    let _ = SetWindowPos(
                        self.hwnd,
                        Some(HWND_TOP),
                        m.left,
                        m.top,
                        m.right - m.left,
                        m.bottom - m.top,
                        SWP_FRAMECHANGED,
                    );
                }
            }
        }
        self.zoom = None;
        self.pan = (0.0, 0.0);
        self.draw_sphere();
    }

    /// Saves the picture turned as it's shown (re-encoded in its own format).
    fn save_rotation(&mut self) {
        let Some(path) = self.path().cloned() else { return };
        let turns = self.turns % 4;
        if turns == 0 {
            return;
        }
        let ok = unsafe { save_rotated(&path, turns).is_some() };
        crate::config::log(&format!("photos: saved {} turned {turns}: {ok}", path.display()));
        if ok {
            let at = self.at;
            self.show(at);
        } else {
            crate::winset::tell("Windows couldn't save the picture turned (its format may not be writable).".into());
        }
    }

    fn menu(&mut self) {
        use crate::menu::{item, show, Entry, Place};
        let Some(path) = self.path().cloned() else { return };
        let p = path.to_string_lossy().into_owned();
        let mut entries = vec![
            item(1, "Open with\u{2026}"),
            item(2, "Show in Files"),
            Entry::Separator,
            item(11, "Edit\u{2026}"),
            item(3, "Rotate left"),
            item(4, "Rotate right"),
            item(5, "Save rotation"),
            Entry::Separator,
            item(6, "Copy"),
            item(7, "Copy path"),
            item(8, "Set as wallpaper"),
            Entry::Separator,
            item(9, "Delete"),
            item(10, "Properties"),
        ];
        if self.is_pano() {
            entries.insert(0, crate::menu::check(12, "View in 360\u{b0}", self.sphere.is_some()));
            entries.insert(1, Entry::Separator);
        }
        match show(self.hwnd, entries, Place::Cursor) {
            // Without Explorer, Cascade's own list (Windows' box lands in a corner).
            1 if crate::openwith::wanted() => crate::openwith::pick(Some(self.hwnd), &p),
            // Windows' "How do you want to open this file?" list, through the
            // shell's own entry point (the "openas" verb does nothing from here).
            1 => {
                let ok = crate::shell::launch("rundll32.exe", &format!("shell32.dll,OpenAs_RunDLL {p}"), false);
                crate::config::log(&format!("photos: open with {p}: {ok}"));
            }
            11 => self.edit(),
            12 => self.toggle_sphere(),
            2 => {
                let dir = path.parent().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
                appwin::launch(&["--files", &dir]);
            }
            3 => self.turns = (self.turns + 3) % 4,
            4 => self.turns = (self.turns + 1) % 4,
            5 => self.save_rotation(),
            6 => self.copy(),
            7 => crate::shell::copy_text(&p),
            8 => {
                crate::wallpaper::set_picture(&path);
            }
            9 => self.delete(),
            10 => unsafe {
                let _ = windows::Win32::UI::Shell::SHObjectProperties(
                    Some(self.hwnd),
                    windows::Win32::UI::Shell::SHOP_FILEPATH,
                    &HSTRING::from(p.as_str()),
                    windows::core::PCWSTR::null(),
                );
            },
            _ => {}
        }
        appwin::redraw(self.hwnd);
        // What it had to draw while the menu was up.
        if !self.stage.is_invalid() {
            appwin::redraw(self.stage);
        }
    }

    fn paint(&mut self) {
        let Some(mut gfx) = self.gfx.take() else { return };
        let hwnd = self.hwnd;
        let mut button = None;
        appwin::paint_dirty(hwnd, &mut gfx, |p, f, w, h| {
            let st = crate::theme::app();
            let full = self.fullscreen.is_some();
            // Full screen, the picture on black; otherwise on the window's
            // backdrop (Mica, or the plain colour), as Photos has it.
            if full {
                p.rrect(0.0, 0.0, w, h, 0.0, Color(0.0, 0.0, 0.0, 1.0));
            }
            let area_h = if full { h } else { h - BAR_H };
            match (&self.old, self.shown()) {
                // The 360° view's own window covers it.
                _ if self.sphere.is_some() => {}
                // Not read yet: the last one stays until it is.
                (Some(old), None) => old.draw(p, w, area_h),
                (Some(old), Some(new)) => {
                    // Both as they're drawn, once: shrinking them again for
                    // every frame would be too slow for a big screen.
                    let k = p.scale();
                    let (pw, ph) = ((w * k).round().max(1.0) as u32, (area_h * k).round().max(1.0) as u32);
                    let key = (pw, ph, new.scale, new.pan, new.turns);
                    if self.flat.as_ref().is_none_or(|f| f.0 != key) {
                        let flat = |s: &Shown| p.snapshot(pw, ph, |p| s.draw(p, w, area_h));
                        self.flat = flat(old).zip(flat(&new)).map(|(a, b)| (key, a, b));
                    }
                    let (a, b) = self.slide.places();
                    p.clip(0.0, 0.0, w, area_h);
                    match &self.flat {
                        Some((_, fa, fb)) => {
                            p.image_px(fa, a * (w + BETWEEN), 0.0, 1.0);
                            p.image_px(fb, b * (w + BETWEEN), 0.0, 1.0);
                        }
                        None => new.draw(p, w, area_h),
                    }
                    p.unclip();
                }
                (None, Some(new)) => new.draw(p, w, area_h),
                (None, None) => {
                    let msg =
                        if self.failed { "Windows can't read this picture (a codec may be missing)." } else { "" };
                    p.text(msg, &f.body, 0.0, area_h / 2.0 - 10.0, w, 20.0, Align::Center, st.ink(0.6));
                }
            }
            let said = self.said.as_ref().filter(|s| s.1.elapsed().as_millis() < SAY as u128).map(|s| s.0.clone());
            if full {
                // No bar to say it in: on a plate of its own, at the foot.
                if let Some(s) = &said {
                    let tw = p.measure(s, &f.small).min(w - 64.0) + 32.0;
                    let x = (w - tw) / 2.0;
                    p.rrect(x, h - 52.0, tw, 34.0, 8.0, st.popup);
                    p.text(s, &f.small, x + 16.0, h - 52.0, tw - 28.0, 34.0, Align::Left, st.ink(0.95));
                }
                return;
            }
            // The bar: name, size, where in the folder, zoom.
            p.rrect(0.0, h - BAR_H, w, BAR_H, 0.0, st.sunken);
            p.line(0.0, h - BAR_H, w, h - BAR_H, st.line(), 1.0);
            let name =
                self.path().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let dims = self.pic.as_ref().map(|p| format!("{} \u{d7} {}", p.full.0, p.full.1)).unwrap_or_default();
            let zoom = match (&self.sphere, &self.pic) {
                // How much is in view, up and down (or across, if the window's taller).
                (Some(s), _) => format!("{:.0}\u{b0} in view", s.look.now.fov.to_degrees()),
                (None, Some(_)) => format!("{:.0}%", self.scale(w, h) * appwin::scale(self.hwnd) * 100.0),
                (None, None) => String::new(),
            };
            let (info, ink) = match said {
                Some(s) => (s, 0.95),
                None => (format!("{name}    {dims}    {}    {} of {}", size_text(self.bytes), self.at + 1, self.files.len()), 0.7),
            };
            let mut right = w - 106.0;
            if self.sphere.is_some() || self.pic.as_ref().is_some_and(|p| p.sure) {
                let (icon, label) =
                    if self.sphere.is_some() { (0xE8B9, "Flat picture") } else { (0xE774, "View in 360\u{b0}") };
                let (bw, bh) = ((p.measure(label, &f.small) + 44.0).ceil(), 24.0);
                let (bx, by) = (w - 106.0 - bw, h - BAR_H + (BAR_H - bh) / 2.0);
                let held = self.hot && self.drag.is_none() && unsafe { GetKeyState(VK_LBUTTON.0 as i32) } < 0;
                let r = st.r(bh, 12.0);
                let ink = if self.sphere.is_some() {
                    st.plate(p, bx, by, bw, bh, r, self.hot, held);
                    st.ink(0.9)
                } else {
                    st.accent_plate(p, bx, by, bw, bh, r, self.hot, held);
                    st.on_accent
                };
                p.glyph_at(icon, bx + 18.0, by + bh / 2.0, 13.0, ink);
                p.text(label, &f.small, bx + 30.0, by, bw - 34.0, bh, Align::Left, ink);
                button = Some((bx, by, bw, bh));
                right = bx - 12.0;
            }
            p.text(&info, &f.small, 14.0, h - BAR_H, (right - 14.0).max(0.0), BAR_H, Align::Left, st.ink(ink));
            p.text(&zoom, &f.small, w - 100.0, h - BAR_H, 86.0, BAR_H, Align::Right, st.ink(0.7));
        });
        self.button = button;
        self.gfx = Some(gfx);
    }
}

unsafe fn save_rotated(path: &Path, turns: u8) -> Option<()> {
    let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
    let dec = wic
        .CreateDecoderFromFilename(&HSTRING::from(path.as_os_str()), None, GENERIC_READ, WICDecodeMetadataCacheOnLoad)
        .ok()?;
    let format = dec.GetContainerFormat().ok()?;
    let frame = dec.GetFrame(0).ok()?;
    let rot = wic.CreateBitmapFlipRotator().ok()?;
    let t = match turns {
        1 => WICBitmapTransformRotate90,
        2 => WICBitmapTransformRotate180,
        _ => WICBitmapTransformRotate270,
    };
    rot.Initialize(&frame, t).ok()?;
    // Into memory first: the file is still open for reading.
    let bmp = wic.CreateBitmapFromSource(&rot, WICBitmapCacheOnLoad).ok()?;
    drop(frame);
    drop(dec);
    let tmp = path.with_extension("cascade-tmp");
    let stream = wic.CreateStream().ok()?;
    stream.InitializeFromFilename(&HSTRING::from(tmp.as_os_str()), GENERIC_WRITE.0).ok()?;
    let enc = wic.CreateEncoder(&format, std::ptr::null()).ok()?;
    enc.Initialize(&stream, WICBitmapEncoderNoCache).ok()?;
    let mut fe = None;
    enc.CreateNewFrame(&mut fe, std::ptr::null_mut()).ok()?;
    let fe = fe?;
    fe.Initialize(None).ok()?;
    let (mut w, mut h) = (0u32, 0u32);
    bmp.GetSize(&mut w, &mut h).ok()?;
    fe.SetSize(w, h).ok()?;
    let mut pf = GUID_WICPixelFormat32bppBGRA;
    bmp.GetPixelFormat().map(|f| pf = f).ok();
    fe.SetPixelFormat(&mut pf).ok()?;
    fe.WriteSource(&bmp, std::ptr::null()).ok()?;
    fe.Commit().ok()?;
    enc.Commit().ok()?;
    drop(stream);
    std::fs::rename(&tmp, path).ok()
}

/// Memory free now, in bytes.
fn free_memory() -> u64 {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut m = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    match unsafe { GlobalMemoryStatusEx(&mut m) } {
        Ok(()) => m.ullAvailPhys,
        Err(_) => 0,
    }
}

unsafe extern "system" fn stage_proc(hwnd: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        // The mouse is the viewer's.
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let _ = ValidateRect(Some(hwnd), None);
            with(|s| s.draw_sphere());
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, m, wp, lp),
    }
}

unsafe extern "system" fn proc(hwnd: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    appwin::style_message(hwnd, m, wp, lp);
    match m {
        WM_PAINT => {
            if with(|s| s.paint()).is_none() {
                return DefWindowProcW(hwnd, m, wp, lp);
            }
            return LRESULT(0);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_SIZE => {
            appwin::redraw(hwnd);
            with(|s| s.draw_sphere());
        }
        WM_TIMER if wp.0 == SLIDE => {
            with(|s| s.slid());
        }
        WM_TIMER if wp.0 == SAID => {
            with(|s| {
                s.said = None;
                let _ = KillTimer(Some(hwnd), SAID);
                appwin::redraw(hwnd);
                s.draw_sphere();
            });
        }
        LOADED => {
            with(|s| s.decoded());
        }
        SHARPER => {
            with(|s| s.sharpened());
        }
        DELETED => {
            with(|s| s.deleted());
        }
        RESTORED => {
            let back = Box::from_raw(lp.0 as *mut Back);
            with(|s| s.restored(*back));
        }
        WM_MOUSEWHEEL => {
            let delta = ((wp.0 >> 16) & 0xFFFF) as i16 as f32 / 120.0;
            let mut p = POINT { x: (lp.0 & 0xFFFF) as i16 as i32, y: ((lp.0 >> 16) & 0xFFFF) as i16 as i32 };
            let _ = ScreenToClient(hwnd, &mut p);
            let k = appwin::scale(hwnd);
            with(|s| {
                if s.sphere.is_some() {
                    s.look(|l| l.zoom(1.15f32.powf(delta)));
                } else {
                    s.zoom_at(1.2f32.powf(delta), p.x as f32 / k, p.y as f32 / k);
                }
            });
        }
        WM_LBUTTONDOWN => {
            let (x, y) = appwin::mouse(hwnd, lp);
            with(|s| {
                if s.on_button(x, y) {
                    appwin::redraw(hwnd);
                    return;
                }
                s.drag = Some((x, y, s.pan));
                s.trail = vec![(Instant::now(), x, y)];
                // Caught while it was still turning.
                if s.sphere.is_some() {
                    s.look(|l| l.drag(0.0, 0.0, 1.0));
                }
                SetCapture(hwnd);
            });
        }
        WM_MOUSEMOVE => {
            let (x, y) = appwin::mouse(hwnd, lp);
            with(|s| {
                if let Some((sx, sy, (px, py))) = s.drag {
                    if s.sphere.is_some() {
                        let (_, lx, ly) = s.trail.last().copied().unwrap_or((Instant::now(), x, y));
                        let short = s.short_side();
                        s.look(|l| l.drag(x - lx, y - ly, short));
                        if s.trail.len() >= 32 {
                            s.trail.remove(0);
                        }
                        s.trail.push((Instant::now(), x, y));
                        return;
                    }
                    s.pan = (px + x - sx, py + y - sy);
                    appwin::redraw(hwnd);
                } else if s.on_button(x, y) != s.hot {
                    s.hot = !s.hot;
                    appwin::redraw(hwnd);
                }
            });
            let mut t = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            let _ = TrackMouseEvent(&mut t);
        }
        0x02A3 => {
            // WM_MOUSELEAVE
            with(|s| {
                if std::mem::take(&mut s.hot) {
                    appwin::redraw(hwnd);
                }
            });
        }
        WM_LBUTTONUP => {
            let (x, y) = appwin::mouse(hwnd, lp);
            with(|s| {
                if s.drag.take().is_some() {
                    if s.sphere.is_some() {
                        s.let_go();
                    }
                } else if s.hot && s.on_button(x, y) {
                    s.toggle_sphere();
                }
            });
            let _ = ReleaseCapture();
        }
        WM_LBUTTONDBLCLK => {
            let (x, y) = appwin::mouse(hwnd, lp);
            with(|s| {
                if s.on_button(x, y) {
                    // Two quick clicks on the button: the second one's release acts.
                } else if s.sphere.is_some() {
                    s.look(|l| l.reset());
                } else if s.zoom.is_some() {
                    s.zoom = None;
                    s.pan = (0.0, 0.0);
                } else {
                    let (w, h) = appwin::client(hwnd);
                    let k = appwin::scale(hwnd);
                    let factor = 1.0 / (s.scale(w, h) * k);
                    s.zoom_at(factor, x, y);
                }
                appwin::redraw(hwnd);
            });
        }
        WM_RBUTTONUP => {
            with(|s| s.menu());
        }
        WM_ACTIVATE if wp.0 & 0xFFFF != 0 => {
            with(|s| s.reload_if_changed());
        }
        WM_XBUTTONUP => {
            let back = (wp.0 >> 16) & 0xFFFF == 1;
            with(|s| s.step(if back { -1 } else { 1 }));
        }
        WM_KEYDOWN => {
            let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
            let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
            let (w, h) = appwin::client(hwnd);
            with(|s| match VIRTUAL_KEY(wp.0 as u16) {
                // In 360° the arrows look around, and the picture stays as it is.
                VK_LEFT if s.sphere.is_some() => s.look(|l| l.nudge(-0.12, 0.0)),
                VK_RIGHT if s.sphere.is_some() => s.look(|l| l.nudge(0.12, 0.0)),
                VK_UP if s.sphere.is_some() => s.look(|l| l.nudge(0.0, 0.12)),
                VK_DOWN if s.sphere.is_some() => s.look(|l| l.nudge(0.0, -0.12)),
                VK_ADD | VK_OEM_PLUS if s.sphere.is_some() => s.look(|l| l.zoom(1.25)),
                VK_SUBTRACT | VK_OEM_MINUS if s.sphere.is_some() => s.look(|l| l.zoom(0.8)),
                k if k.0 == b'0' as u16 && s.sphere.is_some() => s.look(|l| l.reset()),
                k if matches!(k.0, 0x31 | 0x52) && s.sphere.is_some() => {}
                k if k.0 == b'3' as u16 => s.toggle_sphere(),
                VK_LEFT | VK_PRIOR => s.step(-1),
                VK_RIGHT | VK_NEXT | VK_SPACE => s.step(1),
                VK_HOME if s.at > 0 => s.slide_to(0, false),
                VK_END => {
                    let last = s.files.len().saturating_sub(1);
                    if s.at < last {
                        s.slide_to(last, true);
                    }
                }
                VK_DELETE => s.delete(),
                VK_F11 => s.toggle_fullscreen(),
                VK_ESCAPE => {
                    if s.fullscreen.is_some() {
                        s.toggle_fullscreen();
                    } else if s.sphere.is_some() {
                        s.flatten();
                    } else {
                        let _ = DestroyWindow(hwnd);
                    }
                }
                VK_ADD | VK_OEM_PLUS => s.zoom_at(1.25, w / 2.0, (h - BAR_H) / 2.0),
                VK_SUBTRACT | VK_OEM_MINUS => s.zoom_at(0.8, w / 2.0, (h - BAR_H) / 2.0),
                k if k.0 == b'0' as u16 => {
                    s.zoom = None;
                    s.pan = (0.0, 0.0);
                }
                k if k.0 == b'1' as u16 => {
                    s.zoom = Some(1.0);
                    s.pan = (0.0, 0.0);
                }
                k if k.0 == b'E' as u16 => s.edit(),
                k if k.0 == b'R' as u16 => s.turns = (s.turns + if shift { 3 } else { 1 }) % 4,
                k if k.0 == b'F' as u16 => s.toggle_fullscreen(),
                k if k.0 == b'C' as u16 && ctrl => s.copy(),
                k if k.0 == b'Z' as u16 && ctrl => s.undo(),
                _ => {}
            });
            appwin::redraw(hwnd);
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, m, wp, lp)
}

/// `cascade.exe --view <picture>`.
pub fn run(path: Option<String>) {
    appwin::init();
    appwin::follow_style();
    if path.and_then(|p| open(PathBuf::from(p))).is_some() {
        appwin::run();
    }
}

/// Makes the viewer's window, showing `path`.
fn open(path: PathBuf) -> Option<HWND> {
    let gfx = Gfx::new().ok()?;
    let hwnd = appwin::create(w!("CascadePhotos"), "Photos", 1100, 760, Some(proc))?;
    appwin::identity(hwnd, "Cascade.Photos");
    unsafe {
        // The window never draws over the 360° view's.
        SetWindowLongW(hwnd, GWL_STYLE, GetWindowLongW(hwnd, GWL_STYLE) | WS_CLIPCHILDREN.0 as i32);
    }
    let files = siblings(&path);
    let at = files.iter().position(|p| *p == path).unwrap_or(0);
    STATE.with(|s| {
        *s.borrow_mut() = Some(State {
            hwnd,
            gfx: Some(gfx),
            files,
            at,
            pic: None,
            bmp: None,
            failed: false,
            zoom: None,
            pan: (0.0, 0.0),
            turns: 0,
            drag: None,
            fullscreen: None,
            bytes: 0,
            generation: 0,
            motion: crate::config::Config::load().animations && crate::snapanim::windows_animates(),
            slide: Slide::default(),
            old: None,
            flat: None,
            moved: Instant::now(),
            forward: true,
            deletes: Deletes::default(),
            said: None,
            modified: None,
            sphere: None,
            stage: HWND::default(),
            wraps: 0,
            trail: Vec::new(),
            button: None,
            hot: false,
        })
    });
    with(|s| s.show(at));
    Some(hwnd)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// A plain 24-bit BMP, `w` x `h` (`w` a multiple of 4).
    fn bmp(path: &Path, w: u32, h: u32, colour: impl Fn(u32, u32) -> [u8; 3]) {
        let mut f = Vec::new();
        f.extend_from_slice(b"BM");
        for v in [54 + w * h * 3, 0, 54, 40, w, h, 1 | (24 << 16), 0, w * h * 3, 0, 0, 0, 0] {
            f.extend_from_slice(&v.to_le_bytes());
        }
        for y in (0..h).rev() {
            for x in 0..w {
                f.extend_from_slice(&colour(x, y));
            }
        }
        std::fs::write(path, f).unwrap();
    }

    /// Runs the window's messages until `done` (or it's taken far too long).
    fn pump(mut done: impl FnMut(&mut State) -> bool) -> bool {
        let until = Instant::now() + Duration::from_secs(20);
        let mut m = MSG::default();
        while Instant::now() < until {
            unsafe {
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&m);
                }
            }
            if with(&mut done) == Some(true) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    #[test]
    fn a_360_photo_opens_as_a_sphere() {
        // (Its window would cover those of the tests that read the screen.)
        let _alone = crate::apps::playback::tests::alone();
        appwin::init();
        let dir = std::env::temp_dir().join(format!("cascade-pano-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (ball, flat, two) = (dir.join("a.bmp"), dir.join("b.bmp"), dir.join("c.bmp"));
        bmp(&ball, 2048, 1024, |x, y| [(x.abs_diff(1024) / 8) as u8, (y / 5) as u8, 90]);
        bmp(&flat, 640, 480, |_, _| [40, 90, 200]);
        // The right shape, but its ends don't meet: only the menu has it.
        bmp(&two, 2048, 1024, |x, y| [(x / 8) as u8, (x / 9) as u8, (y / 5) as u8]);
        let hwnd = open(ball).unwrap();
        let key = |k: u16| unsafe {
            SendMessageW(hwnd, WM_KEYDOWN, Some(WPARAM(k as usize)), Some(LPARAM(0)));
        };
        let mouse = |m: u32, x: i32, y: i32| unsafe {
            SendMessageW(hwnd, m, Some(WPARAM(0)), Some(LPARAM(((y << 16) | x) as isize)));
        };
        assert!(pump(|s| s.is_pano() && s.button.is_some()), "no 360 button");
        assert_eq!(with(|s| s.sphere.is_some()), Some(false), "it opens flat");
        // The button wraps it round.
        let k = appwin::scale(hwnd);
        let (bx, by) = with(|s| s.button.map(|(x, y, w, h)| (((x + w / 2.0) * k) as i32, ((y + h / 2.0) * k) as i32)))
            .flatten()
            .unwrap();
        mouse(WM_MOUSEMOVE, bx, by);
        mouse(WM_LBUTTONDOWN, bx, by);
        mouse(WM_LBUTTONUP, bx, by);
        assert_eq!(with(|s| s.sphere.is_some()), Some(true), "the button does nothing");
        // Dragging left looks right; the wheel zooms.
        mouse(WM_MOUSEMOVE, 300, 200);
        mouse(WM_LBUTTONDOWN, 300, 200);
        mouse(WM_MOUSEMOVE, 200, 200);
        let yaw = with(|s| s.sphere.as_ref().map(|b| b.look.now.yaw)).flatten().unwrap();
        assert!(yaw > 0.05, "{yaw}");
        mouse(WM_LBUTTONUP, 200, 200);
        unsafe {
            SendMessageW(hwnd, WM_MOUSEWHEEL, Some(WPARAM(120 << 16)), Some(LPARAM(0)));
        }
        assert!(pump(|s| s.sphere.as_ref().is_some_and(|b| b.look.now.fov < panomath::FOV * 0.9)), "no zoom");
        // Fullscreen and back, still wrapped; then the menu key's way out and in.
        key(VK_F11.0);
        key(VK_F11.0);
        assert_eq!(with(|s| s.sphere.is_some()), Some(true));
        key(b'3' as u16);
        assert_eq!(with(|s| s.sphere.is_none() && s.stage.is_invalid()), Some(true));
        key(b'3' as u16);
        assert_eq!(with(|s| s.sphere.is_some()), Some(true));
        // An ordinary picture next to it is shown flat, with no button.
        key(VK_NEXT.0);
        assert!(pump(|s| s.pic.as_ref().is_some_and(|p| p.w == 640) && s.sphere.is_none() && s.button.is_none()));
        key(b'3' as u16);
        assert_eq!(with(|s| s.sphere.is_some()), Some(false));
        key(VK_NEXT.0);
        assert!(pump(|s| s.is_pano()));
        assert_eq!(with(|s| s.pic.as_ref().map(|p| p.sure)).flatten(), Some(false));
        // Esc leaves the 360 view before it closes the window.
        key(VK_NEXT.0);
        assert!(pump(|s| s.pic.as_ref().is_some_and(|p| p.sure)));
        key(b'3' as u16);
        key(VK_ESCAPE.0);
        assert_eq!(with(|s| s.sphere.is_some()), Some(false));
        assert!(unsafe { IsWindow(Some(hwnd)) }.as_bool());
        key(VK_ESCAPE.0);
        assert!(!unsafe { IsWindow(Some(hwnd)) }.as_bool());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
