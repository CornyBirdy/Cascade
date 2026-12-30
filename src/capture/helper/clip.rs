//! Saving a clip: the last `clips_seconds` of the ring, written to an MP4.
//! The picture is copied as the encoder made it (no second encode, so it
//! takes well under a second); the sound is mixed and AAC-encoded now. The
//! file holds the mix first (what any player plays), then each source as a
//! track of its own, named in a small file beside it.

use std::path::PathBuf;

use windows::core::{Result, HSTRING};
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Media::MediaFoundation::*;

use super::{say, Chunk, Format, Packet, Shared, RATE, SECOND};
use crate::config;
use crate::highlight::Highlight;

/// AAC at 192 kbit/s (24000 bytes a second).
const AAC_BYTES: u32 = 24_000;

pub fn save(shared: &Shared) {
    match write(shared) {
        Ok((path, secs)) => {
            config::log(&format!("capture: saved {}", path.display()));
            say(&format!("saved {secs:.0} {}", path.display()));
        }
        Err(e) => {
            config::log(&format!("capture: clip failed ({e})"));
            say(&format!("error The clip couldn't be saved ({})", e.message()));
        }
    }
}

/// A name safe for a file.
fn file_safe(name: &str) -> String {
    let s: String = name.chars().map(|c| if "<>:\"/\\|?*".contains(c) || c.is_control() { ' ' } else { c }).collect();
    let s = s.trim().trim_end_matches('.').to_string();
    if s.is_empty() {
        "Game".into()
    } else {
        s
    }
}

/// A new file in the game's folder, named for the game and now (and `label`, if any).
pub(super) fn clip_path(shared: &Shared, label: &str) -> PathBuf {
    let game = file_safe(&shared.name());
    let dir = shared.settings.folder().join(&game);
    let _ = std::fs::create_dir_all(&dir);
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    let mut base = format!("{game} {:04}-{:02}-{:02} {:02}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond);
    if !label.is_empty() {
        base = format!("{base} {label}");
    }
    let mut path = dir.join(format!("{base}.mp4"));
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("{base} ({n}).mp4"));
        n += 1;
    }
    path
}

/// The packets from the keyframe nearest `seconds` before the newest one
/// ends, to the newest. A clip has to start on a keyframe (one a second), so
/// taking the one at or before that point made clips up to a second longer
/// than asked (a 30 s clip often said 0:31); the nearest one keeps it within
/// half a second either way.
pub fn pick(packets: &[Packet], seconds: i64) -> &[Packet] {
    let Some(last) = packets.last() else { return packets };
    let want = last.time + last.dur - seconds * SECOND;
    let start = packets
        .iter()
        .enumerate()
        .filter(|(_, p)| p.key)
        // The earlier of two as near (ties keep the longer clip).
        .min_by_key(|(i, p)| ((p.time - want).abs(), *i))
        .map(|(i, _)| i)
        .unwrap_or(packets.len());
    &packets[start..]
}

/// A track's sound from `t0` for `frames` frames (silence where there was none).
pub fn lay_out(chunks: &[Chunk], t0: i64, frames: usize) -> Vec<i16> {
    let mut out = vec![0i16; frames * 2];
    for c in chunks {
        let at = (c.time - t0) as i128 * RATE as i128 / SECOND as i128;
        let n = c.pcm.len() / 2;
        for i in 0..n {
            let f = at + i as i128;
            if f >= 0 && (f as usize) < frames {
                let f = f as usize;
                out[f * 2] = c.pcm[i * 2];
                out[f * 2 + 1] = c.pcm[i * 2 + 1];
            }
        }
    }
    out
}

/// Everything added together (each track at full level), kept from clipping.
pub fn mix(tracks: &[Vec<i16>]) -> Vec<i16> {
    let n = tracks.iter().map(Vec::len).max().unwrap_or(0);
    (0..n)
        .map(|i| tracks.iter().map(|t| *t.get(i).unwrap_or(&0) as i32).sum::<i32>().clamp(-32768, 32767) as i16)
        .collect()
}

pub(super) unsafe fn video_type(f: &Format) -> Result<IMFMediaType> {
    let t = MFCreateMediaType()?;
    t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
    t.SetGUID(
        &MF_MT_SUBTYPE,
        &match f.codec.as_str() {
            "av1" => MFVideoFormat_AV1,
            "hevc" => MFVideoFormat_HEVC,
            _ => MFVideoFormat_H264,
        },
    )?;
    t.SetUINT32(&MF_MT_AVG_BITRATE, f.bitrate)?;
    t.SetUINT64(&MF_MT_FRAME_SIZE, ((f.w as u64) << 32) | f.h as u64)?;
    t.SetUINT64(&MF_MT_FRAME_RATE, ((f.fps as u64) << 32) | 1)?;
    t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)?;
    t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
    if !f.header.is_empty() {
        t.SetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &f.header)?;
    }
    Ok(t)
}

