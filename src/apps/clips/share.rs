//! Clips' Share panel: it slides in at the right of the viewer (the picture
//! makes room) from the Share button (a clip's header, the timeline's bar), with what can be done to send
//! a clip somewhere: copy it (to paste in a chat or a folder), copy or save
//! the frame showing (a screenshot), and export it as an MP4 to fit a size
//! limit, such as Discord's 10 MB (see `crate::clipexport`).
//!
//! The size limits are chips, as the speeds are (Custom takes a typed
//! number); what the export will be comes underneath before it's made, and
//! it's made on a thread, the panel showing how far along it is.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;

use windows::Win32::Foundation::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use super::super::{Kit, Look};
use super::{aim, hms, Clips, STAGE_GAP, STAGE_IN, STAGE_RIM, WM_APP};
use crate::clipexport::{self, Made};
use crate::gfx::{Align, Color, Fonts, Painter};
use crate::theme::Depth;

/// The panel's width, with the gap to the picture.
pub(super) const SHARE_W: f32 = 340.0;

pub(super) const SHARE: u32 = 900;
pub(super) const SHARE_CLOSE: u32 = 901;
pub(super) const COPY_CLIP: u32 = 902;
const COPY_FRAME: u32 = 903;
pub(super) const SAVE_FRAME: u32 = 904;
const EXPORT: u32 = 905;
const EXPORT_STOP: u32 = 906;
const EXPORT_COPY: u32 = 907;
const EXPORT_SHOW: u32 = 908;
const EXPORT_AUDIO: u32 = 909;
/// The size chips (`clipexport::SIZES`), then Custom.
const SIZE: u32 = 920;
const CUSTOM: u32 = SIZE + clipexport::SIZES.len() as u32;
/// The ids the panel answers (`press` hands it these).
pub(super) const IDS: std::ops::RangeInclusive<u32> = SHARE..=CUSTOM;

/// An export finished (lParam: a boxed `Exported`).
pub(super) const EXPORT_DONE: u32 = WM_APP + 13;
/// A frame was copied or saved (lParam: a boxed `FrameDone`).
pub(super) const FRAME_DONE: u32 = WM_APP + 14;

type Exported = Result<(PathBuf, Made), String>;
/// A file's picture: its size, frame rate, and whether it's H.264.
type Picture = (u32, u32, u32, bool);
/// What became of a frame: what to say, and the screenshot saved (if one was).
type FrameDone = (String, Option<PathBuf>);

/// An export running: how far along (an f32's bits, 0 to 1), how to stop it, and what it's of.
pub(super) struct Running {
    progress: Arc<AtomicU32>,
    cancel: Arc<AtomicBool>,
    what: String,
}

/// The panel's state (it moves on `Anim::share`).
pub(super) struct Share {
    pub open: bool,
    /// The size limit picked, in MB (0: none), and one being typed (Custom).
    pub mb: u32,
    pub typing: Option<String>,
    /// The export goes on the clipboard once made.
    pub copy: bool,
    /// The sound alone (an .m4a), no picture.
    pub audio: bool,
    pub running: Option<Running>,
    /// The last export made: its file and size.
    pub made: Option<(PathBuf, u64)>,
    /// The open file's picture (size, frame rate, H.264), read when the panel opens.
    source: Option<(PathBuf, Option<Picture>)>,
}

impl Share {
    pub fn new(s: &crate::capture::settings::Settings) -> Self {
        Share {
            open: false,
            mb: s.export_mb,
            typing: None,
            copy: s.export_copy,
            audio: false,
            running: None,
            made: None,
            source: None,
        }
    }

    /// Stops an export running (the window is closing).
    pub fn stop(&mut self) {
        if let Some(r) = &self.running {
            r.cancel.store(true, Ordering::Release);
        }
    }
}

