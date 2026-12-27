//! Exporting a clip (or part of one) as an MP4 to share: Clips' Share >
//! Export. With a size limit (an upload cap, such as Discord's 10 MB), the
//! picture is encoded again as H.264 at the bitrate that fits, made smaller
//! and less smooth only as far as the limit needs (see `plan`), and the sound
//! as AAC. Without one, an H.264 clip is copied as it is (nothing lost, and
//! quick), and an HEVC or AV1 one is encoded again as H.264 at a high
//! bitrate, so it plays everywhere.
//!
//! The encode uses the graphics card's encoder when Windows offers one, and
//! Windows' own otherwise. A file that still comes out over the limit is
//! made again a little smaller (an encoder only roughly keeps a bitrate).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::{GUID, HSTRING};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;

/// The size limits offered, in MB (0: none). 10 is Discord's free upload
/// cap, 50 and 500 its paid ones; 25 and 100 suit most other places.
pub const SIZES: [u32; 6] = [0, 10, 25, 50, 100, 500];
/// The least a typed limit can be, and the most.
pub const MIN_MB: u32 = 2;
pub const MAX_MB: u32 = 4000;
/// Below this the picture is a smear: the part is too long for the limit.
const MIN_VIDEO_BPS: u32 = 150_000;
/// How much of the limit is aimed at (the MP4's own bytes and the encoder's
/// wobble take the rest).
const AIM: f64 = 0.94;
/// The fewest bits a pixel the picture is given before it's made smaller
/// (or, past that, less smooth). Gameplay at 0.04 still looks clean in H.264.
const BITS_PER_PIXEL: f64 = 0.04;

/// A limit in bytes: MB as upload pages count them (a million bytes, so a
/// "10 MB" file fits under either meaning of the cap).
pub fn limit_bytes(mb: u32) -> Option<u64> {
    (mb > 0).then_some(mb as u64 * 1_000_000)
}

/// How an export is made: its picture size and frame rate, and the bitrates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plan {
    pub w: u32,
    pub h: u32,
    pub fps: u32,
    pub video_bps: u32,
    /// 0: no sound. Windows' AAC encoder takes 96, 128, 160 or 192 kbit/s only.
    pub audio_bps: u32,
}

/// The plan for `secs` of a `sw`×`sh` picture at `sfps` (with sound or
/// not) to fit within `limit` bytes; no limit: as it is, at a high bitrate.
/// Err says why it can't fit (too long for the size), as a sentence.
pub fn plan(limit: Option<u64>, secs: f64, sw: u32, sh: u32, sfps: u32, sound: bool) -> Result<Plan, String> {
    let even = |v: u32| (v.max(2)) & !1;
    let (sw, sh) = (even(sw), even(sh));
    let sfps = sfps.clamp(1, 120);
    let quality = |w: u32, h: u32, fps: u32| (w as f64 * h as f64 * fps as f64 * 0.12).clamp(4e6, 80e6) as u32;
    let Some(limit) = limit else {
        return Ok(Plan {
            w: sw,
            h: sh,
            fps: sfps,
            video_bps: quality(sw, sh, sfps),
            audio_bps: if sound { 192_000 } else { 0 },
        });
    };
    let secs = secs.max(0.5);
    let total = limit as f64 * 8.0 * AIM / secs;
    let audio_bps = match (sound, total >= 3e6) {
        (false, _) => 0,
        (true, true) => 128_000,
        (true, false) => 96_000,
    };
    let video = total - audio_bps as f64;
    if video < MIN_VIDEO_BPS as f64 {
        let fits = limit as f64 * 8.0 * AIM / (MIN_VIDEO_BPS + audio_bps) as f64;
        return Err(format!("That's too long for {}: about {} fits", mb_text(limit), short_len(fits)));
    }
    // Sizes from the clip's own down; full smoothness kept down to 720p, then 30 fps.
    let mut heights: Vec<u32> = [sh, 2160, 1440, 1080, 720, 540, 480, 360].into_iter().filter(|&h| h <= sh).collect();
    heights.dedup();
    let hi = sfps.min(60);
    let lo = hi.min(30);
    let tries = heights.iter().filter(|&&h| h >= 720 || h == sh).map(|&h| (h, hi)).chain(heights.iter().map(|&h| (h, lo)));
    let width = |h: u32| even((sw as u64 * h as u64 / sh as u64) as u32);
    let (h, fps) = tries
        .clone()
        .find(|&(h, fps)| video / (width(h) as f64 * h as f64 * fps as f64) >= BITS_PER_PIXEL)
        .unwrap_or((*heights.last().unwrap_or(&sh), lo));
    let w = width(h);
    // No more than it would take with no limit (a short part needs no more).
    let video_bps = (video as u32).min(quality(w, h, fps));
    Ok(Plan { w, h, fps, video_bps, audio_bps })
}

