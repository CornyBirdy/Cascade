//! The gallery's thumbnails (and the clips' lengths): read on threads for
//! the cards in view and a page either side, the nearest first, and let go
//! of once they're a few pages away. Each takes over half a megabyte, twice
//! (the pixels and the painter's copy), so with thousands of screenshots
//! keeping them all came to gigabytes.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use super::{eyes, LOADED, THUMB_PX};
use crate::gfx::Painter;

/// How many are read at a time.
const READERS: usize = 2;
/// How far from what's in view they're read, and kept, in pages.
const READ_PAGES: f32 = 1.0;
const KEEP_PAGES: f32 = 2.5;
/// How many more than those to be kept there can be before the rest go.
const SPARE: usize = 24;

/// A card's thumbnail (premultiplied BGRA, `size` square; none if it has
/// none).
struct Thumb {
    px: Option<Vec<u8>>,
    size: u32,
    /// The eye it shows, of a VR screenshot with both.
    eye: Option<eyes::Eye>,
    /// Which reading it came from: a file read again has another picture.
    read: u32,
}

/// One to be read.
struct Want {
    path: PathBuf,
    shot: bool,
    eye: eyes::Eye,
    size: u32,
}

#[derive(Default)]
struct Shared {
    /// What's to be read, the next one last.
    want: Vec<Want>,
    /// Being read now, and which reading that is.
    busy: HashMap<PathBuf, u32>,
    loaded: HashMap<PathBuf, Thumb>,
    /// The clips' lengths: these are kept.
    secs: HashMap<PathBuf, f64>,
    reads: u32,
}

/// What a card has of its file's.
pub(super) struct Shown {
    pub bmp: Option<ID2D1Bitmap>,
    pub secs: Option<f64>,
    /// Which picture it is (it changes when the file's is read again).
    pub read: u32,
}

pub(super) struct Thumbs {
    hwnd: HWND,
    shared: Arc<(Mutex<Shared>, Condvar)>,
    started: bool,
    /// How big they're read (square), to suit the cards' size.
    size: u32,
    /// As the painter has them: its generation, which reading, the bitmap.
    bitmaps: HashMap<PathBuf, (u32, u32, ID2D1Bitmap)>,
}

fn lock(shared: &(Mutex<Shared>, Condvar)) -> MutexGuard<'_, Shared> {
    shared.0.lock().unwrap_or_else(|e| e.into_inner())
}

impl Thumbs {
    pub fn new(hwnd: HWND) -> Self {
        Thumbs { hwnd, shared: Default::default(), started: false, size: THUMB_PX, bitmaps: HashMap::new() }
    }

    /// Reads them `size` square from here on. Those there already are still
    /// drawn until theirs has been read again.
    pub fn set_size(&mut self, size: u32) {
        if size == self.size {
            return;
        }
        self.size = size;
        let mut s = lock(&self.shared);
        s.want.clear();
        s.loaded.clear();
        s.busy.clear();
    }

    /// A clip's length, if it's been read.
    pub fn secs(&self, path: &Path) -> Option<f64> {
        lock(&self.shared).secs.get(path).copied()
    }

    /// The file changed: what was read of it is out of date.
    pub fn forget(&mut self, path: &Path) {
        let mut s = lock(&self.shared);
        s.loaded.remove(path);
        s.secs.remove(path);
        s.busy.remove(path);
    }

    /// Reads `path` (a clip opened with no card drawn: its length is wanted).
    pub fn ask(&mut self, path: &Path, eye: eyes::Eye) {
        let mut s = lock(&self.shared);
        s.want.push(Want { path: path.to_path_buf(), shot: false, eye, size: self.size });
        drop(s);
        self.wake();
    }

