//! Clips' screenshots: the ones the screenshot key (and Share > Save this
//! frame) saved, as cards in the gallery beside the clips. One
//! opens big, with Draw (see `draw`), Copy (the picture, to paste anywhere),
//! Show in folder and Delete; the arrows step through the others, each
//! sliding in from its side. Those either side are read ahead, so they're
//! there when they're wanted. It can be looked at closer (see `zoom`).
//!
//! What just happened is said in the header, never over the picture; a
//! delete with Undo beside it.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use super::super::{Kit, Look, Mouse};
use super::zoom::{chip, Frame, FIT};
use super::{card_title, draw, eyes, glyph, when, Card, Clips, View, STAGE_IN, STAGE_RIM, TOP, WM_APP};
use crate::clips::{Item, Shot};
use crate::gfx::{Align, Color, Fonts, Painter};
use crate::slide::after;
use crate::theme::Depth;

const SHOT_COPY: u32 = 940;
const SHOT_SHOW: u32 = 941;
const SHOT_DELETE: u32 = 942;
const SHOT_PREV: u32 = 943;
const SHOT_NEXT: u32 = 944;
const SHOT_EYE: u32 = 945;
/// Brings back what was just deleted (also in the gallery's message).
pub(super) const UNDO: u32 = 947;

/// A screenshot's picture has been read.
pub(super) const SHOT_LOADED: u32 = WM_APP + 15;

/// A screenshot's pixels (premultiplied BGRA) and size, and whether it's a
/// VR one with both eyes' views side by side (one's shown at a time).
pub(super) struct Picture {
    px: Vec<u32>,
    size: (u32, u32),
    vr: bool,
    /// What's drawn on it (see `draw`).
    pub(super) kept: Option<draw::Kept>,
}

impl Picture {
    /// What's shown of it: all of it, or `eye`'s half.
    pub(super) fn seen(&self, eye: eyes::Eye) -> (std::borrow::Cow<'_, [u32]>, u32, u32) {
        let (w, h) = self.size;
        if self.vr {
            let (px, half) = eye.half(&self.px, w);
            (px.into(), half, h)
        } else {
            (self.px.as_slice().into(), w, h)
        }
    }
}

/// A screenshot's picture, once read (on a thread; `Some(None)`: it couldn't be).
pub(super) type Slot = Arc<Mutex<Option<Option<Picture>>>>;

/// The gap between two that slide by.
const BETWEEN: f32 = 24.0;
/// How long one can take to be read before the busy ring's shown over the last.
const PATIENCE: Duration = Duration::from_millis(350);

/// A screenshot open big.
pub(super) struct ShotView {
    pub shot: Shot,
    /// Its picture, as a bitmap (by the painter's generation), and that at
    /// the size it's shown, so it isn't shrunk again for every frame.
    pub(super) picture: Slot,
    bmp: Option<(u32, ID2D1Bitmap)>,
    fit: Option<(u32, ID2D1Bitmap)>,
    /// It's been read, and seen to (see `shot_loaded`).
    ready: bool,
    /// The one before it, on its way out (or shown until this one's read),
    /// and since when.
    from: Option<(u32, ID2D1Bitmap)>,
    since: Instant,
    /// What's being drawn on it, while it is.
    pub(super) drawing: Option<draw::Drawing>,
}

/// A picture's size on a stage `sw` by `sh`: all of it in sight, and not
/// blown up past four times.
fn fitted(sw: f32, sh: f32, iw: u32, ih: u32) -> (f32, f32) {
    let k = (sw / iw as f32).min(sh / ih as f32).min(4.0);
    (iw as f32 * k, ih as f32 * k)
}

/// Reads the screenshot at `path` on a thread; the window hears `SHOT_LOADED`.
fn read(path: PathBuf, hwnd: isize) -> Slot {
    let picture = Arc::new(Mutex::new(None));
    let slot = picture.clone();
    crate::named("clips shot", move || {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            );
        }
        let picture = crate::clips::load_picture(&path).map(|(px, w, h)| {
            let all = (0, 0, w as usize, h as usize);
            let vr = eyes::could_be(w, h) && eyes::stereo(&px, w as usize, all);
            let kept = draw::Kept::read(&path, (if vr { w / 2 } else { w }, h));
            Picture { vr, px, size: (w, h), kept }
        });
        if picture.is_none() {
            crate::config::log(&format!("clips: couldn't read the screenshot {}", path.display()));
        }
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(picture);
        unsafe {
            let _ = PostMessageW(Some(HWND(hwnd as *mut _)), SHOT_LOADED, WPARAM(0), LPARAM(0));
        }
    });
    picture
}

