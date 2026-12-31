//! Find the embedded JPEG cover in a DJI .OSV (MP4-family) file without
//! reading the multi-GB media data.

#[allow(clippy::len_without_is_empty)]
pub trait ReadAt {
    fn len(&self) -> u64;
    /// Read up to buf.len() bytes at `off`; returns bytes read.
    fn read_at(&self, off: u64, buf: &mut [u8]) -> usize;
}

impl ReadAt for Vec<u8> {
    fn len(&self) -> u64 {
        <[u8]>::len(self) as u64
    }
    fn read_at(&self, off: u64, buf: &mut [u8]) -> usize {
        let off = off as usize;
        if off >= <[u8]>::len(self) {
            return 0;
        }
        let n = buf.len().min(<[u8]>::len(self) - off);
        buf[..n].copy_from_slice(&self[off..off + n]);
        n
    }
}

/// Plain-file reader.
pub struct FileAt(pub std::path::PathBuf);
impl ReadAt for FileAt {
    fn len(&self) -> u64 {
        std::fs::metadata(&self.0).map(|m| m.len()).unwrap_or(0)
    }
    fn read_at(&self, off: u64, buf: &mut [u8]) -> usize {
        use std::io::{Read, Seek, SeekFrom};
        let Ok(mut f) = std::fs::File::open(&self.0) else { return 0 };
        if f.seek(SeekFrom::Start(off)).is_err() {
            return 0;
        }
        let mut total = 0;
        while total < buf.len() {
            match f.read(&mut buf[total..]) {
                Ok(0) | Err(_) => break,
                Ok(n) => total += n,
            }
        }
        total
    }
}

const MAX_SCAN_BOX: u64 = 8 * 1024 * 1024; // never read more than this per box
const MAX_BOXES: usize = 4096;

fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if from >= hay.len() || needle.is_empty() {
        return None;
    }
    hay[from..].windows(needle.len()).position(|w| w == needle).map(|p| p + from)
}

/// Offset of a JPEG start inside `buf`: prefer the one right after a 'covr' tag.
fn jpeg_in(buf: &[u8]) -> Option<usize> {
    let magic = [0xFFu8, 0xD8, 0xFF];
    let mut from = 0;
    while let Some(p) = find(buf, b"covr", from) {
        let end = (p + 4 + 256).min(buf.len());
        if let Some(q) = find(&buf[..end], &magic, p + 4) {
            return Some(q);
        }
        from = p + 4;
    }
    None
}

const CONTAINERS: [&[u8; 4]; 4] = [b"moov", b"udta", b"ilst", b"covr"];

/// Read the box header at `off`: (type, payload_start, box_end).
fn header<R: ReadAt>(r: &R, off: u64, limit: u64) -> Option<([u8; 4], u64, u64)> {
    if off + 8 > limit {
        return None;
    }
    let mut h = [0u8; 16];
    let n = r.read_at(off, &mut h);
    if n < 8 {
        return None;
    }
    let s32 = u32::from_be_bytes([h[0], h[1], h[2], h[3]]) as u64;
    let typ = [h[4], h[5], h[6], h[7]];
    let (hl, size) = match s32 {
        1 => {
            if n < 16 {
                return None;
            }
            (16u64, u64::from_be_bytes([h[8], h[9], h[10], h[11], h[12], h[13], h[14], h[15]]))
        }
        0 => (8u64, limit - off),
        v => (8u64, v),
    };
    if size < hl {
        return None;
    }
    Some((typ, off + hl, (off + size).min(limit)))
}

/// Walk only the boxes that can lead to the cover (moov > udta > meta > ilst > covr > data),
/// never reading track tables or media data.
fn walk<R: ReadAt>(r: &R, mut off: u64, end: u64, depth: u32) -> Option<Vec<u8>> {
    if depth > 8 {
        return None;
    }
    for _ in 0..4096 {
        let (typ, payload, box_end) = header(r, off, end)?;
        if &typ == b"meta" {
            if let Some(v) = walk(r, payload + 4, box_end, depth + 1) {
                return Some(v);
            } // full box: skip 4 bytes
        } else if CONTAINERS.iter().any(|c| **c == typ) {
            if let Some(v) = walk(r, payload, box_end, depth + 1) {
                return Some(v);
            }
        } else if &typ == b"data" && depth >= 3 {
            // 8 bytes of type/locale, then the image.
            let len = box_end.saturating_sub(payload + 8).min(32 * 1024 * 1024);
            if len > 3 {
                let mut buf = vec![0u8; len as usize];
                let got = r.read_at(payload + 8, &mut buf);
                buf.truncate(got);
                if buf.starts_with(&[0xFF, 0xD8, 0xFF]) {
                    return Some(buf);
                }
            }
        }
        if box_end <= off {
            return None;
        }
        off = box_end;
        if off >= end {
            return None;
        }
    }
    None
}

