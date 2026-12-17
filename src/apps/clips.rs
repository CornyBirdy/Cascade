//! Clips (`cascade.exe --clips [clip]`): the game clips and recordings that
//! game capture saved (see `capture`), as a gallery of thumbnails a game at a
//! time, and an editor for one: play it, move along its timeline (with the
//! bookmarks set while playing on it), pick a part and save it as a clip of
//! its own or cut the clip down to it, bookmark more, rename it, show it in
//! its folder or send it to the Recycle Bin.
//!
//! Cutting copies the picture and sound as they are (see `crate::clips::cut`),
//! from the keyframe at or before the start (one comes every second).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::{App, Ctx, Kit, Look, Mouse};
use crate::clips::{Clip, Session, Side};
use crate::gfx::{Align, Color, Fonts, Painter};
use crate::theme::Depth;

/// The header, the game filter's row, and the editor's panel under the picture.
const TOP: f32 = 64.0;
const CHIPS: f32 = 44.0;
const PANEL: f32 = 156.0;
/// The gallery's cards: their least width and the gaps between them.
const CARD_MIN: f32 = 250.0;
const GAP: f32 = 16.0;
/// Thumbnails are fetched this big (square, the picture fitted inside).
const THUMB_PX: u32 = 384;

/// From the picture: repaint it, toggle play, toggle fullscreen.
const VIDEO_PAINT: u32 = WM_APP + 5;
const VIDEO_CLICK: u32 = WM_APP + 6;
/// A thumbnail (and length) arrived.
const LOADED: u32 = WM_APP + 10;
/// A cut finished (lparam: a boxed `Done`).
const CUT_DONE: u32 = WM_APP + 11;
/// Open the settings (from `--clips --settings` while Clips is open; wparam:
/// the row of `clipset::ROWS` to show, plus one, or 0).
const OPEN_SETTINGS: u32 = WM_APP + 12;

// Buttons.
const BACK: u32 = 1;
const OPEN_FOLDER: u32 = 2;
const REFRESH: u32 = 3;
const PLAY: u32 = 4;
const SET_START: u32 = 5;
const SET_END: u32 = 6;
const MARK: u32 = 7;
const PREV_MARK: u32 = 8;
const NEXT_MARK: u32 = 9;
const SAVE_NEW: u32 = 10;
const TRIM: u32 = 11;
const RENAME: u32 = 12;
const SHOW: u32 = 13;
const DELETE: u32 = 14;
const WHOLE: u32 = 15;
const SETTINGS: u32 = 16;
const TAB_CLIPS: u32 = 20;
const TAB_TIMELINE: u32 = 21;
const CHIP: u32 = 100;
const CARD: u32 = 1000;
const SESSION: u32 = 5000;

/// A card in the gallery: a clip, or a timeline session.
struct Card {
    id: u32,
    /// The video its thumbnail (and length) comes from.
    thumb: PathBuf,
    title: String,
    line: String,
    /// Its length, when known without the thumbnail's.
    secs: Option<f64>,
    recording: bool,
    marks: usize,
}

/// A clip's thumbnail (premultiplied BGRA, `THUMB_PX` square) and length.
struct Thumb {
    px: Option<Vec<u8>>,
    secs: Option<f64>,
}

type Loaded = Arc<Mutex<HashMap<PathBuf, Thumb>>>;

/// What a cut came to: the new clip, or what went wrong.
type Done = Result<(PathBuf, f64, bool), String>;

#[derive(Clone, Copy, PartialEq)]
enum Drag {
    Start,
    End,
    Head,
}

struct Clips {
    hwnd: HWND,
    video: HWND,
    root: PathBuf,
    clips: Vec<Clip>,
    /// The game picked over the gallery (None: all).
    filter: Option<String>,
    scroll: f32,
    max_scroll: f32,
    loaded: Loaded,
    asked: std::collections::HashSet<PathBuf>,
    bitmaps: HashMap<PathBuf, (u32, ID2D1Bitmap)>,
    /// The clip open in the editor.
    open: Option<Clip>,
    mf: Option<IMFPMediaPlayer>,
    pos: f64,
    len: f64,
    playing: bool,
    /// The part picked, in seconds (the end None: to the end).
    sel: (f64, Option<f64>),
    drag: Option<Drag>,
    /// The name being typed (Rename).
    renaming: Option<String>,
    busy: bool,
    status: Option<(String, Instant)>,
    /// The shortcuts, for the empty gallery's hint.
    keys: (String, String),
    /// The gallery shows the timeline's sessions rather than clips.
    timeline_tab: bool,
    sessions: Vec<(PathBuf, Session)>,
    /// The session open in the editor: its folder, it, and where its first piece starts.
    session: Option<(PathBuf, Session, f64)>,
    /// What the editor plays, laid end to end: each file and where it starts (one, for a clip).
    pieces: Vec<(PathBuf, f64)>,
    piece: usize,
    /// The timeline's limits, for the Timeline tab's line.
    timeline: (bool, u32, u32),
    /// Game clips' settings, open over the gallery (the gear).
    settings: Option<super::clipset::View>,
}

unsafe extern "system" fn video_proc(hwnd: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let parent = GetParent(hwnd).unwrap_or_default();
    match m {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            FillRect(dc, &ps.rcPaint, HBRUSH(GetStockObject(BLACK_BRUSH).0));
            let _ = EndPaint(hwnd, &ps);
            let _ = PostMessageW(Some(parent), VIDEO_PAINT, WPARAM(0), LPARAM(0));
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_LBUTTONUP => {
            let _ = PostMessageW(Some(parent), VIDEO_CLICK, WPARAM(0), LPARAM(0));
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, m, wp, lp),
    }
}