/// "10 MB", "1.5 GB".
pub fn mb_text(bytes: u64) -> String {
    let mb = bytes as f64 / 1_000_000.0;
    if mb >= 1000.0 {
        let gb = mb / 1000.0;
        if gb.fract().abs() < 0.05 {
            format!("{} GB", gb.round() as u32)
        } else {
            format!("{gb:.1} GB")
        }
    } else if mb >= 10.0 || mb.fract().abs() < 0.05 {
        format!("{} MB", mb.round() as u32)
    } else {
        format!("{mb:.1} MB")
    }
}

/// "45 s", "2 min 10 s".
fn short_len(secs: f64) -> String {
    let s = secs.floor().max(1.0) as u32;
    match (s / 60, s % 60) {
        (0, s) => format!("{s} s"),
        (m, 0) => format!("{m} min"),
        (m, s) => format!("{m} min {s} s"),
    }
}

/// What to export.
pub struct Job {
    /// The files played end to end, each with where it starts (one, for a clip).
    pub pieces: Vec<(PathBuf, f64)>,
    pub from: f64,
    pub to: f64,
    /// Which sound tracks go in (by place among the file's sound tracks),
    /// each at its volume, added together if more than one. Empty: no sound.
    pub sound: Vec<(usize, f32)>,
    /// For pieces that don't all hold the same tracks (a timeline's): the
    /// tracks of each piece to add together, in `pieces`' order, in place of
    /// `sound` (empty: `sound` for every piece).
    pub by_piece: Vec<Vec<(usize, f32)>>,
    pub limit: Option<u64>,
    /// It starts exactly at `from`, even where a copy can't (a copy starts on
    /// a keyframe, and a screen recording's can be seconds apart): encoded
    /// again when there's none there.
    pub exact: bool,
    /// The sound alone, as an .m4a (`dst`), no picture.
    pub audio_only: bool,
    pub dst: PathBuf,
}

impl Job {
    /// The sound tracks piece `path` gives (see `by_piece`).
    fn places(&self, path: &Path) -> Vec<(usize, f32)> {
        let i = self.pieces.iter().position(|(p, _)| p == path);
        i.and_then(|i| self.by_piece.get(i)).cloned().unwrap_or_else(|| self.sound.clone())
    }
}

/// The sound alone of `job` to an .m4a: what's heard, added together, AAC at 192 kbit/s.
unsafe fn audio(job: &Job) -> windows::core::Result<()> {
    let (start, end) = ((job.from.max(0.0) * 1e7) as i64, (job.to * 1e7) as i64);
    let used: Vec<&(PathBuf, f64)> = job
        .pieces
        .iter()
        .enumerate()
        .filter(|(i, (_, at))| {
            let next = job.pieces.get(i + 1).map_or(f64::MAX, |n| n.1);
            *at < job.to && next > job.from
        })
        .map(|(_, p)| p)
        .collect();
    if used.is_empty() || job.sound.is_empty() && job.by_piece.iter().all(|v| v.is_empty()) {
        return Err(fail("no sound to export"));
    }
    let pcm = crate::clips::mix_down(&used, &|p| crate::clips::picked_streams(p, &job.places(p)), start, end - start)?;
    let sink = MFCreateSinkWriterFromURL(&HSTRING::from(job.dst.as_os_str()), None, None)?;
    let (o, i) = aac_types(crate::capture::helper::RATE, 2, 192_000)?;
    let out = sink.AddStream(&o)?;
    sink.SetInputMediaType(out, &i, None)?;
    sink.BeginWriting()?;
    crate::clips::write_pcm(&sink, out, &pcm)?;
    sink.Finalize()
}

/// What came out: its size in bytes and the picture's height.
pub struct Made {
    pub bytes: u64,
    pub h: u32,
}

/// The first piece's picture and sound: (size, fps, H.264 or not), and
/// each sound track's stream number.
struct Probe {
    w: u32,
    h: u32,
    fps: u32,
    h264: bool,
    sound_streams: Vec<u32>,
}

