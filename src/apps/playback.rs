//! Plays a video file into a child window, for Clips: Windows' Media Engine
//! (what Films & TV plays with: decoded on the graphics card through
//! Direct3D 11, the sound track picked for certain), or MFPlay if the Media
//! Engine can't start or can't play the file.
//!
//! Why not MFPlay alone: Clips' files hold several sound tracks (the Mix,
//! then each app), all marked "default". MFPlay played them silent, and it
//! decodes through the old Direct3D 9 path, which showed 60 fps clips at
//! about 30.
//!
//! The Media Engine opens a file in the background: what it has to say
//! (metadata loaded, an error, the end) comes to the app's window as
//! `ENGINE_EVENT` (wparam: the event, lparam: which player said it), and the
//! app hands it to `Video::event`.

use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::{implement, Interface, BSTR, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{RedrawWindow, RDW_INVALIDATE, RDW_UPDATENOW};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::{PropVariantToGUID, PROPVARIANT};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::WindowsAndMessaging::*;

/// The Media Engine's news, posted to the app's window.
pub const ENGINE_EVENT: u32 = WM_APP + 40;

/// From its first picture on, how long the one before stays over it: until
/// it's surely on the screen.
const SETTLE: Duration = Duration::from_millis(40);
/// Its metadata in but no word of a picture, how long before it's taken to be showing.
const NO_WORD: Duration = Duration::from_millis(700);
/// How long a file may take to open before nothing waits for it any more.
const SLOW: Duration = Duration::from_millis(1500);

/// All of the picture (see `Video::show_part`).
const ALL: (f32, f32, f32, f32) = (0.0, 0.0, 1.0, 1.0);

/// Each player made gets a number, so news from one already let go is ignored.
static MADE: AtomicU32 = AtomicU32::new(0);

/// Whether the Media Engine draws in `hwnd` (its window procedure should
/// only validate WM_PAINT, never fill it).
///
/// Not while a file opens: its window has nothing in it yet but what was on
/// the screen there before, so it's painted black until then.
pub fn engine_draws(hwnd: HWND) -> bool {
    unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) == 1 }
}

/// The Media Engine draws in `window` from now on, or has stopped (see `engine_draws`).
fn set_engine_draws(window: HWND, on: bool) {
    unsafe {
        SetWindowLongPtrW(window, GWLP_USERDATA, on as isize);
    }
}

/// Paints `window` now, rather than when its turn comes.
pub fn paint_now(window: HWND) {
    unsafe {
        let _ = RedrawWindow(Some(window), None, None, RDW_INVALIDATE | RDW_UPDATENOW);
    }
}

#[implement(IMFMediaEngineNotify)]
struct Notify {
    to: isize,
    id: u32,
}

impl IMFMediaEngineNotify_Impl for Notify_Impl {
    fn EventNotify(&self, event: u32, _: usize, _: u32) -> windows::core::Result<()> {
        // From one of the engine's own threads: the window's thread acts on it.
        let worth = [
            MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA,
            MF_MEDIA_ENGINE_EVENT_ERROR,
            MF_MEDIA_ENGINE_EVENT_FORMATCHANGE,
            MF_MEDIA_ENGINE_EVENT_FIRSTFRAMEREADY,
            MF_MEDIA_ENGINE_EVENT_SEEKED,
        ];
        if worth.iter().any(|e| e.0 as u32 == event) {
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(self.to as _)),
                    ENGINE_EVENT,
                    WPARAM(event as usize),
                    LPARAM(self.id as isize),
                );
            }
        }
        Ok(())
    }
}

/// Windows' older player's news: a failure that comes only as an event goes to the log.
#[implement(IMFPMediaPlayerCallback)]
struct PlayerNews;

impl IMFPMediaPlayerCallback_Impl for PlayerNews_Impl {
    fn OnMediaPlayerEvent(&self, ev: *const MFP_EVENT_HEADER) {
        let Some(ev) = (unsafe { ev.as_ref() }) else { return };
        if ev.eEventType == MFP_EVENT_TYPE_ERROR || ev.hrEvent.is_err() {
            crate::config::log(&format!(
                "clips: player event {} failed ({})",
                ev.eEventType.0,
                windows::core::Error::from_hresult(ev.hrEvent)
            ));
        }
    }
}

