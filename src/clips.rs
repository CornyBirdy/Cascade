//! Saved game clips and recordings (see `capture`): the small file beside
//! each, finding them all, and cutting one shorter. Used by the capture
//! helper (writing the side file) and by the Clips app (`apps::clips`).
//!
//! Cutting copies the picture and sound as they are, from the keyframe at or
//! before the start (a keyframe comes every second), so it takes a moment
//! and loses nothing.

use std::collections::HashMap;
use std::fs::{DirEntry, Metadata};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::highlight::Highlight;
use serde::{Deserialize, Serialize};
use windows::core::{Interface, Result, GUID, HSTRING};
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;

/// The `.json` beside a clip.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Side {
    #[serde(default)]
    pub game: String,
    /// "clip" (saved from the replay) or "recording" (the record key).
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub codec: String,
    /// The sound tracks' names, in the file's order.
    #[serde(default)]
    pub audio_tracks: Vec<String>,
    /// Bookmarks, in seconds from the start.
    #[serde(default)]
    pub bookmarks: Vec<f64>,
    /// What the game said happened in it (see `highlight`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub highlights: Vec<Highlight>,
    /// Starred in Clips (the Favourites chip).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub favorite: bool,
    /// How loud each app's track plays in Clips (by name; those not here
    /// are at full), as set in its Sound mixer: what's heard and saved.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub volumes: std::collections::BTreeMap<String, f32>,
}

impl Side {
    pub fn path_for(clip: &Path) -> PathBuf {
        clip.with_extension("json")
    }

    pub fn load(clip: &Path) -> Option<Side> {
        serde_json::from_str(&std::fs::read_to_string(Self::path_for(clip)).ok()?).ok()
    }

    pub fn save(&self, clip: &Path) {
        if let Ok(text) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(Self::path_for(clip), text);
        }
    }

    /// The bookmarks and highlights of the part from `from` to `to` seconds, counted from `from`.
    pub fn cut(&self, from: f64, to: f64) -> Side {
        let mut s = self.clone();
        s.bookmarks = self
            .bookmarks
            .iter()
            .filter(|&&b| b >= from && b <= to)
            .map(|&b| ((b - from) * 10.0).round() / 10.0)
            .collect();
        s.highlights = crate::highlight::cut(&self.highlights, from, to);
        s
    }
}

/// One clip in the gallery.
#[derive(Clone, Debug)]
pub struct Clip {
    pub path: PathBuf,
    /// The game (its folder's name, or the side file's).
    pub game: String,
    pub side: Side,
    pub modified: SystemTime,
    pub bytes: u64,
}

impl Clip {
    /// The clip at `path`, in the game's folder `folder`.
    pub fn of(path: PathBuf, folder: &str, m: &Metadata, side: Side) -> Clip {
        Clip {
            path,
            game: if side.game.is_empty() { folder.to_string() } else { side.game.clone() },
            side,
            modified: m.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            bytes: m.len(),
        }
    }

    pub fn name(&self) -> String {
        self.path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    }

    pub fn is_recording(&self) -> bool {
        self.side.kind == "recording"
    }
}

fn is_video(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("mp4"))
}

/// What a folder's own listing says of one of its files. Asking the file
/// itself means going to it on the disk, and a hard disk takes about 10 ms to
/// get to each: with thousands of them, half a minute.
fn meta(e: &DirEntry) -> Option<Metadata> {
    let m = e.metadata().ok()?;
    if m.file_type().is_symlink() {
        return std::fs::metadata(e.path()).ok();
    }
    Some(m)
}

/// The files and folders in `dir`, each with what the listing says of it.
fn entries(dir: &Path) -> impl Iterator<Item = (PathBuf, Metadata)> {
    std::fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|e| Some((e.path(), meta(&e)?)))
}

/// The clips' side files as they were last read, so that only new and changed
/// ones are opened. Kept in Cascade's folder.
#[derive(Default, Serialize, Deserialize)]
pub struct Sides {
    /// By the side file's path: when it was changed, how big it was, what's in it.
    seen: HashMap<PathBuf, (u64, u64, Side)>,
    /// How many were opened in the last reading.
    #[serde(skip)]
    pub opened: usize,
}

impl Sides {
    fn file() -> PathBuf {
        crate::config::dir().join("clips-seen.json")
    }

    pub fn load() -> Sides {
        std::fs::read(Self::file()).ok().and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_default()
    }

    pub fn len(&self) -> usize {
        self.seen.len()
    }

    pub fn save(&self) {
        // Written beside it, then put in its place: another Clips may be reading it.
        let to = Self::file();
        let part = to.with_extension(format!("{}.part", std::process::id()));
        let written = serde_json::to_vec(self).is_ok_and(|t| std::fs::write(&part, t).is_ok());
        if !written || std::fs::rename(&part, &to).is_err() {
            let _ = std::fs::remove_file(&part);
        }
    }

    /// The side file `path`, which its folder's listing has as `m`.
    fn get(&mut self, path: PathBuf, m: &Metadata, was: &mut HashMap<PathBuf, (u64, u64, Side)>) -> Side {
        let changed = m.modified().ok().and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok());
        let (changed, bytes) = (changed.map_or(0, |d| d.as_nanos() as u64), m.len());
        let side = match was.remove(&path) {
            Some((c, b, side)) if (c, b) == (changed, bytes) => side,
            _ => {
                self.opened += 1;
                match std::fs::read_to_string(&path) {
                    Ok(t) => serde_json::from_str(&t).unwrap_or_default(),
                    // (In use just now, say: asked again next time.)
                    Err(_) => return Side::default(),
                }
            }
        };
        self.seen.insert(path, (changed, bytes, side.clone()));
        side
    }
}

/// Every clip in `root` and its games' folders, the newest first.
#[cfg(test)]
pub fn list(root: &Path) -> Vec<Clip> {
    list_with(root, &mut Sides::default())
}

/// The same, with the side files read before in `sides` (which has those
/// there now when it's done).
pub fn list_with(root: &Path, sides: &mut Sides) -> Vec<Clip> {
    let mut out = Vec::new();
    let mut was = std::mem::take(&mut sides.seen);
    sides.opened = 0;
    let mut folder = |files: Vec<(PathBuf, Metadata)>, game: &str| {
        // (Windows' names are the same in capitals or not.)
        let key = |p: &Path| p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        let (videos, others): (Vec<_>, Vec<_>) = files.into_iter().partition(|(p, _)| is_video(p));
        let beside: HashMap<String, (PathBuf, Metadata)> = others.into_iter().map(|f| (key(&f.0), f)).collect();
        for (p, m) in videos {
            let side = beside.get(&key(&Side::path_for(&p)));
            let side = side.map(|(s, m)| sides.get(s.clone(), m, &mut was)).unwrap_or_default();
            out.push(Clip::of(p, game, &m, side));
        }
    };
    let mut loose = Vec::new();
    for (p, m) in entries(root) {
        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        // The timeline (`.timeline`); screenshots and exports have folders of
        // their own (not games).
        if name.starts_with('.') || name == SHOTS || name == EXPORTS {
            continue;
        }
        if m.is_dir() {
            folder(entries(&p).filter(|(_, m)| m.is_file()).collect(), &name);
        } else {
            loose.push((p, m));
        }
    }
    folder(loose, "");
    out.sort_by_key(|c| std::cmp::Reverse(c.modified));
    out
}

/// The clips folder's folder of screenshots (a folder in it for each game)
/// and of exports (copies made smaller to share, see `clipexport`).
pub const SHOTS: &str = "Screenshots";
pub const EXPORTS: &str = "Exports";

/// A name safe for a file or folder ("Game" if nothing's left of it).
pub fn file_safe(name: &str) -> String {
    let s: String = name.chars().map(|c| if "<>:\"/\\|?*".contains(c) || c.is_control() { ' ' } else { c }).collect();
    let s = s.trim().trim_end_matches('.').to_string();
    if s.is_empty() {
        "Game".into()
    } else {
        s
    }
}

