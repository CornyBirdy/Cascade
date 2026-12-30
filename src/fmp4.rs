//! Fragmented MP4 (DASH) pieces joined into one ordinary MP4, copying the
//! picture and sound as they are (no decoding, no encoding). Steam's game
//! recording keeps its clips this way (see `clipimport`): each stream (one
//! picture, one sound) is an `init-streamN.m4s` (the stream's description)
//! and `chunk-streamN-00001.m4s`... (a few seconds each, a fragment per
//! frame), with a `session.mpd` saying what they are.
//!
//! Joining reads only the small index boxes of each piece first (to know
//! every frame's time, size and place), then copies the frames into one
//! `mdat`, a piece of each stream at a time so picture and sound stay near
//! each other in the file, and writes the index (`moov`) at the end.
//!
//! Plain Rust over files: no Windows calls, so it's tested on its own.

pub mod copy;

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// One stream of a recording: its description and its pieces, in order.
#[derive(Clone, Debug, Default)]
pub struct Stream {
    pub init: PathBuf,
    pub chunks: Vec<PathBuf>,
}

/// One recording session (a DASH folder): its streams, and the part of it
/// to keep, in seconds of its own time (the pieces' clock), if not all.
#[derive(Clone, Debug, Default)]
pub struct Part {
    pub streams: Vec<Stream>,
    pub range: Option<(f64, f64)>,
}

/// What a join came to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Joined {
    /// Where the copy starts, in the first part's own seconds (the picture's
    /// keyframe at or before the range's start).
    pub start: f64,
    /// Its length, in seconds.
    pub secs: f64,
    /// The picture's codec ("hevc", "h264", "av1"), as Cascade's side files name it.
    pub codec: &'static str,
}

fn bad(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.to_string())
}

// ------------------------------------------------------------ reading --

fn be16(b: &[u8], at: usize) -> u16 {
    b.get(at..at + 2).map_or(0, |s| u16::from_be_bytes([s[0], s[1]]))
}

fn be32(b: &[u8], at: usize) -> u32 {
    b.get(at..at + 4).map_or(0, |s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn be64(b: &[u8], at: usize) -> u64 {
    b.get(at..at + 8).map_or(0, |s| {
        let mut a = [0u8; 8];
        a.copy_from_slice(s);
        u64::from_be_bytes(a)
    })
}

/// The boxes directly inside `b`: (type, start of the whole box, start of
/// its contents, end).
fn boxes(b: &[u8]) -> Vec<([u8; 4], usize, usize, usize)> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while at + 8 <= b.len() {
        let mut size = be32(b, at) as u64;
        let mut kind = [0u8; 4];
        kind.copy_from_slice(&b[at + 4..at + 8]);
        let mut head = 8usize;
        if size == 1 {
            size = be64(b, at + 8);
            head = 16;
        } else if size == 0 {
            size = (b.len() - at) as u64;
        }
        if size < head as u64 || at as u64 + size > b.len() as u64 {
            break;
        }
        let end = at + size as usize;
        out.push((kind, at, at + head, end));
        at = end;
    }
    out
}

fn child<'a>(b: &'a [u8], kind: &[u8; 4]) -> Option<&'a [u8]> {
    boxes(b).into_iter().find(|x| &x.0 == kind).map(|x| &b[x.2..x.3])
}

/// The box `kind` with its header (as it was in the file).
fn whole<'a>(b: &'a [u8], kind: &[u8; 4]) -> Option<&'a [u8]> {
    boxes(b).into_iter().find(|x| &x.0 == kind).map(|x| &b[x.1..x.3])
}

/// What a stream's `init` says about it.
#[derive(Clone, Debug, PartialEq)]
struct Track {
    id: u32,
    handler: [u8; 4],
    timescale: u32,
    language: u16,
    /// The last 60 bytes of `tkhd` (layer, volume, matrix, width, height).
    tkhd_tail: Vec<u8>,
    hdlr: Vec<u8>,
    /// The media header (`vmhd`, `smhd`...) and `dinf`, as they were.
    minf_head: Vec<u8>,
    stsd: Vec<u8>,
    /// Where the picture starts in the media's own time (its edit list).
    media_time: i64,
    /// `trex` defaults: duration, size, flags.
    defaults: (u32, u32, u32),
}