enum Kind {
    Engine {
        me: IMFMediaEngineEx,
        /// The graphics card it decodes on (kept alive as long as it).
        _gpu: Option<(ID3D11Device, IMFDXGIDeviceManager)>,
        /// Its metadata is in: tracks chosen, ready to be told where and how.
        ready: bool,
    },
    Old(IMFPMediaPlayer),
}

/// What the app has to do after an event.
pub enum Said {
    Nothing,
    /// The Media Engine can't play this file: open it with `open_old`.
    TryOld,
}

pub struct Video {
    kind: Kind,
    id: u32,
    window: HWND,
    file: String,
    /// The sound track to hear (by its place among the file's sound tracks; the first is the Mix).
    listen: usize,
    /// Asked for before the engine was ready: applied once it is.
    at: f64,
    playing: bool,
    rate: f32,
    volume: f32,
    muted: bool,
    opened: Instant,
    /// When its metadata came.
    known: Option<Instant>,
    /// It has a picture, and it's still on its way to where it starts.
    frame: bool,
    seeking: bool,
    /// When the picture it starts on was ready.
    pictured: Option<Instant>,
    /// The part of the picture that shows (left, top, right, bottom, of 1).
    part: (f32, f32, f32, f32),
}

impl Video {
    /// Starts playing `path` from `at` seconds in `window` (a child of
    /// `owner`, which hears the engine's news), hearing sound track `listen`.
    pub fn open(owner: HWND, window: HWND, path: &Path, at: f64, listen: usize) -> Result<Video, String> {
        let _at = super::stall::at("opening a player");
        let id = MADE.fetch_add(1, Ordering::Relaxed) + 1;
        let file = path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
        unsafe {
            match engine(owner, window, id, path) {
                Ok((me, gpu)) => {
                    set_engine_draws(window, false);
                    let gpu_note = if gpu.is_some() { "graphics card" } else { "processor" };
                    crate::config::log(&format!(
                        "clips: opening {file} with the Media Engine (decoding on the {gpu_note})"
                    ));
                    Ok(Video {
                        kind: Kind::Engine { me, _gpu: gpu, ready: false },
                        id,
                        window,
                        file,
                        listen,
                        at,
                        playing: true,
                        rate: 1.0,
                        volume: 1.0,
                        muted: false,
                        opened: Instant::now(),
                        known: None,
                        frame: false,
                        seeking: false,
                        pictured: None,
                        part: ALL,
                    })
                }
                Err(e) => {
                    crate::config::log(&format!("clips: the Media Engine couldn't start ({e}); using MFPlay"));
                    Video::open_old(window, path, at, listen)
                }
            }
        }
    }

    /// Plays `path` with MFPlay (Windows' older player).
    pub fn open_old(window: HWND, path: &Path, at: f64, listen: usize) -> Result<Video, String> {
        let id = MADE.fetch_add(1, Ordering::Relaxed) + 1;
        let file = path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
        set_engine_draws(window, false);
        unsafe {
            let news: IMFPMediaPlayerCallback = PlayerNews.into();
            let mut mf: Option<IMFPMediaPlayer> = None;
            MFPCreateMediaPlayer(PCWSTR::null(), false, MFP_CREATION_OPTIONS(0), &news, Some(window), Some(&mut mf))
                .map_err(|_| "Windows' media player couldn't start".to_string())?;
            let mf = mf.ok_or("Windows' media player couldn't start")?;
            let mut item: Option<IMFPMediaItem> = None;
            let url = HSTRING::from(path.as_os_str());
            if mf.CreateMediaItemFromURL(&url, true, 0, Some(&mut item)).is_err() {
                let _ = mf.Shutdown();
                return Err("Couldn't play this clip".into());
            }
            let item = item.ok_or("Couldn't play this clip")?;
            let mut note = old_sound(&item, listen);
            if let Err(e) = mf.SetMediaItem(&item) {
                note.push_str(&format!(", couldn't be set ({e})"));
            }
            crate::config::log(&format!("clips: playing {file} with MFPlay: {note}"));
            if at > 0.0 {
                let _ = mf.SetPosition(&MFP_POSITIONTYPE_100NS, &PROPVARIANT::from((at * 1e7) as i64));
            }
            let _ = mf.Play();
            Ok(Video {
                kind: Kind::Old(mf),
                id,
                window,
                file,
                listen,
                at: 0.0,
                playing: true,
                rate: 1.0,
                volume: 1.0,
                muted: false,
                opened: Instant::now(),
                known: None,
                frame: false,
                seeking: false,
                pictured: None,
                part: ALL,
            })
        }
    }