/// Where a new screenshot of `game` goes: Screenshots\<game>\<game> <date time>.png
/// in the clips folder `root` (the folder is made).
pub fn shot_path(root: &Path, game: &str) -> PathBuf {
    let game = file_safe(game);
    let dir = root.join(SHOTS).join(&game);
    let _ = std::fs::create_dir_all(&dir);
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    let base =
        format!("{game} {:04}-{:02}-{:02} {:02}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond);
    let mut p = dir.join(format!("{base}.png"));
    let mut n = 2;
    while p.exists() {
        p = dir.join(format!("{base} ({n}).png"));
        n += 1;
    }
    p
}

/// Where an export of `clip` goes: Exports\<clip's name> (<label>).mp4 in the clips folder.
pub fn export_path(root: &Path, name: &str, label: &str) -> PathBuf {
    let dir = root.join(EXPORTS);
    let _ = std::fs::create_dir_all(&dir);
    let base = format!("{} ({label})", file_safe(name));
    let mut p = dir.join(format!("{base}.mp4"));
    let mut n = 2;
    while p.exists() {
        p = dir.join(format!("{base} {n}.mp4"));
        n += 1;
    }
    p
}

/// One screenshot in the gallery.
#[derive(Clone, Debug)]
pub struct Shot {
    pub path: PathBuf,
    pub game: String,
    pub modified: SystemTime,
    /// (Its `twin`'s too.)
    pub bytes: u64,
    /// Of a VR one that holds both eyes' views: SteamVR's other file of the
    /// same moment, with one eye's (see `twin`). It isn't shown, and goes
    /// where this one goes.
    pub twin: Option<PathBuf>,
}

impl Shot {
    pub fn name(&self) -> String {
        shot_name(&self.path)
    }

    /// A screenshot's entry, if `p` is one.
    pub fn of(p: &Path) -> Option<Shot> {
        if !is_picture(p) {
            return None;
        }
        let mut shot = Self::with(p, &std::fs::metadata(p).ok()?)?;
        shot.pair(|f| f.exists().then(|| f.to_path_buf()));
        Some(shot)
    }

    /// Finds its twin, `find` being how a file is looked for.
    fn pair(&mut self, find: impl Fn(&Path) -> Option<PathBuf>) {
        self.twin = twin(&self.path, find);
        if let Some(m) = self.twin.as_ref().and_then(|t| std::fs::metadata(t).ok()) {
            self.bytes += m.len();
        }
    }

    /// The same, `m` being what's known of the file.
    fn with(p: &Path, m: &Metadata) -> Option<Shot> {
        if !is_picture(p) {
            return None;
        }
        let game = p
            .parent()
            .filter(|d| d.file_name().is_some_and(|n| n != SHOTS))
            .and_then(|d| d.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        Some(Shot {
            path: p.to_path_buf(),
            game,
            modified: m.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            bytes: m.len(),
            twin: None,
        })
    }
}

/// What the name of a VR screenshot with both eyes' views ends with.
/// SteamVR saves two files of each: “20221005164632_1.jpg” with one eye's
/// view, and “20221005164632_1_vr.jpg” with both side by side.
pub const BOTH_EYES: &str = "_vr";

/// The name of the screenshot `p` up to `BOTH_EYES`, if it ends with that.
pub fn both_eyes(p: &Path) -> Option<String> {
    let stem = p.file_stem().filter(|_| is_picture(p))?.to_str()?;
    let (name, end) = stem.split_at_checked(stem.len().checked_sub(BOTH_EYES.len())?)?;
    (end.eq_ignore_ascii_case(BOTH_EYES) && !name.is_empty()).then(|| name.to_string())
}

/// A name Steam gives (“20221005164632_1”) as the import calls it (“<game>
/// 2022-10-05 16-46-32”), and which of that second's it is.
fn imported_name(game: &str, stem: &str) -> Option<(String, u32)> {
    crate::clipimport::scan::steam_shot(stem)?;
    let (rest, n) = stem.rsplit_once('_')?;
    let at = rest.rsplit('_').next()?;
    let (d, t) = at.split_at_checked(8)?;
    let day = format!("{}-{}-{} {}-{}-{}", &d[..4], &d[4..6], &d[6..], &t[..2], &t[2..4], &t[4..]);
    Some((format!("{game} {day}"), n.parse().ok()?))
}

/// The folder a screenshot is in, its game's.
fn folder_of(p: &Path) -> Option<&str> {
    p.parent()?.file_name()?.to_str().filter(|n| *n != SHOTS)
}

/// A screenshot's name as it's shown.
pub fn shot_name(p: &Path) -> String {
    let Some(name) = both_eyes(p) else {
        return p.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    };
    folder_of(p).and_then(|g| imported_name(g, &name)).map_or(name, |n| n.0)
}

/// The file with one eye's view of the moment that the screenshot `p` holds
/// both eyes' of, if `find` finds it beside it: under Steam's name, or the
/// one the import gives it. (Not if something's drawn on it: that would be
/// out of sight.)
pub fn twin(p: &Path, find: impl Fn(&Path) -> Option<PathBuf>) -> Option<PathBuf> {
    let name = both_eyes(p)?;
    let imported = folder_of(p).and_then(|g| imported_name(g, &name)).map(|(name, n)| match n {
        0 | 1 => name,
        n => format!("{name} ({n})"),
    });
    let ext = p.extension()?.to_str()?;
    let names = std::iter::once(name).chain(imported);
    names.flat_map(|n| [ext, "jpg", "png", "jpeg"].map(|e| p.with_file_name(format!("{n}.{e}")))).find_map(|f| {
        let mut drawn = f.clone().into_os_string();
        drawn.push(".json");
        find(&f).filter(|_| find(Path::new(&drawn)).is_none())
    })
}

fn is_picture(p: &Path) -> bool {
    p.extension().is_some_and(|e| ["png", "jpg", "jpeg"].iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// Every screenshot in the clips folder's Screenshots (and its games'
/// folders), the newest first. A VR one that's in two files is there once.
pub fn shots(root: &Path) -> Vec<Shot> {
    let mut files = Vec::new();
    for (p, m) in entries(&root.join(SHOTS)) {
        if m.is_dir() {
            files.extend(entries(&p));
        } else {
            files.push((p, m));
        }
    }
    let mut out: Vec<Shot> = files.iter().filter_map(|(p, m)| Shot::with(p, m)).collect();
    if out.iter().any(|s| both_eyes(&s.path).is_some()) {
        // (Names that differ only in case are the same file's.)
        let key = |p: &Path| p.to_string_lossy().to_lowercase();
        let there: HashMap<String, &PathBuf> = files.iter().map(|(p, _)| (key(p), p)).collect();
        out.iter_mut().for_each(|s| s.pair(|f| there.get(&key(f)).map(|p| p.to_path_buf())));
        let twins: std::collections::HashSet<PathBuf> = out.iter().filter_map(|s| s.twin.clone()).collect();
        out.retain(|s| !twins.contains(&s.path));
    }
    out.sort_by_key(|s| std::cmp::Reverse(s.modified));
    out
}

/// One of the gallery's: a clip or a screenshot, by its place in its list.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Item {
    Clip(usize),
    Shot(usize),
}

/// `clips` and `shots` (each the newest first) as one list, the newest first.
pub fn newest_first(clips: &[Clip], shots: &[Shot]) -> Vec<Item> {
    let mut out = Vec::with_capacity(clips.len() + shots.len());
    let (mut c, mut s) = (0, 0);
    while c < clips.len() || s < shots.len() {
        let clip = match (clips.get(c), shots.get(s)) {
            (Some(a), Some(b)) => a.modified >= b.modified,
            (a, _) => a.is_some(),
        };
        if clip {
            out.push(Item::Clip(c));
            c += 1;
        } else {
            out.push(Item::Shot(s));
            s += 1;
        }
    }
    out
}

/// The day `t` was here (days since 1970-01-01).
pub fn local_day(t: SystemTime) -> i64 {
    let utc = t.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    crate::calendar::to_local(utc).div_euclid(86_400)
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// A day in words: "Today", "Yesterday", "14 November 2026" (both days
/// since 1970-01-01).
pub fn day_words(day: i64, today: i64) -> String {
    if day == today - 1 {
        return "Yesterday".into();
    }
    if day >= today {
        return "Today".into();
    }
    let (y, m, d) = crate::ics::civil_from_days(day);
    format!("{d} {} {y}", MONTHS[(m as usize + 11) % 12])
}

/// The gallery's heading for something made on `day`, `today` being today
/// (both days since 1970-01-01): closer together the nearer it is. Weeks
/// start on Monday.
pub fn time_frame(day: i64, today: i64) -> String {
    // (1970-01-01 was a Thursday.)
    let monday = today - (today + 3).rem_euclid(7);
    let ((y, m, _), (ty, tm, _)) = (crate::ics::civil_from_days(day), crate::ics::civil_from_days(today));
    match day {
        d if d >= today => "Today".into(),
        d if d == today - 1 => "Yesterday".into(),
        d if d >= monday => "Earlier this week".into(),
        d if d >= monday - 7 => "Last week".into(),
        _ if (y, m) == (ty, tm) => "Earlier this month".into(),
        _ => format!("{} {y}", MONTHS[(m as usize + 11) % 12]),
    }
}

/// A picture file's size, without reading its pixels (COM must be started).
pub fn picture_size(path: &Path) -> Option<(u32, u32)> {
    use windows::Win32::Graphics::Imaging::*;
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let read = windows::Win32::Foundation::GENERIC_READ;
        let file = HSTRING::from(path.as_os_str());
        let dec = wic.CreateDecoderFromFilename(&file, None, read, WICDecodeMetadataCacheOnDemand).ok()?;
        let (mut w, mut h) = (0u32, 0u32);
        dec.GetFrame(0).ok()?.GetSize(&mut w, &mut h).ok()?;
        Some((w, h))
    }
}

/// A picture file's pixels (BGRA) and size, as it is (COM must be started).
pub fn load_picture(path: &Path) -> Option<(Vec<u32>, u32, u32)> {
    use windows::Win32::Graphics::Imaging::*;
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let dec = wic
            .CreateDecoderFromFilename(
                &HSTRING::from(path.as_os_str()),
                None,
                windows::Win32::Foundation::GENERIC_READ,
                WICDecodeMetadataCacheOnDemand,
            )
            .ok()?;
        let frame = dec.GetFrame(0).ok()?;
        let bgra = WICConvertBitmapSource(&GUID_WICPixelFormat32bppPBGRA, &frame).ok()?;
        let (mut w, mut h) = (0u32, 0u32);
        bgra.GetSize(&mut w, &mut h).ok()?;
        if w == 0 || h == 0 || w > 16384 || h > 16384 {
            return None;
        }
        let mut px = vec![0u32; w as usize * h as usize];
        let bytes = std::slice::from_raw_parts_mut(px.as_mut_ptr() as *mut u8, px.len() * 4);
        bgra.CopyPixels(std::ptr::null(), w * 4, bytes).ok()?;
        Some((px, w, h))
    }
}

/// The picture at `secs` of a video (the frame showing then), as BGRA
/// pixels (opaque) and its size. Media Foundation must be started.
pub fn frame_at(path: &Path, secs: f64) -> Option<(Vec<u32>, u32, u32)> {
    let mut frames = Frames::open(path, None)?;
    if secs > 0.0 {
        frames.seek(secs)?;
    }
    // From the keyframe before it, frame by frame to the one showing at `secs`.
    let mut last = None;
    for _ in 0..2000 {
        let Some(f) = frames.next()? else { break };
        let there = f.end > secs.max(0.0);
        last = Some(f);
        if there {
            break;
        }
    }
    frames.pixels(&last?)
}

/// A video's pictures one after another, from anywhere in it (no sound).
/// It holds the file open. Media Foundation must be started.
pub struct Frames {
    reader: IMFSourceReader,
    /// A row's pixels, and what's to be seen of the picture (x, y, w, h).
    w: u32,
    area: (u32, u32, u32, u32),
}

/// One of them, and when it shows, in seconds.
pub struct Frame {
    pub at: f64,
    pub end: f64,
    sample: IMFSample,
}

const PICTURE: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

impl Frames {
    /// `fit`: pictures made small enough to go in a square this big, if
    /// Windows' video processor will (otherwise they're their own size).
    pub fn open(path: &Path, fit: Option<u32>) -> Option<Frames> {
        unsafe {
            fit.and_then(|side| Self::open_as(path, Some(side)).ok()).or_else(|| Self::open_as(path, None).ok())
        }
    }

    unsafe fn open_as(path: &Path, fit: Option<u32>) -> Result<Frames> {
        let mut attrs: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attrs, 1)?;
        let attrs = attrs.ok_or_else(windows::core::Error::empty)?;
        // (Only the advanced one changes the size.)
        let processing = match fit {
            Some(_) => &MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING,
            None => &MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING,
        };
        attrs.SetUINT32(processing, 1)?;
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), &attrs)?;
        reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
        reader.SetStreamSelection(PICTURE, true)?;
        let want = MFCreateMediaType()?;
        want.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        want.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
        if let Some(side) = fit {
            let size = reader.GetNativeMediaType(PICTURE, 0)?.GetUINT64(&MF_MT_FRAME_SIZE)?;
            let (w, h) = fitted((size >> 32) as u32, size as u32, side);
            want.SetUINT64(&MF_MT_FRAME_SIZE, ((w as u64) << 32) | h as u64)?;
            want.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)?;
        }
        reader.SetCurrentMediaType(PICTURE, None, &want)?;
        let t = reader.GetCurrentMediaType(PICTURE)?;
        let size = t.GetUINT64(&MF_MT_FRAME_SIZE)?;
        let (w, h) = ((size >> 32) as u32, size as u32);
        // What's to be seen of it (a 1080-line picture is decoded 1088 high).
        let area = aperture(&t).or_else(|| {
            // The type it's turned into doesn't always say: the file's own does.
            if fit.is_some() {
                return None;
            }
            let own = reader.GetNativeMediaType(PICTURE, 0).ok()?;
            let size = own.GetUINT64(&MF_MT_FRAME_SIZE).ok()?;
            let (ow, oh) = ((size >> 32) as u32, size as u32);
            aperture(&own).or((padded(ow, w) && padded(oh, h)).then_some((0, 0, ow, oh)))
        });
        let (x, y, aw, ah) = area.unwrap_or((0, 0, w, h));
        let seen = (x, y, aw.min(w.saturating_sub(x)), ah.min(h.saturating_sub(y)));
        Ok(Frames { reader, w, area: seen })
    }

    /// The next picture is the keyframe at or before `secs`.
    pub fn seek(&mut self, secs: f64) -> Option<()> {
        let at = (secs.max(0.0) * 1e7) as i64;
        unsafe { self.reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(at)).ok() }
    }

    /// The next picture: Some(None) at the end, None if it can't be read.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Option<Option<Frame>> {
        loop {
            let (mut flags, mut ts) = (0u32, 0i64);
            let mut sample: Option<IMFSample> = None;
            unsafe {
                self.reader.ReadSample(PICTURE, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut sample)).ok()?;
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                return Some(None);
            }
            let Some(sample) = sample else { continue };
            let dur = unsafe { sample.GetSampleDuration() }.unwrap_or(0);
            return Some(Some(Frame { at: ts as f64 / 1e7, end: (ts + dur) as f64 / 1e7, sample }));
        }
    }

    /// A picture's pixels (BGRA, opaque) and its size.
    pub fn pixels(&self, f: &Frame) -> Option<(Vec<u32>, u32, u32)> {
        let (ax, ay, aw, ah) = self.area;
        let mut px = vec![0u32; aw as usize * ah as usize];
        unsafe {
            let buf = f.sample.ConvertToContiguousBuffer().ok()?;
            // A 2D buffer says where its rows start and how far apart they are
            // (bottom-up pictures have them backwards); otherwise rows are packed.
            if let Ok(b2) = buf.cast::<IMF2DBuffer>() {
                let (mut scan0, mut pitch) = (std::ptr::null_mut::<u8>(), 0i32);
                b2.Lock2D(&mut scan0, &mut pitch).ok()?;
                for y in 0..ah as usize {
                    let row = scan0.offset((y as isize + ay as isize) * pitch as isize) as *const u32;
                    let row = std::slice::from_raw_parts(row.add(ax as usize), aw as usize);
                    px[y * aw as usize..][..aw as usize].copy_from_slice(row);
                }
                let _ = b2.Unlock2D();
            } else {
                let (mut at, mut len) = (std::ptr::null_mut::<u8>(), 0u32);
                buf.Lock(&mut at, None, Some(&mut len)).ok()?;
                let data = std::slice::from_raw_parts(at as *const u32, len as usize / 4);
                for y in 0..ah as usize {
                    let from = (y + ay as usize) * self.w as usize + ax as usize;
                    if let Some(row) = data.get(from..from + aw as usize) {
                        px[y * aw as usize..][..aw as usize].copy_from_slice(row);
                    }
                }
                let _ = buf.Unlock();
            }
        }
        for p in &mut px {
            *p |= 0xFF00_0000;
        }
        Some((px, aw, ah))
    }
}

