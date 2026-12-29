//! Minimal demuxer for DJI .OSV (ISO-BMFF): sample tables for the video/audio tracks,
//! codec configuration (hvcC / avcC / esds), and a rebuilt audio-only .m4a.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

#[derive(Debug, Clone, Default)]
pub struct Track {
    pub id: u32,
    pub handler: [u8; 4], // b"vide" / b"soun" / ...
    pub codec: [u8; 4],   // b"hvc1" / b"avc1" / b"mp4a" / ...
    pub timescale: u32,
    pub width: u32,
    pub height: u32,
    pub config: Vec<u8>, // hvcC / avcC payload (video)
    pub offsets: Vec<u64>,
    pub sizes: Vec<u32>,
    pub sync: Option<Vec<u32>>, // 0-based keyframe indices; None = all samples are sync
    pub delta: u32,             // first stts delta
    pub raw: HashMap<[u8; 4], Vec<u8>>, // raw boxes kept for rebuilding (tkhd, mdhd, hdlr, smhd, dinf, stsd, stts, stsz)
}

impl Track {
    pub fn is_video(&self) -> bool {
        &self.handler == b"vide"
    }
    pub fn fps(&self) -> f64 {
        if self.delta == 0 {
            0.0
        } else {
            self.timescale as f64 / self.delta as f64
        }
    }
    pub fn keyframes(&self) -> Vec<u32> {
        match &self.sync {
            Some(s) => s.clone(),
            None => (0..self.sizes.len() as u32).collect(),
        }
    }

    /// WebCodecs codec string.
    pub fn codec_string(&self) -> String {
        let c = &self.config;
        match &self.codec {
            b"avc1" | b"avc3" if c.len() >= 4 => format!("avc1.{:02x}{:02x}{:02x}", c[1], c[2], c[3]),
            b"hvc1" | b"hev1" if c.len() >= 13 => {
                let space = c[1] >> 6;
                let tier = (c[1] >> 5) & 1;
                let profile = c[1] & 0x1f;
                let compat = u32::from_be_bytes([c[2], c[3], c[4], c[5]]).reverse_bits();
                let level = c[12];
                let mut s = format!(
                    "{}.{}{}.{:X}.{}{}",
                    std::str::from_utf8(&self.codec).unwrap_or("hvc1"),
                    ["", "A", "B", "C"][space as usize],
                    profile,
                    compat,
                    if tier == 1 { "H" } else { "L" },
                    level
                );
                let mut cons: Vec<u8> = c[6..12].to_vec();
                while cons.last() == Some(&0) {
                    cons.pop();
                }
                for b in cons {
                    s.push_str(&format!(".{:X}", b));
                }
                s
            }
            _ => String::from_utf8_lossy(&self.codec).to_string(),
        }
    }
}

fn be32(b: &[u8], o: usize) -> u32 {
    u32::from_be_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
fn be64(b: &[u8], o: usize) -> u64 {
    u64::from_be_bytes([b[o], b[o + 1], b[o + 2], b[o + 3], b[o + 4], b[o + 5], b[o + 6], b[o + 7]])
}

/// Iterate child boxes of `buf`: yields (type, payload, whole_box).
fn children(buf: &[u8]) -> Vec<([u8; 4], &[u8], &[u8])> {
    let mut out = Vec::new();
    let mut o = 0usize;
    while o + 8 <= buf.len() {
        let s32 = be32(buf, o) as usize;
        let typ = [buf[o + 4], buf[o + 5], buf[o + 6], buf[o + 7]];
        let (hl, size) = match s32 {
            1 => {
                if o + 16 > buf.len() {
                    break;
                }
                (16usize, be64(buf, o + 8) as usize)
            }
            0 => (8usize, buf.len() - o),
            v => (8usize, v),
        };
        if size < hl || o + size > buf.len() {
            break;
        }
        out.push((typ, &buf[o + hl..o + size], &buf[o..o + size]));
        o += size;
    }
    out
}

fn find<'a>(buf: &'a [u8], typ: &[u8; 4]) -> Option<(&'a [u8], &'a [u8])> {
    children(buf).into_iter().find(|c| &c.0 == typ).map(|c| (c.1, c.2))
}