fn track_of(init: &[u8]) -> io::Result<Track> {
    let moov = child(init, b"moov").ok_or_else(|| bad("no moov"))?;
    let trak = child(moov, b"trak").ok_or_else(|| bad("no trak"))?;
    let tkhd = child(trak, b"tkhd").ok_or_else(|| bad("no tkhd"))?;
    let id = if tkhd.first() == Some(&1) { be32(tkhd, 20) } else { be32(tkhd, 12) };
    let tkhd_tail = tkhd.get(tkhd.len().saturating_sub(60)..).unwrap_or_default().to_vec();
    let mdia = child(trak, b"mdia").ok_or_else(|| bad("no mdia"))?;
    let mdhd = child(mdia, b"mdhd").ok_or_else(|| bad("no mdhd"))?;
    let (timescale, language) =
        if mdhd.first() == Some(&1) { (be32(mdhd, 20), be16(mdhd, 32)) } else { (be32(mdhd, 12), be16(mdhd, 20)) };
    if timescale == 0 {
        return Err(bad("no timescale"));
    }
    let hdlr = whole(mdia, b"hdlr").ok_or_else(|| bad("no hdlr"))?.to_vec();
    let mut handler = [0u8; 4];
    handler.copy_from_slice(hdlr.get(16..20).ok_or_else(|| bad("short hdlr"))?);
    let minf = child(mdia, b"minf").ok_or_else(|| bad("no minf"))?;
    let mut minf_head = Vec::new();
    for (k, s, _, e) in boxes(minf) {
        if &k != b"stbl" {
            minf_head.extend_from_slice(&minf[s..e]);
        }
    }
    let stbl = child(minf, b"stbl").ok_or_else(|| bad("no stbl"))?;
    let stsd = whole(stbl, b"stsd").ok_or_else(|| bad("no stsd"))?.to_vec();
    let media_time = child(trak, b"edts")
        .and_then(|e| child(e, b"elst"))
        .and_then(|l| {
            // The first edit that isn't a gap.
            let v1 = l.first() == Some(&1);
            let n = be32(l, 4) as usize;
            let step = if v1 { 20 } else { 12 };
            (0..n).map(|i| 8 + i * step).find_map(|at| {
                let t = if v1 { be64(l, at + 8) as i64 } else { be32(l, at + 4) as i32 as i64 };
                (t >= 0).then_some(t)
            })
        })
        .unwrap_or(0);
    let defaults = child(moov, b"mvex")
        .map(|m| {
            boxes(m)
                .into_iter()
                .filter(|x| &x.0 == b"trex")
                .map(|x| &m[x.2..x.3])
                .find(|t| be32(t, 4) == id)
                .or_else(|| child(m, b"trex"))
                .map_or((0, 0, 0), |t| (be32(t, 12), be32(t, 16), be32(t, 20)))
        })
        .unwrap_or((0, 0, 0));
    Ok(Track { id, handler, timescale, language, tkhd_tail, hdlr, minf_head, stsd: retag(stsd), media_time, defaults })
}

/// `hev1`/`avc3` (parameter sets may be in the frames) as `hvc1`/`avc1` when
/// the description holds them too: what Windows and most players expect.
fn retag(mut stsd: Vec<u8>) -> Vec<u8> {
    // Header (8), version and flags (4), entry count (4), then the first entry.
    let entry = 16;
    let (Some(kind), Some(size)) = (stsd.get(entry + 4..entry + 8), Some(be32(&stsd, entry) as usize)) else {
        return stsd;
    };
    let to: &[u8; 4] = match kind {
        b"hev1" => b"hvc1",
        b"avc3" => b"avc1",
        _ => return stsd,
    };
    // A visual sample entry's own fields are 78 bytes, then its boxes.
    let Some(body) = stsd.get(entry + 8 + 78..(entry + size).min(stsd.len())) else { return stsd };
    let complete = match to {
        b"hvc1" => child(body, b"hvcC").is_some_and(|c| {
            let mut have = [false; 3];
            let n = c.get(22).copied().unwrap_or(0) as usize;
            let mut at = 23;
            for _ in 0..n {
                let ty = c.get(at).copied().unwrap_or(0) & 0x3F;
                let count = be16(c, at + 1) as usize;
                at += 3;
                for _ in 0..count {
                    let len = be16(c, at) as usize;
                    if (32..=34).contains(&ty) && len > 0 {
                        have[(ty - 32) as usize] = true;
                    }
                    at += 2 + len;
                }
            }
            have.iter().all(|h| *h)
        }),
        _ => child(body, b"avcC").is_some_and(|c| {
            let sps = c.get(5).copied().unwrap_or(0) & 0x1F;
            let pps_at =
                6 + (0..sps as usize).try_fold(0usize, |at, _| Some(at + 2 + be16(c, 6 + at) as usize)).unwrap_or(0);
            sps > 0 && c.get(pps_at).copied().unwrap_or(0) > 0
        }),
    };
    if complete {
        stsd[entry + 4..entry + 8].copy_from_slice(to);
    }
    stsd
}

/// One frame (or sound packet) in a piece.
#[derive(Clone, Copy, Debug, Default)]
struct Sample {
    /// Where it is in its piece's file, and how big.
    at: u64,
    size: u32,
    /// Its decode time and length, in the track's timescale.
    dts: i64,
    dur: u32,
    cto: i32,
    sync: bool,
}

/// The index boxes (`moof`) of a piece, read without its frames.
fn moofs(path: &Path) -> io::Result<Vec<(u64, Vec<u8>)>> {
    let mut f = File::open(path)?;
    let len = f.metadata()?.len();
    let mut out = Vec::new();
    let mut at = 0u64;
    let mut head = [0u8; 16];
    while at + 8 <= len {
        f.seek(SeekFrom::Start(at))?;
        f.read_exact(&mut head[..8])?;
        let mut size = be32(&head, 0) as u64;
        let mut hl = 8u64;
        if size == 1 {
            f.read_exact(&mut head[8..16])?;
            size = be64(&head, 8);
            hl = 16;
        } else if size == 0 {
            size = len - at;
        }
        if size < hl || at + size > len {
            break;
        }
        if &head[4..8] == b"moof" {
            let mut b = vec![0u8; (size - hl) as usize];
            f.read_exact(&mut b)?;
            out.push((at, b));
        }
        at += size;
    }
    Ok(out)
}