impl Clips {
    /// How much room the panel takes at the right now (it slides in and out).
    pub(super) fn share_w(&self) -> f32 {
        // The Sound mixer takes the same room (one or the other is open).
        (SHARE_W * self.anim.share.value.clamp(0.0, 1.0)).max(self.mixer_w())
    }

    pub(super) fn set_share(&mut self, on: bool) {
        if on == self.share.open {
            return;
        }
        if on && self.mixer.open {
            self.set_mixer(false);
        }
        self.share.open = on;
        self.share.typing = None;
        if on {
            // What the export would be is worked out from the file's picture (read once).
            let first = self.pieces.first().map(|p| p.0.clone());
            if let Some(f) = first.filter(|f| self.share.source.as_ref().is_none_or(|s| &s.0 != f)) {
                let info = clipexport::source(&f);
                self.share.source = Some((f, info));
            }
        }
        aim(&mut self.anim.share, on as u32 as f32, self.anim.motion);
        self.place();
    }

    /// Something else opened in the viewer: with the panel open, what an
    /// export of it would be is worked out again.
    pub(super) fn share_opened(&mut self) {
        self.share.typing = None;
        if self.share.open {
            self.share.open = false;
            self.set_share(true);
        }
    }

    /// One of the panel's buttons was pressed.
    pub(super) fn share_press(&mut self, id: u32) {
        match id {
            SHARE => self.set_share(!self.share.open),
            SHARE_CLOSE => self.set_share(false),
            COPY_CLIP => self.copy_clip(),
            COPY_FRAME => self.frame(false),
            SAVE_FRAME => self.frame(true),
            EXPORT => self.start_export(),
            EXPORT_STOP => self.share.stop(),
            EXPORT_COPY => {
                self.share.copy = !self.share.copy;
                crate::config::Config::set("clips_export_copy", &self.share.copy.to_string());
            }
            EXPORT_AUDIO => self.share.audio = !self.share.audio,
            EXPORT_SHOW => {
                if let Some(dir) = self.share.made.as_ref().and_then(|(p, _)| p.parent()) {
                    crate::shell::open_file(dir);
                }
            }
            CUSTOM => {
                if self.share.typing.is_none() {
                    let now = (!clipexport::SIZES.contains(&self.share.mb)).then(|| self.share.mb.to_string());
                    self.share.typing = Some(now.unwrap_or_default());
                }
            }
            id if (SIZE..CUSTOM).contains(&id) => {
                self.share.typing = None;
                self.set_mb(clipexport::SIZES[(id - SIZE) as usize]);
            }
            _ => {}
        }
    }

    fn set_mb(&mut self, mb: u32) {
        self.share.mb = mb;
        crate::config::Config::set("clips_export_mb", &mb.to_string());
    }

    /// The typed size: kept (Enter), or let go of (Esc). A key the box doesn't use goes on.
    pub(super) fn share_key(&mut self, vk: u16) -> bool {
        use windows::Win32::UI::Input::KeyboardAndMouse::*;
        let Some(t) = &mut self.share.typing else { return false };
        match VIRTUAL_KEY(vk) {
            VK_RETURN => {
                let mb = t.parse::<u32>().ok().filter(|&n| n > 0);
                self.share.typing = None;
                match mb {
                    Some(n) => self.set_mb(n.clamp(clipexport::MIN_MB, clipexport::MAX_MB)),
                    None => self.say("Type a size in MB"),
                }
            }
            VK_ESCAPE => self.share.typing = None,
            VK_BACK => {
                t.pop();
            }
            _ => return false,
        }
        true
    }

    /// A character typed into Custom's box (digits only).
    pub(super) fn share_char(&mut self, c: char) -> bool {
        let Some(t) = &mut self.share.typing else { return false };
        if c.is_ascii_digit() && t.len() < 4 {
            t.push(c);
        }
        true
    }

