//! Work that hasn't been saved, kept so it can be brought back: Notepad's
//! text, Paint's picture, a snip or photo being marked up, a sound being
//! recorded. While a window has changes, a copy of them (its draft) is
//! written to `%APPDATA%\Cascade\drafts\<app>` a moment after each one.
//! Saving throws the draft away. Anything else leaves it there (a crash, the
//! PC restarting, or closing with Don't save), and the app's next window
//! offers it back in a strip of its own (see `apps::recover`).
//!
//! A draft is `<id>.json` (`Meta`) and what was in the window: `<id>.txt`,
//! or `<id>.png` with a small `<id>.thumb.png`. They're written on a thread
//! of their own, beside the last good copy and then swapped for it, so
//! there's always a whole one. Left alone, they go after `KEEP_DAYS`.

mod lock;

use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use lock::Lock;
use serde::{Deserialize, Serialize};

pub const NOTEPAD: &str = "notepad";
pub const PAINT: &str = "paint";
pub const SNIP: &str = "snip";
pub const PHOTO: &str = "photo";
pub const SOUND: &str = "sound";

/// How long a draft nobody asks for is kept, and how many an app keeps.
pub const KEEP_DAYS: u64 = 30;
const KEEP_MOST: usize = 20;
/// A draft is written this long after the last change...
const IDLE: Duration = Duration::from_millis(1000);
/// ...or this long after the first, when they don't stop coming.
const MOST: Duration = Duration::from_secs(8);
/// The longest side of a picture's small copy (pixels).
const THUMB: usize = 240;

/// What a draft says about itself.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Meta {
    pub id: String,
    /// The file it's a change to ("" for one never saved).
    pub path: String,
    /// That file's `stamp` when it was opened.
    pub stamp: u64,
    /// When it last changed (seconds since 1970).
    pub when: u64,
    /// A few words to know it by: a note's first line, a picture's size.
    pub preview: String,
    /// The extension of what was in the window ("" when it's the file itself).
    pub ext: String,
    /// It was closed with Don't save (not cut off).
    pub discarded: bool,
    /// The strip offering it was dismissed: it's only in the list now.
    pub seen: bool,
}

impl Meta {
    /// The file's name, or None for work never saved.
    pub fn name(&self) -> Option<String> {
        Path::new(&self.path).file_name().map(|n| n.to_string_lossy().into_owned())
    }

    pub fn time(&self) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(self.when)
    }

    /// The file it's a change to, if that's still as it was: saving over it
    /// loses nothing. None if it was never saved, or the file has since
    /// changed or gone (then it's saved as a new one).
    pub fn target(&self) -> Option<PathBuf> {
        let p = PathBuf::from(&self.path);
        (!self.path.is_empty() && self.stamp != 0 && stamp(&p) == self.stamp).then_some(p)
    }
}

/// What was in the window.
pub enum Body {
    Text(String),
    /// 0xAARRGGBB, top row first.
    Picture {
        px: Vec<u32>,
        w: i32,
        h: i32,
    },
    /// Nothing of its own: the work is in `Meta::path` already (a recording).
    InPlace,
}

/// A file's modified time, as a number to compare (0 if it isn't there).
pub fn stamp(path: &Path) -> u64 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as u64)
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn folder(app: &str) -> PathBuf {
    crate::config::dir().join("drafts").join(app)
}

fn part(app: &str, id: &str, ext: &str) -> PathBuf {
    folder(app).join(format!("{id}.{ext}"))
}