/// "1:05", "1:02:03".
fn hms(s: f64) -> String {
    let s = s.max(0.0).round() as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// A new clip saved from the timeline: in the game's folder, named for the game and now.
fn timeline_clip_path(root: &Path, game: &str) -> PathBuf {
    let safe: String =
        game.chars().map(|c| if "<>:\"/\\|?*".contains(c) || c.is_control() { ' ' } else { c }).collect();
    let safe = safe.trim().trim_end_matches('.');
    let safe = if safe.is_empty() { "Game" } else { safe };
    let dir = root.join(safe);
    let _ = std::fs::create_dir_all(&dir);
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    let base =
        format!("{safe} {:04}-{:02}-{:02} {:02}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond);
    let mut p = dir.join(format!("{base}.mp4"));
    let mut n = 2;
    while p.exists() {
        p = dir.join(format!("{base} ({n}).mp4"));
        n += 1;
    }
    p
}

/// A file's time as Windows' short date and time.
fn when(t: std::time::SystemTime) -> String {
    let unix = t.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() / 100).unwrap_or(0) as u64;
    crate::filesio::date_text(unix + 116_444_736_000_000_000)
}

fn glyph(p: &Painter, f: &Fonts, code: u32, x: f32, y: f32, size: f32, c: Color) {
    if let (Some(font), Some(ch)) = (&f.icons, char::from_u32(code)) {
        p.text(&ch.to_string(), font, x, y, size, size, Align::Center, c);
    }
}

impl Clips {
    fn refresh(&mut self) {
        self.clips = crate::clips::list(&self.root);
        self.sessions = crate::clips::sessions(&self.root);
        if self.filter.as_ref().is_some_and(|g| !self.clips.iter().any(|c| &c.game == g)) {
            self.filter = None;
        }
        // Thumbnails and lengths for the ones not asked for yet (a session's from its first piece), on a thread.
        let firsts = self.sessions.iter().filter_map(|(d, s)| s.pieces.first().map(|p| d.join(&p.file)));
        let want: Vec<PathBuf> =
            self.clips.iter().map(|c| c.path.clone()).chain(firsts).filter(|p| !self.asked.contains(p)).collect();
        if want.is_empty() {
            return;
        }
        self.asked.extend(want.iter().cloned());
        let (loaded, hwnd) = (self.loaded.clone(), self.hwnd.0 as isize);
        crate::named("clips thumbs", move || unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            );
            for p in want {
                let px = crate::filesio::thumbnail(&p.to_string_lossy(), THUMB_PX);
                let secs = crate::clips::duration(&p);
                loaded.lock().unwrap_or_else(|e| e.into_inner()).insert(p, Thumb { px, secs });
                let _ = PostMessageW(Some(HWND(hwnd as *mut _)), LOADED, WPARAM(0), LPARAM(0));
            }
        });
    }

    /// Opens game clips' settings over the gallery (at setting `key`, if any).
    fn open_settings(&mut self, key: Option<&str>) {
        if self.open.is_some() {
            self.close_editor();
        }
        match &mut self.settings {
            Some(s) => s.go_to(key),
            None => self.settings = Some(super::clipset::View::new(self.hwnd, key)),
        }
    }

    /// The settings, once they've gone (closed with no animation, or at its end).
    fn settings_gone(&mut self) -> bool {
        if !self.settings.as_ref().is_some_and(|s| s.done()) {
            return false;
        }
        self.settings = None;
        self.settings_closed();
        true
    }

    /// The settings were closed: what the gallery shows of them, read again.
    fn settings_closed(&mut self) {
        let s = crate::config::Config::load().clips;
        self.keys = (s.key.clone(), s.record_key.clone());
        self.timeline = (s.timeline && s.background(), s.timeline_seconds, s.timeline_gb);
        let root = s.folder();
        if root != self.root {
            self.root = root;
            self.filter = None;
        }
        self.refresh();
    }

    fn shown(&self) -> Vec<usize> {
        (0..self.clips.len()).filter(|&i| self.filter.as_ref().is_none_or(|g| &self.clips[i].game == g)).collect()
    }

    fn say(&mut self, text: impl Into<String>) {
        self.status = Some((text.into(), Instant::now()));
    }

    fn secs_of(&self, path: &Path) -> Option<f64> {
        self.loaded.lock().ok()?.get(path)?.secs
    }

    fn place(&self) {
        unsafe {
            if self.open.is_none() {
                let _ = ShowWindow(self.video, SW_HIDE);
                return;
            }
            let mut r = RECT::default();
            let _ = GetClientRect(self.hwnd, &mut r);
            let k = crate::appwin::scale(self.hwnd);
            let (top, panel) = ((TOP * k) as i32, (PANEL * k) as i32);
            let _ = MoveWindow(self.video, 0, top, r.right, (r.bottom - top - panel).max(1), true);
            let _ = ShowWindow(self.video, SW_SHOWNA);
            if let Some(mf) = &self.mf {
                let _ = mf.UpdateVideo();
            }
        }
    }

    /// Lets go of the file (to rename, cut or delete it).
    fn unload(&mut self) {
        if let Some(mf) = self.mf.take() {
            unsafe {
                let _ = mf.Shutdown();
            }
        }
        self.playing = false;
    }

    /// Plays from `at` (seconds along the whole, across pieces).
    fn load(&mut self, at: f64) {
        self.unload();
        let Some(clip) = &self.open else { return };
        let Some(i) =
            self.pieces.iter().rposition(|(_, s)| *s <= at + 0.001).or((!self.pieces.is_empty()).then_some(0))
        else {
            return;
        };
        self.piece = i;
        let (path, start) = self.pieces[i].clone();
        let at = (at - start).max(0.0);
        unsafe {
            let mut mf: Option<IMFPMediaPlayer> = None;
            if MFPCreateMediaPlayer(
                PCWSTR::null(),
                false,
                MFP_CREATION_OPTIONS(0),
                None,
                Some(self.video),
                Some(&mut mf),
            )
            .is_err()
            {
                self.say("Windows' media player couldn't start");
                return;
            }
            let Some(mf) = mf else { return };
            let mut item: Option<IMFPMediaItem> = None;
            let url = HSTRING::from(path.as_os_str());
            if mf.CreateMediaItemFromURL(&url, true, 0, Some(&mut item)).is_err() || item.is_none() {
                self.say("Couldn't play this clip");
                return;
            }
            let _ = mf.SetMediaItem(item.as_ref());
            if at > 0.0 {
                let _ = mf.SetPosition(&MFP_POSITIONTYPE_100NS, &PROPVARIANT::from((at * 1e7) as i64));
            }
            let _ = mf.Play();
            self.playing = true;
            self.mf = Some(mf);
            let title = format!("{} \u{2014} Clips", clip.name());
            let _ = SetWindowTextW(self.hwnd, &HSTRING::from(title));
        }
        self.place();
    }

    fn edit(&mut self, clip: Clip) {
        self.len = self.secs_of(&clip.path).unwrap_or(0.0);
        self.pieces = vec![(clip.path.clone(), 0.0)];
        self.session = None;
        self.open = Some(clip);
        self.pos = 0.0;
        self.sel = (0.0, None);
        self.renaming = None;
        self.load(0.0);
    }

    /// A timeline session in the editor: its pieces played one after another.
    fn edit_session(&mut self, i: usize) {
        let Some((dir, s)) = self.sessions.get(i).cloned() else { return };
        let (first, end) = s.span();
        self.pieces = s.pieces.iter().map(|p| (dir.join(&p.file), p.start - first)).collect();
        self.len = end - first;
        let side = Side {
            game: s.game.clone(),
            kind: "timeline".into(),
            codec: s.codec.clone(),
            audio_tracks: vec!["Mix".into()],
            bookmarks: s.bookmarks.iter().map(|b| b - first).filter(|b| *b >= 0.0 && *b <= end - first).collect(),
        };
        self.open = Some(Clip {
            path: dir.clone(),
            game: s.game.clone(),
            side,
            modified: std::time::UNIX_EPOCH + std::time::Duration::from_secs(s.started),
            bytes: s.bytes(),
        });
        self.session = Some((dir, s, first));
        self.pos = 0.0;
        self.sel = (0.0, None);
        self.renaming = None;
        self.load(0.0);
    }

    fn close_editor(&mut self) {
        self.unload();
        self.session = None;
        self.pieces.clear();
        self.open = None;
        self.renaming = None;
        self.drag = None;
        unsafe {
            let _ = SetWindowTextW(self.hwnd, w!("Clips"));
        }
        self.place();
        self.refresh();
    }

    fn toggle(&mut self) {
        let Some(mf) = &self.mf else { return };
        unsafe {
            if self.playing {
                let _ = mf.Pause();
            } else {
                let _ = mf.Play();
            }
        }
        self.playing = !self.playing;
    }

    fn seek(&mut self, secs: f64) {
        let s = secs.clamp(0.0, self.len.max(0.0));
        let i = self.pieces.iter().rposition(|(_, st)| *st <= s + 0.001).unwrap_or(0);
        // Another piece of a timeline: that one, played or paused as this was.
        if i != self.piece || self.mf.is_none() {
            let was = self.playing;
            self.load(s);
            if !was {
                self.toggle();
            }
            self.pos = s;
            return;
        }
        let start = self.pieces.get(i).map_or(0.0, |p| p.1);
        let Some(mf) = &self.mf else { return };
        unsafe {
            let _ = mf.SetPosition(&MFP_POSITIONTYPE_100NS, &PROPVARIANT::from(((s - start) * 1e7) as i64));
        }
        self.pos = s;
    }

    /// The bookmarks were changed in the editor: kept with the clip, or the session.
    fn save_marks(&mut self) {
        let Some(clip) = &self.open else { return };
        match &mut self.session {
            Some((dir, s, first)) => {
                s.bookmarks = clip.side.bookmarks.iter().map(|b| b + *first).collect();
                // The session as it is on disk now (a game still playing adds pieces), with these bookmarks.
                let mut now = Session::load(dir).unwrap_or_else(|| s.clone());
                now.bookmarks = s.bookmarks.clone();
                now.save(dir);
            }
            None => clip.side.save(&clip.path),
        }
    }

    fn sel_end(&self) -> f64 {
        self.sel.1.unwrap_or(self.len).min(self.len.max(0.0))
    }

    fn marks(&self) -> Vec<f64> {
        self.open.as_ref().map(|c| c.side.bookmarks.clone()).unwrap_or_default()
    }

    /// The timeline's rect (x, y, w, h) in a window `w` by `h`.
    fn timeline(w: f32, h: f32) -> (f32, f32, f32, f32) {
        (88.0, h - PANEL + 30.0, (w - 176.0).max(40.0), 30.0)
    }

    fn time_at(&self, x: f32, w: f32, h: f32) -> f64 {
        let (tx, _, tw, _) = Self::timeline(w, h);
        (((x - tx) / tw).clamp(0.0, 1.0) as f64) * self.len
    }

    fn add_mark(&mut self) {
        let t = (self.pos * 10.0).round() / 10.0;
        let Some(clip) = &mut self.open else { return };
        let b = &mut clip.side.bookmarks;
        if b.iter().any(|m| (m - t).abs() < 0.5) {
            return;
        }
        b.push(t);
        b.sort_by(|a, b| a.total_cmp(b));
        self.save_marks();
        self.say(format!("Bookmark at {}", hms(t)));
    }

    fn jump_mark(&mut self, forward: bool) {
        let marks = self.marks();
        let next = if forward {
            marks.iter().copied().find(|&m| m > self.pos + 0.3)
        } else {
            marks.iter().rev().copied().find(|&m| m < self.pos - 0.3)
        };
        if let Some(m) = next {
            self.seek(m);
        }
    }

    /// Saves the picked part: as a new clip beside this one, or in its place.
    fn cut(&mut self, in_place: bool) {
        let Some(clip) = self.open.clone() else { return };
        let (from, to) = (self.sel.0, self.sel_end());
        if self.busy || to - from < 1.0 {
            self.say("Pick at least a second to keep");
            return;
        }
        if !in_place && self.session.is_none() && from <= 0.5 && to >= self.len - 0.5 {
            self.say("That's the whole clip: move the start or end first");
            return;
        }
        if in_place && self.session.is_some() {
            return;
        }
        self.busy = true;
        if in_place {
            self.unload();
        }
        // From a timeline: a new clip in the game's folder, joined from its pieces.
        let from_session = self.session.as_ref().map(|(_, s, _)| (s.clone(), self.pieces.clone()));
        let root = self.root.clone();
        self.say(if in_place { "Cutting\u{2026}" } else { "Saving\u{2026}" });
        let hwnd = self.hwnd.0 as isize;
        crate::named("clips cut", move || {
            unsafe {
                let _ = windows::Win32::System::Com::CoInitializeEx(
                    None,
                    windows::Win32::System::Com::COINIT_MULTITHREADED,
                );
            }
            let owner = HWND(hwnd as *mut _);
            let done: Done = if let Some((s, pieces)) = from_session {
                let dst = timeline_clip_path(&root, &s.game);
                match crate::clips::join(&pieces, &dst, from, to) {
                    Ok((real, len)) => {
                        let side = Side {
                            game: s.game.clone(),
                            kind: "clip".into(),
                            codec: s.codec.clone(),
                            audio_tracks: vec!["Mix".into()],
                            bookmarks: clip.side.bookmarks.clone(),
                        };
                        side.cut(real, real + len).save(&dst);
                        Ok((dst, len, false))
                    }
                    Err(e) => {
                        let _ = std::fs::remove_file(&dst);
                        Err(e.message())
                    }
                }
            } else if in_place {
                crate::clips::trim_in_place(owner, &clip.path, from, to)
                    .map(|len| (clip.path.clone(), len, true))
                    .map_err(|e| e.message())
            } else {
                let dst = crate::clips::beside(&clip.path, "cut");
                match crate::clips::cut(&clip.path, &dst, from, to) {
                    Ok((_, len)) => Ok((dst, len, false)),
                    Err(e) => {
                        let _ = std::fs::remove_file(&dst);
                        Err(e.message())
                    }
                }
            };
            let ptr = Box::into_raw(Box::new(done));
            unsafe {
                if PostMessageW(Some(owner), CUT_DONE, WPARAM(0), LPARAM(ptr as isize)).is_err() {
                    drop(Box::from_raw(ptr));
                }
            }
        });
    }

    fn cut_done(&mut self, done: Done) {
        self.busy = false;
        match done {
            Ok((path, len, in_place)) => {
                self.asked.remove(&path);
                self.loaded.lock().unwrap_or_else(|e| e.into_inner()).remove(&path);
                if in_place {
                    // The cut clip, opened again from its start.
                    if let Some(c) = &mut self.open {
                        c.side = Side::load(&path).unwrap_or_default();
                    }
                    self.len = len;
                    self.sel = (0.0, None);
                    self.load(0.0);
                    self.say(format!("Cut to {} (the original is in the Recycle Bin)", hms(len)));
                } else {
                    let name = path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    self.say(format!("Saved \u{201C}{name}\u{201D} ({})", hms(len)));
                }
                self.refresh();
            }
            Err(e) => {
                if self.mf.is_none() {
                    self.load(self.pos);
                }
                self.say(format!("Couldn't cut the clip ({e})"));
            }
        }
    }

    fn finish_rename(&mut self) {
        let Some(name) = self.renaming.take() else { return };
        let Some(clip) = self.open.clone() else { return };
        if name.trim() == clip.name() {
            return;
        }
        let at = self.pos;
        self.unload();
        match crate::clips::rename(&clip.path, &name) {
            Ok(to) => {
                if let Some(c) = &mut self.open {
                    c.path = to;
                }
                self.say("Renamed");
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => self.say("A clip already has that name"),
            Err(_) => self.say("Couldn't rename the clip"),
        }
        self.load(at);
    }

    fn delete(&mut self) {
        let Some(clip) = self.open.clone() else { return };
        self.unload();
        // A session goes as its whole folder.
        let files: Vec<String> = if self.session.is_some() {
            vec![clip.path.to_string_lossy().into_owned()]
        } else {
            [clip.path.clone(), Side::path_for(&clip.path)]
                .iter()
                .filter(|p| p.exists())
                .map(|p| p.to_string_lossy().into_owned())
                .collect()
        };
        let hwnd = self.hwnd.0 as isize;
        crate::deskicons::delete_then(self.hwnd, &files, false, move || unsafe {
            // The gallery reads the folder again once it's gone.
            let _ = PostMessageW(Some(HWND(hwnd as *mut _)), LOADED, WPARAM(1), LPARAM(0));
        });
        let what = if self.session.is_some() { format!("{}'s timeline", clip.game) } else { clip.name() };
        self.say(format!("\u{201C}{what}\u{201D} moved to the Recycle Bin"));
        self.close_editor();
    }

    /// The cards the gallery shows now: clips (of the game picked), or the timeline's sessions.
    fn cards(&self) -> Vec<Card> {
        if self.timeline_tab {
            return self
                .sessions
                .iter()
                .enumerate()
                .filter_map(|(i, (dir, s))| {
                    let first = s.pieces.first()?;
                    let (a, b) = s.span();
                    let started = std::time::UNIX_EPOCH + std::time::Duration::from_secs(s.started);
                    Some(Card {
                        id: SESSION + i as u32,
                        thumb: dir.join(&first.file),
                        title: s.game.clone(),
                        line: format!("{} \u{00B7} {}", when(started), crate::appwin::size_text(s.bytes())),
                        secs: Some(b - a),
                        recording: false,
                        marks: s.bookmarks.iter().filter(|m| **m >= a && **m <= b).count(),
                    })
                })
                .collect();
        }
        self.shown()
            .into_iter()
            .map(|i| {
                let c = &self.clips[i];
                let mut line = when(c.modified);
                if self.filter.is_none() && !c.game.is_empty() {
                    line = format!("{} \u{00B7} {line}", c.game);
                }
                Card {
                    id: CARD + i as u32,
                    thumb: c.path.clone(),
                    title: c.name(),
                    line: format!("{line} \u{00B7} {}", crate::appwin::size_text(c.bytes)),
                    secs: None,
                    recording: c.is_recording(),
                    marks: c.side.bookmarks.len(),
                }
            })
            .collect()
    }

    fn draw_gallery(&mut self, p: &Painter, f: &Fonts, w: f32, h: f32, kit: &mut Kit) {
        let st = super::style();
        let cards = self.cards();
        // The header: the title, how many and how big, Clips or Timeline, and the folder.
        p.text("Clips", &f.title, 24.0, 10.0, 300.0, 30.0, Align::Left, st.ink(0.95));
        let sub = if self.timeline_tab {
            let bytes: u64 = self.sessions.iter().map(|(_, s)| s.bytes()).sum();
            let secs: f64 = self.sessions.iter().map(|(_, s)| s.pieces.iter().map(|p| p.len).sum::<f64>()).sum();
            format!("{} kept \u{00B7} {}", hms(secs), crate::appwin::size_text(bytes))
        } else {
            let shown = self.shown();
            let bytes: u64 = shown.iter().map(|&i| self.clips[i].bytes).sum();
            let count = match shown.len() {
                1 => "1 clip".to_string(),
                n => format!("{n} clips"),
            };
            format!("{count} \u{00B7} {}", crate::appwin::size_text(bytes))
        };
        p.text(&sub, &f.small, 24.0, 38.0, 400.0, 18.0, Align::Left, st.ink(0.6));
        kit.button(p, f, w - 224.0, 16.0, 136.0, 32.0, "Open folder", Some(0xE838), Look::Soft, OPEN_FOLDER);
        kit.round(p, f, w - 68.0, 32.0, 16.0, 0xE72C, Look::Plain, REFRESH);
        // Game clips' settings.
        kit.round(p, f, w - 28.0, 32.0, 16.0, 0xE713, Look::Plain, SETTINGS);
        let tabs = w - 224.0 - 16.0 - 2.0 * 104.0 - 6.0;
        for (k, (label, id, on)) in
            [("Clips", TAB_CLIPS, !self.timeline_tab), ("Timeline", TAB_TIMELINE, self.timeline_tab)]
                .into_iter()
                .enumerate()
        {
            let look = if on { Look::Chosen } else { Look::Plain };
            let icon = if id == TAB_CLIPS { 0xE714 } else { 0xE81C };
            kit.button(p, f, tabs + k as f32 * 110.0, 16.0, 104.0, 32.0, label, Some(icon), look, id);
        }

        let y = TOP;
        if self.timeline_tab {
            // What the timeline is, and its limits.
            let (on, secs, gb) = self.timeline;
            let line = if on {
                format!(
                    "Everything you play is kept here for {} (at most {gb} GB), the oldest first to go. Open a session to go back to any moment and save it as a clip.",
                    crate::capture::settings::show_secs(secs)
                )
            } else {
                "The timeline is off: turn on Keep a timeline on disk in Clips' settings (the gear).".to_string()
            };
            p.text_wrap(&line, &f.small, 24.0, y + 4.0, w - 48.0, 34.0, st.ink(0.65));
        } else {
            // The games, to show one at a time.
            let games = crate::clips::games(&self.clips);
            let mut x = 24.0;
            let all =
                std::iter::once(("All".to_string(), None)).chain(games.iter().map(|g| (g.clone(), Some(g.clone()))));
            for (j, (label, game)) in all.enumerate() {
                let cw = p.measure(&label, &f.body) + 28.0;
                if x + cw > w - 24.0 {
                    break;
                }
                let look = if self.filter == game { Look::Chosen } else { Look::Soft };
                kit.button(p, f, x, y, cw, 30.0, &label, None, look, CHIP + j as u32);
                x += cw + 8.0;
            }
        }

        let y0 = TOP + CHIPS;
        if cards.is_empty() {
            let msg = if self.timeline_tab {
                "Nothing on the timeline yet: it fills while you play.".to_string()
            } else if self.clips.is_empty() {
                format!(
                    "No clips yet. In a game, {} saves the last moments and {} starts a recording.",
                    self.keys.0, self.keys.1
                )
            } else {
                "No clips of this game".to_string()
            };
            glyph(p, f, 0xE714, w / 2.0 - 20.0, y0 + 60.0, 40.0, st.ink(0.35));
            p.text_wrap(&msg, &f.body, w / 2.0 - 220.0, y0 + 116.0, 440.0, 60.0, st.ink(0.65));
            self.max_scroll = 0.0;
            return;
        }
        // The cards, as many across as fit.
        let inner = w - 48.0;
        let cols = (((inner + GAP) / (CARD_MIN + GAP)).floor() as usize).max(1);
        let cw = (inner - GAP * (cols - 1) as f32) / cols as f32;
        let th = cw * 9.0 / 16.0;
        let ch = th + 60.0;
        let rows = cards.len().div_ceil(cols);
        let total = rows as f32 * (ch + GAP);
        self.max_scroll = (total - (h - y0 - 8.0)).max(0.0);
        self.scroll = self.scroll.clamp(0.0, self.max_scroll);
        p.clip(0.0, y0, w, h - y0);
        let gen = p.generation();
        let loaded = self.loaded.clone();
        let loaded = loaded.lock().unwrap_or_else(|e| e.into_inner());
        for (n, card) in cards.iter().enumerate() {
            let (col, row) = (n % cols, n / cols);
            let cx = 24.0 + col as f32 * (cw + GAP);
            let cy = y0 + 4.0 + row as f32 * (ch + GAP) - self.scroll;
            if cy + ch < y0 || cy > h {
                continue;
            }
            let (hot, down) = kit.lit(card.id);
            let r = st.r(ch, 10.0);
            st.surface(p, cx, cy, cw, ch, r, Depth::Raised);
            if hot {
                p.stroke_rrect(
                    cx + 0.5,
                    cy + 0.5,
                    cw - 1.0,
                    ch - 1.0,
                    r,
                    st.accent.alpha(if down { 0.6 } else { 0.9 }),
                    1.5,
                );
            }
            // The thumbnail (the picture fills its 16:9; it comes fitted in a square).
            let (tx, ty, tw) = (cx + 6.0, cy + 6.0, cw - 12.0);
            let tth = tw * 9.0 / 16.0;
            p.rrect(tx, ty, tw, tth, (r - 4.0).max(0.0), Color(0.0, 0.0, 0.0, 0.55));
            let thumb = loaded.get(&card.thumb);
            let bmp = match self.bitmaps.get(&card.thumb) {
                Some((g, b)) if *g == gen => Some(b.clone()),
                _ => thumb.and_then(|t| t.px.as_ref()).and_then(|px| p.bitmap(THUMB_PX, THUMB_PX, px)).inspect(|b| {
                    self.bitmaps.insert(card.thumb.clone(), (gen, b.clone()));
                }),
            };
            match bmp {
                Some(b) => {
                    p.clip(tx, ty.max(y0), tw, (ty + tth - ty.max(y0)).max(0.0));
                    p.image(&b, tx, ty + tth / 2.0 - tw / 2.0, tw, tw, 1.0);
                    p.unclip();
                }
                None => glyph(p, f, 0xE714, tx + tw / 2.0 - 14.0, ty + tth / 2.0 - 14.0, 28.0, Color::white(0.4)),
            }
            // Its length, a recording's dot and its bookmarks, on the picture.
            let badge = |x: f32, text: &str, dot: Option<Color>| {
                let bw = p.measure(text, &f.small) + if dot.is_some() { 26.0 } else { 14.0 };
                p.rrect(x - bw, ty + tth - 28.0, bw, 22.0, 6.0, Color(0.0, 0.0, 0.0, 0.62));
                if let Some(c) = dot {
                    p.circle(x - bw + 11.0, ty + tth - 17.0, 4.0, c);
                }
                p.text(text, &f.small, x - bw, ty + tth - 28.0, bw - 7.0, 22.0, Align::Right, Color::white(0.95));
                bw
            };
            let mut bx = tx + tw - 6.0;
            if let Some(s) = card.secs.or_else(|| thumb.and_then(|t| t.secs)) {
                bx -= badge(bx, &hms(s), None) + 6.0;
            }
            if card.recording {
                bx -= badge(bx, "Recording", Some(Color(1.0, 0.27, 0.23, 1.0))) + 6.0;
            }
            if card.marks > 0 {
                badge(bx, &card.marks.to_string(), Some(Color(1.0, 0.76, 0.2, 1.0)));
            }
            // Its name, then the game, when and how big.
            p.text(&card.title, &f.body, cx + 12.0, ty + tth + 6.0, cw - 24.0, 22.0, Align::Left, st.ink(0.92));
            p.text(&card.line, &f.small, cx + 12.0, ty + tth + 28.0, cw - 24.0, 18.0, Align::Left, st.ink(0.58));
            if cy >= y0 - ch {
                // Only the part that's in view takes clicks.
                let top = cy.max(y0);
                kit.hit(cx, top, cw, (cy + ch - top).max(0.0), card.id);
            }
        }
        drop(loaded);
        p.unclip();
    }

    fn draw_editor(&mut self, p: &Painter, f: &Fonts, w: f32, h: f32, kit: &mut Kit) {
        let st = super::style();
        let Some(clip) = self.open.clone() else { return };
        // The header: back, the name (or the box it's typed in), and what can be done to it.
        kit.round(p, f, 32.0, 32.0, 16.0, 0xE72B, Look::Plain, BACK);
        let right = w - 24.0 - 3.0 * 128.0 - 16.0;
        let nx = 60.0;
        match &self.renaming {
            Some(name) => {
                let bw = (right - nx - 12.0).max(120.0);
                p.rrect(nx, 16.0, bw, 32.0, 6.0, st.wash(0.06));
                p.stroke_rrect(nx + 0.5, 16.5, bw - 1.0, 31.0, 6.0, st.accent, 1.5);
                let tw = p.measure(name, &f.body);
                p.text(name, &f.body, nx + 10.0, 16.0, bw - 20.0, 32.0, Align::Left, st.ink(0.95));
                p.rrect(nx + 11.0 + tw.min(bw - 22.0), 22.0, 1.5, 20.0, 0.5, st.ink(0.9));
            }
            None => {
                let title = if self.session.is_some() { clip.game.clone() } else { clip.name() };
                p.text(&title, &f.title, nx, 8.0, right - nx - 12.0, 30.0, Align::Left, st.ink(0.95));
                let mut sub = clip.game.clone();
                if self.session.is_some() {
                    sub = format!("Timeline from {}: pick a part and save it as a clip", when(clip.modified));
                }
                if clip.is_recording() {
                    sub = format!("{sub} \u{00B7} Recording");
                }
                let tracks = clip.side.audio_tracks.len();
                if tracks > 1 {
                    sub = format!("{sub} \u{00B7} {tracks} sound tracks");
                }
                p.text(&sub, &f.small, nx, 38.0, right - nx - 12.0, 18.0, Align::Left, st.ink(0.6));
            }
        }
        // A session can't be renamed (it's a folder of pieces).
        if self.session.is_none() {
            let label = if self.renaming.is_some() { "Save name" } else { "Rename" };
            kit.button(p, f, w - 24.0 - 3.0 * 128.0 - 16.0, 16.0, 128.0, 32.0, label, Some(0xE8AC), Look::Soft, RENAME);
        }
        kit.button(
            p,
            f,
            w - 24.0 - 2.0 * 128.0 - 8.0,
            16.0,
            128.0,
            32.0,
            "Show in folder",
            Some(0xE838),
            Look::Soft,
            SHOW,
        );
        kit.button(p, f, w - 24.0 - 128.0, 16.0, 128.0, 32.0, "Delete", Some(0xE74D), Look::Danger, DELETE);

        // The panel under the picture.
        let y0 = h - PANEL;
        st.surface(p, 8.0, y0 + 4.0, w - 16.0, PANEL - 12.0, st.r(PANEL, 12.0), Depth::Overlay);
        let (tx, ty, tw, th) = Self::timeline(w, h);
        let len = self.len.max(0.001);
        let x_of = |t: f64| tx + tw * (t / len).clamp(0.0, 1.0) as f32;
        p.text(&hms(self.pos), &f.small, 16.0, ty, 64.0, th, Align::Right, st.ink(0.75));
        p.text(&hms(self.len), &f.small, tx + tw + 8.0, ty, 64.0, th, Align::Left, st.ink(0.75));
        // The track, the part picked, its handles, the bookmarks and where it's playing.
        p.rrect(tx, ty, tw, th, 6.0, st.wash(0.10));
        let (a, b) = (x_of(self.sel.0), x_of(self.sel_end()));
        p.rrect(a, ty, (b - a).max(0.0), th, 6.0, st.accent.alpha(0.32));
        for (x, which) in [(a, Drag::Start), (b, Drag::End)] {
            let lit = self.drag == Some(which);
            p.rrect(x - 4.0, ty - 4.0, 8.0, th + 8.0, 3.0, st.accent);
            p.rrect(x - 1.0, ty + th / 2.0 - 6.0, 2.0, 12.0, 1.0, if lit { Color::white(1.0) } else { st.on_accent });
        }
        let amber = Color(1.0, 0.76, 0.2, 1.0);
        for m in self.marks() {
            let x = x_of(m);
            p.polygon(&[(x, ty - 2.0), (x - 5.0, ty - 9.0), (x + 5.0, ty - 9.0)], amber);
            p.rrect(x - 0.75, ty, 1.5, th, 0.5, amber.alpha(0.8));
        }
        let hx = x_of(self.pos);
        p.rrect(hx - 1.0, ty - 6.0, 2.0, th + 12.0, 1.0, st.ink(0.95));
        p.circle(hx, ty - 6.0, 4.0, st.ink(0.95));

        // The buttons: play, pick the part, bookmarks; then save it.
        let by = y0 + 88.0;
        kit.round(p, f, 40.0, by + 16.0, 20.0, if self.playing { 0xE769 } else { 0xE768 }, Look::Accent, PLAY);
        let mut x = 72.0;
        for (label, icon, id, bw) in [
            ("Start here", 0xE892, SET_START, 112.0),
            ("End here", 0xE893, SET_END, 104.0),
            ("All", 0xE740, WHOLE, 64.0),
            ("Bookmark", 0xE7C1, MARK, 112.0),
        ] {
            kit.button(p, f, x, by, bw, 32.0, label, Some(icon), Look::Soft, id);
            x += bw + 8.0;
        }
        kit.round(p, f, x + 16.0, by + 16.0, 16.0, 0xE76B, Look::Plain, PREV_MARK);
        kit.round(p, f, x + 52.0, by + 16.0, 16.0, 0xE76C, Look::Plain, NEXT_MARK);
        x += 80.0;
        let save_x = w - 24.0 - 2.0 * 150.0 - 8.0;
        if self.session.is_none() {
            kit.button(p, f, save_x, by, 150.0, 32.0, "Cut this clip", Some(0xE8C6), Look::Soft, TRIM);
        }
        kit.button(p, f, save_x + 158.0, by, 150.0, 32.0, "Save as new clip", Some(0xE74E), Look::Accent, SAVE_NEW);
        // The part picked, or what just happened.
        let text = match &self.status {
            Some((s, t)) if t.elapsed().as_secs() < 6 || self.busy => s.clone(),
            _ => {
                let (s, e) = (self.sel.0, self.sel_end());
                format!("{} to {} \u{00B7} {} picked", hms(s), hms(e), hms(e - s))
            }
        };
        if save_x - x > 80.0 {
            p.text(&text, &f.small, x, by, save_x - x - 12.0, 32.0, Align::Left, st.ink(0.7));
        }
    }
}

