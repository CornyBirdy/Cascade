//! Going left and right with something open big: through everything the
//! gallery shows (both, or only clips or screenshots, of the game picked, or
//! the favourites), in its order. Each slides in
//! as the one before it leaves (see `crate::slide`). A clip comes as a still
//! of its first frame (`Coming`), and plays once it's in its place: its
//! player takes a moment to open, too long for each one passed on the way.
//!
//! In a clip being edited, or once its timeline's been clicked, the left and
//! right keys skip 5 seconds instead (Ctrl with them still goes on).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::shots::{read, Slot, PATIENCE};
use super::{Clips, PANEL, STAGE_GAP, STAGE_IN, TOP};
use crate::clips::{Clip, Item, Shot};
use crate::gfx::{Color, Painter};
use crate::slide::{after, Slide};

pub(super) const PREV: u32 = 943;
pub(super) const NEXT: u32 = 944;

/// The gap between two that slide by.
const BETWEEN: f32 = 24.0;
/// A clip's player isn't opened sooner than this: the arrow may be held.
const HELD: Duration = Duration::from_millis(150);
/// How long its first frame may take to be read before it opens without one.
const WAIT: Duration = Duration::from_millis(1000);
/// How long after the video's there what's under it is painted black again.
const COVERED: Duration = Duration::from_millis(200);
/// The room beside a clip's picture for an arrow.
pub(super) const SIDE: f32 = 52.0;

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
    /// It's been drawn in its place, all the way in.
    placed: bool,
    /// The one before it, on its way out.
    from: Pic,
    since: Instant,
}

/// Pixels taken off the screen: BGRA, and their size.
pub(super) type Still = (Vec<u32>, u32, u32);

impl Coming {
    pub(super) fn placed(&self) -> bool {
        self.placed
    }
}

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
                One::Clip(c) => self.edit(c),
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
        // (The slide's time starts here, not when something last moved.)
        self.anim.last = Instant::now();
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
                let since = Instant::now();
                self.coming = Some(Coming { picture, fit: None, ready: false, placed: false, from, since });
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
        let (w, h) = crate::appwin::client(self.hwnd);
        if self.shot.is_some() {
            self.left_on = self.shot_stage(w, h);
        } else if self.coming.as_ref().is_none_or(|c| c.ready && c.fit.is_some()) {
            self.left_on = self.clip_stage(w, h);
        }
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

    /// Reads the ones either side of the one open, and the one after that
    /// the way they're being gone through (and lets go of the rest).
    pub(super) fn read_ahead(&mut self) {
        let order = self.order();
        let at = self.open_path().and_then(|cur| order.iter().position(|&i| self.path_of(i) == cur));
        let Some(at) = at else {
            self.ahead.clear();
            return;
        };
        let then = if self.forward { Some(at + 2) } else { at.checked_sub(2) };
        let (back, on) = (at.checked_sub(1), Some(at + 1));
        // (The likeliest first.)
        let near: Vec<(PathBuf, bool)> = if self.forward { [on, back, then] } else { [back, on, then] }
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
        // What's read ahead waits for the clip to be playing: both at once
        // would hold it up (they're on the same disk).
        if self.ahead_due && self.coming.is_none() && self.player.is_some() && !self.opening() {
            self.ahead_due = false;
            self.read_ahead();
        }
        if self.covered.is_some_and(|t| t.elapsed() >= COVERED) {
            self.covered = None;
            self.whole = true;
            return true;
        }
        let Some(c) = &mut self.coming else { return false };
        if self.player.is_some() {
            if self.opening() {
                return false;
            }
        } else {
            let since = c.since.elapsed();
            // (A frame that takes long to read isn't waited for.)
            let late = !c.ready && since > WAIT;
            if since < HELD || !(late || c.ready && self.anim.slide.landed()) {
                return false;
            }
            // Opening a player holds the window up for a moment: the picture's
            // drawn where it ends up first, not stopped a little short of it.
            if !std::mem::replace(&mut c.placed, true) {
                self.anim.slide.rest();
                return true;
            }
            self.load(0.0);
            if self.player.is_some() {
                return true;
            }
        }
        self.coming = None;
        self.covered = Some(Instant::now());
        self.place();
        true
    }

    /// The clip's stage in a window `w` by `h` (x, y, w, h): over its panel,
    /// beside what's at the right.
    fn clip_stage(&self, w: f32, h: f32) -> (f32, f32, f32, f32) {
        (STAGE_IN, TOP, w - 2.0 * STAGE_IN - self.share_w(), h - self.panel_h() - STAGE_GAP - TOP)
    }

    /// How much of the stage a clip's picture leaves free at each side, for
    /// the arrows: nothing can be drawn over a video.
    pub(super) fn side_room(&self) -> f32 {
        let watching = !self.solo && self.tl.is_none() && !self.editing && self.anim.edit.settled();
        if watching { SIDE } else { 0.0 }
    }

    /// How far down the arrows are in a window `h` high: the same beside a
    /// clip and on a screenshot (whose stage is taller), so that one after
    /// another can be clicked through.
    pub(super) fn arrows_y(h: f32) -> f32 {
        let (clip, shot) = (h - PANEL - STAGE_GAP - TOP, h - 16.0 - TOP);
        TOP + (clip + shot) / 4.0
    }

    /// The clip on its way, on the stage of a window `w` by `h`.
    pub(super) fn draw_coming(&mut self, p: &Painter, w: f32, h: f32) {
        if self.coming.is_none() {
            return;
        }
        let left = self.left_pic(p);
        let (area, side) = (self.clip_stage(w, h), self.side_room());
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
                let by = ((area.2 - 2.0 * side).max(1.0) / pw as f32).min(area.3 / ph as f32) * k;
                let size = ((pw as f32 * by).round().max(1.0), (ph as f32 * by).round().max(1.0));
                let fit = p.snapshot(size.0 as u32, size.1 as u32, |p| p.image(&whole, 0.0, 0.0, size.0 / k, size.1 / k, 1.0));
                fit.map(|b| (gen, b))
            });
        }
        slide_by(p, &self.anim.slide, (self.left_on, area), &c.from, &c.fit);
        if !c.ready && c.since.elapsed() > PATIENCE {
            let (x, y) = (area.0 + area.2 / 2.0, area.1 + area.3 / 2.0);
            p.circle(x, y, 28.0, Color(0.0, 0.0, 0.0, 0.6));
            super::super::style().spinner(p, x, y, 14.0, super::super::spin_time());
        }
    }
}