/// Every sample of `track` in a piece, in order. `next` is the decode time
/// the piece starts at if a fragment doesn't say (`tfdt`).
fn samples(path: &Path, track: &Track, next: &mut i64) -> io::Result<Vec<Sample>> {
    let mut out = Vec::new();
    for (moof_at, moof) in moofs(path)? {
        let mut after_prev = moof_at; // where the previous track fragment's data ended
        let mut first_traf = true;
        for (k, _, s, e) in boxes(&moof) {
            if &k != b"traf" {
                continue;
            }
            let traf = &moof[s..e];
            let Some(tfhd) = child(traf, b"tfhd") else { continue };
            let flags = be32(tfhd, 0) & 0xFF_FFFF;
            let id = be32(tfhd, 4);
            let mut at = 8;
            let base = if flags & 0x1 != 0 {
                at += 8;
                be64(tfhd, 8)
            } else if flags & 0x2_0000 != 0 || first_traf {
                moof_at
            } else {
                after_prev
            };
            first_traf = false;
            if flags & 0x2 != 0 {
                at += 4;
            }
            let mut def = track.defaults;
            if flags & 0x8 != 0 {
                def.0 = be32(tfhd, at);
                at += 4;
            }
            if flags & 0x10 != 0 {
                def.1 = be32(tfhd, at);
                at += 4;
            }
            if flags & 0x20 != 0 {
                def.2 = be32(tfhd, at);
            }
            if let Some(tfdt) = child(traf, b"tfdt") {
                *next = if tfdt.first() == Some(&1) { be64(tfdt, 4) as i64 } else { be32(tfdt, 4) as i64 };
            }
            let mine = id == track.id;
            let mut run_end = base;
            for (rk, _, rs, re) in boxes(traf) {
                if &rk != b"trun" {
                    continue;
                }
                let trun = &traf[rs..re];
                let v1 = trun.first() == Some(&1);
                let tf = be32(trun, 0) & 0xFF_FFFF;
                let count = be32(trun, 4) as usize;
                let mut p = 8;
                let mut data = run_end;
                if tf & 0x1 != 0 {
                    data = (base as i64 + be32(trun, p) as i32 as i64).max(0) as u64;
                    p += 4;
                }
                let mut first_flags = None;
                if tf & 0x4 != 0 {
                    first_flags = Some(be32(trun, p));
                    p += 4;
                }
                for i in 0..count {
                    let mut dur = def.0;
                    let mut size = def.1;
                    let mut sf = if i == 0 { first_flags.unwrap_or(def.2) } else { def.2 };
                    let mut cto = 0i32;
                    if tf & 0x100 != 0 {
                        dur = be32(trun, p);
                        p += 4;
                    }
                    if tf & 0x200 != 0 {
                        size = be32(trun, p);
                        p += 4;
                    }
                    if tf & 0x400 != 0 {
                        let f = be32(trun, p);
                        p += 4;
                        if i > 0 || first_flags.is_none() {
                            sf = f;
                        }
                    }
                    if tf & 0x800 != 0 {
                        let c = be32(trun, p);
                        p += 4;
                        cto = if v1 { c as i32 } else { c.min(i32::MAX as u32) as i32 };
                    }
                    if p > trun.len() {
                        return Err(bad("short trun"));
                    }
                    if mine {
                        out.push(Sample { at: data, size, dts: *next, dur, cto, sync: sf & 0x1_0000 == 0 });
                        *next += dur as i64;
                    }
                    data += size as u64;
                }
                run_end = data;
            }
            // A fragment with no runs (or not this track's) ends where it began.
            after_prev = run_end;
        }
    }
    Ok(out)
}

// ------------------------------------------------------------ writing --

fn put32(o: &mut Vec<u8>, v: u32) {
    o.extend_from_slice(&v.to_be_bytes());
}

fn put64(o: &mut Vec<u8>, v: u64) {
    o.extend_from_slice(&v.to_be_bytes());
}

/// A box: its size, type and contents.
fn bx(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut o = Vec::with_capacity(body.len() + 8);
    put32(&mut o, (body.len() + 8) as u32);
    o.extend_from_slice(kind);
    o.extend_from_slice(body);
    o
}

/// A "full box" (version and flags first).
fn fbx(kind: &[u8; 4], version: u8, flags: u32, body: &[u8]) -> Vec<u8> {
    let mut b = Vec::with_capacity(body.len() + 4);
    put32(&mut b, ((version as u32) << 24) | (flags & 0xFF_FFFF));
    b.extend_from_slice(body);
    bx(kind, &b)
}

const MATRIX: [u32; 9] = [0x1_0000, 0, 0, 0, 0x1_0000, 0, 0, 0, 0x4000_0000];
/// The movie's own clock: milliseconds.
const MOVIE_SCALE: u32 = 1000;

/// A track as written: its description and the samples kept, with where
/// each went in the output and in which output chunk.
struct Out {
    track: Track,
    /// (output offset, size, dts, dur, cto, sync), in order.
    samples: Vec<(u64, u32, i64, u32, i32, bool)>,
    /// Output chunks: (first sample's index, count, offset).
    chunks: Vec<(usize, usize, u64)>,
    /// From the movie's start to this track's first sample, in seconds.
    delay: f64,
}

