//! Clips' Screenshots tab: the screenshots the screenshot key (and Share >
//! Save this frame) saved, as cards a game at a time, as the clips are. One
//! opens big, with Copy (the picture, to paste anywhere), Show in folder and
//! Delete; the arrows step through the others.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use super::super::{Kit, Look};
use super::{when, Card, Clips, CARD, LOADED, STAGE_IN, STAGE_RIM, TOP, WM_APP};
use crate::clips::Shot;
use crate::gfx::{Align, Color, Fonts, Painter};
use crate::theme::Depth;

pub(super) const TAB_SHOTS: u32 = 22;
const SHOT_COPY: u32 = 940;
const SHOT_SHOW: u32 = 941;
const SHOT_DELETE: u32 = 942;
const SHOT_PREV: u32 = 943;
const SHOT_NEXT: u32 = 944;

/// A screenshot's picture has been read.
pub(super) const SHOT_LOADED: u32 = WM_APP + 15;

/// Pixels (premultiplied BGRA) and size.
type Picture = (Vec<u32>, u32, u32);

/// A screenshot open big.
pub(super) struct ShotView {
    pub shot: Shot,
    /// Its picture, once read (on a thread), and as a bitmap (by the painter's generation).
    picture: Arc<Mutex<Option<Picture>>>,
    bmp: Option<(u32, ID2D1Bitmap)>,
}

impl Clips {
    /// The screenshots shown now (of the game picked), by place in `shots`.
    pub(super) fn shown_shots(&self) -> Vec<usize> {
        (0..self.shots.len()).filter(|&i| self.filter.as_ref().is_none_or(|g| &self.shots[i].game == g)).collect()
    }

    /// Screenshot `i`'s card.
    pub(super) fn shot_card(&self, i: usize) -> Card {
        let s = &self.shots[i];
        let mut line = when(s.modified);
        if self.filter.is_none() && !s.game.is_empty() {
            line = format!("{} \u{00B7} {line}", s.game);
        }
        Card {
            id: CARD + i as u32,
            thumb: s.path.clone(),
            title: s.name(),
            line: format!("{line} \u{00B7} {}", crate::appwin::size_text(s.bytes)),
            secs: None,
            recording: false,
            marks: 0,
            fav: false,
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
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = crate::clips::load_picture(&path);
            unsafe {
                let _ = PostMessageW(Some(HWND(hwnd as *mut _)), SHOT_LOADED, WPARAM(0), LPARAM(0));
            }
        });
        self.shot = Some(ShotView { shot, picture, bmp: None });
        self.anim.restart_scene();
    }

    pub(super) fn close_shot(&mut self) {
        self.shot = None;
        self.anim.born.clear();
        self.anim.restart_scene();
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
        let picture = self.shot.as_ref().and_then(|v| v.picture.lock().ok()?.clone());
        let Some((px, w, h)) = picture else {
            self.say("The picture isn't read yet");
            return;
        };
        if unsafe { crate::snip::copy_image(Some(self.hwnd), &px, w as i32, h as i32) } {
            self.say("Copied: paste it anywhere");
        } else {
            self.say("Couldn't copy the picture");
        }
    }

    fn delete_shot(&mut self) {
        let Some(path) = self.shot.as_ref().map(|v| v.shot.path.clone()) else { return };
        let name = self.shot.as_ref().map(|v| v.shot.name()).unwrap_or_default();
        // On to the next one (or back to the gallery, if it was the last).
        let shown = self.shown_shots();
        let at = shown.iter().position(|&i| self.shots[i].path == path);
        let next = at.and_then(|a| shown.get(a + 1).or(a.checked_sub(1).and_then(|b| shown.get(b))));
        let next = next.map(|&i| self.shots[i].clone());
        let hwnd = self.hwnd.0 as isize;
        crate::deskicons::delete_then(self.hwnd, &[path.to_string_lossy().into_owned()], false, move || unsafe {
            let _ = PostMessageW(Some(HWND(hwnd as *mut _)), LOADED, WPARAM(1), LPARAM(0));
        });
        self.say(format!("\u{201C}{name}\u{201D} moved to the Recycle Bin"));
        match next {
            Some(s) => self.open_shot(s),
            None => self.close_shot(),
        }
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
            _ => return false,
        }
        true
    }

    /// Keys while a screenshot is open: Esc back, the arrows through the
    /// others, Delete, Ctrl+C.
    pub(super) fn shot_key(&mut self, vk: u16) -> bool {
        let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
        match VIRTUAL_KEY(vk) {
            VK_ESCAPE | VK_BROWSER_BACK => self.close_shot(),
            VK_LEFT => self.step_shot(false),
            VK_RIGHT => self.step_shot(true),
            VK_DELETE => self.delete_shot(),
            VK_C if ctrl => self.copy_shot(),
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
        let size = pic.as_ref().map(|(_, w, h)| (*w, *h));
        if view.bmp.as_ref().is_none_or(|(g, _)| *g != gen) {
            if let Some((px, pw, ph)) = pic.as_ref() {
                let bytes = unsafe { std::slice::from_raw_parts(px.as_ptr() as *const u8, px.len() * 4) };
                view.bmp = p.bitmap(*pw, *ph, bytes).map(|b| (gen, b));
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
                    let k = (sw / iw as f32).min(sh / ih as f32).min(4.0);
                    let (dw, dh) = (iw as f32 * k, ih as f32 * k);
                    p.image(b, x + (sw - dw) / 2.0, y + (sh - dh) / 2.0, dw, dh, 1.0);
                }
                _ => {
                    let t = super::super::spin_time();
                    st.spinner(p, x + sw / 2.0, y + sh / 2.0, 14.0, t);
                }
            }
        });
        // The others, either side.
        let shown = self.shown_shots();
        if shown.len() > 1 {
            kit.round(p, f, x + 28.0, y + sh / 2.0, 18.0, 0xE76B, Look::Plain, SHOT_PREV);
            kit.round(p, f, x + sw - 28.0, y + sh / 2.0, 18.0, 0xE76C, Look::Plain, SHOT_NEXT);
        }
    }

    /// The picture has been read: drawn next frame.
    pub(super) fn shot_loaded(&mut self) {
        if let Some(v) = &mut self.shot {
            v.bmp = None;
        }
    }
}