/// A stage in the window: x, y, w, h.
pub(super) type Stage = (f32, f32, f32, f32);

/// `old` giving way to `new`, each on its own stage (a clip's is lower than
/// a screenshot's, and the one leaving doesn't change size as it goes).
pub(super) fn slide_by(p: &Painter, slide: &Slide, (from, to): (Stage, Stage), old: &Pic, new: &Pic) {
    let (a, b) = slide.places();
    let (x, y) = (from.0.min(to.0), from.1.min(to.1));
    p.clip(x, y, (from.0 + from.2).max(to.0 + to.2) - x, (from.1 + from.3).max(to.1 + to.3) - y);
    for (one, at, (x, y, w, h)) in [(old, a, from), (new, b, to)] {
        let Some((_, b)) = one.as_ref().filter(|(g, _)| *g == p.generation() && at.abs() < 1.0) else { continue };
        let (k, size) = (p.scale(), unsafe { b.GetPixelSize() });
        let (bw, bh) = (size.width as f32 / k, size.height as f32 / k);
        // (Made to fit if the window's been made smaller since.)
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

    /// Two clips between two screenshots: the right arrow comes to each
    /// (sliding in, then playing) and goes on from it, and one's deleted on
    /// the way back and undone. With only screenshots in the gallery they're
    /// passed over. In one opened from the gallery the arrow goes on too, but
    /// for when its timeline was clicked.
    #[test]
    fn the_arrows_go_through_clips_too() {
        let _alone = super::super::playback::tests::alone();
        let root = std::env::temp_dir().join(format!("cascade-step-{}", std::process::id()));
        let (shots, clips) = (root.join("Screenshots").join("Test"), root.join("Test"));
        std::fs::create_dir_all(&shots).unwrap();
        std::fs::create_dir_all(&clips).unwrap();
        com();
        let paths = [shots.join("red.png"), clips.join("clip.mp4"), clips.join("other.mp4"), shots.join("blue.png")];
        for (n, c) in [(0, 0xFFC0_2020u32), (3, 0xFF20_20C0)] {
            assert!(unsafe { crate::snip::save_image(&paths[n], &vec![c; 1600 * 900], 1600, 900) });
        }
        // One clip's all light grey, and the other, of a height that's
        // decoded with a few lines more, all a darker one.
        let light = |_: u32, _: u32, i: u32| if i < 1280 * 720 { 200 } else { 128 };
        let made = unsafe { crate::clips::tests::movie_of("step", (1280, 720), 30, 8, 1, light) };
        std::fs::rename(&made, &paths[1]).unwrap();
        let dark = |_: u32, _: u32, i: u32| if i < 1920 * 1080 { 110 } else { 128 };
        let made = unsafe { crate::clips::tests::movie_of("step-other", (1920, 1080), 10, 5, 1, dark) };
        let (_, w, h) = crate::clips::frame_at(&made, 0.0).unwrap();
        assert_eq!((w, h), (1920, 1080));
        std::fs::rename(&made, &paths[2]).unwrap();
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
        // Which one's there, by its colour.
        let which = |c: u32| {
            let (r, g, b) = ((c >> 16) & 0xFF, (c >> 8) & 0xFF, c & 0xFF);
            match () {
                _ if r > 150 && g < 80 && b < 80 => Some(0),
                _ if r > 150 && g > 150 && b > 150 => Some(1),
                _ if b > 150 && r < 80 && g < 80 => Some(3),
                _ if (70..140).contains(&r) && r.abs_diff(g) < 12 && r.abs_diff(b) < 12 => Some(2),
                _ => None,
            }
        };
        // Along the stage a little over the middle, and the one in its middle.
        let across = || {
            let (px, w, h) = grab(hwnd);
            px[((h * 2 / 5) * w) as usize..][..w as usize].iter().map(|&c| which(c)).collect::<Vec<_>>()
        };
        let on_stage = || {
            let a = across();
            a[a.len() / 2]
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
                if on_stage() == Some(n) && video() == (n == 1 || n == 2) {
                    return true;
                }
                wait(100);
            }
            false
        };
        let opened = until(0);
        key(hwnd, VK_RIGHT);
        let clip = until(1);
        // From one clip to the other, each is seen on its way, and the still
        // stops just where the video then is. (Where the new one begins: a
        // few in a row, or the panel's edge would do.)
        let starts = |a: &[Option<usize>]| a.windows(20).position(|w| w.iter().all(|&c| c == Some(2)));
        key(hwnd, VK_RIGHT);
        let (mut both, mut still) = (0, None);
        for _ in 0..400 {
            let (there, a) = (video(), across());
            let old = a.windows(20).any(|w| w.iter().all(|&c| c == Some(1)));
            both += (old && starts(&a).is_some()) as u32;
            if there && video() && a[a.len() / 2] == Some(2) {
                break;
            }
            still = starts(&a).or(still);
            wait(5);
        }
        let other = until(2);
        wait(400);
        let place = starts(&across());
        key(hwnd, VK_RIGHT);
        let past = until(3);
        key(hwnd, VK_LEFT);
        let back = until(2);
        // Going left: deleted, it gives way to the other clip.
        key(hwnd, VK_DELETE);
        let on = until(1);
        for _ in 0..50 {
            if !paths[2].exists() {
                break;
            }
            wait(100);
        }
        let gone = !paths[2].exists();
        unsafe {
            let undo = WPARAM(super::super::shots::UNDO as usize);
            let _ = PostMessageW(Some(hwnd), super::super::tests::PRESS, undo, LPARAM(0));
        }
        let undone = until(2) && paths[2].exists();
        // Held down, it stops at the last one.
        for _ in 0..6 {
            key(hwnd, VK_RIGHT);
        }
        let last = until(3);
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
        let only = first && until(3);
        // (As it was: it's kept in the settings.)
        key(hwnd, VK_ESCAPE);
        wait(700);
        press(super::super::VIEW);
        // Opened from the gallery: its timeline's clicked (near its start),
        // so the arrow moves along it; then beside its name, so it goes on.
        press(super::super::CARD + 1);
        let opened_clip = until(1);
        wait(500);
        let click = |x: f32, y: f32| unsafe {
            let k = crate::appwin::scale(hwnd);
            let at = LPARAM((((y * k) as isize) << 16) | (x * k) as isize);
            let _ = PostMessageW(Some(hwnd), WM_LBUTTONDOWN, WPARAM(1), at);
            let _ = PostMessageW(Some(hwnd), WM_LBUTTONUP, WPARAM(0), at);
            wait(300);
        };
        let (_, h) = crate::appwin::client(hwnd);
        click(150.0, h - PANEL + 39.0);
        key(hwnd, VK_RIGHT);
        wait(300);
        unsafe {
            let _ = PostMessageW(Some(hwnd), super::super::tests::WHERE, WPARAM(0), LPARAM(0));
        }
        wait(700);
        let skipped = f64::from_bits(super::super::tests::AT.load(std::sync::atomic::Ordering::Acquire));
        let stays = until(1);
        click(250.0, 12.0);
        key(hwnd, VK_RIGHT);
        let goes = until(2);
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        wait(1000);
        let _ = std::fs::remove_dir_all(&root);
        assert!(opened && clip && other && past, "opened {opened}, clip {clip}, other {other}, past {past}");
        assert!(both > 0, "the clips didn't slide");
        let apart = still.zip(place).map(|(a, b)| a.abs_diff(b));
        assert!(apart.is_some_and(|a| a <= 2), "the still was at {still:?}, the video at {place:?}");
        assert!(back, "it didn't go back");
        assert!(on && gone && undone && last, "on {on}, gone {gone}, undone {undone}, last {last}");
        assert!(opened_clip && stays && goes, "from the gallery {opened_clip}, stays {stays}, goes {goes}");
        assert!(skipped > 4.9, "the arrow didn't move along the timeline: at {skipped}");
        assert!(only, "a clip came with only screenshots shown (the first there: {first})");
    }
}
