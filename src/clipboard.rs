//! Win+V in Cascade's theme: Windows' own clipboard history (the same items
//! as its Win+V, pins and sync included), opened by the text cursor. Click
//! an item, or pick it with the arrow keys and Enter, and it's pasted into
//! the app you were in.
//!
//! The history is read through Windows' clipboard API on a thread of its
//! own, and only while the menu is open. Windows only hands it to the app in
//! front, so when it still says no after Cascade has brought its menu
//! forward, Cascade's own history is shown instead: the last few things
//! copied while it was running (text and pictures), kept in memory only.
//! Windows says when the clipboard changes (`record`); nothing is polled,
//! and copies an app marks as private (password managers) are skipped.
//!
//! Text can be pinned (the pin by an item, or P): pinned items stay at the
//! top, through Clear all and restarts. Windows has no way for another app
//! to pin in its own history, so Cascade keeps its pins itself, in
//! `clip-pins.txt` next to its settings.

use std::sync::mpsc::{channel, Receiver, Sender};

use windows::core::{Result, HSTRING};
use windows::ApplicationModel::DataTransfer::{
    Clipboard, ClipboardHistoryItem, ClipboardHistoryItemsResultStatus, DataPackageView, SetHistoryItemAsContentStatus,
    StandardDataFormats,
};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::backdrop::Backdrop;
use crate::gfx::{Align, Color, Gfx, Layer};
use crate::msg;
use crate::spring::Spring;
use crate::theme;

/// Most items listed (Windows keeps 25).
const MAX: usize = 25;
const W: f32 = 340.0;
const HEAD: f32 = 40.0;
const ROW: f32 = 50.0;
const PAD: f32 = 6.0;
/// Rows shown at once; the rest scroll.
const VISIBLE: usize = 7;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Text,
    Image,
    Files,
    Other,
}

#[derive(Clone)]
pub struct Clip {
    pub id: String,
    /// The text, on one line (or what it is, for anything else).
    pub text: String,
    pub kind: Kind,
    /// One of Cascade's pins (see `pins`).
    pub pinned: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    /// Being read.
    Loading,
    Ready,
    /// Clipboard history is turned off in Windows' settings.
    Off,
    /// Windows wouldn't hand it over.
    Unavailable,
}

#[derive(Clone)]
pub struct Clips {
    pub state: State,
    /// Newest first.
    pub items: Vec<Clip>,
}

pub enum ClipCmd {
    Refresh,
    /// The clipboard changed: keep what's on it in Cascade's own history.
    Record,
    /// Put the item back on the clipboard; posts `msg::CLIP_PASTE` when it's there.
    Paste(String),
    Delete(String),
    /// Pin the item, or unpin it if it's a pin.
    Pin(String),
    Clear,
}

/// Starts the (sleeping) reader. Lists arrive as a boxed `Clips` in `msg::CLIPS`.
pub fn spawn() -> Sender<ClipCmd> {
    let (tx, rx) = channel();
    crate::named("clipboard", move || unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        run(rx);
    });
    tx
}

fn send(c: Clips) {
    let ptr = Box::into_raw(Box::new(c));
    if !msg::post(msg::CLIPS, 0, ptr as isize) {
        drop(unsafe { Box::from_raw(ptr) });
    }
}