impl Clips {
    /// The screenshots shown now (of the game picked), by place in `shots`,
    /// in the order their cards are in.
    pub(super) fn shown_shots(&self) -> Vec<usize> {
        let mut items = self.items(View::Shots);
        items.retain(|&i| self.filter.as_ref().is_none_or(|g| self.game_of(i) == g));
        self.sort_items(&mut items);
        let cards = self.groups(items).into_iter().flat_map(|g| g.items);
        cards.filter_map(|i| if let Item::Shot(i) = i { Some(i) } else { None }).collect()
    }

    /// Screenshot `i`'s card (its button `id`).
    pub(super) fn shot_card(&self, id: u32, i: usize) -> Card {
        let s = &self.shots[i];
        Card {
            id,
            thumb: s.path.clone(),
            title: card_title(&s.game, s.name()),
            line: format!("{} \u{00B7} {}", when(s.modified), crate::appwin::size_text(s.bytes)),
            secs: None,
            recording: false,
            marks: 0,
            fav: false,
            shot: true,
        }
    }

    /// Opens screenshot `shot` big, from the gallery (or as a new one's saved).
    pub(super) fn open_shot(&mut self, shot: Shot) {
        self.forward = true;
        self.anim.slide.rest();
        self.anim.near.reset();
        self.show_shot(shot, None);
        self.anim.restart_scene();
    }

    /// On to `shot` from the one that's open: it slides in from the right
    /// (`forward`) or the left, once it's read.
    fn slide_to(&mut self, shot: Shot, forward: bool) {
        self.forward = forward;
        let mut from = None;
        if let Some(v) = self.shot.take() {
            // The one leaving: this one, if it was ever seen.
            let shown = v.ready && v.fit.is_some();
            from = if shown { v.fit } else { v.from };
            self.anim.slide.leave(forward, shown);
            self.ahead.push((v.shot.path, v.picture));
        }
        self.anim.near.reset();
        if !self.anim.motion || from.is_none() {
            from = None;
            self.anim.slide.rest();
        }
        self.show_shot(shot, from);
    }

    fn show_shot(&mut self, shot: Shot, from: Option<(u32, ID2D1Bitmap)>) {
        // Read ahead already, or read now.
        let picture = match self.ahead.iter().position(|a| a.0 == shot.path) {
            Some(n) => self.ahead.swap_remove(n).1,
            None => read(shot.path.clone(), self.hwnd.0 as isize),
        };
        self.shot = Some(ShotView {
            shot,
            picture,
            bmp: None,
            fit: None,
            ready: false,
            from,
            since: Instant::now(),
            drawing: None,
        });
        self.shot_loaded();
    }

    /// Reads the ones either side of the one open (and lets go of the rest).
    pub(super) fn read_ahead(&mut self) {
        let Some(cur) = self.shot.as_ref().map(|v| v.shot.path.clone()) else { return };
        let shown = self.shown_shots();
        let Some(at) = shown.iter().position(|&i| self.shots[i].path == cur) else {
            self.ahead.clear();
            return;
        };
        let near = [at.checked_sub(1), Some(at + 1)];
        let near: Vec<PathBuf> =
            near.iter().flatten().filter_map(|&n| shown.get(n)).map(|&i| self.shots[i].path.clone()).collect();
        self.ahead.retain(|a| near.contains(&a.0));
        for path in near {
            if !self.ahead.iter().any(|a| a.0 == path) {
                let slot = read(path.clone(), self.hwnd.0 as isize);
                self.ahead.push((path, slot));
            }
        }
    }

    pub(super) fn close_shot(&mut self) {
        // The gallery comes back to where this one is.
        self.reveal = self.shot.as_ref().map(|v| v.shot.path.clone());
        self.shot = None;
        self.ahead.clear();
        self.anim.cards_back();
        self.refresh();
    }

