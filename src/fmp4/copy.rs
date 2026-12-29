//! Part of ordinary MP4s, one after another, copied into one MP4 without
//! decoding: what Clips saves from its timeline (a file a minute) or cuts
//! out of a clip.
//!
//! Media Foundation can do it too, but hands over every frame and sound
//! packet one at a time through its own queues, so an hour took minutes.
//! This reads the files' indexes, then copies what's between them as it is:
//! about as long as copying the files takes.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use super::{bad, be32, be64, boxes, child, finish, start, track_of, whole, Out, Track};

/// One frame or sound packet: when it's decoded and shown, in seconds along
/// the whole, and where it is in its file.
#[derive(Clone, Copy, Debug)]
struct Sample {
    at: u64,
    size: u32,
    /// In the track's own clock, along the whole.
    dts: i64,
    dur: u32,
    cto: i32,
    sync: bool,
    /// When it's shown (seconds along the whole).
    shown: f64,
}

/// A file's `moov`, wherever it is in it.
fn moov(path: &Path) -> io::Result<Vec<u8>> {
    let mut f = File::open(path)?;
    let len = f.metadata()?.len();
    let mut at = 0u64;
    let mut head = [0u8; 16];
    while at + 8 <= len {
        f.seek(SeekFrom::Start(at))?;
        f.read_exact(&mut head[..8])?;
        let (mut size, mut hl) = (be32(&head, 0) as u64, 8u64);
        if size == 1 {
            f.read_exact(&mut head[8..16])?;
            (size, hl) = (be64(&head, 8), 16);
        } else if size == 0 {
            size = len - at;
        }
        if size < hl || at + size > len {
            break;
        }
        match &head[4..8] {
            b"moof" => return Err(bad("a fragmented file")),
            b"moov" if size < 1 << 30 => {
                let mut b = vec![0u8; (size - hl) as usize];
                f.read_exact(&mut b)?;
                return Ok(b);
            }
            _ => {}
        }
        at += size;
    }
    Err(bad("no index"))
}

/// The gap a track's edit list starts with, in seconds.
fn gap(trak: &[u8], movie_scale: u32) -> f64 {
    let Some(l) = child(trak, b"edts").and_then(|e| child(e, b"elst")) else { return 0.0 };
    let v1 = l.first() == Some(&1);
    let step = if v1 { 20 } else { 12 };
    let mut ticks = 0u64;
    for at in (0..be32(l, 4) as usize).map(|i| 8 + i * step) {
        let (len, from) = if v1 {
            (be64(l, at), be64(l, at + 8) as i64)
        } else {
            (be32(l, at) as u64, be32(l, at + 4) as i32 as i64)
        };
        if from >= 0 {
            break;
        }
        ticks += len;
    }
    ticks as f64 / movie_scale.max(1) as f64
}

/// A table's entries, `n` 32-bit numbers each, after its count (`from`: where that is).
fn entries(b: &[u8], from: usize, n: usize) -> impl Iterator<Item = &[u8]> {
    let count = (be32(b, from) as usize).min(b.len().saturating_sub(from + 4) / (4 * n));
    b.get(from + 4..).unwrap_or_default().chunks_exact(4 * n).take(count)
}

/// The tracks of an ordinary MP4 that starts at `at` seconds along the
/// whole: what each is, and all its samples.
fn tracks(path: &Path, at: f64) -> io::Result<Vec<(Track, Vec<Sample>)>> {
    let moov = moov(path)?;
    if child(&moov, b"mvex").is_some() {
        return Err(bad("a fragmented file"));
    }
    let movie_scale = child(&moov, b"mvhd").map_or(1000, |m| be32(m, if m.first() == Some(&1) { 20 } else { 12 }));
    let mut out = Vec::new();
    for (kind, s, body, e) in boxes(&moov) {
        if &kind != b"trak" {
            continue;
        }
        let track = track_of(&super::bx(b"moov", &moov[s..e]))?;
        let trak = &moov[body..e];
        let stbl = child(trak, b"mdia")
            .and_then(|m| child(m, b"minf"))
            .and_then(|m| child(m, b"stbl"))
            .ok_or_else(|| bad("no sample table"))?;
        out.push((track.clone(), samples(stbl, &track, at + gap(trak, movie_scale))?));
    }
    Ok(out)
}

