//! Pictures in and out with Windows' own imaging (WIC): load any picture
//! Windows can open (turned the way the camera meant), resize, turn, and
//! save as PNG, JPEG, BMP, TIFF or GIF. Also pictures to and from the clipboard.

use std::path::Path;

use windows::core::HSTRING;
use windows::Win32::Foundation::GENERIC_READ;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::StructuredStorage::{IPropertyBag2, PROPBAG2};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Variant::VARIANT;

/// A picture: BGRA, 4 bytes a pixel, not premultiplied.
#[derive(Clone)]
pub struct Img {
    pub w: u32,
    pub h: u32,
    pub px: Vec<u8>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fmt {
    Png,
    Jpeg,
    Bmp,
    Tiff,
    Gif,
}

impl Fmt {
    pub fn ext(self) -> &'static str {
        match self {
            Fmt::Png => "png",
            Fmt::Jpeg => "jpg",
            Fmt::Bmp => "bmp",
            Fmt::Tiff => "tif",
            Fmt::Gif => "gif",
        }
    }

    pub fn from_ext(ext: &str) -> Option<Fmt> {
        Some(match ext.to_ascii_lowercase().as_str() {
            "png" => Fmt::Png,
            "jpg" | "jpeg" | "jpe" | "jfif" => Fmt::Jpeg,
            "bmp" => Fmt::Bmp,
            "tif" | "tiff" => Fmt::Tiff,
            "gif" => Fmt::Gif,
            _ => return None,
        })
    }

    fn container(self) -> windows::core::GUID {
        match self {
            Fmt::Png => GUID_ContainerFormatPng,
            Fmt::Jpeg => GUID_ContainerFormatJpeg,
            Fmt::Bmp => GUID_ContainerFormatBmp,
            Fmt::Tiff => GUID_ContainerFormatTiff,
            Fmt::Gif => GUID_ContainerFormatGif,
        }
    }

    /// Whether it keeps see-through parts.
    fn alpha(self) -> bool {
        matches!(self, Fmt::Png | Fmt::Tiff | Fmt::Gif)
    }
}

/// The picture formats the tools take (what WIC opens with Windows' codecs).
pub const PICTURES: &[&str] = &[
    "png", "jpg", "jpeg", "jpe", "jfif", "bmp", "gif", "tif", "tiff", "webp", "heic", "heif", "ico", "jxr", "wdp",
    "avif", "dds",
];

fn factory() -> Result<IWICImagingFactory, String> {
    unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).map_err(|e| e.message()) }
}

fn pixels(f: &IWICImagingFactory, src: &IWICBitmapSource) -> Result<Img, String> {
    unsafe {
        let conv = f.CreateFormatConverter().map_err(|e| e.message())?;
        conv.Initialize(
            src,
            &GUID_WICPixelFormat32bppBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )
        .map_err(|e| e.message())?;
        let (mut w, mut h) = (0, 0);
        conv.GetSize(&mut w, &mut h).map_err(|e| e.message())?;
        let mut px = vec![0u8; w as usize * h as usize * 4];
        conv.CopyPixels(std::ptr::null(), w * 4, &mut px).map_err(|e| e.message())?;
        Ok(Img { w, h, px })
    }
}

/// The EXIF orientation of a frame (1 is upright), where it has one.
fn orientation(frame: &IWICBitmapFrameDecode) -> u16 {
    unsafe {
        let Ok(q) = frame.GetMetadataQueryReader() else { return 1 };
        for name in ["/app1/ifd/{ushort=274}", "/ifd/{ushort=274}"] {
            let mut v = windows::Win32::System::Com::StructuredStorage::PROPVARIANT::default();
            if q.GetMetadataByName(&HSTRING::from(name), &mut v).is_ok() {
                if let Ok(n) = u16::try_from(&v) {
                    return n;
                }
            }
        }
        1
    }
}

