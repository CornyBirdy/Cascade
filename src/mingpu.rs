//! The genie drawn on the graphics card (see `minanim`): the still of the
//! window goes up once as a texture (with smaller copies of itself, so
//! squeezed lines are averaged, not skipped), and each frame only the
//! funnel's lines (where each screen line starts and ends, and which line of
//! the picture it shows) go to the card. A pixel shader draws the frame into
//! a DirectComposition swap chain, presented once per screen refresh.
//!
//! The genie used to be bent a pixel at a time on the processor and handed
//! to Windows as a layered window (`minpaint`, still the fallback): a window
//! of a few million pixels took longer than a frame to draw and copy at
//! 144 Hz, so it ran at half the screen's rate or worse. Here a frame is a
//! few thousand numbers.
//!
//! One device, made the first time it's wanted (`warm` makes it early) and
//! used by one genie at a time; any failure (no Direct3D 11, no shader
//! compiler) makes `Genie::new` say no, and the processor draws it instead.

use std::ffi::c_void;
use std::sync::{Mutex, MutexGuard};

use windows::core::{s, w, Interface, BOOL, HRESULT, PCSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_TRANSITIONS_FORCEDISABLED};
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::System::Threading::WaitForSingleObjectEx;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::minmath::{Edge, GenieLines, Rect};
use crate::minpaint::Picture;

const SHADERS: &str = r#"
cbuffer C : register(b0) {
    float2 pic;      // the picture's size in pixels
    float rows;      // 1: lines run across (taskbar above or below), 0: down
    float opacity;
    float count;     // how many lines
    float3 pad;
};
Texture2D<float4> picture : register(t0);
Texture2D<float4> lines : register(t1);
SamplerState smp : register(s0);

float4 vs(uint id : SV_VertexID) : SV_Position {
    float2 uv = float2((id << 1) & 2, id & 2);
    return float4(uv * float2(2, -2) + float2(-1, 1), 0, 1);
}

// lines: x, y = where the line starts and ends across (the frame's pixels),
// z = which line of the picture (0 to 1, from its top or left), w = 1 if
// the line shows the picture at all.
float4 ps(float4 pos : SV_Position) : SV_Target {
    float along = rows > 0.5 ? pos.y : pos.x;
    float across = rows > 0.5 ? pos.x : pos.y;
    int i = (int)along;
    float4 ln = lines.Load(int3(i, 0, 0));
    if (ln.w < 0.5) return 0;
    float l = ln.x, r = ln.y;
    float cover = saturate(min(across + 0.5, r) - max(across - 0.5, l));
    if (cover <= 0 || r - l < 0.01) return 0;
    float u = (across - l) / (r - l);
    float len = rows > 0.5 ? pic.y : pic.x;
    // How far apart neighbouring lines are in the picture (squeezed lines
    // read an average of what they skip).
    float4 nb = lines.Load(int3(min(i + 1, (int)count - 1), 0, 0));
    float4 pb = lines.Load(int3(max(i - 1, 0), 0, 0));
    float dk = max(abs(nb.z - ln.z) * nb.w, abs(ln.z - pb.z) * pb.w);
    dk = max(dk, 1.0 / len);
    float du = 1.0 / (r - l);
    float2 uv, gx, gy;
    if (rows > 0.5) { uv = float2(u, ln.z); gx = float2(du, 0); gy = float2(0, dk); }
    else { uv = float2(ln.z, u); gx = float2(dk, 0); gy = float2(0, du); }
    float4 c = picture.SampleGrad(smp, uv, gx, gy);
    return c * (cover * opacity);
}
"#;

type Compile = unsafe extern "system" fn(
    *const c_void,
    usize,
    PCSTR,
    *const c_void,
    *mut c_void,
    PCSTR,
    PCSTR,
    u32,
    u32,
    *mut *mut c_void,
    *mut *mut c_void,
) -> HRESULT;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Consts {
    pic: [f32; 2],
    rows: f32,
    opacity: f32,
    count: f32,
    pad: [f32; 3],
}

struct Gpu {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    factory: IDXGIFactory2,
    dcomp: IDCompositionDevice,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    cb: ID3D11Buffer,
    sampler: ID3D11SamplerState,
    raster: ID3D11RasterizerState,
}