impl Out {
    fn media_len(&self) -> u64 {
        match (self.samples.first(), self.samples.last()) {
            (Some(a), Some(b)) => (b.2 + b.3 as i64 - a.2).max(0) as u64,
            _ => 0,
        }
    }

    fn secs(&self) -> f64 {
        self.delay + self.media_len() as f64 / self.track.timescale as f64
    }

    fn trak(&self, id: u32) -> Vec<u8> {
        let t = &self.track;
        let ms = |s: f64| (s * MOVIE_SCALE as f64).round().max(0.0) as u64;
        let media_ms = ms(self.media_len() as f64 / t.timescale as f64);
        let delay_ms = ms(self.delay);
        // tkhd (version 1): times, id, length, then the original's look.
        let mut b = Vec::new();
        put64(&mut b, 0);
        put64(&mut b, 0);
        put32(&mut b, id);
        put32(&mut b, 0);
        put64(&mut b, delay_ms + media_ms);
        if t.tkhd_tail.len() == 60 {
            b.extend_from_slice(&t.tkhd_tail);
        } else {
            b.extend_from_slice(&[0u8; 8]);
            b.extend_from_slice(&0u16.to_be_bytes());
            b.extend_from_slice(&0u16.to_be_bytes());
            b.extend_from_slice(&(if &t.handler == b"soun" { 0x0100u16 } else { 0 }).to_be_bytes());
            b.extend_from_slice(&0u16.to_be_bytes());
            MATRIX.iter().for_each(|m| put32(&mut b, *m));
            put32(&mut b, 0);
            put32(&mut b, 0);
        }
        let tkhd = fbx(b"tkhd", 1, 3, &b);
        // An edit list: a gap for the delay, then the media from where its picture starts.
        let mut e = Vec::new();
        let mut n = 0u32;
        if delay_ms > 0 {
            put64(&mut e, delay_ms);
            put64(&mut e, u64::MAX); // -1: empty
            put32(&mut e, 0x1_0000);
            n += 1;
        }
        let shown = media_ms;
        put64(&mut e, shown);
        put64(&mut e, t.media_time as u64);
        put32(&mut e, 0x1_0000);
        n += 1;
        let mut el = Vec::new();
        put32(&mut el, n);
        el.extend_from_slice(&e);
        let edts = bx(b"edts", &fbx(b"elst", 1, 0, &el));
        // mdhd (version 1).
        let mut m = Vec::new();
        put64(&mut m, 0);
        put64(&mut m, 0);
        put32(&mut m, t.timescale);
        put64(&mut m, self.media_len());
        m.extend_from_slice(&t.language.to_be_bytes());
        m.extend_from_slice(&0u16.to_be_bytes());
        let mdhd = fbx(b"mdhd", 1, 0, &m);
        let minf = bx(b"minf", &[t.minf_head.as_slice(), &self.stbl()].concat());
        let mdia = bx(b"mdia", &[mdhd, t.hdlr.clone(), minf].concat());
        bx(b"trak", &[tkhd, edts, mdia].concat())
    }

    fn stbl(&self) -> Vec<u8> {
        let s = &self.samples;
        let mut parts = vec![self.track.stsd.clone()];
        // stts: each sample's time to the next (its own length for the last).
        let mut runs: Vec<(u32, u32)> = Vec::new();
        for (i, x) in s.iter().enumerate() {
            let d = match s.get(i + 1) {
                Some(n) if n.2 > x.2 => (n.2 - x.2).min(u32::MAX as i64) as u32,
                _ => x.3,
            };
            match runs.last_mut() {
                Some(r) if r.1 == d => r.0 += 1,
                _ => runs.push((1, d)),
            }
        }
        let mut b = Vec::new();
        put32(&mut b, runs.len() as u32);
        runs.iter().for_each(|r| {
            put32(&mut b, r.0);
            put32(&mut b, r.1);
        });
        parts.push(fbx(b"stts", 0, 0, &b));
        // ctts, if any frame is shown at another time than it's decoded.
        if s.iter().any(|x| x.4 != 0) {
            let mut runs: Vec<(u32, i32)> = Vec::new();
            for x in s {
                match runs.last_mut() {
                    Some(r) if r.1 == x.4 => r.0 += 1,
                    _ => runs.push((1, x.4)),
                }
            }
            let mut b = Vec::new();
            put32(&mut b, runs.len() as u32);
            runs.iter().for_each(|r| {
                put32(&mut b, r.0);
                put32(&mut b, r.1 as u32);
            });
            let v = if s.iter().any(|x| x.4 < 0) { 1 } else { 0 };
            parts.push(fbx(b"ctts", v, 0, &b));
        }
        // stss, unless every sample is a keyframe.
        if s.iter().any(|x| !x.5) {
            let keys: Vec<u32> = s.iter().enumerate().filter(|(_, x)| x.5).map(|(i, _)| i as u32 + 1).collect();
            let mut b = Vec::new();
            put32(&mut b, keys.len() as u32);
            keys.iter().for_each(|k| put32(&mut b, *k));
            parts.push(fbx(b"stss", 0, 0, &b));
        }
        // stsc: samples per chunk, where it changes.
        let mut b = Vec::new();
        let mut entries: Vec<(u32, u32)> = Vec::new();
        for (i, c) in self.chunks.iter().enumerate() {
            if entries.last().is_none_or(|e| e.1 != c.1 as u32) {
                entries.push((i as u32 + 1, c.1 as u32));
            }
        }
        put32(&mut b, entries.len() as u32);
        entries.iter().for_each(|e| {
            put32(&mut b, e.0);
            put32(&mut b, e.1);
            put32(&mut b, 1);
        });
        parts.push(fbx(b"stsc", 0, 0, &b));
        // stsz.
        let mut b = Vec::new();
        put32(&mut b, 0);
        put32(&mut b, s.len() as u32);
        s.iter().for_each(|x| put32(&mut b, x.1));
        parts.push(fbx(b"stsz", 0, 0, &b));
        // stco, or co64 past 4 GB.
        let big = self.chunks.iter().any(|c| c.2 > u32::MAX as u64);
        let mut b = Vec::new();
        put32(&mut b, self.chunks.len() as u32);
        for c in &self.chunks {
            if big {
                put64(&mut b, c.2);
            } else {
                put32(&mut b, c.2 as u32);
            }
        }
        parts.push(fbx(if big { b"co64" } else { b"stco" }, 0, 0, &b));
        bx(b"stbl", &parts.concat())
    }
}