fn run(rx: Receiver<ClipCmd>) {
    // The items of the last list, to act on by id.
    let mut items: Vec<(String, ClipboardHistoryItem)> = Vec::new();
    while let Ok(cmd) = rx.recv() {
        let find = |id: &str| items.iter().find(|(i, _)| i == id).map(|(_, item)| item.clone());
        match cmd {
            ClipCmd::Refresh => {}
            ClipCmd::Record => {
                record();
                continue;
            }
            ClipCmd::Paste(id) if pin_id(&id).is_some() => {
                let text = pin_id(&id).and_then(|i| pins().get(i).cloned());
                if let Some(t) = &text {
                    copy(t);
                }
                msg::post(msg::CLIP_PASTE, text.is_some() as usize, 0);
                continue;
            }
            ClipCmd::Paste(id) if own_id(&id).is_some() => {
                let ok = own_id(&id).is_some_and(paste_own);
                msg::post(msg::CLIP_PASTE, ok as usize, 0);
                continue;
            }
            ClipCmd::Paste(id) => {
                let ok = find(&id).is_some_and(|item| {
                    Clipboard::SetHistoryItemAsContent(&item).is_ok_and(|s| s == SetHistoryItemAsContentStatus::Success)
                });
                msg::post(msg::CLIP_PASTE, ok as usize, 0);
                continue;
            }
            ClipCmd::Pin(id) | ClipCmd::Delete(id) if pin_id(&id).is_some() => {
                if let Some(i) = pin_id(&id) {
                    let mut list = pins();
                    if i < list.len() {
                        list.remove(i);
                        save_pins(&list);
                    }
                }
            }
            ClipCmd::Pin(id) => {
                let text = match own_id(&id) {
                    Some(n) => own().iter().find(|c| c.n == n).and_then(|c| match &c.data {
                        OwnData::Text(t) => Some(t.clone()),
                        OwnData::Picture(_) => None,
                    }),
                    None => find(&id).and_then(|item| full_text(&item)),
                };
                if let Some(t) = text.filter(|t| !t.trim().is_empty()) {
                    let mut list = pins();
                    list.retain(|p| *p != t);
                    list.insert(0, t);
                    list.truncate(MAX);
                    save_pins(&list);
                }
            }
            ClipCmd::Delete(id) => {
                if let Some(n) = own_id(&id) {
                    own().retain(|c| c.n != n);
                }
                if let Some(item) = find(&id) {
                    let _ = Clipboard::DeleteItemFromHistory(&item);
                }
            }
            ClipCmd::Clear => {
                own().clear();
                let _ = Clipboard::ClearHistory();
            }
        }
        let mut got = read();
        // Windows only shares it with the app in front: bring Cascade's menu
        // forward and ask again, a couple of times.
        for _ in 0..2 {
            if !matches!(got, Err(_) | Ok((Clips { state: State::Unavailable, .. }, _))) {
                break;
            }
            msg::post(msg::CLIP_FRONT, 0, 0);
            std::thread::sleep(std::time::Duration::from_millis(150));
            got = read();
        }
        let (clips, list) = match got {
            Ok(r) if r.0.state != State::Unavailable => r,
            // Still no: Cascade's own history.
            _ => (own_clips(), Vec::new()),
        };
        items = list;
        send(with_pins(clips));
    }
}

fn read() -> Result<(Clips, Vec<(String, ClipboardHistoryItem)>)> {
    if !Clipboard::IsHistoryEnabled()? {
        return Ok((Clips { state: State::Off, items: Vec::new() }, Vec::new()));
    }
    let result = Clipboard::GetHistoryItemsAsync()?.get()?;
    let state = match result.Status()? {
        ClipboardHistoryItemsResultStatus::Success => State::Ready,
        ClipboardHistoryItemsResultStatus::ClipboardHistoryDisabled => State::Off,
        _ => State::Unavailable,
    };
    if state != State::Ready {
        return Ok((Clips { state, items: Vec::new() }, Vec::new()));
    }
    let list = result.Items()?;
    let (mut clips, mut items) = (Vec::new(), Vec::new());
    for i in 0..list.Size()?.min(MAX as u32) {
        let Ok(item) = list.GetAt(i) else { continue };
        let Ok(id) = item.Id() else { continue };
        let (kind, text) = item.Content().map(|c| describe(&c)).unwrap_or((Kind::Other, String::new()));
        clips.push(Clip { id: id.to_string(), text, kind, pinned: false });
        items.push((id.to_string(), item));
    }
    Ok((Clips { state: State::Ready, items: clips }, items))
}

// ------------------------------------------------------------- Pins --

/// Pinned text, most recently pinned first (read from the file once).
static PINS: std::sync::Mutex<Option<Vec<String>>> = std::sync::Mutex::new(None);

fn pins_path() -> std::path::PathBuf {
    crate::config::dir().join("clip-pins.txt")
}

/// The pins (a copy).
fn pins() -> Vec<String> {
    let mut g = PINS.lock().unwrap_or_else(|e| e.into_inner());
    g.get_or_insert_with(|| std::fs::read_to_string(pins_path()).map(|s| parse_pins(&s)).unwrap_or_default()).clone()
}

fn save_pins(list: &[String]) {
    *PINS.lock().unwrap_or_else(|e| e.into_inner()) = Some(list.to_vec());
    let _ = std::fs::write(pins_path(), write_pins(list));
}

/// One pin a line, its line breaks and backslashes escaped.
fn write_pins(list: &[String]) -> String {
    let mut out = String::new();
    for t in list {
        for c in t.chars() {
            match c {
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                c => out.push(c),
            }
        }
        out.push('\n');
    }
    out
}

