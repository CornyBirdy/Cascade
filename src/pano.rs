//! Photos' 360° view, drawn on the graphics card: a flat picture of a whole
//! sphere goes up once as a texture (with smaller copies of itself, so
//! nothing shimmers zoomed out), and a pixel shader works out which way each
//! pixel of the window looks and what the picture has there. The sums are
//! in `panomath`. Without a graphics card it's drawn on the processor (WARP).

use std::ffi::c_void;
use std::time::Instant;

use windows::core::{s, w, Interface, HRESULT, PCSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

use crate::panomath::{Cover, Look, View};

/// The biggest side a picture can have on the card.
pub const MOST: u32 = 16384;

const SHADERS: &str = r#"
cbuffer C : register(b0) {
    float4 cover;    // the part of the sphere the picture has: left, top, width, height
    float2 turn;     // the yaw's sine and cosine
    float2 tilt;     // the pitch's
    float2 size;     // the window's, in pixels
    float2 texel;    // one pixel of the picture
    float back;      // how far behind the middle the eye is
    float reach;     // see View::reach
    float2 pad;
};
Texture2D<float4> picture : register(t0);
SamplerState smp : register(s0);

float4 vs(uint id : SV_VertexID) : SV_Position {
    float2 uv = float2((id << 1) & 2, id & 2);
    return float4(uv * float2(2, -2) + float2(-1, 1), 0, 1);
}

// The same sums as View::look.
float4 ps(float4 pos : SV_Position) : SV_Target {
    float2 p = (pos.xy - size * 0.5) * float2(1, -1) * (2.0 * reach / min(size.x, size.y));
    float r = length(p);
    float phi = atan(r / (1.0 + back));
    float angle = phi + asin(back * sin(phi));
    float3 c = float3(p * (r > 1e-5 ? sin(angle) / r : 1.0), cos(angle));
    c = float3(c.x, c.y * tilt.y + c.z * tilt.x, c.z * tilt.y - c.y * tilt.x);
    c = float3(c.x * turn.y + c.z * turn.x, c.y, c.z * turn.y - c.x * turn.x);
    float2 uv = float2(0.5 + atan2(c.x, c.z) / 6.28318531, 0.5 - atan2(c.y, length(c.xz)) / 3.14159265);
    // Where the picture's two ends meet, neighbouring pixels are nearly a
    // whole picture apart: they're really next to each other.
    float2 gx = ddx(uv), gy = ddy(uv);
    gx.x -= round(gx.x);
    gy.x -= round(gy.x);
    float2 t = (uv - cover.xy) / cover.zw;
    if (cover.z < 0.999) {
        if (t.x < 0 || t.x > 1) return float4(0, 0, 0, 1);
        t.x = clamp(t.x, texel.x * 0.5, 1 - texel.x * 0.5);
    }
    if (cover.w < 0.999 && (t.y < 0 || t.y > 1)) return float4(0, 0, 0, 1);
    return float4(picture.SampleGrad(smp, t, gx / cover.zw, gy / cover.zw).rgb, 1);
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
    cover: [f32; 4],
    turn: [f32; 2],
    tilt: [f32; 2],
    size: [f32; 2],
    texel: [f32; 2],
    back: f32,
    reach: f32,
    pad: [f32; 2],
}

fn missing() -> windows::core::Error {
    windows::core::Error::from(E_FAIL)
}

unsafe fn build(compile: Compile, entry: PCSTR, profile: PCSTR) -> Result<Vec<u8>, String> {
    let mut code: *mut c_void = std::ptr::null_mut();
    let mut errors: *mut c_void = std::ptr::null_mut();
    let hr = compile(
        SHADERS.as_ptr() as *const c_void,
        SHADERS.len(),
        s!("pano"),
        std::ptr::null(),
        std::ptr::null_mut(),
        entry,
        profile,
        1 << 15, // D3DCOMPILE_OPTIMIZATION_LEVEL3
        0,
        &mut code,
        &mut errors,
    );
    let text = |p: *mut c_void| {
        (!p.is_null()).then(|| {
            let blob = ID3DBlob::from_raw(p);
            std::slice::from_raw_parts(blob.GetBufferPointer() as *const u8, blob.GetBufferSize()).to_vec()
        })
    };
    let errors = text(errors).map(|e| String::from_utf8_lossy(&e).into_owned()).unwrap_or_default();
    match text(code) {
        Some(code) if hr.is_ok() => Ok(code),
        _ => Err(format!("a shader didn't compile: {hr:?} {errors}")),
    }
}

/// A picture on the card.
#[derive(Clone)]
struct Texture {
    view: ID3D11ShaderResourceView,
    w: u32,
    h: u32,
}

/// A picture on its way to the card: its pixels are there, and only have to
/// be copied into place.
pub struct Upload {
    pixels: ID3D11Texture2D,
    texture: ID3D11Texture2D,
    w: u32,
    h: u32,
}

// SAFETY: a Direct3D 11 device may make textures on any thread, and what it
// made may move between threads; the context is only used by the window's.
unsafe impl Send for Upload {}

/// Makes textures on any thread (see `Upload`).
#[derive(Clone)]
pub struct Maker(ID3D11Device);

// SAFETY: as `Upload`.
unsafe impl Send for Maker {}

impl Maker {
    /// Hands `pixels` (BGRA, `w` x `h`) to the card.
    pub fn upload(&self, w: u32, h: u32, pixels: &[u8]) -> windows::core::Result<Upload> {
        if w == 0 || h == 0 || w > MOST || h > MOST || pixels.len() < w as usize * h as usize * 4 {
            return Err(missing());
        }
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_IMMUTABLE,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let data = D3D11_SUBRESOURCE_DATA {
            pSysMem: pixels.as_ptr() as *const c_void,
            SysMemPitch: w * 4,
            SysMemSlicePitch: 0,
        };
        let whole = D3D11_TEXTURE2D_DESC {
            MipLevels: 0,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
            MiscFlags: D3D11_RESOURCE_MISC_GENERATE_MIPS.0 as u32,
            ..desc
        };
        let (mut a, mut b) = (None, None);
        // SAFETY: `pixels` holds every row the card is told to read (checked above).
        unsafe {
            self.0.CreateTexture2D(&desc, Some(&data), Some(&mut a))?;
            self.0.CreateTexture2D(&whole, None, Some(&mut b))?;
        }
        Ok(Upload { pixels: a.ok_or_else(missing)?, texture: b.ok_or_else(missing)?, w, h })
    }
}

/// The device and what every frame is drawn with.
struct Gpu {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    cb: ID3D11Buffer,
    sampler: ID3D11SamplerState,
    raster: ID3D11RasterizerState,
}

impl Gpu {
    fn new(driver: D3D_DRIVER_TYPE) -> Result<Gpu, String> {
        unsafe {
            let dll = LoadLibraryW(w!("d3dcompiler_47.dll")).map_err(|e| format!("no shader compiler: {e}"))?;
            let f = GetProcAddress(dll, s!("D3DCompile")).ok_or("no D3DCompile")?;
            // SAFETY: it is d3dcompiler_47's D3DCompile, which has this signature.
            let compile = std::mem::transmute::<unsafe extern "system" fn() -> isize, Compile>(f);
            let vs_code = build(compile, s!("vs"), s!("vs_5_0"))?;
            let ps_code = build(compile, s!("ps"), s!("ps_5_0"))?;
            let (mut device, mut ctx) = (None, None);
            D3D11CreateDevice(
                None,
                driver,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut ctx),
            )
            .map_err(|e| format!("no Direct3D 11 device: {e}"))?;
            let device: ID3D11Device = device.ok_or("no device")?;
            Self::parts(&device, ctx.ok_or("no context")?, &vs_code, &ps_code).map_err(|e| e.to_string())
        }
    }

    unsafe fn parts(
        device: &ID3D11Device,
        ctx: ID3D11DeviceContext,
        vs_code: &[u8],
        ps_code: &[u8],
    ) -> windows::core::Result<Gpu> {
        let (mut vs, mut ps, mut cb, mut sampler, mut raster) = (None, None, None, None, None);
        device.CreateVertexShader(vs_code, None, Some(&mut vs))?;
        device.CreatePixelShader(ps_code, None, Some(&mut ps))?;
        let bd = D3D11_BUFFER_DESC {
            ByteWidth: std::mem::size_of::<Consts>() as u32,
            Usage: D3D11_USAGE_DYNAMIC,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
            ..Default::default()
        };
        device.CreateBuffer(&bd, None, Some(&mut cb))?;
        let sd = D3D11_SAMPLER_DESC {
            Filter: D3D11_FILTER_ANISOTROPIC,
            // The picture's left and right ends meet.
            AddressU: D3D11_TEXTURE_ADDRESS_WRAP,
            AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            MipLODBias: 0.0,
            MaxAnisotropy: 16,
            ComparisonFunc: D3D11_COMPARISON_NEVER,
            BorderColor: [0.0; 4],
            MinLOD: 0.0,
            MaxLOD: f32::MAX,
        };
        device.CreateSamplerState(&sd, Some(&mut sampler))?;
        let rd = D3D11_RASTERIZER_DESC {
            FillMode: D3D11_FILL_SOLID,
            CullMode: D3D11_CULL_NONE,
            DepthClipEnable: true.into(),
            ..Default::default()
        };
        device.CreateRasterizerState(&rd, Some(&mut raster))?;
        Ok(Gpu {
            device: device.clone(),
            ctx,
            vs: vs.ok_or_else(missing)?,
            ps: ps.ok_or_else(missing)?,
            cb: cb.ok_or_else(missing)?,
            sampler: sampler.ok_or_else(missing)?,
            raster: raster.ok_or_else(missing)?,
        })
    }

    /// Puts an uploaded picture in place and makes its smaller copies.
    fn finish(&self, up: Upload) -> windows::core::Result<Texture> {
        unsafe {
            let mut view = None;
            self.device.CreateShaderResourceView(&up.texture, None, Some(&mut view))?;
            let view = view.ok_or_else(missing)?;
            self.ctx.CopySubresourceRegion(&up.texture, 0, 0, 0, 0, &up.pixels, 0, None);
            self.ctx.GenerateMips(&view);
            Ok(Texture { view, w: up.w, h: up.h })
        }
    }

    /// Draws what `view` sees of `pic` over the whole of `to` (`w` x `h`).
    fn draw(
        &self,
        to: &ID3D11RenderTargetView,
        (w, h): (u32, u32),
        pic: &Texture,
        cover: Cover,
        view: &View,
    ) -> windows::core::Result<()> {
        let pair = |a: f32| {
            let (s, c) = a.sin_cos();
            [s, c]
        };
        let c = Consts {
            cover: [cover.left, cover.top, cover.width, cover.height],
            turn: pair(view.yaw),
            tilt: pair(view.pitch),
            size: [w as f32, h as f32],
            texel: [1.0 / pic.w as f32, 1.0 / pic.h as f32],
            back: view.back(),
            reach: view.reach(),
            pad: [0.0; 2],
        };
        let ctx = &self.ctx;
        unsafe {
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&self.cb, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))?;
            // SAFETY: the buffer was made the size of `Consts`.
            std::ptr::copy_nonoverlapping(&c, mapped.pData as *mut Consts, 1);
            ctx.Unmap(&self.cb, 0);
            ctx.OMSetRenderTargets(Some(&[Some(to.clone())]), None);
            ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: w as f32,
                Height: h as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]));
            ctx.RSSetState(&self.raster);
            ctx.IASetInputLayout(None);
            ctx.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.VSSetShader(&self.vs, None);
            ctx.PSSetShader(&self.ps, None);
            ctx.PSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
            ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            ctx.PSSetShaderResources(0, Some(&[Some(pic.view.clone())]));
            ctx.Draw(3, 0);
            ctx.PSSetShaderResources(0, Some(&[None]));
        }
        Ok(())
    }
}