    /// The engine's news (`ENGINE_EVENT`'s wparam and lparam).
    pub fn event(&mut self, event: usize, id: isize) -> Said {
        let _at = super::stall::at("the player's news");
        if id != self.id as isize {
            return Said::Nothing;
        }
        let Kind::Engine { me, ready, .. } = &mut self.kind else { return Said::Nothing };
        let me = me.clone();
        let event = MF_MEDIA_ENGINE_EVENT(event as i32);
        unsafe {
            if event == MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA {
                *ready = true;
                let note = engine_sound(&me, self.listen);
                crate::config::log(&format!("clips: playing {} with the Media Engine: {note}", self.file));
                self.known = Some(Instant::now());
                set_engine_draws(self.window, true);
                if self.at > 0.0 {
                    self.seeking = me.SetCurrentTime(self.at).is_ok();
                }
                self.at = 0.0;
                if self.rate != 1.0 {
                    engine_rate(&me, self.rate);
                }
                let _ = me.SetVolume(self.volume as f64);
                let _ = me.SetMuted(self.muted);
                self.fit();
                if self.playing {
                    let _ = me.Play();
                }
            } else if event == MF_MEDIA_ENGINE_EVENT_FORMATCHANGE {
                self.fit();
            } else if event == MF_MEDIA_ENGINE_EVENT_FIRSTFRAMEREADY || event == MF_MEDIA_ENGINE_EVENT_SEEKED {
                self.frame |= event == MF_MEDIA_ENGINE_EVENT_FIRSTFRAMEREADY;
                self.seeking &= event != MF_MEDIA_ENGINE_EVENT_SEEKED;
                if self.frame && !self.seeking && self.pictured.is_none() {
                    self.pictured = Some(Instant::now());
                }
            } else if event == MF_MEDIA_ENGINE_EVENT_ERROR {
                let (code, ext) = match me.GetError() {
                    Ok(e) => {
                        (e.GetErrorCode(), e.GetExtendedErrorCode().err().map(|e| e.to_string()).unwrap_or_default())
                    }
                    Err(_) => (0, String::new()),
                };
                crate::config::log(&format!(
                    "clips: the Media Engine couldn't play {} (error {code} {ext}); trying MFPlay",
                    self.file
                ));
                return Said::TryOld;
            }
        }
        Said::Nothing
    }

    /// Whether its picture is on the screen (it opens in the background).
    pub fn shown(&self) -> bool {
        match &self.kind {
            Kind::Engine { .. } => {
                self.pictured.is_some_and(|t| t.elapsed() >= SETTLE) || self.known.is_some_and(|t| t.elapsed() >= NO_WORD)
            }
            Kind::Old(_) => true,
        }
    }

    /// Still opening, and worth waiting for: what's asked of it next can
    /// wait, and the picture before it stays up.
    pub fn waiting(&self) -> bool {
        !self.shown() && self.opened.elapsed() < SLOW
    }

    /// Where the player's at (seconds), if it knows.
    pub fn position(&self) -> Option<f64> {
        let _at = super::stall::at("asking the player where it is");
        unsafe {
            match &self.kind {
                Kind::Engine { ready: false, .. } => Some(self.at),
                Kind::Engine { me, .. } => Some(me.GetCurrentTime()).filter(|t| t.is_finite()),
                Kind::Old(mf) => mf.GetPosition(&MFP_POSITIONTYPE_100NS).ok().as_ref().and_then(secs),
            }
        }
    }

    /// How long the file is (seconds; 0 until it's known).
    pub fn duration(&self) -> f64 {
        unsafe {
            match &self.kind {
                Kind::Engine { me, .. } => Some(me.GetDuration()).filter(|d| d.is_finite() && *d > 0.0).unwrap_or(0.0),
                Kind::Old(mf) => mf.GetDuration(&MFP_POSITIONTYPE_100NS).ok().as_ref().and_then(secs).unwrap_or(0.0),
            }
        }
    }

    pub fn play(&mut self) {
        let _at = super::stall::at("starting the player");
        self.playing = true;
        unsafe {
            match &self.kind {
                Kind::Engine { me, ready: true, .. } => {
                    let _ = me.Play();
                }
                Kind::Engine { .. } => {}
                Kind::Old(mf) => {
                    let _ = mf.Play();
                }
            }
        }
    }

