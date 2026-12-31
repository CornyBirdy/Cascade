//! Looking closer at what's open big, a screenshot or a clip: the wheel (or
//! Ctrl with + and -) goes in and out round the pointer, a drag moves it
//! about, and a double-click, Ctrl+0 or the header's percentage shows all of
//! it again. It's only how it's looked at: what's saved stays as it was.
//!
//! A screenshot's picture is drawn bigger on its stage. A clip's window
//! keeps its size, and the player's told which part of the video to show.

use std::time::{Duration, Instant};

use super::*;

/// How much one notch of the wheel zooms by.
const NOTCH: f32 = 1.25;
/// The closest: a pixel of the picture this many on the screen (and at
/// least this many times the size that fits, whatever that is).
const PIXELS: f32 = 8.0;
const LEAST: f32 = 4.0;
/// The springs work in this many units to the picture's width, so they come
/// to rest within a small part of a pixel.
const UNIT: f32 = 2000.0;
/// A press that moves less than this is a click.
const SLOP: f32 = 4.0;

/// Back to all of it (the header's percentage).
pub(super) const FIT: u32 = 946;
/// Something done with the mouse on the video (wparam: the message, lparam: where in it).
pub(super) const VIDEO_MOUSE: u32 = WM_APP + 21;

/// Where the picture's shown: its stage in the window (x, y, w, h), how big
/// it is when all of it shows, and how many times that it may go to.
#[derive(Clone, Copy)]
pub(super) struct Frame {
    pub stage: (f32, f32, f32, f32),
    pub fit: (f32, f32),
    pub most: f32,
    /// How big a pixel of it is on the screen when it fits.
    pixel: f32,
}

impl Frame {
    pub fn new(stage: (f32, f32, f32, f32), fit: (f32, f32), pixel: f32) -> Frame {
        Frame { stage, fit, most: (PIXELS / pixel.max(0.001)).max(LEAST), pixel }
    }

    /// A place in the window, from the stage's middle, in picture widths and heights.
    fn off_middle(&self, x: f32, y: f32) -> (f32, f32) {
        let (sx, sy, sw, sh) = self.stage;
        ((x - sx - sw / 2.0) / self.fit.0, (y - sy - sh / 2.0) / self.fit.1)
    }
}

/// How many times the size that fits, and where the picture's middle is from
/// the stage's (in picture widths and heights at that size).
#[derive(Clone, Copy, PartialEq, Debug)]
struct View {
    by: f32,
    x: f32,
    y: f32,
}

const ALL: View = View { by: 1.0, x: 0.0, y: 0.0 };

impl View {
    /// Kept so that the picture covers the stage, or stands in its middle.
    fn kept(self, f: &Frame) -> View {
        let far = |by: f32, stage: f32, fit: f32| ((by - stage / fit) / 2.0).max(0.0);
        let (fx, fy) = (far(self.by, f.stage.2, f.fit.0), far(self.by, f.stage.3, f.fit.1));
        View { by: self.by, x: self.x.clamp(-fx, fx), y: self.y.clamp(-fy, fy) }
    }
}

/// The button went down on the picture.
struct Grab {
    at: (f32, f32),
    from: View,
    moved: bool,
}

pub(super) struct Zoom {
    /// `View`'s three, each on the same spring: whatever changes under way,
    /// what's under the pointer stays there.
    by: Spring,
    x: Spring,
    y: Spring,
    grab: Option<Grab>,
    /// The last click, for a double one.
    clicked: Option<(Instant, f32, f32)>,
}

impl Default for Zoom {
    fn default() -> Self {
        let s = |v: f32| Spring::new(v * UNIT, 520.0, 45.0).pixels();
        Zoom { by: s(ALL.by), x: s(ALL.x), y: s(ALL.y), grab: None, clicked: None }
    }
}

impl Zoom {
    fn now(&self) -> View {
        View { by: self.by.value / UNIT, x: self.x.value / UNIT, y: self.y.value / UNIT }
    }