    /// What an export would be of: the pieces, the part (from, to), and
    /// whether it's the part picked; or why there's nothing to export yet.
    #[allow(clippy::type_complexity)]
    fn export_part(&self) -> Result<(Vec<(PathBuf, f64)>, f64, f64, bool), String> {
        let (from, to) = if self.editing { (self.sel.0, self.sel_end()) } else { (0.0, self.len) };
        if let Some(segs) = &self.tl {
            // The timeline: the part picked, within one game's session (as Save as new does).
            if !self.editing {
                return Err("The part picked is what's exported: move its ends, then Export".into());
            }
            let g = self.seg_at(from).and_then(|i| segs.get(i)).ok_or("Nothing on the timeline")?;
            let pieces = g.pieces.iter().map(|(p, at)| (p.clone(), at - g.at)).collect();
            return Ok((pieces, from - g.at, to.min(g.end) - g.at, true));
        }
        let part = self.editing && (from > 0.5 || to < self.len - 0.5);
        Ok((self.pieces.clone(), from, to, part))
    }

    /// The sound tracks an export takes from each piece (each at its
    /// volume in the mixer): what's heard is what's exported. Empty when
    /// it's the whole Mix all along (it's copied as it is).
    fn export_by_piece(&self, pieces: &[(PathBuf, f64)]) -> Vec<Vec<(usize, f32)>> {
        let by: Vec<Vec<(usize, f32)>> = pieces.iter().map(|(p, _)| self.places_for(p)).collect();
        if by.iter().all(|v| v == &[(0, 1.0)]) {
            Vec::new()
        } else {
            by
        }
    }

    /// Whether an export would have any sound (some app isn't off).
    fn export_has_sound(&self) -> bool {
        self.pieces.iter().any(|(p, _)| !self.places_for(p).is_empty())
    }