pub(crate) unsafe fn audio_types() -> Result<(IMFMediaType, IMFMediaType)> {
    let out = MFCreateMediaType()?;
    out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
    out.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
    out.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
    out.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, RATE)?;
    out.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
    out.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, AAC_BYTES)?;
    let input = MFCreateMediaType()?;
    input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
    input.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
    input.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
    input.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, RATE)?;
    input.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
    input.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
    input.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, RATE * 4)?;
    Ok((out, input))
}

pub(super) fn bytes_of(pcm: &[i16]) -> Vec<u8> {
    pcm.iter().flat_map(|s| s.to_le_bytes()).collect()
}

fn write(shared: &Shared) -> Result<(PathBuf, f32)> {
    // What the ring holds now (the packets are shared, not copied).
    let (format, packets) = {
        let v = shared.video.lock().unwrap_or_else(|e| e.into_inner());
        (v.format.clone(), v.packets.iter().cloned().collect::<Vec<_>>())
    };
    let format = format.ok_or_else(|| windows::core::Error::new(E_FAIL, "nothing recorded yet"))?;
    let picked = pick(&packets, shared.settings.seconds as i64);
    let (Some(first), Some(last)) = (picked.first(), picked.last()) else {
        return Err(windows::core::Error::new(E_FAIL, "nothing recorded yet"));
    };
    let t0 = first.time;
    let t_end = last.time + last.dur;
    let frames = ((t_end - t0) as i128 * RATE as i128 / SECOND as i128).max(0) as usize;
    let (names, sounds): (Vec<String>, Vec<Vec<i16>>) = {
        let tracks = shared.tracks.lock().unwrap_or_else(|e| e.into_inner());
        tracks
            .iter()
            .map(|t| (t.name.clone(), lay_out(&t.chunks.iter().cloned().collect::<Vec<_>>(), t0, frames)))
            .unzip()
    };
    // The mix first, then each track (one track alone is its own mix).
    let mut streams: Vec<(String, Vec<i16>)> = Vec::new();
    if sounds.len() > 1 {
        streams.push(("Mix".into(), mix(&sounds)));
    }
    streams.extend(names.iter().cloned().zip(sounds));

    let path = clip_path(shared, "");
    unsafe {
        let mut attrs: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attrs, 2)?;
        let attrs = attrs.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
        attrs.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
        let sink = MFCreateSinkWriterFromURL(&HSTRING::from(path.as_os_str()), None, &attrs)?;
        let vt = video_type(&format)?;
        let video = sink.AddStream(&vt)?;
        // The same type in as out: the packets go in as they are.
        sink.SetInputMediaType(video, &vt, None)?;
        let mut audio = Vec::new();
        for _ in &streams {
            let (out, input) = audio_types()?;
            let i = sink.AddStream(&out)?;
            sink.SetInputMediaType(i, &input, None)?;
            audio.push(i);
        }
        sink.BeginWriting()?;
        // A second at a time, picture then sound, so the file is laid out evenly.
        let secs = ((t_end - t0) / SECOND) as usize + 1;
        let mut next_packet = 0;
        for sec in 0..=secs {
            let upto = t0 + (sec as i64 + 1) * SECOND;
            while next_packet < picked.len() && (picked[next_packet].time < upto || sec == secs) {
                let p = &picked[next_packet];
                let s = crate::recorder::sample(&p.data, p.time - t0, p.dur)?;
                if p.key {
                    s.SetUINT32(&MFSampleExtension_CleanPoint, 1)?;
                }
                sink.WriteSample(video, &s)?;
                next_packet += 1;
            }
            let (from, to) = (sec * RATE as usize, ((sec + 1) * RATE as usize).min(frames));
            if to > from {
                let time = from as i64 * SECOND / RATE as i64;
                let dur = (to - from) as i64 * SECOND / RATE as i64;
                for (k, (_, pcm)) in streams.iter().enumerate() {
                    let s = crate::recorder::sample(&bytes_of(&pcm[from * 2..to * 2]), time, dur)?;
                    sink.WriteSample(audio[k], &s)?;
                }
            }
        }
        sink.Finalize()?;
    }
    let names: Vec<String> = streams.iter().map(|(n, _)| n.clone()).collect();
    side_file(shared, &path, "clip", &format.codec, &names, t0, t_end);
    Ok((path, (t_end - t0) as f32 / SECOND as f32))
}