/// Opens a picture (its first frame), turned upright.
pub fn load(path: &Path) -> Result<Img, String> {
    let f = factory()?;
    unsafe {
        let dec = f
            .CreateDecoderFromFilename(
                &HSTRING::from(path.as_os_str()),
                None,
                GENERIC_READ,
                WICDecodeMetadataCacheOnDemand,
            )
            .map_err(|_| "Windows can't open this kind of picture".to_string())?;
        let frame = dec.GetFrame(0).map_err(|e| e.message())?;
        let img = pixels(&f, &frame.cast().map_err(|e| e.message())?)?;
        Ok(match orientation(&frame) {
            2 => flip(&img, true),
            3 => rotate(&img, 180),
            4 => flip(&img, false),
            5 => rotate(&flip(&img, true), 270),
            6 => rotate(&img, 90),
            7 => rotate(&flip(&img, true), 90),
            8 => rotate(&img, 270),
            _ => img,
        })
    }
}

use windows::core::Interface;

/// `img` scaled to `w` x `h` (high-quality cubic).
pub fn resize(img: &Img, w: u32, h: u32) -> Result<Img, String> {
    if (w, h) == (img.w, img.h) {
        return Ok(img.clone());
    }
    let f = factory()?;
    unsafe {
        let src = f
            .CreateBitmapFromMemory(img.w, img.h, &GUID_WICPixelFormat32bppBGRA, img.w * 4, &img.px)
            .map_err(|e| e.message())?;
        let scaler = f.CreateBitmapScaler().map_err(|e| e.message())?;
        // Fant is gentler for big reductions; cubic for the rest.
        let mode =
            if w * 2 < img.w { WICBitmapInterpolationModeFant } else { WICBitmapInterpolationModeHighQualityCubic };
        scaler.Initialize(&src, w.max(1), h.max(1), mode).map_err(|e| e.message())?;
        pixels(&f, &scaler.cast().map_err(|e| e.message())?)
    }
}

/// Turned clockwise by 90, 180 or 270 degrees.
pub fn rotate(img: &Img, degrees: u32) -> Img {
    let (w, h) = (img.w as usize, img.h as usize);
    let (nw, nh) = if degrees % 180 == 90 { (h, w) } else { (w, h) };
    let mut px = vec![0u8; img.px.len()];
    for y in 0..h {
        for x in 0..w {
            let (nx, ny) = match degrees % 360 {
                90 => (h - 1 - y, x),
                180 => (w - 1 - x, h - 1 - y),
                270 => (y, w - 1 - x),
                _ => (x, y),
            };
            let (s, d) = ((y * w + x) * 4, (ny * nw + nx) * 4);
            px[d..d + 4].copy_from_slice(&img.px[s..s + 4]);
        }
    }
    Img { w: nw as u32, h: nh as u32, px }
}

/// Mirrored left to right (`horizontal`) or top to bottom.
pub fn flip(img: &Img, horizontal: bool) -> Img {
    let (w, h) = (img.w as usize, img.h as usize);
    let mut px = vec![0u8; img.px.len()];
    for y in 0..h {
        for x in 0..w {
            let (nx, ny) = if horizontal { (w - 1 - x, y) } else { (x, h - 1 - y) };
            let (s, d) = ((y * w + x) * 4, (ny * w + nx) * 4);
            px[d..d + 4].copy_from_slice(&img.px[s..s + 4]);
        }
    }
    Img { w: img.w, h: img.h, px }
}

/// See-through parts laid over white (for JPEG and BMP).
pub fn flatten(img: &Img) -> Img {
    let mut px = img.px.clone();
    for p in px.as_chunks_mut::<4>().0 {
        let a = p[3] as u32;
        for c in &mut p[..3] {
            *c = ((*c as u32 * a + 255 * (255 - a)) / 255) as u8;
        }
        p[3] = 255;
    }
    Img { w: img.w, h: img.h, px }
}

pub fn has_alpha(img: &Img) -> bool {
    img.px.as_chunks::<4>().0.iter().any(|p| p[3] != 255)
}