    /// The next (or last) screenshot of those shown.
    fn step_shot(&mut self, forward: bool) {
        let Some(cur) = self.shot.as_ref().map(|v| v.shot.path.clone()) else { return };
        let shown = self.shown_shots();
        let Some(at) = shown.iter().position(|&i| self.shots[i].path == cur) else { return };
        let to = if forward { at + 1 } else { at.wrapping_sub(1) };
        if let Some(&i) = shown.get(to) {
            let s = self.shots[i].clone();
            self.slide_to(s, forward);
        }
    }

    /// The open screenshot's size as it's shown (one eye's view of a VR
    /// one), once it's read.
    pub(super) fn shot_size(&self) -> Option<(u32, u32)> {
        let picture = self.shot.as_ref()?.picture.lock().unwrap_or_else(|e| e.into_inner());
        let p = picture.as_ref()?.as_ref()?;
        Some((if p.vr { p.size.0 / 2 } else { p.size.0 }, p.size.1))
    }

    /// Where the open screenshot's stage is in a window `w` by `h` (x, y, w,
    /// h): over the drawing tools, while they're in.
    fn shot_stage(&self, w: f32, h: f32) -> (f32, f32, f32, f32) {
        (STAGE_IN, TOP, w - 2.0 * STAGE_IN, h - TOP - 16.0 - self.draw_room())
    }

    /// The stage, and how big the picture is on it when all of it shows.
    pub(super) fn shot_frame(&self, w: f32, h: f32) -> Option<Frame> {
        let (iw, ih) = self.shot_size()?;
        let stage = self.shot_stage(w, h);
        if stage.2 < 40.0 || stage.3 < 40.0 {
            return None;
        }
        let fit = fitted(stage.2, stage.3, iw, ih);
        Some(Frame::new(stage, fit, fit.0 * crate::appwin::scale(self.hwnd) / iw as f32))
    }

    /// Where the picture itself is (past the stage's edges, looked at closer).
    pub(super) fn shot_rect(&self, w: f32, h: f32) -> Option<(f32, f32, f32, f32)> {
        self.shot_frame(w, h).map(|f| self.anim.near.rect(&f))
    }

    /// The mouse on the picture: a drag moves it about once it's looked at
    /// closer, and a double-click goes closer or back.
    pub(super) fn shot_mouse(&mut self, ev: Mouse, x: f32, y: f32, w: f32, h: f32) -> bool {
        let Some(f) = self.shot_frame(w, h) else { return false };
        let (sx, sy, sw, sh) = f.stage;
        match ev {
            Mouse::Down if x >= sx && x < sx + sw && y >= sy && y < sy + sh => self.anim.near.press(x, y),
            Mouse::Move => return self.anim.near.drag(x, y, &f),
            Mouse::Up if self.anim.near.release() && self.anim.near.double(x, y) => self.double_picture(x, y),
            _ => {}
        }
        true
    }

    /// What's drawn on it has changed, or how: it's drawn again.
    pub(super) fn drawn_changed(&mut self) {
        if let Some(v) = &mut self.shot {
            v.fit = None;
        }
    }

    fn copy_shot(&mut self) {
        if self.kept(|k| k.on) == Some(true) {
            self.copy_drawn();
            return;
        }
        // (Of a VR one, the eye that's shown.)
        let copied = self.shot.as_ref().and_then(|v| {
            let picture = v.picture.lock().unwrap_or_else(|e| e.into_inner());
            let (px, w, h) = picture.as_ref()?.as_ref()?.seen(self.eye);
            Some(unsafe { crate::snip::copy_image(Some(self.hwnd), &px, w as i32, h as i32) })
        });
        let Some(copied) = copied else {
            self.say("The picture isn't read yet");
            return;
        };
        if copied {
            self.say("Copied: paste it anywhere");
        } else {
            self.say("Couldn't copy the picture");
        }
    }

    /// Whether the screenshot open is a VR one with both eyes' views.
    pub(super) fn shot_is_vr(&self) -> bool {
        self.shot.as_ref().is_some_and(|v| {
            let picture = v.picture.lock().unwrap_or_else(|e| e.into_inner());
            picture.as_ref().and_then(Option::as_ref).is_some_and(|p| p.vr)
        })
    }

