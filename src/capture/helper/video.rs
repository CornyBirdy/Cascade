//! The game's picture: Desktop Duplication of the screen it covers, or Windows
//! Graphics Capture on its window (nothing goes inside the game either way, so
//! anti-cheat has nothing to object to), scaled and
//! turned into NV12 by the card's video processor, and encoded there too
//! (see `encode`). Frames stay on the graphics card the whole way.
//!
//! While any Windows Graphics Capture session is open, Windows stops using
//! the graphics card's own mouse pointer and draws it into the picture
//! instead. Over a game the screen refreshes with the game (at 60 Hz, say, on
//! a 165 Hz screen with variable refresh), so the pointer then lags in its
//! menus. Desktop Duplication leaves the pointer alone, so a game that's in
//! front and covers its screen is taken from the screen (`Source::Dup`), and
//! from its window (`Source::Wgc`) only the rest of the time.

use std::sync::atomic::Ordering;

use windows::core::{Interface, Result, BOOL};
use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::{
    DeleteObject, GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, HMONITOR, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::encode::Encoder;
use super::{say, Shared, SECOND};
use crate::config;

/// NV12 textures handed to the encoder in turn (it may still be reading the last few).
const SLOTS: usize = 8;
/// How long a game has to be in front, covering its screen, before its picture is
/// taken from the screen: what was over it (another app, an animation) is gone by then.
const SETTLE: i64 = SECOND / 4;
/// How long the screen may stay lost before the game's window is captured instead,
/// and how long until the screen is tried again.
const LOST: i64 = 3 * SECOND;
const RETRY: i64 = 30 * SECOND;

/// The screen a window is on, or (no window: the whole screen is recorded) the main one.
unsafe fn screen_of(hwnd: HWND) -> HMONITOR {
    if hwnd.0.is_null() {
        MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY)
    } else {
        MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)
    }
}

/// The card the window's screen is on, its id, and (when it has it) that screen's output.
unsafe fn adapter_for(hwnd: HWND) -> Option<(IDXGIAdapter1, u64, Option<IDXGIOutput1>)> {
    let monitor = screen_of(hwnd);
    let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
    let mut first = None;
    for i in 0.. {
        let Ok(a) = factory.EnumAdapters1(i) else { break };
        let desc = a.GetDesc1().ok()?;
        let luid = ((desc.AdapterLuid.HighPart as u32 as u64) << 32) | desc.AdapterLuid.LowPart as u64;
        if first.is_none() {
            first = Some((a.clone(), luid, None));
        }
        for j in 0.. {
            let Ok(o) = a.EnumOutputs(j) else { break };
            if o.GetDesc().is_ok_and(|d| d.Monitor == monitor) {
                return Some((a, luid, o.cast().ok()));
            }
        }
    }
    first
}

/// Whether window `w` covers all of screen `m`.
fn covers(w: &RECT, m: &RECT) -> bool {
    w.left <= m.left && w.top <= m.top && w.right >= m.right && w.bottom >= m.bottom
}

/// The screen `hwnd` covers while it's the window in front, so that the screen's
/// picture is the game's. None when it's behind something, or in a window.
unsafe fn full_screen(hwnd: HWND) -> Option<HMONITOR> {
    if GetForegroundWindow() != hwnd {
        return None;
    }
    let mut r = RECT::default();
    GetWindowRect(hwnd, &mut r).ok()?;
    let m = screen_of(hwnd);
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    (GetMonitorInfoW(m, &mut mi).as_bool() && covers(&r, &mi.rcMonitor)).then_some(m)
}

/// Screen `m`'s output on the card the device is on, if it's on that card.
unsafe fn output_on(dxgi: &IDXGIDevice, m: HMONITOR) -> Option<IDXGIOutput1> {
    let adapter = dxgi.GetAdapter().ok()?;
    (0..).map_while(|i| adapter.EnumOutputs(i).ok()).find(|o| o.GetDesc().is_ok_and(|d| d.Monitor == m))?.cast().ok()
}

