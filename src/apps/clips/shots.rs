//! Clips' screenshots: the ones the screenshot key (and Share > Save this
//! frame) saved, as cards in the gallery beside the clips. One
//! opens big, with Copy (the picture, to paste anywhere), Show in folder and
//! Delete; the arrows step through the others.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use super::super::{Kit, Look};
use super::{card_title, eyes, glyph, when, Card, Clips, View, LOADED, STAGE_IN, STAGE_RIM, TOP, WM_APP};
use crate::clips::{Item, Shot};
use crate::gfx::{Align, Color, Fonts, Painter};
use crate::theme::Depth;

const SHOT_COPY: u32 = 940;
const SHOT_SHOW: u32 = 941;
const SHOT_DELETE: u32 = 942;
const SHOT_PREV: u32 = 943;
const SHOT_NEXT: u32 = 944;
const SHOT_EYE: u32 = 945;

/// A screenshot's picture has been read.
pub(super) const SHOT_LOADED: u32 = WM_APP + 15;

/// A screenshot's pixels (premultiplied BGRA) and size, and whether it's a
/// VR one with both eyes' views side by side (one's shown at a time).
struct Picture {
    px: Vec<u32>,
    size: (u32, u32),
    vr: bool,
}

impl Picture {
    /// What's shown of it: all of it, or `eye`'s half.
    fn seen(&self, eye: eyes::Eye) -> (std::borrow::Cow<'_, [u32]>, u32, u32) {
        let (w, h) = self.size;
        if self.vr {
            let (px, half) = eye.half(&self.px, w);
            (px.into(), half, h)
        } else {
            (self.px.as_slice().into(), w, h)
        }
    }
}

/// A screenshot open big.
pub(super) struct ShotView {
    pub shot: Shot,
    /// Its picture, once read (on a thread; `Some(None)`: it couldn't be),
    /// and as a bitmap (by the painter's generation).
    picture: Arc<Mutex<Option<Option<Picture>>>>,
    bmp: Option<(u32, ID2D1Bitmap)>,
}