    pub fn pause(&mut self) {
        let _at = super::stall::at("pausing the player");
        self.playing = false;
        unsafe {
            match &self.kind {
                Kind::Engine { me, ready: true, .. } => {
                    let _ = me.Pause();
                }
                Kind::Engine { .. } => {}
                Kind::Old(mf) => {
                    let _ = mf.Pause();
                }
            }
        }
    }

    pub fn seek(&mut self, secs: f64) {
        let _at = super::stall::at("moving the player");
        let secs = secs.max(0.0);
        unsafe {
            match &self.kind {
                Kind::Engine { me, ready: true, .. } => {
                    let _ = me.SetCurrentTime(secs);
                }
                Kind::Engine { .. } => self.at = secs,
                Kind::Old(mf) => {
                    let _ = mf.SetPosition(&MFP_POSITIONTYPE_100NS, &PROPVARIANT::from((secs * 1e7) as i64));
                }
            }
        }
    }

    pub fn set_rate(&mut self, rate: f32) {
        self.rate = rate;
        unsafe {
            match &self.kind {
                Kind::Engine { me, ready: true, .. } => {
                    engine_rate(me, rate);
                }
                Kind::Engine { .. } => {}
                Kind::Old(mf) => {
                    let _ = mf.SetRate(rate);
                }
            }
        }
    }

    /// The speed it really plays at (a file can refuse one).
    pub fn rate(&self) -> f32 {
        unsafe {
            match &self.kind {
                Kind::Engine { me, ready: true, .. } => me.GetPlaybackRate() as f32,
                Kind::Engine { .. } => self.rate,
                Kind::Old(mf) => mf.GetRate().unwrap_or(self.rate),
            }
        }
    }

    /// How loud (0 to 1), and muted.
    pub fn set_sound(&mut self, volume: f32, muted: bool) {
        self.volume = volume;
        self.muted = muted;
        unsafe {
            match &self.kind {
                Kind::Engine { me, ready: true, .. } => {
                    let _ = me.SetVolume(volume as f64);
                    let _ = me.SetMuted(muted);
                }
                Kind::Engine { .. } => {}
                Kind::Old(mf) => {
                    let _ = mf.SetVolume(volume);
                    let _ = mf.SetMute(muted);
                }
            }
        }
    }

    /// The picture's own size in pixels, once it's known: the app shapes
    /// the window to it, so the picture fills the window edge to edge.
    pub fn picture_size(&self) -> Option<(u32, u32)> {
        let (mut w, mut h) = (0u32, 0u32);
        unsafe {
            match &self.kind {
                Kind::Engine { me, ready: true, .. } => {
                    let _ = me.GetNativeVideoSize(Some(&mut w), Some(&mut h));
                }
                Kind::Engine { .. } => {}
                Kind::Old(mf) => {
                    let mut size = SIZE::default();
                    if mf.GetNativeVideoSize(Some(&mut size), None).is_ok() {
                        (w, h) = (size.cx.max(0) as u32, size.cy.max(0) as u32);
                    }
                }
            }
        }
        (w > 0 && h > 0).then_some((w, h))
    }

    /// The window moved, was resized or needs painting: the picture fills it again.
    ///
    /// The Media Engine is told to fill the whole window when the window
    /// already has the picture's shape (`Clips::place` makes it so). Told a
    /// smaller rectangle inside it, it drew the picture at the window's top
    /// left and left the rest unpainted, so whatever was there before (the
    /// gallery's cards) showed beside it.
    pub fn fit(&self) {
        let _at = super::stall::at("the player drawing its picture at its size");
        let (left, top, right, bottom) = self.part;
        let source = MFVideoNormalizedRect { left, top, right, bottom };
        unsafe {
            match &self.kind {
                Kind::Engine { me, ready: true, .. } => {
                    let mut r = RECT::default();
                    let _ = GetClientRect(self.window, &mut r);
                    let black = MFARGB { rgbBlue: 0, rgbGreen: 0, rgbRed: 0, rgbAlpha: 255 };
                    let f = fitted(me, r);
                    let whole = (f.right - f.left - (r.right - r.left)).abs() <= 2
                        && (f.bottom - f.top - (r.bottom - r.top)).abs() <= 2;
                    // (All of it, told nothing: as it's always been.)
                    let part = (self.part != ALL).then_some(&source as *const _);
                    let _ = me.UpdateVideoStream(part, Some(if whole { &r } else { &f }), Some(&black));
                }
                Kind::Engine { .. } => {}
                Kind::Old(mf) => {
                    let _ = mf.SetVideoSourceRect(&source);
                    let _ = mf.UpdateVideo();
                }
            }
        }
    }