unsafe fn make_device(adapter: Option<&IDXGIAdapter1>) -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let mut device = None;
    let mut context = None;
    let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
    let driver = if adapter.is_some() {
        D3D_DRIVER_TYPE_UNKNOWN
    } else {
        windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE
    };
    D3D11CreateDevice(
        adapter.map(|a| a.cast::<IDXGIAdapter>()).transpose()?.as_ref(),
        driver,
        HMODULE::default(),
        flags,
        None,
        D3D11_SDK_VERSION,
        Some(&mut device),
        None,
        Some(&mut context),
    )?;
    let device: ID3D11Device = device.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
    // The encoder uses the device from its own threads.
    if let Ok(mt) = device.cast::<ID3D11Multithread>() {
        let _ = mt.SetMultithreadProtected(true);
    }
    Ok((device, context.ok_or_else(|| windows::core::Error::from(E_FAIL))?))
}

/// The output size: the game's own (even), or fitted within `lines` high.
pub fn out_size(w: u32, h: u32, resolution: &str) -> (u32, u32) {
    let lines = match resolution {
        "1440" => 1440,
        "1080" => 1080,
        "720" => 720,
        _ => u32::MAX,
    };
    let (w, h) = (w.max(64), h.max(64));
    let (w, h) = if h > lines { ((w as u64 * lines as u64 / h as u64) as u32, lines) } else { (w, h) };
    (w.clamp(64, 7680) & !1, h.clamp(64, 4320) & !1)
}

/// Where a `sw`×`sh` picture sits inside `dw`×`dh`, kept in proportion (black bars around).
pub fn letterbox(sw: u32, sh: u32, dw: u32, dh: u32) -> RECT {
    let (sw, sh) = (sw.max(1) as u64, sh.max(1) as u64);
    let (dw64, dh64) = (dw as u64, dh as u64);
    let (w, h) = if sw * dh64 > sh * dw64 { (dw64, sh * dw64 / sw) } else { (sw * dh64 / sh, dh64) };
    let (x, y) = ((dw64 - w) / 2, (dh64 - h) / 2);
    RECT { left: x as i32, top: y as i32, right: (x + w) as i32, bottom: (y + h) as i32 }
}

/// The video processor for one input size.
struct Convert {
    proc: ID3D11VideoProcessor,
    input: ID3D11VideoProcessorInputView,
    src: ID3D11Texture2D,
    /// `src` with the pointer drawn on, and its view (Desktop Duplication only).
    shown: Option<(ID3D11Texture2D, ID3D11VideoProcessorInputView)>,
    outputs: Vec<ID3D11VideoProcessorOutputView>,
    w: u32,
    h: u32,
}

unsafe fn texture(
    device: &ID3D11Device,
    w: u32,
    h: u32,
    format: DXGI_FORMAT,
    bind: D3D11_BIND_FLAG,
) -> Result<ID3D11Texture2D> {
    texture_with(device, w, h, format, bind, 0)
}

unsafe fn texture_with(
    device: &ID3D11Device,
    w: u32,
    h: u32,
    format: DXGI_FORMAT,
    bind: D3D11_BIND_FLAG,
    misc: u32,
) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: bind.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: misc,
    };
    let mut t = None;
    device.CreateTexture2D(&desc, None, Some(&mut t))?;
    t.ok_or_else(|| windows::core::Error::from(E_FAIL))
}