/// A stream's samples, piece by piece.
type Indexed = Vec<Vec<Sample>>;

/// Joins `parts` (one after another, each's streams side by side) into one
/// MP4 at `dst`. `progress` hears how far along it is (0 to 1) and returns
/// false to stop. Every part must have the same streams, described the same.
pub fn join(parts: &[Part], dst: &Path, progress: &mut dyn FnMut(f64) -> bool) -> io::Result<Joined> {
    let first = parts.first().ok_or_else(|| bad("nothing to join"))?;
    let mut tracks = Vec::new();
    for s in &first.streams {
        tracks.push(track_of(&std::fs::read(&s.init)?)?);
    }
    if tracks.is_empty() {
        return Err(bad("no streams"));
    }
    // The picture leads: the copy starts on its keyframe.
    let lead = tracks.iter().position(|t| &t.handler == b"vide").unwrap_or(0);

    // 1. Every part's index, its samples' times moved to follow the part before.
    let mut index: Vec<Vec<Indexed>> = Vec::new(); // [part][stream][piece]
    let mut start_secs = 0.0f64;
    let mut end_secs: Option<f64> = None; // where the last part ended, on the output's clock
    for (pi, part) in parts.iter().enumerate() {
        if part.streams.len() != tracks.len() {
            return Err(bad("the parts have different streams"));
        }
        let mut per: Vec<Indexed> = Vec::new();
        for (si, s) in part.streams.iter().enumerate() {
            let t = if pi == 0 { tracks[si].clone() } else { track_of(&std::fs::read(&s.init)?)? };
            if t.handler != tracks[si].handler || t.stsd != tracks[si].stsd || t.timescale != tracks[si].timescale {
                return Err(bad("the parts are described differently"));
            }
            let mut next = 0i64;
            let mut pieces = Vec::new();
            for c in &s.chunks {
                pieces.push(samples(c, &t, &mut next)?);
            }
            per.push(pieces);
        }
        // Keep the range: from the lead's keyframe at or before its start, to its end.
        let secs = |si: usize, t: i64| t as f64 / tracks[si].timescale as f64;
        let (from, to) = {
            let all = |si: usize| per[si].iter().flatten().copied();
            match part.range {
                Some((a, b)) => {
                    let key = all(lead).filter(|x| x.sync && secs(lead, x.dts) <= a + 1e-6).map(|x| x.dts).next_back();
                    let key = key.or_else(|| all(lead).find(|x| x.sync).map(|x| x.dts));
                    (key.map_or(a, |k| secs(lead, k)), b)
                }
                None => {
                    let lead_first = all(lead).find(|x| x.sync).map(|x| secs(lead, x.dts));
                    (lead_first.unwrap_or(f64::MIN), f64::MAX)
                }
            }
        };
        for (si, pieces) in per.iter_mut().enumerate() {
            for p in pieces.iter_mut() {
                p.retain(|x| {
                    let t = secs(si, x.dts);
                    // Sound from where the picture starts (a hair before counts), to the end.
                    t + 1e-4 >= from && t < to
                });
            }
        }
        let all = |si: usize| per[si].iter().flatten().copied();
        let firsts: Vec<f64> = (0..tracks.len()).filter_map(|si| all(si).next().map(|x| secs(si, x.dts))).collect();
        let lasts: Vec<f64> =
            (0..tracks.len()).filter_map(|si| all(si).last().map(|x| secs(si, x.dts + x.dur as i64))).collect();
        let (Some(p_first), Some(p_end)) =
            (firsts.iter().copied().reduce(f64::min), lasts.iter().copied().reduce(f64::max))
        else {
            index.push(per); // nothing kept of this part (kept in line with `parts`)
            continue;
        };
        if end_secs.is_none() {
            start_secs = p_first;
        }
        // On the output's clock: the first part as it is, the rest right after the one before.
        let shift = end_secs.map_or(0.0, |e| e - p_first);
        if shift != 0.0 {
            for (si, pieces) in per.iter_mut().enumerate() {
                let by = (shift * tracks[si].timescale as f64).round() as i64;
                pieces.iter_mut().flatten().for_each(|x| x.dts += by);
            }
        }
        end_secs = Some(p_end + shift);
        index.push(per);
    }
    let total: u64 = index.iter().flatten().flatten().flatten().map(|x| x.size as u64).sum();
    if total == 0 {
        return Err(bad("nothing in that part"));
    }

    // 2. The frames into one mdat, a piece of each stream at a time.
    let (mut f, mdat_at) = start(dst)?;
    let mut pos = mdat_at + 16;
    let mut outs: Vec<Out> =
        tracks.iter().map(|t| Out { track: t.clone(), samples: Vec::new(), chunks: Vec::new(), delay: 0.0 }).collect();
    let mut done = 0u64;
    for (pi, part) in parts.iter().enumerate().take(index.len()) {
        let per = &index[pi];
        let n = per.iter().map(|p| p.len()).max().unwrap_or(0);
        for k in 0..n {
            for (si, pieces) in per.iter().enumerate() {
                let Some(list) = pieces.get(k).filter(|l| !l.is_empty()) else { continue };
                let Some(file) = part.streams[si].chunks.get(k) else { continue };
                let data = std::fs::read(file)?;
                let o = &mut outs[si];
                o.chunks.push((o.samples.len(), list.len(), pos));
                for x in list {
                    let a = x.at as usize;
                    let piece = data.get(a..a + x.size as usize).ok_or_else(|| bad("a frame runs off its piece"))?;
                    f.write_all(piece)?;
                    o.samples.push((pos, x.size, x.dts, x.dur, x.cto, x.sync));
                    pos += x.size as u64;
                    done += x.size as u64;
                }
                if !progress(done as f64 / total as f64) {
                    return Err(io::Error::new(io::ErrorKind::Interrupted, "stopped"));
                }
            }
        }
    }
    let secs = finish(f, mdat_at, pos, outs)?;
    let codec = match tracks[lead].stsd.get(20..24) {
        Some(b"hvc1" | b"hev1") => "hevc",
        Some(b"avc1" | b"avc3") => "h264",
        Some(b"av01") => "av1",
        _ => "",
    };
    Ok(Joined { start: start_secs, secs, codec })
}