/// The 360° view in a window of its own.
pub struct Sphere {
    gpu: Gpu,
    chain: IDXGISwapChain1,
    target: Option<ID3D11RenderTargetView>,
    size: (u32, u32),
    pic: Texture,
    cover: Cover,
    pub look: Look,
    /// When the last frame was drawn, while it's moving.
    last: Option<Instant>,
}

impl Sphere {
    /// Shows `pixels` (BGRA, `w` x `h`) in `hwnd`, which it draws all of.
    pub fn new(hwnd: HWND, (w, h, pixels): (u32, u32, &[u8]), cover: Cover, moves: bool) -> Result<Sphere, String> {
        let gpu = Gpu::new(D3D_DRIVER_TYPE_HARDWARE).or_else(|e| {
            crate::config::log(&format!("photos: the 360 view is drawn on the processor ({e})"));
            Gpu::new(D3D_DRIVER_TYPE_WARP)
        })?;
        let made = || -> windows::core::Result<_> {
            let pic = gpu.finish(Maker(gpu.device.clone()).upload(w, h, pixels)?)?;
            unsafe {
                let dxgi: IDXGIDevice1 = gpu.device.cast()?;
                // One frame queued at most, so the picture stays with the pointer.
                let _ = dxgi.SetMaximumFrameLatency(1);
                let factory: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
                let sd = DXGI_SWAP_CHAIN_DESC1 {
                    Width: 8,
                    Height: 8,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                    BufferCount: 2,
                    Scaling: DXGI_SCALING_STRETCH,
                    SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                    AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                    ..Default::default()
                };
                let chain = factory.CreateSwapChainForHwnd(&gpu.device, hwnd, &sd, None, None)?;
                let _ = factory.MakeWindowAssociation(hwnd, DXGI_MWA_NO_WINDOW_CHANGES | DXGI_MWA_NO_ALT_ENTER);
                Ok((pic, chain))
            }
        };
        let (pic, chain) = made().map_err(|e| e.to_string())?;
        Ok(Sphere { gpu, chain, target: None, size: (8, 8), pic, cover, look: Look::new(moves), last: None })
    }