// SAFETY: the device is only ever used by whoever holds `GPU`'s lock, one
// thread at a time; Direct3D 11 devices and contexts may move between threads.
unsafe impl Send for Gpu {}

/// The device, or why there isn't one (not tried again).
enum Slot {
    Untried,
    Ready(Box<Gpu>),
    Failed,
}

static GPU: Mutex<Slot> = Mutex::new(Slot::Untried);

/// Makes the device now (on a thread of its own), so the first genie
/// doesn't wait for it.
pub fn warm() {
    std::thread::spawn(|| {
        if let Ok(mut g) = GPU.lock() {
            ensure(&mut g);
        }
    });
}

fn ensure(slot: &mut Slot) -> bool {
    if matches!(slot, Slot::Untried) {
        *slot = match make() {
            Ok(g) => Slot::Ready(Box::new(g)),
            Err(e) => {
                crate::config::log(&format!("minimise: genie on the processor ({e})"));
                Slot::Failed
            }
        };
    }
    matches!(slot, Slot::Ready(_))
}

fn build(compile: Compile, entry: &str, profile: &str) -> Result<Vec<u8>, String> {
    let entry_c = format!("{entry}\0");
    let profile_c = format!("{profile}\0");
    let mut code: *mut c_void = std::ptr::null_mut();
    let mut errors: *mut c_void = std::ptr::null_mut();
    let hr = unsafe {
        compile(
            SHADERS.as_ptr() as *const c_void,
            SHADERS.len(),
            s!("genie"),
            std::ptr::null(),
            std::ptr::null_mut(),
            PCSTR(entry_c.as_ptr()),
            PCSTR(profile_c.as_ptr()),
            1 << 15, // D3DCOMPILE_OPTIMIZATION_LEVEL3
            0,
            &mut code,
            &mut errors,
        )
    };
    if !errors.is_null() {
        drop(unsafe { ID3DBlob::from_raw(errors) });
    }
    if hr.is_err() || code.is_null() {
        if !code.is_null() {
            drop(unsafe { ID3DBlob::from_raw(code) });
        }
        return Err(format!("shader {entry} didn't compile: {hr:?}"));
    }
    let blob = unsafe { ID3DBlob::from_raw(code) };
    let bytes = unsafe { std::slice::from_raw_parts(blob.GetBufferPointer() as *const u8, blob.GetBufferSize()) };
    Ok(bytes.to_vec())
}

fn make() -> Result<Gpu, String> {
    unsafe {
        let dll = LoadLibraryW(w!("d3dcompiler_47.dll")).map_err(|e| format!("no shader compiler: {e}"))?;
        let f = GetProcAddress(dll, s!("D3DCompile")).ok_or("no D3DCompile")?;
        // SAFETY: it is d3dcompiler_47's D3DCompile, which has this signature.
        let compile = std::mem::transmute::<unsafe extern "system" fn() -> isize, Compile>(f);
        let vs_code = build(compile, "vs", "vs_5_0")?;
        let ps_code = build(compile, "ps", "ps_5_0")?;
        let mut device = None;
        let mut ctx = None;
        let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut ctx),
        )
        .map_err(|e| format!("no Direct3D 11 device: {e}"))?;
        let (device, ctx): (ID3D11Device, ID3D11DeviceContext) = (device.ok_or("no device")?, ctx.ok_or("no context")?);
        let dxgi: IDXGIDevice = device.cast().map_err(|e| e.to_string())?;
        let adapter = dxgi.GetAdapter().map_err(|e| e.to_string())?;
        let factory: IDXGIFactory2 = adapter.GetParent().map_err(|e| e.to_string())?;
        let dcomp: IDCompositionDevice =
            DCompositionCreateDevice(&dxgi).map_err(|e| format!("no DirectComposition: {e}"))?;
        let mut vs = None;
        device.CreateVertexShader(&vs_code, None, Some(&mut vs)).map_err(|e| e.to_string())?;
        let mut ps = None;
        device.CreatePixelShader(&ps_code, None, Some(&mut ps)).map_err(|e| e.to_string())?;
        let mut cb = None;
        let desc = D3D11_BUFFER_DESC {
            ByteWidth: std::mem::size_of::<Consts>() as u32,
            Usage: D3D11_USAGE_DYNAMIC,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
            ..Default::default()
        };
        device.CreateBuffer(&desc, None, Some(&mut cb)).map_err(|e| e.to_string())?;
        let mut sampler = None;
        let sd = D3D11_SAMPLER_DESC {
            Filter: D3D11_FILTER_ANISOTROPIC,
            AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            MipLODBias: 0.0,
            MaxAnisotropy: 16,
            ComparisonFunc: D3D11_COMPARISON_NEVER,
            BorderColor: [0.0; 4],
            MinLOD: 0.0,
            MaxLOD: f32::MAX,
        };
        device.CreateSamplerState(&sd, Some(&mut sampler)).map_err(|e| e.to_string())?;
        let mut raster = None;
        let rd = D3D11_RASTERIZER_DESC {
            FillMode: D3D11_FILL_SOLID,
            CullMode: D3D11_CULL_NONE,
            DepthClipEnable: true.into(),
            ..Default::default()
        };
        device.CreateRasterizerState(&rd, Some(&mut raster)).map_err(|e| e.to_string())?;
        Ok(Gpu {
            device,
            ctx,
            factory,
            dcomp,
            vs: vs.ok_or("no vertex shader")?,
            ps: ps.ok_or("no pixel shader")?,
            cb: cb.ok_or("no constants")?,
            sampler: sampler.ok_or("no sampler")?,
            raster: raster.ok_or("no rasterizer state")?,
        })
    }
}

