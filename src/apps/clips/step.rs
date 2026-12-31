//! Going left and right with something open big: through everything the
//! gallery shows (both, or only clips or screenshots, of the game picked, or
//! the favourites), in its order. Each slides in
//! as the one before it leaves (see `crate::slide`). A clip comes as a still
//! of its first frame (`Coming`), and plays once it's in its place: its
//! player takes a moment to open, too long for each one passed on the way.
//!
//! In a clip the arrows skip 5 seconds, unless it was come to this way: then
//! they go on to the next (as Ctrl with them always does).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::shots::{read, Slot, PATIENCE};
use super::{Clips, STAGE_GAP, STAGE_IN, TOP};
use crate::clips::{Clip, Item, Shot};
use crate::gfx::Painter;
use crate::slide::{after, Slide};

pub(super) const PREV: u32 = 943;
pub(super) const NEXT: u32 = 944;

/// The gap between two that slide by.
const BETWEEN: f32 = 24.0;
/// A clip's player isn't opened sooner than this: the arrow may be held.
const HELD: Duration = Duration::from_millis(150);

/// A picture on its way out or in, by the painter's generation.
pub(super) type Pic = Option<(u32, ID2D1Bitmap)>;

/// One of the gallery's, to be opened big.
#[derive(Clone)]
pub(super) enum One {
    Clip(Clip),
    Shot(Shot),
}

/// A clip that was stepped to, until its video's on the screen.
pub(super) struct Coming {
    /// Its first frame, read on a thread, and that at the size it's shown.
    picture: Slot,
    fit: Pic,
    /// The frame's been read, or couldn't be.
    ready: bool,
    /// The one before it, on its way out.
    from: Pic,
    since: Instant,
}

/// Pixels taken off the screen: BGRA, and their size.
pub(super) type Still = (Vec<u32>, u32, u32);

impl Clips {
    /// The one that's open big, a clip or a screenshot.
    fn open_path(&self) -> Option<&Path> {
        match (&self.shot, &self.open) {
            (Some(v), _) => Some(&v.shot.path),
            (_, Some(c)) => Some(&c.path),
            _ => None,
        }
    }

    /// Whether item `i` is one of those gone through: what the gallery shows
    /// (`cards`), and the one that's open even if it's just been unstarred.
    fn among(&self, i: Item) -> bool {
        self.filter.as_ref().is_none_or(|g| self.game_of(i) == g)
            && (!self.favs_only
                || matches!(i, Item::Clip(c) if self.clips[c].side.favorite)
                || self.open_path() == Some(self.path_of(i)))
    }

    /// Those gone through, in the order their cards are in.
    fn order(&self) -> Vec<Item> {
        let mut items = self.items(self.view);
        items.retain(|&i| self.among(i));
        self.sort_items(&mut items);
        self.groups(items).into_iter().flat_map(|g| g.items).collect()
    }

    fn one(&self, i: Item) -> One {
        match i {
            Item::Clip(i) => One::Clip(self.clips[i].clone()),
            Item::Shot(i) => One::Shot(self.shots[i].clone()),
        }
    }

    /// Whether left and right go anywhere: something's open big (not being
    /// edited, nor the Timeline tab), and there are others.
    pub(super) fn steps(&self) -> bool {
        if self.solo || self.editing || self.tl.is_some() || self.open_path().is_none() {
            return false;
        }
        self.items(self.view).into_iter().filter(|&i| self.among(i)).nth(1).is_some()
    }

    /// The next one (or the last).
    pub(super) fn step(&mut self, forward: bool) {
        if !self.steps() {
            return;
        }
        let order = self.order();
        let Some(at) = self.open_path().and_then(|cur| order.iter().position(|&i| self.path_of(i) == cur)) else {
            return;
        };
        let to = if forward { at + 1 } else { at.wrapping_sub(1) };
        if let Some(&i) = order.get(to) {
            self.go_to(self.one(i), forward);
        }
    }