    pub fn maker(&self) -> Maker {
        Maker(self.gpu.device.clone())
    }

    /// Shows another picture, looking where it starts.
    pub fn set(&mut self, (w, h, pixels): (u32, u32, &[u8]), cover: Cover, moves: bool) -> Result<(), String> {
        let up = self.maker().upload(w, h, pixels).map_err(|e| e.to_string())?;
        self.sharpen(up)?;
        self.cover = cover;
        self.look = Look::new(moves);
        Ok(())
    }

    /// Puts a sharper copy of the same picture in its place.
    pub fn sharpen(&mut self, up: Upload) -> Result<(), String> {
        self.pic = self.gpu.finish(up).map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Draws a frame `w` x `h` and shows it at the screen's next refresh:
    /// whether the view is still moving, or an error if the card went away.
    pub fn frame(&mut self, w: u32, h: u32) -> Result<bool, String> {
        if w == 0 || h == 0 {
            return Ok(false);
        }
        let now = Instant::now();
        let dt = self.last.map_or(1.0 / 60.0, |t| (now - t).as_secs_f32().min(0.1));
        let moving = self.look.step(dt);
        self.last = moving.then_some(now);
        self.draw(w, h).map_err(|e| e.to_string())?;
        Ok(moving)
    }

    fn draw(&mut self, w: u32, h: u32) -> windows::core::Result<()> {
        unsafe {
            if self.size != (w, h) || self.target.is_none() {
                // Nothing may hold the old frames when they're resized.
                self.target = None;
                self.gpu.ctx.ClearState();
                self.chain.ResizeBuffers(0, w, h, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0))?;
                self.size = (w, h);
                let buf: ID3D11Texture2D = self.chain.GetBuffer(0)?;
                let mut target = None;
                self.gpu.device.CreateRenderTargetView(&buf, None, Some(&mut target))?;
                self.target = target;
            }
            let target = self.target.as_ref().ok_or_else(missing)?;
            self.gpu.draw(target, (w, h), &self.pic, self.cover, &self.look.now)?;
            self.chain.Present(1, DXGI_PRESENT(0)).ok()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    /// What the shader draws of `px`, as BGRA rows (on the processor, so it
    /// needs no graphics card).
    fn shot(gpu: &Gpu, pic: &Texture, cover: Cover, view: &View, w: u32, h: u32) -> Vec<[u8; 4]> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let read = D3D11_TEXTURE2D_DESC {
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..desc
        };
        unsafe {
            let (mut tex, mut copy, mut rtv) = (None, None, None);
            gpu.device.CreateTexture2D(&desc, None, Some(&mut tex)).unwrap();
            gpu.device.CreateTexture2D(&read, None, Some(&mut copy)).unwrap();
            let (tex, copy) = (tex.unwrap(), copy.unwrap());
            gpu.device.CreateRenderTargetView(&tex, None, Some(&mut rtv)).unwrap();
            gpu.draw(&rtv.unwrap(), (w, h), pic, cover, view).unwrap();
            gpu.ctx.CopyResource(&copy, &tex);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            gpu.ctx.Map(&copy, 0, D3D11_MAP_READ, 0, Some(&mut m)).unwrap();
            let mut out = Vec::new();
            for y in 0..h {
                let row = (m.pData as *const u8).add((y * m.RowPitch) as usize) as *const [u8; 4];
                out.extend_from_slice(std::slice::from_raw_parts(row, w as usize));
            }
            gpu.ctx.Unmap(&copy, 0);
            out
        }
    }

    /// A sphere whose colours say where on it they are: blue goes up and
    /// down once round (so its ends meet), green runs from top to bottom.
    fn colour(u: f32, v: f32) -> (f32, f32) {
        (127.5 + 127.5 * (u * 2.0 * PI).sin(), v * 255.0)
    }

    fn globe(w: u32, h: u32, cover: Cover) -> Vec<u8> {
        let at = |i: u32, n: u32, from: f32, len: f32| from + len * (i as f32 + 0.5) / n as f32;
        (0..h)
            .flat_map(|y| (0..w).map(move |x| (x, y)))
            .flat_map(|(x, y)| {
                let (b, g) = colour(at(x, w, cover.left, cover.width), at(y, h, cover.top, cover.height));
                [b.round() as u8, g.round() as u8, 200, 255]
            })
            .collect()
    }

    #[test]
    fn the_shader_sees_what_the_sums_say() {
        let gpu = Gpu::new(D3D_DRIVER_TYPE_WARP).unwrap();
        let up = Maker(gpu.device.clone()).upload(1024, 512, &globe(1024, 512, Cover::ALL)).unwrap();
        let whole = gpu.finish(up).unwrap();
        let (w, h) = (160u32, 90u32);
        let views = [
            View::START,
            // Across where the picture's ends meet.
            View { yaw: PI, ..View::START },
            View { yaw: -2.0, pitch: 0.7, fov: 0.6 },
            // Straight down, zoomed right out: the little planet.
            View { yaw: 0.4, pitch: -PI / 2.0, fov: 4.2 },
        ];
        for view in views {
            let px = shot(&gpu, &whole, Cover::ALL, &view, w, h);
            for (x, y) in [(0, 0), (80, 45), (81, 44), (159, 89), (30, 70), (140, 10), (79, 3)] {
                let half = h as f32 / 2.0;
                let (sx, sy) = ((x as f32 + 0.5 - w as f32 / 2.0) / half, (h as f32 / 2.0 - y as f32 - 0.5) / half);
                let (u, v) = view.look(sx, sy);
                let (b, g) = colour(u, v);
                let got = px[(y * w + x) as usize];
                // Right by a pole one pixel takes in many ways round.
                let round = if (0.05..0.95).contains(&v) { (got[0] as f32 - b).abs() } else { 0.0 };
                let off = round.max((got[1] as f32 - g).abs());
                assert!(off < 5.0 && got[2] == 200, "{view:?} at {x},{y}: {got:?}, not {b},{g}");
            }
        }
        // No seam behind you: neighbours across it are nearly the same.
        let back = shot(&gpu, &whole, Cover::ALL, &View { yaw: PI, ..View::START }, w, h);
        for pair in back[(45 * w) as usize..(46 * w) as usize].windows(2) {
            assert!(pair[0][0].abs_diff(pair[1][0]) < 8, "{pair:?}");
        }
        // Part of a sphere: what it hasn't got is black.
        let part = Cover { left: 0.25, top: 0.25, width: 0.5, height: 0.5 };
        let pic = gpu.finish(Maker(gpu.device.clone()).upload(512, 256, &globe(512, 256, part)).unwrap()).unwrap();
        let ahead = shot(&gpu, &pic, part, &View::START, w, h);
        assert_eq!(ahead[(45 * w + 80) as usize][2], 200);
        let behind = shot(&gpu, &pic, part, &View { yaw: PI, ..View::START }, w, h);
        assert_eq!(behind[(45 * w + 80) as usize], [0, 0, 0, 255]);
    }

    #[test]
    fn draws_in_a_window() {
        use windows::Win32::UI::WindowsAndMessaging::*;
        unsafe {
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!(""),
                WS_POPUP,
                0,
                0,
                320,
                200,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let px = globe(1024, 512, Cover::ALL);
            let mut s = Sphere::new(hwnd, (1024, 512, &px), Cover::ALL, true).unwrap();
            // Settles in, across a resize, then rests.
            assert!(s.frame(320, 200).unwrap());
            assert!(s.frame(300, 180).unwrap());
            let more = (0..2000).take_while(|_| s.frame(300, 180).unwrap()).count();
            assert!(more < 1999, "never came to rest");
            let up = s.maker().upload(2048, 1024, &globe(2048, 1024, Cover::ALL)).unwrap();
            s.sharpen(up).unwrap();
            assert!(!s.frame(300, 180).unwrap());
            assert!(s.maker().upload(64, 32, &[0; 16]).is_err(), "too few pixels");
            let _ = DestroyWindow(hwnd);
        }
    }
}