impl Convert {
    unsafe fn new(
        device: &ID3D11Device,
        vctx: &ID3D11VideoContext,
        slots: &[ID3D11Texture2D],
        (w, h): (u32, u32),
        (ow, oh): (u32, u32),
        fps: u32,
        gdi: bool,
    ) -> Result<Self> {
        let vdev: ID3D11VideoDevice = device.cast()?;
        let rate = DXGI_RATIONAL { Numerator: fps, Denominator: 1 };
        let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: w,
            InputHeight: h,
            OutputFrameRate: rate,
            OutputWidth: ow,
            OutputHeight: oh,
            Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
        };
        let en = vdev.CreateVideoProcessorEnumerator(&desc)?;
        let proc = vdev.CreateVideoProcessor(&en, 0)?;
        let src = texture(device, w, h, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_BIND_RENDER_TARGET)?;
        // A copy the pointer is drawn onto with GDI, when Windows doesn't draw it (Desktop Duplication).
        let gdi_flag = D3D11_RESOURCE_MISC_GDI_COMPATIBLE.0 as u32;
        let shown = if gdi {
            texture_with(device, w, h, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_BIND_RENDER_TARGET, gdi_flag).ok()
        } else {
            None
        };
        let in_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: 0 },
            },
        };
        let mut input = None;
        vdev.CreateVideoProcessorInputView(&src, &en, &in_desc, Some(&mut input))?;
        let shown = shown.and_then(|t| {
            let mut v = None;
            vdev.CreateVideoProcessorInputView(&t, &en, &in_desc, Some(&mut v)).ok()?;
            Some((t, v?))
        });
        let out_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 } },
        };
        let mut outputs = Vec::new();
        for t in slots {
            let mut v = None;
            vdev.CreateVideoProcessorOutputView(t, &en, &out_desc, Some(&mut v))?;
            outputs.extend(v);
        }
        // The game's full-range RGB in, BT.709 video levels out (what players expect).
        if let Ok(v1) = vctx.cast::<ID3D11VideoContext1>() {
            v1.VideoProcessorSetStreamColorSpace1(&proc, 0, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
            v1.VideoProcessorSetOutputColorSpace1(&proc, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709);
        } else {
            // Usage 0, RGB full range, BT.709 matrix (bit 2), studio range (bits 4-5 = 1).
            let cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 4 | 16 };
            vctx.VideoProcessorSetStreamColorSpace(&proc, 0, &D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 4 });
            vctx.VideoProcessorSetOutputColorSpace(&proc, &cs);
        }
        vctx.VideoProcessorSetStreamFrameFormat(&proc, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
        let src_rect = RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 };
        let dest = letterbox(w, h, ow, oh);
        vctx.VideoProcessorSetStreamSourceRect(&proc, 0, true, Some(&src_rect));
        vctx.VideoProcessorSetStreamDestRect(&proc, 0, true, Some(&dest));
        let input = input.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
        Ok(Self { proc, input, src, shown, outputs, w, h })
    }

    /// Converts the picture into `slot`: `src`, or (`shown`) the copy with the pointer on.
    unsafe fn blt(&self, vctx: &ID3D11VideoContext, slot: usize, shown: bool) -> Result<()> {
        let input = match (&self.shown, shown) {
            (Some((_, v)), true) => v,
            _ => &self.input,
        };
        let stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            pInputSurface: std::mem::ManuallyDrop::new(Some(input.clone())),
            ..Default::default()
        };
        let streams = [stream];
        let r = vctx.VideoProcessorBlt(&self.proc, &self.outputs[slot], 0, &streams);
        let [mut s] = streams;
        std::mem::ManuallyDrop::drop(&mut s.pInputSurface);
        r
    }
}

/// The capture of one window, or of the main screen, with Windows Graphics Capture.
struct Capture {
    _item: GraphicsCaptureItem,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    size: SizeInt32,
}

impl Capture {
    unsafe fn new(rt_device: &IDirect3DDevice, hwnd: HWND, cursor: bool) -> Result<Self> {
        let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        // No window: the main screen, everything on it (the desktop included).
        let item: GraphicsCaptureItem = if hwnd.0.is_null() {
            interop.CreateForMonitor(screen_of(hwnd))?
        } else {
            interop.CreateForWindow(hwnd)?
        };
        let size = item.Size()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            rt_device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            2,
            size,
        )?;
        let session = pool.CreateCaptureSession(&item)?;
        let _ = session.SetIsCursorCaptureEnabled(cursor);
        // No yellow frame round the game, where Windows lets that be asked for (Windows 11).
        let _ = session.SetIsBorderRequired(false);
        session.StartCapture()?;
        Ok(Self { _item: item, pool, session, size })
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}