    /// Shows only `part` of the picture (left, top, right, bottom, of 1), as
    /// big as the window: how Clips looks closer.
    pub fn show_part(&mut self, part: (f32, f32, f32, f32)) {
        if self.part != part {
            self.part = part;
            self.fit();
        }
    }

    /// Writes how smoothly it played (frames shown and dropped) to the log.
    fn log_frames(&self) {
        let Kind::Engine { me, ready: true, .. } = &self.kind else { return };
        unsafe {
            // Each as a number, whatever kind of number Windows gives.
            let stat = |s: MF_MEDIA_ENGINE_STATISTIC| {
                me.GetStatistics(s).ok().and_then(|v| f64::try_from(&v).ok()).map(|n| {
                    if n.fract() == 0.0 {
                        format!("{n:.0}")
                    } else {
                        format!("{n:.1}")
                    }
                })
            };
            let shown = stat(MF_MEDIA_ENGINE_STATISTIC_FRAMES_RENDERED).unwrap_or_else(|| "?".into());
            let dropped = stat(MF_MEDIA_ENGINE_STATISTIC_FRAMES_DROPPED).unwrap_or_else(|| "?".into());
            let fps = stat(MF_MEDIA_ENGINE_STATISTIC_FRAMES_PER_SECOND).unwrap_or_else(|| "?".into());
            crate::config::log(&format!("clips: {}: {shown} frames shown, {dropped} dropped, {fps} fps", self.file));
        }
    }
}

impl Drop for Video {
    fn drop(&mut self) {
        let _at = super::stall::at("shutting a player down");
        self.log_frames();
        unsafe {
            match &self.kind {
                Kind::Engine { me, .. } => {
                    let _ = me.Shutdown();
                    // Its picture goes with it: black, not what was there before it.
                    set_engine_draws(self.window, false);
                    paint_now(self.window);
                }
                Kind::Old(mf) => {
                    let _ = mf.Shutdown();
                }
            }
        }
    }
}

fn secs(v: &PROPVARIANT) -> Option<f64> {
    u64::try_from(v).map(|t| t as f64 / 1e7).or_else(|_| i64::try_from(v).map(|t| t as f64 / 1e7)).ok()
}

/// A Media Engine drawing into `window`, telling `owner` its news, decoding
/// on the graphics card when it can.
unsafe fn engine(
    owner: HWND,
    window: HWND,
    id: u32,
    path: &Path,
) -> windows::core::Result<(IMFMediaEngineEx, Option<(ID3D11Device, IMFDXGIDeviceManager)>)> {
    let factory: IMFMediaEngineClassFactory =
        CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER)?;
    let mut attrs: Option<IMFAttributes> = None;
    MFCreateAttributes(&mut attrs, 4)?;
    let attrs = attrs.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
    let notify: IMFMediaEngineNotify = Notify { to: owner.0 as isize, id }.into();
    attrs.SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &notify)?;
    attrs.SetUINT64(&MF_MEDIA_ENGINE_PLAYBACK_HWND, window.0 as usize as u64)?;
    attrs.SetUINT32(&MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32)?;
    let gpu = gpu().ok();
    if let Some((_, manager)) = &gpu {
        attrs.SetUnknown(&MF_MEDIA_ENGINE_DXGI_MANAGER, manager)?;
    }
    let me: IMFMediaEngine = factory.CreateInstance(0, &attrs)?;
    let me: IMFMediaEngineEx = me.cast()?;
    // It opens it once told where; play waits for the tracks to be chosen.
    let _ = me.SetAutoPlay(false);
    if let Err(e) = me.SetSource(&BSTR::from(path.to_string_lossy().as_ref())) {
        let _ = me.Shutdown();
        return Err(e);
    }
    Ok((me, gpu))
}

/// A Direct3D 11 device for decoding, shared with the Media Engine.
///
/// One for every player: making one takes longer than opening a file does.
unsafe fn gpu() -> windows::core::Result<(ID3D11Device, IMFDXGIDeviceManager)> {
    static GPU: Mutex<Option<Gpu>> = Mutex::new(None);
    let mut made = GPU.lock().unwrap_or_else(|e| e.into_inner());
    // (Lost with its driver restarted or updated: a new one.)
    if let Some(g) = made.as_ref().filter(|g| g.0.GetDeviceRemovedReason().is_ok()) {
        return Ok((g.0.clone(), g.1.clone()));
    }
    let (device, manager) = new_gpu()?;
    *made = Some(Gpu(device.clone(), manager.clone()));
    Ok((device, manager))
}