fn parse_pins(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in s.lines().filter(|l| !l.is_empty()) {
        let (mut t, mut esc) = (String::new(), false);
        for c in line.chars() {
            if esc {
                t.push(match c {
                    'n' => '\n',
                    'r' => '\r',
                    c => c,
                });
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else {
                t.push(c);
            }
        }
        out.push(t);
    }
    out.truncate(MAX);
    out
}

fn pin_id(id: &str) -> Option<usize> {
    id.strip_prefix("pin:")?.parse().ok()
}

/// The pins on top of a list from the history (which then leaves out the
/// text that's pinned).
fn with_pins(mut clips: Clips) -> Clips {
    if clips.state != State::Ready {
        return clips;
    }
    let pins = pins();
    if pins.is_empty() {
        return clips;
    }
    let lines: Vec<String> = pins.iter().map(|t| one_line(t)).collect();
    clips.items.retain(|c| !(c.kind == Kind::Text && lines.contains(&c.text)));
    let mut items: Vec<Clip> = lines
        .into_iter()
        .enumerate()
        .map(|(i, text)| Clip { id: format!("pin:{i}"), text, kind: Kind::Text, pinned: true })
        .collect();
    items.append(&mut clips.items);
    items.truncate(MAX + pins.len().min(MAX));
    clips.items = items;
    clips
}

/// A history item's text in full (for pinning).
fn full_text(item: &ClipboardHistoryItem) -> Option<String> {
    let c = item.Content().ok()?;
    if !c.Contains(&StandardDataFormats::Text().ok()?).unwrap_or(false) {
        return None;
    }
    Some(c.GetTextAsync().ok()?.get().ok()?.to_string())
}

// ------------------------------------------------- Cascade's own history --

/// Something copied while Cascade was running.
struct OwnClip {
    n: u64,
    kind: Kind,
    text: String,
    /// The text in full, or the picture (a CF_DIB: header and pixels).
    data: OwnData,
}

enum OwnData {
    Text(String),
    Picture(Vec<u8>),
}

static OWN: std::sync::Mutex<Vec<OwnClip>> = std::sync::Mutex::new(Vec::new());
static OWN_NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
/// Pictures kept (they're big: none over 16 MB, a 1440p screen), up to `MAX` items in all.
const OWN_PICTURES: usize = 3;
const OWN_PICTURE_BYTES: usize = 16 << 20;

fn own() -> std::sync::MutexGuard<'static, Vec<OwnClip>> {
    OWN.lock().unwrap_or_else(|e| e.into_inner())
}

fn own_id(id: &str) -> Option<u64> {
    id.strip_prefix("cascade:")?.parse().ok()
}

fn own_clips() -> Clips {
    let items = own()
        .iter()
        .map(|c| Clip { id: format!("cascade:{}", c.n), text: c.text.clone(), kind: c.kind, pinned: false })
        .collect();
    Clips { state: State::Ready, items }
}

