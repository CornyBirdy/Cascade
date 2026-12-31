//! Import clips (`cascade.exe --clips-import`, from the Clips app's Import
//! button): the clips Steam's game recording and Medal saved (and any folder
//! added), and screenshots (Steam's, Game Bar's, those in the folders), to
//! tick and copy into Cascade's clips folder (see `clipimport`).
//! Steam's are joined from their pieces into one MP4 as they are (nothing
//! re-encoded); Medal's are copied. Each import shows in the notch, as game
//! capture's events do.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::Media::MediaFoundation::{MFStartup, MFSTARTUP_FULL, MF_VERSION};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::{App, Ctx, Kit, Look};
use crate::clipimport::{Found, How, Note, Source, State};
use crate::gfx::{Align, Color, Fonts, Painter};
use crate::theme::Depth;

const TOP: f32 = 64.0;
const CHIPS: f32 = 44.0;
const FOOT: f32 = 68.0;
const ROW: f32 = 62.0;
/// Thumbnails are fetched this big (square, the picture fitted inside).
const THUMB_PX: u32 = 128;

/// The look-round finished (lparam: a boxed `(Vec<Found>, State)`).
const SCANNED: u32 = WM_APP + 1;
/// The import moved on: redraw.
const PROGRESS: u32 = WM_APP + 2;
/// The import finished (lparam: a boxed `Vec<Result<PathBuf, String>>`).
const FINISHED: u32 = WM_APP + 3;

// Buttons.
const REFRESH: u32 = 1;
const ADD_FOLDER: u32 = 2;
/// Select all, or Deselect all once everything is.
const ALL: u32 = 3;
const IMPORT: u32 = 5;
const CANCEL: u32 = 6;
const OPEN_CLIPS: u32 = 7;
/// Both, clips or screenshots (`KINDS`, by place).
const KIND: u32 = 10;
const CHIP: u32 = 100;
const ITEM: u32 = 1000;

/// What's listed: everything, or whether it's a screenshot.
const KINDS: [(&str, Option<bool>); 3] = [("Both", None), ("Clips", Some(false)), ("Screenshots", Some(true))];

/// How the running import is going.
#[derive(Default)]
struct Progress {
    index: usize,
    total: usize,
    frac: f64,
    name: String,
}

struct Import {
    hwnd: HWND,
    root: PathBuf,
    found: Vec<Found>,
    state: State,
    picked: HashSet<String>,
    scanning: bool,
    filter: Option<Source>,
    /// Only the clips, or only the screenshots (true).
    kind: Option<bool>,
    /// Thumbnails: the ones asked for, those read (by key) but not drawn
    /// yet, and as bitmaps (by the painter's generation).
    ask: Sender<(String, PathBuf)>,
    asked: HashSet<String>,
    read: Thumbs,
    bitmaps: HashMap<String, (u32, ID2D1Bitmap)>,
    scroll: f32,
    max_scroll: f32,
    /// The import running: how it's going, and its stop switch.
    job: Option<(Arc<Mutex<Progress>>, Arc<AtomicBool>)>,
    status: Option<(String, Instant)>,
    /// The last import's first new clip (to open in Clips).
    last: Option<PathBuf>,
}

/// Thumbnails read, by key (premultiplied BGRA, `THUMB_PX` square).
type Thumbs = Arc<Mutex<HashMap<String, Vec<u8>>>>;

/// Reads the thumbnails asked for on a thread, the last asked for first
/// (what's in view now, rather than what was scrolled past).
fn thumbs(hwnd: HWND, read: Thumbs) -> Sender<(String, PathBuf)> {
    let (tx, rx) = channel::<(String, PathBuf)>();
    let hwnd = hwnd.0 as isize;
    crate::named("clip import thumbs", move || {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            );
        }
        let mut want: Vec<(String, PathBuf)> = Vec::new();
        loop {
            if want.is_empty() {
                let Ok(first) = rx.recv() else { return };
                want.push(first);
            }
            want.extend(rx.try_iter());
            let Some((key, path)) = want.pop() else { continue };
            if let Some(px) = crate::filesio::thumbnail(&path.to_string_lossy(), THUMB_PX) {
                read.lock().unwrap_or_else(|e| e.into_inner()).insert(key, px);
                unsafe {
                    let _ = PostMessageW(Some(HWND(hwnd as *mut _)), PROGRESS, WPARAM(0), LPARAM(0));
                }
            }
        }
    });
    tx
}