/// Saves `img` as `fmt` (`quality` 0 to 1, for JPEG). Nothing of the
/// original's metadata goes with it.
pub fn save(img: &Img, path: &Path, fmt: Fmt, quality: f32) -> Result<(), String> {
    let f = factory()?;
    let img = if fmt.alpha() { img.clone() } else { flatten(img) };
    unsafe {
        let stream = f.CreateStream().map_err(|e| e.message())?;
        stream
            .InitializeFromFilename(&HSTRING::from(path.as_os_str()), windows::Win32::Foundation::GENERIC_WRITE.0)
            .map_err(|e| e.message())?;
        let enc = f.CreateEncoder(&fmt.container(), std::ptr::null()).map_err(|e| e.message())?;
        enc.Initialize(&stream, WICBitmapEncoderNoCache).map_err(|e| e.message())?;
        let mut frame = None;
        let mut props: Option<IPropertyBag2> = None;
        enc.CreateNewFrame(&mut frame, &mut props).map_err(|e| e.message())?;
        let frame = frame.ok_or("No frame")?;
        if let (Fmt::Jpeg, Some(bag)) = (fmt, &props) {
            let name = HSTRING::from("ImageQuality");
            let opt = PROPBAG2 { pstrName: windows::core::PWSTR(name.as_ptr() as *mut _), ..Default::default() };
            let value = VARIANT::from(quality.clamp(0.0, 1.0));
            let _ = bag.Write(1, &opt, &value);
        }
        frame.Initialize(props.as_ref()).map_err(|e| e.message())?;
        frame.SetSize(img.w, img.h).map_err(|e| e.message())?;
        let mut want = GUID_WICPixelFormat32bppBGRA;
        frame.SetPixelFormat(&mut want).map_err(|e| e.message())?;
        let src = f
            .CreateBitmapFromMemory(img.w, img.h, &GUID_WICPixelFormat32bppBGRA, img.w * 4, &img.px)
            .map_err(|e| e.message())?;
        // The encoder converts to the pixel format it settled on.
        frame.WriteSource(&src, std::ptr::null()).map_err(|e| e.message())?;
        frame.Commit().map_err(|e| e.message())?;
        enc.Commit().map_err(|e| e.message())?;
    }
    Ok(())
}

/// A picture as JPEG bytes (for a PDF page).
pub fn jpeg_bytes(img: &Img, quality: f32) -> Result<Vec<u8>, String> {
    let tmp = std::env::temp_dir().join(format!("cascade-tools-{}.jpg", std::process::id()));
    save(img, &tmp, Fmt::Jpeg, quality)?;
    let b = std::fs::read(&tmp).map_err(|e| e.to_string());
    let _ = std::fs::remove_file(&tmp);
    b
}

/// A picture on the clipboard (a DIB, 24 or 32 bits).
pub fn from_clipboard() -> Option<Img> {
    use windows::Win32::System::DataExchange::*;
    use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    const CF_DIB: u32 = 8;
    unsafe {
        if IsClipboardFormatAvailable(CF_DIB).is_err() || OpenClipboard(None).is_err() {
            return None;
        }
        let mut found = None;
        if let Ok(h) = GetClipboardData(CF_DIB) {
            let g = windows::Win32::Foundation::HGLOBAL(h.0);
            let size = GlobalSize(g);
            let at = GlobalLock(g) as *const u8;
            if !at.is_null() && size > 40 {
                found = from_dib(std::slice::from_raw_parts(at, size));
            }
            let _ = GlobalUnlock(g);
        }
        let _ = CloseClipboard();
        found
    }
}

fn from_dib(b: &[u8]) -> Option<Img> {
    let u32_at = |o: usize| b.get(o..o + 4).map(|v| u32::from_le_bytes([v[0], v[1], v[2], v[3]]));
    let (head, w, h) = (u32_at(0)? as usize, u32_at(4)? as i32, u32_at(8)? as i32);
    let bits = b.get(14..16).map(|v| u16::from_le_bytes([v[0], v[1]]))? as usize;
    let compression = u32_at(16)?;
    let used = u32_at(32).unwrap_or(0) as usize;
    if head < 40 || w <= 0 || h == 0 || !(bits == 24 || bits == 32) || !(compression == 0 || compression == 3) {
        return None;
    }
    let (rows, top_down) = (h.unsigned_abs() as usize, h < 0);
    let w = w as usize;
    if w > 20000 || rows > 20000 {
        return None;
    }
    let masks = if compression == 3 && head == 40 { 12 } else { 0 };
    let start = head + masks + used * 4;
    let stride = (w * bits).div_ceil(32) * 4;
    if b.len() < start + stride * rows {
        return None;
    }
    let bytes = bits / 8;
    let alpha = bits == 32 && (0..rows).any(|y| (0..w).any(|x| b[start + y * stride + x * 4 + 3] != 0));
    let mut px = vec![0u8; w * rows * 4];
    for y in 0..rows {
        let src = if top_down { y } else { rows - 1 - y };
        for x in 0..w {
            let o = start + src * stride + x * bytes;
            let d = (y * w + x) * 4;
            px[d..d + 3].copy_from_slice(&b[o..o + 3]);
            px[d + 3] = if alpha { b[o + 3] } else { 255 };
        }
    }
    Some(Img { w: w as u32, h: rows as u32, px })
}