/// Read the top-level moov box.
fn read_moov(f: &mut File) -> std::io::Result<(Vec<u8>, Vec<u8>)> {
    let len = f.metadata()?.len();
    let mut off = 0u64;
    let mut h = [0u8; 16];
    while off + 8 <= len {
        f.seek(SeekFrom::Start(off))?;
        let n = f.read(&mut h)?;
        if n < 8 {
            break;
        }
        let s32 = be32(&h, 0) as u64;
        let typ = [h[4], h[5], h[6], h[7]];
        let (hl, size) = match s32 {
            1 => (16u64, be64(&h, 8)),
            0 => (8u64, len - off),
            v => (8u64, v),
        };
        if size < hl {
            break;
        }
        if &typ == b"moov" {
            let mut whole = vec![0u8; size as usize];
            f.seek(SeekFrom::Start(off))?;
            f.read_exact(&mut whole)?;
            let payload = whole[hl as usize..].to_vec();
            return Ok((payload, whole));
        }
        off += size;
    }
    Err(std::io::Error::new(std::io::ErrorKind::NotFound, "no moov box"))
}

pub struct Osv {
    pub tracks: Vec<Track>,
    pub mvhd: Vec<u8>,
}

pub fn parse(path: &Path) -> std::io::Result<Osv> {
    let mut f = File::open(path)?;
    let (moov, _) = read_moov(&mut f)?;
    let mut tracks = Vec::new();
    let mvhd = find(&moov, b"mvhd").map(|(_, w)| w.to_vec()).unwrap_or_default();
    for (typ, trak, _) in children(&moov) {
        if &typ != b"trak" {
            continue;
        }
        if let Some(t) = parse_trak(trak) {
            tracks.push(t);
        }
    }
    Ok(Osv { tracks, mvhd })
}

fn parse_trak(trak: &[u8]) -> Option<Track> {
    let mut t = Track::default();
    let (tkhd, tkhd_w) = find(trak, b"tkhd")?;
    t.raw.insert(*b"tkhd", tkhd_w.to_vec());
    t.id = if tkhd[0] == 1 { be32(tkhd, 20) } else { be32(tkhd, 12) };
    let (mdia, _) = find(trak, b"mdia")?;
    let (mdhd, mdhd_w) = find(mdia, b"mdhd")?;
    t.raw.insert(*b"mdhd", mdhd_w.to_vec());
    t.timescale = if mdhd[0] == 1 { be32(mdhd, 20) } else { be32(mdhd, 12) };
    let (hdlr, hdlr_w) = find(mdia, b"hdlr")?;
    t.raw.insert(*b"hdlr", hdlr_w.to_vec());
    t.handler = [hdlr[8], hdlr[9], hdlr[10], hdlr[11]];
    let (minf, _) = find(mdia, b"minf")?;
    for k in [b"smhd", b"dinf"] {
        if let Some((_, w)) = find(minf, k) {
            t.raw.insert(*k, w.to_vec());
        }
    }
    let (stbl, _) = find(minf, b"stbl")?;

    // stsd
    let (stsd, stsd_w) = find(stbl, b"stsd")?;
    t.raw.insert(*b"stsd", stsd_w.to_vec());
    let entries = children(stsd.get(8..)?);
    if let Some((etype, ebody, _)) = entries.first() {
        t.codec = *etype;
        if &t.handler == b"vide" && ebody.len() >= 78 {
            t.width = u16::from_be_bytes([ebody[24], ebody[25]]) as u32;
            t.height = u16::from_be_bytes([ebody[26], ebody[27]]) as u32;
            for (ct, cp, _) in children(&ebody[78..]) {
                if &ct == b"hvcC" || &ct == b"avcC" {
                    t.config = cp.to_vec();
                }
            }
        }
    }
    // stsz
    let (stsz, stsz_w) = find(stbl, b"stsz")?;
    t.raw.insert(*b"stsz", stsz_w.to_vec());
    let fixed = be32(stsz, 4);
    let count = be32(stsz, 8) as usize;
    t.sizes = if fixed != 0 { vec![fixed; count] } else { (0..count).map(|i| be32(stsz, 12 + i * 4)).collect() };
    // chunk offsets
    let chunks: Vec<u64> = if let Some((stco, _)) = find(stbl, b"stco") {
        let n = be32(stco, 4) as usize;
        (0..n).map(|i| be32(stco, 8 + i * 4) as u64).collect()
    } else if let Some((co64, _)) = find(stbl, b"co64") {
        let n = be32(co64, 4) as usize;
        (0..n).map(|i| be64(co64, 8 + i * 8)).collect()
    } else {
        return None;
    };
    // stsc
    let (stsc, _) = find(stbl, b"stsc")?;
    let n = be32(stsc, 4) as usize;
    let runs: Vec<(u32, u32)> = (0..n).map(|i| (be32(stsc, 8 + i * 12), be32(stsc, 12 + i * 12))).collect();
    t.offsets.reserve(count);
    let mut s = 0usize;
    for (ci, &coff) in chunks.iter().enumerate() {
        let chunk_no = ci as u32 + 1;
        let spc = runs.iter().rev().find(|r| r.0 <= chunk_no).map(|r| r.1).unwrap_or(1);
        let mut off = coff;
        for _ in 0..spc {
            if s >= count {
                break;
            }
            t.offsets.push(off);
            off += t.sizes[s] as u64;
            s += 1;
        }
    }
    t.sizes.truncate(t.offsets.len());
    // stss
    if let Some((stss, _)) = find(stbl, b"stss") {
        let n = be32(stss, 4) as usize;
        t.sync = Some((0..n).map(|i| be32(stss, 8 + i * 4).saturating_sub(1)).collect());
    }
    // stts
    if let Some((stts, stts_w)) = find(stbl, b"stts") {
        t.raw.insert(*b"stts", stts_w.to_vec());
        if be32(stts, 4) > 0 {
            t.delta = be32(stts, 12);
        }
    }
    Some(t)
}