    /// The one to go on to when the one that's open is deleted: the next the
    /// way they were being gone through, or at that end the one behind it.
    /// With it, whether it comes from the right.
    pub(super) fn after_open(&self) -> Option<(One, bool)> {
        let order = self.order();
        let cur = self.open_path()?;
        let at = order.iter().position(|&i| self.path_of(i) == cur)?;
        let (n, forward) = after(at, order.len(), self.forward)?;
        Some((self.one(order[n]), forward))
    }

    /// The open one's gone: on to `next`, or back to the gallery.
    pub(super) fn go_on(&mut self, next: Option<(One, bool)>) {
        match next {
            Some((one, forward)) => {
                // (Turning back at the end doesn't change the way they're gone through.)
                let way = self.forward;
                self.go_to(one, forward);
                self.forward = way;
            }
            None if self.shot.is_some() => self.close_shot(),
            None => self.close_editor(),
        }
    }

    /// The one at `path`, deleted from here, is back: it opens again, from
    /// the side it's on.
    pub(super) fn go_back_to(&mut self, path: &Path) {
        let order = self.order();
        let place = |p: &Path| order.iter().position(|&i| self.path_of(i) == p);
        let Some(at) = place(path) else { return };
        let one = self.one(order[at]);
        let Some(cur) = self.open_path().map(Path::to_path_buf) else {
            match one {
                One::Clip(c) => {
                    self.edit(c);
                    self.stepping = true;
                }
                One::Shot(s) => self.open_shot(s),
            }
            return;
        };
        if cur == path {
            return;
        }
        let forward = Some(at) > place(&cur);
        self.go_on(Some((one, forward)));
    }

    /// On to `one` from what's open: it slides in from the right (`forward`)
    /// or the left, once it's read.
    pub(super) fn go_to(&mut self, one: One, forward: bool) {
        self.forward = forward;
        let was_clip = self.open.is_some();
        let mut from = self.leaving(forward);
        if was_clip {
            self.leave_clip();
        }
        self.anim.near.reset();
        if !self.anim.motion || (from.is_none() && self.left_still.is_none()) {
            (from, self.left_still) = (None, None);
            self.anim.slide.rest();
        }
        match one {
            One::Shot(s) => {
                self.show_shot(s, from);
                self.place();
            }
            One::Clip(c) => {
                let picture = self.taken(&c.path, true);
                self.open_clip(c);
                self.stepping = true;
                self.coming = Some(Coming { picture, fit: None, ready: false, from, since: Instant::now() });
                self.place();
                self.clip_read();
            }
        }
        // Only what's new comes in: a clip's panel, after a screenshot.
        self.anim.still_head = true;
        if was_clip || self.shot.is_some() {
            self.anim.scene.snap(1.0);
        }
    }

    /// Takes away what's open, for another to slide in: its picture. (A
    /// playing clip's is taken off the screen, into `left_still`.)
    fn leaving(&mut self, forward: bool) -> Pic {
        if let Some(v) = self.shot.take() {
            let (path, picture, pic, shown) = v.leave();
            self.anim.slide.leave(forward, shown);
            self.ahead.push((path, picture));
            return pic;
        }
        if let Some(c) = self.coming.take() {
            // The one leaving: this one, if it was ever seen.
            let shown = c.ready && c.fit.is_some();
            self.anim.slide.leave(forward, shown);
            if let Some(open) = &self.open {
                self.ahead.push((open.path.clone(), c.picture));
            }
            return if shown { c.fit } else { c.from };
        }
        // (One that's been let go of, to be deleted, was taken before that.)
        if self.player.is_some() {
            self.left_still = self.still();
        }
        self.anim.slide.leave(forward, true);
        None
    }