    /// The cards to have thumbnails of: `read` (the nearest first; and
    /// whether each is a screenshot) are read if they aren't there, and all
    /// but `keep` can go. Called for each frame, so what's been scrolled
    /// past before it was read isn't.
    pub fn near(&mut self, read: &[(PathBuf, bool)], keep: &[PathBuf], eye: eyes::Eye) {
        let mut s = lock(&self.shared);
        let there = |s: &Shared, p: &PathBuf| {
            s.busy.contains_key(p) || s.loaded.get(p).is_some_and(|t| t.eye.is_none_or(|e| e == eye))
        };
        let want: Vec<Want> = read
            .iter()
            .rev()
            .filter(|(p, _)| !there(&s, p))
            .map(|(p, shot)| Want { path: p.clone(), shot: *shot, eye, size: self.size })
            .collect();
        let any = !want.is_empty();
        s.want = want;
        let most = keep.len() + SPARE;
        if s.loaded.len() > most || self.bitmaps.len() > most {
            let keep: HashSet<&PathBuf> = keep.iter().collect();
            s.loaded.retain(|p, _| keep.contains(p));
            self.bitmaps.retain(|p, _| keep.contains(p));
        }
        drop(s);
        if any {
            self.wake();
        }
    }

    /// `path`'s thumbnail, ready to draw. One being read again (the other
    /// eye's, say) stays as it was until then.
    pub fn shown(&mut self, p: &Painter, path: &PathBuf) -> Shown {
        let gen = p.generation();
        let s = lock(&self.shared);
        let (thumb, secs) = (s.loaded.get(path), s.secs.get(path).copied());
        if let Some((g, read, b)) = self.bitmaps.get(path) {
            if *g == gen && thumb.is_none_or(|t| t.read == *read) {
                return Shown { bmp: Some(b.clone()), secs, read: *read };
            }
        }
        let read = thumb.map_or(0, |t| t.read);
        let bmp = thumb.and_then(|t| p.bitmap(t.size, t.size, t.px.as_ref()?));
        match &bmp {
            Some(b) => {
                self.bitmaps.insert(path.clone(), (gen, read, b.clone()));
            }
            None => {
                self.bitmaps.remove(path);
            }
        }
        Shown { bmp, secs, read }
    }

    fn wake(&mut self) {
        if !std::mem::replace(&mut self.started, true) {
            for _ in 0..READERS {
                let (shared, hwnd) = (self.shared.clone(), self.hwnd.0 as isize);
                crate::named("clips thumbs", move || reader(&shared, hwnd));
            }
        }
        self.shared.1.notify_all();
    }
}

/// Reads what's wanted, one after another, for as long as the window's open.
fn reader(shared: &(Mutex<Shared>, Condvar), hwnd: isize) {
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
        );
    }
    loop {
        let (w, turn, timed) = {
            let mut s = lock(shared);
            let w = loop {
                match s.want.pop() {
                    // (The other reader may have it already.)
                    Some(w) if s.busy.contains_key(&w.path) => {}
                    Some(w) => break w,
                    None => s = shared.1.wait(s).unwrap_or_else(|e| e.into_inner()),
                }
            };
            s.reads = s.reads.wrapping_add(1);
            let turn = s.reads;
            s.busy.insert(w.path.clone(), turn);
            // A screenshot has no length.
            let timed = w.shot || s.secs.contains_key(&w.path);
            (w, turn, timed)
        };
        let one = if w.shot { eyes::thumbnail(&w.path, w.eye, w.size) } else { None };
        let eye = one.is_some().then_some(w.eye);
        let px = one.or_else(|| crate::filesio::thumbnail(&w.path.to_string_lossy(), w.size));
        let said = || unsafe {
            let _ = PostMessageW(Some(HWND(hwnd as *mut _)), LOADED, WPARAM(0), LPARAM(0));
        };
        // Forgotten meanwhile: the file changed as it was read.
        let current = |s: &Shared| s.busy.get(&w.path) == Some(&turn);
        let mut s = lock(shared);
        if current(&s) {
            s.loaded.insert(w.path.clone(), Thumb { px, size: w.size, eye, read: turn });
        }
        drop(s);
        // The picture's shown at once: the length means opening the video,
        // which takes a while longer on a hard disk.
        let secs = if timed {
            None
        } else {
            said();
            crate::clips::duration(&w.path)
        };
        let mut s = lock(shared);
        if current(&s) {
            s.busy.remove(&w.path);
            if let Some(t) = secs {
                s.secs.insert(w.path.clone(), t);
            }
        }
        drop(s);
        said();
    }
}

