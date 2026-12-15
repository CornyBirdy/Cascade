//! The game's picture: Windows Graphics Capture on its window (nothing goes
//! inside the game, so anti-cheat has nothing to object to), scaled and
//! turned into NV12 by the card's video processor, and encoded there too
//! (see `encode`). Frames stay on the graphics card the whole way.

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
    MonitorFromPoint, MonitorFromWindow, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::encode::Encoder;
use super::{now, say, Shared, SECOND};
use crate::config;

/// NV12 textures handed to the encoder in turn (it may still be reading the last few).
const SLOTS: usize = 8;

/// The screen a window is on, or (no window: the whole screen is recorded) the main one.
unsafe fn screen_of(hwnd: HWND) -> HMONITOR {
    if hwnd.0.is_null() {
        MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY)
    } else {
        MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)
    }
}

/// The card the window's screen is on, and its id.
unsafe fn adapter_for(hwnd: HWND) -> Option<(IDXGIAdapter1, u64)> {
    let monitor = screen_of(hwnd);
    let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
    let mut first = None;
    for i in 0.. {
        let Ok(a) = factory.EnumAdapters1(i) else { break };
        let desc = a.GetDesc1().ok()?;
        let luid = ((desc.AdapterLuid.HighPart as u32 as u64) << 32) | desc.AdapterLuid.LowPart as u64;
        if first.is_none() {
            first = Some((a.clone(), luid));
        }
        for j in 0.. {
            let Ok(o) = a.EnumOutputs(j) else { break };
            if o.GetDesc().is_ok_and(|d| d.Monitor == monitor) {
                return Some((a, luid));
            }
        }
    }
    first
}

unsafe fn make_device(adapter: Option<&IDXGIAdapter1>) -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let mut device = None;
    let mut context = None;
    let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
    let driver = if adapter.is_some() { D3D_DRIVER_TYPE_UNKNOWN } else { windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE };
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
    outputs: Vec<ID3D11VideoProcessorOutputView>,
    w: u32,
    h: u32,
}

unsafe fn texture(device: &ID3D11Device, w: u32, h: u32, format: DXGI_FORMAT, bind: D3D11_BIND_FLAG) -> Result<ID3D11Texture2D> {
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
        MiscFlags: 0,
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
        let in_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: 0 } },
        };
        let mut input = None;
        vdev.CreateVideoProcessorInputView(&src, &en, &in_desc, Some(&mut input))?;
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
        Ok(Self { proc, input, src, outputs, w, h })
    }

    unsafe fn blt(&self, vctx: &ID3D11VideoContext, slot: usize) -> Result<()> {
        let stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            pInputSurface: std::mem::ManuallyDrop::new(Some(self.input.clone())),
            ..Default::default()
        };
        let streams = [stream];
        let r = vctx.VideoProcessorBlt(&self.proc, &self.outputs[slot], 0, &streams);
        let [mut s] = streams;
        std::mem::ManuallyDrop::drop(&mut s.pInputSurface);
        r
    }
}

/// The capture of one window.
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
        let item: GraphicsCaptureItem =
            if hwnd.0.is_null() { interop.CreateForMonitor(screen_of(hwnd))? } else { interop.CreateForWindow(hwnd)? };
        let size = item.Size()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(rt_device, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, size)?;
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
        say(&format!("error The game's picture couldn't be recorded ({})", e.message()));
        shared.stop.store(true, Ordering::Release);
    }
}

unsafe fn record(shared: &Shared, mut hwnd: HWND) -> Result<()> {
    let s = &shared.settings;
    let adapter = adapter_for(hwnd);
    let luid = adapter.as_ref().map_or(0, |a| a.1);
    let (device, context) = make_device(adapter.as_ref().map(|a| &a.0))?;
    let vctx: ID3D11VideoContext = context.cast()?;
    let dxgi: IDXGIDevice = device.cast()?;
    let rt_device: IDirect3DDevice = CreateDirect3D11DeviceFromDXGIDevice(&dxgi)?.cast()?;

    let mut cap = Capture::new(&rt_device, hwnd, s.cursor)?;
    let (ow, oh) = out_size(cap.size.Width as u32, cap.size.Height as u32, &s.resolution);
    let fps = s.fps.clamp(24, 144);
    let mut enc = Encoder::new(&device, luid, &s.codec, ow, oh, fps, |c| s.bitrate(ow, oh, c))?;
    config::log(&format!("capture: {} {}x{} at {fps} fps with {}", enc.format.codec, ow, oh, enc.name));
    let slots: Vec<ID3D11Texture2D> = (0..SLOTS)
        .map(|_| texture(&device, ow, oh, DXGI_FORMAT_NV12, D3D11_BIND_RENDER_TARGET))
        .collect::<Result<_>>()?;
    let mut conv: Option<Convert> = None;
    let frame = SECOND / fps as i64;
    let start = now();
    let mut next = start;
    let mut slot = 0usize;
    let mut got_first = false;
    let mut said = false;
    let mut last_frame = start;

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
        let t = now();
        if t < next {
            std::thread::sleep(std::time::Duration::from_micros(((next - t) / 10).clamp(500, 4000) as u64));
            continue;
        }
        next = (t - start) / frame * frame + frame + start;

        // The newest frame the game drew since last time (if any).
        let mut newest = None;
        while let Ok(f) = cap.pool.TryGetNextFrame() {
            newest = Some(f);
        }
        if let Some(f) = newest {
            last_frame = t;
            let content = f.ContentSize()?;
            let (cw, ch) = ((content.Width.max(2) as u32) & !1, (content.Height.max(2) as u32) & !1);
            if content.Width != cap.size.Width || content.Height != cap.size.Height {
                // The window changed size: frames to come are the new size.
                cap.size = content;
                cap.pool.Recreate(&rt_device, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, content)?;
            }
            if conv.as_ref().is_none_or(|c| c.w != cw || c.h != ch) {
                conv = Some(Convert::new(&device, &vctx, &slots, (cw, ch), (ow, oh), fps)?);
            }
            let access: IDirect3DDxgiInterfaceAccess = f.Surface()?.cast()?;
            let tex: ID3D11Texture2D = access.GetInterface()?;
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
                context.CopySubresourceRegion(&c.src, 0, 0, 0, 0, &tex, 0, Some(&b));
            }
            got_first = true;
            let _ = f.Close();
        }
        if !got_first {
            if t - start > 6 * SECOND {
                return Err(windows::core::Error::new(
                    E_FAIL,
                    "no picture came from the game (games in exclusive fullscreen can't be recorded yet: borderless works)",
                ));
            }
            continue;
        }
        // The window went (a game changing display mode makes a new one): follow the game.
        let window = !hwnd.0.is_null();
        if window && (!IsWindow(Some(hwnd)).as_bool() || t - last_frame > 3 * SECOND && !IsWindowVisible(hwnd).as_bool()) {
            if let Some(h) = main_window(shared.game_pid).filter(|h| *h != hwnd) {
                hwnd = h;
                cap = Capture::new(&rt_device, hwnd, s.cursor)?;
                conv = None;
                got_first = false;
                continue;
            }
        }
        // Every beat, the latest picture (again, if the game drew nothing new).
        if let Some(c) = &conv {
            if enc.need_input() {
                c.blt(&vctx, slot)?;
                if enc.submit(&slots[slot], t, frame)? {
                    slot = (slot + 1) % SLOTS;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