/// Keeps what's on the clipboard now (called as it changes), newest first;
/// copying something already there moves it to the top.
fn record() {
    use windows::Win32::System::DataExchange::*;
    use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    const CF_UNICODETEXT: u32 = 13;
    const CF_DIB: u32 = 8;
    let data = unsafe {
        let mut open = OpenClipboard(None).is_ok();
        for _ in 0..5 {
            if open {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
            open = OpenClipboard(None).is_ok();
        }
        if !open {
            return;
        }
        // Copies an app asked to keep out of history (passwords) aren't kept:
        // marked with ExcludeClipboardContentFromMonitorProcessing, or with
        // CanIncludeInClipboardHistory set to 0.
        let format = |name: &str| RegisterClipboardFormatW(&HSTRING::from(name));
        let excluded = format("ExcludeClipboardContentFromMonitorProcessing");
        let mut private = excluded != 0 && IsClipboardFormatAvailable(excluded).is_ok();
        let include = format("CanIncludeInClipboardHistory");
        if !private && include != 0 && IsClipboardFormatAvailable(include).is_ok() {
            if let Ok(h) = GetClipboardData(include) {
                let g = windows::Win32::Foundation::HGLOBAL(h.0);
                let at = GlobalLock(g) as *const u32;
                if !at.is_null() && GlobalSize(g) >= 4 {
                    private = *at == 0;
                }
                let _ = GlobalUnlock(g);
            }
        }
        let read = |format: u32| -> Option<Vec<u8>> {
            let h = GetClipboardData(format).ok()?;
            let g = windows::Win32::Foundation::HGLOBAL(h.0);
            let size = GlobalSize(g);
            let at = GlobalLock(g) as *const u8;
            if at.is_null() || size == 0 || size > OWN_PICTURE_BYTES {
                let _ = GlobalUnlock(g);
                return None;
            }
            let bytes = std::slice::from_raw_parts(at, size).to_vec();
            let _ = GlobalUnlock(g);
            Some(bytes)
        };
        let data = if private {
            None
        } else if IsClipboardFormatAvailable(CF_UNICODETEXT).is_ok() {
            read(CF_UNICODETEXT).map(|b| {
                let wide: Vec<u16> = b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
                let end = wide.iter().position(|&c| c == 0).unwrap_or(wide.len());
                OwnData::Text(String::from_utf16_lossy(&wide[..end]))
            })
        } else if IsClipboardFormatAvailable(CF_DIB).is_ok() {
            read(CF_DIB).map(OwnData::Picture)
        } else {
            None
        };
        let _ = CloseClipboard();
        data
    };
    let Some(data) = data else { return };
    let (kind, text) = match &data {
        OwnData::Text(t) if t.trim().is_empty() => return,
        OwnData::Text(t) => (Kind::Text, one_line(t)),
        OwnData::Picture(_) => (Kind::Image, "Image".into()),
    };
    let mut list = own();
    let same = |c: &OwnClip| match (&c.data, &data) {
        (OwnData::Text(a), OwnData::Text(b)) => a == b,
        (OwnData::Picture(a), OwnData::Picture(b)) => a == b,
        _ => false,
    };
    list.retain(|c| !same(c));
    let n = OWN_NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    list.insert(0, OwnClip { n, kind, text, data });
    let mut pictures = 0;
    list.retain(|c| {
        if matches!(c.data, OwnData::Picture(_)) {
            pictures += 1;
            pictures <= OWN_PICTURES
        } else {
            true
        }
    });
    list.truncate(MAX);
}

/// Puts one of Cascade's own items back on the clipboard.
fn paste_own(n: u64) -> bool {
    use windows::ApplicationModel::DataTransfer::DataPackage;
    use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream, RandomAccessStreamReference};
    let data = {
        let list = own();
        let Some(c) = list.iter().find(|c| c.n == n) else { return false };
        match &c.data {
            OwnData::Text(t) => OwnData::Text(t.clone()),
            OwnData::Picture(p) => OwnData::Picture(p.clone()),
        }
    };
    let set = || -> Result<()> {
        let package = DataPackage::new()?;
        match &data {
            OwnData::Text(t) => package.SetText(&HSTRING::from(t.as_str()))?,
            OwnData::Picture(dib) => {
                // A .bmp file: its 14-byte header, then the DIB.
                let header_size =
                    u32::from_le_bytes(dib.get(..4).and_then(|b| b.try_into().ok()).unwrap_or([40, 0, 0, 0]));
                let mut bmp = Vec::with_capacity(14 + dib.len());
                bmp.extend_from_slice(b"BM");
                bmp.extend_from_slice(&((14 + dib.len()) as u32).to_le_bytes());
                bmp.extend_from_slice(&[0; 4]);
                let colours = bitfields(dib);
                bmp.extend_from_slice(&(14 + header_size + colours).to_le_bytes());
                bmp.extend_from_slice(dib);
                let stream = InMemoryRandomAccessStream::new()?;
                let writer = DataWriter::CreateDataWriter(&stream.GetOutputStreamAt(0)?)?;
                writer.WriteBytes(&bmp)?;
                writer.StoreAsync()?.get()?;
                writer.FlushAsync()?.get()?;
                let _ = writer.DetachStream();
                stream.Seek(0)?;
                package.SetBitmap(&RandomAccessStreamReference::CreateFromStream(&stream)?)?;
            }
        }
        Clipboard::SetContent(&package)?;
        Clipboard::Flush()
    };
    set().is_ok()
}

/// The bytes of colour masks (BI_BITFIELDS) after a BITMAPINFOHEADER.
fn bitfields(dib: &[u8]) -> u32 {
    let at = |i: usize| dib.get(i..i + 4).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes).unwrap_or(0);
    let header = at(0);
    let compression = at(16);
    if header == 40 && compression == 3 {
        12
    } else {
        0
    }
}

