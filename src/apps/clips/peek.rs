//! The picture over the timeline: what's at the place under the pointer, in
//! a speech bubble whose tail points at it, with its time.
//!
//! The bubble is over the video, a window of its own that nothing Clips
//! draws can cover, so it's a small window too: see-through round its edges,
//! never in the pointer's way, and gone with the window it belongs to.
//!
//! The pictures are read on a thread, which holds the file open only while
//! the pointer's there. The keyframe before the place (one a second in game
//! clips) comes first, as it's quick; if the timeline shows finer than that,
//! it reads on to the very frame, unless the pointer has moved on. Those
//! read are kept for a while, and the nearest is what's shown.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;

use super::*;
use crate::clips::Frames;
use crate::gfx::{pt, Gfx, Layer};

/// A picture was read.
pub(super) const PEEKED: u32 = WM_APP + 19;

/// The picture's room (a wide one fills it across), and the bubble round it.
const PIC_W: f32 = 208.0;
const PIC_H: f32 = 132.0;
const EDGE: f32 = 4.0;
const LABEL: f32 = 22.0;
/// The tail: how far down it reaches, and half its width.
const TAIL: f32 = 12.0;
const TAIL_W: f32 = 10.0;
/// Room round it for its shadow.
const SHADE: f32 = 8.0;
/// How far over the track its tip is (clear of the playhead's knob).
const OVER: f32 = 12.0;
/// How close to the window's sides it goes.
const SIDES: f32 = 8.0;

/// How many pictures are kept.
const KEEP: usize = 64;
/// Reading on this far is quicker than going back to the keyframe.
const READ_ON: f64 = 1.0;

/// A picture that's been read: from which file, and when it shows there.
#[derive(Clone)]
struct Shot {
    path: PathBuf,
    at: f64,
    end: f64,
    id: u32,
    px: Arc<Vec<u8>>,
    size: (u32, u32),
}

/// A place to be read: how far off the picture may be, and how wide to make it (pixels).
#[derive(Clone, PartialEq)]
struct Want {
    path: PathBuf,
    at: f64,
    near: f64,
    wide: u32,
}

#[derive(Default)]
struct Shared {
    want: Option<Want>,
    /// The oldest first.
    shots: Vec<Shot>,
    ids: u32,
    /// The thread has a file open (or is about to), and is to close it.
    holding: bool,
    close: bool,
    quit: bool,
    /// The one that couldn't be read: not tried over and over.
    bad: Option<PathBuf>,
}

type Both = (Mutex<Shared>, Condvar);

fn lock(s: &Both) -> MutexGuard<'_, Shared> {
    s.0.lock().unwrap_or_else(|e| e.into_inner())
}

/// How far `t` is from when a picture shows (0: it's the one).
fn off(at: f64, end: f64, t: f64) -> f64 {
    (at - t).max(t - end).max(0.0)
}

/// The nearest picture of `path` to `t`, and how far off it is.
fn nearest<'a>(shots: &'a [Shot], path: &Path, t: f64) -> Option<(&'a Shot, f64)> {
    shots.iter().filter(|s| s.path == path).map(|s| (s, off(s.at, s.end, t))).min_by(|a, b| a.1.total_cmp(&b.1))
}

/// How big a picture `size` is shown.
fn shown_size(size: (u32, u32)) -> (f32, f32) {
    let (w, h) = (size.0.max(1) as f32, size.1.max(1) as f32);
    let k = (PIC_W / w).min(PIC_H / h);
    ((w * k).max(56.0), h * k)
}

/// The bubble's left end, to be over `x` but inside a window `w` wide.
fn left_of(x: f32, bubble: f32, w: f32) -> f32 {
    (x - bubble / 2.0).min(w - SIDES - bubble).max(SIDES)
}

/// What the bubble's showing: drawn again only when this changes.
#[derive(Clone, PartialEq)]
struct Look {
    pos: (i32, i32),
    size: (i32, i32),
    /// The picture's size in it.
    room: (f32, f32),
    tail: f32,
    pic: Option<u32>,
    blank: bool,
    words: String,
    alpha: u8,
}