impl App for Clips {
    fn draw(&mut self, p: &Painter, f: &Fonts, w: f32, h: f32, kit: &mut Kit) {
        // The settings, over the gallery (which fades out as they come in).
        if let Some(t) = self.settings.as_ref().map(|s| s.shown_by()) {
            if t < 0.999 {
                p.faded(1.0 - t, 0.0, 0.0, w, h, || self.draw_gallery(p, f, w, h, kit));
            }
            if let Some(s) = &mut self.settings {
                s.draw(p, f, w, h, kit);
            }
            return;
        }
        if self.open.is_some() {
            self.draw_editor(p, f, w, h, kit);
        } else {
            self.draw_gallery(p, f, w, h, kit);
            if let Some((s, t)) = &self.status {
                if t.elapsed().as_secs() < 6 {
                    let st = super::style();
                    let tw = p.measure(s, &f.body) + 32.0;
                    st.surface(p, (w - tw) / 2.0, h - 56.0, tw, 40.0, 10.0, Depth::Overlay);
                    p.text(s, &f.body, (w - tw) / 2.0, h - 56.0, tw, 40.0, Align::Center, st.ink(0.92));
                }
            }
        }
    }

    fn press(&mut self, id: u32, ctx: &Ctx) {
        if self.settings.as_mut().is_some_and(|s| s.press(id)) {
            self.settings_gone();
            ctx.redraw();
            return;
        }
        match id {
            SETTINGS => self.open_settings(None),
            BACK => self.close_editor(),
            OPEN_FOLDER => crate::shell::open_file(&self.root),
            REFRESH => self.refresh(),
            PLAY => self.toggle(),
            SET_START => self.sel.0 = self.pos.min(self.sel_end() - 1.0).max(0.0),
            SET_END => self.sel.1 = Some(self.pos.max(self.sel.0 + 1.0).min(self.len)),
            WHOLE => self.sel = (0.0, None),
            MARK => self.add_mark(),
            PREV_MARK => self.jump_mark(false),
            NEXT_MARK => self.jump_mark(true),
            SAVE_NEW => self.cut(false),
            TRIM => self.cut(true),
            RENAME if self.session.is_some() => {}
            RENAME => match self.renaming {
                Some(_) => self.finish_rename(),
                None => self.renaming = self.open.as_ref().map(|c| c.name()),
            },
            TAB_CLIPS | TAB_TIMELINE => {
                self.timeline_tab = id == TAB_TIMELINE;
                self.scroll = 0.0;
                self.refresh();
            }
            SHOW => {
                let dir = match &self.session {
                    Some((d, _, _)) => Some(d.as_path()),
                    None => self.open.as_ref().and_then(|c| c.path.parent()),
                };
                if let Some(dir) = dir {
                    crate::shell::open_file(dir);
                }
            }
            DELETE => self.delete(),
            id if id >= SESSION => self.edit_session((id - SESSION) as usize),
            id if id >= CARD => {
                if let Some(c) = self.clips.get((id - CARD) as usize).cloned() {
                    self.edit(c);
                }
            }
            id if id >= CHIP => {
                let j = (id - CHIP) as usize;
                self.filter = if j == 0 { None } else { crate::clips::games(&self.clips).get(j - 1).cloned() };
                self.scroll = 0.0;
            }
            _ => {}
        }
        ctx.redraw();
    }