/// The part of a video's pictures to be seen (x, y, w, h), if its type says.
unsafe fn aperture(t: &IMFMediaType) -> Option<(u32, u32, u32, u32)> {
    let mut area = MFVideoArea::default();
    let blob =
        std::slice::from_raw_parts_mut(&mut area as *mut MFVideoArea as *mut u8, std::mem::size_of::<MFVideoArea>());
    t.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, blob, None).ok()?;
    let (w, h) = (area.Area.cx, area.Area.cy);
    (w > 0 && h > 0).then(|| (area.OffsetX.value.max(0) as u32, area.OffsetY.value.max(0) as u32, w as u32, h as u32))
}

/// Whether `decoded` is `own` filled up to the codec's blocks (16, or 64 for AV1 and HEVC).
fn padded(own: u32, decoded: u32) -> bool {
    own > 0 && own <= decoded && decoded - own < 64
}

/// A picture `w` by `h` made to go in a square `side` big, its shape kept
/// (never made bigger; even, as the video processor likes them).
fn fitted(w: u32, h: u32, side: u32) -> (u32, u32) {
    let k = (side as f64 / w.max(h).max(1) as f64).min(1.0);
    let even = |v: u32| (((v as f64 * k / 2.0).round() as u32) * 2).max(2);
    (even(w), even(h))
}

/// A name for a new file beside `path`: "<stem> <label>.mp4", or with (2), (3)...
pub fn beside(path: &Path, label: &str) -> PathBuf {
    let dir = path.parent().unwrap_or(Path::new("."));
    let stem = path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut p = dir.join(format!("{stem} {label}.mp4"));
    let mut n = 2;
    while p.exists() {
        p = dir.join(format!("{stem} {label} ({n}).mp4"));
        n += 1;
    }
    p
}

/// A clip renamed (its side file goes with it); the new path.
pub fn rename(path: &Path, name: &str) -> std::io::Result<PathBuf> {
    let clean: String = name.chars().filter(|c| !"<>:\"/\\|?*".contains(*c) && !c.is_control()).collect();
    let clean = clean.trim().trim_end_matches('.');
    if clean.is_empty() {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "no name"));
    }
    let to = path.with_file_name(format!("{clean}.mp4"));
    if to == path {
        return Ok(to);
    }
    if to.exists() {
        return Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "taken"));
    }
    std::fs::rename(path, &to)?;
    let _ = std::fs::rename(Side::path_for(path), Side::path_for(&to));
    Ok(to)
}

/// How long a video is, in seconds (Media Foundation must be started).
pub fn duration(path: &Path) -> Option<f64> {
    unsafe {
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), None).ok()?;
        let v = reader.GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION).ok()?;
        let t = u64::try_from(&v).ok().or_else(|| i64::try_from(&v).ok().map(|t| t as u64))?;
        Some(t as f64 / 1e7)
    }
}

/// Copies `from`..`to` seconds of `src` to `dst` (picture and every sound
/// track as they are), with its bookmarks; returns where the copy really
/// starts (the keyframe at or before `from`) and its length. `keep` says
/// which sound tracks go with it and how loud (see `join`; empty: all of
/// them); `said` hears how far along it is (0 to 1). It has `src`'s date: a
/// part of an old clip is as old, and sorted with it.
pub fn cut(src: &Path, dst: &Path, from: f64, to: f64, keep: &[f32], said: &dyn Fn(f32)) -> Result<(f64, f64)> {
    let side = Side::load(src);
    let names = side.as_ref().map(|s| s.audio_tracks.clone()).unwrap_or_default();
    let (real, len) = join(&[(src.to_path_buf(), 0.0)], dst, from, to, keep, &names, said)?;
    if let Some(side) = side {
        let mut s = side.cut(real, real + len);
        s.audio_tracks = kept_names(&names, keep);
        // The volumes are in its Mix now (the tracks of their own are as they were).
        s.volumes.clear();
        s.save(dst);
    }
    if let Ok(made) = std::fs::metadata(src).and_then(|m| m.modified()) {
        date(dst, made);
    }
    Ok((real, len))
}

/// Gives a clip the date it's shown with and sorted by.
pub fn date(file: &Path, made: SystemTime) {
    if let Err(e) = std::fs::OpenOptions::new().write(true).open(file).and_then(|f| f.set_modified(made)) {
        crate::config::log(&format!("clips: couldn't date {} ({e})", file.display()));
    }
}

/// Track `i`'s volume in `keep` (full when it's not there; 0: left out).
fn gain(keep: &[f32], i: usize) -> f32 {
    keep.get(i).copied().unwrap_or(1.0)
}

/// The names of the sound tracks `keep` keeps (all when it's empty).
pub fn kept_names(names: &[String], keep: &[f32]) -> Vec<String> {
    names.iter().enumerate().filter(|(i, _)| gain(keep, *i) > 0.0).map(|(_, n)| n.clone()).collect()
}

/// Whether a copy with `keep` of tracks `names` has to make the Mix (the
/// first track) again: it's kept, and some of the tracks in it aren't, or
/// aren't at full volume.
pub fn remix(names: &[String], keep: &[f32]) -> bool {
    names.first().is_some_and(|n| n == "Mix")
        && gain(keep, 0) > 0.0
        && (1..names.len()).any(|i| (gain(keep, i) - 1.0).abs() > 0.001)
}

/// Copies `from`..`to` seconds of pieces laid end to end (each a file and
/// where it starts, in seconds, all with the same tracks: a timeline's) to
/// `dst`, as `cut` does one file. Returns where the copy really starts and
/// its length.
///
/// `keep` says which sound tracks (in the file's order, named `names`) go
/// with it and how loud (0: left out); empty keeps them all. Tracks are
/// copied as they are, except the Mix when some of what's in it was left
/// out or turned down: it's made again from the tracks kept, at their
/// volumes (decoded, added up and encoded anew). `said` hears how far along
/// it is (0 to 1).
pub fn join(
    pieces: &[(PathBuf, f64)],
    dst: &Path,
    from: f64,
    to: f64,
    keep: &[f32],
    names: &[String],
    said: &dyn Fn(f32),
) -> Result<(f64, f64)> {
    join_with(pieces, dst, from, to, keep, names, None, said)
}

/// As `join`, for pieces that don't all hold the same sound tracks (a
/// timeline's, as apps came and went): the copy has the picture and one
/// sound track, made from each piece's tracks `places` gives (by their place
/// among its sound tracks, each with its volume; none: silence there).
pub fn join_picking(
    pieces: &[(PathBuf, f64)],
    dst: &Path,
    from: f64,
    to: f64,
    places: &dyn Fn(&Path) -> Vec<(usize, f32)>,
    said: &dyn Fn(f32),
) -> Result<(f64, f64)> {
    join_with(pieces, dst, from, to, &[], &[], Some(places), said)
}

/// Each piece's sound tracks to add together (see `join_picking`).
type Places<'a> = &'a dyn Fn(&Path) -> Vec<(usize, f32)>;

#[allow(clippy::too_many_arguments)]
fn join_with(
    pieces: &[(PathBuf, f64)],
    dst: &Path,
    from: f64,
    to: f64,
    keep: &[f32],
    names: &[String],
    places: Option<Places>,
    said: &dyn Fn(f32),
) -> Result<(f64, f64)> {
    let fail = |what: &str| windows::core::Error::new(E_FAIL, what);
    let (start, end) = ((from.max(0.0) * 1e7) as i64, (to * 1e7) as i64);
    if end <= start {
        return Err(fail("nothing picked"));
    }
    // The pieces that hold some of it (one starts where the next begins).
    let used: Vec<&(PathBuf, f64)> = pieces
        .iter()
        .enumerate()
        .filter(|(i, (_, at))| {
            let next = pieces.get(i + 1).map_or(f64::MAX, |n| n.1);
            *at < to && next > from
        })
        .map(|(_, p)| p)
        .collect();
    let first = used.first().ok_or_else(|| fail("nothing there"))?;
    let remixing = places.is_some() || remix(names, keep);
    // The quick way, for files it knows (Cascade's own all are); if it
    // can't, Media Foundation copies them a frame at a time.
    match join_quick(&used, dst, (from.max(0.0), to), keep, remixing, places, said) {
        Ok(made) => return Ok(made),
        Err(e) => crate::config::log(&format!("clips: {} can't be copied the quick way ({e})", first.0.display())),
    }
    join_slow(&used, dst, (start, end), keep, remixing, places, said)
}