/// The bookmarks between `t0` and `t_end`, in seconds from `t0`.
pub fn marks_within(marks: &[i64], t0: i64, t_end: i64) -> Vec<f64> {
    marks.iter().filter(|&&m| m >= t0 && m <= t_end).map(|&m| ((m - t0) as f64 / SECOND as f64 * 10.0).round() / 10.0).collect()
}

/// The highlights between `t0` and `t_end`, in order, in seconds from `t0`.
pub fn highlights_within(all: &[(i64, Highlight)], t0: i64, t_end: i64) -> Vec<Highlight> {
    let mut out: Vec<Highlight> = all
        .iter()
        .filter(|(t, _)| *t >= t0 && *t <= t_end)
        .map(|(t, h)| Highlight { at: ((t - t0) as f64 / SECOND as f64 * 10.0).round() / 10.0, ..h.clone() })
        .collect();
    // (One can be told a while after it happened.)
    out.sort_by(|a, b| a.at.total_cmp(&b.at));
    out
}

/// The small file beside a clip or recording (see `crate::clips::Side`): the
/// game, what it is, the tracks' names in order, its bookmarks and highlights.
pub(super) fn side_file(shared: &Shared, path: &std::path::Path, kind: &str, codec: &str, tracks: &[String], t0: i64, t_end: i64) {
    let marks = marks_within(&shared.marks.lock().unwrap_or_else(|e| e.into_inner()), t0, t_end);
    let highlights =
        highlights_within(&shared.highlights.lock().unwrap_or_else(|e| e.into_inner()), t0, t_end);
    let side = crate::clips::Side {
        game: shared.name(),
        kind: kind.to_string(),
        codec: codec.to_string(),
        audio_tracks: tracks.to_vec(),
        bookmarks: marks,
        highlights,
        ..Default::default()
    };
    side.save(path);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn pk(time: i64, key: bool) -> Packet {
        Packet { time, dur: SECOND / 60, key, data: Arc::from(vec![0u8; 4]) }
    }

    #[test]
    fn starts_on_a_keyframe() {
        let ps: Vec<Packet> = (0..600).map(|i| pk(i * SECOND / 60, i % 60 == 0)).collect();
        // The last 3 s of 10 s: from the keyframe at 7 s, so it's 3 s long.
        let p = pick(&ps, 3);
        assert!(p[0].key);
        assert_eq!(p[0].time, 7 * SECOND);
        // More than the ring holds: all of it.
        assert_eq!(pick(&ps, 60)[0].time, 0);
    }

    #[test]
    fn never_more_than_half_a_second_off() {
        // 40 s, keyframes a second apart, the newest frame anywhere between them.
        for extra in 0..60 {
            let ps: Vec<Packet> = (0..2400 + extra).map(|i| pk(i * SECOND / 60, i % 60 == 0)).collect();
            let p = pick(&ps, 30);
            let last = p.last().unwrap();
            let len = last.time + last.dur - p[0].time;
            assert!(p[0].key);
            assert!((len - 30 * SECOND).abs() <= SECOND / 2, "{extra} frames over: {len}");
        }
    }

    #[test]
    fn lays_out_and_mixes() {
        let c = Chunk { time: SECOND / 2, pcm: Arc::from(vec![1000i16; 4]) };
        let a = lay_out(&[c], 0, RATE as usize);
        assert_eq!(a[RATE as usize], 1000);
        assert_eq!(a[0], 0);
        let m = mix(&[vec![30000, -30000], vec![10000, -10000]]);
        assert_eq!(m, vec![32767, -32768]);
        assert_eq!(file_safe("Half-Life: Alyx?"), "Half-Life  Alyx");
    }

    #[test]
    fn bookmarks_inside_the_clip() {
        let marks = [SECOND, 5 * SECOND, 12 * SECOND + SECOND / 4];
        assert_eq!(marks_within(&marks, 4 * SECOND, 20 * SECOND), vec![1.0, 8.3]);
    }

    #[test]
    fn highlights_inside_the_clip() {
        let at = |s: i64, kind: &str| (s * SECOND, Highlight::new(kind, kind));
        // The MVP is told last, but was won before the kill.
        let all = [at(1, "death"), at(9, "win"), at(12, "kill"), at(9, "mvp"), at(30, "kill")];
        let got: Vec<(f64, String)> =
            highlights_within(&all, 4 * SECOND, 20 * SECOND).into_iter().map(|h| (h.at, h.kind)).collect();
        assert_eq!(got, [(5.0, "win".into()), (5.0, "mvp".into()), (8.0, "kill".into())]);
    }
}