/// The graphics card's device and Media Foundation's manager of it.
struct Gpu(ID3D11Device, IMFDXGIDeviceManager);
// Both are made to be used from any thread (the manager is how Media
// Foundation's own threads share the device).
unsafe impl Send for Gpu {}

/// Gets the graphics card ready for the first player (call it on a thread).
pub fn warm() {
    let _ = unsafe { gpu() };
}

unsafe fn new_gpu() -> windows::core::Result<(ID3D11Device, IMFDXGIDeviceManager)> {
    let mut device = None;
    D3D11CreateDevice(
        None,
        D3D_DRIVER_TYPE_HARDWARE,
        HMODULE::default(),
        D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
        None,
        D3D11_SDK_VERSION,
        Some(&mut device),
        None,
        None,
    )?;
    let device: ID3D11Device = device.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
    // The engine uses it from its own threads.
    if let Ok(mt) = device.cast::<ID3D11Multithread>() {
        let _ = mt.SetMultithreadProtected(true);
    }
    let mut token = 0u32;
    let mut manager: Option<IMFDXGIDeviceManager> = None;
    MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
    let manager = manager.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
    manager.ResetDevice(&device, token)?;
    Ok((device, manager))
}

/// Where the picture goes in `r`: as big as fits, its shape kept, centred.
unsafe fn fitted(me: &IMFMediaEngineEx, r: RECT) -> RECT {
    let (mut vw, mut vh) = (0u32, 0u32);
    let _ = me.GetNativeVideoSize(Some(&mut vw), Some(&mut vh));
    let (w, h) = ((r.right - r.left).max(1), (r.bottom - r.top).max(1));
    if vw == 0 || vh == 0 {
        return r;
    }
    let k = (w as f64 / vw as f64).min(h as f64 / vh as f64);
    let (fw, fh) = ((vw as f64 * k).round() as i32, (vh as f64 * k).round() as i32);
    let (x, y) = ((w - fw) / 2, (h - fh) / 2);
    RECT { left: r.left + x, top: r.top + y, right: r.left + x + fw, bottom: r.top + y + fh }
}

/// Whether stream `i`'s attribute `major` says it's sound.
fn is_sound(v: windows::core::Result<PROPVARIANT>) -> Option<bool> {
    let v = v.ok()?;
    let g = unsafe { PropVariantToGUID(&v) }.ok()?;
    Some(g == MFMediaType_Audio)
}

/// Which streams are sound (picture first, then sound, when not told) and
/// which of them to hear: track `listen`, or the first. In the file's own
/// order, which isn't always how Windows lists them (see `sound_order`).
fn pick(n: u32, sound: impl Fn(u32) -> Option<bool>, listen: usize) -> (Vec<u32>, bool, usize) {
    let told: Vec<Option<bool>> = (0..n).map(&sound).collect();
    let mut audio = crate::clips::sound_order(&told);
    let known = told.iter().any(|t| t.is_some());
    if !known && n > 1 {
        audio = (1..n).collect();
    }
    let at = if listen < audio.len() { listen } else { 0 };
    (audio, known, at)
}

/// Hears only sound track `listen` (the Media Engine): chosen, then applied.
unsafe fn engine_sound(me: &IMFMediaEngineEx, listen: usize) -> String {
    let n = me.GetNumberOfStreams().unwrap_or(0);
    let (audio, known, at) = pick(n, |i| is_sound(me.GetStreamAttribute(i, &MF_MT_MAJOR_TYPE)), listen);
    let mut refused = Vec::new();
    for (k, &i) in audio.iter().enumerate() {
        if let Err(e) = me.SetStreamSelection(i, k == at) {
            refused.push(format!("{i} ({e})"));
        }
    }
    let applied = me.ApplyStreamSelections();
    let on: Vec<u32> = (0..n).filter(|&i| me.GetStreamSelection(i).is_ok_and(|b| b.as_bool())).collect();
    let mut note = format!(
        "{n} streams, sound at {audio:?}{}, track {at} asked, streams {on:?} on",
        if known { "" } else { " (guessed)" }
    );
    if !refused.is_empty() {
        note.push_str(&format!(", selection refused for {}", refused.join(", ")));
    }
    if let Err(e) = applied {
        note.push_str(&format!(", not applied ({e})"));
    }
    note
}