    fn start_export(&mut self) {
        if self.share.running.is_some() || self.still_saving() {
            return;
        }
        // A size typed but not yet kept with Enter counts.
        if let Some(t) = self.share.typing.take() {
            if let Some(n) = t.parse::<u32>().ok().filter(|&n| n > 0) {
                self.set_mb(n.clamp(clipexport::MIN_MB, clipexport::MAX_MB));
            }
        }
        let (pieces, from, to, part) = match self.export_part() {
            Ok(p) => p,
            Err(e) => {
                if self.tl.is_some() {
                    self.set_editing(true);
                }
                self.say(e);
                return;
            }
        };
        let Some(clip) = self.open.clone() else { return };
        let limit = clipexport::limit_bytes(self.share.mb);
        let label = limit.map_or("export".to_string(), clipexport::mb_text);
        let name = if self.tl.is_some() {
            format!("{} {}", clip.game, crate::clips::file_safe(&hms(from).replace(':', ".")))
        } else {
            clip.name()
        };
        let audio_only = self.share.audio;
        if audio_only && !self.export_has_sound() {
            self.say("Every track is off in Sound: there's nothing to export");
            return;
        }
        let label = if audio_only { "sound".to_string() } else { label };
        let mut dst = crate::clips::export_path(&self.root, &name, &label);
        if audio_only {
            dst.set_extension("m4a");
        }
        let by_piece = self.export_by_piece(&pieces);
        let job = clipexport::Job {
            pieces,
            from,
            to,
            sound: vec![(0, 1.0)],
            by_piece,
            limit: if audio_only { None } else { limit },
            exact: self.solo,
            audio_only,
            dst,
        };
        let progress = Arc::new(AtomicU32::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        let what = if part { format!("the part picked ({})", hms(to - from)) } else { format!("{} ({})", name, hms(to - from)) };
        // How far, for whoever opens the notch to see.
        let (seen, halt, title) = (progress.clone(), cancel.clone(), format!("Exporting {what}"));
        let row = crate::bgtasks::follow(
            0xE72D,
            Some(self.hwnd),
            move || {
                let frac = Some(f32::from_bits(seen.load(Ordering::Acquire)));
                Some(crate::bgtasks::State { title: title.clone(), note: String::new(), frac })
            },
            Some(Box::new(move || halt.store(true, Ordering::Relaxed))),
        );
        self.share.running = Some(Running { progress: progress.clone(), cancel: cancel.clone(), what });
        self.share.made = None;
        let hwnd = self.hwnd.0 as isize;
        crate::named("clips export", move || {
            let _row = row;
            unsafe {
                let _ = windows::Win32::System::Com::CoInitializeEx(
                    None,
                    windows::Win32::System::Com::COINIT_MULTITHREADED,
                );
            }
            let said = |f: f32| progress.store(f.clamp(0.0, 1.0).to_bits(), Ordering::Release);
            let done: Exported = clipexport::run(&job, &said, &cancel).map(|m| (job.dst.clone(), m));
            if let Err(e) = &done {
                crate::config::log(&format!("clips: export failed ({e})"));
            }
            let ptr = Box::into_raw(Box::new(done));
            unsafe {
                if PostMessageW(Some(HWND(hwnd as *mut _)), EXPORT_DONE, WPARAM(0), LPARAM(ptr as isize)).is_err() {
                    drop(Box::from_raw(ptr));
                }
            }
        });
    }

    /// The export finished (or failed, or was stopped).
    pub(super) fn export_done(&mut self, done: Exported) {
        self.share.running = None;
        match done {
            Ok((path, made)) => {
                let size = clipexport::mb_text(made.bytes);
                let copied = self.share.copy && crate::recui::copy_file(self.hwnd, &path);
                self.share.made = Some((path, made.bytes));
                self.say(if copied {
                    format!("Exported ({size}, {}p) and copied: paste it anywhere", made.h)
                } else {
                    format!("Exported ({size}, {}p) to Exports", made.h)
                });
            }
            Err(e) if e == "Stopped" => self.say("Export stopped"),
            Err(e) => self.say(format!("Couldn't export ({e})")),
        }
    }

    /// Puts the clip itself on the clipboard, as Explorer's Copy does.
    fn copy_clip(&mut self) {
        let Some(c) = self.open.clone().filter(|_| self.tl.is_none()) else { return };
        if crate::recui::copy_file(self.hwnd, &c.path) {
            self.say("Copied: paste it in a chat or a folder");
        } else {
            self.say(format!("Couldn't copy the {}", self.noun()));
        }
    }

    /// The frame showing, copied as a picture, or (`save`) saved as a
    /// screenshot (copied too if screenshots are, see `clips_shot_copy`).
    pub(super) fn frame(&mut self, save: bool) {
        let Some((path, start)) = self.pieces.get(self.piece).cloned() else { return };
        let Some(clip) = self.open.clone() else { return };
        if self.playing {
            self.toggle();
        }
        let at = (self.pos - start).max(0.0);
        let s = crate::config::Config::load().clips;
        let (root, copy, hwnd) = (self.root.clone(), s.shot_copy, self.hwnd.0 as isize);
        // (On the timeline, the game that's on there.)
        let on = self.seg_at(self.pos).and_then(|i| Some(self.tl.as_ref()?.get(i)?.game.clone()));
        let game = on.unwrap_or_else(|| clip.game.clone());
        let game = if game.is_empty() { clip.name() } else { game };
        let solo = self.solo;
        crate::named("clips frame", move || {
            unsafe {
                let _ = windows::Win32::System::Com::CoInitializeEx(
                    None,
                    windows::Win32::System::Com::COINIT_MULTITHREADED,
                );
            }
            let done: FrameDone = match crate::clips::frame_at(&path, at) {
                None => ("Couldn't take the frame".into(), None),
                // A recording's goes with the other screenshots of the screen.
                Some((px, w, h)) if save && solo => match crate::snip::screenshots_path() {
                    Some(p) if unsafe { crate::snip::save_image(&p, &px, w as i32, h as i32) } => {
                        ("Saved in Pictures\\Screenshots".into(), Some(p))
                    }
                    _ => ("Couldn't save the screenshot".into(), None),
                },
                Some((mut px, w, h)) if save => match crate::capture::shot::save(&root, &game, &mut px, w, h, copy) {
                    Ok((p, true)) => ("Screenshot saved and copied".into(), Some(p)),
                    Ok((p, false)) => ("Screenshot saved in Screenshots".into(), Some(p)),
                    Err(e) => (format!("Couldn't save the screenshot ({e})"), None),
                },
                Some((px, w, h)) => {
                    if unsafe { crate::snip::copy_image(None, &px, w as i32, h as i32) } {
                        (format!("Frame copied ({w}\u{00D7}{h})"), None)
                    } else {
                        ("Couldn't copy the frame".into(), None)
                    }
                }
            };
            let ptr = Box::into_raw(Box::new(done));
            unsafe {
                if PostMessageW(Some(HWND(hwnd as *mut _)), FRAME_DONE, WPARAM(0), LPARAM(ptr as isize)).is_err() {
                    drop(Box::from_raw(ptr));
                }
            }
        });
    }

    /// The panel's messages: an export or a frame done. True if it was one.
    pub(super) fn share_message(&mut self, m: u32, lp: LPARAM) -> bool {
        match m {
            EXPORT_DONE => {
                let done = unsafe { Box::from_raw(lp.0 as *mut Exported) };
                self.export_done(*done);
            }
            FRAME_DONE => {
                let (text, saved) = *unsafe { Box::from_raw(lp.0 as *mut FrameDone) };
                self.say(text);
                if saved.is_some() {
                    self.refresh();
                }
            }
            _ => return false,
        }
        true
    }

    /// How far the export running is (0 to 1), if one is.
    pub(super) fn export_progress(&self) -> Option<f32> {
        self.share.running.as_ref().map(|r| f32::from_bits(r.progress.load(Ordering::Acquire)))
    }

    /// What the export picked would come out as, in a line (or why it can't be made).
    fn export_line(&self) -> (String, bool) {
        let (from, to, part) = match self.export_part() {
            Ok((_, a, b, part)) => (a, b, part),
            Err(e) => return (e, true),
        };
        let whole = if self.solo { "Whole recording" } else { "Whole clip" };
        let what = format!("{} \u{00B7} {}", if part { "Part picked" } else { whole }, hms(to - from));
        let Some((_, Some((w, h, fps, h264)))) = &self.share.source else { return (what, false) };
        let limit = clipexport::limit_bytes(self.share.mb);
        if limit.is_none() {
            let how = match h264 {
                // From inside a recording it may have to be encoded (see `Job::exact`).
                true if self.solo && from > 0.0 => "at full quality",
                true => "copied as it is",
                false => "as H.264, plays everywhere",
            };
            return (format!("{what} \u{00B7} {how}"), false);
        }
        if self.share.audio {
            return (format!("{what} \u{00B7} sound only, as .m4a"), false);
        }
        let sound = self.export_has_sound();
        match clipexport::plan(limit, to - from, *w, *h, *fps, sound) {
            Ok(p) => (format!("{what} \u{00B7} {}p, {} fps", p.h, p.fps), false),
            Err(e) => (e, true),
        }
    }

    /// The panel, from `top` down to the viewer's bar.
    pub(super) fn draw_share(&mut self, p: &Painter, f: &Fonts, w: f32, h: f32, top: f32, kit: &mut Kit) {
        let e = self.anim.share.value.clamp(0.0, 1.0);
        if e < 0.005 {
            return;
        }
        let st = super::super::style();
        let pw = SHARE_W - STAGE_IN;
        let x = w - SHARE_W + (1.0 - e) * 40.0;
        let y0 = top - STAGE_RIM;
        let ph = h - self.panel_h() - STAGE_GAP + STAGE_RIM - y0;
        if ph < 80.0 {
            return;
        }
        // Closing, it's only a picture: it takes no clicks.
        kit.quiet(!self.share.open);
        p.faded(e, x - 8.0, y0 - 8.0, pw + 16.0, ph + 16.0, || {
            st.surface(p, x, y0, pw, ph, st.radius.min(10.0), Depth::Raised);
            p.clip(x, y0, pw, ph);
            let (cx, cw) = (x + 14.0, pw - 28.0);
            let mut y = y0 + 12.0;
            p.text("Share", &f.body, cx + 2.0, y, cw - 40.0, 28.0, Align::Left, st.ink(0.95));
            kit.round(p, f, x + pw - 26.0, y + 14.0, 14.0, 0xE711, Look::Plain, SHARE_CLOSE);
            y += 38.0;

            // Copy: the clip (a file, to paste in a chat or a folder) and the frame showing.
            let label = |y: f32, t: &str| p.text(t, &f.small, cx + 2.0, y, cw, 18.0, Align::Left, st.ink(0.6));
            label(y, "Copy");
            y += 20.0;
            self.plate(p, cx, y, cw, 44.0);
            let bw = (cw - 8.0 - 4.0) / 2.0;
            if self.tl.is_none() {
                let what = if self.solo { "Video" } else { "Clip" };
                kit.button(p, f, cx + 4.0, y + 6.0, bw, 32.0, what, Some(0xE8C8), Look::Soft, COPY_CLIP);
                kit.button(p, f, cx + 8.0 + bw, y + 6.0, bw, 32.0, "This frame", Some(0xEB9F), Look::Soft, COPY_FRAME);
            } else {
                kit.button(p, f, cx + 4.0, y + 6.0, cw - 8.0, 32.0, "This frame", Some(0xEB9F), Look::Soft, COPY_FRAME);
            }
            y += 56.0;

            // A screenshot of the frame showing, kept with the game's others.
            label(y, "Screenshot");
            y += 20.0;
            self.plate(p, cx, y, cw, 44.0);
            kit.button(p, f, cx + 4.0, y + 6.0, cw - 8.0, 32.0, "Save this frame", Some(0xE722), Look::Soft, SAVE_FRAME);
            y += 56.0;

            // Export as an MP4: the size limit, what it'll be, then Export.
            label(y, "Export");
            y += 20.0;
            let (line, warn) = self.export_line();
            let busy = self.export_progress();
            let made = self.share.made.clone();
            let plate_h =
                8.0 + 3.0 * 36.0 + 44.0 + 2.0 * 36.0 + 48.0 + if made.is_some() && busy.is_none() { 40.0 } else { 0.0 };
            self.plate(p, cx, y, cw, plate_h);
            let mut ry = y + 6.0;
            let chip_w = (cw - 8.0 - 8.0) / 3.0;
            let custom = !clipexport::SIZES.contains(&self.share.mb);
            for (n, &mb) in clipexport::SIZES.iter().enumerate() {
                let (col, row) = ((n % 3) as f32, (n / 3) as f32);
                let text = if mb == 0 { "No limit".to_string() } else { format!("{mb} MB") };
                let look = if mb == self.share.mb && self.share.typing.is_none() { Look::Chosen } else { Look::Plain };
                kit.button(p, f, cx + 4.0 + col * (chip_w + 4.0), ry + row * 36.0, chip_w, 32.0, &text, None, look, SIZE + n as u32);
            }
            ry += 2.0 * 36.0;
            // Custom: a number typed in place (Enter keeps it).
            let cy = ry;
            match &self.share.typing {
                Some(t) => {
                    let (bx, bwid) = (cx + 4.0, cw - 8.0);
                    p.rrect(bx, cy, bwid, 32.0, 6.0, st.wash(0.06));
                    p.stroke_rrect(bx + 0.5, cy + 0.5, bwid - 1.0, 31.0, 6.0, st.accent, 1.5);
                    let shown = if t.is_empty() { "Type a size" } else { t.as_str() };
                    let ink = if t.is_empty() { 0.45 } else { 0.95 };
                    let tw = p.measure(t, &f.body);
                    p.text(shown, &f.body, bx + 12.0, cy, bwid - 80.0, 32.0, Align::Left, st.ink(ink));
                    p.rrect(bx + 12.5 + tw, cy + 7.0, 1.5, 18.0, 0.5, st.ink(0.9));
                    p.text("MB \u{00B7} Enter", &f.small, bx, cy, bwid - 12.0, 32.0, Align::Right, st.ink(0.55));
                    kit.hit(bx, cy, bwid, 32.0, CUSTOM);
                }
                None => {
                    let text = if custom { format!("{} MB", self.share.mb) } else { "Custom size\u{2026}".to_string() };
                    let look = if custom { Look::Chosen } else { Look::Plain };
                    kit.button(p, f, cx + 4.0, cy, cw - 8.0, 32.0, &text, Some(0xE70F), look, CUSTOM);
                }
            }
            ry += 36.0 + 4.0;
            // What it'll be (or why it can't be made).
            let ink = if warn { Color(1.0, 0.72, 0.25, 1.0) } else { st.ink(0.65) };
            p.text_wrap(&line, &f.small, cx + 8.0, ry, cw - 16.0, 36.0, ink);
            ry += 40.0;
            let check = |on: bool| if on { 0xE73A } else { 0xE739 };
            let audio = check(self.share.audio);
            kit.button(p, f, cx + 4.0, ry, cw - 8.0, 32.0, "Sound only (.m4a)", Some(audio), Look::Plain, EXPORT_AUDIO);
            ry += 36.0;
            let copy = check(self.share.copy);
            kit.button(p, f, cx + 4.0, ry, cw - 8.0, 32.0, "Copy it when it's done", Some(copy), Look::Plain, EXPORT_COPY);
            ry += 36.0 + 4.0;
            match busy {
                Some(k) => {
                    // How far along, and Stop.
                    let what = self.share.running.as_ref().map(|r| r.what.clone()).unwrap_or_default();
                    let text = format!("Exporting {what}\u{2026} {}%", (k * 100.0).round() as u32);
                    p.text(&text, &f.small, cx + 8.0, ry - 2.0, cw - 100.0, 20.0, Align::Left, st.ink(0.8));
                    let (bx, bwid) = (cx + 8.0, cw - 100.0);
                    p.rrect(bx, ry + 22.0, bwid, 6.0, 3.0, st.wash(0.14));
                    p.rrect(bx, ry + 22.0, bwid * k, 6.0, 3.0, st.accent);
                    kit.button(p, f, cx + cw - 88.0, ry + 2.0, 84.0, 32.0, "Stop", Some(0xE71A), Look::Soft, EXPORT_STOP);
                }
                None => {
                    kit.button(p, f, cx + 4.0, ry, cw - 8.0, 36.0, "Export", Some(0xE896), Look::Accent, EXPORT);
                    if let Some((path, bytes)) = &made {
                        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        let text = format!("{name} \u{00B7} {}", clipexport::mb_text(*bytes));
                        p.text(&text, &f.small, cx + 8.0, ry + 44.0, cw - 96.0, 32.0, Align::Left, st.ink(0.65));
                        kit.button(p, f, cx + cw - 84.0, ry + 44.0, 80.0, 32.0, "Show", Some(0xE838), Look::Plain, EXPORT_SHOW);
                    }
                }
            }
            p.unclip();
        });
        kit.quiet(false);
    }

    /// A group's faint inset plate, any height (`well` is the bar's, one row high).
    fn plate(&self, p: &Painter, x: f32, y: f32, w: f32, h: f32) {
        let st = super::super::style();
        let r = st.r(44.0, 10.0).max(if st.radius > 0.0 { 4.0 } else { 0.0 });
        p.rrect(x, y, w, h, r, st.wash(0.045));
        let line = p.px(1.0);
        p.stroke_rrect(x + line / 2.0, y + line / 2.0, w - line, h - line, r, st.line(), line);
    }
}