/// Read samples [from, to] of `track` (inclusive), returning their bytes in order.
#[allow(dead_code)]
pub fn read_samples(f: &mut File, track: &Track, from: usize, to: usize) -> std::io::Result<Vec<Vec<u8>>> {
    let mut out = Vec::new();
    let to = to.min(track.sizes.len().saturating_sub(1));
    for i in from..=to {
        let mut b = vec![0u8; track.sizes[i] as usize];
        f.seek(SeekFrom::Start(track.offsets[i]))?;
        f.read_exact(&mut b)?;
        out.push(b);
    }
    Ok(out)
}

fn bx(typ: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut v = ((payload.len() + 8) as u32).to_be_bytes().to_vec();
    v.extend_from_slice(typ);
    v.extend_from_slice(payload);
    v
}

/// Build a standalone .m4a holding just this audio track (raw sample boxes copied, one sample per chunk).
pub fn build_m4a(f: &mut File, osv: &Osv, track: &Track) -> std::io::Result<Vec<u8>> {
    let need = |k: &[u8; 4]| track.raw.get(k).cloned().unwrap_or_default();
    let n = track.sizes.len() as u32;
    let mut stsc = vec![0u8; 4];
    stsc.extend(1u32.to_be_bytes());
    stsc.extend([1u32, 1, 1].iter().flat_map(|v| v.to_be_bytes()));
    let stsc = bx(b"stsc", &stsc);
    let ftyp = bx(b"ftyp", b"M4A \0\0\0\0M4A mp42isom");

    let build_moov = |offsets: &[u32]| -> Vec<u8> {
        let mut stco = vec![0u8; 4];
        stco.extend(n.to_be_bytes());
        for o in offsets {
            stco.extend(o.to_be_bytes());
        }
        let stbl = [need(b"stsd"), need(b"stts"), stsc.clone(), need(b"stsz"), bx(b"stco", &stco)].concat();
        let minf = [need(b"smhd"), need(b"dinf"), bx(b"stbl", &stbl)].concat();
        let mdia = [need(b"mdhd"), need(b"hdlr"), bx(b"minf", &minf)].concat();
        let trak = [need(b"tkhd"), bx(b"mdia", &mdia)].concat();
        bx(b"moov", &[osv.mvhd.clone(), bx(b"trak", &trak)].concat())
    };
    // moov size does not depend on the offset values, so measure it once.
    let moov_len = build_moov(&vec![0u32; n as usize]).len();
    let data_start = (ftyp.len() + moov_len + 8) as u32;
    let mut offs = Vec::with_capacity(n as usize);
    let mut o = data_start;
    for s in &track.sizes {
        offs.push(o);
        o += *s;
    }
    let moov = build_moov(&offs);

    let total: usize = track.sizes.iter().map(|s| *s as usize).sum();
    let mut mdat = Vec::with_capacity(total + 8);
    mdat.extend(((total + 8) as u32).to_be_bytes());
    mdat.extend(b"mdat");
    // read in file order (samples are already in increasing offset order)
    let mut buf = Vec::new();
    for (i, &size) in track.sizes.iter().enumerate() {
        buf.resize(size as usize, 0);
        f.seek(SeekFrom::Start(track.offsets[i]))?;
        f.read_exact(&mut buf)?;
        mdat.extend_from_slice(&buf);
    }
    Ok([ftyp, moov, mdat].concat())
}