    fn mouse(&mut self, ev: Mouse, x: f32, y: f32, ctx: &Ctx) -> bool {
        if let Some(s) = &mut self.settings {
            return s.mouse(ev, x, y);
        }
        if self.open.is_none() {
            return false;
        }
        let (w, h) = ctx.size();
        let (tx, ty, tw, th) = Self::timeline(w, h);
        let len = self.len.max(0.001);
        let x_of = |t: f64| tx + tw * (t / len).clamp(0.0, 1.0) as f32;
        let on_track = y >= ty - 12.0 && y <= ty + th + 8.0 && x >= tx - 10.0 && x <= tx + tw + 10.0;
        match ev {
            Mouse::Down if on_track => {
                // A handle if it's near one, else the playhead.
                let (a, b) = (x_of(self.sel.0), x_of(self.sel_end()));
                self.drag = Some(if (x - a).abs() <= 8.0 && (x - a).abs() <= (x - b).abs() {
                    Drag::Start
                } else if (x - b).abs() <= 8.0 {
                    Drag::End
                } else {
                    Drag::Head
                });
                self.mouse(Mouse::Move, x, y, ctx);
                true
            }
            Mouse::Move => {
                let Some(d) = self.drag else { return false };
                let t = self.time_at(x, w, h);
                match d {
                    Drag::Start => self.sel.0 = t.min(self.sel_end() - 1.0).max(0.0),
                    Drag::End => self.sel.1 = Some(t.max(self.sel.0 + 1.0).min(self.len)),
                    Drag::Head => {}
                }
                // The picture follows (a handle shows the frame it's on).
                self.seek(t);
                true
            }
            Mouse::Up => self.drag.take().is_some(),
            // Right-click on a bookmark takes it away.
            Mouse::RightDown if on_track => {
                let near = self.marks().into_iter().find(|&m| (x_of(m) - x).abs() <= 6.0);
                let Some(m) = near else { return false };
                if let Some(c) = &mut self.open {
                    c.side.bookmarks.retain(|&b| b != m);
                }
                self.save_marks();
                self.say(format!("Bookmark at {} removed", hms(m)));
                true
            }
            _ => false,
        }
    }

