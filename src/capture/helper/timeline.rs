//! The background timeline (`clips_timeline`), as Steam's background
//! recording: while a game plays, everything is also written to disk, a
//! minute at a time, in a session folder of the clips folder's `.timeline`
//! (see `crate::clips::Session`). The oldest minutes are let go once the
//! timeline is longer than `clips_timeline_seconds`: the length picked is
//! what's kept, whatever it takes on disk (`clips_timeline_gb` is no longer
//! a limit). Only if the drive gets nearly full (`ROOM`) do the oldest
//! minutes go sooner, said once in the notch. Clips shows each session to
//! scrub and save from.
//!
//! The pieces hold the picture as the encoder made it, the sound mixed, and
//! each app's sound as a track of its own (the apps as each piece began,
//! named in `Piece::tracks`). Pieces can differ in their tracks, so a part
//! saved across them takes one track, made from the apps picked
//! (`crate::clips::join_picking`).

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use super::record::{fresh, newest_key, Writer, SOUND_LAG};
use super::{Shared, SECOND};
use crate::clips::{Piece, Session};
use crate::config;

/// How long each piece is (it ends on the first keyframe after this).
const PIECE: i64 = 60 * SECOND;
/// The free space the timeline always leaves on its drive: 10 GB, or a
/// twentieth of a drive smaller than 200 GB.
const ROOM: u64 = 10 * 1024 * 1024 * 1024;

/// How many bytes short of `ROOM` the drive `dir` is on (0 when there's room,
/// or its free space can't be read).
fn room_short(dir: &Path) -> u64 {
    match crate::clips::drive_space(dir) {
        Some((free, total)) => ROOM.min(total / 20).saturating_sub(free),
        None => 0,
    }
}

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// The session's folder: "<game> <date and time>".
fn session_dir(shared: &Shared) -> PathBuf {
    let root = crate::clips::timeline_root(&shared.settings.folder());
    if std::fs::create_dir_all(&root).is_ok() {
        use windows::core::HSTRING;
        use windows::Win32::Storage::FileSystem::{SetFileAttributesW, FILE_ATTRIBUTE_HIDDEN};
        unsafe {
            let _ = SetFileAttributesW(&HSTRING::from(root.as_os_str()), FILE_ATTRIBUTE_HIDDEN);
        }
    }
    let game: String =
        shared.game_name.chars().map(|c| if "<>:\"/\\|?*".contains(c) || c.is_control() { ' ' } else { c }).collect();
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    let dir = root.join(format!(
        "{} {:04}-{:02}-{:02} {:02}-{:02}-{:02}",
        game.trim(),
        t.wYear,
        t.wMonth,
        t.wDay,
        t.wHour,
        t.wMinute,
        t.wSecond
    ));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

pub fn run(shared: &Shared) {
    if let Err(e) = write(shared) {
        config::log(&format!("capture: timeline stopped ({e})"));
    }
}

fn write(shared: &Shared) -> windows::core::Result<()> {
    let never = AtomicBool::new(false);
    let Some((format, t0)) = newest_key(shared, &never) else { return Ok(()) };
    let dir = session_dir(shared);
    let clips = shared.settings.folder();
    let keep = shared.settings.timeline_seconds as f64;
    // Said once a session: the drive filled up, so the timeline is shorter.
    let mut told_room = false;
    let mut session = Session {
        game: shared.game_name.clone(),
        started: unix_now(),
        codec: format.codec.clone(),
        ..Default::default()
    };
    config::log(&format!("capture: timeline in {}", dir.display()));
    let mut n = 1;
    let mut piece = dir.join(format!("{n:04}.mp4"));
    let mut tracks = apps(shared);
    let mut w = Writer::open(&piece, &format, t0, streams(&tracks))?;
    // The keyframe the piece ends on, once it's come.
    let mut closing: Option<i64> = None;
    let mut marks = 0;
    loop {
        let stopping = shared.stop.load(std::sync::atomic::Ordering::Acquire);
        if closing.is_none() {
            let packets = fresh(shared, w.written);
            // A minute in, the piece ends on the next keyframe (the next one starts there).
            let cut = packets.iter().position(|p| p.key && p.time - w.t0 >= PIECE);
            match cut {
                Some(i) => {
                    w.video(&packets[..i])?;
                    closing = Some(packets[i].time);
                }
                None => w.video(&packets)?,
            }
        }
        // The sound comes a moment late: a piece closes once its sound is in.
        let at = shared.clock() - SOUND_LAG;
        let close = match closing {
            Some(k) => at >= k || stopping,
            None => stopping,
        };
        if close {
            w.sound(shared, closing.unwrap_or(w.end), true)?;
            let start = (w.t0 - t0) as f64 / SECOND as f64;
            let len = w.finish()?;
            let bytes = std::fs::metadata(&piece).map(|m| m.len()).unwrap_or(0);
            let file = piece.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
            session.pieces.push(Piece { file, start, len, bytes, tracks: tracks.clone() });
            save_marks(shared, &mut session, t0);
            session.save(&dir);
            let for_room = crate::clips::prune(&clips, keep, room_short(&clips));
            if for_room > 0 {
                config::log(&format!(
                    "capture: drive nearly full, the timeline let {} MB go early",
                    for_room / (1024 * 1024)
                ));
                if !told_room {
                    told_room = true;
                    super::say("notice Your drive is nearly full, so the timeline is keeping less than you set");
                }
            }
            // What pruning left (all of it gone, with a tiny limit: the folder's made again).
            match Session::load(&dir) {
                Some(s) => session.pieces = s.pieces,
                None => {
                    session.pieces.clear();
                    let _ = std::fs::create_dir_all(&dir);
                }
            }
            if stopping {
                break;
            }
            let Some(k) = closing.take() else { break };
            n += 1;
            piece = dir.join(format!("{n:04}.mp4"));
            tracks = apps(shared);
            w = Writer::open(&piece, &format, k, streams(&tracks))?;
            continue;
        }
        w.sound(shared, at, false)?;
        // A bookmark or a highlight: saved with the session straight away.
        let count = shared.marks.lock().map(|m| m.len()).unwrap_or(0)
            + shared.highlights.lock().map(|h| h.len()).unwrap_or(0);
        if count != marks {
            marks = count;
            if !session.pieces.is_empty() {
                save_marks(shared, &mut session, t0);
                session.save(&dir);
            }
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Ok(())
}

/// The apps making sound so far, in `Shared::tracks`' order: a piece holds
/// the Mix and, with more than one, each of them as a track of its own (so
/// Clips can pick which are heard and saved). Apps that start mid-piece are
/// in its Mix only (an MP4's tracks are fixed when it's begun).
fn apps(shared: &Shared) -> Vec<String> {
    shared.tracks.lock().map(|t| t.iter().map(|t| t.name.clone()).collect()).unwrap_or_default()
}

/// How many sound tracks a piece with `apps` holds.
fn streams(apps: &[String]) -> usize {
    if apps.len() > 1 {
        1 + apps.len()
    } else {
        1
    }
}

/// The session's bookmarks and highlights, from the helper's (in seconds from its start).
fn save_marks(shared: &Shared, session: &mut Session, t0: i64) {
    let marks = shared.marks.lock().unwrap_or_else(|e| e.into_inner());
    session.bookmarks =
        marks.iter().filter(|&&m| m >= t0).map(|&m| ((m - t0) as f64 / SECOND as f64 * 10.0).round() / 10.0).collect();
    let all = shared.highlights.lock().unwrap_or_else(|e| e.into_inner());
    session.highlights = super::clip::highlights_within(&all, t0, i64::MAX);
}