/// What's in an item: its text on one line, or what it is.
fn describe(c: &DataPackageView) -> (Kind, String) {
    let has = |format: Result<HSTRING>| format.and_then(|f| c.Contains(&f)).unwrap_or(false);
    if has(StandardDataFormats::Text()) {
        if let Ok(t) = c.GetTextAsync().and_then(|op| op.get()) {
            return (Kind::Text, one_line(&t.to_string()));
        }
    }
    if has(StandardDataFormats::Bitmap()) {
        return (Kind::Image, "Image".into());
    }
    if has(StandardDataFormats::StorageItems()) {
        return (Kind::Files, "Files".into());
    }
    (Kind::Other, "Something else".into())
}

/// `text` on one line, its runs of spaces and line breaks made single
/// spaces, cut short (it's only a preview).
fn one_line(text: &str) -> String {
    let mut out = String::new();
    for word in text.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
        if out.len() > 300 {
            break;
        }
    }
    out
}

/// What clicking or a key press asks for.
#[derive(Clone, PartialEq, Debug)]
pub enum Action {
    Paste(String),
    Delete(String),
    /// Pin it, or unpin it.
    Pin(String),
    Clear,
    /// Open Windows' clipboard settings (to turn history on).
    Settings,
    /// Hand over to Windows' own Win+V.
    Windows,
    Close,
}

#[derive(Clone, Copy, PartialEq)]
enum Hit {
    Item(usize),
    Delete(usize),
    Pin(usize),
    Clear,
    Button,
}

pub struct ClipMenu {
    pub hwnd: HWND,
    layer: Layer,
    backdrop: Backdrop,
    pub open: bool,
    visible: bool,
    reveal: Spring,
    clips: Clips,
    /// The highlighted item, and the first one shown.
    sel: Option<usize>,
    top: usize,
    hovered: Option<Hit>,
    tracking: bool,
    /// Where it opens: just under (x, y), kept on `bounds`.
    anchor: (i32, i32),
    bounds: RECT,
    k: f32,
    acrylic: bool,
    opacity: f32,
    radius: f32,
    pub dirty: bool,
}

impl Default for Clips {
    fn default() -> Self {
        Self { state: State::Loading, items: Vec::new() }
    }
}

impl ClipMenu {
    pub fn new(hwnd: HWND, backdrop: Backdrop) -> Self {
        Self {
            hwnd,
            layer: Layer::default(),
            backdrop,
            open: false,
            visible: false,
            reveal: Spring::new(0.0, 600.0, 44.0),
            clips: Clips { state: State::Loading, items: Vec::new() },
            sel: None,
            top: 0,
            hovered: None,
            tracking: false,
            anchor: (0, 0),
            bounds: RECT::default(),
            k: 1.0,
            acrylic: true,
            opacity: 0.55,
            radius: 8.0,
            dirty: false,
        }
    }

    pub fn configure(&mut self, acrylic: bool, opacity: f32, radius: f32) {
        self.acrylic = theme::style_backdrop(&self.backdrop, acrylic, opacity, radius);
        self.opacity = opacity.clamp(0.0, 1.0);
        self.radius = radius;
        self.dirty = true;
    }