    fn wheel(&mut self, delta: i32, _: &Ctx) -> bool {
        if let Some(s) = &mut self.settings {
            return s.wheel(delta);
        }
        if self.open.is_some() {
            return false;
        }
        self.scroll = (self.scroll - delta as f32 * 0.6).clamp(0.0, self.max_scroll);
        true
    }

    fn tick_ms(&self) -> u32 {
        if let Some(s) = &self.settings {
            return if s.busy() { 16 } else { 0 };
        }
        if self.open.is_some() {
            80
        } else if self.status.is_some() {
            500
        } else {
            0
        }
    }

    fn tick(&mut self, _: &Ctx) -> bool {
        if let Some(s) = &mut self.settings {
            let moved = s.tick();
            return self.settings_gone() || moved;
        }
        if self.status.as_ref().is_some_and(|(_, t)| t.elapsed().as_secs() >= 6) && !self.busy {
            self.status = None;
            return true;
        }
        let Some(mf) = self.mf.clone() else { return self.status.is_some() };
        let secs = |v: &PROPVARIANT| {
            u64::try_from(v).map(|t| t as f64 / 1e7).or_else(|_| i64::try_from(v).map(|t| t as f64 / 1e7)).ok()
        };
        unsafe {
            // Where it is along the whole (a timeline's pieces laid end to end).
            let start = self.pieces.get(self.piece).map_or(0.0, |p| p.1);
            let local = mf.GetPosition(&MFP_POSITIONTYPE_100NS).ok().as_ref().and_then(secs);
            if let (None, Some(t)) = (self.drag, local) {
                self.pos = start + t;
            }
            let dur = mf.GetDuration(&MFP_POSITIONTYPE_100NS).ok().as_ref().and_then(secs).unwrap_or(0.0);
            if self.session.is_none() && dur > 0.0 {
                self.len = dur;
            }
            // At a piece's end: on to the next one, or stop at the last.
            if self.playing && dur > 0.0 && local.is_some_and(|t| t >= dur - 0.2) {
                match self.pieces.get(self.piece + 1).map(|p| p.1) {
                    Some(next) => self.load(next),
                    None => self.playing = false,
                }
            }
        }
        true
    }

