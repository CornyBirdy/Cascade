//! Sound cues: a short sound for what clips just did (a clip saved, a
//! recording started or stopped, a bookmark, a screenshot, a problem), so you know without
//! looking away from the game. The sounds are made here (a few sine tones,
//! nothing to install) and played by the process that shows the notch's
//! pop-up, which the capture helper leaves out of what it records, so a cue
//! never ends up in a clip.

use windows::Win32::Media::Audio::{PlaySoundW, SND_MEMORY, SND_NODEFAULT, SND_SYNC};
use windows::core::PCWSTR;

use super::Event;

/// What happened.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cue {
    /// A clip was saved.
    Saved,
    /// A recording started.
    RecordStart,
    /// A recording was stopped and saved.
    RecordStop,
    /// A bookmark was added.
    Marked,
    /// A screenshot was saved.
    Shot,
    /// Something went wrong.
    Problem,
}

/// The cue for what the helper said, if it has one: what you asked for and
/// what went wrong. Recording started by itself in the background doesn't.
pub fn of(e: &Event) -> Option<Cue> {
    match e {
        Event::Saved { .. } => Some(Cue::Saved),
        Event::Recording => Some(Cue::RecordStart),
        Event::Recorded { .. } => Some(Cue::RecordStop),
        Event::Marked => Some(Cue::Marked),
        Event::Shot { .. } => Some(Cue::Shot),
        // Cascade's own word on why a key did nothing sounds like a problem.
        Event::Problem(_) | Event::Notice(_) => Some(Cue::Problem),
        Event::Started { .. } | Event::Stopped(_) | Event::Back { .. } | Event::Other | Event::Listed => None,
    }
}

const RATE: u32 = 44_100;

/// The notes of a cue: (pitch in Hz, length in ms).
fn notes(c: Cue) -> &'static [(f32, u32)] {
    match c {
        Cue::Saved => &[(784.0, 80), (1175.0, 140)],
        Cue::RecordStart => &[(660.0, 70), (880.0, 110)],
        Cue::RecordStop => &[(880.0, 70), (660.0, 130)],
        Cue::Marked => &[(1047.0, 70)],
        // Two quick high clicks, like a shutter.
        Cue::Shot => &[(1568.0, 35), (2093.0, 55)],
        Cue::Problem => &[(330.0, 120), (247.0, 200)],
    }
}

/// A cue as a WAV file (16-bit mono) at `volume` (0 to 100).
pub fn wav(c: Cue, volume: u32) -> Vec<u8> {
    let loud = (volume.min(100) as f32 / 100.0).powi(2) * 0.6;
    let mut pcm: Vec<i16> = Vec::new();
    for &(hz, ms) in notes(c) {
        let n = (RATE as u64 * ms as u64 / 1000) as usize;
        let fade = (RATE as usize / 200).min(n / 2).max(1); // 5 ms in, and a longer tail out
        for i in 0..n {
            let t = i as f32 / RATE as f32;
            let tail = (n - i) as f32 / (n as f32 * 0.6);
            let env = (i as f32 / fade as f32).min(1.0) * tail.min(1.0);
            let s = (std::f32::consts::TAU * hz * t).sin() + 0.25 * (std::f32::consts::TAU * hz * 2.0 * t).sin();
            pcm.push((s * env * loud * 26_000.0).clamp(-32768.0, 32767.0) as i16);
        }
    }
    let len = pcm.len() as u32 * 2;
    let mut out = Vec::with_capacity(44 + len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&RATE.to_le_bytes());
    out.extend_from_slice(&(RATE * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&len.to_le_bytes());
    for s in pcm {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

/// Plays a cue (on its own thread, so nothing waits for it). Volume 0 plays nothing.
pub fn play(c: Cue, volume: u32) {
    if volume == 0 {
        return;
    }
    let data = wav(c, volume);
    crate::named("clip cue", move || unsafe {
        let _ = PlaySoundW(PCWSTR(data.as_ptr() as *const u16), None, SND_MEMORY | SND_NODEFAULT | SND_SYNC);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cues_are_wav_files_that_scale_with_volume() {
        for c in [Cue::Saved, Cue::RecordStart, Cue::RecordStop, Cue::Marked, Cue::Shot, Cue::Problem] {
            let w = wav(c, 60);
            assert_eq!(&w[..4], b"RIFF");
            assert_eq!(&w[8..12], b"WAVE");
            let len = u32::from_le_bytes(w[40..44].try_into().unwrap()) as usize;
            assert_eq!(w.len(), 44 + len);
            // Under a second each.
            assert!(len / 2 < RATE as usize);
        }
        let peak = |v| {
            wav(Cue::Saved, v)[44..]
                .chunks_exact(2)
                .map(|b| i16::from_le_bytes([b[0], b[1]]).unsigned_abs())
                .max()
                .unwrap()
        };
        assert!(peak(100) > peak(50) && peak(50) > peak(10));
        assert_eq!(peak(0), 0);
    }

    #[test]
    fn only_what_you_did_and_problems_have_cues() {
        assert_eq!(of(&Event::Marked), Some(Cue::Marked));
        assert_eq!(of(&Event::Problem("x".into())), Some(Cue::Problem));
        assert_eq!(of(&Event::Started { codec: "h264".into(), w: 1, h: 1, fps: 1 }), None);
    }
}