/// Begins the MP4 `dst`: the file, and where its `mdat` is (its frames go
/// in from 16 bytes after that).
fn start(dst: &Path) -> io::Result<(io::BufWriter<File>, u64)> {
    let mut f = io::BufWriter::with_capacity(1 << 20, File::create(dst)?);
    let mut ftyp = Vec::new();
    ftyp.extend_from_slice(b"isom");
    put32(&mut ftyp, 0x200);
    for b in [b"isom", b"iso2", b"mp41"] {
        ftyp.extend_from_slice(b);
    }
    let ftyp = bx(b"ftyp", &ftyp);
    f.write_all(&ftyp)?;
    put_mdat_head(&mut f, 0)?;
    Ok((f, ftyp.len() as u64))
}

/// The frames are in, up to `pos`: the index of `outs` goes after them.
/// Returns how long it is, in seconds.
fn finish(mut f: io::BufWriter<File>, mdat_at: u64, pos: u64, mut outs: Vec<Out>) -> io::Result<f64> {
    let mdat_len = pos - mdat_at;
    // Where each track starts after the earliest.
    let t0 = outs
        .iter()
        .filter_map(|o| o.samples.first().map(|x| x.2 as f64 / o.track.timescale as f64))
        .reduce(f64::min)
        .unwrap_or(0.0);
    for o in &mut outs {
        o.delay = o.samples.first().map_or(0.0, |x| x.2 as f64 / o.track.timescale as f64 - t0).max(0.0);
    }
    outs.retain(|o| !o.samples.is_empty());

    // 3. The index.
    let secs = outs.iter().map(|o| o.secs()).fold(0.0, f64::max);
    let mut mv = Vec::new();
    put32(&mut mv, 0);
    put32(&mut mv, 0);
    put32(&mut mv, MOVIE_SCALE);
    put32(&mut mv, (secs * MOVIE_SCALE as f64).round().min(u32::MAX as f64) as u32);
    put32(&mut mv, 0x1_0000);
    mv.extend_from_slice(&0x0100u16.to_be_bytes());
    mv.extend_from_slice(&[0u8; 10]);
    MATRIX.iter().for_each(|m| put32(&mut mv, *m));
    mv.extend_from_slice(&[0u8; 24]);
    put32(&mut mv, outs.len() as u32 + 1);
    let mut moov = fbx(b"mvhd", 0, 0, &mv);
    for (i, o) in outs.iter().enumerate() {
        moov.extend_from_slice(&o.trak(i as u32 + 1));
    }
    f.write_all(&bx(b"moov", &moov))?;
    let mut file = f.into_inner().map_err(|e| e.into_error())?;
    file.seek(SeekFrom::Start(mdat_at))?;
    put_mdat_head(&mut file, mdat_len)?;
    file.flush()?;
    Ok(secs)
}

/// An `mdat` header with a 64-bit size (`len` counts the header).
fn put_mdat_head(f: &mut impl Write, len: u64) -> io::Result<()> {
    let mut h = Vec::with_capacity(16);
    put32(&mut h, 1);
    h.extend_from_slice(b"mdat");
    put64(&mut h, len);
    f.write_all(&h)
}