    /// What the video shows now.
    pub(super) fn still(&self) -> Option<Still> {
        if !self.anim.motion || self.coming.is_some() || self.player.as_ref().is_none_or(|v| !v.shown()) {
            return None;
        }
        unsafe {
            let mut r = RECT::default();
            GetWindowRect(self.video, &mut r).ok()?;
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            if w < 2 || h < 2 {
                return None;
            }
            let screen = GetDC(None);
            let dc = CreateCompatibleDC(Some(screen));
            let made = crate::snip::dib(w, h).map(|(bitmap, px)| {
                let old = SelectObject(dc, bitmap.into());
                let _ = BitBlt(dc, 0, 0, w, h, Some(screen), r.left, r.top, SRCCOPY);
                let _ = GdiFlush();
                let out = px.iter().map(|p| p | 0xFF00_0000).collect();
                SelectObject(dc, old);
                let _ = DeleteObject(bitmap.into());
                (out, w as u32, h as u32)
            });
            let _ = DeleteDC(dc);
            ReleaseDC(None, screen);
            made
        }
    }

    /// `left_still` as the painter has it.
    pub(super) fn left_pic(&mut self, p: &Painter) -> Pic {
        let (px, w, h) = self.left_still.take()?;
        let bytes = unsafe { std::slice::from_raw_parts(px.as_ptr() as *const u8, px.len() * 4) };
        p.bitmap(w, h, bytes).map(|b| (p.generation(), b))
    }

    /// The picture at `path` (a clip's first frame): read ahead already, or read now.
    pub(super) fn taken(&mut self, path: &Path, clip: bool) -> Slot {
        match self.ahead.iter().position(|a| a.0 == path) {
            Some(n) => self.ahead.swap_remove(n).1,
            None => read(path.to_path_buf(), clip, self.hwnd.0 as isize),
        }
    }

    /// Reads the ones either side of the one open (and lets go of the rest).
    pub(super) fn read_ahead(&mut self) {
        let order = self.order();
        let at = self.open_path().and_then(|cur| order.iter().position(|&i| self.path_of(i) == cur));
        let Some(at) = at else {
            self.ahead.clear();
            return;
        };
        let near: Vec<(PathBuf, bool)> = [at.checked_sub(1), Some(at + 1)]
            .into_iter()
            .flatten()
            .filter_map(|n| order.get(n))
            .map(|&i| (self.path_of(i).clone(), matches!(i, Item::Clip(_))))
            .collect();
        self.ahead.retain(|a| near.iter().any(|n| n.0 == a.0));
        for (path, clip) in near {
            if !self.ahead.iter().any(|a| a.0 == path) {
                let slot = read(path.clone(), clip, self.hwnd.0 as isize);
                self.ahead.push((path, slot));
            }
        }
    }

    /// The first frame of the clip on its way may have been read: it slides in.
    pub(super) fn clip_read(&mut self) {
        let Some(c) = self.coming.as_mut().filter(|c| !c.ready) else { return };
        c.ready = c.picture.lock().unwrap_or_else(|e| e.into_inner()).is_some();
        if c.ready {
            self.anim.slide.start();
        }
    }

    /// The clip on its way plays once it's in its place, and its picture
    /// goes once the video's there. True if there's something new to draw.
    pub(super) fn step_tick(&mut self) -> bool {
        let Some(c) = &self.coming else { return false };
        if self.player.is_some() {
            if self.opening() {
                return false;
            }
        } else {
            let since = c.since.elapsed();
            // (A frame that takes long to read isn't waited for.)
            let late = !c.ready && since > PATIENCE;
            if since < HELD || !(late || c.ready && self.anim.slide.done()) {
                return false;
            }
            if late {
                self.anim.slide.rest();
            }
            self.load(0.0);
            self.read_ahead();
            if self.player.is_some() {
                return true;
            }
        }
        self.coming = None;
        self.place();
        true
    }