/// Puts a picture on the clipboard (as a 32-bit DIB).
pub fn to_clipboard(img: &Img) -> bool {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::DataExchange::*;
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    const CF_DIB: u32 = 8;
    let mut dib = Vec::with_capacity(40 + img.px.len());
    for v in [40u32, img.w, img.h] {
        dib.extend_from_slice(&v.to_le_bytes());
    }
    dib.extend_from_slice(&1u16.to_le_bytes());
    dib.extend_from_slice(&32u16.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());
    dib.extend_from_slice(&(img.px.len() as u32).to_le_bytes());
    dib.extend(std::iter::repeat_n(0u8, 16));
    let stride = img.w as usize * 4;
    for y in (0..img.h as usize).rev() {
        dib.extend_from_slice(&img.px[y * stride..(y + 1) * stride]);
    }
    unsafe {
        if OpenClipboard(None).is_err() {
            return false;
        }
        let _ = EmptyClipboard();
        let mut ok = false;
        if let Ok(g) = GlobalAlloc(GMEM_MOVEABLE, dib.len()) {
            let p = GlobalLock(g) as *mut u8;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(dib.as_ptr(), p, dib.len());
                let _ = GlobalUnlock(g);
                ok = SetClipboardData(CF_DIB, Some(HANDLE(g.0))).is_ok();
            }
        }
        let _ = CloseClipboard();
        ok
    }
}

/// The words in a picture, read by Windows' own text recognition.
pub fn ocr(img: &Img) -> Result<String, String> {
    use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::OcrEngine;
    use windows::Security::Cryptography::CryptographicBuffer;
    let engine = OcrEngine::TryCreateFromUserProfileLanguages()
        .map_err(|_| "Text recognition isn't installed for your language".to_string())?;
    // It reads pictures up to a size: bigger ones are scaled down first.
    let max = OcrEngine::MaxImageDimension().unwrap_or(10_000);
    let img = if img.w.max(img.h) > max {
        let k = max as f32 / img.w.max(img.h) as f32;
        resize(&flatten(img), (img.w as f32 * k) as u32, (img.h as f32 * k) as u32)?
    } else {
        flatten(img)
    };
    let buffer = CryptographicBuffer::CreateFromByteArray(&img.px).map_err(|e| e.message())?;
    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(&buffer, BitmapPixelFormat::Bgra8, img.w as i32, img.h as i32)
        .map_err(|e| e.message())?;
    let result = engine.RecognizeAsync(&bitmap).and_then(|op| op.get()).map_err(|e| e.message())?;
    let mut lines = Vec::new();
    for line in result.Lines().map_err(|e| e.message())? {
        lines.push(line.Text().map_err(|e| e.message())?.to_string());
    }
    Ok(lines.join("\r\n"))
}

/// The text of the QR codes in a picture.
pub fn read_qr(img: &Img) -> Vec<String> {
    let grey: Vec<u8> = flatten(img)
        .px
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| ((p[0] as u32 * 29 + p[1] as u32 * 150 + p[2] as u32 * 77) >> 8) as u8)
        .collect();
    let (w, h) = (img.w as usize, img.h as usize);
    let mut prepared = rqrr::PreparedImage::prepare_from_greyscale(w, h, |x, y| grey[y * w + x]);
    prepared.detect_grids().into_iter().filter_map(|g| g.decode().ok().map(|(_, text)| text)).collect()
}