    /// The other eye's view, from here on (the cards follow as they're read again).
    fn switch_eye(&mut self) {
        if !self.shot_is_vr() {
            return;
        }
        self.eye = self.eye.other();
        if let Some(v) = &mut self.shot {
            v.bmp = None;
            v.fit = None;
        }
        crate::config::Config::set("clips_eye", self.eye.word());
    }

    fn delete_shot(&mut self) {
        let Some(path) = self.shot.as_ref().map(|v| v.shot.path.clone()) else { return };
        let name = self.shot.as_ref().map(|v| v.shot.name()).unwrap_or_default();
        let next = self.next_shot(&path);
        // (Out of the list now, not when the folder's next read: stepping
        // back onto it would open a file that isn't there.)
        self.recycle(&[path.clone(), draw::kept_path(&path)], std::slice::from_ref(&path), format!("\u{201C}{name}\u{201D}"));
        self.from_big = true;
        self.go_on(next);
    }

    /// The screenshot to go on to from the one at `path`: the next one the
    /// way they were being gone through, or at that end the one behind it.
    /// With it, whether it comes from the right.
    fn next_shot(&self, path: &std::path::Path) -> Option<(Shot, bool)> {
        let shown = self.shown_shots();
        let at = shown.iter().position(|&i| self.shots[i].path == path)?;
        let (n, forward) = after(at, shown.len(), self.forward)?;
        Some((self.shots[shown[n]].clone(), forward))
    }

    /// The open one's gone: on to `next`, or back to the gallery.
    fn go_on(&mut self, next: Option<(Shot, bool)>) {
        match next {
            Some((s, forward)) => {
                // (Turning back at the end doesn't change the way they're gone through.)
                let way = self.forward;
                self.slide_to(s, forward);
                self.forward = way;
            }
            None => self.close_shot(),
        }
    }

    /// A deleted one's back at `path`: it opens again, from the side it's on.
    pub(super) fn shot_back(&mut self, path: &std::path::Path) {
        let Some(shot) = Shot::of(path) else { return };
        if !self.shots.iter().any(|s| s.path == path) {
            let at = self.shots.partition_point(|s| s.modified > shot.modified);
            self.shots.insert(at, shot.clone());
            self.rank();
        }
        let Some(cur) = self.shot.as_ref().map(|v| v.shot.path.clone()) else {
            self.open_shot(shot);
            return;
        };
        let shown = self.shown_shots();
        let place = |p: &std::path::Path| shown.iter().position(|&i| self.shots[i].path == p);
        let forward = place(path) > place(&cur);
        let way = self.forward;
        self.slide_to(shot, forward);
        self.forward = way;
    }

    /// Whether the open screenshot's picture is still being read.
    pub(super) fn shot_loading(&self) -> bool {
        self.shot.as_ref().is_some_and(|v| v.picture.lock().unwrap_or_else(|e| e.into_inner()).is_none())
    }

    /// The open screenshot's buttons. True if `id` was one.
    pub(super) fn shot_press(&mut self, id: u32) -> bool {
        if self.draw_press(id) {
            return true;
        }
        match id {
            super::BACK => self.close_shot(),
            SHOT_COPY => self.copy_shot(),
            SHOT_SHOW => {
                if let Some(dir) = self.shot.as_ref().and_then(|v| v.shot.path.parent().map(PathBuf::from)) {
                    crate::shell::open_file(&dir);
                }
            }
            SHOT_DELETE => self.delete_shot(),
            SHOT_PREV => self.step_shot(false),
            SHOT_NEXT => self.step_shot(true),
            SHOT_EYE => self.switch_eye(),
            FIT => self.fit_picture(),
            UNDO => self.undo_delete(),
            _ => return false,
        }
        true
    }

    /// Keys while a screenshot is open: Esc back, the arrows through the
    /// others, + and - closer and back, Delete (Ctrl+Z undoes it), Ctrl+C, D
    /// to draw, H to hide what's drawn, E for the other eye.
    pub(super) fn shot_key(&mut self, vk: u16) -> bool {
        if self.drawing() {
            return self.draw_key(vk);
        }
        let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
        match VIRTUAL_KEY(vk) {
            VK_ESCAPE | VK_BROWSER_BACK => self.close_shot(),
            VK_LEFT => self.step_shot(false),
            VK_RIGHT => self.step_shot(true),
            VK_DELETE => self.delete_shot(),
            VK_C if ctrl => self.copy_shot(),
            VK_Z if ctrl => self.undo_delete(),
            VK_OEM_PLUS | VK_ADD => self.zoom_picture(true),
            VK_OEM_MINUS | VK_SUBTRACT => self.zoom_picture(false),
            VK_0 | VK_NUMPAD0 => self.fit_picture(),
            VK_D if !ctrl => self.start_drawing(),
            VK_E if !ctrl => self.switch_eye(),
            VK_H if !ctrl => self.show_drawn(),
            _ => return false,
        }
        true
    }

