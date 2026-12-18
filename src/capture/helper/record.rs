//! A recording started with the record key: written to an MP4 as it goes
//! (so it can run as long as the disk allows), until the key is pressed again
//! or the game ends. The picture is copied as the encoder made it, as for a
//! clip; the sound is mixed and AAC-encoded a second at a time.
//!
//! The file holds the mix first, then each app that was making sound when the
//! recording started as a track of its own (apps that start later are in the
//! mix only: an MP4's tracks are fixed when it's begun).
//!
//! `Writer` is the part that writes as it goes; the background timeline
//! (`timeline`) uses it too.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use windows::core::{Result, HSTRING};
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Media::MediaFoundation::*;

use super::clip::{audio_types, bytes_of, clip_path, lay_out, mix, side_file, video_type};
use super::{say, Chunk, Format, Packet, Shared, RATE, SECOND};
use crate::config;

/// How far behind now the sound is written (it arrives a little late).
pub(super) const SOUND_LAG: i64 = SECOND / 2;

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

/// The newest keyframe kept, and the picture's format, once there is one.
pub(super) fn newest_key(shared: &Shared, stop: &AtomicBool) -> Option<(Format, i64)> {
    for _ in 0..40 {
        {
            let v = shared.video.lock().unwrap_or_else(|e| e.into_inner());
            let key = v.packets.iter().rev().find(|p| p.key).map(|p| p.time);
            if let (Some(f), Some(t)) = (v.format.clone(), key) {
                return Some((f, t));
            }
        }
        if stop.load(Ordering::Acquire) || shared.stop.load(Ordering::Acquire) {
            return None;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    None
}

/// An MP4 written as the game plays: the picture as it comes, the sound a
/// second at a time. `streams` are its sound tracks: "Mix" first (every
/// track added together), then tracks by their place in `Shared::tracks`.
pub(super) struct Writer {
    sink: IMFSinkWriter,
    video: u32,
    audio: Vec<u32>,
    /// When it starts (a keyframe's time), on `now`'s clock.
    pub t0: i64,
    /// The newest packet's time written so far.
    pub written: i64,
    /// Where the picture written so far ends.
    pub end: i64,
    frames_done: usize,
}

impl Writer {
    pub fn open(path: &Path, format: &Format, t0: i64, streams: usize) -> Result<Writer> {
        unsafe {
            let mut attrs: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut attrs, 2)?;
            let attrs = attrs.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
            attrs.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
            let sink = MFCreateSinkWriterFromURL(&HSTRING::from(path.as_os_str()), None, &attrs)?;
            let vt = video_type(format)?;
            let video = sink.AddStream(&vt)?;
            sink.SetInputMediaType(video, &vt, None)?;
            let mut audio = Vec::new();
            for _ in 0..streams.max(1) {
                let (out, input) = audio_types()?;
                let i = sink.AddStream(&out)?;
                sink.SetInputMediaType(i, &input, None)?;
                audio.push(i);
            }
            sink.BeginWriting()?;
            Ok(Writer { sink, video, audio, t0, written: t0 - 1, end: t0, frames_done: 0 })
        }
    }

    /// Writes these packets (newer than `written`, in order).
    pub fn video(&mut self, packets: &[Packet]) -> Result<()> {
        for p in packets {
            if p.time <= self.written {
                continue;
            }
            unsafe {
                let s = crate::recorder::sample(&p.data, p.time - self.t0, p.dur)?;
                if p.key {
                    s.SetUINT32(&MFSampleExtension_CleanPoint, 1)?;
                }
                self.sink.WriteSample(self.video, &s)?;
            }
            self.written = p.time;
            self.end = self.end.max(p.time + p.dur);
        }
        Ok(())
    }

    /// Writes the sound up to `upto` (on `now`'s clock), a whole second at a
    /// time unless `all` (the end: whatever's left, to the picture's end).
    pub fn sound(&mut self, shared: &Shared, upto: i64, all: bool) -> Result<()> {
        let upto = upto.min(self.end);
        let upto_frames = ((upto - self.t0).max(0) as i128 * RATE as i128 / SECOND as i128) as usize;
        while self.frames_done < upto_frames {
            let to = (self.frames_done + RATE as usize).min(upto_frames);
            if to - self.frames_done < RATE as usize && !all {
                break; // wait for a whole second
            }
            let tracks = sound(shared, self.t0, self.frames_done, to);
            let mixed = mix(&tracks);
            let mixed = if mixed.is_empty() { vec![0i16; (to - self.frames_done) * 2] } else { mixed };
            let time = frame_time(0, self.frames_done);
            let dur = frame_time(0, to) - time;
            for (k, &i) in self.audio.iter().enumerate() {
                let silence;
                let pcm = match k {
                    0 => &mixed,
                    k => match tracks.get(k - 1) {
                        Some(t) => t,
                        None => {
                            silence = vec![0i16; (to - self.frames_done) * 2];
                            &silence
                        }
                    },
                };
                unsafe {
                    let s = crate::recorder::sample(&bytes_of(pcm), time, dur)?;
                    self.sink.WriteSample(i, &s)?;
                }
            }
            self.frames_done = to;
        }
        Ok(())
    }

    /// Closes the file; its length in seconds.
    pub fn finish(self) -> Result<f64> {
        unsafe {
            self.sink.Finalize()?;
        }
        Ok((self.end - self.t0) as f64 / SECOND as f64)
    }
}

/// The packets newer than `after`.
pub(super) fn fresh(shared: &Shared, after: i64) -> Vec<Packet> {
    let v = shared.video.lock().unwrap_or_else(|e| e.into_inner());
    v.packets.iter().filter(|p| p.time > after).cloned().collect()
}

fn write(shared: &Shared, stop: &AtomicBool) -> Result<(PathBuf, f32)> {
    // Start on the newest keyframe (at most a second before the key was pressed).
    let (format, t0) =
        newest_key(shared, stop).ok_or_else(|| windows::core::Error::new(E_FAIL, "nothing recorded yet"))?;
    // The tracks as they are now: the mix, then each (one alone is its own mix).
    let names: Vec<String> =
        shared.tracks.lock().map(|t| t.iter().map(|t| t.name.clone()).collect()).unwrap_or_default();
    let mut streams = vec!["Mix".to_string()];
    if names.len() > 1 {
        streams.extend(names.iter().cloned());
    }
    let path = clip_path(shared, "Recording");
    say("recording");
    let mut w = Writer::open(&path, &format, t0, streams.len())?;
    loop {
        let last = stop.load(Ordering::Acquire) || shared.stop.load(Ordering::Acquire);
        w.video(&fresh(shared, w.written))?;
        let upto = if last { w.end } else { shared.clock() - SOUND_LAG };
        w.sound(shared, upto, last)?;
        if last {
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    let (start, end) = (w.t0, w.end);
    let secs = w.finish()?;
    side_file(shared, &path, "recording", &format.codec, &streams, start, end);
    Ok((path, secs as f32))
}