/// A screen through Desktop Duplication: the main one when everything's
/// recorded, or the one a game covers (see the top of this file).
/// Windows doesn't draw the pointer into these frames: `pointer` does.
struct Dup {
    output: IDXGIOutput1,
    screen: HMONITOR,
    dup: Option<IDXGIOutputDuplication>,
    /// Since when it's been lost, if it is.
    lost: Option<i64>,
    /// The screen's top left on the desktop, for placing the pointer.
    origin: POINT,
    /// When to try again after the duplication was lost (a mode change, the secure desktop).
    retry_at: i64,
}

impl Dup {
    unsafe fn open(device: &ID3D11Device, output: &IDXGIOutput1) -> Result<IDXGIOutputDuplication> {
        if let Ok(o5) = output.cast::<IDXGIOutput5>() {
            if let Ok(d) = o5.DuplicateOutput1(device, 0, &[DXGI_FORMAT_B8G8R8A8_UNORM]) {
                return Ok(d);
            }
        }
        output.DuplicateOutput(device)
    }

    unsafe fn new(device: &ID3D11Device, output: IDXGIOutput1) -> Result<Self> {
        let desc = output.GetDesc()?;
        // A turned screen's frames come unturned.
        if !matches!(desc.Rotation, DXGI_MODE_ROTATION_IDENTITY | DXGI_MODE_ROTATION_UNSPECIFIED) {
            return Err(windows::core::Error::new(DXGI_ERROR_UNSUPPORTED, "the screen is turned"));
        }
        let dup = Self::open(device, &output)?;
        let r = desc.DesktopCoordinates;
        let origin = POINT { x: r.left, y: r.top };
        Ok(Self { output, screen: desc.Monitor, dup: Some(dup), lost: None, origin, retry_at: 0 })
    }
}

/// Where the picture comes from.
enum Source {
    Wgc(Capture),
    Dup(Dup),
    /// Nowhere for now (on hold, or the window can't be captured): the last picture stands.
    Idle,
}

impl Source {
    /// The newest picture since last time, if there's one: `take` is given
    /// its texture and its size, and copies what it needs before it goes back.
    unsafe fn newest(
        &mut self,
        rt_device: &IDirect3DDevice,
        device: &ID3D11Device,
        t: i64,
        take: &mut dyn FnMut(&ID3D11Texture2D, u32, u32) -> Result<()>,
    ) -> Result<bool> {
        match self {
            Source::Idle => Ok(false),
            Source::Wgc(cap) => {
                let mut newest = None;
                while let Ok(f) = cap.pool.TryGetNextFrame() {
                    newest = Some(f);
                }
                let Some(f) = newest else { return Ok(false) };
                let content = f.ContentSize()?;
                if content.Width != cap.size.Width || content.Height != cap.size.Height {
                    // The window changed size: frames to come are the new size.
                    cap.size = content;
                    cap.pool.Recreate(rt_device, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, content)?;
                }
                let access: IDirect3DDxgiInterfaceAccess = f.Surface()?.cast()?;
                let tex: ID3D11Texture2D = access.GetInterface()?;
                let r = take(&tex, content.Width.max(2) as u32, content.Height.max(2) as u32);
                let _ = f.Close();
                r.map(|_| true)
            }
            Source::Dup(d) => {
                if d.dup.is_none() {
                    if t < d.retry_at {
                        return Ok(false);
                    }
                    match Dup::open(device, &d.output) {
                        Ok(dup) => {
                            d.dup = Some(dup);
                            d.lost = None;
                        }
                        Err(_) => {
                            d.retry_at = t + SECOND / 2;
                            return Ok(false);
                        }
                    }
                }
                let Some(dup) = d.dup.clone() else { return Ok(false) };
                let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
                let mut res: Option<IDXGIResource> = None;
                if let Err(e) = dup.AcquireNextFrame(0, &mut info, &mut res) {
                    if e.code() != DXGI_ERROR_WAIT_TIMEOUT {
                        // Lost: start over soon.
                        d.dup = None;
                        d.lost = Some(t);
                        d.retry_at = t + SECOND / 2;
                    }
                    return Ok(false);
                }
                // Only the pointer moved: the last picture still stands (the pointer's drawn every beat).
                let r = if info.LastPresentTime == 0 {
                    Ok(false)
                } else {
                    match res.as_ref().map(|r| r.cast::<ID3D11Texture2D>()) {
                        Some(Ok(tex)) => {
                            let mut desc = D3D11_TEXTURE2D_DESC::default();
                            tex.GetDesc(&mut desc);
                            take(&tex, desc.Width, desc.Height).map(|_| true)
                        }
                        _ => Ok(false),
                    }
                };
                let _ = dup.ReleaseFrame();
                r
            }
        }
    }
}