/// Ids come from file names and the command line: only our own shape is taken.
fn proper(id: &str) -> bool {
    !id.is_empty() && id.len() < 80 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Puts a file in place whole: written beside it, on the disk, then swapped in.
fn swap_in(to: &Path, write: impl FnOnce(&Path) -> bool) -> bool {
    let mut tmp = to.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let ok = write(&tmp)
        && std::fs::OpenOptions::new().write(true).open(&tmp).and_then(|f| f.sync_all()).is_ok()
        && std::fs::rename(&tmp, to).is_ok();
    if !ok {
        let _ = std::fs::remove_file(&tmp);
    }
    ok
}

fn write_meta(app: &str, m: &Meta) -> bool {
    let Ok(text) = serde_json::to_string(m) else { return false };
    swap_in(&part(app, &m.id, "json"), |p| std::fs::write(p, text).is_ok())
}

fn read_meta(app: &str, id: &str) -> Option<Meta> {
    let text = std::fs::read_to_string(part(app, id, "json")).ok()?;
    serde_json::from_str::<Meta>(&text).ok().filter(|m| m.id == id && ["", "txt", "png"].contains(&m.ext.as_str()))
}

/// The file holding what was in the window.
fn body_path(app: &str, m: &Meta) -> PathBuf {
    if m.ext.is_empty() {
        PathBuf::from(&m.path)
    } else {
        part(app, &m.id, &m.ext)
    }
}

/// A picture small enough for a row of the list.
fn thumb(px: &[u32], w: i32, h: i32) -> (Vec<u32>, i32, i32) {
    let (sw, sh) = (w.max(1) as usize, h.max(1) as usize);
    let k = (THUMB as f32 / sw.max(sh) as f32).min(1.0);
    let (dw, dh) = (((sw as f32 * k) as usize).max(1), ((sh as f32 * k) as usize).max(1));
    let bytes: Vec<u8> = px.iter().flat_map(|p| p.to_le_bytes()).collect();
    let small = crate::gfx::shrink(&bytes, sw, sh, dw, dh);
    (small.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect(), dw as i32, dh as i32)
}

/// Writes a draft: what was in the window first, then what it says of itself.
fn write(app: &str, m: &Meta, body: &Body) -> bool {
    let _ = std::fs::create_dir_all(folder(app));
    let to = body_path(app, m);
    let ok = match body {
        Body::Text(t) => swap_in(&to, |p| std::fs::write(p, t).is_ok()),
        Body::Picture { px, w, h } => {
            let (small, tw, th) = thumb(px, *w, *h);
            swap_in(&part(app, &m.id, "thumb.png"), |p| unsafe { crate::snip::save_image(p, &small, tw, th) });
            swap_in(&to, |p| unsafe { crate::snip::save_image(p, px, *w, *h) })
        }
        Body::InPlace => true,
    };
    ok && write_meta(app, m)
}

/// Throws a draft's files away.
fn erase(app: &str, id: &str) {
    for ext in ["json", "txt", "png", "thumb.png"] {
        let _ = std::fs::remove_file(part(app, id, ext));
    }
}

/// The drafts of `app` left behind by windows that are gone, newest first.
/// Those too old (or too many) go here.
pub fn left(app: &str) -> Vec<Meta> {
    left_by(app, now(), Lock::held)
}

fn left_by(app: &str, now: u64, held: impl Fn(&str) -> bool) -> Vec<Meta> {
    let mut found = Vec::new();
    for e in std::fs::read_dir(folder(app)).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let (id, ext) = name.split_once('.').unwrap_or((&name, ""));
        if !proper(id) || held(id) {
            continue;
        }
        if ext == "json" {
            match read_meta(app, id).filter(|m| body_path(app, m).is_file()) {
                Some(m) => found.push(m),
                None => erase(app, id),
            }
        } else if ext.ends_with("tmp") || !part(app, id, "json").is_file() {
            // Half a draft (cut off while it was first written).
            let _ = std::fs::remove_file(e.path());
        }
    }
    found.sort_by(|a, b| (b.when, &b.id).cmp(&(a.when, &a.id)));
    let mut at = 0;
    found.retain(|m| {
        at += 1;
        let keep = at <= KEEP_MOST && now.saturating_sub(m.when) < KEEP_DAYS * 86_400;
        if !keep {
            erase(app, &m.id);
        }
        keep
    });
    found
}

/// Throws a left-behind draft away (unless a window has it now).
pub fn forget(app: &str, id: &str) {
    if proper(id) && !Lock::held(id) {
        erase(app, id);
    }
}

/// The strip offering these was dismissed: they stay, in the list only.
pub fn dismiss(app: &str, list: &mut [Meta]) {
    for m in list.iter_mut().filter(|m| !m.seen) {
        m.seen = true;
        if !Lock::held(&m.id) {
            write_meta(app, m);
        }
    }
}

/// A draft's text.
pub fn text(app: &str, m: &Meta) -> Option<String> {
    std::fs::read_to_string(body_path(app, m)).ok()
}

/// A draft's picture (0xAARRGGBB, not premultiplied) and its size.
pub fn picture(app: &str, m: &Meta) -> Option<(Vec<u32>, i32, i32)> {
    straight(&body_path(app, m))
}

/// Its small copy, premultiplied BGRA bytes, to draw.
pub fn thumbnail(app: &str, m: &Meta) -> Option<(Vec<u8>, u32, u32)> {
    crate::viewer::load_pixels(&part(app, &m.id, "thumb.png"))
}