/// Hears only sound track `listen` (MFPlay): chosen before the item is set.
unsafe fn old_sound(item: &IMFPMediaItem, listen: usize) -> String {
    let n = item.GetNumberOfStreams().unwrap_or(0);
    let (audio, known, at) = pick(n, |i| is_sound(item.GetStreamAttribute(i, &MF_MT_MAJOR_TYPE)), listen);
    for (k, &i) in audio.iter().enumerate() {
        let _ = item.SetStreamSelection(i, k == at);
    }
    let on: Vec<u32> = (0..n).filter(|&i| item.GetStreamSelection(i).is_ok_and(|b| b.as_bool())).collect();
    format!(
        "{n} streams, sound at {audio:?}{}, track {at} asked, streams {on:?} on",
        if known { "" } else { " (guessed)" }
    )
}

/// Has the engine play at `rate`, now and whenever it's told to play again:
/// each `Play` after a pause goes back to its default speed.
unsafe fn engine_rate(me: &IMFMediaEngine, rate: f32) {
    let _ = me.SetDefaultPlaybackRate(rate as f64);
    let _ = me.SetPlaybackRate(rate as f64);
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// Held by each test that plays a video for real: one at a time, as they'd
    /// slow each other down (and one times how fast it plays).
    pub(in crate::apps) fn alone() -> std::sync::MutexGuard<'static, ()> {
        static PLAYING: Mutex<()> = Mutex::new(());
        PLAYING.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The Media Engine hears the track asked for, whichever way it lists them.
    #[test]
    fn the_engine_hears_the_track_asked_for() {
        let _alone = alone();
        unsafe {
            let file = crate::clips::tests::tracks_file("engine", 4);
            let window = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                windows::core::w!("STATIC"),
                None,
                WS_POPUP,
                0,
                0,
                320,
                240,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let (me, _gpu) = engine(HWND::default(), window, 0, &file).unwrap();
            let started = std::time::Instant::now();
            while me.GetReadyState() < 1 && started.elapsed().as_secs() < 20 {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            let n = me.GetNumberOfStreams().unwrap_or(0);
            let (audio, known, _) = pick(n, |i| is_sound(me.GetStreamAttribute(i, &MF_MT_MAJOR_TYPE)), 0);
            let number = |i: u32, key| {
                me.GetStreamAttribute(i, key).ok().and_then(|v| u32::try_from(&v).ok()).unwrap_or(0)
            };
            let forms: Vec<(u32, u32)> = audio
                .iter()
                .map(|&i| (number(i, &MF_MT_AUDIO_SAMPLES_PER_SECOND), number(i, &MF_MT_AUDIO_NUM_CHANNELS)))
                .collect();
            let state = me.GetReadyState();
            let _ = me.Shutdown();
            let _ = DestroyWindow(window);
            let _ = std::fs::remove_file(&file);
            let want: Vec<(u32, u32)> = (0..4).map(crate::clips::tests::track_form).collect();
            assert_eq!(forms, want, "state {state}, {n} streams, sound at {audio:?} (known: {known})");
        }
    }

    /// Opened paused part-way in (as dragging along the timeline does), it
    /// says when its picture is there: the one before stays up until then.
    #[test]
    fn says_when_its_picture_is_there() {
        let _alone = alone();
        unsafe {
            let file = crate::clips::tests::tracks_file("shown", 2);
            let make = |parent: Option<HWND>, style| {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    windows::core::w!("STATIC"),
                    None,
                    style,
                    0,
                    0,
                    320,
                    240,
                    parent,
                    None,
                    None,
                    None,
                )
                .unwrap()
            };
            let owner = make(None, WS_POPUP | WS_VISIBLE);
            let window = make(Some(owner), WS_CHILD | WS_VISIBLE);
            let mut v = Video::open(owner, window, &file, 1.5, 0).unwrap();
            v.pause();
            assert!(!v.shown() && !engine_draws(window));
            let mut events = Vec::new();
            while v.pictured.is_none() && v.opened.elapsed().as_secs() < 20 {
                let mut m = MSG::default();
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                    if m.message == ENGINE_EVENT {
                        events.push((m.wParam.0, v.opened.elapsed().as_millis()));
                        let _ = v.event(m.wParam.0, m.lParam.0);
                    }
                    DispatchMessageW(&m);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            let (pictured, draws) = (v.pictured.is_some(), engine_draws(window));
            drop(v);
            let after = engine_draws(window);
            let _ = DestroyWindow(owner);
            let _ = std::fs::remove_file(&file);
            assert!(pictured && draws && !after, "events {events:?}, drawing {draws}, after {after}");
        }
    }

    /// The speed picked stays through a pause, a seek, and the next file
    /// opening (a timeline's next minute): what it says, and what it plays at.
    #[test]
    fn keeps_its_speed_when_it_plays_on() {
        let _alone = alone();
        unsafe {
            let file = crate::clips::tests::tracks_file("speed", 6);
            let make = |parent: Option<HWND>, style| {
                let class = windows::core::w!("STATIC");
                CreateWindowExW(WINDOW_EX_STYLE(0), class, None, style, 0, 0, 320, 240, parent, None, None, None).unwrap()
            };
            let owner = make(None, WS_POPUP | WS_VISIBLE);
            let window = make(Some(owner), WS_CHILD | WS_VISIBLE);
            let mut v = Video::open(owner, window, &file, 0.5, 0).unwrap();
            let run = |v: &mut Video, secs: f64, until: &dyn Fn(&Video) -> bool| {
                let started = Instant::now();
                while started.elapsed().as_secs_f64() < secs && !until(v) {
                    let mut m = MSG::default();
                    while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                        if m.message == ENGINE_EVENT {
                            let _ = v.event(m.wParam.0, m.lParam.0);
                        }
                        DispatchMessageW(&m);
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            };
            // How fast it says it plays, and how fast it went: a second's
            // worth of short steps, the middle one, leaving out those it
            // didn't move in or that it began or ended part way. Beside the
            // other tests the player can stand still for a second or two as
            // it plays on; once it moves it's at its speed at once.
            let mut said = Vec::new();
            let mut look = |v: &mut Video, what: &'static str, want: f32| {
                let (since, mut steps) = (Instant::now(), Vec::new());
                let (mut from, mut at) = (v.position().unwrap_or(0.0), Instant::now());
                while steps.len() < 10 && since.elapsed() < Duration::from_secs(20) {
                    run(v, 0.1, &|_| false);
                    let (to, now) = (v.position().unwrap_or(0.0), Instant::now());
                    if to != from {
                        steps.push((to - from) / (now - at).as_secs_f64());
                    }
                    (from, at) = (to, now);
                }
                steps.sort_by(f64::total_cmp);
                said.push((what, want, v.rate(), steps.get(steps.len() / 2).copied().unwrap_or(0.0)));
            };
            // Asked for before it's open, as a timeline's next minute is.
            v.set_rate(1.5);
            run(&mut v, 20.0, &|v| v.pictured.is_some());
            look(&mut v, "opened at it", 1.5);
            v.pause();
            run(&mut v, 0.3, &|_| false);
            v.play();
            look(&mut v, "played on", 1.5);
            v.pause();
            v.set_rate(0.5);
            v.play();
            look(&mut v, "changed while paused", 0.5);
            v.seek(1.0);
            look(&mut v, "moved", 0.5);
            drop(v);
            let _ = DestroyWindow(owner);
            let _ = std::fs::remove_file(&file);
            let right = said.iter().all(|&(_, want, rate, went)| (rate - want).abs() < 0.01 && (went - want as f64).abs() < 0.1);
            assert!(right, "(when, wanted, said, played at): {said:?}");
        }
    }

    #[test]
    fn picks_the_track_asked_for() {
        // A clip: the picture, then the Mix and two apps.
        let told = |i: u32| Some(i > 0);
        assert_eq!(pick(4, told, 0), (vec![1, 2, 3], true, 0));
        assert_eq!(pick(4, told, 2), (vec![1, 2, 3], true, 2));
        // The same, listed last first.
        assert_eq!(pick(4, |i| Some(i < 3), 0), (vec![2, 1, 0], true, 0));
        // A track that isn't there: the first (the Mix).
        assert_eq!(pick(4, told, 7), (vec![1, 2, 3], true, 0));
        // Not told: the picture first, then the sound.
        assert_eq!(pick(3, |_| None, 1), (vec![1, 2], false, 1));
        // Only a picture.
        assert_eq!(pick(1, |_| Some(false), 0), (vec![], true, 0));
    }
}