pub(super) struct Peek {
    owner: HWND,
    hwnd: HWND,
    shared: Arc<Both>,
    started: bool,
    gfx: Option<(Gfx, Layer)>,
    /// Where the pointer is along the timeline (none: it isn't there).
    x: Option<f32>,
    /// Something changed since it was last drawn.
    stale: bool,
    fade: Spring,
    last: Instant,
    /// The picture in it, as the painter has it too.
    pic: Option<Shot>,
    bitmap: Option<(u32, u32, windows::Win32::Graphics::Direct2D::ID2D1Bitmap)>,
    asked: Option<Want>,
    drawn: Option<Look>,
}

impl Peek {
    pub fn new(owner: HWND) -> Peek {
        Peek {
            owner,
            hwnd: HWND::default(),
            shared: Arc::default(),
            started: false,
            gfx: None,
            x: None,
            stale: false,
            fade: Spring::reveal(0.0),
            last: Instant::now(),
            pic: None,
            bitmap: None,
            asked: None,
            drawn: None,
        }
    }

    /// The pointer's over the timeline, at `x`.
    pub fn point(&mut self, x: f32) {
        if self.x.is_none() && self.fade.value <= 0.01 {
            // Not the picture of wherever it was before.
            self.pic = None;
            self.last = Instant::now();
        }
        self.stale |= self.x != Some(x);
        self.x = Some(x);
    }

    /// The pointer's gone from it: the bubble fades, and the file's let go of.
    pub fn hide(&mut self) {
        if self.x.take().is_none() {
            return;
        }
        self.stale = true;
        self.asked = None;
        let mut s = lock(&self.shared);
        s.want = None;
        s.close = true;
        // (Tried again when it's next pointed at.)
        s.bad = None;
        drop(s);
        self.shared.1.notify_all();
    }

    /// The file's about to be renamed, cut or deleted: it's closed when this
    /// returns, and what was read of it is forgotten.
    pub fn let_go(&mut self) {
        self.asked = None;
        let mut s = lock(&self.shared);
        s.want = None;
        s.close = true;
        s.bad = None;
        self.shared.1.notify_all();
        let still = |s: &mut Shared| s.holding;
        let (mut s, _) =
            self.shared.1.wait_timeout_while(s, Duration::from_secs(2), still).unwrap_or_else(|e| e.into_inner());
        s.shots.clear();
    }

    /// A picture came.
    pub fn came(&mut self) {
        self.stale |= self.x.is_some();
    }

    /// It has something to draw, or is fading.
    pub fn busy(&self) -> bool {
        self.stale || !self.fade.settled()
    }

    /// Asks for `want`, unless it's just been asked for or one near enough is there.
    fn ask(&mut self, want: Want) {
        if self.asked.as_ref() == Some(&want) {
            return;
        }
        self.asked = Some(want.clone());
        let mut s = lock(&self.shared);
        let there = nearest(&s.shots, &want.path, want.at).is_some_and(|n| n.1 <= want.near);
        // (One already on its way is of no use now.)
        s.want = if there || s.bad.as_ref() == Some(&want.path) { None } else { Some(want) };
        s.close = false;
        drop(s);
        self.shared.1.notify_all();
        if !std::mem::replace(&mut self.started, true) {
            let (shared, owner) = (self.shared.clone(), self.owner.0 as isize);
            crate::named("clips peek", move || reader(&shared, owner));
        }
    }

    unsafe fn window(&mut self) -> Option<HWND> {
        if self.hwnd.0.is_null() {
            let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            // (Clips' own window owns it: it stays over that one alone.)
            let instance = Some(crate::appwin::instance());
            self.hwnd =
                CreateWindowExW(ex, w!("Static"), w!(""), WS_POPUP, 0, 0, 1, 1, Some(self.owner), None, instance, None)
                    .ok()?;
        }
        Some(self.hwnd)
    }

