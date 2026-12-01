//! The colour picker's eyedropper: the screen, frozen, over every monitor,
//! with a magnifier by the pointer. Click a pixel to take its colour; Esc or
//! a right-click gives up.

use std::cell::RefCell;

use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{SetFocus, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::*;

struct Shot {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    w: i32,
    h: i32,
    /// The pixels, BGRA top-down, for reading a colour.
    px: Vec<u8>,
    at: (i32, i32),
    picked: Option<Option<[u8; 3]>>,
}

thread_local! {
    static SHOT: RefCell<Option<Shot>> = const { RefCell::new(None) };
}

fn colour_at(s: &Shot, x: i32, y: i32) -> [u8; 3] {
    let (x, y) = (x.clamp(0, s.w - 1) as usize, y.clamp(0, s.h - 1) as usize);
    let i = (y * s.w as usize + x) * 4;
    [s.px[i + 2], s.px[i + 1], s.px[i]]
}

unsafe fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let dc = BeginPaint(hwnd, &mut ps);
    SHOT.with(|s| {
        let s = s.borrow();
        let Some(s) = s.as_ref() else { return };
        // Drawn into a buffer first, so the magnifier doesn't flicker.
        let mem = CreateCompatibleDC(Some(dc));
        let buf = CreateCompatibleBitmap(dc, s.w, s.h);
        let old = SelectObject(mem, buf.into());
        let _ = BitBlt(mem, 0, 0, s.w, s.h, Some(s.dc), 0, 0, SRCCOPY);
        let (cx, cy) = s.at;
        // The magnifier: 11 x 11 pixels, 12 times as big, beside the pointer.
        const ZOOM: i32 = 12;
        const CELLS: i32 = 11;
        let size = ZOOM * CELLS;
        let mut mx = cx + 24;
        let mut my = cy + 24;
        if mx + size > s.w {
            mx = cx - 24 - size;
        }
        if my + size + 30 > s.h {
            my = cy - 24 - size - 30;
        }
        let _ = SetStretchBltMode(mem, COLORONCOLOR);
        let _ = StretchBlt(mem, mx, my, size, size, Some(s.dc), cx - CELLS / 2, cy - CELLS / 2, CELLS, CELLS, SRCCOPY);
        let frame = CreatePen(PS_SOLID, 2, COLORREF(0x00FFFFFF));
        let oldpen = SelectObject(mem, frame.into());
        let oldbrush = SelectObject(mem, GetStockObject(NULL_BRUSH));
        let _ = Rectangle(mem, mx, my, mx + size, my + size);
        // The middle pixel, outlined.
        let c0 = mx + (CELLS / 2) * ZOOM;
        let c1 = my + (CELLS / 2) * ZOOM;
        let _ = Rectangle(mem, c0, c1, c0 + ZOOM, c1 + ZOOM);
        SelectObject(mem, oldbrush);
        SelectObject(mem, oldpen);
        let _ = DeleteObject(frame.into());
        // Its colour as hex under the magnifier.
        let [r, g, b] = colour_at(s, cx, cy);
        let label = format!(" #{r:02X}{g:02X}{b:02X}  \u{b7}  Click to copy, Esc to cancel ");
        let wide: Vec<u16> = label.encode_utf16().collect();
        let back = CreateSolidBrush(COLORREF(0x00202020));
        let mut box_ = RECT { left: mx, top: my + size + 4, right: mx + size.max(260), bottom: my + size + 30 };
        FillRect(mem, &box_, back);
        let _ = DeleteObject(back.into());
        let swatch = CreateSolidBrush(COLORREF(r as u32 | (g as u32) << 8 | (b as u32) << 16));
        FillRect(
            mem,
            &RECT { left: box_.left + 6, top: box_.top + 6, right: box_.left + 20, bottom: box_.bottom - 6 },
            swatch,
        );
        let _ = DeleteObject(swatch.into());
        box_.left += 22;
        SetBkMode(mem, TRANSPARENT);
        SetTextColor(mem, COLORREF(0x00F0F0F0));
        let mut wide = wide;
        DrawTextW(mem, &mut wide, &mut box_, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
        let _ = BitBlt(dc, 0, 0, s.w, s.h, Some(mem), 0, 0, SRCCOPY);
        SelectObject(mem, old);
        let _ = DeleteObject(buf.into());
        let _ = DeleteDC(mem);
    });
    let _ = EndPaint(hwnd, &ps);
}

unsafe extern "system" fn proc(hwnd: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let xy = || ((lp.0 & 0xFFFF) as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as i16 as i32);
    let finish = |c: Option<[u8; 3]>| {
        SHOT.with(|s| {
            if let Some(s) = s.borrow_mut().as_mut() {
                s.picked = Some(c);
            }
        });
    };
    match m {
        WM_PAINT => {
            paint(hwnd);
            return LRESULT(0);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_MOUSEMOVE => {
            SHOT.with(|s| {
                if let Some(s) = s.borrow_mut().as_mut() {
                    s.at = xy();
                }
            });
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
        WM_LBUTTONDOWN => {
            let (x, y) = xy();
            let c = SHOT.with(|s| s.borrow().as_ref().map(|s| colour_at(s, x, y)));
            finish(c);
        }
        WM_RBUTTONDOWN => finish(None),
        WM_KEYDOWN if wp.0 as u16 == VK_ESCAPE.0 => finish(None),
        WM_SETCURSOR => {
            if let Ok(c) = LoadCursorW(None, IDC_CROSS) {
                SetCursor(Some(c));
            }
            return LRESULT(1);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, m, wp, lp)
}

/// Lets you click a colour anywhere on screen (None if you gave up).
pub fn pick() -> Option<[u8; 3]> {
    unsafe {
        let (x, y) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
        let (w, h) = (GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN));
        if w <= 0 || h <= 0 {
            return None;
        }
        // The screen as it is now.
        let screen = GetDC(None);
        let dc = CreateCompatibleDC(Some(screen));
        let bmp = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(dc, bmp.into());
        let _ = BitBlt(dc, 0, 0, w, h, Some(screen), x, y, SRCCOPY | CAPTUREBLT);
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut px = vec![0u8; w as usize * h as usize * 4];
        GetDIBits(dc, bmp, 0, h as u32, Some(px.as_mut_ptr() as *mut _), &mut info, DIB_RGB_COLORS);
        ReleaseDC(None, screen);
        let mut pt = POINT::default();
        let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt);
        SHOT.with(|s| {
            *s.borrow_mut() = Some(Shot { dc, bmp, old, w, h, px, at: (pt.x - x, pt.y - y), picked: None });
        });

        let inst = crate::appwin::instance();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: inst,
            lpszClassName: w!("CascadeEyedropper"),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            w!("CascadeEyedropper"),
            w!("Colour picker"),
            WS_POPUP | WS_VISIBLE,
            x,
            y,
            w,
            h,
            None,
            None,
            Some(inst),
            None,
        );
        let mut picked = None;
        if let Ok(hwnd) = hwnd {
            let _ = SetForegroundWindow(hwnd);
            let _ = SetFocus(Some(hwnd));
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
                if let Some(p) = SHOT.with(|s| s.borrow().as_ref().and_then(|s| s.picked)) {
                    picked = p;
                    break;
                }
            }
            let _ = DestroyWindow(hwnd);
        }
        SHOT.with(|s| {
            if let Some(s) = s.borrow_mut().take() {
                SelectObject(s.dc, s.old);
                let _ = DeleteObject(s.bmp.into());
                let _ = DeleteDC(s.dc);
            }
        });
        picked
    }
}