fn straight(path: &Path) -> Option<(Vec<u32>, i32, i32)> {
    let (px, w, h) = crate::viewer::load_pixels(path)?;
    let out = px
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| {
            let a = c[3] as u32;
            let un = |v: u8| (v as u32 * 255 + a / 2).checked_div(a).unwrap_or(0).min(255);
            (a << 24) | (un(c[2]) << 16) | (un(c[1]) << 8) | un(c[0])
        })
        .collect();
    Some((out, w as i32, h as i32))
}

type Job = (Meta, Body);

/// One window's draft: told of each change, it says when there's something
/// to write (`due`), and writes it without holding the window up.
pub struct Keeper {
    app: &'static str,
    /// The draft this window has, once it has one.
    held: Option<(String, Lock)>,
    writer: Option<(Sender<Job>, JoinHandle<()>)>,
    /// The first and last changes not written yet.
    changed: Option<(Instant, Instant)>,
}

impl Keeper {
    pub fn new(app: &'static str) -> Keeper {
        Keeper { app, held: None, writer: None, changed: None }
    }

    /// What's in the window changed.
    pub fn touch(&mut self) {
        let now = Instant::now();
        self.changed = Some((self.changed.map_or(now, |c| c.0), now));
    }

    /// Whether there are changes that have waited long enough to be written.
    pub fn due(&self) -> bool {
        self.changed.is_some_and(|(first, last)| last.elapsed() >= IDLE || first.elapsed() >= MOST)
    }

    /// Whether there are any changes not written yet.
    pub fn behind(&self) -> bool {
        self.changed.is_some()
    }

    /// Writes the draft: `path` and `base` are the file it's a change to and
    /// its `stamp`, `preview` a few words to know it by.
    pub fn keep(&mut self, path: Option<&PathBuf>, base: u64, preview: String, body: Body) {
        self.changed = None;
        if self.held.is_none() {
            static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let id = format!("{}-{}-{n}", now(), std::process::id());
            let Some(lock) = Lock::take(&id) else { return };
            self.held = Some((id, lock));
        }
        let Some((id, _)) = &self.held else { return };
        let ext = match body {
            Body::Text(_) => "txt",
            Body::Picture { .. } => "png",
            Body::InPlace => "",
        };
        let meta = Meta {
            id: id.clone(),
            path: path.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
            stamp: base,
            when: now(),
            preview,
            ext: ext.into(),
            discarded: false,
            seen: false,
        };
        let app = self.app;
        let (tx, _) = self.writer.get_or_insert_with(|| {
            let (tx, rx) = channel::<Job>();
            let worker = std::thread::spawn(move || {
                com();
                while let Ok(mut job) = rx.recv() {
                    // Only the newest matters.
                    while let Ok(next) = rx.try_recv() {
                        job = next;
                    }
                    if !write(app, &job.0, &job.1) {
                        crate::config::log(&format!("drafts: couldn't keep the {app} draft"));
                    }
                }
            });
            (tx, worker)
        });
        let _ = tx.send((meta, body));
    }

    /// Waits for what was handed to `keep` to be on the disk (before asking
    /// a question, or as Windows shuts down).
    pub fn finish(&mut self) {
        if let Some((tx, worker)) = self.writer.take() {
            drop(tx);
            let _ = worker.join();
        }
    }

    /// It was saved, or there's nothing worth keeping: the draft goes.
    pub fn saved(&mut self) {
        self.changed = None;
        self.finish();
        if let Some((id, _lock)) = self.held.take() {
            erase(self.app, &id);
        }
    }

    /// The window lets its work go unsaved (Don't save): the draft stays
    /// behind, to be brought back if that was a mistake.
    pub fn let_go(&mut self) {
        self.changed = None;
        self.finish();
        if let Some((id, _lock)) = self.held.take() {
            if let Some(mut m) = read_meta(self.app, &id) {
                m.discarded = true;
                write_meta(self.app, &m);
            }
        }
    }

    /// Takes over a draft left behind, for this window to carry on with.
    /// None if it's gone, or another window has it.
    pub fn adopt(&mut self, id: &str) -> Option<Meta> {
        if !proper(id) {
            return None;
        }
        let lock = Lock::take(id)?;
        let mut m = read_meta(self.app, id)?;
        // Cut off again before anything changes, it's offered again.
        m.discarded = false;
        m.seen = false;
        write_meta(self.app, &m);
        self.saved();
        self.held = Some((id.to_string(), lock));
        Some(m)
    }

    /// Gives an adopted draft back as it was (it couldn't be read).
    pub fn put_back(&mut self) {
        self.changed = None;
        self.finish();
        self.held = None;
    }
}