unsafe extern "system" fn proc(hwnd: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        _ => DefWindowProcW(hwnd, m, wp, lp),
    }
}

/// One genie on the screen: its window over `area`, the picture on the
/// card, and the swap chain its frames go to.
pub struct Genie {
    gpu: MutexGuard<'static, Slot>,
    hwnd: HWND,
    chain: IDXGISwapChain2,
    waitable: HANDLE,
    rtv: ID3D11RenderTargetView,
    pic: ID3D11ShaderResourceView,
    lines: ID3D11Texture2D,
    lines_srv: ID3D11ShaderResourceView,
    _target: IDCompositionTarget,
    _visual: IDCompositionVisual,
    area: RECT,
    pic_size: (usize, usize),
    shown: bool,
    buf: Vec<[f32; 4]>,
    last: Consts,
}

impl Genie {
    /// A genie of `pic` over `area` (screen pixels), not on the screen until
    /// its first frame. None when the card can't (or is busy with another
    /// genie): draw it on the processor.
    pub fn new(pic: &Picture, area: RECT) -> Option<Genie> {
        let (w, h) = (area.right - area.left, area.bottom - area.top);
        if w <= 0 || h <= 0 || w > 16384 || h > 16384 || pic.w == 0 || pic.h == 0 {
            return None;
        }
        let mut slot = GPU.try_lock().ok()?;
        if !ensure(&mut slot) {
            return None;
        }
        let made = {
            let Slot::Ready(gpu) = &*slot else { return None };
            unsafe { Self::parts(gpu, pic, area) }
        };
        match made {
            Ok((hwnd, chain, waitable, rtv, pic_srv, lines, lines_srv, target, visual)) => Some(Genie {
                gpu: slot,
                hwnd,
                chain,
                waitable,
                rtv,
                pic: pic_srv,
                lines,
                lines_srv,
                _target: target,
                _visual: visual,
                area,
                pic_size: (pic.w, pic.h),
                shown: false,
                buf: Vec::new(),
                last: Consts::default(),
            }),
            Err(e) => {
                crate::config::log(&format!("minimise: genie on the processor this time ({e})"));
                // A device that went away (a driver update) is made again next time.
                if let Slot::Ready(gpu) = &*slot {
                    if unsafe { gpu.device.GetDeviceRemovedReason() }.is_err() {
                        *slot = Slot::Untried;
                    }
                }
                None
            }
        }
    }