/// Which cards to read thumbnails for (the nearest to what's in view first)
/// and which to keep, by place: `tops` is where each card starts, `high`
/// how tall they are, and `view` the part of the page showing.
pub(super) fn nearby(tops: impl Iterator<Item = f32>, high: f32, view: (f32, f32)) -> (Vec<usize>, Vec<usize>) {
    let page = (view.1 - view.0).max(1.0);
    let mut keep: Vec<(usize, f32)> = tops
        .map(|y| (view.0 - (y + high)).max(y - view.1).max(0.0))
        .enumerate()
        .filter(|(_, far)| *far <= KEEP_PAGES * page)
        .collect();
    // (The ones in view stay in the page's order.)
    keep.sort_by(|a, b| a.1.total_cmp(&b.1));
    let read = keep.iter().take_while(|k| k.1 <= READ_PAGES * page).map(|k| k.0).collect();
    (read, keep.into_iter().map(|k| k.0).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Thousands of cards, four across: only those near what's showing.
    #[test]
    fn only_the_cards_nearby_have_thumbnails() {
        let (rows, high) = (650, 200.0);
        let tops = || (0..rows * 4).map(|n| (n / 4) as f32 * (high + 16.0));
        // At the top: what's in view first, in order.
        let (read, keep) = nearby(tops(), high, (0.0, 700.0));
        assert_eq!(read[..16], (0..16).collect::<Vec<_>>());
        assert!(read.len() <= 32 && keep.len() <= 52, "{} read, {} kept", read.len(), keep.len());
        // Half way down: the ones in view, then either side of it.
        let at = 300.0 * 216.0;
        let (read, keep) = nearby(tops(), high, (at, at + 700.0));
        assert_eq!(read[..4], [1200, 1201, 1202, 1203]);
        assert!(read.contains(&1190) && read.contains(&1220));
        assert!(read.iter().all(|n| keep.contains(n)));
        assert!(keep.len() <= 90, "{} kept", keep.len());
        assert!(!keep.contains(&0) && !keep.contains(&(rows * 4 - 1)));
        assert_eq!(nearby(std::iter::empty(), high, (0.0, 700.0)), (vec![], vec![]));
    }

    /// Read on the threads, let go of once it's far away, read again when
    /// it's back or its file changed; its length is kept.
    #[test]
    fn a_thumbnail_comes_goes_and_comes_back() {
        let file = unsafe { crate::clips::tests::tracks_file("thumbs", 1) };
        let mut t = Thumbs::new(HWND::default());
        let turn = |t: &Thumbs| lock(&t.shared).loaded.get(&file).map(|x| x.read);
        let wait = |t: &Thumbs, not: Option<u32>| {
            let started = std::time::Instant::now();
            let reading = |t: &Thumbs| lock(&t.shared).busy.contains_key(&file);
            while (reading(t) || turn(t).is_none_or(|n| Some(n) == not)) && started.elapsed().as_secs() < 20 {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            turn(t).filter(|&n| Some(n) != not).expect("never read")
        };
        let (read, keep) = ([(file.clone(), false)], [file.clone()]);
        t.near(&read, &keep, eyes::Eye::Right);
        let first = wait(&t, None);
        assert!((t.secs(&file).unwrap_or(0.0) - 2.0).abs() < 0.5, "{:?} long", t.secs(&file));
        // There already: not read again.
        t.near(&read, &keep, eyes::Eye::Right);
        assert!(lock(&t.shared).want.is_empty() && lock(&t.shared).busy.is_empty());
        // Scrolled away, among more than can stay.
        for n in 0..SPARE {
            let other = Thumb { px: None, size: 0, eye: None, read: 0 };
            lock(&t.shared).loaded.insert(PathBuf::from(format!("{n}.png")), other);
        }
        t.near(&[], &[], eyes::Eye::Right);
        assert!(lock(&t.shared).loaded.is_empty() && t.secs(&file).is_some());
        t.near(&read, &keep, eyes::Eye::Right);
        let back = wait(&t, Some(first));
        t.forget(&file);
        assert_eq!(t.secs(&file), None);
        t.near(&read, &keep, eyes::Eye::Right);
        wait(&t, Some(back));
        assert!(t.secs(&file).is_some());
        let _ = std::fs::remove_file(&file);
    }
}