/// `join_with` a frame at a time through Media Foundation, for what
/// `join_quick` can't (`start` and `end` in 100 ns).
fn join_slow(
    used: &[&(PathBuf, f64)],
    dst: &Path,
    (start, end): (i64, i64),
    keep: &[f32],
    remixing: bool,
    places: Option<Places>,
    said: &dyn Fn(f32),
) -> Result<(f64, f64)> {
    let fail = |what: &str| windows::core::Error::new(E_FAIL, what);
    let first = used.first().ok_or_else(|| fail("nothing there"))?;
    let (base, last) = unsafe {
        let mut attrs: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attrs, 1)?;
        let attrs = attrs.ok_or_else(|| fail("no attributes"))?;
        attrs.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
        let sink = MFCreateSinkWriterFromURL(&HSTRING::from(dst.as_os_str()), None, &attrs)?;
        // The first piece's picture and sound tracks (by their place): where
        // each goes in the copy (None: left out). Kept ones go as they are in
        // the file (no decoding, no encoding), the picture first.
        let mut picture_out: Option<u32> = None;
        let mut sound_out: Vec<Option<u32>> = Vec::new();
        // The Mix made again: its stream in the copy, and the tracks it's made from.
        let mut mix_out: Option<u32> = None;
        let mut mix_from: Vec<(usize, f32)> = Vec::new();
        {
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(first.0.as_os_str()), None)?;
            let as_it_is = |i: u32| -> Result<u32> {
                let t = reader.GetNativeMediaType(i, 0)?;
                let o = sink.AddStream(&t)?;
                sink.SetInputMediaType(o, &t, None)?;
                Ok(o)
            };
            let (picture, sounds) = layout(&reader);
            if let Some(i) = picture {
                picture_out = Some(as_it_is(i)?);
            }
            for (k, &i) in sounds.iter().enumerate() {
                if remixing && k == 0 {
                    let (out, input) = crate::capture::helper::clip::audio_types()?;
                    let o = sink.AddStream(&out)?;
                    sink.SetInputMediaType(o, &input, None)?;
                    mix_out = Some(o);
                    sound_out.push(None);
                } else if places.is_none() && gain(keep, k) > 0.0 {
                    sound_out.push(Some(as_it_is(i)?));
                    if remixing {
                        mix_from.push((k, gain(keep, k)));
                    }
                } else {
                    sound_out.push(None);
                }
            }
        }
        if picture_out.is_none() && sound_out.iter().all(|o| o.is_none()) && mix_out.is_none() {
            return Err(fail("no streams"));
        }
        let has_video = picture_out.is_some();
        sink.BeginWriting()?;
        // How long it'll be, as far as that's known (a whole file: `end` is past its end).
        let ends = used.last().and_then(|u| Some(((u.1 + duration(&u.0)?) * 1e7) as i64));
        let span = (end.min(ends.unwrap_or(end)) - start).max(1);
        let mut base: Option<i64> = None;
        let mut last = 0i64;
        for (n, (path, at)) in used.iter().enumerate() {
            let off = (at * 1e7) as i64;
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), None)?;
            // Only the streams copied: (its stream here, in the copy, the
            // picture). Found in each piece: one can hold more tracks than
            // the first, which moves the rest along.
            reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
            let (picture, sounds) = layout(&reader);
            let mut routes: Vec<(u32, u32, bool)> = Vec::new();
            routes.extend(picture.zip(picture_out).map(|(i, o)| (i, o, true)));
            routes.extend(sounds.iter().zip(&sound_out).filter_map(|(&i, o)| Some((i, (*o)?, false))));
            for &(i, _, _) in &routes {
                reader.SetStreamSelection(i, true)?;
                reader.SetCurrentMediaType(i, None, &reader.GetNativeMediaType(i, 0)?)?;
            }
            let mut done = vec![false; routes.len()];
            // The first piece from the keyframe at or before the start; the rest from their beginning.
            if n == 0 && start > off {
                reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(start - off))?;
            }
            while !done.iter().all(|d| *d) {
                let (mut idx, mut flags, mut ts) = (0u32, 0u32, 0i64);
                let mut sample: Option<IMFSample> = None;
                reader.ReadSample(
                    MF_SOURCE_READER_ANY_STREAM.0 as u32,
                    0,
                    Some(&mut idx),
                    Some(&mut flags),
                    Some(&mut ts),
                    Some(&mut sample),
                )?;
                let Some(i) = routes.iter().position(|r| r.0 == idx) else { break };
                let (_, out, video) = routes[i];
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    done[i] = true;
                    continue;
                }
                let Some(s) = sample else { continue };
                let t = ts + off;
                if t > end {
                    done[i] = true;
                    let _ = reader.SetStreamSelection(idx, false);
                    continue;
                }
                // The copy starts on the picture's first keyframe (sound before it is left out).
                if base.is_none() && (video || !has_video) {
                    base = Some(t);
                }
                let Some(b) = base else { continue };
                if t < b {
                    continue;
                }
                s.SetSampleTime(t - b)?;
                sink.WriteSample(out, &s)?;
                last = last.max(t - b + s.GetSampleDuration().unwrap_or(0));
                said(((t - b) as f64 / span as f64).min(0.99) as f32);
            }
        }
        let b = base.ok_or_else(|| fail("nothing in that part"))?;
        if let Some(out) = mix_out {
            let pcm = match places {
                Some(places) => mix_down(used, places, b, last)?,
                None => mix_down(used, &|_| mix_from.clone(), b, last)?,
            };
            write_pcm(&sink, out, &pcm, 0)?;
        }
        sink.Finalize()?;
        said(1.0);
        (b, last)
    };
    Ok((base as f64 / 1e7, last as f64 / 1e7))
}

/// `join_with` for ordinary MP4s, their frames copied straight from file to
/// file (see `fmp4::copy`); only a Mix made again is encoded, first, into a
/// file of its own.
fn join_quick(
    used: &[&(PathBuf, f64)],
    dst: &Path,
    (from, to): (f64, f64),
    keep: &[f32],
    remixing: bool,
    places: Option<Places>,
    said: &dyn Fn(f32),
) -> std::result::Result<(f64, f64), String> {
    use crate::fmp4::copy;
    let pieces: Vec<(PathBuf, f64)> = used.iter().map(|p| (*p).clone()).collect();
    let tracks = sound_streams(&pieces[0].0).len();
    if !remixing || tracks == 0 {
        return copy::copy(&pieces, &|k| gain(keep, k) > 0.0, None, dst, from, to, said).map_err(|e| e.to_string());
    }
    static MADE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let sound = std::env::temp_dir().join(format!("cascade-mix-{}-{n}.m4a", std::process::id()));
    let made = (|| {
        let (start, end) = copy::span(&pieces, from, to).map_err(|e| e.to_string())?;
        let base = (start * 1e7).round() as i64;
        let mix_from: Vec<(usize, f32)> =
            (1..tracks).map(|k| (k, gain(keep, k))).filter(|m| m.1 > 0.0).collect();
        let from_piece = |p: &Path| places.map_or_else(|| mix_from.clone(), |f| f(p));
        let made = Stretches::new(used, &from_piece, base, (end * 1e7) as i64);
        // (Nearly all of the time goes into encoding the sound.)
        unsafe { mix_file(&sound, made, ((end - start) * 1e7) as i64, &|f| said(f * 0.9)) }.map_err(|e| e.message())?;
        let kept = |k: usize| places.is_none() && k > 0 && gain(keep, k) > 0.0;
        copy::copy(&pieces, &kept, Some(&sound), dst, from, to, &|f| said(0.9 + f * 0.1)).map_err(|e| e.to_string())
    })();
    let _ = std::fs::remove_file(&sound);
    made
}

/// `made`, `len` (100 ns) of sound in all, encoded into the file `dst`.
unsafe fn mix_file(dst: &Path, made: Stretches, len: i64, said: &dyn Fn(f32)) -> Result<()> {
    let sink = MFCreateSinkWriterFromURL(&HSTRING::from(dst.as_os_str()), None, None)?;
    let (out, input) = crate::capture::helper::clip::audio_types()?;
    let o = sink.AddStream(&out)?;
    sink.SetInputMediaType(o, &input, None)?;
    sink.BeginWriting()?;
    let mut mix = MixTrack::new(&sink, o, made);
    let mut t = 0;
    while t < len {
        t = (t + 10_000_000).min(len);
        mix.up_to(t)?;
        said(t as f32 / len as f32);
    }
    mix.finish(len)?;
    sink.Finalize()
}

/// The streams of `path` that are its sound tracks `places` (by their place among them), with their volumes.
fn picked_streams(path: &Path, places: &[(usize, f32)]) -> Vec<(u32, f32)> {
    let all = sound_streams(path);
    places.iter().filter_map(|&(k, g)| Some((*all.get(k)?, g))).collect()
}

/// Each sound track's stream number in `path`, in the file's own order (empty if it can't be read).
pub fn sound_streams(path: &Path) -> Vec<u32> {
    unsafe {
        MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), None).map(|r| layout(&r).1).unwrap_or_default()
    }
}

/// A reader's streams: the picture's, and the sound tracks' in the file's own order.
pub(crate) unsafe fn layout(reader: &IMFSourceReader) -> (Option<u32>, Vec<u32>) {
    let mut sound = Vec::new();
    for i in 0u32.. {
        let Ok(t) = reader.GetNativeMediaType(i, 0) else { break };
        let major = t.GetMajorType().unwrap_or_default();
        sound.push(match major {
            m if m == MFMediaType_Audio => Some(true),
            m if m == MFMediaType_Video => Some(false),
            _ => None,
        });
    }
    let picture = sound.iter().position(|s| *s == Some(false)).map(|i| i as u32);
    (picture, sound_order(&sound))
}

/// The sound streams in the order the file has its tracks, from what each
/// stream Windows lists is (sound, the picture, or not known).
///
/// Windows lists an MP4's tracks last first, so the Mix comes after the apps
/// and each name would land on another app's sound. The picture gives it
/// away: every file here has it before its sound, so listed after the sound
/// the list is backwards.
pub(crate) fn sound_order(sound: &[Option<bool>]) -> Vec<u32> {
    let mut out: Vec<u32> = (0..sound.len()).filter(|&i| sound[i] == Some(true)).map(|i| i as u32).collect();
    let picture = sound.iter().position(|s| *s == Some(false));
    if picture.zip(out.last()).is_some_and(|(p, &last)| p as u32 > last) {
        out.reverse();
    }
    out
}

/// Which of a file's sound tracks to hear for the apps' volumes: the Mix
/// as it is (every app at the same volume, given), one track as it is
/// (the only one not off, at its volume), several (added together at their
/// volumes: the Mix made again), or none (silence).
#[derive(Clone, Debug, PartialEq)]
pub enum Pick {
    Mix(f32),
    One(usize, f32),
    Several(Vec<(usize, f32)>),
    Nothing,
}