/// Windows' picture encoder needs COM on the thread that uses it.
fn com() {
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An app of its own for each test, its folder gone afterwards.
    struct Scratch(&'static str);

    impl Scratch {
        fn new(name: &str) -> Scratch {
            Scratch(format!("test-{name}-{}", std::process::id()).leak())
        }

        fn keep(&self, text: &str) -> Keeper {
            let mut k = Keeper::new(self.0);
            k.touch();
            k.keep(None, 0, text.into(), Body::Text(text.into()));
            k.finish();
            k
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(folder(self.0));
        }
    }

    #[test]
    fn a_window_that_goes_down_leaves_its_draft() {
        let s = Scratch::new("crash");
        let mut k = s.keep("one");
        k.keep(None, 0, "two".into(), Body::Text("two\r\nlines".into()));
        k.finish();
        // Not offered while its window is there.
        assert!(left(s.0).is_empty());
        drop(k);
        let found = left(s.0);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].preview.as_str(), found[0].discarded, found[0].seen), ("two", false, false));
        assert_eq!(text(s.0, &found[0]).as_deref(), Some("two\r\nlines"));
    }

    #[test]
    fn saving_throws_it_away_and_not_saving_keeps_it() {
        let s = Scratch::new("saved");
        s.keep("kept safe").saved();
        assert!(left(s.0).is_empty());
        assert_eq!(std::fs::read_dir(folder(s.0)).unwrap().count(), 0);
        s.keep("by mistake").let_go();
        assert!(left(s.0)[0].discarded);
    }

    #[test]
    fn one_window_takes_it_over() {
        let s = Scratch::new("adopt");
        s.keep("mine").let_go();
        let mut list = left(s.0);
        dismiss(s.0, &mut list);
        assert!(left(s.0)[0].seen);
        let id = list[0].id.clone();
        let (mut a, mut b) = (Keeper::new(s.0), Keeper::new(s.0));
        assert_eq!(a.adopt(&id).map(|m| m.preview), Some("mine".into()));
        assert!(b.adopt(&id).is_none() && left(s.0).is_empty());
        // It can't be thrown away under it either.
        forget(s.0, &id);
        // Going down now, it's offered afresh.
        drop(a);
        let found = left(s.0);
        assert_eq!((found.len(), found[0].seen, found[0].discarded), (1, false, false));
        forget(s.0, &id);
        assert!(left(s.0).is_empty());
        assert!(b.adopt("../../config").is_none());
    }

    #[test]
    fn old_ones_and_halves_go() {
        let s = Scratch::new("old");
        for i in 0..KEEP_MOST + 3 {
            drop(s.keep(&i.to_string()));
        }
        std::fs::write(part(s.0, "1-1-1", "txt"), "no json").unwrap();
        std::fs::write(folder(s.0).join("1-1-2.json.tmp"), "{").unwrap();
        std::fs::write(part(s.0, "1-1-3", "json"), "not json").unwrap();
        assert_eq!(left(s.0).len(), KEEP_MOST);
        assert_eq!(std::fs::read_dir(folder(s.0)).unwrap().count(), 2 * KEEP_MOST);
        assert!(left_by(s.0, now() + KEEP_DAYS * 86_400 + 60, |_| false).is_empty());
        assert_eq!(std::fs::read_dir(folder(s.0)).unwrap().count(), 0);
    }

    #[test]
    fn a_file_is_saved_over_only_as_it_was() {
        let file = std::env::temp_dir().join(format!("cascade-draft-{}.txt", std::process::id()));
        std::fs::write(&file, "a").unwrap();
        let path = file.to_string_lossy().into_owned();
        let m = Meta { path, stamp: stamp(&file), ..Default::default() };
        assert_eq!(m.target().as_ref(), Some(&file));
        assert_eq!(Meta { stamp: m.stamp + 5, ..m.clone() }.target(), None);
        let _ = std::fs::remove_file(&file);
        assert_eq!(m.target(), None);
        assert_eq!(Meta::default().target(), None);
    }

    #[test]
    fn a_picture_comes_back_as_it_was() {
        let s = Scratch::new("picture");
        com();
        let px: Vec<u32> = (0..600 * 20).map(|i| 0xFF00_0000 | i * 37).collect();
        let mut k = Keeper::new(s.0);
        k.keep(None, 0, "600".into(), Body::Picture { px: px.clone(), w: 600, h: 20 });
        k.finish();
        drop(k);
        let found = left(s.0);
        assert_eq!(picture(s.0, &found[0]), Some((px, 600, 20)));
        assert_eq!(thumbnail(s.0, &found[0]).map(|t| (t.1, t.2)), Some((240, 8)));
    }
}