/// Draws the pointer onto `tex` (made GDI compatible), whose top left is at `origin` on the desktop.
unsafe fn pointer(tex: &ID3D11Texture2D, origin: POINT) {
    let mut ci = CURSORINFO { cbSize: std::mem::size_of::<CURSORINFO>() as u32, ..Default::default() };
    if GetCursorInfo(&mut ci).is_err() || ci.flags.0 & CURSOR_SHOWING.0 == 0 || ci.hCursor.is_invalid() {
        return;
    }
    let mut icon = ICONINFO::default();
    let (hx, hy) = if GetIconInfo(HICON(ci.hCursor.0), &mut icon).is_ok() {
        let _ = DeleteObject(icon.hbmMask.into());
        if !icon.hbmColor.is_invalid() {
            let _ = DeleteObject(icon.hbmColor.into());
        }
        (icon.xHotspot as i32, icon.yHotspot as i32)
    } else {
        (0, 0)
    };
    let Ok(surface) = tex.cast::<IDXGISurface1>() else { return };
    let Ok(dc) = surface.GetDC(false) else { return };
    let (x, y) = (ci.ptScreenPos.x - origin.x - hx, ci.ptScreenPos.y - origin.y - hy);
    let _ = DrawIconEx(dc, x, y, HICON(ci.hCursor.0), 0, 0, 0, None, DI_NORMAL);
    let _ = surface.ReleaseDC(None);
}

/// The game's biggest visible window (when the one it had is gone, as when it changes display mode).
fn main_window(pid: u32) -> Option<HWND> {
    struct Find {
        pid: u32,
        best: Option<(i64, HWND)>,
    }
    unsafe extern "system" fn each(h: HWND, lp: LPARAM) -> BOOL {
        let f = &mut *(lp.0 as *mut Find);
        let mut p = 0u32;
        GetWindowThreadProcessId(h, Some(&mut p));
        if p == f.pid && IsWindowVisible(h).as_bool() && GetWindow(h, GW_OWNER).is_err() {
            let mut r = RECT::default();
            let _ = GetWindowRect(h, &mut r);
            let area = (r.right - r.left) as i64 * (r.bottom - r.top) as i64;
            if f.best.is_none_or(|(a, _)| area > a) {
                f.best = Some((area, h));
            }
        }
        TRUE
    }
    let mut f = Find { pid, best: None };
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut f as *mut Find as isize));
    }
    f.best.map(|(_, h)| h)
}

pub fn run(shared: &Shared, hwnd: HWND) {
    if let Err(e) = unsafe { record(shared, hwnd) } {
        config::log(&format!("capture: video stopped ({e})"));
        let what = if hwnd.0.is_null() {
            "Your screen couldn't be recorded"
        } else {
            "The game's picture couldn't be recorded"
        };
        say(&format!("error {what}: {}", reason(&e)));
        shared.stop.store(true, Ordering::Release);
    }
}