    fn draw(&mut self, look: Look, k: f32) -> Option<()> {
        if self.drawn.as_ref() == Some(&look) {
            return Some(());
        }
        let hwnd = unsafe { self.window() }?;
        if self.gfx.is_none() {
            self.gfx = Some((Gfx::new().ok()?, Layer::default()));
        }
        let (gfx, layer) = self.gfx.as_mut()?;
        gfx.begin(layer, look.size.0, look.size.1, k).ok()?;
        {
            let p = gfx.painter();
            if let Some(s) = &self.pic {
                let gen = p.generation();
                if self.bitmap.as_ref().is_none_or(|b| (b.0, b.1) != (gen, s.id)) {
                    self.bitmap = p.bitmap(s.size.0, s.size.1, &s.px).map(|b| (gen, s.id, b));
                }
            }
            let bmp = self.bitmap.as_ref().filter(|b| Some(b.1) == look.pic).map(|b| &b.2);
            paint(&p, &gfx.fonts, &look, bmp);
        }
        let at = POINT { x: look.pos.0, y: look.pos.1 };
        gfx.present(layer, hwnd, at, look.size.0, look.size.1, look.alpha).ok()?;
        if self.drawn.is_none() {
            unsafe {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
        }
        self.drawn = Some(look);
        Some(())
    }

    /// It has faded away.
    fn gone(&mut self) {
        if self.drawn.take().is_some() {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
        self.pic = None;
    }
}

impl Drop for Peek {
    fn drop(&mut self) {
        lock(&self.shared).quit = true;
        self.shared.1.notify_all();
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

/// The bubble: its shape with the tail, the picture, and the time under it.
fn paint(p: &Painter, f: &Fonts, look: &Look, bmp: Option<&ID2D1Bitmap>) {
    let (pw, ph) = look.room;
    let st = crate::apps::style();
    let (w, h) = (pw + EDGE * 2.0, bubble_h(look.blank, ph));
    let (x, y) = (SHADE, SHADE);
    let r = st.r(h, 8.0);
    let tail = look.tail.clamp(x + r + TAIL_W, (x + w - r - TAIL_W).max(x + r + TAIL_W));
    if let Some(g) = bubble(p, (x, y, w, h), r, tail, look.tail) {
        // The shadow and the edge go round the tail too: it's over the
        // panel, which is much the same colour. (Under the fill, so only
        // what's outside it shows.)
        if st.layers {
            for i in 1..=4 {
                p.stroke_geometry(&g, Color(0.0, 0.0, 0.0, if st.dark { 0.07 } else { 0.04 }), i as f32 * 3.0);
            }
        }
        p.stroke_geometry(&g, if st.dark { Color::white(0.3) } else { Color(0.0, 0.0, 0.0, 0.32) }, p.px(2.0));
        p.fill_geometry(&g, Color(st.popup.0, st.popup.1, st.popup.2, 1.0));
    }
    if !look.blank {
        let (ix, iy, ir) = (x + EDGE, y + EDGE, (r - EDGE * 0.5).max(0.0));
        p.rrect(ix, iy, pw, ph, ir, Color(0.0, 0.0, 0.0, 0.85));
        if let Some(b) = bmp.and_then(|b| p.bitmap_brush(b).zip(Some(unsafe { b.GetSize() }))) {
            let (brush, size) = b;
            let (kx, ky) = (pw / size.width.max(1.0), ph / size.height.max(1.0));
            unsafe {
                brush.SetTransform(&windows_numerics::Matrix3x2 { M11: kx, M12: 0.0, M21: 0.0, M22: ky, M31: ix, M32: iy });
            }
            if let Ok(brush) = windows::core::Interface::cast::<ID2D1Brush>(&brush) {
                p.fill_rrect_with(ix, iy, pw, ph, ir, &brush);
            }
        }
    }
    p.text(&look.words, &f.small, x, y + h - LABEL - 1.0, w, LABEL, Align::Center, st.ink(0.92));
}

fn bubble_h(blank: bool, ph: f32) -> f32 {
    if blank {
        LABEL + 2.0
    } else {
        EDGE + ph + LABEL
    }
}

/// A rounded box with a tail from its foot at `foot` down to a point at `tip`.
fn bubble(p: &Painter, (x, y, w, h): (f32, f32, f32, f32), r: f32, foot: f32, tip: f32) -> Option<ID2D1PathGeometry> {
    let b = y + h;
    p.path(|s| unsafe {
        let arc = |px: f32, py: f32| {
            s.AddArc(&D2D1_ARC_SEGMENT {
                point: pt(px, py),
                size: D2D_SIZE_F { width: r, height: r },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                arcSize: D2D1_ARC_SIZE_SMALL,
            });
        };
        s.BeginFigure(pt(x, y + r), D2D1_FIGURE_BEGIN_FILLED);
        arc(x + r, y);
        s.AddLine(pt(x + w - r, y));
        arc(x + w, y + r);
        s.AddLine(pt(x + w, b - r));
        arc(x + w - r, b);
        s.AddLine(pt(foot + TAIL_W, b));
        s.AddLine(pt(tip, b + TAIL));
        s.AddLine(pt(foot - TAIL_W, b));
        s.AddLine(pt(x + r, b));
        arc(x, b - r);
        s.EndFigure(D2D1_FIGURE_END_CLOSED);
    })
}

/// Reads what's wanted, the latest only, until the window closes.
fn reader(shared: &Both, owner: isize) {
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
    }
    // The file open, and how far it's been read.
    let mut open: Option<(PathBuf, Frames, f64)> = None;
    loop {
        let want = {
            let mut s = lock(shared);
            loop {
                if s.quit {
                    return;
                }
                if s.close && s.want.is_none() {
                    // Closed first, then said to be.
                    if open.is_some() {
                        drop(s);
                        open = None;
                        s = lock(shared);
                        continue;
                    }
                    s.close = false;
                    s.holding = false;
                    shared.1.notify_all();
                }
                if let Some(w) = s.want.take() {
                    s.holding = true;
                    break w;
                }
                s = shared.1.wait(s).unwrap_or_else(|e| e.into_inner());
            }
        };
        if open.as_ref().is_some_and(|o| o.0 != want.path) {
            open = None;
        }
        if read(shared, owner, &want, &mut open).is_none() {
            open = None;
            lock(shared).bad = Some(want.path);
            tell(owner);
        }
    }
}

fn tell(owner: isize) {
    unsafe {
        let _ = PostMessageW(Some(HWND(owner as *mut _)), PEEKED, WPARAM(0), LPARAM(0));
    }
}

/// Reads one place, and the keyframe before it on the way. None if the file can't be read.
fn read(shared: &Both, owner: isize, want: &Want, open: &mut Option<(PathBuf, Frames, f64)>) -> Option<()> {
    if open.is_none() {
        // Twice as big, then averaged down: scaled in one go it's jagged.
        *open = Some((want.path.clone(), Frames::open(&want.path, Some(want.wide * 2))?, -1.0));
    }
    let (_, frames, pos) = open.as_mut()?;
    let mut key = false;
    if *pos < 0.0 || want.at < *pos || want.at > *pos + READ_ON {
        frames.seek(want.at)?;
        key = true;
    }
    let mut last = None;
    loop {
        let Some(f) = frames.next()? else {
            // The end: its last picture is the one.
            *pos = -1.0;
            if let Some(f) = last {
                keep(shared, owner, want, frames, &f)?;
            }
            return Some(());
        };
        *pos = f.end;
        let there = off(f.at, f.end, want.at) <= want.near || f.at > want.at;
        if there || std::mem::take(&mut key) {
            keep(shared, owner, want, frames, &f)?;
        }
        if there {
            return Some(());
        }
        last = Some(f);
        let s = lock(shared);
        if s.want.is_some() || s.close || s.quit {
            return Some(());
        }
    }
}

/// Keeps a picture (if it isn't there already) and says it's come.
fn keep(shared: &Both, owner: isize, want: &Want, frames: &Frames, f: &crate::clips::Frame) -> Option<()> {
    let mid = (f.at + f.end) / 2.0;
    if nearest(&lock(shared).shots, &want.path, mid).is_some_and(|n| n.1 <= 0.0) {
        return Some(());
    }
    let (px, w, h) = frames.pixels(f)?;
    let k = (want.wide as f64 / w.max(h).max(1) as f64).min(1.0);
    let to = |v: u32| ((v as f64 * k).round() as usize).max(1);
    let bytes = unsafe { std::slice::from_raw_parts(px.as_ptr() as *const u8, px.len() * 4) };
    let small = crate::gfx::shrink(bytes, w as usize, h as usize, to(w), to(h));
    let size = if small.len() == bytes.len() { (w, h) } else { (to(w) as u32, to(h) as u32) };
    let mut s = lock(shared);
    s.ids = s.ids.wrapping_add(1);
    let id = s.ids;
    s.shots.push(Shot { path: want.path.clone(), at: f.at, end: f.end, id, px: Arc::new(small), size });
    if s.shots.len() > KEEP {
        s.shots.remove(0);
    }
    drop(s);
    tell(owner);
    Some(())
}

impl Clips {
    /// The bubble as it should be now: over the pointer, with the nearest
    /// picture there is to what's under it. (Called at each tick: playing on,
    /// a zoomed-in timeline moves under the pointer.)
    pub(super) fn show_peek(&mut self) {
        let (motion, now) = (self.anim.motion, Instant::now());
        let dt = now.saturating_duration_since(self.peek.last).as_secs_f32().min(1.0 / 20.0);
        self.peek.last = now;
        self.peek.stale = false;
        let x = self.peek.x.filter(|_| self.open.is_some() && self.len > 0.0);
        aim(&mut self.peek.fade, x.is_some() as u32 as f32, motion);
        self.peek.fade.step(dt);
        let alpha = (self.peek.fade.value.clamp(0.0, 1.0) * 255.0).round() as u8;
        let Some(x) = x else {
            // On its way out it stays as it was, only fainter.
            match self.peek.drawn.clone() {
                Some(was) if alpha > 2 => {
                    self.peek.draw(Look { alpha, ..was }, crate::appwin::scale(self.hwnd));
                }
                _ => self.peek.gone(),
            }
            return;
        };
        let (w, h) = crate::appwin::client(self.hwnd);
        let k = crate::appwin::scale(self.hwnd);
        let (tx, ty, tw, _) = self.timeline(w, h);
        let x = x.clamp(tx, tx + tw);
        let t = self.time_at(x, w, h);
        let Some((path, start)) = self.pieces.iter().rfind(|p| p.1 <= t + 0.001).or(self.pieces.first()).cloned() else {
            return self.peek.hide();
        };
        let at = (t - start).max(0.0);
        // As close as the timeline can tell apart, more or less.
        let px = self.view().1 / tw as f64;
        let wide = (PIC_W * k).round() as u32;
        // (Nothing plays while the file has to be left alone: it's being cut in place.)
        if self.player.is_some() && !self.trimming {
            self.peek.ask(Want { path: path.clone(), at, near: (px * 1.5).min(3.0), wide });
        }
        let blank = {
            let s = lock(&self.peek.shared);
            // One a little way off does until its own comes.
            if let Some((shot, _)) = nearest(&s.shots, &path, at).filter(|n| n.1 <= (px * 24.0).max(2.0)) {
                if self.peek.pic.as_ref().is_none_or(|p| p.id != shot.id) {
                    self.peek.pic = Some(shot.clone());
                }
            }
            s.bad.as_ref() == Some(&path)
        };
        if blank {
            self.peek.pic = None;
        }
        let video = self.player.as_ref().and_then(|v| v.picture_size());
        let size = self.peek.pic.as_ref().map(|s| s.size).or(video).unwrap_or((16, 9));
        // (Nothing to show but the time: only that.)
        let pic = if blank { (56.0, 0.0) } else { shown_size(size) };
        let (bw, bh) = (pic.0 + EDGE * 2.0, bubble_h(blank, pic.1));
        let left = left_of(x, bw, w);
        let mut pos =
            POINT { x: ((left - SHADE) * k).round() as i32, y: ((ty - OVER - TAIL - bh - SHADE) * k).round() as i32 };
        unsafe {
            let _ = ClientToScreen(self.hwnd, &mut pos);
        }
        let look = Look {
            pos: (pos.x, pos.y),
            size: (((bw + SHADE * 2.0) * k).ceil() as i32, ((bh + TAIL + SHADE * 2.0) * k).ceil() as i32),
            room: pic,
            tail: x - left + SHADE,
            pic: self.peek.pic.as_ref().map(|s| s.id),
            blank,
            words: hms(t),
            alpha,
        };
        self.peek.draw(look, k);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shot(path: &str, at: f64) -> Shot {
        Shot { path: path.into(), at, end: at + 0.1, id: 0, px: Arc::default(), size: (16, 9) }
    }

    #[test]
    fn the_nearest_picture_of_the_same_file_shows() {
        let shots = [shot("a", 1.0), shot("b", 5.0), shot("a", 8.0)];
        let at = |p: &str, t: f64| nearest(&shots, Path::new(p), t).map(|(s, off)| (s.at, (off * 10.0).round() / 10.0));
        assert_eq!(at("a", 5.0), Some((8.0, 3.0)));
        assert_eq!(at("a", 1.05), Some((1.0, 0.0)));
        assert_eq!(at("a", 2.1), Some((1.0, 1.0)));
        assert_eq!(at("c", 5.0), None);
    }

    #[test]
    fn the_bubble_stays_in_the_window() {
        assert_eq!(left_of(500.0, 200.0, 1000.0), 400.0);
        assert_eq!(left_of(20.0, 200.0, 1000.0), SIDES);
        assert_eq!(left_of(990.0, 200.0, 1000.0), 1000.0 - SIDES - 200.0);
        // Any shape of picture goes in the room there is.
        assert_eq!(shown_size((1920, 1080)), (PIC_W, 117.0));
        let (w, h) = shown_size((1080, 1920));
        assert!(h == PIC_H && w < 80.0);
    }

    /// The very frame asked for, the keyframe before it on the way; and the
    /// file's free to be renamed once it's let go of.
    #[test]
    fn the_frame_under_the_pointer_is_read_and_the_file_let_go_of() {
        unsafe {
            let file = crate::clips::tests::movie("peek", 1280, 720, 30, 5, 1);
            let mut peek = Peek::new(HWND::default());
            peek.point(10.0);
            for t in [3.5, 1.2, 1.4, 4.99] {
                peek.ask(Want { path: file.clone(), at: t, near: 0.001, wide: 208 });
                let began = Instant::now();
                let found = || nearest(&lock(&peek.shared).shots, &file, t).filter(|n| n.1 <= 0.001).map(|n| n.0.clone());
                while found().is_none() && began.elapsed() < Duration::from_secs(20) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                let got = found().unwrap_or_else(|| panic!("nothing at {t}"));
                assert_eq!(got.size, (208, 117));
                // As it is read the long way.
                let (px, w, h) = crate::clips::frame_at(&file, t).unwrap();
                let bytes: Vec<u8> = px.iter().flat_map(|p| p.to_le_bytes()).collect();
                let whole = crate::gfx::shrink(&bytes, w as usize, h as usize, 208, 117);
                assert_eq!(whole.len(), got.px.len());
                let apart: u64 = whole.iter().zip(got.px.iter()).map(|(a, b)| a.abs_diff(*b) as u64).sum();
                let apart = apart as f64 / whole.len() as f64;
                assert!(apart < 8.0, "{apart} apart at {t}");
            }
            peek.let_go();
            assert!(lock(&peek.shared).shots.is_empty());
            let to = file.with_extension("moved.mp4");
            std::fs::rename(&file, &to).expect("still held");
            std::fs::remove_file(&to).expect("still held");
        }
    }

    /// The bubble comes up over the pointer, follows it, and goes with it.
    #[test]
    fn the_bubble_follows_the_pointer() {
        let _alone = playback::tests::alone();
        unsafe {
            let root = std::env::temp_dir().join(format!("cascade-peek-{}", std::process::id()));
            std::fs::create_dir_all(&root).unwrap();
            let made = crate::clips::tests::movie("bubble", 1280, 720, 30, 8, 1);
            let clip = root.join("clip.mp4");
            std::fs::rename(&made, &clip).unwrap();
            let folder = root.clone();
            std::thread::spawn(move || {
                crate::apps::run(w!("CascadePeekTest"), "Peek test", "Cascade.PeekTest", 1180, 780, |ctx| {
                    let mut app = Clips::new(ctx, &Default::default(), folder, false);
                    let path = clip;
                    let (game, modified, bytes) = (String::new(), std::time::UNIX_EPOCH, 1);
                    app.edit(Clip { path, game, side: Side::default(), modified, bytes });
                    Box::new(app)
                });
            });
            let wait = |what: &str, done: &dyn Fn() -> bool| {
                let began = Instant::now();
                while !done() {
                    assert!(began.elapsed() < Duration::from_secs(20), "never: {what}");
                    std::thread::sleep(Duration::from_millis(20));
                }
            };
            let find = || FindWindowW(w!("CascadePeekTest"), PCWSTR::null()).unwrap_or_default();
            wait("a window", &|| !find().0.is_null());
            let hwnd = find();
            // Its length has to be known, and the panel up.
            std::thread::sleep(Duration::from_secs(3));
            let bubble = || {
                let mut h = HWND::default();
                loop {
                    h = FindWindowExW(None, Some(h), w!("Static"), PCWSTR::null()).ok()?;
                    if GetWindow(h, GW_OWNER).ok() == Some(hwnd) && IsWindowVisible(h).as_bool() {
                        let mut r = RECT::default();
                        GetWindowRect(h, &mut r).ok()?;
                        return Some(r);
                    }
                }
            };
            assert!(bubble().is_none());
            let k = crate::appwin::scale(hwnd);
            let mut r = RECT::default();
            GetClientRect(hwnd, &mut r).unwrap();
            let (w, h) = (r.right as f32 / k, r.bottom as f32 / k);
            // The real pointer: Windows says at once if it isn't over the window.
            let point = |x: f32, y: f32| {
                let mut at = POINT { x: (x * k) as i32, y: (y * k) as i32 };
                let _ = ClientToScreen(hwnd, &mut at);
                let _ = SetCursorPos(at.x, at.y);
                let lp = LPARAM((((y * k) as isize) << 16) | (x * k) as isize);
                let _ = PostMessageW(Some(hwnd), WM_MOUSEMOVE, WPARAM(0), lp);
                at
            };
            let track = h - PANEL + 24.0;
            for x in [w * 0.3, w * 0.7] {
                let at = point(x, track + 15.0);
                let over = |r: RECT| ((r.left + r.right) / 2 - at.x).abs() <= 3;
                wait("a bubble there", &|| bubble().is_some_and(over));
                let r = bubble().unwrap();
                assert!(r.bottom < at.y && at.y - r.bottom < (40.0 * k) as i32, "{r:?}, the pointer {at:?}");
                assert!(r.right - r.left > (PIC_W * k) as i32);
            }
            // The picture comes in it: not one colour from corner to corner.
            let r = bubble().unwrap();
            let screen = GetDC(None);
            let spots = || -> Vec<u32> {
                let spot = |n: i32| {
                    let (x, y) = (r.left + (r.right - r.left) * (3 + n) / 12, r.top + ((20.0 + n as f32 * 14.0) * k) as i32);
                    GetPixel(screen, x, y).0 & 0xFF
                };
                (0..6).map(spot).collect()
            };
            wait("a picture in it", &|| {
                let s = spots();
                s.iter().max().unwrap() - s.iter().min().unwrap() > 12
            });
            ReleaseDC(None, screen);
            // SHOW
            std::thread::sleep(Duration::from_millis(800));
            {
                let mut wr = RECT::default();
                GetWindowRect(hwnd, &mut wr).unwrap();
                let (sw, sh) = (wr.right - wr.left, wr.bottom - wr.top);
                let screen = GetDC(None);
                let dc = CreateCompatibleDC(Some(screen));
                let bmp = CreateCompatibleBitmap(screen, sw, sh);
                SelectObject(dc, bmp.into());
                BitBlt(dc, 0, 0, sw, sh, Some(screen), wr.left, wr.top, SRCCOPY | CAPTUREBLT).unwrap();
                let mut bi = BITMAPINFO::default();
                bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
                bi.bmiHeader.biWidth = sw;
                bi.bmiHeader.biHeight = -sh;
                bi.bmiHeader.biPlanes = 1;
                bi.bmiHeader.biBitCount = 32;
                let mut px = vec![0u8; (sw * sh * 4) as usize];
                GetDIBits(dc, bmp, 0, sh as u32, Some(px.as_mut_ptr() as *mut _), &mut bi, DIB_RGB_COLORS);
                // The lower part, 4 bits a channel, as hex.
                let from = (sh - 380).max(0);
                let mut out = format!("SHOT {sw} {}\n", sh - from);
                for y in from..sh {
                    out.push_str("ROW ");
                    for x in 0..sw {
                        let i = ((y * sw + x) * 4) as usize;
                        for c in [2, 1, 0] {
                            out.push(char::from_digit((px[i + c] >> 4) as u32, 16).unwrap());
                        }
                    }
                    out.push('\n');
                }
                let _ = std::io::Write::write_all(&mut std::io::stderr(), out.as_bytes());
            }
            point(w * 0.5, h * 0.3);
            wait("no bubble", &|| bubble().is_none());
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            std::thread::sleep(Duration::from_secs(1));
            let _ = std::fs::remove_dir_all(&root);
        }
    }
}