    fn target(&self) -> View {
        View { by: self.by.target / UNIT, x: self.x.target / UNIT, y: self.y.target / UNIT }
    }

    fn go(&mut self, v: View, glide: bool) {
        for (s, to) in [(&mut self.by, v.by), (&mut self.x, v.x), (&mut self.y, v.y)] {
            aim(s, to * UNIT, glide);
        }
    }

    pub fn step(&mut self, dt: f32) {
        for s in [&mut self.by, &mut self.x, &mut self.y] {
            s.step(dt);
        }
    }

    pub fn moving(&self) -> bool {
        [&self.by, &self.x, &self.y].iter().any(|s| !s.settled())
    }

    /// All of it shows, and nothing's on the way to anything else.
    pub fn off(&self) -> bool {
        !self.moving() && self.now() == ALL
    }

    /// Closer than all of it, or about to be.
    pub fn on(&self) -> bool {
        self.target().by > 1.0
    }

    /// Another picture: all of it, at once.
    pub fn reset(&mut self) {
        *self = Zoom::default();
    }

    pub fn fit(&mut self, glide: bool) {
        self.go(ALL, glide);
    }

    /// `factor` closer (or further off, under 1) round (x, y) in the window.
    pub fn closer(&mut self, factor: f32, x: f32, y: f32, f: &Frame, glide: bool) {
        let was = self.target();
        let by = (was.by * factor).clamp(1.0, f.most);
        let (px, py) = f.off_middle(x, y);
        let k = by / was.by;
        self.go(View { by, x: px - (px - was.x) * k, y: py - (py - was.y) * k }.kept(f), glide);
        // (Nearly all of it is all of it.)
        if by < 1.01 {
            self.go(ALL, glide);
        }
    }

    pub fn wheel(&mut self, delta: i32, x: f32, y: f32, f: &Frame, glide: bool) {
        self.closer(NOTCH.powf(delta as f32 / 120.0), x, y, f, glide);
    }

    /// The button went down on it at (x, y).
    pub fn press(&mut self, x: f32, y: f32) {
        self.grab = Some(Grab { at: (x, y), from: self.now(), moved: false });
    }

    /// Dragged to (x, y). True if the picture went along.
    pub fn drag(&mut self, x: f32, y: f32, f: &Frame) -> bool {
        let on = self.on();
        let Some(g) = &mut self.grab else { return false };
        let (dx, dy) = (x - g.at.0, y - g.at.1);
        if !on || (!g.moved && dx.hypot(dy) < SLOP) {
            return false;
        }
        g.moved = true;
        let to = View { by: g.from.by, x: g.from.x + dx / f.fit.0, y: g.from.y + dy / f.fit.1 };
        self.go(to.kept(f), false);
        true
    }

    pub fn dragging(&self) -> bool {
        self.grab.as_ref().is_some_and(|g| g.moved)
    }

    /// Let go. True if it was a click rather than a drag.
    pub fn release(&mut self) -> bool {
        self.grab.take().is_some_and(|g| !g.moved)
    }

    /// A click at (x, y): whether it's the second of a double one.
    pub fn double(&mut self, x: f32, y: f32) -> bool {
        let within = Duration::from_millis(unsafe { GetDoubleClickTime() } as u64);
        let near = |(t, cx, cy): (Instant, f32, f32)| t.elapsed() < within && (x - cx).hypot(y - cy) < SLOP * 2.0;
        if self.clicked.take().is_some_and(near) {
            return true;
        }
        self.clicked = Some((Instant::now(), x, y));
        false
    }

    /// Where the picture is in the window (x, y, w, h).
    pub fn rect(&self, f: &Frame) -> (f32, f32, f32, f32) {
        let v = self.now().kept(f);
        let (sx, sy, sw, sh) = f.stage;
        let (w, h) = (f.fit.0 * v.by, f.fit.1 * v.by);
        (sx + sw / 2.0 + v.x * f.fit.0 - w / 2.0, sy + sh / 2.0 + v.y * f.fit.1 - h / 2.0, w, h)
    }

