//! Saved game clips and recordings (see `capture`): the small file beside
//! each, finding them all, and cutting one shorter. Used by the capture
//! helper (writing the side file) and by the Clips app (`apps::clips`).
//!
//! Cutting copies the picture and sound as they are, from the keyframe at or
//! before the start (a keyframe comes every second), so it takes a moment
//! and loses nothing.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use windows::core::{Result, GUID, HSTRING};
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

    /// The bookmarks of the part from `from` to `to` seconds, counted from `from`.
    pub fn cut(&self, from: f64, to: f64) -> Side {
        let mut s = self.clone();
        s.bookmarks = self
            .bookmarks
            .iter()
            .filter(|&&b| b >= from && b <= to)
            .map(|&b| ((b - from) * 10.0).round() / 10.0)
            .collect();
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

/// Every clip in `root` and its games' folders, the newest first.
pub fn list(root: &Path) -> Vec<Clip> {
    let mut out = Vec::new();
    let mut add = |p: PathBuf, game: &str| {
        let Ok(m) = std::fs::metadata(&p) else { return };
        let side = Side::load(&p).unwrap_or_default();
        let game = if side.game.is_empty() { game.to_string() } else { side.game.clone() };
        out.push(Clip {
            path: p,
            game,
            side,
            modified: m.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            bytes: m.len(),
        });
    };
    for e in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let p = e.path();
        if p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')) {
            continue; // the timeline (`.timeline`)
        }
        if p.is_dir() {
            let game = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            for f in std::fs::read_dir(&p).into_iter().flatten().flatten() {
                if is_video(&f.path()) {
                    add(f.path(), &game);
                }
            }
        } else if is_video(&p) {
            add(p, "");
        }
    }
    out.sort_by_key(|c| std::cmp::Reverse(c.modified));
    out
}

/// The games that have clips, in the order of their newest clip.
pub fn games(clips: &[Clip]) -> Vec<String> {
    let mut g: Vec<String> = Vec::new();
    for c in clips {
        if !c.game.is_empty() && !g.contains(&c.game) {
            g.push(c.game.clone());
        }
    }
    g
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
/// starts (the keyframe at or before `from`) and its length.
pub fn cut(src: &Path, dst: &Path, from: f64, to: f64) -> Result<(f64, f64)> {
    let (real, len) = join(&[(src.to_path_buf(), 0.0)], dst, from, to)?;
    if let Some(side) = Side::load(src) {
        side.cut(real, real + len).save(dst);
    }
    Ok((real, len))
}

/// Copies `from`..`to` seconds of pieces laid end to end (each a file and
/// where it starts, in seconds, all with the same tracks: a timeline's) to
/// `dst`, as `cut` does one file. Returns where the copy really starts and
/// its length.
pub fn join(pieces: &[(PathBuf, f64)], dst: &Path, from: f64, to: f64) -> Result<(f64, f64)> {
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
    let (base, last) = unsafe {
        let mut attrs: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attrs, 1)?;
        let attrs = attrs.ok_or_else(|| fail("no attributes"))?;
        attrs.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
        let sink = MFCreateSinkWriterFromURL(&HSTRING::from(dst.as_os_str()), None, &attrs)?;
        // Every stream of the first piece, as it is in the file (no decoding, no encoding).
        let mut streams: Vec<(u32, bool)> = Vec::new();
        {
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(first.0.as_os_str()), None)?;
            for i in 0u32.. {
                let Ok(t) = reader.GetNativeMediaType(i, 0) else { break };
                let video = t.GetMajorType().is_ok_and(|m| m == MFMediaType_Video);
                let out = sink.AddStream(&t)?;
                sink.SetInputMediaType(out, &t, None)?;
                streams.push((out, video));
            }
        }
        if streams.is_empty() {
            return Err(fail("no streams"));
        }
        let has_video = streams.iter().any(|s| s.1);
        sink.BeginWriting()?;
        let mut base: Option<i64> = None;
        let mut last = 0i64;
        for (n, (path, at)) in used.iter().enumerate() {
            let off = (at * 1e7) as i64;
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), None)?;
            let mut count = 0usize;
            for i in 0..streams.len() as u32 {
                let Ok(t) = reader.GetNativeMediaType(i, 0) else { break };
                reader.SetStreamSelection(i, true)?;
                reader.SetCurrentMediaType(i, None, &t)?;
                count += 1;
            }
            // The first piece from the keyframe at or before the start; the rest from their beginning.
            if n == 0 && start > off {
                reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(start - off))?;
            }
            let mut done = vec![false; count];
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
                let i = idx as usize;
                if i >= count {
                    break;
                }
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
                if base.is_none() && (streams[i].1 || !has_video) {
                    base = Some(t);
                }
                let Some(b) = base else { continue };
                if t < b {
                    continue;
                }
                s.SetSampleTime(t - b)?;
                sink.WriteSample(streams[i].0, &s)?;
                last = last.max(t - b + s.GetSampleDuration().unwrap_or(0));
            }
        }
        sink.Finalize()?;
        (base.ok_or_else(|| fail("nothing in that part"))?, last)
    };
    Ok((base as f64 / 1e7, last as f64 / 1e7))
}

