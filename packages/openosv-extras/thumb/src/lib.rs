//! Explorer thumbnail handler for DJI Osmo 360 .OSV files.
//! Pulls the JPEG cover embedded in the file; never touches the media data.

pub mod cover;

/// Decode a JPEG and scale it so its longest side is at most `max_dim`.
/// Returns (width, height, BGRA pixels, top-down).
pub fn decode_scaled(jpeg: &[u8], max_dim: u32) -> Option<(u32, u32, Vec<u8>)> {
    let mut dec = jpeg_decoder::Decoder::new(std::io::Cursor::new(jpeg));
    let px = dec.decode().ok()?;
    let info = dec.info()?;
    let (w, h) = (info.width as usize, info.height as usize);
    let rgb: Vec<[u8; 3]> = match info.pixel_format {
        jpeg_decoder::PixelFormat::RGB24 => px.as_chunks::<3>().0.to_vec(),
        jpeg_decoder::PixelFormat::L8 => px.iter().map(|&g| [g, g, g]).collect(),
        _ => return None,
    };
    if rgb.len() != w * h || w == 0 || h == 0 {
        return None;
    }

    let max_dim = max_dim.max(16) as f32;
    let scale = (max_dim / w.max(h) as f32).min(1.0);
    let (nw, nh) = (((w as f32 * scale).round() as usize).max(1), ((h as f32 * scale).round() as usize).max(1));

    let mut out = vec![255u8; nw * nh * 4];
    for y in 0..nh {
        let fy = (y as f32 + 0.5) / scale - 0.5;
        let y0 = fy.floor().clamp(0.0, (h - 1) as f32) as usize;
        let y1 = (y0 + 1).min(h - 1);
        let ty = (fy - y0 as f32).clamp(0.0, 1.0);
        for x in 0..nw {
            let fx = (x as f32 + 0.5) / scale - 0.5;
            let x0 = fx.floor().clamp(0.0, (w - 1) as f32) as usize;
            let x1 = (x0 + 1).min(w - 1);
            let tx = (fx - x0 as f32).clamp(0.0, 1.0);
            let mut c = [0f32; 3];
            for k in 0..3 {
                let a = rgb[y0 * w + x0][k] as f32 * (1.0 - tx) + rgb[y0 * w + x1][k] as f32 * tx;
                let b = rgb[y1 * w + x0][k] as f32 * (1.0 - tx) + rgb[y1 * w + x1][k] as f32 * tx;
                c[k] = a * (1.0 - ty) + b * ty;
            }
            let o = (y * nw + x) * 4;
            out[o] = c[2] as u8; // B
            out[o + 1] = c[1] as u8; // G
            out[o + 2] = c[0] as u8; // R
        }
    }
    Some((nw as u32, nh as u32, out))
}