    fn key(&mut self, vk: u16, ctx: &Ctx) -> bool {
        if let Some(s) = &mut self.settings {
            let used = s.key(vk);
            self.settings_gone();
            return used;
        }
        let key = VIRTUAL_KEY(vk);
        if self.renaming.is_some() {
            match key {
                VK_RETURN => self.finish_rename(),
                VK_ESCAPE => self.renaming = None,
                VK_BACK => {
                    if let Some(n) = &mut self.renaming {
                        n.pop();
                    }
                }
                _ => return false,
            }
            ctx.redraw();
            return true;
        }
        if self.open.is_none() {
            if key == VK_F5 {
                self.refresh();
                ctx.redraw();
                return true;
            }
            return false;
        }
        match key {
            VK_SPACE => self.toggle(),
            VK_RIGHT => self.seek(self.pos + 5.0),
            VK_LEFT => self.seek(self.pos - 5.0),
            VK_HOME => self.seek(self.sel.0),
            VK_ESCAPE | VK_BROWSER_BACK => self.close_editor(),
            VK_DELETE => self.delete(),
            VK_F2 => self.renaming = self.open.as_ref().map(|c| c.name()),
            VK_I => self.press(SET_START, ctx),
            VK_O => self.press(SET_END, ctx),
            VK_M => self.add_mark(),
            VK_OEM_COMMA => self.jump_mark(false),
            VK_OEM_PERIOD => self.jump_mark(true),
            _ => return false,
        }
        ctx.redraw();
        true
    }