/// What to hear (or save) of a file whose sound tracks are `names` (the
/// Mix first, when it has one), its Mix made of the apps `in_mix` (empty:
/// not known), with each app at volume `vol` (0: off).
pub fn pick(names: &[String], in_mix: &[String], vol: &dyn Fn(&str) -> f32) -> Pick {
    let has_mix = names.first().is_some_and(|n| n == "Mix");
    if has_mix && names.len() == 1 {
        // The Mix alone (one app, or none known): its app's volume, or full.
        let g = if in_mix.is_empty() { 1.0 } else { in_mix.iter().map(|a| vol(a)).fold(0.0, f32::max) };
        return if g > 0.0 { Pick::Mix(g) } else { Pick::Nothing };
    }
    let apps: Vec<usize> = (usize::from(has_mix)..names.len()).collect();
    let on: Vec<(usize, f32)> = apps.iter().map(|&i| (i, vol(&names[i]))).filter(|(_, g)| *g > 0.0).collect();
    let same = on.windows(2).all(|w| (w[0].1 - w[1].1).abs() < 0.001);
    match on.len() {
        0 => Pick::Nothing,
        n if has_mix && n == apps.len() && same => Pick::Mix(on[0].1),
        1 => Pick::One(on[0].0, on[0].1),
        _ => Pick::Several(on),
    }
}

/// A stretch of the copy's sound to make: one piece's tracks (by their place,
/// each with its volume) added together, from where it starts in the copy to
/// where the next begins.
struct Stretch {
    path: PathBuf,
    places: Vec<(usize, f32)>,
    /// Where the piece is, from the copy's start (before it: negative), and
    /// the part of the copy it fills (100 ns).
    off: i64,
    from: i64,
    to: i64,
    /// Nothing follows it: it may end sooner.
    last: bool,
}

/// A stretch made: the copy's frame it starts at, and its samples.
type Mixed = (usize, Vec<i16>);

/// Which 48 kHz stereo frame of the copy `t` (100 ns) is nearest to.
fn pcm_at(t: i64) -> usize {
    ((t.max(0) as i128 * crate::capture::helper::RATE as i128 + 5_000_000) / 10_000_000) as usize
}

impl Stretch {
    /// Decodes it and adds it up: which frame it starts at, and its samples.
    unsafe fn mix(&self) -> Result<Mixed> {
        use crate::capture::helper::RATE;
        let first = pcm_at(self.from);
        let most = pcm_at(self.to).saturating_sub(first);
        let mut acc: Vec<i32> = Vec::with_capacity(most.min(120 * RATE as usize) * 2);
        let streams = picked_streams(&self.path, &self.places);
        if !streams.is_empty() {
            let pcm = MFCreateMediaType()?;
            pcm.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            pcm.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
            pcm.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(self.path.as_os_str()), None)?;
            reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
            // Each track as plain samples: its stream, channels, rate and
            // volume, and the frame its next samples start at.
            let mut form: Vec<(u32, u32, u32, f32, Option<i64>)> = Vec::new();
            for &(i, g) in &streams {
                reader.SetStreamSelection(i, true)?;
                reader.SetCurrentMediaType(i, None, &pcm)?;
                let t = reader.GetCurrentMediaType(i)?;
                let ch = t.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS).unwrap_or(2).max(1);
                let rate = t.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND).unwrap_or(RATE).max(1);
                form.push((i, ch, rate, g, None));
            }
            // A little before its start, so nothing at its very start is missed.
            if self.from > self.off {
                let from = (self.from - self.off - 10_000_000).max(0);
                reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(from))?;
            }
            let mut done = vec![false; form.len()];
            while !done.iter().all(|d| *d) {
                let (mut idx, mut flags, mut ts) = (0u32, 0u32, 0i64);
                let mut sample: Option<IMFSample> = None;
                reader.ReadSample(
                    MF_SOURCE_READER_ANY_STREAM.0 as u32,
                    0,
                    Some(&mut idx),
                    Some(&mut flags),
                    Some(&mut ts),
                    Some(&mut sample),
                )?;
                let Some(k) = form.iter().position(|f| f.0 == idx) else { break };
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    done[k] = true;
                    continue;
                }
                let Some(s) = sample else { continue };
                let t = ts + self.off;
                if t > self.to {
                    done[k] = true;
                    let _ = reader.SetStreamSelection(idx, false);
                    continue;
                }
                let (_, ch, rate, g, next) = &mut form[k];
                let buf = s.ConvertToContiguousBuffer()?;
                let (mut at, mut len) = (std::ptr::null_mut::<u8>(), 0u32);
                buf.Lock(&mut at, None, Some(&mut len))?;
                let data = std::slice::from_raw_parts(at as *const i16, len as usize / 2);
                let (ch, rate) = (*ch as usize, *rate as i64);
                // Where it lands on the copy's 48 kHz clock: right after the
                // one before (its time's only so exact), unless there's a gap.
                let mut begin = (t as i128 * RATE as i128 + 5_000_000).div_euclid(10_000_000) as i64;
                if let Some(n) = next.filter(|n| (n - begin).abs() <= 2) {
                    begin = n;
                }
                let count = (data.len() / ch) as i64;
                *next = Some(begin + count * RATE as i64 / rate);
                for (j, frame) in data.chunks_exact(ch).enumerate() {
                    let f = begin + j as i64 * RATE as i64 / rate - first as i64;
                    if f < 0 {
                        continue;
                    }
                    let f = f as usize;
                    if f >= most {
                        break;
                    }
                    if acc.len() < (f + 1) * 2 {
                        acc.resize((f + 1) * 2, 0);
                    }
                    acc[f * 2] += (frame[0] as f32 * *g) as i32;
                    acc[f * 2 + 1] += (frame[1.min(ch - 1)] as f32 * *g) as i32;
                }
                buf.Unlock()?;
            }
        }
        if !self.last {
            acc.resize(most * 2, 0);
        }
        Ok((first, acc.into_iter().map(|v| v.clamp(-32768, 32767) as i16).collect()))
    }
}

/// The stretches of a copy's sound, made in order on a few threads ahead of
/// where they're wanted, while they're encoded.
struct Stretches {
    todo: std::vec::IntoIter<Stretch>,
    making: std::collections::VecDeque<std::thread::JoinHandle<Result<Mixed>>>,
}

impl Stretches {
    /// Of the pieces `used`, from `base` to `end` (100 ns, along the whole).
    fn new(used: &[&(PathBuf, f64)], places: &dyn Fn(&Path) -> Vec<(usize, f32)>, base: i64, end: i64) -> Self {
        let off = |n: usize| used.get(n).map(|u| (u.1 * 1e7) as i64);
        let todo: Vec<Stretch> = used
            .iter()
            .enumerate()
            .map(|(n, (path, _))| {
                let at = off(n).unwrap_or(0) - base;
                Stretch {
                    path: path.clone(),
                    places: places(path),
                    off: at,
                    from: at.max(0),
                    to: off(n + 1).map_or(end, |o| o.min(end)) - base,
                    last: n + 1 == used.len(),
                }
            })
            .filter(|s| s.to > s.from)
            .collect();
        let mut s = Stretches { todo: todo.into_iter(), making: Default::default() };
        s.start();
        s
    }

    fn start(&mut self) {
        let most = std::thread::available_parallelism().map_or(2, |n| n.get() / 2).clamp(1, 4);
        while self.making.len() < most {
            let Some(s) = self.todo.next() else { return };
            self.making.push_back(std::thread::spawn(move || unsafe {
                let _ = windows::Win32::System::Com::CoInitializeEx(
                    None,
                    windows::Win32::System::Com::COINIT_MULTITHREADED,
                );
                s.mix()
            }));
        }
    }

    /// The next one, once it's made (None: that was the last).
    fn next(&mut self) -> Result<Option<Mixed>> {
        let Some(made) = self.making.pop_front() else { return Ok(None) };
        self.start();
        made.join().unwrap_or_else(|_| Err(windows::core::Error::new(E_FAIL, "the sound couldn't be mixed"))).map(Some)
    }
}

/// The Mix made again, going into a file.
struct MixTrack<'a> {
    sink: &'a IMFSinkWriter,
    out: u32,
    from: Stretches,
    /// The samples made and not yet written, and how many frames were.
    ready: Vec<i16>,
    wrote: usize,
    ended: bool,
}

impl<'a> MixTrack<'a> {
    fn new(sink: &'a IMFSinkWriter, out: u32, from: Stretches) -> Self {
        MixTrack { sink, out, from, ready: Vec::new(), wrote: 0, ended: false }
    }

    /// The sound up to `t` (100 ns into the copy) goes in, a second at a time.
    unsafe fn up_to(&mut self, t: i64) -> Result<()> {
        const SEC: usize = crate::capture::helper::RATE as usize;
        while self.wrote + SEC <= pcm_at(t) {
            self.write(SEC)?;
        }
        Ok(())
    }

    /// The next `frames` go in (silence, past the end of the sound).
    unsafe fn write(&mut self, frames: usize) -> Result<()> {
        while self.ready.len() < frames * 2 && !self.ended {
            match self.from.next()? {
                Some((first, pcm)) => {
                    // (A gap before it, if there is one.)
                    self.ready.resize(self.ready.len().max(first.saturating_sub(self.wrote) * 2), 0);
                    self.ready.extend(pcm);
                }
                None => self.ended = true,
            }
        }
        if self.ready.len() < frames * 2 {
            self.ready.resize(frames * 2, 0);
        }
        write_pcm(self.sink, self.out, &self.ready[..frames * 2], self.wrote)?;
        self.ready.drain(..frames * 2);
        self.wrote += frames;
        Ok(())
    }

    /// The rest, up to where the copy ends.
    unsafe fn finish(mut self, last: i64) -> Result<()> {
        self.up_to(last)?;
        match pcm_at(last).saturating_sub(self.wrote) {
            0 => Ok(()),
            n => self.write(n),
        }
    }
}

/// The tracks `places` gives for each of the pieces (by their place, each
/// with its volume), from `base` (100 ns, along the whole) for `span`,
/// decoded and added up: 48 kHz stereo samples.
pub(crate) fn mix_down(
    used: &[&(PathBuf, f64)],
    places: &dyn Fn(&Path) -> Vec<(usize, f32)>,
    base: i64,
    span: i64,
) -> Result<Vec<i16>> {
    let mut made = Stretches::new(used, places, base, base + span);
    let mut out = Vec::new();
    while let Some((first, pcm)) = made.next()? {
        out.resize(first * 2, 0);
        out.extend(pcm);
    }
    out.resize(pcm_at(span) * 2, 0);
    Ok(out)
}

/// How loud a sample has to be to count as sound (about -50 dB: under it is hiss).
const AUDIBLE: u16 = 100;