/// Why, in a few words a pop-up has room for (the log has Windows' own words and the code).
fn reason(e: &windows::core::Error) -> String {
    let code = e.code();
    let plain = match code {
        c if c == DXGI_ERROR_UNSUPPORTED => Some("the graphics card can't do it"),
        c if c == DXGI_ERROR_NOT_CURRENTLY_AVAILABLE => Some("too many apps are already recording the screen"),
        c if c == E_ACCESSDENIED || c == DXGI_ERROR_ACCESS_DENIED => Some("Windows didn't allow it"),
        c if c == DXGI_ERROR_DEVICE_REMOVED || c == DXGI_ERROR_DEVICE_RESET => Some("the graphics driver restarted"),
        _ => None,
    };
    match plain {
        Some(p) => p.to_string(),
        None => {
            let m = e.message();
            let m = m.trim().trim_end_matches('.');
            if m.is_empty() {
                format!("error {:#010x}", code.0 as u32)
            } else {
                // Windows' sentence, lower-cased to follow the colon.
                let mut c = m.chars();
                c.next().map(|f| f.to_lowercase().chain(c).collect()).unwrap_or_default()
            }
        }
    }
}

unsafe fn record(shared: &Shared, mut hwnd: HWND) -> Result<()> {
    let s = &shared.settings;
    let adapter = adapter_for(hwnd);
    let luid = adapter.as_ref().map_or(0, |a| a.1);
    let output = adapter.as_ref().and_then(|a| a.2.clone());
    let (device, context) = make_device(adapter.as_ref().map(|a| &a.0))?;
    let vctx: ID3D11VideoContext = context.cast()?;
    let dxgi: IDXGIDevice = device.cast()?;
    let rt_device: IDirect3DDevice = CreateDirect3D11DeviceFromDXGIDevice(&dxgi)?.cast()?;

    // The whole screen: Desktop Duplication, or Windows Graphics Capture where that can't.
    let screen = output.filter(|_| hwnd.0.is_null()).and_then(|o| {
        Dup::new(&device, o)
            .inspect_err(|e| {
                config::log(&format!(
                    "capture: Desktop Duplication refused the screen ({e}); using Windows Graphics Capture"
                ));
            })
            .ok()
    });
    let (mut src, (sw, sh)) = match screen {
        Some(d) => {
            let r = d.output.GetDesc()?.DesktopCoordinates;
            (Source::Dup(d), ((r.right - r.left) as u32, (r.bottom - r.top) as u32))
        }
        None => {
            let cap = Capture::new(&rt_device, hwnd, s.cursor)?;
            let size = (cap.size.Width as u32, cap.size.Height as u32);
            (Source::Wgc(cap), size)
        }
    };
    let (ow, oh) = out_size(sw, sh, &s.resolution);
    let fps = s.fps.clamp(24, 144);
    let mut enc = Encoder::new(&device, luid, &s.codec, ow, oh, fps, |c| s.bitrate(ow, oh, c))?;
    let how = if matches!(src, Source::Dup(_)) { "Desktop Duplication" } else { "Windows Graphics Capture" };
    config::log(&format!("capture: {} {}x{} at {fps} fps with {} ({how})", enc.format.codec, ow, oh, enc.name));
    let slots: Vec<ID3D11Texture2D> = (0..SLOTS)
        .map(|_| texture(&device, ow, oh, DXGI_FORMAT_NV12, D3D11_BIND_RENDER_TARGET))
        .collect::<Result<_>>()?;
    let mut conv: Option<Convert> = None;
    let frame = SECOND / fps as i64;
    let start = shared.clock();
    let mut next = start;
    let mut slot = 0usize;
    let mut got_first = false;
    let mut said = false;
    let mut last_frame = start;
    // Since when the game has been in front covering its screen, when its screen or window may
    // be tried (again), and whether taking it from the screen has been logged.
    let mut front_since: Option<i64> = None;
    let mut screen_at = start;
    let mut window_at = start;
    let mut logged = false;

    while !shared.stop.load(Ordering::Acquire) {
        enc.pump(&mut |p, f| {
            if !said {
                said = true;
                say(&format!("started {} {}x{} {}", f.codec, f.w, f.h, f.fps));
            }
            let mut v = shared.video.lock().unwrap_or_else(|e| e.into_inner());
            if v.format.as_ref().is_none_or(|old| old.header != f.header) {
                v.format = Some(f.clone());
            }
            drop(v);
            shared.push_video(p);
        })?;
        // On hold (another game in front): nothing new is taken, the clock stands still.
        if shared.held() {
            // Not left open meanwhile: an open capture slows the pointer in the other game.
            if !hwnd.0.is_null() && !matches!(src, Source::Idle) {
                src = Source::Idle;
                front_since = None;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
            continue;
        }
        let t = shared.clock();
        if t < next {
            std::thread::sleep(std::time::Duration::from_micros(((next - t) / 10).clamp(500, 4000) as u64));
            continue;
        }
        next = (t - start) / frame * frame + frame + start;

        // A game: from the screen while it's in front and covers it, else from its window.
        if !hwnd.0.is_null() {
            let screen = full_screen(hwnd);
            if screen.is_none() {
                front_since = None;
            }
            if let Source::Dup(d) = &src {
                let lost = d.lost.is_some_and(|l| t - l > LOST);
                if lost {
                    screen_at = t + RETRY;
                }
                if lost || screen != Some(d.screen) {
                    src = Source::Idle;
                    front_since = None;
                    window_at = t;
                }
            }
            if matches!(src, Source::Idle) && t >= window_at {
                match Capture::new(&rt_device, hwnd, s.cursor) {
                    Ok(cap) => src = Source::Wgc(cap),
                    // Closing, or between two windows (followed below).
                    Err(_) => window_at = t + SECOND / 2,
                }
            }
            if let (Source::Wgc(_), Some(m)) = (&src, screen) {
                if t - *front_since.get_or_insert(t) >= SETTLE && t >= screen_at {
                    match output_on(&dxgi, m).map(|o| Dup::new(&device, o)) {
                        Some(Ok(d)) => {
                            src = Source::Dup(d);
                            if !logged {
                                logged = true;
                                config::log("capture: the game covers its screen, so it's taken from there (the pointer stays smooth)");
                            }
                        }
                        other => {
                            screen_at = t + RETRY;
                            if !logged {
                                logged = true;
                                let why = other
                                    .and_then(|r| r.err())
                                    .map_or("it's on another card".into(), |e| e.to_string());
                                config::log(&format!(
                                    "capture: the game's screen can't be taken ({why}); its window is, so the pointer may lag"
                                ));
                            }
                        }
                    }
                }
            }
        }

        // The newest frame drawn since last time (if any), copied into the converter's input.
        let mut take = |tex: &ID3D11Texture2D, w: u32, h: u32| -> Result<()> {
            let (cw, ch) = (w.max(2) & !1, h.max(2) & !1);
            if conv.as_ref().is_none_or(|c| c.w != cw || c.h != ch) {
                conv = Some(Convert::new(&device, &vctx, &slots, (cw, ch), (ow, oh), fps, s.cursor)?);
            }
            if let Some(c) = &conv {
                let mut desc = D3D11_TEXTURE2D_DESC::default();
                tex.GetDesc(&mut desc);
                let b = D3D11_BOX {
                    left: 0,
                    top: 0,
                    front: 0,
                    right: c.w.min(desc.Width),
                    bottom: c.h.min(desc.Height),
                    back: 1,
                };
                context.CopySubresourceRegion(&c.src, 0, 0, 0, 0, tex, 0, Some(&b));
            }
            Ok(())
        };
        if src.newest(&rt_device, &device, t, &mut take)? {
            last_frame = t;
            got_first = true;
        }
        if !got_first {
            if t - start > 6 * SECOND {
                return Err(windows::core::Error::new(
                    E_FAIL,
                    if hwnd.0.is_null() {
                        "no picture came from the screen"
                    } else {
                        "no picture came from the game (exclusive fullscreen can't be recorded yet, borderless works)"
                    },
                ));
            }
            continue;
        }
        // The window went (a game changing display mode makes a new one): follow the game.
        let window = !hwnd.0.is_null();
        if window
            && (!IsWindow(Some(hwnd)).as_bool() || t - last_frame > 3 * SECOND && !IsWindowVisible(hwnd).as_bool())
        {
            if let Some(h) = main_window(shared.game_pid).filter(|h| *h != hwnd) {
                hwnd = h;
                // The old window's capture goes first.
                drop(std::mem::replace(&mut src, Source::Idle));
                src = Source::Wgc(Capture::new(&rt_device, hwnd, s.cursor)?);
                front_since = None;
                conv = None;
                got_first = false;
                continue;
            }
        }
        // A screenshot asked for: the picture as the game drew it (its own size, no pointer).
        if let Some(copy) = shared.shot.lock().ok().and_then(|mut s| s.take()) {
            match &conv {
                Some(c) => shot(shared, &device, &context, c, copy),
                None => say("error No picture to take a screenshot of yet"),
            }
        }
        // Every beat, the latest picture (again, if nothing new was drawn).
        if let Some(c) = &conv {
            if enc.need_input() {
                // Desktop Duplication leaves the pointer out: drawn on a copy of the picture,
                // so where it was last beat doesn't stay behind.
                if let (Source::Dup(d), Some((shown, _))) = (&src, &c.shown) {
                    context.CopyResource(shown, &c.src);
                    pointer(shown, d.origin);
                    c.blt(&vctx, slot, true)?;
                } else {
                    c.blt(&vctx, slot, false)?;
                }
                if enc.submit(&slots[slot], t, frame)? {
                    slot = (slot + 1) % SLOTS;
                }
            }
        }
    }
    Ok(())
}

/// Reads the converter's input (the game's picture) back from the graphics
/// card and saves it as a screenshot on a thread of its own, so the
/// recording doesn't stall while the PNG is written.
unsafe fn shot(shared: &Shared, device: &ID3D11Device, context: &ID3D11DeviceContext, c: &Convert, copy: bool) {
    let read = || -> Result<Vec<u32>> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: c.w,
            Height: c.h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut staging = None;
        device.CreateTexture2D(&desc, None, Some(&mut staging))?;
        let staging = staging.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
        context.CopyResource(&staging, &c.src);
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
        let (w, h) = (c.w as usize, c.h as usize);
        let mut px = vec![0u32; w * h];
        for y in 0..h {
            let row = (map.pData as *const u8).add(y * map.RowPitch as usize) as *const u32;
            px[y * w..][..w].copy_from_slice(std::slice::from_raw_parts(row, w));
        }
        context.Unmap(&staging, 0);
        Ok(px)
    };
    let mut px = match read() {
        Ok(px) => px,
        Err(e) => {
            config::log(&format!("capture: screenshot couldn't be read ({e})"));
            say("error The screenshot couldn't be taken");
            return;
        }
    };
    let (w, h, root, game) = (c.w, c.h, shared.settings.folder(), shared.name());
    std::thread::spawn(move || {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        match crate::capture::shot::save(&root, &game, &mut px, w, h, copy) {
            Ok((path, copied)) => {
                config::log(&format!("capture: screenshot {}", path.display()));
                say(&format!("shot {} {}", if copied { "copied" } else { "saved" }, path.display()));
            }
            Err(e) => say(&format!("error The screenshot couldn't be saved ({e})")),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn covers_its_screen() {
        let r = |left, top, right, bottom| RECT { left, top, right, bottom };
        let screen = r(1920, 0, 3840, 1080);
        assert!(covers(&screen, &screen));
        assert!(covers(&r(1912, -8, 3848, 1088), &screen));
        // A window, one short of the taskbar, and one on the screen beside it.
        assert!(!covers(&r(2000, 100, 3000, 900), &screen));
        assert!(!covers(&r(1920, 0, 3840, 1040), &screen));
        assert!(!covers(&r(0, 0, 1920, 1080), &screen));
    }

    #[test]
    fn sizes() {
        assert_eq!(out_size(2560, 1440, "game"), (2560, 1440));
        assert_eq!(out_size(2560, 1440, "1080"), (1920, 1080));
        assert_eq!(out_size(1921, 1081, "game"), (1920, 1080));
        assert_eq!(out_size(1280, 720, "1440"), (1280, 720));
        let r = letterbox(1600, 1200, 1920, 1080);
        assert_eq!((r.left, r.top, r.right, r.bottom), (240, 0, 1680, 1080));
    }
}