/// Returns the bytes starting at the JPEG SOI (decoder ignores trailing data).
pub fn find_cover<R: ReadAt>(r: &R) -> Option<Vec<u8>> {
    let size = r.len();
    if let Some(v) = walk(r, 0, size, 0) {
        return Some(v);
    }
    let mut off = 0u64;
    let mut hdr = [0u8; 16];
    let mut fallback: Option<Vec<u8>> = None;

    for _ in 0..MAX_BOXES {
        if off + 8 > size {
            break;
        }
        let n = r.read_at(off, &mut hdr);
        if n < 8 {
            break;
        }
        let s32 = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as u64;
        let typ = [hdr[4], hdr[5], hdr[6], hdr[7]];
        let (hlen, bsize) = match s32 {
            1 => {
                if n < 16 {
                    break;
                }
                let s64 = u64::from_be_bytes([hdr[8], hdr[9], hdr[10], hdr[11], hdr[12], hdr[13], hdr[14], hdr[15]]);
                (16u64, s64)
            }
            0 => (8u64, size - off),
            v => (8u64, v),
        };
        if bsize < hlen {
            break;
        }
        let bsize = bsize.min(size - off);

        // Skip the media data; look inside everything else of reasonable size.
        if &typ != b"mdat" && bsize <= MAX_SCAN_BOX {
            let mut buf = vec![0u8; bsize as usize];
            let got = r.read_at(off, &mut buf);
            buf.truncate(got);
            if let Some(p) = jpeg_in(&buf) {
                return Some(buf[p..].to_vec());
            }
            if fallback.is_none() && (&typ == b"free" || &typ == b"uuid" || &typ == b"udta") {
                if let Some(p) = find(&buf, &[0xFF, 0xD8, 0xFF], 0) {
                    fallback = Some(buf[p..].to_vec());
                }
            }
        }
        off += bsize;
    }
    fallback
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bx(typ: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut v = ((payload.len() + 8) as u32).to_be_bytes().to_vec();
        v.extend_from_slice(typ);
        v.extend_from_slice(payload);
        v
    }

    fn tiny_jpeg() -> Vec<u8> {
        vec![0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3, 4, 0xFF, 0xD9]
    }

    #[test]
    fn finds_cover_in_moov() {
        let data = {
            let mut d = vec![0, 0, 0, 0, 0, 0, 0, 0]; // locale/type
            d.extend(tiny_jpeg());
            bx(b"data", &d)
        };
        let ilst = bx(b"ilst", &bx(b"covr", &data));
        let mut meta_payload = vec![0u8; 4];
        meta_payload.extend(ilst);
        let udta = bx(b"udta", &bx(b"meta", &meta_payload));
        let moov = bx(b"moov", &udta);
        let mut file = bx(b"ftyp", b"isom0000");
        file.extend(bx(b"mdat", &[0xAAu8; 1000]));
        file.extend(moov);
        let got = find_cover(&file).expect("cover");
        assert_eq!(&got[..tiny_jpeg().len()], &tiny_jpeg()[..]);
    }

    #[test]
    fn no_cover_returns_none() {
        let mut file = bx(b"ftyp", b"isom0000");
        file.extend(bx(b"mdat", &[0xAAu8; 100]));
        assert!(find_cover(&file).is_none());
    }

    #[test]
    fn mdat_is_not_scanned() {
        let mut file = bx(b"ftyp", b"isom0000");
        let mut m = b"covr".to_vec();
        m.extend(tiny_jpeg());
        file.extend(bx(b"mdat", &m));
        assert!(find_cover(&file).is_none());
    }

    struct Counting {
        data: Vec<u8>,
        read: std::cell::Cell<u64>,
    }
    impl ReadAt for Counting {
        fn len(&self) -> u64 {
            self.data.len() as u64
        }
        fn read_at(&self, off: u64, buf: &mut [u8]) -> usize {
            let n = self.data.read_at(off, buf);
            self.read.set(self.read.get() + n as u64);
            n
        }
    }

    #[test]
    fn walker_skips_big_tracks() {
        let data = {
            let mut d = vec![0u8; 8];
            d.extend(tiny_jpeg());
            bx(b"data", &d)
        };
        let ilst = bx(b"ilst", &bx(b"covr", &data));
        let mut mp = vec![0u8; 4];
        mp.extend(ilst);
        let udta = bx(b"udta", &bx(b"meta", &mp));
        let trak = bx(b"trak", &vec![7u8; 20 * 1024 * 1024]); // huge track table
        let mut moov_payload = trak;
        moov_payload.extend(udta);
        let moov = bx(b"moov", &moov_payload);
        let mut file = bx(b"ftyp", b"isom0000");
        file.extend(bx(b"mdat", &[0xAAu8; 1000]));
        file.extend(moov);
        let c = Counting { data: file, read: std::cell::Cell::new(0) };
        let got = find_cover(&c).expect("cover");
        assert_eq!(&got[..tiny_jpeg().len()], &tiny_jpeg()[..]);
        assert!(c.read.get() < 1024 * 1024, "read {} bytes", c.read.get());
    }
}