    /// The clip on its way, on the stage of a window `w` by `h`.
    pub(super) fn draw_coming(&mut self, p: &Painter, w: f32, h: f32) {
        if self.coming.is_none() {
            return;
        }
        let left = self.left_pic(p);
        let area = (STAGE_IN, TOP, w - 2.0 * STAGE_IN - self.share_w(), h - self.panel_h() - STAGE_GAP - TOP);
        let (gen, k) = (p.generation(), p.scale());
        let Some(c) = self.coming.as_mut().filter(|_| area.2 >= 40.0 && area.3 >= 40.0) else { return };
        c.from = left.or(c.from.take()).filter(|_| !self.anim.slide.done());
        if c.fit.as_ref().is_none_or(|f| f.0 != gen) {
            let picture = c.picture.lock().unwrap_or_else(|e| e.into_inner());
            c.fit = picture.as_ref().and_then(Option::as_ref).and_then(|pic| {
                let (px, pw, ph) = pic.seen(self.eye);
                let bytes = unsafe { std::slice::from_raw_parts(px.as_ptr() as *const u8, px.len() * 4) };
                let whole = p.bitmap(pw, ph, bytes)?;
                // As big as the video will be.
                let by = (area.2 / pw as f32).min(area.3 / ph as f32) * k;
                let size = ((pw as f32 * by).round().max(1.0), (ph as f32 * by).round().max(1.0));
                let fit = p.snapshot(size.0 as u32, size.1 as u32, |p| p.image(&whole, 0.0, 0.0, size.0 / k, size.1 / k, 1.0));
                fit.map(|b| (gen, b))
            });
        }
        slide_by(p, &self.anim.slide, area, &c.from, &c.fit);
    }
}

/// `old` giving way to `new` on the stage (x, y, w, h).
pub(super) fn slide_by(p: &Painter, slide: &Slide, (x, y, w, h): (f32, f32, f32, f32), old: &Pic, new: &Pic) {
    let (a, b) = slide.places();
    p.clip(x, y, w, h);
    for (one, at) in [(old, a), (new, b)] {
        let Some((_, b)) = one.as_ref().filter(|(g, _)| *g == p.generation() && at.abs() < 1.0) else { continue };
        let (k, size) = (p.scale(), unsafe { b.GetPixelSize() });
        let (bw, bh) = (size.width as f32 / k, size.height as f32 / k);
        // (A clip's stage is lower than a screenshot's: one from there is made to fit.)
        let by = (w / bw).min(h / bh);
        let mid = x + w / 2.0 + at * (w + BETWEEN);
        if by < 0.995 {
            p.image(b, mid - bw * by / 2.0, y + (h - bh * by) / 2.0, bw * by, bh * by, 1.0);
        } else {
            p.image_px(b, mid - bw / 2.0, y + (h - bh) / 2.0, 1.0);
        }
    }
    p.unclip();
}

#[cfg(test)]
mod tests {
    use super::super::super::tests_window::*;
    use super::*;
    use windows::core::w;
    use windows::Win32::UI::Input::KeyboardAndMouse::*;