    /// The part of the picture that shows in a window of just its shape
    /// (left, top, right, bottom, of 1).
    pub fn part(&self) -> (f32, f32, f32, f32) {
        let v = self.now();
        let (half, by) = (0.5 / v.by, v.by);
        let (cx, cy) = (0.5 - v.x / by, 0.5 - v.y / by);
        let on = |v: f32| v.clamp(0.0, 1.0);
        (on(cx - half), on(cy - half), on(cx + half), on(cy + half))
    }
}

impl Clips {
    /// The pointer, in the window.
    pub(super) fn pointer(&self) -> (f32, f32) {
        #[cfg(test)]
        if let Some(at) = *tests::POINTER.lock().unwrap() {
            return at;
        }
        let k = crate::appwin::scale(self.hwnd);
        let mut c = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut c);
            let _ = ScreenToClient(self.hwnd, &mut c);
        }
        (c.x as f32 / k, c.y as f32 / k)
    }

    /// Where the clip playing is shown (its window has the video's own shape).
    fn video_frame(&self) -> Option<Frame> {
        let (iw, _) = self.player.as_ref()?.picture_size()?;
        let mut r = RECT::default();
        let mut at = POINT::default();
        unsafe {
            GetClientRect(self.video, &mut r).ok()?;
            let _ = MapWindowPoints(Some(self.video), Some(self.hwnd), std::slice::from_mut(&mut at));
        }
        let k = crate::appwin::scale(self.hwnd);
        let (w, h) = (r.right as f32 / k, r.bottom as f32 / k);
        let stage = (at.x as f32 / k, at.y as f32 / k, w, h);
        (r.right > 1 && r.bottom > 1).then(|| Frame::new(stage, (w, h), r.right as f32 / iw as f32))
    }

    /// What's open big, a screenshot or a clip.
    fn big_frame(&self) -> Option<Frame> {
        if self.open.is_some() {
            return self.video_frame();
        }
        let (w, h) = crate::appwin::client(self.hwnd);
        self.shot_frame(w, h)
    }

    /// The wheel over the picture that's open big. True if it was.
    pub(super) fn wheel_picture(&mut self, delta: i32) -> bool {
        let Some(f) = self.big_frame() else { return false };
        let (x, y) = self.pointer();
        let (sx, sy, sw, sh) = f.stage;
        if x < sx || x > sx + sw || y < sy || y > sy + sh {
            return false;
        }
        let (was, glide) = (self.anim.near.on(), self.anim.motion);
        self.anim.near.wheel(delta, x, y, &f, glide);
        if !was && self.anim.near.on() && self.drawing() {
            self.say("Hold Space and drag to move the picture");
        }
        self.show_part();
        true
    }

    /// Closer or further off by the keys, round the middle.
    pub(super) fn zoom_picture(&mut self, closer: bool) {
        let Some(f) = self.big_frame() else { return };
        let (x, y, w, h) = f.stage;
        let glide = self.anim.motion;
        let by = if closer { NOTCH } else { 1.0 / NOTCH };
        self.anim.near.closer(by, x + w / 2.0, y + h / 2.0, &f, glide);
        self.show_part();
    }

    pub(super) fn fit_picture(&mut self) {
        self.anim.near.fit(self.anim.motion);
        self.show_part();
    }

    /// A double-click at (x, y): closer there, or back to all of it.
    pub(super) fn double_picture(&mut self, x: f32, y: f32) {
        if self.anim.near.on() {
            self.fit_picture();
        } else if let Some(f) = self.big_frame() {
            // Each of its pixels one on the screen, or twice as close if that's not much.
            let glide = self.anim.motion;
            let by = if f.pixel < 0.75 { 1.0 / f.pixel } else { 2.0 };
            self.anim.near.closer(by, x, y, &f, glide);
            self.show_part();
        }
    }

    /// The player shows the part that's looked at (a clip only).
    pub(super) fn show_part(&mut self) {
        let part = self.anim.near.part();
        for v in self.player.iter_mut().chain(&mut self.held) {
            v.show_part(part);
        }
    }

    /// The mouse on the video: a drag moves a closer look about, a click
    /// plays or pauses. True to draw the window again.
    pub(super) fn video_mouse(&mut self, m: u32, x: i32, y: i32) -> bool {
        let k = crate::appwin::scale(self.hwnd);
        let Some(f) = self.video_frame() else {
            if m == WM_LBUTTONUP {
                self.anim.near.release();
                self.toggle();
            }
            return m == WM_LBUTTONUP;
        };
        let (x, y) = (f.stage.0 + x as f32 / k, f.stage.1 + y as f32 / k);
        match m {
            WM_LBUTTONDOWN => self.anim.near.press(x, y),
            WM_MOUSEMOVE => {
                if self.anim.near.drag(x, y, &f) {
                    self.show_part();
                }
            }
            _ if self.anim.near.release() => {
                self.toggle();
                // (The first click's undone by the second: it plays on as it did.)
                if self.anim.near.double(x, y) && self.anim.near.on() {
                    self.fit_picture();
                }
                return true;
            }
            _ => {}
        }
        false
    }

    /// The percentage, once it's looked at closer: a click shows all of it
    /// again. At (x, y) in the header; nothing at the size that fits.
    pub(super) fn draw_zoom(&self, p: &Painter, f: &Fonts, x: f32, y: f32, kit: &mut Kit) {
        if !self.anim.near.on() {
            return;
        }
        let Some(frame) = self.big_frame() else { return };
        // 100%: each of its pixels is one on the screen.
        let real = self.anim.near.target().by * frame.pixel;
        chip(p, f, x, y, &format!("{:.0}%", real * 100.0), Some(0xE711), FIT, kit);
    }
}