fn samples(stbl: &[u8], track: &Track, at: f64) -> io::Result<Vec<Sample>> {
    let scale = track.timescale as f64;
    let sizes = child(stbl, b"stsz").ok_or_else(|| bad("no sizes"))?;
    let (all, n) = (be32(sizes, 4), be32(sizes, 8) as usize);
    if all == 0 && sizes.len() < 12 + n * 4 {
        return Err(bad("short sizes"));
    }
    let size = |i: usize| if all > 0 { all } else { be32(sizes, 12 + i * 4) };
    let chunks: Vec<u64> = match (child(stbl, b"stco"), child(stbl, b"co64")) {
        (Some(c), _) => entries(c, 4, 1).map(|e| be32(e, 0) as u64).collect(),
        (_, Some(c)) => entries(c, 4, 2).map(|e| be64(e, 0)).collect(),
        _ => return Err(bad("no chunks")),
    };
    // Where each is: chunk by chunk, one after another in each.
    let mut out: Vec<Sample> = Vec::with_capacity(n);
    let per: Vec<(usize, usize)> = child(stbl, b"stsc")
        .map(|c| entries(c, 4, 3).map(|e| (be32(e, 0) as usize, be32(e, 4) as usize)).collect())
        .unwrap_or_default();
    let mut k = 0;
    for (c, &from) in chunks.iter().enumerate() {
        while per.get(k + 1).is_some_and(|p| p.0 <= c + 1) {
            k += 1;
        }
        let mut pos = from;
        for _ in 0..per.get(k).map_or(0, |p| p.1) {
            if out.len() == n {
                break;
            }
            let size = size(out.len());
            out.push(Sample { at: pos, size, dts: 0, dur: 0, cto: 0, sync: true, shown: 0.0 });
            pos += size as u64;
        }
    }
    if out.len() != n {
        return Err(bad("samples without a place"));
    }
    // When each is, on the whole's clock.
    let from = (at * scale).round() as i64;
    let mut t = from;
    let mut k = 0;
    for e in child(stbl, b"stts").into_iter().flat_map(|c| entries(c, 4, 2)) {
        for _ in 0..be32(e, 0) {
            let Some(s) = out.get_mut(k) else { break };
            (s.dts, s.dur) = (t, be32(e, 4));
            t += s.dur as i64;
            k += 1;
        }
    }
    if k < n {
        return Err(bad("samples without a time"));
    }
    let mut k = 0;
    for e in child(stbl, b"ctts").into_iter().flat_map(|c| entries(c, 4, 2)) {
        for _ in 0..be32(e, 0) {
            let Some(s) = out.get_mut(k) else { break };
            s.cto = be32(e, 4) as i32;
            k += 1;
        }
    }
    if let Some(keys) = child(stbl, b"stss") {
        out.iter_mut().for_each(|s| s.sync = false);
        for e in entries(keys, 4, 1) {
            if let Some(s) = (be32(e, 0) as usize).checked_sub(1).and_then(|i| out.get_mut(i)) {
                s.sync = true;
            }
        }
    }
    for s in &mut out {
        s.shown = (s.dts + s.cto as i64 - track.media_time) as f64 / scale;
    }
    Ok(out)
}

/// What has to be the same for samples of two files to be one track: its
/// kind and clock, and how to decode it (not its bitrate, or its longest frame).
fn form(t: &Track) -> ([u8; 4], u32, Vec<u8>) {
    let entry = t.stsd.get(16..).unwrap_or_default();
    let kind = entry.get(4..8).unwrap_or_default();
    let mut how = kind.to_vec();
    if &t.handler == b"vide" {
        // Width and height, then the decoder's own box.
        how.extend(entry.get(32..36).unwrap_or_default());
        let inner = entry.get(86..).unwrap_or_default();
        for b in [b"avcC", b"hvcC", b"av1C", b"colr"] {
            how.extend(whole(inner, b).unwrap_or_default());
        }
    } else {
        // Channels and rate, then the AAC description (tag 5) in its `esds`.
        how.extend(entry.get(24..36).unwrap_or_default());
        if let Some(e) = child(entry.get(36..).unwrap_or_default(), b"esds") {
            how.extend(aac(e.get(4..).unwrap_or_default()).unwrap_or(e));
        }
    }
    (t.handler, t.timescale, how)
}

/// The decoder's own description in an `esds` (inside its tags 3 and 4).
fn aac(mut b: &[u8]) -> Option<&[u8]> {
    loop {
        let tag = *b.first()?;
        let (mut at, mut len) = (1, 0usize);
        loop {
            let v = *b.get(at)?;
            at += 1;
            len = len << 7 | (v & 0x7F) as usize;
            if v & 0x80 == 0 {
                break;
            }
        }
        b = b.get(at..)?;
        match tag {
            3 => {
                let flags = *b.get(2)?;
                if flags & 0xE0 != 0 {
                    return None;
                }
                b = b.get(3..)?;
            }
            4 => b = b.get(13..)?,
            5 => return b.get(..len),
            _ => return None,
        }
    }
}