    fn char(&mut self, c: char, _: &Ctx) -> bool {
        if self.settings.is_some() {
            return false;
        }
        let Some(name) = &mut self.renaming else { return false };
        if !c.is_control() && !"<>:\"/\\|?*".contains(c) && name.chars().count() < 120 {
            name.push(c);
        }
        true
    }

    fn size(&mut self, _: &Ctx) {
        self.place();
    }

    fn message(&mut self, m: u32, wp: WPARAM, lp: LPARAM, _: &Ctx) -> bool {
        match m {
            VIDEO_PAINT => {
                if let Some(mf) = &self.mf {
                    unsafe {
                        let _ = mf.UpdateVideo();
                    }
                }
            }
            VIDEO_CLICK => self.toggle(),
            LOADED => {
                if wp.0 == 1 && self.open.is_none() {
                    self.refresh();
                }
                if let Some(c) = &self.open {
                    if self.len <= 0.0 {
                        self.len = self.secs_of(&c.path).unwrap_or(0.0);
                    }
                }
            }
            CUT_DONE => {
                let done = unsafe { Box::from_raw(lp.0 as *mut Done) };
                self.cut_done(*done);
            }
            OPEN_SETTINGS => {
                let key = wp.0.checked_sub(1).and_then(|i| super::clipset::ROWS.get(i)).map(|r| r.key);
                self.open_settings(key);
            }
            _ => return false,
        }
        true
    }