    /// The open screenshot: the header (back, its name, what can be done to
    /// it), and the picture on its stage, fitted.
    pub(super) fn draw_shot(&mut self, p: &Painter, f: &Fonts, w: f32, h: f32, kit: &mut Kit) {
        let st = super::super::style();
        // The last one has gone.
        let gone = self.anim.slide.done();
        let Some(view) = self.shot.as_mut() else { return };
        if gone {
            view.from = None;
        }
        let shot = view.shot.clone();
        let drawing = view.drawing.is_some();
        let sliding = view.from.is_some();
        let e = self.anim.scene.value.clamp(0.0, 1.0);
        let gen = p.generation();
        // The picture as a bitmap, once it's read (and again if the painter started over).
        let pic = view.picture.clone();
        let pic = pic.lock().unwrap_or_else(|e| e.into_inner());
        let failed = matches!(*pic, Some(None));
        let read = pic.as_ref().and_then(Option::as_ref);
        let vr = read.is_some_and(|p| p.vr);
        let size = read.map(|p| (if vr { p.size.0 / 2 } else { p.size.0 }, p.size.1));
        if view.bmp.as_ref().is_none_or(|(g, _)| *g != gen) {
            if let Some((px, pw, ph)) = read.map(|p| p.seen(self.eye)) {
                let bytes = unsafe { std::slice::from_raw_parts(px.as_ptr() as *const u8, px.len() * 4) };
                view.bmp = p.bitmap(pw, ph, bytes).map(|b| (gen, b));
            }
        }
        drop(pic);
        let bmp = view.bmp.as_ref().map(|(_, b)| b.clone());
        p.faded(e, 0.0, 0.0, w, TOP, || {
            p.translate(0.0, (e - 1.0) * 10.0);
            kit.round(p, f, 32.0, 32.0, 16.0, 0xE72B, Look::Plain, super::BACK);
            // (Only its eye where there isn't the room.)
            let eye = if w < 1100.0 { 42.0 } else { 136.0 };
            let more = if self.kept(|_| ()).is_some() { eye } else { 0.0 };
            let mut right =
                if drawing { self.draw_shot_head(p, f, w, kit) } else { w - 24.0 - 4.0 * 128.0 - 24.0 - more };
            p.text(&shot.name(), &f.title, 60.0, 8.0, right - 72.0, 30.0, Align::Left, st.ink(0.95));
            let mut sub = when(shot.modified);
            if !shot.game.is_empty() {
                sub = format!("{} \u{00B7} {sub}", shot.game);
            }
            sub = format!("{sub} \u{00B7} {}", crate::appwin::size_text(shot.bytes));
            if let Some((w, h)) = size {
                sub = format!("{sub} \u{00B7} {w}\u{00D7}{h}");
            }
            if drawing {
                sub = format!("{sub} \u{00B7} Drawing");
            }
            // What just happened takes its place for a while, with Undo after a delete.
            let said = self.said().map(str::to_string);
            let (sub, ink) = said.as_ref().map_or((sub, 0.6), |s| (s.clone(), 0.95));
            let undo = said.is_some() && self.undo_said;
            let room = right - 72.0 - if undo { 60.0 } else { 0.0 } - if self.anim.near.on() { 80.0 } else { 0.0 };
            let sw = p.measure(&sub, &f.small).min(room.max(40.0));
            let in_by = if said.is_some() { self.anim.say.value.clamp(0.0, 1.0) } else { 1.0 };
            p.text(&sub, &f.small, 60.0, 38.0, sw + 2.0, 18.0, Align::Left, st.ink(ink * in_by));
            let mut cx = 60.0 + sw + 10.0;
            if undo {
                cx += chip(p, f, cx, 36.0, "Undo", None, UNDO, kit) + 6.0;
            }
            self.draw_zoom(p, f, cx, 36.0, kit);
            if !drawing {
                let on = self.kept(|k| k.on);
                if let Some(on) = on {
                    // What's drawn on it, shown or hidden.
                    let (icon, look) = if on { (0xE7B3, Look::Chosen) } else { (0xED1A, Look::Key) };
                    if eye < 100.0 {
                        kit.round(p, f, right + 16.0, 32.0, 16.0, icon, look, draw::SHOWN);
                    } else {
                        kit.button(p, f, right, 16.0, 128.0, 32.0, "Annotations", Some(icon), look, draw::SHOWN);
                    }
                    right += eye;
                }
                let buttons = [
                    ("Draw", 0xE70F, Look::Key, draw::DRAW),
                    ("Copy", 0xE8C8, Look::Key, SHOT_COPY),
                    ("Show in folder", 0xE838, Look::Key, SHOT_SHOW),
                    ("Delete", 0xE74D, Look::Danger, SHOT_DELETE),
                ];
                for (n, (label, icon, look, id)) in buttons.into_iter().enumerate() {
                    kit.button(p, f, right + n as f32 * 136.0, 16.0, 128.0, 32.0, label, Some(icon), look, id);
                }
            }
            p.translate(0.0, 0.0);
        });
        // The stage: a raised frame, black inside, the picture fitted.
        let (x, y, sw, sh) = self.shot_stage(w, h);
        if sw < 40.0 || sh < 40.0 {
            return;
        }
        p.faded(e, 0.0, TOP - 8.0, w, h - TOP + 8.0, || {
            st.surface(p, x - STAGE_RIM, y - STAGE_RIM, sw + 2.0 * STAGE_RIM, sh + 2.0 * STAGE_RIM, st.radius.min(10.0), Depth::Raised);
            p.rrect(x, y, sw, sh, 2.0, Color(0.0, 0.0, 0.0, 1.0));
            match (&bmp, size) {
                // On its way in, the last one on its way out.
                (Some(b), Some((iw, ih))) if sliding => {
                    self.fit_shot(p, f, b, fitted(sw, sh, iw, ih));
                    self.draw_slide(p, (x, y, sw, sh));
                }
                // Not read yet: the last one stays until it is.
                (None, None) if sliding => {
                    self.draw_slide(p, (x, y, sw, sh));
                    if self.shot.as_ref().is_some_and(|v| v.since.elapsed() > PATIENCE) {
                        p.circle(x + sw / 2.0, y + sh / 2.0, 28.0, Color(0.0, 0.0, 0.0, 0.6));
                        st.spinner(p, x + sw / 2.0, y + sh / 2.0, 14.0, super::super::spin_time());
                    }
                }
                (Some(b), Some((iw, ih))) => {
                    let (px, py, dw, dh) =
                        self.shot_rect(w, h).unwrap_or((x, y, fitted(sw, sh, iw, ih).0, fitted(sw, sh, iw, ih).1));
                    // (Shrunk once and kept, unless its size is changing now.)
                    let steady = self.anim.draw.settled() && self.anim.near.off();
                    p.clip(x, y, sw, sh);
                    let k = dw / iw as f32;
                    match steady.then(|| self.fit_shot(p, f, b, (dw, dh))).flatten() {
                        Some(fit) => p.image_px(&fit, px, py, 1.0),
                        None => {
                            p.image(b, px, py, dw, dh, 1.0);
                            if !drawing {
                                p.clip(px, py, dw, dh);
                                self.kept(|kept| kept.on.then(|| kept.draw(p, f, px, py, k)));
                                p.unclip();
                            }
                        }
                    }
                    self.draw_marks(p, f, (px, py, dw, dh), k);
                    p.unclip();
                }
                _ if failed => {
                    p.text("Couldn't open this picture", &f.body, x, y, sw, sh, Align::Center, Color::white(0.7));
                }
                _ => {
                    let t = super::super::spin_time();
                    st.spinner(p, x + sw / 2.0, y + sh / 2.0, 14.0, t);
                }
            }
        });
        if drawing {
            self.draw_tools(p, f, w, h, kit);
            return;
        }
        // A VR one: which eye's view it is, small and faint in the corner of
        // the picture until the pointer's on it. A click shows the other's.
        if let (true, false, true, Some((iw, ih))) = (vr, sliding, self.anim.near.off(), size) {
            let (dw, dh) = fitted(sw, sh, iw, ih);
            let (cx, cy) = (x + (sw + dw) / 2.0 - 24.0, y + (sh + dh) / 2.0 - 24.0);
            let (hot, _) = kit.lit(SHOT_EYE);
            let hv = self.anim.glow(SHOT_EYE, hot as u32 as f32).min(1.0);
            p.faded(e, cx - 200.0, cy - 16.0, 216.0, 32.0, || {
                if hv > 0.01 {
                    let label = self.eye.label();
                    let tw = p.measure(label, &f.small) + 40.0;
                    p.rrect(cx + 14.0 - tw, cy - 14.0, tw, 28.0, 14.0, Color(0.0, 0.0, 0.0, 0.6 * hv));
                    let left = cx + 26.0 - tw;
                    p.text(label, &f.small, left, cy - 14.0, tw - 38.0, 28.0, Align::Left, Color::white(0.9 * hv));
                }
                p.circle(cx, cy, 14.0, Color(0.0, 0.0, 0.0, 0.28 * (1.0 - hv)));
                glyph(p, f, 0xE7B3, cx - 8.0, cy - 8.0, 16.0, Color::white(0.4 + 0.5 * hv));
            });
            kit.hit(cx - 14.0, cy - 14.0, 28.0, 28.0, SHOT_EYE);
        }
        // The others, either side.
        let shown = self.shown_shots();
        if shown.len() > 1 {
            kit.round(p, f, x + 28.0, y + sh / 2.0, 18.0, 0xE76B, Look::Plain, SHOT_PREV);
            kit.round(p, f, x + sw - 28.0, y + sh / 2.0, 18.0, 0xE76C, Look::Plain, SHOT_NEXT);
        }
    }