// ------------------------------------------------------------- DASH --

/// What a `session.mpd` says (the little of it joining needs): when the
/// clip starts in the pieces' time and how long it is, and each stream's
/// file name patterns.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mpd {
    pub start: f64,
    pub length: Option<f64>,
    /// (stream id, init pattern, media pattern, first number).
    pub streams: Vec<(String, String, String, u64)>,
}

/// An ISO 8601 duration ("PT1H2M3.5S") in seconds.
pub fn iso_secs(s: &str) -> Option<f64> {
    let s = s.trim().strip_prefix('P')?;
    let (days, time) = match s.split_once('T') {
        Some((d, t)) => (d, t),
        None => (s, ""),
    };
    let mut total = 0.0;
    let mut num = String::new();
    for c in days.chars() {
        if c.is_ascii_digit() || c == '.' {
            num.push(c);
        } else {
            let v: f64 = num.parse().ok()?;
            num.clear();
            total += v * match c {
                'D' => 86400.0,
                'W' => 604800.0,
                _ => return None,
            };
        }
    }
    for c in time.chars() {
        if c.is_ascii_digit() || c == '.' {
            num.push(c);
        } else {
            let v: f64 = num.parse().ok()?;
            num.clear();
            total += v * match c {
                'H' => 3600.0,
                'M' => 60.0,
                'S' => 1.0,
                _ => return None,
            };
        }
    }
    Some(total)
}

/// An attribute's value in a tag's text.
fn attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = tag;
    while let Some(i) = rest.find(name) {
        let before = rest[..i].chars().last();
        let after = &rest[i + name.len()..];
        if before.is_some_and(|c| c.is_whitespace()) {
            if let Some(v) = after.trim_start().strip_prefix('=') {
                let v = v.trim_start();
                let q = v.chars().next()?;
                if q == '"' || q == '\'' {
                    return v[1..].split(q).next();
                }
            }
        }
        rest = after;
    }
    None
}

/// Reads the parts of an MPD that joining needs.
pub fn parse_mpd(text: &str) -> Mpd {
    let mut m = Mpd::default();
    let mut rep_id = String::new();
    for raw in text.split('<').skip(1) {
        let tag = raw.split('>').next().unwrap_or("");
        let name = tag.split_whitespace().next().unwrap_or("");
        match name {
            "MPD" => m.length = attr(tag, "mediaPresentationDuration").and_then(iso_secs),
            "Period" => {
                if let Some(s) = attr(tag, "start").and_then(iso_secs) {
                    m.start = s;
                }
            }
            "Representation" => rep_id = attr(tag, "id").unwrap_or("").to_string(),
            "SegmentTemplate" => {
                let init = attr(tag, "initialization").unwrap_or("").to_string();
                let media = attr(tag, "media").unwrap_or("").to_string();
                let first = attr(tag, "startNumber").and_then(|n| n.parse().ok()).unwrap_or(1);
                if !init.is_empty() && !media.is_empty() {
                    m.streams.push((rep_id.clone(), init, media, first));
                }
            }
            _ => {}
        }
    }
    m
}

/// A SegmentTemplate pattern filled in: `$RepresentationID$`, `$Number$`
/// (with an optional `%05d`), `$$`.
pub fn fill(pattern: &str, id: &str, number: Option<u64>) -> String {
    let mut out = String::new();
    let mut parts = pattern.split('$');
    if let Some(first) = parts.next() {
        out.push_str(first);
    }
    let rest: Vec<&str> = parts.collect();
    let mut i = 0;
    while i < rest.len() {
        let token = rest[i];
        let text = rest.get(i + 1).copied().unwrap_or("");
        match token {
            "" => out.push('$'),
            "RepresentationID" => out.push_str(id),
            t if t.starts_with("Number") => {
                let n = number.unwrap_or(0);
                let width = t.strip_prefix("Number%0").and_then(|w| w.trim_end_matches('d').parse::<usize>().ok());
                match width {
                    Some(w) => out.push_str(&format!("{n:0w$}")),
                    None => out.push_str(&n.to_string()),
                }
            }
            t => {
                out.push('$');
                out.push_str(t);
                out.push('$');
            }
        }
        out.push_str(text);
        i += 2;
    }
    out
}