/// The background timeline's folder, in the clips folder (hidden).
pub fn timeline_root(clips: &Path) -> PathBuf {
    clips.join(".timeline")
}

/// One play session of the background timeline (`session.json` in its folder):
/// the game kept on disk a minute at a time, oldest pieces let go as the
/// length or space limit is reached.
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
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Piece {
    /// Its file, in the session's folder.
    pub file: String,
    /// Where it starts and how long it is, in seconds from the session's start.
    pub start: f64,
    pub len: f64,
    pub bytes: u64,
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
/// is within `keep` seconds and `cap` bytes; a session left empty goes too.
pub fn prune(clips: &Path, keep: f64, cap: u64) {
    let mut all = sessions(clips);
    all.reverse(); // oldest first
    let mut len: f64 = all.iter().map(|(_, s)| s.pieces.iter().map(|p| p.len).sum::<f64>()).sum();
    let mut bytes: u64 = all.iter().map(|(_, s)| s.bytes()).sum();
    for (dir, s) in &mut all {
        let mut changed = false;
        while (len > keep || bytes > cap) && !s.pieces.is_empty() {
            let p = s.pieces.remove(0);
            let _ = std::fs::remove_file(dir.join(&p.file));
            len -= p.len;
            bytes = bytes.saturating_sub(p.bytes);
            changed = true;
        }
        if s.pieces.is_empty() {
            let _ = std::fs::remove_dir_all(&*dir);
        } else if changed {
            s.save(dir);
        }
        if len <= keep && bytes <= cap {
            break;
        }
    }
}

/// `cut`, then the cut copy takes the original's place (the original goes to
/// the Recycle Bin, so it can be had back). Returns the cut's length.
pub fn trim_in_place(owner: windows::Win32::Foundation::HWND, path: &Path, from: f64, to: f64) -> Result<f64> {
    let tmp = beside(path, "(cutting)");
    let (_, len) = match cut(path, &tmp, from, to) {
        Ok(r) => r,
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            let _ = std::fs::remove_file(Side::path_for(&tmp));
            return Err(e);
        }
    };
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
    std::fs::rename(&tmp, path).map_err(|_| windows::core::Error::new(E_FAIL, "couldn't put the cut in its place"))?;
    let _ = std::fs::rename(Side::path_for(&tmp), Side::path_for(path));
    Ok(len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn side_files_read_old_and_new() {
        // Phase 1's side file had no kind or bookmarks.
        let old: Side =
            serde_json::from_str(r#"{"game":"Hades","codec":"hevc","audio_tracks":["Mix","Game"]}"#).unwrap();
        assert_eq!(old.game, "Hades");
        assert!(old.bookmarks.is_empty());
        let s = Side { bookmarks: vec![2.0, 10.5, 30.0], ..old };
        assert_eq!(s.cut(10.0, 20.0).bookmarks, vec![0.5]);
    }

    #[test]
    fn sessions_span_their_pieces() {
        let p = |start: f64| Piece { file: format!("{start}.mp4"), start, len: 60.0, bytes: 10 };
        let s = Session { pieces: vec![p(60.0), p(120.0)], ..Default::default() };
        assert_eq!(s.span(), (60.0, 180.0));
        assert_eq!(s.bytes(), 20);
        assert_eq!(Session::default().span(), (0.0, 0.0));
    }
}