    /// The open one's picture `b` at the size it's shown (`w` by `h`), with
    /// what's drawn on it (unless it's being drawn on), made once.
    fn fit_shot(&mut self, p: &Painter, f: &Fonts, b: &ID2D1Bitmap, (w, h): (f32, f32)) -> Option<ID2D1Bitmap> {
        let v = self.shot.as_mut()?;
        let (gen, k) = (p.generation(), p.scale());
        let want = ((w * k).round().max(1.0) as u32, (h * k).round().max(1.0) as u32);
        let kept = v.fit.as_ref().filter(|(g, f)| {
            let is = unsafe { f.GetPixelSize() };
            *g == gen && (is.width, is.height) == want
        });
        if kept.is_none() {
            let (w, h) = (want.0 as f32 / k, want.1 as f32 / k);
            let picture = v.picture.lock().unwrap_or_else(|e| e.into_inner());
            let seen = picture.as_ref().and_then(Option::as_ref);
            let kept = seen.and_then(|s| s.kept.as_ref()).filter(|k| k.on && v.drawing.is_none());
            let wide = seen.map_or(1, |s| if s.vr { s.size.0 / 2 } else { s.size.0 });
            let made = p.snapshot(want.0, want.1, |p| {
                p.image(b, 0.0, 0.0, w, h, 1.0);
                if let Some(kept) = kept {
                    kept.draw(p, f, 0.0, 0.0, w / wide as f32);
                }
            });
            v.fit = made.map(|f| (gen, f));
        }
        v.fit.as_ref().map(|f| f.1.clone())
    }