unsafe fn probe(path: &Path) -> windows::core::Result<Probe> {
    let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), None)?;
    let mut p = Probe { w: 0, h: 0, fps: 60, h264: false, sound_streams: Vec::new() };
    for i in 0u32.. {
        let Ok(t) = reader.GetNativeMediaType(i, 0) else { break };
        let major = t.GetMajorType()?;
        if major == MFMediaType_Video && p.w == 0 {
            let size = t.GetUINT64(&MF_MT_FRAME_SIZE)?;
            (p.w, p.h) = ((size >> 32) as u32, size as u32);
            if let Ok(rate) = t.GetUINT64(&MF_MT_FRAME_RATE) {
                let (n, d) = ((rate >> 32) as u32, (rate as u32).max(1));
                p.fps = (n as f64 / d as f64).round().clamp(1.0, 240.0) as u32;
            }
            p.h264 = t.GetGUID(&MF_MT_SUBTYPE).is_ok_and(|g| g == MFVideoFormat_H264);
        } else if major == MFMediaType_Audio {
            p.sound_streams.push(i);
        }
    }
    if p.w == 0 {
        return Err(windows::core::Error::new(windows::Win32::Foundation::E_FAIL, "no picture in it"));
    }
    Ok(p)
}

/// A video's picture size, frame rate and whether it's H.264 (Media Foundation must be started).
pub fn source(path: &Path) -> Option<(u32, u32, u32, bool)> {
    let p = unsafe { probe(path) }.ok()?;
    Some((p.w, p.h, p.fps, p.h264))
}

/// How far before the start asked for an exact copy may begin, in seconds
/// (a few frames nobody would see).
const EXACT_SLACK: f64 = 0.12;

/// Whether an exact part of `path` from `from` seconds has to be encoded
/// again: the nearest keyframe before it is too far back to copy from.
/// (From the very start, or a keyframe that can't be read: copied.)
pub fn encodes_exact(path: &Path, from: f64) -> bool {
    from > EXACT_SLACK && unsafe { keyframe_before(path, from) }.is_some_and(|k| from - k > EXACT_SLACK)
}

/// The keyframe a copy of `path` from `from` would start on, in seconds.
unsafe fn keyframe_before(path: &Path, from: f64) -> Option<f64> {
    let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), None).ok()?;
    let video = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false).ok()?;
    reader.SetStreamSelection(video, true).ok()?;
    reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from((from * 1e7) as i64)).ok()?;
    // The first frame it hands over (it can say something else first).
    for _ in 0..8 {
        let (mut flags, mut ts) = (0u32, 0i64);
        let mut sample: Option<IMFSample> = None;
        reader.ReadSample(video, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut sample)).ok()?;
        if sample.is_some() {
            return Some(ts as f64 / 1e7);
        }
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
            break;
        }
    }
    None
}

fn fail(what: &str) -> windows::core::Error {
    windows::core::Error::new(windows::Win32::Foundation::E_FAIL, what)
}

/// Exports `job`, saying how far along it is (0 to 1) as it goes; `cancel`
/// stops it (the half-made file is deleted). Media Foundation must be started.
pub fn run(job: &Job, progress: &dyn Fn(f32), cancel: &AtomicBool) -> Result<Made, String> {
    let r = export(job, progress, cancel);
    if r.is_err() {
        let _ = std::fs::remove_file(&job.dst);
    }
    r
}