    /// Opens just under screen point (x, y) (the text cursor), kept on `bounds`.
    pub fn show(&mut self, x: i32, y: i32, bounds: RECT, k: f32) {
        self.anchor = (x, y);
        self.bounds = bounds;
        self.k = k;
        self.clips = Clips { state: State::Loading, items: Vec::new() };
        self.sel = None;
        self.top = 0;
        self.hovered = None;
        self.open = true;
        if !self.visible {
            self.visible = true;
            self.reveal.snap(0.0);
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOW);
            }
        }
        crate::launcher::force_foreground(self.hwnd);
        self.reveal.set(1.0);
        self.dirty = true;
    }

    pub fn hide(&mut self) {
        crate::mousehook::set_rect(5, None);
        if self.open {
            self.open = false;
            self.reveal.set(0.0);
            self.backdrop.hide();
            self.dirty = true;
        }
    }

    /// A new list from the reader.
    pub fn set(&mut self, clips: Clips) {
        let n = clips.items.len();
        self.clips = clips;
        self.sel = if n == 0 { None } else { Some(self.sel.unwrap_or(0).min(n - 1)) };
        self.top = self.top.min(n.saturating_sub(VISIBLE));
        self.dirty = true;
    }

    fn rows(&self) -> usize {
        self.clips.items.len().clamp(1, VISIBLE)
    }

    fn height(&self) -> f32 {
        HEAD + self.rows() as f32 * ROW + PAD
    }

    fn hit(&self, x: i32, y: i32) -> Option<Hit> {
        let (lx, ly) = (x as f32 / self.k, y as f32 / self.k);
        if !(0.0..W).contains(&lx) {
            return None;
        }
        if ly < HEAD {
            let clear = self.clips.state == State::Ready && !self.clips.items.is_empty();
            return (clear && lx > W - 96.0).then_some(Hit::Clear);
        }
        let row = ((ly - HEAD) / ROW) as usize;
        if self.clips.items.is_empty() {
            return matches!(self.clips.state, State::Off | State::Unavailable).then_some(Hit::Button);
        }
        let i = self.top + row;
        if row >= VISIBLE || i >= self.clips.items.len() {
            return None;
        }
        Some(if lx > W - PAD - 36.0 {
            Hit::Delete(i)
        } else if lx > W - PAD - 64.0 && self.can_pin(i) {
            Hit::Pin(i)
        } else {
            Hit::Item(i)
        })
    }

    /// Whether item `i` has a pin (text does; pins have one to unpin).
    fn can_pin(&self, i: usize) -> bool {
        self.clips.items.get(i).is_some_and(|c| c.pinned || c.kind == Kind::Text)
    }

    pub fn on_move(&mut self, x: i32, y: i32) {
        unsafe {
            if !self.tracking {
                let mut t = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: self.hwnd,
                    dwHoverTime: 0,
                };
                self.tracking = TrackMouseEvent(&mut t).is_ok();
            }
        }
        let hit = self.hit(x, y);
        if let Some(Hit::Item(i) | Hit::Delete(i) | Hit::Pin(i)) = hit {
            self.sel = Some(i);
        }
        if hit != self.hovered {
            self.hovered = hit;
            self.dirty = true;
        }
    }

    pub fn on_leave(&mut self) {
        self.tracking = false;
        self.hovered = None;
        self.dirty = true;
    }

    fn id_at(&self, i: usize) -> Option<String> {
        self.clips.items.get(i).map(|c| c.id.clone())
    }

    pub fn on_click(&mut self, x: i32, y: i32) -> Option<Action> {
        match self.hit(x, y)? {
            Hit::Item(i) => self.id_at(i).map(Action::Paste),
            Hit::Delete(i) => self.id_at(i).map(Action::Delete),
            Hit::Pin(i) => self.id_at(i).map(Action::Pin),
            Hit::Clear => Some(Action::Clear),
            Hit::Button if self.clips.state == State::Off => Some(Action::Settings),
            Hit::Button => Some(Action::Windows),
        }
    }

    pub fn on_wheel(&mut self, delta: i16) {
        let max = self.clips.items.len().saturating_sub(VISIBLE);
        self.top = if delta < 0 { (self.top + 1).min(max) } else { self.top.saturating_sub(1) };
        self.dirty = true;
    }

    fn select(&mut self, i: usize) {
        self.sel = Some(i);
        if i < self.top {
            self.top = i;
        } else if i >= self.top + VISIBLE {
            self.top = i + 1 - VISIBLE;
        }
    }

    pub fn on_key(&mut self, vk: u16) -> Option<Action> {
        self.dirty = true;
        let n = self.clips.items.len();
        match VIRTUAL_KEY(vk) {
            VK_ESCAPE => return Some(Action::Close),
            VK_RETURN | VK_SPACE => {
                return match self.clips.state {
                    State::Off => Some(Action::Settings),
                    State::Unavailable => Some(Action::Windows),
                    _ => self.sel.and_then(|i| self.id_at(i)).map(Action::Paste),
                }
            }
            VK_DELETE => return self.sel.and_then(|i| self.id_at(i)).map(Action::Delete),
            // P pins (or unpins) the highlighted item.
            VK_P => return self.sel.filter(|&i| self.can_pin(i)).and_then(|i| self.id_at(i)).map(Action::Pin),
            _ if n == 0 => {}
            VK_UP => self.select(self.sel.map_or(n - 1, |i| (i + n - 1) % n)),
            VK_DOWN | VK_TAB => self.select(self.sel.map_or(0, |i| (i + 1) % n)),
            VK_HOME => self.select(0),
            VK_END => self.select(n - 1),
            // 1 to 9 paste that item straight away, as in Windows.
            v if (0x31..=0x39).contains(&v.0) => {
                return self.id_at(self.top + (v.0 - 0x31) as usize).map(Action::Paste)
            }
            _ => {}
        }
        None
    }

    pub fn wants_frame(&self) -> bool {
        self.visible && (self.dirty || !self.reveal.settled())
    }

    pub fn step(&mut self, dt: f32) -> bool {
        self.reveal.step(dt)
    }

    pub fn render(&mut self, gfx: &mut Gfx) -> Result<()> {
        self.dirty = false;
        if !self.visible {
            return Ok(());
        }
        if !self.open && self.reveal.value < 0.01 {
            self.visible = false;
            self.layer.release();
            self.backdrop.hide();
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            return Ok(());
        }
        let k = self.k;
        let h = self.height();
        let (pw, ph) = ((W * k).ceil() as i32, (h * k).ceil() as i32);
        let b = self.bounds;
        let edge = (8.0 * k) as i32;
        let x = self.anchor.0.min(b.right - pw - edge).max(b.left + edge);
        // Under the text cursor, or above it when there's no room below.
        let below = self.anchor.1 + edge;
        let y = if below + ph <= b.bottom - edge { below } else { (self.anchor.1 - 2 * edge - ph).max(b.top + edge) };
        let slide = ((1.0 - self.reveal.value.clamp(0.0, 1.0)) * 10.0 * k) as i32;
        let pos = POINT { x, y: y - slide };
        if self.open {
            crate::mousehook::set_rect(5, Some(RECT { left: x, top: y, right: x + pw, bottom: y + ph }));
        }
        let glass = self.acrylic && self.reveal.value > theme::GLASS_FROM;
        let screen = RECT { left: pos.x, top: pos.y, right: pos.x + pw, bottom: pos.y + ph };
        gfx.begin(&mut self.layer, pw, ph, k)?;
        {
            let p = gfx.painter();
            let f = &gfx.fonts;
            theme::panel(&p, 0.0, 0.0, W, h, self.radius, glass, self.opacity, 0.97, 1.0);
            p.text("Clipboard", &f.label, PAD + 12.0, 0.0, 200.0, HEAD, Align::Left, Color::white(0.95));
            let items = &self.clips.items;
            if self.clips.state == State::Ready && !items.is_empty() {
                let hot = self.hovered == Some(Hit::Clear);
                if hot {
                    p.rrect(W - 92.0, 8.0, 80.0, HEAD - 16.0, 6.0, Color::white(0.09));
                }
                let c = Color::white(if hot { 0.95 } else { 0.6 });
                p.text("Clear all", &f.small, W - 92.0, 0.0, 80.0, HEAD, Align::Center, c);
            }
            let message = match self.clips.state {
                State::Loading => Some(("Reading your clipboard\u{2026}", None)),
                State::Off => Some(("Clipboard history is off", Some("Turn it on in Settings"))),
                State::Unavailable => Some(("Windows wouldn't share it", Some("Open Windows' clipboard"))),
                State::Ready if items.is_empty() => Some(("Nothing copied yet", None)),
                State::Ready => None,
            };
            if let Some((text, button)) = message {
                let y0 = HEAD;
                p.text(text, &f.body, PAD + 12.0, y0, W - 24.0, ROW * 0.55, Align::Left, Color::white(0.7));
                if let Some(label) = button {
                    let hot = self.hovered == Some(Hit::Button);
                    let bg = if hot { theme::accent_hover() } else { theme::accent() };
                    let bw = gfx.measure(label, &f.small) + 24.0;
                    p.rrect(PAD + 12.0, y0 + ROW * 0.55, bw, 22.0, 11.0, bg);
                    p.text(label, &f.small, PAD + 12.0, y0 + ROW * 0.55, bw, 22.0, Align::Center, Color::white(1.0));
                }
            }
            for (row, i) in (self.top..items.len()).take(VISIBLE).enumerate() {
                let clip = &items[i];
                let ry = HEAD + row as f32 * ROW;
                if self.sel == Some(i) {
                    p.rrect(PAD, ry + 2.0, W - 2.0 * PAD, ROW - 4.0, 6.0, Color::white(0.09));
                }
                // Its number for the keyboard (1 to 9), as in Windows.
                if row < 9 {
                    p.text(
                        &(row + 1).to_string(),
                        &f.small,
                        PAD + 4.0,
                        ry,
                        18.0,
                        ROW,
                        Align::Center,
                        Color::white(0.35),
                    );
                }
                let dim = if clip.kind == Kind::Text { 0.92 } else { 0.6 };
                let tx = PAD + 26.0;
                p.text_wrap(&clip.text, &f.small, tx, ry + 7.0, W - tx - PAD - 68.0, ROW - 12.0, Color::white(dim));
                // The pin: always there on a pinned item, on the highlighted one otherwise.
                if clip.pinned || (self.sel == Some(i) && clip.kind == Kind::Text) {
                    let (cx, cy) = (W - PAD - 48.0, ry + ROW / 2.0);
                    if self.hovered == Some(Hit::Pin(i)) {
                        p.circle(cx, cy, 12.0, Color::white(0.12));
                    }
                    let c = if clip.pinned { theme::accent() } else { Color::white(0.75) };
                    match (&f.icons, char::from_u32(if clip.pinned { 0xE842 } else { 0xE718 })) {
                        (Some(font), Some(ch)) => p.text(&ch.to_string(), font, cx - 8.0, cy - 8.0, 16.0, 16.0, crate::gfx::Align::Center, c),
                        _ => pin_icon(&p, cx, cy, clip.pinned, c),
                    }
                }
                if self.sel == Some(i) {
                    // The x that takes it out of the history.
                    let (cx, cy) = (W - PAD - 18.0, ry + ROW / 2.0);
                    if self.hovered == Some(Hit::Delete(i)) {
                        p.circle(cx, cy, 12.0, Color::white(0.12));
                    }
                    let c = Color::white(0.75);
                    p.line(cx - 4.0, cy - 4.0, cx + 4.0, cy + 4.0, c, 1.4);
                    p.line(cx - 4.0, cy + 4.0, cx + 4.0, cy - 4.0, c, 1.4);
                }
            }
            if items.len() > VISIBLE {
                // Where the list is scrolled to.
                let track = VISIBLE as f32 * ROW - 8.0;
                let thumb = track * VISIBLE as f32 / items.len() as f32;
                let at = track * self.top as f32 / items.len() as f32;
                p.rrect(W - 4.0, HEAD + 4.0 + at, 2.5, thumb, 1.2, Color::white(0.25));
            }
        }
        let alpha = (self.reveal.value.clamp(0.0, 1.0) * 255.0) as u8;
        let shown = gfx.present(&self.layer, self.hwnd, pos, pw, ph, alpha);
        if !glass {
            self.backdrop.hold(screen);
        } else if self.backdrop.track(screen, None, self.hwnd) {
            self.dirty = true;
        }
        shown
    }
}