/// Which seconds of `path` each of its sound tracks makes a sound in: for
/// each track in the file's order, true for each second it's heard in.
pub fn sounding(path: &Path) -> Result<Vec<Vec<bool>>> {
    use crate::capture::helper::RATE;
    let streams = sound_streams(path);
    let mut out: Vec<Vec<bool>> = vec![Vec::new(); streams.len()];
    if streams.is_empty() {
        return Ok(out);
    }
    unsafe {
        let pcm = MFCreateMediaType()?;
        pcm.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        pcm.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
        pcm.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), None)?;
        reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
        // Samples a second in each track (every channel counted).
        let mut rates = Vec::new();
        for &i in &streams {
            reader.SetStreamSelection(i, true)?;
            reader.SetCurrentMediaType(i, None, &pcm)?;
            let t = reader.GetCurrentMediaType(i)?;
            let ch = t.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS).unwrap_or(2).max(1);
            let rate = t.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND).unwrap_or(RATE).max(1);
            rates.push(ch as i64 * rate as i64);
        }
        let mut done = vec![false; streams.len()];
        while !done.iter().all(|d| *d) {
            let (mut idx, mut flags, mut ts) = (0u32, 0u32, 0i64);
            let mut sample: Option<IMFSample> = None;
            reader.ReadSample(
                MF_SOURCE_READER_ANY_STREAM.0 as u32,
                0,
                Some(&mut idx),
                Some(&mut flags),
                Some(&mut ts),
                Some(&mut sample),
            )?;
            let Some(k) = streams.iter().position(|s| *s == idx) else { break };
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                done[k] = true;
                continue;
            }
            let Some(s) = sample else { continue };
            let buf = s.ConvertToContiguousBuffer()?;
            let (mut at, mut len) = (std::ptr::null_mut::<u8>(), 0u32);
            buf.Lock(&mut at, None, Some(&mut len))?;
            let data = std::slice::from_raw_parts(at as *const i16, len as usize / 2);
            // A buffer is a fraction of a second: looked at whole seconds at a time all the same.
            let begin = ts.max(0) as i128 * rates[k] as i128 / 10_000_000;
            let mut from = 0usize;
            while from < data.len() {
                let sec = ((begin + from as i128) / rates[k] as i128) as usize;
                let next = ((sec as i128 + 1) * rates[k] as i128 - begin) as usize;
                let to = next.clamp(from + 1, data.len());
                if out[k].len() <= sec {
                    out[k].resize(sec + 1, false);
                }
                out[k][sec] |= data[from..to].iter().any(|v| v.unsigned_abs() > AUDIBLE);
                from = to;
            }
            buf.Unlock()?;
        }
    }
    Ok(out)
}

/// 48 kHz stereo samples into stream `out` of `sink` (which encodes them),
/// a second at a time, from the copy's frame `at` on.
pub(crate) unsafe fn write_pcm(sink: &IMFSinkWriter, out: u32, pcm: &[i16], at: usize) -> Result<()> {
    use crate::capture::helper::RATE;
    let frames = pcm.len() / 2;
    let mut from = 0;
    while from < frames {
        let to = (from + RATE as usize).min(frames);
        let bytes: Vec<u8> = pcm[from * 2..to * 2].iter().flat_map(|s| s.to_le_bytes()).collect();
        let time = (at + from) as i64 * 10_000_000 / RATE as i64;
        let dur = (to - from) as i64 * 10_000_000 / RATE as i64;
        sink.WriteSample(out, &crate::recorder::sample(&bytes, time, dur)?)?;
        from = to;
    }
    Ok(())
}

/// The background timeline's folder, in the clips folder (hidden).
pub fn timeline_root(clips: &Path) -> PathBuf {
    clips.join(".timeline")
}

/// (free, total) bytes of the drive `dir` is on, if they can be read.
pub fn drive_space(dir: &Path) -> Option<(u64, u64)> {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let (mut free, mut total) = (0u64, 0u64);
    unsafe { GetDiskFreeSpaceExW(&HSTRING::from(dir.as_os_str()), Some(&mut free), Some(&mut total), None) }.ok()?;
    (total > 0).then_some((free, total))
}

/// One play session of the background timeline (`session.json` in its folder):
/// the game kept on disk a minute at a time, oldest pieces let go as the
/// length is reached (or sooner, only if the drive is nearly full).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Session {
    #[serde(default)]
    pub game: String,
    /// When it began (seconds since 1970).
    #[serde(default)]
    pub started: u64,
    #[serde(default)]
    pub codec: String,
    #[serde(default)]
    pub pieces: Vec<Piece>,
    /// Bookmarks, in seconds from the session's start.
    #[serde(default)]
    pub bookmarks: Vec<f64>,
    /// What the game said happened, counted as the bookmarks are.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub highlights: Vec<Highlight>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Piece {
    /// Its file, in the session's folder.
    pub file: String,
    /// Where it starts and how long it is, in seconds from the session's start.
    pub start: f64,
    pub len: f64,
    pub bytes: u64,
    /// The apps whose sound is in it, in order: with more than one, each is
    /// a track of its own after the Mix (none: only the Mix, apps not known).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tracks: Vec<String>,
}

impl Piece {
    /// Its sound tracks' names, in the file's order (the Mix first).
    pub fn sound_names(&self) -> Vec<String> {
        let mut names = vec!["Mix".to_string()];
        if self.tracks.len() > 1 {
            names.extend(self.tracks.iter().cloned());
        }
        names
    }
}

impl Session {
    pub fn load(dir: &Path) -> Option<Session> {
        serde_json::from_str(&std::fs::read_to_string(dir.join("session.json")).ok()?).ok()
    }

    pub fn save(&self, dir: &Path) {
        if let Ok(text) = serde_json::to_string_pretty(self) {
            let tmp = dir.join("session.json.new");
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(&tmp, dir.join("session.json"));
            }
        }
    }

    /// From its first piece to its last's end, in seconds.
    #[cfg(test)]
    pub fn span(&self) -> (f64, f64) {
        match (self.pieces.first(), self.pieces.last()) {
            (Some(a), Some(b)) => (a.start, b.start + b.len),
            _ => (0.0, 0.0),
        }
    }

    pub fn bytes(&self) -> u64 {
        self.pieces.iter().map(|p| p.bytes).sum()
    }
}

/// Every timeline session with something in it, the newest first.
pub fn sessions(clips: &Path) -> Vec<(PathBuf, Session)> {
    let mut out: Vec<(PathBuf, Session)> = std::fs::read_dir(timeline_root(clips))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| Some((e.path(), Session::load(&e.path())?)))
        .filter(|(_, s)| !s.pieces.is_empty())
        .collect();
    out.sort_by_key(|(_, s)| std::cmp::Reverse(s.started));
    out
}

/// Lets the oldest pieces go (from the oldest session on) until the timeline
/// is within `keep` seconds and at least `free` bytes have gone (to make room
/// on a nearly full drive); a session left empty goes too. Returns the bytes
/// let go for room (beyond what `keep` let go anyway).
pub fn prune(clips: &Path, keep: f64, free: u64) -> u64 {
    let mut all = sessions(clips);
    all.reverse(); // oldest first
    let mut len: f64 = all.iter().map(|(_, s)| s.pieces.iter().map(|p| p.len).sum::<f64>()).sum();
    let mut freed = 0u64;
    let mut for_room = 0u64;
    for (dir, s) in &mut all {
        let mut changed = false;
        while (len > keep || freed < free) && !s.pieces.is_empty() {
            let p = s.pieces.remove(0);
            let _ = std::fs::remove_file(dir.join(&p.file));
            if len <= keep {
                for_room += p.bytes;
            }
            len -= p.len;
            freed += p.bytes;
            changed = true;
        }
        if s.pieces.is_empty() {
            let _ = std::fs::remove_dir_all(&*dir);
        } else if changed {
            s.save(dir);
        }
        if len <= keep && freed >= free {
            break;
        }
    }
    for_room
}

/// `cut`, then the cut copy takes the original's place (the original goes to
/// the Recycle Bin, so it can be had back). Returns the cut's length.
pub fn trim_in_place(
    owner: windows::Win32::Foundation::HWND,
    path: &Path,
    from: f64,
    to: f64,
    keep: &[f32],
    said: &dyn Fn(f32),
) -> Result<f64> {
    let tmp = beside(path, "(cutting)");
    let (_, len) = match cut(path, &tmp, from, to, keep, said) {
        Ok(r) => r,
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            let _ = std::fs::remove_file(Side::path_for(&tmp));
            return Err(e);
        }
    };
    take_place(owner, path, &tmp)?;
    Ok(len)
}

