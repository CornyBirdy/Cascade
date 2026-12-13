//! Files' preview pane (Alt+P): shows what's inside the file picked, as
//! Explorer's does. Windows has a preview handler for many kinds of file
//! (text, pictures, PDF and Office once their programs are there, ...); the
//! pane hosts it in a child window, as Explorer does. A handler is asked for
//! in its own process first (Windows' `prevhost.exe`), the way Explorer does,
//! so one that crashes doesn't take Files with it. A file with no handler but
//! plain text shows its first lines drawn by Files; anything else falls back
//! to the details pane's picture and facts.

use std::path::Path;

use windows::core::{w, Interface, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER, CLSCTX_LOCAL_SERVER};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::PropertiesSystem::{IInitializeWithFile, IInitializeWithStream};
use windows::Win32::UI::Shell::{
    AssocQueryStringW, IInitializeWithItem, IPreviewHandler, IShellItem, SHCreateItemFromParsingName, SHCreateStreamOnFileEx,
    ASSOCF_INIT_IGNOREUNKNOWN, ASSOCSTR_SHELLEXTENSION,
};
use windows::Win32::UI::WindowsAndMessaging::*;

/// The shell extension a preview handler is registered as.
const PREVIEW_HANDLER: &str = "{8895b1c6-b41f-4c1c-a562-0d564250836f}";
/// STGM_READ and STGM_SHARE_DENY_NONE, so the file stays usable while previewed.
const READ: u32 = 0x0000_0000;
const SHARE_NONE: u32 = 0x0000_0040;

/// How much of a text file is read to show.
const TEXT_BYTES: usize = 48 * 1024;
const TEXT_LINES: usize = 200;

/// What the pane is showing.
pub enum Shown {
    /// Nothing loaded (or nothing worth previewing).
    None,
    /// A preview handler's window fills the pane.
    Handler,
    /// The first lines of a text file, drawn by Files.
    Text(Vec<String>),
}

pub struct Pane {
    parent: HWND,
    host: HWND,
    handler: Option<IPreviewHandler>,
    rect: RECT,
    pub shown: Shown,
}

impl Pane {
    pub fn new(parent: HWND) -> Pane {
        Pane { parent, host: HWND::default(), handler: None, rect: RECT::default(), shown: Shown::None }
    }

    /// Lets the handler go and hides its window.
    pub fn unload(&mut self) {
        if let Some(h) = self.handler.take() {
            unsafe {
                let _ = h.Unload();
            }
        }
        if !self.host.is_invalid() {
            unsafe {
                let _ = ShowWindow(self.host, SW_HIDE);
            }
        }
        self.shown = Shown::None;
    }

    /// Previews `path` in `rect` (physical pixels, in the Files window).
    pub fn load(&mut self, path: &str, rect: RECT) {
        self.unload();
        if rect.right - rect.left < 40 || rect.bottom - rect.top < 40 {
            return;
        }
        if let Some(h) = self.start(path, rect) {
            self.handler = Some(h);
            self.shown = Shown::Handler;
            return;
        }
        if let Some(lines) = read_text(path) {
            self.shown = Shown::Text(lines);
        }
    }

    /// The pane moved or changed size.
    pub fn place(&mut self, rect: RECT) {
        let same = (rect.left, rect.top, rect.right, rect.bottom)
            == (self.rect.left, self.rect.top, self.rect.right, self.rect.bottom);
        if same || self.handler.is_none() {
            self.rect = rect;
            return;
        }
        self.rect = rect;
        self.fit();
    }