/// A picture's size on a stage `sw` by `sh`: all of it in sight, and not
/// blown up past four times.
fn fitted(sw: f32, sh: f32, iw: u32, ih: u32) -> (f32, f32) {
    let k = (sw / iw as f32).min(sh / ih as f32).min(4.0);
    (iw as f32 * k, ih as f32 * k)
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

    /// Opens screenshot `shot` big; its picture is read on a thread.
    pub(super) fn open_shot(&mut self, shot: Shot) {
        let picture = Arc::new(Mutex::new(None));
        let (slot, path, hwnd) = (picture.clone(), shot.path.clone(), self.hwnd.0 as isize);
        crate::named("clips shot", move || {
            unsafe {
                let _ = windows::Win32::System::Com::CoInitializeEx(
                    None,
                    windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
                );
            }
            let picture = crate::clips::load_picture(&path).map(|(px, w, h)| {
                let all = (0, 0, w as usize, h as usize);
                Picture { vr: eyes::could_be(w, h) && eyes::stereo(&px, w as usize, all), px, size: (w, h) }
            });
            if picture.is_none() {
                crate::config::log(&format!("clips: couldn't read the screenshot {}", path.display()));
            }
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(picture);
            unsafe {
                let _ = PostMessageW(Some(HWND(hwnd as *mut _)), SHOT_LOADED, WPARAM(0), LPARAM(0));
            }
        });
        self.shot = Some(ShotView { shot, picture, bmp: None });
        self.anim.restart_scene();
    }

    pub(super) fn close_shot(&mut self) {
        // The gallery comes back to where this one is.
        self.reveal = self.shot.as_ref().map(|v| v.shot.path.clone());
        self.shot = None;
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
            self.open_shot(s);
        }
    }

    fn copy_shot(&mut self) {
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
    fn shot_is_vr(&self) -> bool {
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
        }
        crate::config::Config::set("clips_eye", self.eye.word());
    }

    fn delete_shot(&mut self) {
        let Some(path) = self.shot.as_ref().map(|v| v.shot.path.clone()) else { return };
        let name = self.shot.as_ref().map(|v| v.shot.name()).unwrap_or_default();
        let next = self.next_shot(&path);
        let hwnd = self.hwnd.0 as isize;
        crate::deskicons::delete_then(self.hwnd, &[path.to_string_lossy().into_owned()], false, move || unsafe {
            let _ = PostMessageW(Some(HWND(hwnd as *mut _)), LOADED, WPARAM(1), LPARAM(0));
        });
        self.say(format!("\u{201C}{name}\u{201D} moved to the Recycle Bin"));
        // Out of the list now, not when the folder's next read: stepping
        // back onto it would open a file that isn't there.
        self.forget_files(&[path]);
        self.go_on(next);
    }

    /// The screenshot after the one at `path` (or, at the end, before it).
    fn next_shot(&self, path: &std::path::Path) -> Option<Shot> {
        let shown = self.shown_shots();
        let at = shown.iter().position(|&i| self.shots[i].path == path)?;
        let next = shown.get(at + 1).or_else(|| shown.get(at.checked_sub(1)?));
        next.map(|&i| self.shots[i].clone())
    }

    /// The open one's gone: on to `next`, or back to the gallery.
    fn go_on(&mut self, next: Option<Shot>) {
        match next {
            Some(s) => self.open_shot(s),
            None => self.close_shot(),
        }
    }

    /// Whether the open screenshot's picture is still being read.
    pub(super) fn shot_loading(&self) -> bool {
        self.shot.as_ref().is_some_and(|v| v.picture.lock().unwrap_or_else(|e| e.into_inner()).is_none())
    }

    /// The open screenshot's buttons. True if `id` was one.
    pub(super) fn shot_press(&mut self, id: u32) -> bool {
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
            _ => return false,
        }
        true
    }

    /// Keys while a screenshot is open: Esc back, the arrows through the
    /// others, Delete, Ctrl+C, E for the other eye.
    pub(super) fn shot_key(&mut self, vk: u16) -> bool {
        let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
        match VIRTUAL_KEY(vk) {
            VK_ESCAPE | VK_BROWSER_BACK => self.close_shot(),
            VK_LEFT => self.step_shot(false),
            VK_RIGHT => self.step_shot(true),
            VK_DELETE => self.delete_shot(),
            VK_C if ctrl => self.copy_shot(),
            VK_E if !ctrl => self.switch_eye(),
            _ => return false,
        }
        true
    }

    /// The open screenshot: the header (back, its name, what can be done to
    /// it), and the picture on its stage, fitted.
    pub(super) fn draw_shot(&mut self, p: &Painter, f: &Fonts, w: f32, h: f32, kit: &mut Kit) {
        let st = super::super::style();
        let Some(view) = self.shot.as_mut() else { return };
        let shot = view.shot.clone();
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
            let right = w - 24.0 - 3.0 * 128.0 - 16.0;
            p.text(&shot.name(), &f.title, 60.0, 8.0, right - 72.0, 30.0, Align::Left, st.ink(0.95));
            let mut sub = when(shot.modified);
            if !shot.game.is_empty() {
                sub = format!("{} \u{00B7} {sub}", shot.game);
            }
            sub = format!("{sub} \u{00B7} {}", crate::appwin::size_text(shot.bytes));
            if let Some((w, h)) = size {
                sub = format!("{sub} \u{00B7} {w}\u{00D7}{h}");
            }
            p.text(&sub, &f.small, 60.0, 38.0, right - 72.0, 18.0, Align::Left, st.ink(0.6));
            kit.button(p, f, w - 24.0 - 3.0 * 128.0 - 16.0, 16.0, 128.0, 32.0, "Copy", Some(0xE8C8), Look::Key, SHOT_COPY);
            kit.button(p, f, w - 24.0 - 2.0 * 128.0 - 8.0, 16.0, 128.0, 32.0, "Show in folder", Some(0xE838), Look::Key, SHOT_SHOW);
            kit.button(p, f, w - 24.0 - 128.0, 16.0, 128.0, 32.0, "Delete", Some(0xE74D), Look::Danger, SHOT_DELETE);
            p.translate(0.0, 0.0);
        });
        // The stage: a raised frame, black inside, the picture fitted.
        let (x, y) = (STAGE_IN, TOP);
        let (sw, sh) = (w - 2.0 * STAGE_IN, h - TOP - 16.0);
        if sw < 40.0 || sh < 40.0 {
            return;
        }
        p.faded(e, 0.0, TOP - 8.0, w, h - TOP + 8.0, || {
            st.surface(p, x - STAGE_RIM, y - STAGE_RIM, sw + 2.0 * STAGE_RIM, sh + 2.0 * STAGE_RIM, st.radius.min(10.0), Depth::Raised);
            p.rrect(x, y, sw, sh, 2.0, Color(0.0, 0.0, 0.0, 1.0));
            match (&bmp, size) {
                (Some(b), Some((iw, ih))) => {
                    let (dw, dh) = fitted(sw, sh, iw, ih);
                    p.image(b, x + (sw - dw) / 2.0, y + (sh - dh) / 2.0, dw, dh, 1.0);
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
        // A VR one: which eye's view it is, small and faint in the corner of
        // the picture until the pointer's on it. A click shows the other's.
        if let (true, Some((iw, ih))) = (vr, size) {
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

    /// A picture has been read (or couldn't be): drawn next frame. One
    /// whose file has gone is left out, and the next one opens.
    pub(super) fn shot_loaded(&mut self) {
        let Some(v) = &mut self.shot else { return };
        v.bmp = None;
        let failed = matches!(*v.picture.lock().unwrap_or_else(|e| e.into_inner()), Some(None));
        let path = v.shot.path.clone();
        if failed && !path.exists() {
            let next = self.next_shot(&path);
            self.forget_files(&[path]);
            self.say("That screenshot's no longer there");
            self.go_on(next);
        }
    }
}