/// HEVC/AVC parameter sets from the config record, as Annex-B (for tests / raw dumps).
#[allow(dead_code)]
pub fn annexb_params(t: &Track) -> Vec<u8> {
    let c = &t.config;
    let mut out = Vec::new();
    let sc = [0u8, 0, 0, 1];
    if (&t.codec == b"hvc1" || &t.codec == b"hev1") && c.len() > 23 {
        let mut o = 23usize;
        let arrays = c[22];
        for _ in 0..arrays {
            if o + 3 > c.len() {
                break;
            }
            let nn = u16::from_be_bytes([c[o + 1], c[o + 2]]) as usize;
            o += 3;
            for _ in 0..nn {
                let l = u16::from_be_bytes([c[o], c[o + 1]]) as usize;
                o += 2;
                out.extend(sc);
                out.extend(&c[o..o + l]);
                o += l;
            }
        }
    }
    out
}

/// Convert a length-prefixed (4-byte) sample to Annex-B.
#[allow(dead_code)]
pub fn sample_to_annexb(s: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() + 16);
    let mut o = 0;
    while o + 4 <= s.len() {
        let l = be32(s, o) as usize;
        o += 4;
        if o + l > s.len() {
            break;
        }
        out.extend([0u8, 0, 0, 1]);
        out.extend(&s[o..o + l]);
        o += l;
    }
    out
}

// ---------------------------------------------------------------- camera attitude (djmd metadata track)

fn pb_varint(b: &[u8], o: &mut usize) -> Option<u64> {
    let mut r = 0u64;
    let mut sh = 0;
    loop {
        let c = *b.get(*o)?;
        *o += 1;
        r |= ((c & 0x7f) as u64) << sh;
        sh += 7;
        if c < 0x80 {
            return Some(r);
        }
        if sh > 63 {
            return None;
        }
    }
}

/// Raw bytes of the first occurrence of protobuf field `want` (length-delimited or fixed32).
fn pb_field(b: &[u8], want: u64) -> Option<&[u8]> {
    let mut o = 0usize;
    while o < b.len() {
        let key = pb_varint(b, &mut o)?;
        let (fnum, wt) = (key >> 3, key & 7);
        let (start, end) = match wt {
            0 => {
                pb_varint(b, &mut o)?;
                (o, o)
            }
            1 => {
                o += 8;
                (o - 8, o)
            }
            2 => {
                let l = pb_varint(b, &mut o)? as usize;
                o += l;
                (o - l, o)
            }
            5 => {
                o += 4;
                (o - 4, o)
            }
            _ => return None,
        };
        if end > b.len() {
            return None;
        }
        if fnum == want {
            return Some(&b[start..end]);
        }
    }
    None
}

/// Per-frame camera attitude quaternion (w, x, y, z as stored, world -> IMU) from an Osmo 360 djmd track.
/// Path in each sample: field 3 > field 2 > field 9 > fields 1..4 (float32).
pub fn attitudes(f: &mut File, track: &Track) -> Option<Vec<f32>> {
    let mut out = Vec::with_capacity(track.sizes.len() * 4);
    let mut buf = Vec::new();
    let mut last = [1.0f32, 0.0, 0.0, 0.0];
    let mut good = 0usize;
    for i in 0..track.sizes.len() {
        buf.resize(track.sizes[i] as usize, 0);
        f.seek(SeekFrom::Start(track.offsets[i])).ok()?;
        f.read_exact(&mut buf).ok()?;
        let q = quat_from_djmd(&buf);
        if let Some(q) = q {
            last = q;
            good += 1;
        }
        out.extend_from_slice(&last);
    }
    if good * 10 < track.sizes.len() * 9 {
        return None;
    } // need 90% of frames
    Some(out)
}

/// Camera attitude (w, x, y, z) from one djmd sample (field path 3 > 2 > 9), normalised.
pub fn quat_from_djmd(buf: &[u8]) -> Option<[f32; 4]> {
    let m = pb_field(buf, 3).and_then(|m| pb_field(m, 2)).and_then(|m| pb_field(m, 9))?;
    let mut q = [0f32; 4];
    for (k, q) in q.iter_mut().enumerate() {
        let v = pb_field(m, k as u64 + 1)?;
        if v.len() != 4 {
            return None;
        }
        *q = f32::from_le_bytes([v[0], v[1], v[2], v[3]]);
    }
    let n = (q.iter().map(|v| v * v).sum::<f32>()).sqrt();
    if !(0.9..1.1).contains(&n) {
        return None;
    }
    Some(q.map(|v| v / n))
}