    /// A clip between two screenshots: the right arrow comes to it (playing)
    /// and goes on from it, and it's deleted on the way back and undone.
    /// With only screenshots in the gallery it's passed over.
    #[test]
    fn the_arrows_go_through_clips_too() {
        let _alone = super::super::playback::tests::alone();
        let root = std::env::temp_dir().join(format!("cascade-step-{}", std::process::id()));
        let (shots, clips) = (root.join("Screenshots").join("Test"), root.join("Test"));
        std::fs::create_dir_all(&shots).unwrap();
        std::fs::create_dir_all(&clips).unwrap();
        com();
        let paths = [shots.join("red.png"), clips.join("clip.mp4"), shots.join("blue.png")];
        for (n, c) in [(0, 0xFFC0_2020u32), (2, 0xFF20_20C0)] {
            assert!(unsafe { crate::snip::save_image(&paths[n], &vec![c; 1600 * 900], 1600, 900) });
        }
        // The clip's all light grey.
        let light = |_: u32, _: u32, i: u32| if i < 1280 * 720 { 200 } else { 128 };
        let made = unsafe { crate::clips::tests::movie_of("step", (1280, 720), 30, 8, 1, light) };
        std::fs::rename(&made, &paths[1]).unwrap();
        for (n, p) in paths.iter().enumerate() {
            let at = std::time::SystemTime::now() - Duration::from_secs(3600 * (n as u64 + 1));
            std::fs::OpenOptions::new().write(true).open(p).unwrap().set_modified(at).unwrap();
        }
        let (folder, open) = (root.clone(), paths[0].clone());
        std::thread::spawn(move || {
            super::super::super::run(w!("CascadeStepTest"), "Step test", "Cascade.StepTest", 1180, 780, |ctx| {
                let mut app = Clips::new(ctx, &Default::default(), folder, false);
                app.anim.motion = true;
                app.refresh_now();
                app.open_shot(Shot::of(&open).unwrap());
                Box::new(app)
            });
        });
        let hwnd = window(w!("CascadeStepTest"));
        let wait = |ms| std::thread::sleep(Duration::from_millis(ms));
        // Which one's on the stage: its colour a little over the middle.
        let on_stage = || {
            let (px, w, h) = grab(hwnd);
            let c = px[((h * 2 / 5) * w + w / 2) as usize];
            let (r, g, b) = ((c >> 16) & 0xFF, (c >> 8) & 0xFF, c & 0xFF);
            match () {
                _ if r > 150 && g < 80 && b < 80 => Some(0),
                _ if r > 150 && g > 150 && b > 150 => Some(1),
                _ if b > 150 && r < 80 && g < 80 => Some(2),
                _ => None,
            }
        };
        // The video's own window is there (it's playing, not only its still).
        let video = || unsafe {
            let (mut at, mut seen) = (None, false);
            while let Ok(c) = FindWindowExW(Some(hwnd), at, w!("CascadeClipVideo"), windows::core::PCWSTR::null()) {
                seen |= IsWindowVisible(c).as_bool();
                at = Some(c);
            }
            seen
        };
        let until = |n: usize| {
            for _ in 0..100 {
                if on_stage() == Some(n) && video() == (n == 1) {
                    return true;
                }
                wait(100);
            }
            false
        };
        let opened = until(0);
        key(hwnd, VK_RIGHT);
        let clip = until(1);
        key(hwnd, VK_RIGHT);
        let past = until(2);
        key(hwnd, VK_LEFT);
        let back = until(1);
        // Going left: deleted, it gives way to the red one.
        key(hwnd, VK_DELETE);
        let on = until(0);
        for _ in 0..50 {
            if !paths[1].exists() {
                break;
            }
            wait(100);
        }
        let gone = !paths[1].exists();
        unsafe {
            let undo = WPARAM(super::super::shots::UNDO as usize);
            let _ = PostMessageW(Some(hwnd), super::super::tests::PRESS, undo, LPARAM(0));
        }
        let undone = until(1) && paths[1].exists();
        // Held down, it stops at the last one.
        for _ in 0..6 {
            key(hwnd, VK_RIGHT);
        }
        let last = until(2);
        // The gallery showing only screenshots: only they're gone through.
        let press = |id: u32| unsafe {
            let _ = PostMessageW(Some(hwnd), super::super::tests::PRESS, WPARAM(id as usize), LPARAM(0));
            wait(700);
        };
        key(hwnd, VK_ESCAPE);
        wait(700);
        press(super::super::VIEW + 2);
        press(super::super::CARD);
        let first = until(0);
        key(hwnd, VK_RIGHT);
        let only = first && until(2);
        // (As it was: it's kept in the settings.)
        key(hwnd, VK_ESCAPE);
        wait(700);
        press(super::super::VIEW);
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        wait(1000);
        let _ = std::fs::remove_dir_all(&root);
        assert!(opened && clip && past && back, "opened {opened}, clip {clip}, past {past}, back {back}");
        assert!(on && gone && undone && last, "on {on}, gone {gone}, undone {undone}, last {last}");
        assert!(only, "a clip came with only screenshots shown (the first there: {first})");
    }
}