fn hms(s: f64) -> String {
    let s = s.max(0.0).round() as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

fn when(unix: i64) -> String {
    if unix <= 0 {
        return String::new();
    }
    crate::filesio::date_text(unix as u64 * 10_000_000 + 116_444_736_000_000_000)
}

fn glyph(p: &Painter, f: &Fonts, code: u32, x: f32, y: f32, size: f32, c: Color) {
    if let (Some(font), Some(ch)) = (&f.icons, char::from_u32(code)) {
        p.text(&ch.to_string(), font, x, y, size, size, Align::Center, c);
    }
}

/// The body's layer (x, y, w, h) in a window `w` by `h`: under the source
/// chips, over the floating bar at the foot, a little in from the sides.
fn sheet(w: f32, h: f32) -> (f32, f32, f32, f32) {
    let y = TOP + CHIPS - 4.0;
    (12.0, y, w - 24.0, (h - FOOT - 4.0 - y).max(0.0))
}

/// "3 clips", "1 clip and 2 screenshots": how many there are, each a screenshot or not.
fn count(shots: impl IntoIterator<Item = bool>) -> String {
    let (mut clips, mut pics) = (0, 0);
    for shot in shots {
        if shot {
            pics += 1;
        } else {
            clips += 1;
        }
    }
    let some = |n: usize, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
    match (clips, pics) {
        (_, 0) => some(clips, "clip"),
        (0, _) => some(pics, "screenshot"),
        _ => format!("{} and {}", some(clips, "clip"), some(pics, "screenshot")),
    }
}

/// Whether an imported file is a screenshot (the rest are MP4s).
fn is_shot(p: &std::path::Path) -> bool {
    !p.extension().is_some_and(|e| e.eq_ignore_ascii_case("mp4"))
}

impl Import {
    /// Looks for clips again, on a thread.
    fn rescan(&mut self) {
        if self.scanning {
            return;
        }
        self.scanning = true;
        let (root, hwnd) = (self.root.clone(), self.hwnd.0 as isize);
        crate::named("clip import scan", move || unsafe {
            let _ =
                windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
            let _ = MFStartup(MF_VERSION, MFSTARTUP_FULL);
            let found = crate::clipimport::find(&root);
            let ptr = Box::into_raw(Box::new(found));
            if PostMessageW(Some(HWND(hwnd as *mut _)), SCANNED, WPARAM(0), LPARAM(ptr as isize)).is_err() {
                drop(Box::from_raw(ptr));
            }
        });
    }

    fn done(&self, f: &Found) -> bool {
        self.state.done.contains(&f.key)
    }

    fn shown(&self) -> Vec<usize> {
        (0..self.found.len())
            .filter(|&i| self.filter.is_none_or(|s| self.found[i].source == s))
            .filter(|&i| self.kind.is_none_or(|k| self.found[i].shot == k))
            .collect()
    }

    /// The places there's anything from (and the folders, once one's added),
    /// with how many of what's listed.
    fn sources(&self) -> Vec<(Source, usize)> {
        let of = |s| self.found.iter().filter(|f| f.source == s && self.kind.is_none_or(|k| f.shot == k)).count();
        Source::ALL
            .into_iter()
            .map(|s| (s, of(s)))
            .filter(|&(s, n)| {
                n > 0 || self.filter == Some(s) || (s == Source::Folder && !self.state.folders.is_empty())
            })
            .collect()
    }

    /// Whether everything listed is ticked (what's imported already needn't
    /// be), so the button offers to untick it.
    fn all_picked(&self) -> bool {
        let shown = self.shown();
        // A set, as there can be thousands of each.
        let done: HashSet<&String> = self.state.done.iter().collect();
        all_ticked(shown.iter().map(|&i| &self.found[i].key).map(|k| (self.picked.contains(k), done.contains(k))))
    }

    /// Ticks everything listed that isn't imported already, or, if it all
    /// is, unticks everything listed.
    fn toggle_all(&mut self) {
        let off = self.all_picked();
        let keys: Vec<String> = self.shown().into_iter().map(|i| self.found[i].key.clone()).collect();
        if off {
            for k in &keys {
                self.picked.remove(k);
            }
            return;
        }
        let done: HashSet<&String> = self.state.done.iter().collect();
        let all = keys.len();
        let new: Vec<String> = keys.into_iter().filter(|k| !done.contains(k)).collect();
        let skipped = all - new.len();
        if new.is_empty() {
            self.say("Everything here is imported already. Tick one to import it again.");
        } else if skipped > 0 {
            self.say(format!("Left out {skipped} imported already"));
        }
        self.picked.extend(new);
    }

    fn picked_items(&self) -> Vec<Found> {
        self.found.iter().filter(|f| self.picked.contains(&f.key)).cloned().collect()
    }

    fn say(&mut self, text: impl Into<String>) {
        self.status = Some((text.into(), Instant::now()));
    }

    fn start(&mut self) {
        let items = self.picked_items();
        if items.is_empty() || self.job.is_some() {
            return;
        }
        let progress = Arc::new(Mutex::new(Progress { total: items.len(), ..Default::default() }));
        let stop = Arc::new(AtomicBool::new(false));
        self.job = Some((progress.clone(), stop.clone()));
        self.last = None;
        let (root, hwnd) = (self.root.clone(), self.hwnd.0 as isize);
        // How far, for whoever opens the notch to see.
        let (seen, halt) = (progress.clone(), stop.clone());
        let row = crate::bgtasks::follow(
            0xE896,
            Some(self.hwnd),
            move || {
                let g = seen.lock().unwrap_or_else(|e| e.into_inner());
                let note = if g.total > 1 { format!("{} of {}", g.index + 1, g.total) } else { String::new() };
                let frac = (g.index as f64 + g.frac) / g.total.max(1) as f64;
                Some(crate::bgtasks::State { title: format!("Importing {}", g.name), note, frac: Some(frac as f32) })
            },
            Some(Box::new(move || halt.store(true, Ordering::Relaxed))),
        );
        crate::named("clip import", move || {
            let _row = row;
            let post =
                |m: u32, lp: isize| unsafe { PostMessageW(Some(HWND(hwnd as *mut _)), m, WPARAM(0), LPARAM(lp)) };
            let mut results: Vec<Result<PathBuf, String>> = Vec::new();
            for (i, f) in items.iter().enumerate() {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                if let Ok(mut p) = progress.lock() {
                    p.index = i;
                    p.frac = 0.0;
                    p.name = f.game.clone();
                }
                let _ = post(PROGRESS, 0);
                let mut last = Instant::now();
                let r = crate::clipimport::import(f, &root, &mut |x| {
                    if let Ok(mut p) = progress.lock() {
                        p.frac = x;
                    }
                    if last.elapsed().as_millis() >= 100 {
                        last = Instant::now();
                        let _ = post(PROGRESS, 0);
                    }
                    !stop.load(Ordering::Relaxed)
                });
                if r.is_ok() {
                    // Remembered at once, so a crash later doesn't import it twice.
                    let mut s = State::load(&root);
                    if !s.done.contains(&f.key) {
                        s.done.push(f.key.clone());
                        s.save(&root);
                    }
                } else if let Err(e) = &r {
                    crate::config::log(&format!("clip import: {} failed: {e}", f.key));
                }
                results.push(r);
            }
            // The notch says how it went.
            let ok: Vec<&PathBuf> = results.iter().filter_map(|r| r.as_ref().ok()).collect();
            let failed: Vec<bool> =
                results.iter().zip(&items).filter(|(r, _)| r.is_err()).map(|(_, f)| f.shot).collect();
            let done = count(ok.iter().map(|p| is_shot(p)));
            let stopped = stop.load(Ordering::Relaxed);
            if !failed.is_empty() {
                let text = match ok.len() {
                    0 => format!("Couldn't import {}", count(failed)),
                    _ => format!("Imported {done}, {} couldn't be", failed.len()),
                };
                crate::clipimport::note(Note::Problem, &text, None, 6000);
            } else if !ok.is_empty() {
                let text = if stopped {
                    format!("Stopped: imported {done}")
                } else {
                    format!("Imported {done}")
                };
                crate::clipimport::note(Note::Done, &text, ok.first().map(|p| p.as_path()), 5000);
            }
            let ptr = Box::into_raw(Box::new(results));
            if post(FINISHED, ptr as isize).is_err() {
                drop(unsafe { Box::from_raw(ptr) });
            }
        });
    }

    fn finished(&mut self, results: Vec<Result<PathBuf, String>>) {
        self.job = None;
        let ok: Vec<PathBuf> = results.iter().filter_map(|r| r.as_ref().ok().cloned()).collect();
        let errors: Vec<&String> = results.iter().filter_map(|r| r.as_ref().err()).collect();
        self.state = State::load(&self.root);
        self.picked.retain(|k| !self.state.done.contains(k));
        self.last = ok.first().cloned();
        // Clips, if it's open, shows them.
        if !ok.is_empty() {
            unsafe {
                if let Ok(open) = FindWindowW(w!("CascadeClips"), windows::core::PCWSTR::null()) {
                    let _ = PostMessageW(Some(open), super::clips::LOADED, WPARAM(1), LPARAM(0));
                }
            }
        }
        let done = count(ok.iter().map(|p| is_shot(p)));
        match (ok.len(), errors.first()) {
            (0, Some(e)) => self.say(format!("Couldn't import ({e})")),
            (_, Some(e)) => self.say(format!("Imported {done}; {} couldn't be ({e})", errors.len())),
            (0, None) => self.say("Stopped"),
            (_, None) => self.say(format!("Imported {done} into your gallery")),
        }
    }

    fn add_folder(&mut self) {
        let Some(dir) = pick_folder() else { return };
        if self.state.folders.iter().any(|f| f == &dir) {
            return;
        }
        let mut s = State::load(&self.root);
        s.folders.push(dir);
        s.save(&self.root);
        self.state = s;
        self.filter = Some(Source::Folder);
        self.rescan();
    }

    fn draw_list(&mut self, p: &Painter, f: &Fonts, w: f32, h: f32, kit: &mut Kit) {
        let st = super::style();
        let y0 = TOP + CHIPS;
        // The body: one layer over the window, the clips' rows on it.
        let (sx, sy, sw, sh) = sheet(w, h);
        st.sheet(p, sx, sy, sw, sh);
        let bottom = sy + sh;
        let shown = self.shown();
        if shown.is_empty() {
            let (title, msg) = if self.scanning {
                ("Looking\u{2026}", "Checking Steam, Medal, Game Bar and your added folders for clips and screenshots.")
            } else if self.found.is_empty() {
                (
                    "Nothing found",
                    "No clips or screenshots from Steam, Medal or Game Bar on this PC. Add a folder to look somewhere else.",
                )
            } else {
                ("Nothing here", "Nothing of this kind came from this place. Add a folder to look somewhere else.")
            };
            super::empty_state(p, f, sx, sy, sw, sh, 0xE896, title, msg, self.scanning);
            self.max_scroll = 0.0;
            return;
        }
        let total = shown.len() as f32 * (ROW + 6.0);
        self.max_scroll = (total - (bottom - y0 - 8.0)).max(0.0);
        self.scroll = self.scroll.clamp(0.0, self.max_scroll);
        p.clip(sx, sy + 1.0, sw, sh - 2.0);
        let busy = self.job.is_some();
        let gen = p.generation();
        for (n, &i) in shown.iter().enumerate() {
            let y = y0 + 4.0 + n as f32 * (ROW + 6.0) - self.scroll;
            if y + ROW < y0 || y > bottom {
                continue;
            }
            let item = &self.found[i];
            let id = ITEM + i as u32;
            let on = self.picked.contains(&item.key);
            let done = self.done(item);
            let (hot, _) = kit.lit(id);
            let r = st.r(ROW, 8.0);
            st.surface(p, 24.0, y, w - 48.0, ROW, r, Depth::Raised);
            if hot && !busy {
                p.stroke_rrect(24.5, y + 0.5, w - 49.0, ROW - 1.0, r, st.accent.alpha(0.8), 1.2);
            }
            // The tick box.
            let (bx, by) = (40.0, y + ROW / 2.0 - 10.0);
            if on {
                p.rrect(bx, by, 20.0, 20.0, 5.0, st.accent);
                glyph(p, f, 0xE73E, bx + 2.0, by + 2.0, 16.0, st.on_accent);
            } else {
                p.stroke_rrect(bx + 0.5, by + 0.5, 19.0, 19.0, 5.0, st.ink(0.45), 1.2);
            }
            // What it is, and the rest on a second line.
            let kind = match item {
                Found { shot: true, .. } => "Screenshot",
                Found { recording: true, .. } => "Background recording",
                _ => "Clip",
            };
            let title = match &item.title {
                Some(t) if item.source != Source::Steam => t.clone(),
                Some(t) => format!("{} \u{2014} {t}", item.game),
                None if item.game.is_empty() => kind.to_string(),
                None => format!("{} \u{2014} {kind}", item.game),
            };
            // Its picture.
            let (px, py, pw, ph) = (76.0, y + 8.5, 80.0, 45.0);
            p.rrect(px, py, pw, ph, 4.0, Color(0.0, 0.0, 0.0, 0.5));
            let fresh = self.bitmaps.get(&item.key).filter(|b| b.0 == gen).map(|b| b.1.clone());
            let bmp = fresh.or_else(|| {
                let px = self.read.lock().unwrap_or_else(|e| e.into_inner()).remove(&item.key);
                match px {
                    Some(px) => {
                        let b = p.bitmap(THUMB_PX, THUMB_PX, &px)?;
                        self.bitmaps.insert(item.key.clone(), (gen, b.clone()));
                        Some(b)
                    }
                    None => {
                        // Not asked for yet (or the painter started over since).
                        let again = self.bitmaps.remove(&item.key).is_some();
                        if self.asked.insert(item.key.clone()) || again {
                            let file = match &item.how {
                                How::Copy(p) => Some(p),
                                How::Steam { .. } => item.thumb.as_ref(),
                            };
                            if let Some(file) = file {
                                let _ = self.ask.send((item.key.clone(), file.clone()));
                            }
                        }
                        None
                    }
                }
            });
            match bmp {
                Some(b) => {
                    p.clip(px, py, pw, ph);
                    p.image(&b, px, py + ph / 2.0 - pw / 2.0, pw, pw, 1.0);
                    p.unclip();
                }
                None => {
                    let icon = if item.shot { 0xE722 } else { 0xE714 };
                    glyph(p, f, icon, px + pw / 2.0 - 9.0, py + ph / 2.0 - 9.0, 18.0, Color::white(0.45));
                }
            }
            let tx = px + pw + 14.0;
            let tw = w - tx - 24.0 - 120.0;
            p.text(&title, &f.body, tx, y + 10.0, tw, 22.0, Align::Left, st.ink(if done { 0.6 } else { 0.95 }));
            let mut bits = vec![when(item.when)];
            if item.title.is_some() && item.source != Source::Steam && !item.game.is_empty() {
                bits.insert(0, item.game.clone());
            }
            if let Some(s) = item.secs {
                bits.push(hms(s));
            }
            bits.push(crate::appwin::size_text(item.bytes));
            if item.recording {
                bits.push(kind.into());
            }
            if done {
                bits.push("Imported already".into());
            }
            bits.retain(|b| !b.is_empty());
            p.text(&bits.join(" \u{00B7} "), &f.small, tx, y + 33.0, tw, 18.0, Align::Left, st.ink(0.6));
            // Where it's from.
            let tag = if item.source == Source::Folder { "Folder" } else { item.source.name() };
            let bw = p.measure(tag, &f.small) + 18.0;
            p.rrect(w - 40.0 - bw, y + ROW / 2.0 - 11.0, bw, 22.0, 11.0, st.wash(0.08));
            p.text(tag, &f.small, w - 40.0 - bw, y + ROW / 2.0 - 11.0, bw, 22.0, Align::Center, st.ink(0.75));
            if !busy {
                kit.hit(24.0, y.max(y0), w - 48.0, (y + ROW).min(bottom) - y.max(y0), id);
            }
        }
        p.unclip();
    }

    fn draw_footer(&mut self, p: &Painter, f: &Fonts, w: f32, h: f32, kit: &mut Kit) {
        let st = super::style();
        let y = h - FOOT;
        // A bar floating over the foot of the window, as the player's and
        // the Clips viewer's are.
        st.surface(p, 8.0, y + 4.0, w - 16.0, FOOT - 12.0, st.r(FOOT - 12.0, 12.0), Depth::Overlay);
        let cy = y + FOOT / 2.0 - 2.0;
        if let Some((prog, _)) = &self.job {
            // How far: the clip it's on, and a bar.
            let (line, frac) = {
                let g = prog.lock().unwrap_or_else(|e| e.into_inner());
                let all = (g.index as f64 + g.frac) / g.total.max(1) as f64;
                let line = if g.total == 1 {
                    format!("Importing {} \u{2014} {}%", g.name, (g.frac * 100.0).round())
                } else {
                    format!(
                        "Importing {} of {} \u{2014} {} ({}%)",
                        g.index + 1,
                        g.total,
                        g.name,
                        (g.frac * 100.0).round()
                    )
                };
                (line, all as f32)
            };
            p.text(&line, &f.body, 24.0, cy - 20.0, w - 200.0, 22.0, Align::Left, st.ink(0.9));
            let bw = w - 48.0 - 140.0;
            p.rrect(24.0, cy + 6.0, bw, 6.0, 3.0, st.wash(0.12));
            p.rrect(24.0, cy + 6.0, (bw * frac.clamp(0.0, 1.0)).max(6.0), 6.0, 3.0, st.accent);
            kit.button(p, f, w - 24.0 - 120.0, cy - 16.0, 120.0, 32.0, "Stop", None, Look::Soft, CANCEL);
            return;
        }
        // One width for both, so it doesn't move under the pointer.
        let all_w = p.measure("Deselect all", &f.body) + 32.0;
        if !self.shown().is_empty() {
            let label = if self.all_picked() { "Deselect all" } else { "Select all" };
            kit.button(p, f, 24.0, cy - 16.0, all_w, 32.0, label, None, Look::Soft, ALL);
        }
        let picked = self.picked_items();
        let bytes: u64 = picked.iter().map(|f| f.bytes).sum();
        let label = if picked.is_empty() { "Import".to_string() } else { format!("Import {}", count(picked.iter().map(|f| f.shot))) };
        let iw = p.measure(&label, &f.body) + 56.0;
        let look = if picked.is_empty() { Look::Soft } else { Look::Accent };
        kit.button(p, f, w - 24.0 - iw, cy - 16.0, iw, 32.0, &label, Some(0xE896), look, IMPORT);
        let mut right = w - 24.0 - iw - 12.0;
        if self.last.is_some() {
            kit.button(p, f, right - 120.0, cy - 16.0, 120.0, 32.0, "Open Clips", None, Look::Soft, OPEN_CLIPS);
            right -= 132.0;
        }
        if !picked.is_empty() {
            let text = crate::appwin::size_text(bytes);
            let left = 24.0 + all_w + 12.0;
            p.text(&text, &f.small, left, cy - 10.0, (right - left).max(0.0), 20.0, Align::Right, st.ink(0.6));
        }
    }
}

impl App for Import {
    fn draw(&mut self, p: &Painter, f: &Fonts, w: f32, h: f32, kit: &mut Kit) {
        let st = super::style();
        p.text("Import clips and screenshots", &f.title, 24.0, 10.0, 400.0, 30.0, Align::Left, st.ink(0.95));
        p.text(
            "From Steam, Medal and Game Bar. Copies go to your clips folder; the originals stay where they are.",
            &f.small,
            24.0,
            38.0,
            (w - 260.0).max(100.0),
            18.0,
            Align::Left,
            st.ink(0.6),
        );
        kit.button(p, f, w - 196.0, 16.0, 148.0, 32.0, "Add a folder", Some(0xE8F4), Look::Key, ADD_FOLDER);
        kit.round(p, f, w - 28.0, 32.0, 16.0, 0xE72C, Look::Plain, REFRESH);
        // Where they're from, to show one at a time.
        let mut x = 24.0;
        let all = self.found.iter().filter(|f| self.kind.is_none_or(|k| f.shot == k)).count();
        let mut chips: Vec<(String, Option<Source>)> = vec![(format!("All ({all})"), None)];
        chips.extend(self.sources().into_iter().map(|(s, n)| (format!("{} ({n})", s.name()), Some(s))));
        for (j, (label, s)) in chips.iter().enumerate() {
            let cw = p.measure(label, &f.body) + 28.0;
            let look = if self.filter == *s { Look::Chosen } else { Look::Soft };
            kit.button(p, f, x, TOP, cw, 30.0, label, None, look, CHIP + j as u32);
            x += cw + 8.0;
        }
        // Both, clips or screenshots, at the right.
        let wide = |k: &(&str, Option<bool>)| p.measure(k.0, &f.body) + 28.0;
        let mut kx = w - 24.0 - KINDS.iter().map(wide).sum::<f32>() - 2.0 * 4.0;
        let end = kx - 16.0;
        for (k, kind) in KINDS.iter().enumerate() {
            let look = if self.kind == kind.1 { Look::Chosen } else { Look::Soft };
            kit.button(p, f, kx, TOP, wide(kind), 30.0, kind.0, None, look, KIND + k as u32);
            kx += wide(kind) + 4.0;
        }
        if self.scanning && !self.found.is_empty() && x + 130.0 < end {
            st.spinner(p, x + 16.0, TOP + 15.0, 6.0, super::spin_time());
            p.text("Looking again\u{2026}", &f.small, x + 30.0, TOP, 200.0, 30.0, Align::Left, st.ink(0.55));
        }
        self.draw_list(p, f, w, h, kit);
        self.draw_footer(p, f, w, h, kit);
        if let Some((s, t)) = &self.status {
            if t.elapsed().as_secs() < 6 {
                let tw = (p.measure(s, &f.body) + 32.0).min(w - 48.0);
                st.surface(p, (w - tw) / 2.0, h - FOOT - 52.0, tw, 40.0, 10.0, Depth::Overlay);
                p.text(
                    s,
                    &f.body,
                    (w - tw) / 2.0 + 12.0,
                    h - FOOT - 52.0,
                    tw - 24.0,
                    40.0,
                    Align::Center,
                    st.ink(0.92),
                );
            }
        }
    }

    fn press(&mut self, id: u32, ctx: &Ctx) {
        match id {
            REFRESH => self.rescan(),
            ADD_FOLDER => self.add_folder(),
            ALL => self.toggle_all(),
            IMPORT => {
                if self.picked.is_empty() {
                    self.say("Tick what to import first");
                } else {
                    self.start();
                }
            }
            CANCEL => {
                if let Some((_, stop)) = &self.job {
                    stop.store(true, Ordering::Relaxed);
                }
            }
            OPEN_CLIPS => match &self.last {
                Some(p) => crate::appwin::launch(&["--clips", &p.to_string_lossy()]),
                None => crate::appwin::launch(&["--clips"]),
            },
            id if id >= ITEM => {
                if let Some(f) = self.found.get((id - ITEM) as usize) {
                    if !self.picked.remove(&f.key) {
                        self.picked.insert(f.key.clone());
                    }
                }
            }
            id if (KIND..KIND + KINDS.len() as u32).contains(&id) => {
                self.kind = KINDS[(id - KIND) as usize].1;
                self.scroll = 0.0;
            }
            id if id >= CHIP => {
                let j = (id - CHIP) as usize;
                self.filter = j.checked_sub(1).and_then(|j| self.sources().get(j).map(|s| s.0));
                self.scroll = 0.0;
            }
            _ => {}
        }
        ctx.redraw();
    }

    fn wheel(&mut self, delta: i32, _: &Ctx) -> bool {
        self.scroll = (self.scroll - delta as f32 * 0.6).clamp(0.0, self.max_scroll);
        true
    }

    fn key(&mut self, vk: u16, ctx: &Ctx) -> bool {
        match VIRTUAL_KEY(vk) {
            VK_F5 => self.rescan(),
            VK_RETURN => self.start(),
            VK_ESCAPE if self.job.is_none() => unsafe {
                let _ = PostMessageW(Some(ctx.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            },
            _ => return false,
        }
        ctx.redraw();
        true
    }

    fn tick_ms(&self) -> u32 {
        if self.scanning {
            // The busy ring turns.
            super::FRAME
        } else if self.status.is_some() {
            500
        } else {
            0
        }
    }

    fn tick(&mut self, _: &Ctx) -> bool {
        if self.status.as_ref().is_some_and(|(_, t)| t.elapsed().as_secs() >= 6) {
            self.status = None;
            return true;
        }
        self.scanning
    }

    fn message(&mut self, m: u32, _: WPARAM, lp: LPARAM, _: &Ctx) -> bool {
        match m {
            SCANNED => {
                let (found, state) = *unsafe { Box::from_raw(lp.0 as *mut (Vec<Found>, State)) };
                let first = self.found.is_empty() && self.picked.is_empty();
                self.found = found;
                self.state = state;
                // At first, every new clip is ticked (not whole recordings:
                // they're big; nor screenshots: there can be hundreds).
                if first {
                    let new = |f: &&Found| !self.done(f) && !f.recording && !f.shot;
                    let keys: Vec<String> = self.found.iter().filter(new).map(|f| f.key.clone()).collect();
                    self.picked.extend(keys);
                }
                let keys: HashSet<String> = self.found.iter().map(|f| f.key.clone()).collect();
                self.picked.retain(|k| keys.contains(k));
                self.scanning = false;
                // Names learned from Steam are kept for next time.
                let mut s = State::load(&self.root);
                if s.names != self.state.names {
                    s.names = self.state.names.clone();
                    s.save(&self.root);
                }
            }
            PROGRESS => {}
            FINISHED => {
                let results = *unsafe { Box::from_raw(lp.0 as *mut Vec<Result<PathBuf, String>>) };
                self.finished(results);
            }
            _ => return false,
        }
        true
    }

    fn closing(&mut self, _: &Ctx) -> bool {
        // Closing stops the import (the clip it's on isn't kept half done).
        if let Some((_, stop)) = &self.job {
            stop.store(true, Ordering::Relaxed);
        }
        true
    }
}

/// Whether the rows listed (ticked, imported already) count as all ticked:
/// some are, and those that aren't are imported already.
fn all_ticked(rows: impl Iterator<Item = (bool, bool)>) -> bool {
    let mut some = false;
    for (on, done) in rows {
        if !on && !done {
            return false;
        }
        some |= on;
    }
    some
}

/// Windows' folder picker.
fn pick_folder() -> Option<PathBuf> {
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Shell::*;
    std::thread::spawn(|| unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = dlg.GetOptions().ok()?;
        dlg.SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).ok()?;
        let _ = dlg.SetTitle(w!("Pick a folder of clips or screenshots"));
        dlg.Show(None).ok()?;
        let item = dlg.GetResult().ok()?;
        let s = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = s.to_string().ok();
        CoTaskMemFree(Some(s.0 as *const _));
        path.map(PathBuf::from)
    })
    .join()
    .ok()
    .flatten()
}

/// `cascade.exe --clips-import`.
pub fn run() {
    super::run(w!("CascadeClipImport"), "Import clips and screenshots", "Cascade.Clips", 900, 680, |ctx| {
        let root = crate::config::Config::load().clips.folder();
        let read = Thumbs::default();
        let mut app = Import {
            hwnd: ctx.hwnd,
            kind: None,
            ask: thumbs(ctx.hwnd, read.clone()),
            asked: HashSet::new(),
            read,
            bitmaps: HashMap::new(),
            state: State::load(&root),
            root,
            found: Vec::new(),
            picked: HashSet::new(),
            scanning: false,
            filter: None,
            scroll: 0.0,
            max_scroll: 0.0,
            job: None,
            status: None,
            last: None,
        };
        app.rescan();
        Box::new(app)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_all_turns_to_deselect_all() {
        // (ticked, imported already) for each row listed.
        let all = |rows: &[(bool, bool)]| all_ticked(rows.iter().copied());
        assert!(!all(&[]));
        assert!(!all(&[(false, false), (true, false)]));
        assert!(all(&[(true, false), (true, false)]));
        // Imported ones are left out, so they don't hold it back.
        assert!(all(&[(true, false), (false, true)]));
        // Only imported ones: nothing to untick, until one's ticked by hand.
        assert!(!all(&[(false, true), (false, true)]));
        assert!(all(&[(true, true), (false, true)]));
    }
}