/// `tmp` takes `path`'s place (their side files too, where they have them);
/// the original goes to the Recycle Bin, so it can be had back.
pub fn take_place(owner: windows::Win32::Foundation::HWND, path: &Path, tmp: &Path) -> Result<()> {
    // The original (and its side file) to the Recycle Bin, then the cut in its place.
    let old: Vec<String> = [path.to_path_buf(), Side::path_for(path)]
        .iter()
        .filter(|p| p.exists())
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    crate::deskicons::delete_then(owner, &old, false, move || {
        let _ = done_tx.send(());
    });
    let _ = done_rx.recv_timeout(std::time::Duration::from_secs(30));
    if path.exists() {
        return Err(windows::core::Error::new(
            E_FAIL,
            "the original couldn't go to the Recycle Bin; the cut is beside it",
        ));
    }
    std::fs::rename(tmp, path).map_err(|_| windows::core::Error::new(E_FAIL, "couldn't put the cut in its place"))?;
    let _ = std::fs::rename(Side::path_for(tmp), Side::path_for(path));
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// What track `k` of `tracks_file`'s is made in: each its own, to tell them apart.
    pub(crate) fn track_form(k: usize) -> (u32, u32) {
        [(48_000, 2), (44_100, 2), (48_000, 1), (44_100, 1)][k % 4]
    }

    /// A file as the recorder writes one (the picture, then the sound
    /// tracks): track `k` of `tracks` sounds only in second `2k`.
    pub(crate) unsafe fn tracks_file(name: &str, tracks: usize) -> PathBuf {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_FULL).unwrap();
        let file = std::env::temp_dir().join(format!("cascade-{name}-{}.mp4", std::process::id()));
        write_tracks(&file, tracks).unwrap();
        file
    }

    /// A real clip `secs` long with a busy picture and `tracks` sound tracks (a tone each).
    pub(crate) unsafe fn movie(name: &str, w: u32, h: u32, fps: u32, secs: u32, tracks: usize) -> PathBuf {
        let mut seed = 1u32;
        movie_of(name, (w, h), fps, secs, tracks, |sec, n, i| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            if i < w * h { ((i / 7 + n * 3) as u8 / 2) + (seed >> 27) as u8 } else { 100 + sec as u8 * 5 }
        })
    }

    /// The same with a picture of `px`'s: its NV12 bytes, by the second, the frame in it, and the byte.
    pub(crate) unsafe fn movie_of(
        name: &str,
        (w, h): (u32, u32),
        fps: u32,
        secs: u32,
        tracks: usize,
        mut px: impl FnMut(u32, u32, u32) -> u8,
    ) -> PathBuf {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_FULL).unwrap();
        let file = std::env::temp_dir().join(format!("cascade-{name}-{}.mp4", std::process::id()));
        let mut write = || -> Result<()> {
            let sink = MFCreateSinkWriterFromURL(&HSTRING::from(file.as_os_str()), None, None)?;
            let kind = |sub: &GUID| -> Result<IMFMediaType> {
                let t = MFCreateMediaType()?;
                t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                t.SetGUID(&MF_MT_SUBTYPE, sub)?;
                t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
                t.SetUINT64(&MF_MT_FRAME_SIZE, ((w as u64) << 32) | h as u64)?;
                t.SetUINT64(&MF_MT_FRAME_RATE, ((fps as u64) << 32) | 1)?;
                t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)?;
                Ok(t)
            };
            let out = kind(&MFVideoFormat_H264)?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, 20_000_000)?;
            let video = sink.AddStream(&out)?;
            sink.SetInputMediaType(video, &kind(&MFVideoFormat_NV12)?, None)?;
            let mut outs = Vec::new();
            for _ in 0..tracks {
                let (out, input) = crate::clipexport::aac_types(48_000, 2, 96_000)?;
                let o = sink.AddStream(&out)?;
                sink.SetInputMediaType(o, &input, None)?;
                outs.push(o);
            }
            sink.BeginWriting()?;
            for sec in 0..secs {
                let at = sec as i64 * 10_000_000;
                let step = 10_000_000 / fps as i64;
                for n in 0..fps {
                    let frame: Vec<u8> = (0..w * h * 3 / 2).map(|i| px(sec, n, i)).collect();
                    sink.WriteSample(video, &crate::recorder::sample(&frame, at + n as i64 * step, step)?)?;
                }
                for (k, o) in outs.iter().enumerate() {
                    let tone = 0.02 * (k + 1) as f32;
                    let bytes: Vec<u8> = (0..96_000)
                        .flat_map(|i| ((((i / 2) as f32 * tone).sin() * 6000.0) as i16).to_le_bytes())
                        .collect();
                    sink.WriteSample(*o, &crate::recorder::sample(&bytes, at, 10_000_000)?)?;
                }
            }
            sink.Finalize()
        };
        write().unwrap();
        file
    }

    unsafe fn write_tracks(file: &Path, tracks: usize) -> Result<()> {
        let sink = MFCreateSinkWriterFromURL(&HSTRING::from(file.as_os_str()), None, None)?;
        let (w, h) = (320u32, 240u32);
        let kind = |sub: &GUID| -> Result<IMFMediaType> {
            let t = MFCreateMediaType()?;
            t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            t.SetGUID(&MF_MT_SUBTYPE, sub)?;
            t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            t.SetUINT64(&MF_MT_FRAME_SIZE, ((w as u64) << 32) | h as u64)?;
            t.SetUINT64(&MF_MT_FRAME_RATE, (10u64 << 32) | 1)?;
            t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)?;
            Ok(t)
        };
        let out = kind(&MFVideoFormat_H264)?;
        out.SetUINT32(&MF_MT_AVG_BITRATE, 400_000)?;
        let video = sink.AddStream(&out)?;
        sink.SetInputMediaType(video, &kind(&MFVideoFormat_NV12)?, None)?;
        let mut outs = Vec::new();
        for k in 0..tracks {
            let (rate, ch) = track_form(k);
            let (out, input) = crate::clipexport::aac_types(rate, ch, 96_000)?;
            let o = sink.AddStream(&out)?;
            sink.SetInputMediaType(o, &input, None)?;
            outs.push(o);
        }
        sink.BeginWriting()?;
        // A second of each at a time, as the recorder writes them.
        for sec in 0..tracks * 2 {
            let at = sec as i64 * 10_000_000;
            for n in 0..10 {
                let frame = vec![0x60u8; (w * h * 3 / 2) as usize];
                sink.WriteSample(video, &crate::recorder::sample(&frame, at + n * 1_000_000, 1_000_000)?)?;
            }
            for (k, o) in outs.iter().enumerate() {
                let (rate, ch) = track_form(k);
                let pcm = (0..rate * ch)
                    .map(|i| if sec == k * 2 { (((i / ch) as f32 * 0.06).sin() * 8000.0) as i16 } else { 0 });
                let bytes: Vec<u8> = pcm.flat_map(|v| v.to_le_bytes()).collect();
                sink.WriteSample(*o, &crate::recorder::sample(&bytes, at, 10_000_000)?)?;
            }
        }
        sink.Finalize()
    }

    /// The second each of a file's tracks is first heard in, in the file's order.
    fn first_heard(file: &Path) -> Vec<Option<usize>> {
        sounding(file).unwrap().iter().map(|s| s.iter().position(|x| *x)).collect()
    }

    #[test]
    fn time_frames_widen_with_age() {
        let day = |y, m, d| crate::ics::days_from_civil(y, m, d);
        // A Tuesday.
        let today = day(2026, 12, 29);
        let frame = |d| time_frame(d, today);
        assert_eq!(frame(today + 1), "Today");
        assert_eq!(frame(today), "Today");
        assert_eq!(frame(day(2026, 12, 28)), "Yesterday");
        assert_eq!(frame(day(2026, 12, 27)), "Last week");
        assert_eq!(frame(day(2026, 12, 21)), "Last week");
        assert_eq!(frame(day(2026, 12, 20)), "Earlier this month");
        assert_eq!(frame(day(2026, 11, 30)), "November 2026");
        assert_eq!(frame(day(2025, 1, 1)), "January 2025");
        // A Friday: Monday to Wednesday are this week's.
        assert_eq!(time_frame(day(2027, 1, 4), day(2027, 1, 8)), "Earlier this week");
        // The week goes on over the new year.
        assert_eq!(time_frame(day(2026, 12, 28), day(2027, 1, 1)), "Earlier this week");
    }

    #[test]
    fn days_are_said_in_words() {
        let day = |y, m, d| crate::ics::days_from_civil(y, m, d);
        let today = day(2027, 1, 1);
        assert_eq!(day_words(today, today), "Today");
        assert_eq!(day_words(day(2026, 12, 31), today), "Yesterday");
        assert_eq!(day_words(day(2026, 11, 14), today), "14 November 2026");
    }

    /// Listing the clips again opens only the side files that changed.
    #[test]
    fn side_files_are_read_once() {
        let root = std::env::temp_dir().join(format!("cascade-sides-{}", std::process::id()));
        let game = root.join("Some game");
        std::fs::create_dir_all(&game).unwrap();
        std::fs::create_dir_all(root.join(SHOTS).join("Some game")).unwrap();
        for f in [game.join("a.mp4"), game.join("b.MP4"), root.join("c.mp4"), root.join(EXPORTS)] {
            std::fs::write(f, "x").unwrap();
        }
        std::fs::write(root.join(SHOTS).join("Some game").join("s.png"), "xyz").unwrap();
        let star = |favorite| Side { game: "Its real name".into(), favorite, ..Default::default() };
        star(false).save(&game.join("a.mp4"));
        star(true).save(&game.join("b.MP4"));
        let find = |all: &[Clip], name: &str| all.iter().find(|c| c.name() == name).cloned().unwrap();

        let mut sides = Sides::default();
        let all = list_with(&root, &mut sides);
        assert_eq!((all.len(), sides.opened), (3, 2));
        assert_eq!((find(&all, "a").game.as_str(), find(&all, "c").game.as_str()), ("Its real name", ""));
        assert!(find(&all, "b").side.favorite && !find(&all, "a").side.favorite);
        assert_eq!(find(&all, "a").bytes, 1);
        let shots = shots(&root);
        assert_eq!((shots.len(), shots[0].game.as_str(), shots[0].bytes), (1, "Some game", 3));

        // As the next Clips has them, from the disk.
        let text = serde_json::to_vec(&sides).unwrap();
        let mut sides: Sides = serde_json::from_slice(&text).unwrap();
        let again = list_with(&root, &mut sides);
        assert_eq!((again.len(), sides.opened), (3, 0));
        assert!(find(&again, "b").side.favorite);

        // One changed, one deleted.
        Side { bookmarks: vec![1.0], ..star(true) }.save(&game.join("a.mp4"));
        std::fs::remove_file(game.join("b.MP4")).unwrap();
        let all = list_with(&root, &mut sides);
        assert_eq!((all.len(), sides.opened, sides.seen.len()), (2, 1, 1));
        assert!(find(&all, "a").side.favorite);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_part_of_a_clip_is_as_old_as_it() {
        unsafe {
            let clip = movie("dated", 320, 180, 30, 4, 1);
            let (last_year, part) = (SystemTime::now() - std::time::Duration::from_secs(365 * 86_400), beside(&clip, "cut"));
            date(&clip, last_year);
            let cut = cut(&clip, &part, 1.0, 3.0, &[], &|_| {});
            let made = |p: &Path| std::fs::metadata(p).unwrap().modified().unwrap();
            let apart = made(&part).duration_since(made(&clip));
            let _ = (std::fs::remove_file(&clip), std::fs::remove_file(&part));
            assert!(cut.is_ok());
            assert_eq!(apart.unwrap(), std::time::Duration::ZERO);
        }
    }

    #[test]
    fn a_vr_screenshot_in_two_files_is_there_once() {
        let root = std::env::temp_dir().join(format!("cascade-twins-{}", std::process::id()));
        let dir = root.join(SHOTS).join("Some game");
        std::fs::create_dir_all(&dir).unwrap();
        for f in [
            // Imported, the single ones under the game's name.
            "20221005164632_1_vr.jpg",
            "Some game 2022-10-05 16-46-32.jpg",
            "20221005164632_2_vr.png",
            "Some game 2022-10-05 16-46-32 (2).jpg",
            // As Steam has them, and as the import calls both now.
            "20230101000000_1.JPG",
            "20230101000000_1_VR.jpg",
            "Some game 2024-02-03 04-05-06.jpg",
            "Some game 2024-02-03 04-05-06_vr.jpg",
            // The other one's gone, or is drawn on; and an ordinary one.
            "20250101000000_1_vr.jpg",
            "20260101000000_1_vr.jpg",
            "Some game 2026-01-01 00-00-00.jpg",
            "Some game 2026-01-01 00-00-00.jpg.json",
            "Some game 2026-02-02 00-00-00.jpg",
        ] {
            std::fs::write(dir.join(f), "xy").unwrap();
        }
        let mut all: Vec<_> = shots(&root).into_iter().map(|s| (s.name(), s.bytes, s.twin.is_some())).collect();
        all.sort();
        let one = Shot::of(&dir.join("20221005164632_2_vr.png")).unwrap();
        let _ = std::fs::remove_dir_all(&root);
        let name = |at: &str| format!("Some game {at}");
        let want = [
            (name("2022-10-05 16-46-32"), 4, true),
            (name("2022-10-05 16-46-32"), 4, true),
            (name("2023-01-01 00-00-00"), 4, true),
            (name("2024-02-03 04-05-06"), 4, true),
            (name("2025-01-01 00-00-00"), 2, false),
            (name("2026-01-01 00-00-00"), 2, false),
            (name("2026-01-01 00-00-00"), 2, false),
            (name("2026-02-02 00-00-00"), 2, false),
        ];
        assert_eq!(all, want);
        assert_eq!(one.twin, Some(dir.join("Some game 2022-10-05 16-46-32 (2).jpg")));
    }

    #[test]
    fn clips_and_screenshots_go_by_age_together() {
        let at = |secs| SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(secs);
        let clip = |secs| Clip {
            path: PathBuf::new(),
            game: String::new(),
            side: Side::default(),
            modified: at(secs),
            bytes: 0,
        };
        let shot = |secs| Shot { path: PathBuf::new(), game: String::new(), modified: at(secs), bytes: 0, twin: None };
        let (clips, shots) = ([clip(9), clip(5), clip(1)], [shot(7), shot(5), shot(3)]);
        let (c, s) = (Item::Clip, Item::Shot);
        assert_eq!(newest_first(&clips, &shots), [c(0), s(0), c(1), s(1), s(2), c(2)]);
        assert_eq!(newest_first(&clips, &[]), [c(0), c(1), c(2)]);
        assert_eq!(newest_first(&[], &shots), [s(0), s(1), s(2)]);
    }

    #[test]
    fn tracks_are_read_in_the_order_they_were_written() {
        let file = unsafe { tracks_file("tracks", 4) };
        let heard = first_heard(&file);
        let _ = std::fs::remove_file(&file);
        assert_eq!(heard, [Some(0), Some(2), Some(4), Some(6)]);
    }

    /// The Mix made again without the second app: that app's sound is gone
    /// from it, the others stay, and each kept track is still in its place.
    #[test]
    fn a_track_left_out_is_the_one_named() {
        let names: Vec<String> = ["Mix", "Game", "Opera", "Discord"].map(String::from).to_vec();
        let file = unsafe { tracks_file("left-out", 4) };
        let dst = file.with_extension("out.mp4");
        join(&[(file.clone(), 0.0)], &dst, 0.0, 8.0, &[1.0, 1.0, 0.0, 1.0], &names, &|_| {}).unwrap();
        let heard = sounding(&dst).unwrap();
        let _ = std::fs::remove_file(&file);
        let _ = std::fs::remove_file(&dst);
        assert_eq!(heard.len(), 3, "the Mix, Game and Discord");
        let at = |k: usize, sec: usize| heard[k].get(sec).copied().unwrap_or(false);
        assert!(at(0, 2) && !at(0, 4) && at(0, 6), "the Mix has Game and Discord, not Opera: {heard:?}");
        assert!(at(1, 2) && !at(1, 6), "then Game: {heard:?}");
        assert!(at(2, 6) && !at(2, 2), "then Discord: {heard:?}");
    }

    /// A timeline's pieces, the second with an app more than the first.
    #[test]
    fn pieces_with_different_tracks_join() {
        let (a, b) = unsafe { (tracks_file("piece-a", 2), tracks_file("piece-b", 4)) };
        let dst = a.with_extension("out.mp4");
        let pieces = [(a.clone(), 0.0), (b.clone(), 4.0)];
        // The first's app, then the second's last app alone.
        let places = |p: &Path| if p == a { vec![(1, 1.0)] } else { vec![(3, 1.0)] };
        let made = join_picking(&pieces, &dst, 0.0, 12.0, &places, &|_| {});
        let heard = made.as_ref().ok().map(|_| sounding(&dst).unwrap());
        for f in [&a, &b, &dst] {
            let _ = std::fs::remove_file(f);
        }
        let (_, len) = made.unwrap();
        let heard = heard.unwrap();
        assert!((11.0..13.0).contains(&len), "{len} s long");
        assert_eq!(heard.len(), 1);
        let on: Vec<usize> = (0..heard[0].len()).filter(|&s| heard[0][s]).collect();
        assert!(on.contains(&2) && on.contains(&10), "{on:?}");
        assert!(!on.contains(&0) && !on.contains(&4) && !on.contains(&6) && !on.contains(&8), "{on:?}");
    }

    /// The quick copy and Windows' own come to the same: which sounds are
    /// heard when, how long it is and where it starts, with the tracks as
    /// they are and with the Mix made again.
    #[test]
    fn the_quick_copy_is_as_windows_makes_it() {
        let file = unsafe { tracks_file("quick", 4) };
        let (quick, slow) = (file.with_extension("quick.mp4"), file.with_extension("slow.mp4"));
        let pieces = [(file.clone(), 0.0), (file.clone(), 8.0)];
        let used: Vec<&(PathBuf, f64)> = pieces.iter().collect();
        let mut seen = Vec::new();
        for (keep, remixing) in [([1.0, 0.0, 1.0, 1.0], false), ([1.0, 1.0, 0.0, 1.0], true)] {
            let a = join_quick(&used, &quick, (0.0, 13.0), &keep, remixing, None, &|_| {});
            let b = join_slow(&used, &slow, (0, 130_000_000), &keep, remixing, None, &|_| {});
            seen.push((a, b, sounding(&quick), sounding(&slow), duration(&quick), duration(&slow)));
        }
        for f in [&file, &quick, &slow] {
            let _ = std::fs::remove_file(f);
        }
        for (a, b, heard, want, len, long) in seen {
            let (a, b, len, long) = (a.unwrap(), b.unwrap(), len.unwrap(), long.unwrap());
            assert!((a.0 - b.0).abs() < 0.001 && (a.1 - b.1).abs() < 0.15, "{a:?}, not {b:?}");
            assert!((len - long).abs() < 0.15, "{len} s, not {long}");
            // (The last second is part of one, near its end.)
            let whole = |t: Vec<Vec<bool>>| t.into_iter().map(|t| t[..12].to_vec()).collect::<Vec<_>>();
            assert_eq!(whole(heard.unwrap()), whole(want.unwrap()));
        }
    }

    #[test]
    fn orders_sound_by_where_the_picture_is() {
        // As Windows lists an MP4: last first.
        assert_eq!(sound_order(&[Some(true), Some(true), Some(true), Some(false)]), [2, 1, 0]);
        // The file's own order.
        assert_eq!(sound_order(&[Some(false), Some(true), Some(true)]), [1, 2]);
        // No picture, or none known.
        assert_eq!(sound_order(&[Some(true), Some(true)]), [0, 1]);
        assert!(sound_order(&[Some(false), None]).is_empty());
    }

    #[test]
    fn side_files_read_old_and_new() {
        // Phase 1's side file had no kind or bookmarks.
        let old: Side =
            serde_json::from_str(r#"{"game":"Hades","codec":"hevc","audio_tracks":["Mix","Game"]}"#).unwrap();
        assert_eq!(old.game, "Hades");
        assert!(old.bookmarks.is_empty());
        assert!(old.highlights.is_empty());
        let kill = Highlight { at: 11.0, ..Highlight::new("kill", "Kill") };
        let s = Side { bookmarks: vec![2.0, 10.5, 30.0], highlights: vec![kill.clone()], ..old };
        assert_eq!(s.cut(10.0, 20.0).bookmarks, vec![0.5]);
        assert_eq!(s.cut(10.0, 20.0).highlights, vec![Highlight { at: 1.0, ..kill }]);
        assert!(s.cut(12.0, 20.0).highlights.is_empty());
    }

    #[test]
    fn sessions_span_their_pieces() {
        let p = |start: f64| Piece { file: format!("{start}.mp4"), start, len: 60.0, bytes: 10, tracks: Vec::new() };
        let s = Session { pieces: vec![p(60.0), p(120.0)], ..Default::default() };
        assert_eq!(s.span(), (60.0, 180.0));
        assert_eq!(s.bytes(), 20);
        assert_eq!(Session::default().span(), (0.0, 0.0));
    }

    #[test]
    fn picks_the_tracks_by_volume() {
        let names: Vec<String> = ["Mix", "Game", "Microphone", "Discord"].iter().map(|s| s.to_string()).collect();
        let apps = &names[1..];
        let vols = |v: &'static [(&'static str, f32)]| move |n: &str| v.iter().find(|(m, _)| *m == n).map_or(1.0, |x| x.1);
        assert_eq!(pick(&names, apps, &vols(&[])), Pick::Mix(1.0));
        assert_eq!(pick(&names, apps, &vols(&[("Game", 0.5), ("Microphone", 0.5), ("Discord", 0.5)])), Pick::Mix(0.5));
        assert_eq!(pick(&names, apps, &vols(&[("Game", 0.0), ("Discord", 0.0)])), Pick::One(2, 1.0));
        assert_eq!(pick(&names, apps, &vols(&[("Microphone", 0.0)])), Pick::Several(vec![(1, 1.0), (3, 1.0)]));
        assert_eq!(pick(&names, apps, &vols(&[("Discord", 0.3)])), Pick::Several(vec![(1, 1.0), (2, 1.0), (3, 0.3)]));
        assert_eq!(pick(&names, apps, &vols(&[("Game", 0.0), ("Microphone", 0.0), ("Discord", 0.0)])), Pick::Nothing);
        // A piece with one app: its Mix is that app.
        let mix = vec!["Mix".to_string()];
        assert_eq!(pick(&mix, &["Game".to_string()], &vols(&[("Game", 0.4)])), Pick::Mix(0.4));
        assert_eq!(pick(&mix, &["Game".to_string()], &vols(&[("Game", 0.0)])), Pick::Nothing);
        // Apps not known (an older piece): the Mix.
        assert_eq!(pick(&mix, &[], &vols(&[])), Pick::Mix(1.0));
        // No Mix (an imported clip): the tracks themselves.
        let plain: Vec<String> = ["Game", "Mic"].iter().map(|s| s.to_string()).collect();
        assert_eq!(pick(&plain, &[], &vols(&[])), Pick::Several(vec![(0, 1.0), (1, 1.0)]));
        assert_eq!(pick(&plain, &[], &vols(&[("Game", 0.0)])), Pick::One(1, 1.0));
    }

    #[test]
    fn remixes_for_volumes() {
        let names: Vec<String> = ["Mix", "Game", "Discord"].iter().map(|s| s.to_string()).collect();
        assert!(!remix(&names, &[]));
        assert!(!remix(&names, &[1.0, 1.0, 1.0]));
        assert!(remix(&names, &[1.0, 1.0, 0.0]));
        assert!(remix(&names, &[1.0, 0.5, 1.0]));
        assert_eq!(kept_names(&names, &[1.0, 0.5, 0.0]), vec!["Mix", "Game"]);
    }

    #[test]
    fn pieces_name_their_tracks() {
        let mut p = Piece::default();
        assert_eq!(p.sound_names(), vec!["Mix"]);
        p.tracks = vec!["Game".into()];
        assert_eq!(p.sound_names(), vec!["Mix"]);
        p.tracks = vec!["Game".into(), "Discord".into()];
        assert_eq!(p.sound_names(), vec!["Mix", "Game", "Discord"]);
        // Older session files have no tracks.
        let old: Piece = serde_json::from_str(r#"{"file":"0001.mp4","start":0.0,"len":60.0,"bytes":1}"#).unwrap();
        assert!(old.tracks.is_empty());
    }
}
