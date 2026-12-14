//! A recording started with the record key: written to an MP4 as it goes
//! (so it can run as long as the disk allows), until the key is pressed again
//! or the game ends. The picture is copied as the encoder made it, as for a
//! clip; the sound is mixed and AAC-encoded a second at a time.
//!
//! The file holds the mix first, then each app that was making sound when the
//! recording started as a track of its own (apps that start later are in the
//! mix only: an MP4's tracks are fixed when it's begun).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use windows::core::{Result, HSTRING};
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Media::MediaFoundation::*;

use super::clip::{audio_types, bytes_of, clip_path, lay_out, mix, side_file, video_type};
use super::{now, say, Chunk, Shared, RATE, SECOND};
use crate::config;

/// How far behind now the sound is written (it arrives a little late).
const SOUND_LAG: i64 = SECOND / 2;

pub fn run(shared: &Shared, stop: &AtomicBool) {
    match write(shared, stop) {
        Ok((path, secs)) => {
            config::log(&format!("capture: recording saved {}", path.display()));
            say(&format!("recorded {secs:.0} {}", path.display()));
        }
        Err(e) => {
            config::log(&format!("capture: recording failed ({e})"));
            say(&format!("error The recording couldn't be saved ({})", e.message()));
        }
    }
}

/// The frame number `f` (at `RATE`) as a time after `t0`.
fn frame_time(t0: i64, f: usize) -> i64 {
    t0 + (f as i128 * SECOND as i128 / RATE as i128) as i64
}

/// Each track's sound for frames `from..to` after `t0` (only the chunks near it are looked at).
fn sound(shared: &Shared, t0: i64, from: usize, to: usize) -> Vec<Vec<i16>> {
    let (a, b) = (frame_time(t0, from), frame_time(t0, to));
    let tracks = shared.tracks.lock().unwrap_or_else(|e| e.into_inner());
    tracks
        .iter()
        .map(|t| {
            let near: Vec<Chunk> = t
                .chunks
                .iter()
                .filter(|c| {
                    let end = c.time + (c.pcm.len() / 2) as i64 * SECOND / RATE as i64;
                    end >= a && c.time < b
                })
                .cloned()
                .collect();
            lay_out(&near, a, to - from)
        })
        .collect()
}

fn write(shared: &Shared, stop: &AtomicBool) -> Result<(PathBuf, f32)> {
    let nothing = || windows::core::Error::new(E_FAIL, "nothing recorded yet");
    // Start on the newest keyframe (at most a second before the key was pressed).
    let mut waited = 0;
    let (format, t0) = loop {
        {
            let v = shared.video.lock().unwrap_or_else(|e| e.into_inner());
            let key = v.packets.iter().rev().find(|p| p.key).map(|p| p.time);
            if let (Some(f), Some(t)) = (v.format.clone(), key) {
                break (f, t);
            }
        }
        waited += 1;
        if waited > 40 || stop.load(Ordering::Acquire) || shared.stop.load(Ordering::Acquire) {
            return Err(nothing());
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    // The tracks as they are now: the mix, then each (one alone is its own mix).
    let names: Vec<String> =
        shared.tracks.lock().map(|t| t.iter().map(|t| t.name.clone()).collect()).unwrap_or_default();
    let mut streams = vec!["Mix".to_string()];
    if names.len() > 1 {
        streams.extend(names.iter().cloned());
    }
    let path = clip_path(shared, "Recording");
    say("recording");
    let (sink, video, audio) = unsafe {
        let mut attrs: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attrs, 2)?;
        let attrs = attrs.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
        attrs.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
        let sink = MFCreateSinkWriterFromURL(&HSTRING::from(path.as_os_str()), None, &attrs)?;
        let vt = video_type(&format)?;
        let video = sink.AddStream(&vt)?;
        sink.SetInputMediaType(video, &vt, None)?;
        let mut audio = Vec::new();
        for _ in &streams {
            let (out, input) = audio_types()?;
            let i = sink.AddStream(&out)?;
            sink.SetInputMediaType(i, &input, None)?;
            audio.push(i);
        }
        sink.BeginWriting()?;
        (sink, video, audio)
    };

    let mut written: i64 = t0 - 1; // the newest packet's time written so far
    let mut end = t0;
    let mut frames_done = 0usize;
    loop {
        let last = stop.load(Ordering::Acquire) || shared.stop.load(Ordering::Acquire);
        // The picture: every packet newer than the last one written.
        let fresh: Vec<_> = {
            let v = shared.video.lock().unwrap_or_else(|e| e.into_inner());
            v.packets.iter().filter(|p| p.time > written).cloned().collect()
        };
        for p in &fresh {
            unsafe {
                let s = crate::recorder::sample(&p.data, p.time - t0, p.dur)?;
                if p.key {
                    s.SetUINT32(&MFSampleExtension_CleanPoint, 1)?;
                }
                sink.WriteSample(video, &s)?;
            }
            written = p.time;
            end = end.max(p.time + p.dur);
        }
        // The sound, a second at a time, up to a moment ago (all of it at the end).
        let upto = if last { end } else { (now() - SOUND_LAG).min(end) };
        let upto_frames = ((upto - t0).max(0) as i128 * RATE as i128 / SECOND as i128) as usize;
        while frames_done < upto_frames {
            let to = (frames_done + RATE as usize).min(upto_frames);
            if to - frames_done < RATE as usize && !last {
                break; // wait for a whole second
            }
            let tracks = sound(shared, t0, frames_done, to);
            let mixed = mix(&tracks);
            let mixed = if mixed.is_empty() { vec![0i16; (to - frames_done) * 2] } else { mixed };
            let time = frame_time(0, frames_done);
            let dur = frame_time(0, to) - time;
            for (k, &i) in audio.iter().enumerate() {
                let pcm = if k == 0 { &mixed } else { &tracks[k - 1] };
                unsafe {
                    let s = crate::recorder::sample(&bytes_of(pcm), time, dur)?;
                    sink.WriteSample(i, &s)?;
                }
            }
            frames_done = to;
        }
        if last {
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    unsafe {
        sink.Finalize()?;
    }
    let secs = (end - t0) as f32 / SECOND as f32;
    side_file(shared, &path, "recording", &format.codec, &streams, t0, end);
    Ok((path, secs))
}