#[cfg(windows)]
mod com {
    use super::{cover, decode_scaled};
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use windows::core::{implement, Interface, Result, GUID, HRESULT};
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::*;
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Shell::PropertiesSystem::{IInitializeWithStream, IInitializeWithStream_Impl};
    use windows::Win32::UI::Shell::{
        IExtractIconW, IExtractIconW_Impl, IThumbnailProvider, IThumbnailProvider_Impl, WTSAT_RGB, WTS_ALPHATYPE,
    };
    use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, HICON, ICONINFO};

    /// CLSID of the OpenOSV thumbnail handler. Keep in sync with install.ps1.
    pub const CLSID_OSV_THUMB: GUID = GUID::from_u128(0x6b1f0f5a_7c1e_4a58_9a43_0e5a1b9c0d21);
    /// CLSID of the (optional) icon handler used by Details/List view. Keep in sync with Install.ps1.
    pub const CLSID_OSV_ICON: GUID = GUID::from_u128(0x6b1f0f5a_7c1e_4a58_9a43_0e5a1b9c0d22);

    struct StreamReader(IStream);

    impl cover::ReadAt for StreamReader {
        fn len(&self) -> u64 {
            let mut st = STATSTG::default();
            unsafe {
                if self.0.Stat(&mut st, STATFLAG_NONAME).is_ok() {
                    st.cbSize
                } else {
                    0
                }
            }
        }
        fn read_at(&self, off: u64, buf: &mut [u8]) -> usize {
            unsafe {
                if self.0.Seek(off as i64, STREAM_SEEK_SET, None).is_err() {
                    return 0;
                }
                let mut total = 0usize;
                while total < buf.len() {
                    let mut got = 0u32;
                    let want = (buf.len() - total).min(1 << 20) as u32;
                    let hr = self.0.Read(buf[total..].as_mut_ptr() as *mut c_void, want, Some(&mut got));
                    if hr.is_err() || got == 0 {
                        break;
                    }
                    total += got as usize;
                }
                total
            }
        }
    }

    #[implement(IThumbnailProvider, IInitializeWithStream)]
    struct Provider {
        stream: RefCell<Option<IStream>>,
    }

    impl IInitializeWithStream_Impl for Provider_Impl {
        fn Initialize(&self, pstream: Option<&IStream>, _grfmode: u32) -> Result<()> {
            match pstream {
                Some(s) => {
                    *self.stream.borrow_mut() = Some(s.clone());
                    Ok(())
                }
                None => Err(E_INVALIDARG.into()),
            }
        }
    }

    impl IThumbnailProvider_Impl for Provider_Impl {
        fn GetThumbnail(&self, cx: u32, phbmp: *mut HBITMAP, pdwalpha: *mut WTS_ALPHATYPE) -> Result<()> {
            match catch_unwind(AssertUnwindSafe(|| self.get_thumbnail(cx, phbmp, pdwalpha))) {
                Ok(r) => r,
                Err(_) => Err(E_FAIL.into()),
            }
        }
    }

    impl Provider_Impl {
        fn get_thumbnail(&self, cx: u32, phbmp: *mut HBITMAP, pdwalpha: *mut WTS_ALPHATYPE) -> Result<()> {
            let stream = self.stream.borrow().clone().ok_or_else(|| windows::core::Error::from(E_UNEXPECTED))?;
            let reader = StreamReader(stream);
            let jpeg = cover::find_cover(&reader).ok_or_else(|| windows::core::Error::from(E_FAIL))?;
            let (w, h, bgra) = decode_scaled(&jpeg, cx).ok_or_else(|| windows::core::Error::from(E_FAIL))?;

            let mut bmi = BITMAPINFO::default();
            bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = w as i32;
            bmi.bmiHeader.biHeight = -(h as i32); // top-down
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB.0;
            unsafe {
                let mut bits: *mut c_void = std::ptr::null_mut();
                let hbm = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)?;
                if bits.is_null() {
                    return Err(E_OUTOFMEMORY.into());
                }
                std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits as *mut u8, bgra.len());
                *phbmp = hbm;
                *pdwalpha = WTSAT_RGB;
            }
            Ok(())
        }
    }

    // ---------- icon handler (small icons: Details / List view) ----------

    fn make_icon(jpeg: &[u8], size: u32) -> Option<HICON> {
        let size = if size == 0 { 32 } else { size.min(256) };
        let (w, h, bgra) = decode_scaled(jpeg, size)?;
        let (w, h, s) = (w as usize, h as usize, size as usize);
        let mut canvas = vec![0u8; s * s * 4]; // transparent
        let (ox, oy) = ((s - w.min(s)) / 2, (s - h.min(s)) / 2);
        for y in 0..h.min(s) {
            let dst = ((oy + y) * s + ox) * 4;
            let src = y * w * 4;
            let n = w.min(s) * 4;
            canvas[dst..dst + n].copy_from_slice(&bgra[src..src + n]);
        }
        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = s as i32;
        bmi.bmiHeader.biHeight = -(s as i32);
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB.0;
        unsafe {
            let mut bits: *mut c_void = std::ptr::null_mut();
            let color = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
            if bits.is_null() {
                let _ = DeleteObject(color);
                return None;
            }
            std::ptr::copy_nonoverlapping(canvas.as_ptr(), bits as *mut u8, canvas.len());
            let mask = CreateBitmap(s as i32, s as i32, 1, 1, None);
            let info = ICONINFO { fIcon: TRUE, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
            let icon = CreateIconIndirect(&info).ok();
            let _ = DeleteObject(color);
            let _ = DeleteObject(mask);
            icon
        }
    }

    #[implement(IExtractIconW, IPersistFile)]
    struct IconProv {
        path: RefCell<Option<std::path::PathBuf>>,
        cover: RefCell<Option<Vec<u8>>>,
    }

    impl IPersist_Impl for IconProv_Impl {
        fn GetClassID(&self) -> Result<GUID> {
            Ok(CLSID_OSV_ICON)
        }
    }

    impl IPersistFile_Impl for IconProv_Impl {
        fn IsDirty(&self) -> HRESULT {
            S_FALSE
        }
        fn Load(&self, pszfilename: &PCWSTR, _dwmode: STGM) -> Result<()> {
            let p = unsafe { pszfilename.to_string() }.map_err(|_| windows::core::Error::from(E_INVALIDARG))?;
            *self.path.borrow_mut() = Some(std::path::PathBuf::from(p));
            Ok(())
        }
        fn Save(&self, _pszfilename: &PCWSTR, _fremember: BOOL) -> Result<()> {
            Err(E_NOTIMPL.into())
        }
        fn SaveCompleted(&self, _pszfilename: &PCWSTR) -> Result<()> {
            Ok(())
        }
        fn GetCurFile(&self) -> Result<PWSTR> {
            Err(E_NOTIMPL.into())
        }
    }

    impl IExtractIconW_Impl for IconProv_Impl {
        fn GetIconLocation(
            &self,
            _uflags: u32,
            psziconfile: PWSTR,
            cchmax: u32,
            piindex: *mut i32,
            pwflags: *mut u32,
        ) -> Result<()> {
            let found = catch_unwind(AssertUnwindSafe(|| {
                let path = self.path.borrow().clone()?;
                cover::find_cover(&cover::FileAt(path))
            }))
            .ok()
            .flatten();
            match found {
                Some(jpeg) => {
                    *self.cover.borrow_mut() = Some(jpeg);
                    unsafe {
                        if cchmax >= 2 && !psziconfile.is_null() {
                            *psziconfile.0 = b'*' as u16;
                            *psziconfile.0.add(1) = 0;
                        }
                        if !piindex.is_null() {
                            *piindex = 0;
                        }
                        // GIL_NOTFILENAME (0x8) | GIL_PERINSTANCE (0x2): every file has its own icon.
                        if !pwflags.is_null() {
                            *pwflags = 0x8 | 0x2;
                        }
                    }
                    Ok(())
                }
                None => Err(S_FALSE.into()), // let Explorer use the normal icon
            }
        }

        fn Extract(
            &self,
            _pszfile: &PCWSTR,
            _niconindex: u32,
            phiconlarge: *mut HICON,
            phiconsmall: *mut HICON,
            nicontosize: u32,
        ) -> Result<()> {
            let jpeg = match self.cover.borrow().clone() {
                Some(j) => j,
                None => return Err(S_FALSE.into()),
            };
            let (large, small) = (nicontosize & 0xFFFF, nicontosize >> 16);
            let made = catch_unwind(AssertUnwindSafe(|| (make_icon(&jpeg, large), make_icon(&jpeg, small)))).ok();
            match made {
                Some((l, s)) if l.is_some() || s.is_some() => unsafe {
                    if !phiconlarge.is_null() {
                        *phiconlarge = l.unwrap_or_default();
                    }
                    if !phiconsmall.is_null() {
                        *phiconsmall = s.unwrap_or_default();
                    }
                    Ok(())
                },
                _ => Err(S_FALSE.into()),
            }
        }
    }

    #[implement(IClassFactory)]
    struct Factory {
        icon: bool,
    }

    impl IClassFactory_Impl for Factory_Impl {
        fn CreateInstance(
            &self,
            punkouter: Option<&windows::core::IUnknown>,
            riid: *const GUID,
            ppvobject: *mut *mut c_void,
        ) -> Result<()> {
            if punkouter.is_some() {
                return Err(CLASS_E_NOAGGREGATION.into());
            }
            let p: windows::core::IUnknown = if self.icon {
                IconProv { path: RefCell::new(None), cover: RefCell::new(None) }.into()
            } else {
                Provider { stream: RefCell::new(None) }.into()
            };
            unsafe { p.query(riid, ppvobject).ok() }
        }
        fn LockServer(&self, _flock: BOOL) -> Result<()> {
            Ok(())
        }
    }

    #[no_mangle]
    pub unsafe extern "system" fn DllGetClassObject(
        rclsid: *const GUID,
        riid: *const GUID,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if rclsid.is_null() || riid.is_null() || ppv.is_null() {
            return E_INVALIDARG;
        }
        let icon = if *rclsid == CLSID_OSV_THUMB {
            false
        } else if *rclsid == CLSID_OSV_ICON {
            true
        } else {
            return CLASS_E_CLASSNOTAVAILABLE;
        };
        let f: IClassFactory = Factory { icon }.into();
        f.query(riid, ppv)
    }

    #[no_mangle]
    pub extern "system" fn DllCanUnloadNow() -> HRESULT {
        S_FALSE
    }
}