/// Where a copy of `pieces` from `from` to `to` really starts (the picture's
/// keyframe at or before `from`) and ends, in seconds along the whole.
pub fn span(pieces: &[(PathBuf, f64)], from: f64, to: f64) -> io::Result<(f64, f64)> {
    let picture = |p: &(PathBuf, f64)| -> io::Result<Vec<Sample>> {
        let t = tracks(&p.0, p.1)?.into_iter().find(|t| &t.0.handler == b"vide");
        Ok(t.ok_or_else(|| bad("no picture"))?.1)
    };
    let (first, last) = (pieces.first().ok_or_else(|| bad("nothing there"))?, &pieces[pieces.len() - 1]);
    let start = keyframe(&picture(first)?, from)?;
    let end = picture(last)?.iter().map(|s| s.shown).fold(start, f64::max);
    // (And a frame, for how long the last is shown.)
    Ok((start, (end + 0.05).min(to)))
}

/// When the last keyframe at or before `from` is shown (or the first there is).
fn keyframe(picture: &[Sample], from: f64) -> io::Result<f64> {
    let keys = || picture.iter().filter(|s| s.sync);
    let key = keys().take_while(|s| s.shown <= from + 1e-4).last().or_else(|| keys().next());
    Ok(key.ok_or_else(|| bad("no keyframe"))?.shown)
}

/// Copies `from`..`to` seconds of `pieces` (each a file and where it starts,
/// in seconds along the whole) to `dst`: the picture, and the sound tracks
/// `sounds` picks (by their place among a file's; one not in every piece is
/// silent where it's missing). Before them goes the first track of `new`, a
/// file with sound made for the copy, from its very start.
///
/// It starts on the picture's keyframe at or before `from`; sound before
/// that is left out. Returns where that is and how long the copy is.
/// `said` hears how far along it is (0 to 1).
pub fn copy(
    pieces: &[(PathBuf, f64)],
    sounds: &dyn Fn(usize) -> bool,
    new: Option<&Path>,
    dst: &Path,
    from: f64,
    to: f64,
    said: &dyn Fn(f32),
) -> io::Result<(f64, f64)> {
    // The copy's tracks: what each is, and its samples (each with the file it's in).
    let mut kept: Vec<(Track, Vec<(usize, Sample)>)> = Vec::new();
    let mut files: Vec<PathBuf> = pieces.iter().map(|p| p.0.clone()).collect();
    let mut base = None;
    let mut places: Vec<usize> = Vec::new();
    for (n, (path, at)) in pieces.iter().enumerate() {
        let all = tracks(path, *at)?;
        let picture = all.iter().position(|t| &t.0.handler == b"vide").ok_or_else(|| bad("no picture"))?;
        let heard: Vec<usize> = (0..all.len()).filter(|&i| &all[i].0.handler == b"soun").collect();
        let base = match base {
            Some(b) => b,
            None => {
                places = (0..heard.len()).filter(|&k| sounds(k)).collect();
                *base.insert(keyframe(&all[picture].1, from)?)
            }
        };
        let these = std::iter::once(Some(picture)).chain(places.iter().map(|&k| heard.get(k).copied()));
        for (k, place) in these.enumerate() {
            let Some((track, samples)) = place.and_then(|i| all.get(i)) else {
                // (Silent in this piece.)
                continue;
            };
            if n == 0 {
                kept.push((track.clone(), Vec::new()));
            }
            let (as_first, list) = &mut kept[k];
            if form(as_first) != form(track) {
                return Err(bad("the pieces are described differently"));
            }
            // Its picture may start later in its own time than the first's.
            let shift = as_first.media_time - track.media_time;
            let video = k == 0;
            let half = 0.5 / track.timescale as f64;
            for s in samples {
                // (Frames go in the order they're decoded, which can be another than they're shown in.)
                if s.shown - s.cto as f64 / track.timescale as f64 > to {
                    break;
                }
                if s.shown < base - half - 1e-6 {
                    // (Frames shown before the keyframe can come after it: they need the ones before.)
                    continue;
                }
                let mut s = *s;
                s.dts += shift;
                if let Some((_, last)) = list.last_mut() {
                    // The last packets of a piece can run into the next one.
                    if s.dts <= last.dts {
                        if !video {
                            continue;
                        }
                        s.dts = last.dts + 1;
                    }
                }
                list.push((n, s));
            }
        }
    }
    let base = base.ok_or_else(|| bad("nothing there"))?;
    if let Some(path) = new {
        let (track, samples) = tracks(path, base)?.into_iter().next().ok_or_else(|| bad("no sound"))?;
        kept.insert(1, (track, samples.into_iter().map(|s| (files.len(), s)).collect()));
        files.push(path.to_path_buf());
    }
    let total: u64 = kept.iter().flat_map(|t| &t.1).map(|s| s.1.size as u64).sum();
    if kept[0].1.is_empty() {
        return Err(bad("nothing in that part"));
    }

    // A second of each at a time, so picture and sound stay near each other in the file.
    let (mut f, mdat_at) = start(dst)?;
    let mut pos = mdat_at + 16;
    let mut outs: Vec<Out> =
        kept.iter().map(|t| Out { track: t.0.clone(), samples: Vec::new(), chunks: Vec::new(), delay: 0.0 }).collect();
    let mut open: Vec<Option<File>> = files.iter().map(|_| None).collect();
    let mut at = vec![0usize; kept.len()];
    let mut buf = Vec::new();
    let mut done = 0u64;
    let mut sec = base.floor();
    while at.iter().zip(&kept).any(|(a, t)| *a < t.1.len()) {
        sec += 1.0;
        for (k, (track, list)) in kept.iter().enumerate() {
            let scale = track.timescale as f64;
            while let Some(&(file, first)) = list.get(at[k]) {
                // The run of them there: in one file, up to the end of this second.
                let n = list[at[k]..].iter().take_while(|s| s.0 == file && (s.1.dts as f64) < sec * scale).count();
                if n == 0 {
                    break;
                }
                let run = &list[at[k]..at[k] + n];
                let src = match &mut open[file] {
                    Some(f) => f,
                    none => none.insert(File::open(&files[file])?),
                };
                let o = &mut outs[k];
                o.chunks.push((o.samples.len(), n, pos));
                // Read together where they're near each other in the file.
                let (mut i, mut lo) = (0, first.at);
                while i < n {
                    let mut j = i;
                    let mut hi = lo;
                    while let Some((_, s)) = run.get(j).filter(|(_, s)| s.at >= hi && s.at - hi < 1 << 16) {
                        hi = s.at + s.size as u64;
                        j += 1;
                    }
                    if hi - lo > 1 << 30 {
                        return Err(bad("a second too big"));
                    }
                    buf.resize((hi - lo) as usize, 0);
                    src.seek(SeekFrom::Start(lo))?;
                    src.read_exact(&mut buf)?;
                    for (_, s) in &run[i..j] {
                        let a = (s.at - lo) as usize;
                        f.write_all(&buf[a..a + s.size as usize])?;
                        o.samples.push((pos, s.size, s.dts, s.dur, s.cto, s.sync));
                        pos += s.size as u64;
                        done += s.size as u64;
                    }
                    i = j;
                    lo = run.get(i).map_or(0, |s| s.1.at);
                }
                at[k] += n;
            }
        }
        said((done as f64 / total.max(1) as f64).min(0.99) as f32);
    }
    let secs = finish(f, mdat_at, pos, outs)?;
    said(1.0);
    Ok((base, secs))
}