    fn closing(&mut self, _: &Ctx) -> bool {
        // Text typed in the settings is kept.
        if let Some(s) = &mut self.settings {
            s.close();
        }
        self.unload();
        true
    }

    fn command(&mut self, id: u16, code: u16, _: &Ctx) {
        if let Some(s) = &mut self.settings {
            s.command(id, code);
        }
    }

    fn edit_brush(&self) -> Option<HBRUSH> {
        self.settings.as_ref().map(|s| s.brush())
    }

    fn restyled(&mut self, _: &Ctx) {
        if let Some(s) = &mut self.settings {
            s.restyled();
        }
    }

    fn capturing(&self) -> bool {
        self.settings.as_ref().is_some_and(|s| s.capturing())
    }
}

/// `cascade.exe --clips --settings [key]`: game clips' settings, in the Clips
/// that's open (brought to the front), or in a new one.
pub fn run_settings(key: Option<String>) {
    let row = key.as_deref().and_then(|k| super::clipset::ROWS.iter().position(|r| r.key == k));
    unsafe {
        if let Ok(open) = FindWindowW(w!("CascadeClips"), PCWSTR::null()) {
            let _ = PostMessageW(Some(open), OPEN_SETTINGS, WPARAM(row.map_or(0, |i| i + 1)), LPARAM(0));
            if IsIconic(open).as_bool() {
                let _ = ShowWindow(open, SW_RESTORE);
            }
            let _ = SetForegroundWindow(open);
            return;
        }
    }
    start(None, Some(key));
}

/// `cascade.exe --clips [clip]`: the gallery, or a clip in the editor.
pub fn run(file: Option<String>) {
    start(file, None);
}

/// The gallery (a clip open in the editor, or the settings open at a setting).
fn start(file: Option<String>, settings: Option<Option<String>>) {
    super::run(w!("CascadeClips"), "Clips", "Cascade.Clips", 1180, 780, |ctx| unsafe {
        let _ = MFStartup(MF_VERSION, MFSTARTUP_FULL);
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(video_proc),
            hInstance: crate::appwin::instance(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: w!("CascadeClipVideo"),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let video = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("CascadeClipVideo"),
            w!(""),
            WS_CHILD | WS_CLIPSIBLINGS,
            0,
            0,
            10,
            10,
            Some(ctx.hwnd),
            None,
            Some(crate::appwin::instance()),
            None,
        )
        .unwrap_or_default();
        let s = crate::config::Config::load().clips;
        let mut app = Clips {
            hwnd: ctx.hwnd,
            video,
            root: s.folder(),
            clips: Vec::new(),
            filter: None,
            scroll: 0.0,
            max_scroll: 0.0,
            loaded: Arc::new(Mutex::new(HashMap::new())),
            asked: Default::default(),
            bitmaps: HashMap::new(),
            open: None,
            mf: None,
            pos: 0.0,
            len: 0.0,
            playing: false,
            sel: (0.0, None),
            drag: None,
            renaming: None,
            busy: false,
            status: None,
            keys: (s.key.clone(), s.record_key.clone()),
            timeline_tab: false,
            sessions: Vec::new(),
            session: None,
            pieces: Vec::new(),
            piece: 0,
            timeline: (s.timeline && s.background(), s.timeline_seconds, s.timeline_gb),
            settings: None,
        };
        app.refresh();
        if let Some(key) = settings {
            app.open_settings(key.as_deref());
        }
        if let Some(f) = file.filter(|f| !f.is_empty()) {
            let path = PathBuf::from(&f);
            let clip = app.clips.iter().find(|c| c.path == path).cloned().or_else(|| {
                let m = std::fs::metadata(&path).ok()?;
                Some(Clip {
                    game: path
                        .parent()
                        .and_then(|d| d.file_name())
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    side: Side::load(&path).unwrap_or_default(),
                    modified: m.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH),
                    bytes: m.len(),
                    path,
                })
            });
            if let Some(c) = clip {
                app.edit(c);
            }
        }
        Box::new(app)
    });
}