/// A push pin centred on (cx, cy), filled when `on`: a round head on a
/// short body, its needle pointing down and to the left.
fn pin_icon(p: &crate::gfx::Painter, cx: f32, cy: f32, on: bool, c: Color) {
    let (hx, hy) = (cx + 1.5, cy - 1.5);
    if on {
        p.circle(hx, hy, 3.6, c);
    } else {
        p.stroke_circle(hx, hy, 3.6, c, 1.3);
    }
    p.line(hx - 2.6, hy + 2.6, cx - 4.5, cy + 4.5, c, 1.4);
}

/// Puts `text` on the clipboard (a search answer picked in Start).
pub fn copy(text: &str) {
    use windows::ApplicationModel::DataTransfer::DataPackage;
    let set = || -> Result<()> {
        let package = DataPackage::new()?;
        package.SetText(&HSTRING::from(text))?;
        Clipboard::SetContent(&package)?;
        // Kept on the clipboard after Cascade quits, too.
        Clipboard::Flush()
    };
    let _ = set();
}

/// Where the text cursor is in the window in front (screen px), if it says.
pub fn caret() -> Option<POINT> {
    unsafe {
        let fg = GetForegroundWindow();
        let thread = GetWindowThreadProcessId(fg, None);
        let mut gti = GUITHREADINFO { cbSize: std::mem::size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        GetGUIThreadInfo(thread, &mut gti).ok()?;
        if gti.hwndCaret.is_invalid() {
            return None;
        }
        let mut p = POINT { x: gti.rcCaret.left, y: gti.rcCaret.bottom };
        let _ = windows::Win32::Graphics::Gdi::ClientToScreen(gti.hwndCaret, &mut p);
        Some(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_fit_on_a_line() {
        assert_eq!(one_line("  hello\r\n\tworld  again "), "hello world again");
        assert!(one_line(&"word ".repeat(200)).len() <= 310);
    }

    #[test]
    fn pins_survive_the_file() {
        let list = vec!["two\nlines".to_string(), "back\\slash \\n".to_string(), "plain".to_string()];
        assert_eq!(parse_pins(&write_pins(&list)), list);
    }
}