/// The streams of the DASH folder `dir` (with a `session.mpd`): their
/// files, the pieces that are there in number order, and the MPD.
pub fn dash_folder(dir: &Path) -> io::Result<(Vec<Stream>, Mpd)> {
    let mpd = parse_mpd(&std::fs::read_to_string(dir.join("session.mpd"))?);
    let names: Vec<String> =
        std::fs::read_dir(dir)?.flatten().filter_map(|e| e.file_name().to_str().map(str::to_string)).collect();
    let mut streams = Vec::new();
    // As the MPD says; if it says nothing usable, ffmpeg's names (what Steam writes).
    let plan: Vec<(String, String, String)> = if mpd.streams.is_empty() {
        let mut ids: Vec<String> = names
            .iter()
            .filter_map(|n| n.strip_prefix("init-stream")?.strip_suffix(".m4s").map(str::to_string))
            .collect();
        ids.sort_by_key(|i| i.parse::<u32>().unwrap_or(u32::MAX));
        ids.into_iter()
            .map(|i| {
                (
                    i,
                    "init-stream$RepresentationID$.m4s".into(),
                    "chunk-stream$RepresentationID$-$Number%05d$.m4s".into(),
                )
            })
            .collect()
    } else {
        mpd.streams.iter().map(|(i, a, b, _)| (i.clone(), a.clone(), b.clone())).collect()
    };
    for (id, init, media) in plan {
        let init = dir.join(fill(&init, &id, None));
        if !init.exists() {
            continue;
        }
        // The pieces there: the media pattern with any number, sorted by number.
        let (pre, post) = match media.find("$Number") {
            Some(i) => {
                let pre = fill(&media[..i], &id, None);
                let after = media[i + 1..].find('$').map_or("", |j| &media[i + 1 + j + 1..]);
                (pre, fill(after, &id, None))
            }
            None => (fill(&media, &id, None), String::new()),
        };
        let mut chunks: Vec<(u64, PathBuf)> = names
            .iter()
            .filter_map(|n| {
                let mid = n.strip_prefix(pre.as_str())?.strip_suffix(post.as_str())?;
                let num = mid.parse::<u64>().ok()?;
                Some((num, dir.join(n)))
            })
            .collect();
        chunks.sort_by_key(|c| c.0);
        streams.push(Stream { init, chunks: chunks.into_iter().map(|c| c.1).collect() });
    }
    if streams.is_empty() {
        return Err(bad("no streams in the folder"));
    }
    Ok((streams, mpd))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_iso_durations() {
        assert_eq!(iso_secs("PT38M14.232S"), Some(2294.232));
        assert_eq!(iso_secs("PT1H59M59.859S"), Some(7199.859));
        assert_eq!(iso_secs("PT0.0S"), Some(0.0));
        assert_eq!(iso_secs("P1DT1S"), Some(86401.0));
        assert_eq!(iso_secs("bad"), None);
    }

    #[test]
    fn fills_templates() {
        assert_eq!(fill("init-stream$RepresentationID$.m4s", "1", None), "init-stream1.m4s");
        assert_eq!(fill("chunk-stream$RepresentationID$-$Number%05d$.m4s", "0", Some(42)), "chunk-stream0-00042.m4s");
        assert_eq!(fill("seg-$Number$.m4s", "0", Some(7)), "seg-7.m4s");
        assert_eq!(fill("a$$b", "0", None), "a$b");
    }

    #[test]
    fn reads_steams_mpd() {
        let text = r#"<?xml version="1.0" encoding="utf-8"?>
<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" profiles="urn:mpeg:dash:profile:isoff-live:2011" type="static" maxSegmentDuration="PT3.0S" mediaPresentationDuration="PT10.0S">
    <Period id="0" start="PT38M14.232S">
        <AdaptationSet id="0" contentType="video">
            <Representation id="0" mimeType="video/mp4" codecs="hev1.2.4.L123.B0" width="1920" height="1080">
                <SegmentTemplate timescale="1000000" duration="3000000" initialization="init-stream$RepresentationID$.m4s" media="chunk-stream$RepresentationID$-$Number%05d$.m4s" startNumber="1"/>
            </Representation>
        </AdaptationSet>
        <AdaptationSet id="1" contentType="audio">
            <Representation id="1" mimeType="audio/mp4" codecs="mp4a.40.2">
                <SegmentTemplate timescale="1000000" duration="3000000" initialization="init-stream$RepresentationID$.m4s" media="chunk-stream$RepresentationID$-$Number%05d$.m4s" startNumber="3950"/>
            </Representation>
        </AdaptationSet>
    </Period>
</MPD>"#;
        let m = parse_mpd(text);
        assert_eq!(m.start, 2294.232);
        assert_eq!(m.length, Some(10.0));
        assert_eq!(m.streams.len(), 2);
        assert_eq!(m.streams[1].0, "1");
        assert_eq!(m.streams[1].3, 3950);
    }

    #[test]
    fn retags_hev1_with_parameter_sets() {
        // stsd with one hev1 entry whose hvcC holds a VPS, SPS and PPS.
        let mut hvcc = vec![0u8; 22];
        hvcc.push(3);
        for ty in [32u8, 33, 34] {
            hvcc.push(0x80 | ty);
            hvcc.extend_from_slice(&1u16.to_be_bytes());
            hvcc.extend_from_slice(&2u16.to_be_bytes());
            hvcc.extend_from_slice(&[0xAB, 0xCD]);
        }
        let mut entry = vec![0u8; 78];
        entry.extend_from_slice(&bx(b"hvcC", &hvcc));
        let mut body = Vec::new();
        put32(&mut body, 1);
        body.extend_from_slice(&bx(b"hev1", &entry));
        let stsd = fbx(b"stsd", 0, 0, &body);
        assert_eq!(&retag(stsd.clone())[20..24], b"hvc1");
        // Without parameter sets it stays hev1.
        let mut entry = vec![0u8; 78];
        let mut empty = vec![0u8; 22];
        empty.push(0);
        entry.extend_from_slice(&bx(b"hvcC", &empty));
        let mut body = Vec::new();
        put32(&mut body, 1);
        body.extend_from_slice(&bx(b"hev1", &entry));
        assert_eq!(&retag(fbx(b"stsd", 0, 0, &body))[20..24], b"hev1");
    }
}