    #[allow(clippy::type_complexity)]
    unsafe fn parts(
        gpu: &Gpu,
        pic: &Picture,
        area: RECT,
    ) -> windows::core::Result<(
        HWND,
        IDXGISwapChain2,
        HANDLE,
        ID3D11RenderTargetView,
        ID3D11ShaderResourceView,
        ID3D11Texture2D,
        ID3D11ShaderResourceView,
        IDCompositionTarget,
        IDCompositionVisual,
    )> {
        let (w, h) = ((area.right - area.left) as u32, (area.bottom - area.top) as u32);
        // The picture, with its smaller copies made on the card.
        let desc = D3D11_TEXTURE2D_DESC {
            Width: pic.w as u32,
            Height: pic.h as u32,
            MipLevels: 0,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: D3D11_RESOURCE_MISC_GENERATE_MIPS.0 as u32,
        };
        let mut tex = None;
        gpu.device.CreateTexture2D(&desc, None, Some(&mut tex))?;
        let tex = tex.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
        gpu.ctx.UpdateSubresource(&tex, 0, None, pic.px.as_ptr() as *const c_void, (pic.w * 4) as u32, 0);
        let mut pic_srv = None;
        gpu.device.CreateShaderResourceView(&tex, None, Some(&mut pic_srv))?;
        let pic_srv = pic_srv.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
        gpu.ctx.GenerateMips(&pic_srv);

        // The lines, rewritten every frame.
        let n = w.max(h);
        let ld = D3D11_TEXTURE2D_DESC {
            Width: n,
            Height: 1,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DYNAMIC,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
            MiscFlags: 0,
        };
        let mut lines = None;
        gpu.device.CreateTexture2D(&ld, None, Some(&mut lines))?;
        let lines = lines.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
        let mut lines_srv = None;
        gpu.device.CreateShaderResourceView(&lines, None, Some(&mut lines_srv))?;
        let lines_srv = lines_srv.ok_or_else(|| windows::core::Error::from(E_FAIL))?;

        // Its window: no bitmap of its own (it shows the swap chain), never
        // activated, and clicks go through it (layered and transparent).
        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc),
            hInstance: instance,
            lpszClassName: w!("CascadeMinGenie"),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let ex = WS_EX_NOREDIRECTIONBITMAP
            | WS_EX_LAYERED
            | WS_EX_TRANSPARENT
            | WS_EX_TOPMOST
            | WS_EX_TOOLWINDOW
            | WS_EX_NOACTIVATE;
        let hwnd = CreateWindowExW(
            ex,
            w!("CascadeMinGenie"),
            w!(""),
            WS_POPUP,
            area.left,
            area.top,
            w as i32,
            h as i32,
            None,
            None,
            Some(instance),
            None,
        )?;
        let parts = (|| {
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
            let off = BOOL(1);
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, &off as *const _ as *const c_void, 4);
            let sd = DXGI_SWAP_CHAIN_DESC1 {
                Width: w,
                Height: h,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                Stereo: false.into(),
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                Flags: DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 as u32,
            };
            let chain: IDXGISwapChain2 = gpu.factory.CreateSwapChainForComposition(&gpu.device, &sd, None)?.cast()?;
            // One frame queued at most: each is drawn for the refresh it shows at.
            chain.SetMaximumFrameLatency(1)?;
            let waitable = chain.GetFrameLatencyWaitableObject();
            let back: ID3D11Texture2D = chain.GetBuffer(0)?;
            let mut rtv = None;
            gpu.device.CreateRenderTargetView(&back, None, Some(&mut rtv))?;
            let rtv = rtv.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
            let target = gpu.dcomp.CreateTargetForHwnd(hwnd, true)?;
            let visual = gpu.dcomp.CreateVisual()?;
            visual.SetContent(&chain)?;
            target.SetRoot(&visual)?;
            Ok((chain, waitable, rtv, target, visual))
        })();
        match parts {
            Ok((chain, waitable, rtv, target, visual)) => {
                Ok((hwnd, chain, waitable, rtv, pic_srv, lines, lines_srv, target, visual))
            }
            Err(e) => {
                let _ = DestroyWindow(hwnd);
                Err(e)
            }
        }
    }

    fn gpu(&self) -> &Gpu {
        match &*self.gpu {
            Slot::Ready(g) => g,
            // Never: a genie is only made with a ready device, and keeps the lock.
            _ => unreachable!("genie without a device"),
        }
    }

    /// Waits until the next frame can go to the screen (once a refresh).
    pub fn wait(&self) {
        if !self.waitable.is_invalid() {
            unsafe {
                let _ = WaitForSingleObjectEx(self.waitable, 100, true);
            }
        }
    }

    /// Draws the genie of the window that's at `place` (`pic` is the size it
    /// was taken at) `t` of the way into `button` past `edge`, at `opacity`,
    /// and puts it on the screen at the next refresh. The first frame also
    /// shows the window. False if the card failed (nothing more to draw).
    pub fn frame(&mut self, place: Rect, button: Rect, edge: Edge, t: f32, opacity: f32) -> bool {
        let (aw, ah) = (self.area.right - self.area.left, self.area.bottom - self.area.top);
        let rows = edge.rows();
        let n = if rows { ah } else { aw } as usize;
        let (pw, ph) = self.pic_size;
        let len = if rows { ph } else { pw };
        let lines = GenieLines::new(place, button, edge, t);
        let (ox, oy) = (self.area.left as f32, self.area.top as f32);
        let (along0, across0) = if rows { (oy, ox) } else { (ox, oy) };
        self.buf.clear();
        self.buf.extend((0..n).map(|i| match lines.at(along0 + i as f32 + 0.5) {
            Some(ln) => {
                // Which line of the picture: the middle of the nearest one,
                // so it's 1:1 and sharp where it isn't squeezed.
                let k = if edge.far_first() { ln.from } else { 1.0 - ln.from };
                let row = ((k * len as f32) as usize).min(len - 1);
                [ln.l - across0, ln.r - across0, (row as f32 + 0.5) / len as f32, 1.0]
            }
            None => [0.0; 4],
        }));
        let c = Consts {
            pic: [pw as f32, ph as f32],
            rows: f32::from(u8::from(rows)),
            opacity,
            count: n as f32,
            pad: [0.0; 3],
        };
        self.last = c;
        let ok = unsafe { self.draw(&c, aw as u32, ah as u32) };
        ok && unsafe { self.present() }
    }

    /// Draws the last frame again at `opacity` (the lines are as they were).
    pub fn refade(&mut self, opacity: f32) -> bool {
        let (aw, ah) = (self.area.right - self.area.left, self.area.bottom - self.area.top);
        let c = Consts { opacity, ..self.last };
        unsafe { self.draw(&c, aw as u32, ah as u32) && self.present() }
    }

    unsafe fn draw(&self, c: &Consts, w: u32, h: u32) -> bool {
        let gpu = self.gpu();
        let ctx = &gpu.ctx;
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        if ctx.Map(&self.lines, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped)).is_err() || mapped.pData.is_null() {
            return false;
        }
        std::ptr::copy_nonoverlapping(self.buf.as_ptr(), mapped.pData as *mut [f32; 4], self.buf.len());
        ctx.Unmap(&self.lines, 0);
        if ctx.Map(&gpu.cb, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped)).is_err() || mapped.pData.is_null() {
            return false;
        }
        std::ptr::copy_nonoverlapping(c as *const Consts, mapped.pData as *mut Consts, 1);
        ctx.Unmap(&gpu.cb, 0);
        ctx.OMSetRenderTargets(Some(&[Some(self.rtv.clone())]), None);
        ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: w as f32,
            Height: h as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        }]));
        ctx.RSSetState(&gpu.raster);
        ctx.OMSetBlendState(None, None, u32::MAX);
        ctx.IASetInputLayout(None);
        ctx.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        ctx.VSSetShader(&gpu.vs, None);
        ctx.PSSetShader(&gpu.ps, None);
        ctx.PSSetConstantBuffers(0, Some(&[Some(gpu.cb.clone())]));
        ctx.PSSetSamplers(0, Some(&[Some(gpu.sampler.clone())]));
        ctx.PSSetShaderResources(0, Some(&[Some(self.pic.clone()), Some(self.lines_srv.clone())]));
        // One triangle over the whole frame: every pixel is written (see-through
        // where the genie isn't), so nothing needs clearing first.
        ctx.Draw(3, 0);
        ctx.PSSetShaderResources(0, Some(&[None, None]));
        true
    }

    unsafe fn present(&mut self) -> bool {
        if self.chain.Present(1, DXGI_PRESENT(0)).is_err() {
            return false;
        }
        if !self.shown {
            self.shown = true;
            let _ = self.gpu().dcomp.Commit();
            let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW;
            let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, flags);
        }
        true
    }
}

impl Drop for Genie {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
            if !self.waitable.is_invalid() {
                let _ = CloseHandle(self.waitable);
            }
            // Let the card finish with what's going before the next genie.
            self.gpu().ctx.ClearState();
            self.gpu().ctx.Flush();
        }
    }
}