fn export(job: &Job, progress: &dyn Fn(f32), cancel: &AtomicBool) -> Result<Made, String> {
    let first = job.pieces.first().ok_or("nothing to export")?;
    let pr = unsafe { probe(&first.0) }.map_err(|e| e.message())?;
    let secs = job.to - job.from;
    if secs < 0.5 {
        return Err("Pick at least a second".into());
    }
    // No limit and already H.264: copied as it is.
    if job.audio_only {
        progress(0.3);
        unsafe { audio(job) }.map_err(|e| e.message())?;
        let bytes = std::fs::metadata(&job.dst).map(|m| m.len()).unwrap_or(0);
        return Ok(Made { bytes, h: 0 });
    }
    if job.limit.is_none() && pr.h264 && !(job.exact && encodes_exact(&first.0, job.from)) {
        progress(0.5);
        if job.by_piece.is_empty() && job.sound == [(0, 1.0)] {
            // The Mix alone goes as it is (a later piece can hold more tracks than the first).
            let mix_only: Vec<f32> = (0..64).map(|i| if i == 0 { 1.0 } else { 0.0 }).collect();
            crate::clips::join(&job.pieces, &job.dst, job.from, job.to, &mix_only, &[])
        } else {
            // One track, made of what's heard.
            crate::clips::join_picking(&job.pieces, &job.dst, job.from, job.to, &|p| job.places(p))
        }
        .map_err(|e| e.message())?;
        let bytes = std::fs::metadata(&job.dst).map(|m| m.len()).unwrap_or(0);
        return Ok(Made { bytes, h: pr.h });
    }
    let sound = (!job.sound.is_empty() || !job.by_piece.is_empty()) && !pr.sound_streams.is_empty();
    let mut plan = plan(job.limit, secs, pr.w, pr.h, pr.fps, sound)?;
    // The graphics card's encoder first; Windows' own if that fails.
    let mut hardware = true;
    for _ in 0..4 {
        if cancel.load(Ordering::Acquire) {
            return Err("Stopped".into());
        }
        let _ = std::fs::remove_file(&job.dst);
        match unsafe { encode(job, &pr, &plan, hardware, progress, cancel) } {
            Ok(h) => {
                let bytes = std::fs::metadata(&job.dst).map(|m| m.len()).unwrap_or(0);
                match job.limit {
                    Some(limit) if bytes > limit => {
                        // Over: again, as much smaller as it was over (and a little more).
                        let k = limit as f64 / bytes as f64 * 0.93;
                        let v = (plan.video_bps as f64 * k) as u32;
                        crate::config::log(&format!(
                            "clips: export came out {} for a {} limit; again at {} kbit/s",
                            mb_text(bytes),
                            mb_text(limit),
                            v / 1000
                        ));
                        if v < MIN_VIDEO_BPS {
                            return Err(format!("It couldn't be made small enough for {}", mb_text(limit)));
                        }
                        plan.video_bps = v;
                        continue;
                    }
                    _ => return Ok(Made { bytes, h }),
                }
            }
            Err(_) if cancel.load(Ordering::Acquire) => return Err("Stopped".into()),
            Err(e) if hardware => {
                crate::config::log(&format!("clips: export with the graphics card's encoder failed ({e}); Windows' own next"));
                hardware = false;
            }
            Err(e) => return Err(e.message()),
        }
    }
    Err("It couldn't be made small enough".into())
}

/// The H.264 encoder's settings: a steady bitrate (so the size is what was
/// planned), a keyframe every two seconds.
unsafe fn encoder_params(plan: &Plan) -> windows::core::Result<IMFAttributes> {
    let mut attrs: Option<IMFAttributes> = None;
    MFCreateAttributes(&mut attrs, 3)?;
    let attrs = attrs.ok_or_else(|| fail("no attributes"))?;
    attrs.SetUINT32(&CODECAPI_AVEncCommonRateControlMode, eAVEncCommonRateControlMode_CBR.0 as u32)?;
    attrs.SetUINT32(&CODECAPI_AVEncCommonMeanBitRate, plan.video_bps)?;
    attrs.SetUINT32(&CODECAPI_AVEncMPVGOPSize, plan.fps * 2)?;
    Ok(attrs)
}

/// A reader of `path` handing out the picture as NV12 at the plan's size
/// (Windows' video processor scales it) and, if `sound` is a stream, that
/// sound as 16-bit samples.
unsafe fn reader(path: &Path, plan: &Plan, sound: Option<u32>) -> windows::core::Result<IMFSourceReader> {
    let mut attrs: Option<IMFAttributes> = None;
    MFCreateAttributes(&mut attrs, 1)?;
    let attrs = attrs.ok_or_else(|| fail("no attributes"))?;
    attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
    let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), &attrs)?;
    reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
    let video = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    reader.SetStreamSelection(video, true)?;
    let want = MFCreateMediaType()?;
    want.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
    want.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
    want.SetUINT64(&MF_MT_FRAME_SIZE, ((plan.w as u64) << 32) | plan.h as u64)?;
    want.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)?;
    reader.SetCurrentMediaType(video, None, &want)?;
    if let Some(s) = sound {
        reader.SetStreamSelection(s, true)?;
        let pcm = MFCreateMediaType()?;
        pcm.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        pcm.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
        pcm.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        reader.SetCurrentMediaType(s, None, &pcm)?;
    }
    Ok(reader)
}