/// A small button in a line of small text, `y` its top. Returns how wide it is.
#[allow(clippy::too_many_arguments)]
pub(super) fn chip(
    p: &Painter,
    f: &Fonts,
    x: f32,
    y: f32,
    label: &str,
    icon: Option<u32>,
    id: u32,
    kit: &mut Kit,
) -> f32 {
    let st = super::super::style();
    let (hot, down) = kit.lit(id);
    let tw = p.measure(label, &f.small);
    let w = tw + 20.0 + if icon.is_some() { 18.0 } else { 0.0 };
    st.plate(p, x, y, w, CHIP_H, st.r(CHIP_H, 6.0), hot, down);
    p.text(label, &f.small, x + 10.0, y, tw + 4.0, CHIP_H, Align::Left, st.ink(if down { 0.75 } else { 0.95 }));
    if let Some(icon) = icon {
        glyph(p, f, icon, x + w - 22.0, y + (CHIP_H - 14.0) / 2.0, 14.0, st.ink(0.6));
    }
    kit.hit(x, y, w, CHIP_H, id);
    w
}

pub(super) const CHIP_H: f32 = 22.0;

#[cfg(test)]
mod tests {
    use super::super::super::tests_window::*;
    use super::*;

    /// Where the pointer is, for the tests that open a window (the real one's shared).
    pub static POINTER: std::sync::Mutex<Option<(f32, f32)>> = std::sync::Mutex::new(None);

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.02
    }

    /// A stage with room beside the picture: 1000 by 500, the picture 800 by 500.
    fn frame() -> Frame {
        Frame::new((100.0, 50.0, 1000.0, 500.0), (800.0, 500.0), 0.5)
    }

    #[test]
    fn whats_under_the_pointer_stays_there() {
        let f = frame();
        let mut z = Zoom::default();
        assert!(z.off() && !z.on());
        assert_eq!(z.rect(&f), (200.0, 50.0, 800.0, 500.0));
        // A place in the picture, and where it's shown.
        let spot = |z: &Zoom| {
            let (x, _, w, _) = z.rect(&f);
            (700.0 - x) / w
        };
        // (Till it fills the stage it's kept in the middle.)
        z.wheel(120, 700.0, 300.0, &f, false);
        let was = spot(&z);
        // Wheeled closer in quick turns, it's there at every frame.
        for n in 0..40 {
            if n % 4 == 0 && n < 16 {
                z.wheel(120, 700.0, 300.0, &f, true);
            }
            z.step(1.0 / 60.0);
            assert!((spot(&z) - was).abs() < 0.002, "{} was {was}", spot(&z));
        }
        assert!(z.on() && z.rect(&f).2 > 2000.0);
        // Back out past all of it: all of it, in the middle.
        z.wheel(-120 * 20, 100.0, 60.0, &f, false);
        assert!(z.off());
        assert_eq!(z.rect(&f), (200.0, 50.0, 800.0, 500.0));
        // No closer than eight screen pixels to one of its own.
        z.wheel(120 * 50, 600.0, 300.0, &f, false);
        assert!(near(z.rect(&f).2, 800.0 * 16.0));
    }

    #[test]
    fn a_drag_stops_at_the_pictures_edges() {
        let f = frame();
        let mut z = Zoom::default();
        // All of it showing, there's nothing to move: it's a click.
        z.press(500.0, 300.0);
        assert!(!z.drag(900.0, 300.0, &f) && z.release());
        z.closer(2.0, 600.0, 300.0, &f, false);
        z.press(500.0, 300.0);
        assert!(!z.drag(502.0, 301.0, &f));
        assert!(z.drag(600.0, 300.0, &f) && z.dragging());
        assert!(near(z.rect(&f).0, -200.0 + 100.0));
        assert!(z.drag(5000.0, -5000.0, &f));
        let (x, y, w, h) = z.rect(&f);
        assert!(near(x, 100.0) && near(y + h, 550.0) && near(w, 1600.0));
        assert!(!z.release());
    }

    #[test]
    fn a_video_shows_the_part_looked_at() {
        let f = Frame::new((0.0, 0.0, 800.0, 400.0), (800.0, 400.0), 1.0);
        let mut z = Zoom::default();
        assert_eq!(z.part(), (0.0, 0.0, 1.0, 1.0));
        // Twice as close at the top right corner: that quarter.
        z.closer(2.0, 800.0, 0.0, &f, false);
        let (l, t, r, b) = z.part();
        assert!(near(l, 0.5) && near(t, 0.0) && near(r, 1.0) && near(b, 0.5));
    }

    /// A clip looked at closer, playing and paused, moved about, and back:
    /// what's in the window is that part of the picture.
    #[test]
    fn a_clip_is_looked_at_closer() {
        let _alone = playback::tests::alone();
        let (w, h) = (1280u32, 720u32);
        // Four quarters, each its own grey.
        let made = unsafe {
            crate::clips::tests::movie_of("zoom", (w, h), 30, 8, 1, |_, _, i| {
                let (x, y) = (i % w, i / w);
                match (y >= h, x >= w / 2, y >= h / 2) {
                    (true, ..) => 128,
                    (_, false, false) => 50,
                    (_, true, false) => 100,
                    (_, false, true) => 150,
                    (_, true, true) => 210,
                }
            })
        };
        let root = std::env::temp_dir().join(format!("cascade-zoom-{}", std::process::id()));
        let dir = root.join("Test");
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("clip.mp4");
        std::fs::rename(&made, &clip).unwrap();
        let folder = root.clone();
        std::thread::spawn(move || {
            super::super::super::run(w!("CascadeZoomTest"), "Zoom test", "Cascade.ZoomTest", 1180, 780, |ctx| {
                let mut app = Clips::new(ctx, &Default::default(), folder, false);
                app.anim.motion = true;
                app.refresh_now();
                let first = app.clips[0].clone();
                app.edit(first);
                Box::new(app)
            });
        });
        let hwnd = window(w!("CascadeZoomTest"));
        let wait = |ms| std::thread::sleep(Duration::from_millis(ms));
        let video = || unsafe {
            let mut found = HWND::default();
            let mut at = None;
            while let Ok(c) = FindWindowExW(Some(hwnd), at, w!("CascadeClipVideo"), PCWSTR::null()) {
                if IsWindowVisible(c).as_bool() {
                    found = c;
                }
                at = Some(c);
            }
            found
        };
        // The greys in the picture's four corners (a little in), top left first.
        let corners = || {
            let (px, ww, _) = grab(hwnd);
            let (mut r, mut o) = (RECT::default(), RECT::default());
            unsafe {
                let _ = GetWindowRect(video(), &mut r);
                let _ = GetWindowRect(hwnd, &mut o);
            }
            let (vw, vh) = (r.right - r.left, r.bottom - r.top);
            let at = |fx: f32, fy: f32| {
                let (x, y) = (r.left - o.left + (vw as f32 * fx) as i32, r.top - o.top + (vh as f32 * fy) as i32);
                (px[(y * ww + x) as usize] & 0xFF) as i32
            };
            [at(0.1, 0.1), at(0.9, 0.1), at(0.1, 0.9), at(0.9, 0.9)]
        };
        let until = |ok: &dyn Fn(&[i32; 4]) -> bool| {
            let mut c = corners();
            for _ in 0..60 {
                if ok(&c) {
                    break;
                }
                wait(100);
                c = corners();
            }
            c
        };
        let all = |c: &[i32; 4]| c[0] + 20 < c[1] && c[1] + 20 < c[2] && c[2] + 20 < c[3];
        let same = |c: &[i32; 4]| c.iter().all(|v| (v - c[0]).abs() < 12);
        let first = until(&all);
        let k = crate::appwin::scale(hwnd);
        let place = |fx: f32, fy: f32| {
            let mut r = RECT::default();
            let mut at = [POINT::default()];
            unsafe {
                let _ = GetClientRect(video(), &mut r);
                MapWindowPoints(Some(video()), Some(hwnd), &mut at);
            }
            ((at[0].x as f32 + r.right as f32 * fx) / k, (at[0].y as f32 + r.bottom as f32 * fy) / k)
        };
        let wheel = |fx: f32, fy: f32, n: i32| {
            *POINTER.lock().unwrap() = Some(place(fx, fy));
            for _ in 0..n.abs() {
                let d = if n > 0 { 120 } else { -120 };
                unsafe {
                    let _ = PostMessageW(Some(hwnd), WM_MOUSEWHEEL, WPARAM((d as i16 as u16 as usize) << 16), LPARAM(0));
                }
            }
        };
        // Into the bottom right quarter, while it plays.
        wheel(0.8, 0.8, 6);
        let closer = until(&|c| same(c) && c[0] > first[2] + 20);
        // Paused, and moved to the top left one.
        key(hwnd, VK_SPACE);
        wait(300);
        let mv = |from: (f32, f32), to: (f32, f32)| unsafe {
            let mut r = RECT::default();
            let _ = GetClientRect(video(), &mut r);
            let lp = |p: (f32, f32)| LPARAM((((r.bottom as f32 * p.1) as isize) << 16) | (r.right as f32 * p.0) as isize);
            for (m, p) in [(WM_LBUTTONDOWN, from), (WM_MOUSEMOVE, to), (WM_LBUTTONUP, to)] {
                let _ = PostMessageW(Some(video()), m, WPARAM((m == WM_MOUSEMOVE) as usize), lp(p));
            }
        };
        for _ in 0..4 {
            mv((0.05, 0.05), (0.95, 0.95));
        }
        let moved = until(&|c| same(c) && c[0] < first[1] - 20);
        // A double-click: all of it again.
        mv((0.5, 0.5), (0.5, 0.5));
        mv((0.5, 0.5), (0.5, 0.5));
        let back = until(&all);
        *POINTER.lock().unwrap() = None;
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        wait(1000);
        let _ = std::fs::remove_dir_all(&root);
        let seen = format!("all {first:?}, closer {closer:?}, moved {moved:?}, back {back:?}");
        assert!(all(&first) && all(&back), "{seen}");
        assert!(same(&closer) && closer[0] > first[2] + 20, "{seen}");
        assert!(same(&moved) && moved[0] < first[1] - 20, "{seen}");
    }
}