/// Sound track `k`'s packets.
#[cfg(test)]
pub fn packets(path: &Path, k: usize) -> io::Result<Vec<Vec<u8>>> {
    let (_, list) = tracks(path, 0.0)?.into_iter().filter(|t| &t.0.handler == b"soun").nth(k).ok_or_else(|| bad("no sound"))?;
    let mut f = File::open(path)?;
    list.iter()
        .map(|s| {
            let mut b = vec![0; s.size as usize];
            f.seek(SeekFrom::Start(s.at))?;
            f.read_exact(&mut b)?;
            Ok(b)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_aac_description_in_its_tags() {
        // As ffmpeg writes them (long lengths) and as Windows does (short ones).
        let long = [3, 0x80, 0x80, 0x80, 34, 0, 1, 0, 4, 0x80, 0x80, 0x80, 20, 0x40, 0x15];
        let mut b = long.to_vec();
        b.extend([0; 11]);
        b.extend([5, 0x80, 0x80, 0x80, 2, 0x11, 0x90, 6, 0x80, 0x80, 0x80, 1, 2]);
        assert_eq!(aac(&b), Some(&[0x11, 0x90][..]));
        let mut b = vec![3, 25, 0, 0, 0, 4, 17, 0x40, 0x15];
        b.extend([0; 11]);
        b.extend([5, 2, 0x11, 0x90, 6, 1, 2]);
        assert_eq!(aac(&b), Some(&[0x11, 0x90][..]));
        assert_eq!(aac(&[9, 1, 0]), None);
    }
}