/// The AAC stream's types (what's written, what's handed over) for 16-bit
/// samples at `rate`, `channels` (1 or 2).
unsafe fn aac_types(rate: u32, channels: u32, bps: u32) -> windows::core::Result<(IMFMediaType, IMFMediaType)> {
    let out = MFCreateMediaType()?;
    out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
    out.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
    out.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
    out.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate)?;
    out.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, channels)?;
    out.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, bps / 8)?;
    let input = MFCreateMediaType()?;
    input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
    input.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
    input.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
    input.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate)?;
    input.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, channels)?;
    input.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, channels * 2)?;
    input.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, rate * channels * 2)?;
    Ok((out, input))
}

/// One encode of `job` to its file with `plan`. Returns the picture's height.
unsafe fn encode(
    job: &Job,
    pr: &Probe,
    plan: &Plan,
    hardware: bool,
    progress: &dyn Fn(f32),
    cancel: &AtomicBool,
) -> windows::core::Result<u32> {
    let (start, end) = ((job.from.max(0.0) * 1e7) as i64, (job.to * 1e7) as i64);
    let used: Vec<&(PathBuf, f64)> = job
        .pieces
        .iter()
        .enumerate()
        .filter(|(i, (_, at))| {
            let next = job.pieces.get(i + 1).map_or(f64::MAX, |n| n.1);
            *at < job.to && next > job.from
        })
        .map(|(_, p)| p)
        .collect();
    let first = used.first().ok_or_else(|| fail("nothing there"))?;
    // The sound: one track as it is (decoded as it goes), or several added
    // together (and anything not 44.1 or 48 kHz stereo or mono) made up front.
    let any_sound = plan.audio_bps > 0 && (!job.sound.is_empty() || !job.by_piece.is_empty());
    // One track at full volume, the same in every piece: read as it goes.
    let single: Option<u32> = match job.sound.as_slice() {
        [(k, g)] if job.by_piece.is_empty() && (g - 1.0).abs() < 0.001 && any_sound => pr.sound_streams.get(*k).copied(),
        _ => None,
    };
    let mut plan = *plan;
    // Windows' video processor scales; if it won't, the picture stays its own size.
    let probe_reader = match reader(&first.0, &plan, None) {
        Ok(r) => r,
        Err(_) => {
            plan.w = pr.w & !1;
            plan.h = pr.h & !1;
            reader(&first.0, &plan, None)?
        }
    };
    let video = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    let decoded = probe_reader.GetCurrentMediaType(video)?;
    let size = decoded.GetUINT64(&MF_MT_FRAME_SIZE)?;
    let (w, h) = ((size >> 32) as u32, size as u32);
    // One track, read as it goes: its rate and channels as decoded.
    let mut live: Option<(u32, u32, u32)> = None; // stream, rate, channels
    if let Some(one) = single {
        let r = reader(&first.0, &plan, Some(one))?;
        let t = r.GetCurrentMediaType(one)?;
        let rate = t.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND).unwrap_or(48_000);
        let ch = t.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS).unwrap_or(2);
        if (rate == 44_100 || rate == 48_000) && (ch == 1 || ch == 2) {
            live = Some((one, rate, ch));
        }
    }
    drop(probe_reader);

    let mut attrs: Option<IMFAttributes> = None;
    MFCreateAttributes(&mut attrs, 2)?;
    let attrs = attrs.ok_or_else(|| fail("no attributes"))?;
    attrs.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
    attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, hardware as u32)?;
    let sink = MFCreateSinkWriterFromURL(&HSTRING::from(job.dst.as_os_str()), None, &attrs)?;
    let rate = ((plan.fps as u64) << 32) | 1;
    let out = MFCreateMediaType()?;
    out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
    out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
    out.SetUINT32(&MF_MT_AVG_BITRATE, plan.video_bps)?;
    out.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
    out.SetUINT64(&MF_MT_FRAME_SIZE, ((w as u64) << 32) | h as u64)?;
    out.SetUINT64(&MF_MT_FRAME_RATE, rate)?;
    out.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)?;
    out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
    let vout = sink.AddStream(&out)?;
    // What's handed over: the decoded picture as it comes (its stride and
    // all), at the export's frame rate (the encoder spends bits by it).
    let input = MFCreateMediaType()?;
    decoded.CopyAllItems(&input)?;
    input.SetUINT64(&MF_MT_FRAME_RATE, rate)?;
    sink.SetInputMediaType(vout, &input, &encoder_params(&plan)?)?;
    let aout = if !any_sound {
        None
    } else {
        let (rate, ch) = live.map_or((crate::capture::helper::RATE, 2), |l| (l.1, l.2));
        let (o, i) = aac_types(rate, ch, plan.audio_bps)?;
        let s = sink.AddStream(&o)?;
        sink.SetInputMediaType(s, &i, None)?;
        Some(s)
    };
    sink.BeginWriting()?;

    let frame = 10_000_000 / plan.fps as i64;
    // Made less smooth, frames are dropped to the beat. An exact part at its
    // own rate keeps every one (a screen recording's don't come evenly).
    let thin = !job.exact || plan.fps < pr.fps;
    let mut next = start;
    let mut wrote_video = false;
    for (path, at) in &used {
        let off = (at * 1e7) as i64;
        let r = reader(path, &plan, live.map(|l| l.0))?;
        if start > off {
            r.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(start - off))?;
        }
        let mut video_done = false;
        let mut sound_done = live.is_none();
        while !(video_done && sound_done) {
            if cancel.load(Ordering::Acquire) {
                return Err(fail("stopped"));
            }
            let (mut idx, mut flags, mut ts) = (0u32, 0u32, 0i64);
            let mut sample: Option<IMFSample> = None;
            r.ReadSample(
                MF_SOURCE_READER_ANY_STREAM.0 as u32,
                0,
                Some(&mut idx),
                Some(&mut flags),
                Some(&mut ts),
                Some(&mut sample),
            )?;
            let is_video = live.is_none_or(|l| l.0 != idx);
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                if is_video {
                    video_done = true;
                } else {
                    sound_done = true;
                }
                continue;
            }
            let Some(s) = sample else { continue };
            let t = ts + off;
            if t > end {
                if is_video {
                    video_done = true;
                } else {
                    sound_done = true;
                }
                let _ = r.SetStreamSelection(idx, false);
                continue;
            }
            if is_video {
                // Before the part, or a frame dropped for a lower frame rate.
                if t < start || (thin && t + frame / 4 < next) {
                    continue;
                }
                next = next.max(t - frame / 4) + frame;
                s.SetSampleTime(t - start)?;
                s.SetSampleDuration(frame)?;
                sink.WriteSample(vout, &s)?;
                wrote_video = true;
                progress(((t - start) as f64 / (end - start).max(1) as f64) as f32);
            } else if let Some(a) = aout {
                let dur = s.GetSampleDuration().unwrap_or(0);
                if t + dur <= start {
                    continue;
                }
                s.SetSampleTime((t - start).max(0))?;
                sink.WriteSample(a, &s)?;
            }
        }
    }
    if !wrote_video {
        return Err(fail("nothing in that part"));
    }
    // Several tracks added together (or an odd format), made up front and written after.
    if let (Some(a), None) = (aout, live) {
        let pcm =
            crate::clips::mix_down(&used, &|p| crate::clips::picked_streams(p, &job.places(p)), start, end - start)?;
        crate::clips::write_pcm(&sink, a, &pcm)?;
    }
    sink.Finalize()?;
    progress(1.0);
    Ok(h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_a_size_by_shrinking_only_as_far_as_needed() {
        // 30 s of 1440p60 into 10 MB: 720p at 60 fps.
        let p = plan(limit_bytes(10), 30.0, 2560, 1440, 60, true).unwrap();
        assert_eq!((p.w, p.h, p.fps), (1280, 720, 60));
        assert_eq!(p.audio_bps, 96_000);
        let total = (p.video_bps + p.audio_bps) as f64 * 30.0 / 8.0;
        assert!(total < 10_000_000.0 * AIM + 1.0, "{total}");
        // A minute into 10 MB is less smooth too.
        let p = plan(limit_bytes(10), 60.0, 2560, 1440, 60, true).unwrap();
        assert_eq!(p.fps, 30);
        // Lots of room: the clip's own size, no more bitrate than it needs.
        let p = plan(limit_bytes(500), 30.0, 1920, 1080, 60, true).unwrap();
        assert_eq!((p.w, p.h, p.fps), (1920, 1080, 60));
        assert_eq!(p.video_bps, plan(None, 30.0, 1920, 1080, 60, true).unwrap().video_bps);
        assert_eq!(p.audio_bps, 128_000);
        // An odd size comes out even.
        let p = plan(None, 10.0, 1921, 1081, 144, false).unwrap();
        assert_eq!((p.w, p.h, p.fps, p.audio_bps), (1920, 1080, 120, 0));
    }

    #[test]
    fn says_when_its_too_long() {
        let e = plan(limit_bytes(10), 1200.0, 1920, 1080, 60, true).unwrap_err();
        assert!(e.contains("10 MB") && e.contains("fits"), "{e}");
        assert_eq!(limit_bytes(0), None);
        assert_eq!(mb_text(9_400_000), "9.4 MB");
        assert_eq!(mb_text(25_000_000), "25 MB");
        assert_eq!(mb_text(1_500_000_000), "1.5 GB");
        assert_eq!(short_len(130.0), "2 min 10 s");
    }

    /// A made-up recording, brighter as it goes, written as the screen
    /// recorder writes one. None where Windows has no video encoder.
    unsafe fn recording(path: &Path, secs: f64) -> Option<()> {
        use crate::recorder::{sample, writer, FPS};
        let (w, h) = (320u32, 240u32);
        let (sink, video, sound) = writer(path, w, h, Some(48_000)).ok()?;
        sink.BeginWriting().ok()?;
        let frame = 10_000_000 / FPS as i64;
        for i in 0..(secs * FPS as f64) as i64 {
            let v = 30 + (i as f64 / FPS as f64 * 35.0) as u8;
            let px = [v, v, v, 255].repeat((w * h) as usize);
            sink.WriteSample(video, &sample(&px, i * frame, frame).ok()?).ok()?;
            if let Some(s) = sound {
                let quiet = vec![0u8; 48_000 / FPS as usize * 4];
                sink.WriteSample(s, &sample(&quiet, i * frame, frame).ok()?).ok()?;
            }
        }
        sink.Finalize().ok()
    }

    /// How bright the picture is at `secs` (its middle).
    fn bright(path: &Path, secs: f64) -> i32 {
        let (px, w, h) = crate::clips::frame_at(path, secs).expect("a frame");
        (px[(h / 2 * w + w / 2) as usize] & 0xFF) as i32
    }

    #[test]
    fn an_exact_part_starts_where_it_was_picked() {
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            if MFStartup(MF_VERSION, MFSTARTUP_FULL).is_err() {
                eprintln!("no Media Foundation here: not tested");
                return;
            }
        }
        let dir = std::env::temp_dir().join(format!("cascade-exact-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("recording.mp4");
        if unsafe { recording(&src, 6.0) }.is_none() {
            eprintln!("no video encoder here: not tested");
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        let part = |from: f64, to: f64, name: &str| {
            let job = Job {
                pieces: vec![(src.clone(), 0.0)],
                from,
                to,
                sound: vec![(0, 1.0)],
                by_piece: Vec::new(),
                limit: None,
                exact: true,
                audio_only: false,
                dst: dir.join(name),
            };
            run(&job, &|_| {}, &AtomicBool::new(false)).unwrap();
            job.dst
        };
        // From the middle: the frame picked is its first, and it's as long as was picked.
        let mid = part(2.4, 4.9, "middle.mp4");
        let (want, got) = (bright(&src, 2.4), bright(&mid, 0.0));
        assert!((want - got).abs() <= 6, "starts at brightness {got}, picked {want}");
        let len = crate::clips::duration(&mid).unwrap();
        assert!((len - 2.5).abs() < 0.2, "{len}");
        assert_eq!(crate::clips::sound_streams(&mid).len(), 1);
        // From the start: a copy, only shorter.
        assert!(!encodes_exact(&src, 0.0));
        let head = part(0.0, 3.0, "start.mp4");
        assert!((bright(&src, 0.0) - bright(&head, 0.0)).abs() <= 3);
        let len = crate::clips::duration(&head).unwrap();
        assert!((len - 3.0).abs() < 0.2, "{len}");
        println!("exact parts tested");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_small_picture_stays_its_size() {
        // 720p source with little room: never made bigger, smaller as needed.
        let p = plan(limit_bytes(10), 120.0, 1280, 720, 60, true).unwrap();
        assert!(p.h < 720 && p.w.is_multiple_of(2) && p.h.is_multiple_of(2), "{p:?}");
        let p = plan(limit_bytes(100), 20.0, 1280, 720, 60, true).unwrap();
        assert_eq!((p.w, p.h, p.fps), (1280, 720, 60));
    }
}