    /// One screenshot giving way to the next, on the stage (x, y, w, h).
    fn draw_slide(&self, p: &Painter, (x, y, w, h): (f32, f32, f32, f32)) {
        let Some(v) = &self.shot else { return };
        let (old, new) = self.anim.slide.places();
        p.clip(x, y, w, h);
        for (one, at) in [(&v.from, old), (&v.fit, new)] {
            let Some((_, b)) = one.as_ref().filter(|(g, _)| *g == p.generation() && at.abs() < 1.0) else { continue };
            let (k, size) = (p.scale(), unsafe { b.GetPixelSize() });
            let (bw, bh) = (size.width as f32 / k, size.height as f32 / k);
            p.image_px(b, x + (w - bw) / 2.0 + at * (w + BETWEEN), y + (h - bh) / 2.0, 1.0);
        }
        p.unclip();
    }

    /// A picture has been read (or couldn't be): the open one's is drawn
    /// next frame. One whose file has gone is left out, and the next opens.
    pub(super) fn shot_loaded(&mut self) {
        let Some(v) = &mut self.shot else { return };
        let failed = match &*v.picture.lock().unwrap_or_else(|e| e.into_inner()) {
            // (It was one read ahead.)
            _ if v.ready => return,
            None => return,
            Some(p) => p.is_none(),
        };
        v.ready = true;
        let path = v.shot.path.clone();
        if failed {
            v.from = None;
            self.anim.slide.rest();
        } else {
            self.anim.slide.start();
        }
        if failed && !path.exists() {
            let next = self.next_shot(&path);
            self.forget_files(&[path]);
            self.say("That screenshot's no longer there");
            self.go_on(next);
            return;
        }
        self.read_ahead();
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::tests_window::*;
    use super::*;
    use windows::core::w;
    use windows::Win32::UI::WindowsAndMessaging::*;

    /// Three screenshots gone through, closer and back, the middle one
    /// deleted (on to the next) and brought back, in a real window.
    #[test]
    fn a_deleted_screenshot_comes_back() {
        let _alone = super::super::playback::tests::alone();
        let root = std::env::temp_dir().join(format!("cascade-undo-{}", std::process::id()));
        let dir = root.join("Screenshots").join("Test");
        std::fs::create_dir_all(&dir).unwrap();
        com();
        // Red, green and blue, the newest first.
        let colours = [0xFFC0_2020u32, 0xFF20_C020, 0xFF20_20C0];
        let paths: Vec<PathBuf> = (0..3).map(|n| dir.join(format!("shot {n}.png"))).collect();
        for (n, p) in paths.iter().enumerate() {
            assert!(unsafe { crate::snip::save_image(p, &vec![colours[n]; 1600 * 900], 1600, 900) });
            let at = std::time::SystemTime::now() - Duration::from_secs(3600 * (n as u64 + 1));
            std::fs::OpenOptions::new().write(true).open(p).unwrap().set_modified(at).unwrap();
        }
        let (folder, open) = (root.clone(), paths[0].clone());
        std::thread::spawn(move || {
            super::super::super::run(w!("CascadeUndoTest"), "Undo test", "Cascade.UndoTest", 1180, 780, |ctx| {
                let mut app = Clips::new(ctx, &Default::default(), folder, false);
                app.anim.motion = true;
                app.refresh_now();
                app.open_shot(Shot::of(&open).unwrap());
                Box::new(app)
            });
        });
        let hwnd = window(w!("CascadeUndoTest"));
        let wait = |ms| std::thread::sleep(Duration::from_millis(ms));
        // Which one's in the middle of the window (`None`: neither all there nor on its own).
        let middle = || {
            let (px, w, h) = grab(hwnd);
            let at = px[((h / 2) * w + w / 2) as usize];
            colours.iter().position(|c| (0..3).all(|b| ((at >> (b * 8)) & 0xFF).abs_diff((c >> (b * 8)) & 0xFF) < 12))
        };
        let until = |ok: &dyn Fn() -> bool| {
            for _ in 0..100 {
                if ok() {
                    return true;
                }
                wait(100);
            }
            false
        };
        let opened = until(&|| middle() == Some(0));
        key(hwnd, VK_RIGHT);
        let next = until(&|| middle() == Some(1));
        for _ in 0..3 {
            key(hwnd, VK_ADD);
        }
        wait(700);
        let closer = middle();
        key(hwnd, VK_DELETE);
        let on = until(&|| middle() == Some(2)) && until(&|| !paths[1].exists());
        unsafe {
            let _ = PostMessageW(Some(hwnd), super::super::tests::PRESS, WPARAM(UNDO as usize), LPARAM(0));
        }
        let back = until(&|| paths[1].exists()) && until(&|| middle() == Some(1));
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        wait(700);
        let _ = std::fs::remove_dir_all(&root);
        assert!(opened && next && closer == Some(1), "opened {opened}, next {next}, closer {closer:?}");
        assert!(on, "Delete didn't go on to the next");
        assert!(back, "it didn't come back");
    }
}