/// Every field of a protobuf message: (field number, wire type, payload). Fixed32 payloads are 4 bytes.
fn pb_all(b: &[u8]) -> Option<Vec<(u64, u8, &[u8])>> {
    let mut out = Vec::new();
    let mut o = 0usize;
    while o < b.len() {
        let key = pb_varint(b, &mut o)?;
        let (f, wt) = (key >> 3, (key & 7) as u8);
        let start = o;
        match wt {
            0 => {
                pb_varint(b, &mut o)?;
            }
            1 => o += 8,
            5 => o += 4,
            2 => {
                let l = pb_varint(b, &mut o)? as usize;
                let s = o;
                o += l;
                if o > b.len() {
                    return None;
                }
                out.push((f, wt, &b[s..o]));
                continue;
            }
            _ => return None,
        }
        if o > b.len() {
            return None;
        }
        out.push((f, wt, &b[start..o]));
    }
    Some(out)
}

#[derive(Debug, Clone)]
pub struct LensCal {
    pub fx: f32,
    pub fy: f32,
    pub cx: f32,
    pub cy: f32,
    pub k: [f32; 5],
    pub width: f32,
    pub height: f32,
    pub q: [f32; 4],
    pub occ_x: Vec<f32>,
    pub occ_y: Vec<f32>,
}

fn parse_lens(b: &[u8]) -> Option<LensCal> {
    let fl = |p: &[u8]| -> Option<f32> {
        if p.len() == 4 {
            Some(f32::from_le_bytes([p[0], p[1], p[2], p[3]]))
        } else {
            None
        }
    };
    let packed = |p: &[u8]| -> Vec<f32> { p.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).collect() };
    let mut c = LensCal {
        fx: f32::NAN,
        fy: f32::NAN,
        cx: f32::NAN,
        cy: f32::NAN,
        k: [0.0; 5],
        width: 3840.0,
        height: 3840.0,
        q: [f32::NAN; 4],
        occ_x: vec![],
        occ_y: vec![],
    };
    for (f, wt, p) in pb_all(b)? {
        match (f, wt) {
            (1, 5) => c.fx = fl(p)?,
            (2, 5) => c.fy = fl(p)?,
            (3, 5) => c.cx = fl(p)?,
            (4, 5) => c.cy = fl(p)?,
            (5, 5) => c.k[0] = fl(p)?,
            (6, 5) => c.k[1] = fl(p)?,
            (7, 5) => c.k[2] = fl(p)?,
            (8, 5) => c.k[3] = fl(p)?,
            (15, 5) => c.k[4] = fl(p)?,
            (10, 5) => c.width = fl(p)?,
            (11, 5) => c.height = fl(p)?,
            (21, 2) => {
                let v = packed(p);
                if v.len() == 4 {
                    c.q = [v[0], v[1], v[2], v[3]];
                }
            }
            (22, 2) => c.occ_x = packed(p),
            (23, 2) => c.occ_y = packed(p),
            _ => {}
        }
    }
    let n = (c.q.iter().map(|v| v * v).sum::<f32>()).sqrt();
    let ok = c.fx.is_finite()
        && c.fx > 100.0
        && c.cx.is_finite()
        && c.cy.is_finite()
        && (0.95..1.05).contains(&n)
        && c.width > 0.0;
    if ok {
        Some(c)
    } else {
        None
    }
}

/// Native lens calibration recorded in the first djmd sample (path 2 > 6, slot 1 = slave, slot 2 = master).
/// This is the set OpenOSV picks for clips shot with bare lenses ("native_refine").
pub fn quick_calibration(f: &mut File, track: &Track) -> Option<(LensCal, LensCal)> {
    let s = read_samples(f, track, 0, 0).ok()?.into_iter().next()?;
    let six = pb_field(&s, 2).and_then(|m| pb_field(m, 6))?;
    let mut slave = None;
    let mut master = None;
    for (fld, wt, p) in pb_all(six)? {
        if wt != 2 {
            continue;
        }
        if fld == 1 && slave.is_none() {
            slave = parse_lens(p);
        }
        if fld == 2 && master.is_none() {
            master = parse_lens(p);
        }
    }
    Some((slave?, master?))
}