    fn fit(&self) {
        let r = self.rect;
        unsafe {
            let _ = SetWindowPos(
                self.host,
                None,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            if let Some(h) = &self.handler {
                let inner = RECT { left: 0, top: 0, right: r.right - r.left, bottom: r.bottom - r.top };
                let _ = h.SetRect(&inner);
            }
        }
    }

    fn start(&mut self, path: &str, rect: RECT) -> Option<IPreviewHandler> {
        unsafe {
            let ext = Path::new(path).extension()?.to_string_lossy().to_lowercase();
            let clsid = handler_clsid(&format!(".{ext}"))?;
            let h: IPreviewHandler = CoCreateInstance(&clsid, None, CLSCTX_LOCAL_SERVER)
                .or_else(|_| CoCreateInstance(&clsid, None, CLSCTX_INPROC_SERVER))
                .ok()?;
            init(&h, path)?;
            let host = self.host_window()?;
            self.rect = rect;
            let _ = ShowWindow(host, SW_SHOWNA);
            self.handler = Some(h.clone());
            self.fit();
            let inner = RECT { left: 0, top: 0, right: rect.right - rect.left, bottom: rect.bottom - rect.top };
            if h.SetWindow(host, &inner).is_err() || h.DoPreview().is_err() {
                self.handler = None;
                let _ = h.Unload();
                let _ = ShowWindow(host, SW_HIDE);
                return None;
            }
            Some(h)
        }
    }

    /// The child window the handler draws in (made the first time).
    fn host_window(&mut self) -> Option<HWND> {
        if !self.host.is_invalid() {
            return Some(self.host);
        }
        unsafe {
            let inst = GetModuleHandleW(None).ok()?;
            let class = w!("CascadeFilesPreviewHost");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(host_proc),
                hInstance: inst.into(),
                lpszClassName: class,
                ..Default::default()
            };
            RegisterClassW(&wc);
            let host = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                PCWSTR::null(),
                WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
                0,
                0,
                10,
                10,
                Some(self.parent),
                None,
                Some(inst.into()),
                None,
            )
            .ok()?;
            self.host = host;
            Some(host)
        }
    }
}

unsafe extern "system" fn host_proc(hwnd: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    DefWindowProcW(hwnd, m, wp, lp)
}

impl Drop for Pane {
    fn drop(&mut self) {
        self.unload();
    }
}

/// The preview handler registered for files ending `ext`.
fn handler_clsid(ext: &str) -> Option<windows::core::GUID> {
    let mut buf = [0u16; 128];
    let mut len = buf.len() as u32;
    unsafe {
        let found = AssocQueryStringW(
            ASSOCF_INIT_IGNOREUNKNOWN,
            ASSOCSTR_SHELLEXTENSION,
            &HSTRING::from(ext),
            &HSTRING::from(PREVIEW_HANDLER),
            Some(PWSTR(buf.as_mut_ptr())),
            &mut len,
        );
        if found.is_err() {
            return None;
        }
        let text = String::from_utf16_lossy(&buf[..(len as usize).saturating_sub(1).min(buf.len())]);
        windows::Win32::System::Com::CLSIDFromString(&HSTRING::from(text.trim())).ok()
    }
}

/// Hands the file to the handler by whichever way it takes it.
unsafe fn init(h: &IPreviewHandler, path: &str) -> Option<()> {
    let wide = HSTRING::from(path);
    if let Ok(i) = h.cast::<IInitializeWithItem>() {
        let item: IShellItem = SHCreateItemFromParsingName(&wide, None).ok()?;
        return i.Initialize(&item, READ).ok();
    }
    if let Ok(i) = h.cast::<IInitializeWithFile>() {
        return i.Initialize(&wide, READ).ok();
    }
    if let Ok(i) = h.cast::<IInitializeWithStream>() {
        let stream = SHCreateStreamOnFileEx(&wide, READ | SHARE_NONE, 0, false, None).ok()?;
        return i.Initialize(&stream, READ).ok();
    }
    None
}

/// The first lines of a plain text file, or nothing when it isn't one.
fn read_text(path: &str) -> Option<Vec<String>> {
    use std::io::Read;
    let mut buf = vec![0u8; TEXT_BYTES];
    let n = std::fs::File::open(path).ok()?.read(&mut buf).ok()?;
    buf.truncate(n);
    if buf.is_empty() {
        return None;
    }
    let text = if buf.starts_with(&[0xFF, 0xFE]) {
        #[allow(unknown_lints, clippy::chunks_exact_to_as_chunks)]
        let units: Vec<u16> = buf[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        String::from_utf16_lossy(&units)
    } else {
        if buf.contains(&0) {
            return None;
        }
        String::from_utf8_lossy(&buf).into_owned()
    };
    // Mostly control characters is a binary file.
    let odd = text.chars().filter(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t')).count();
    if odd * 50 > text.chars().count() {
        return None;
    }
    Some(text.lines().take(TEXT_LINES).map(|l| l.replace('\t', "    ")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_told_from_binary() {
        let dir = std::env::temp_dir();
        let a = dir.join("cascade-prev-a.txt");
        std::fs::write(&a, "one\ntwo\tx\n").unwrap();
        assert_eq!(read_text(a.to_str().unwrap()), Some(vec!["one".to_string(), "two    x".to_string()]));
        let b = dir.join("cascade-prev-b.bin");
        std::fs::write(&b, [1u8, 0, 2, 0]).unwrap();
        assert_eq!(read_text(b.to_str().unwrap()), None);
        let _ = std::fs::remove_file(a);
        let _ = std::fs::remove_file(b);
    }
}
