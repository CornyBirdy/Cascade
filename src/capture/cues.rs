//! Sound cues for game clips (`clips_sounds`): a short sound when a clip is
//! saved, a recording starts or stops, a bookmark is added or something goes
//! wrong, so you know it worked without looking away from the game. The
//! tones are made here (no sound files to ship) and played with Windows'
//! PlaySound, on a thread of their own.

use super::Event;

/// 48 kHz, one channel, 16-bit.
const RATE: u32 = 48_000;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Cue {
    /// A clip or recording was saved: two bright notes going up.
    Saved,
    /// A recording started: two lower notes going up.
    RecordStart,
    /// A recording stopped: the same going down.
    RecordStop,
    /// A bookmark: one short high tick.
    Marked,
    /// Something went wrong: two low notes going down.
    Problem,
}

impl Cue {
    /// The cue for something game capture said, if it has one. Recording
    /// starting by itself (in the background) has none: it isn't something
    /// you did.
    pub fn of(e: &Event) -> Option<Cue> {
        match e {
            Event::Saved { .. } => Some(Cue::Saved),
            Event::Recording => Some(Cue::RecordStart),
            Event::Recorded { .. } => Some(Cue::RecordStop),
            Event::Marked => Some(Cue::Marked),
            Event::Problem(_) => Some(Cue::Problem),
            _ => None,
        }
    }

    /// Its notes: (pitch in Hz, length in seconds).
    fn notes(self) -> &'static [(f32, f32)] {
        match self {
            Cue::Saved => &[(784.0, 0.075), (1046.5, 0.12)],
            Cue::RecordStart => &[(440.0, 0.09), (659.3, 0.13)],
            Cue::RecordStop => &[(659.3, 0.09), (440.0, 0.13)],
            Cue::Marked => &[(1318.5, 0.06)],
            Cue::Problem => &[(311.1, 0.12), (233.1, 0.18)],
        }
    }
}

/// Plays the cue for `e` at `volume` (5 to 100), if it has one.
pub fn event(e: &Event, volume: u32) {
    if let Some(c) = Cue::of(e) {
        play(c, volume);
    }
}

/// Plays `cue` at `volume` (5 to 100), without waiting for it.
pub fn play(cue: Cue, volume: u32) {
    let wav = wav(&samples(cue, volume));
    crate::named("clips sound cue", move || unsafe {
        use windows::Win32::Media::Audio::{PlaySoundW, SND_MEMORY, SND_NODEFAULT, SND_SYNC};
        // Played to its end here, so the sound stays in memory while it plays.
        let _ =
            PlaySoundW(windows::core::PCWSTR(wav.as_ptr() as *const u16), None, SND_MEMORY | SND_NODEFAULT | SND_SYNC);
    });
}

/// The cue's samples: soft sine notes (a touch of the octave above, for a
/// rounder sound), each rising in a few ms and dying away, with a short gap.
fn samples(cue: Cue, volume: u32) -> Vec<i16> {
    // Loudness follows the ear more than the number (a curve, not a line).
    let amp = 0.55 * (volume.clamp(5, 100) as f32 / 100.0).powf(1.6);
    let gap = (0.018 * RATE as f32) as usize;
    let mut out = Vec::new();
    for &(hz, secs) in cue.notes() {
        let n = (secs * RATE as f32) as usize;
        let attack = (0.004 * RATE as f32) as usize;
        for i in 0..n {
            let t = i as f32 / RATE as f32;
            let env = if i < attack { i as f32 / attack as f32 } else { (-5.0 * t / secs).exp() };
            let w = std::f32::consts::TAU * hz * t;
            let v = (w.sin() + 0.25 * (2.0 * w).sin()) / 1.25;
            out.push((v * env * amp * 32767.0) as i16);
        }
        out.extend(std::iter::repeat_n(0, gap));
    }
    out
}

/// Samples as a whole .wav file (what PlaySound takes from memory).
fn wav(pcm: &[i16]) -> Vec<u8> {
    let data = (pcm.len() * 2) as u32;
    let mut w = Vec::with_capacity(44 + data as usize);
    w.extend_from_slice(b"RIFF");
    w.extend_from_slice(&(36 + data).to_le_bytes());
    w.extend_from_slice(b"WAVEfmt ");
    w.extend_from_slice(&16u32.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes()); // PCM
    w.extend_from_slice(&1u16.to_le_bytes()); // one channel
    w.extend_from_slice(&RATE.to_le_bytes());
    w.extend_from_slice(&(RATE * 2).to_le_bytes());
    w.extend_from_slice(&2u16.to_le_bytes());
    w.extend_from_slice(&16u16.to_le_bytes());
    w.extend_from_slice(b"data");
    w.extend_from_slice(&data.to_le_bytes());
    for s in pcm {
        w.extend_from_slice(&s.to_le_bytes());
    }
    // PlaySound reads it as WORDs: keep it a whole number of them.
    if w.len() % 2 == 1 {
        w.push(0);
    }
    w
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cues_are_short_and_never_clip() {
        for c in [Cue::Saved, Cue::RecordStart, Cue::RecordStop, Cue::Marked, Cue::Problem] {
            let s = samples(c, 100);
            assert!(s.len() < RATE as usize / 2, "{c:?} is too long");
            assert!(s.iter().all(|v| v.unsigned_abs() < 32000));
        }
        // Quieter is quieter.
        let peak = |v: u32| samples(Cue::Saved, v).iter().map(|s| s.unsigned_abs()).max().unwrap();
        assert!(peak(20) < peak(60) && peak(60) < peak(100));
    }

    #[test]
    fn wav_header_adds_up() {
        let w = wav(&[0, 1, -1]);
        assert_eq!(&w[0..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(w[4..8].try_into().unwrap()) as usize, w.len() - 8);
        assert_eq!(u32::from_le_bytes(w[40..44].try_into().unwrap()), 6);
    }

    #[test]
    fn what_has_a_cue() {
        assert_eq!(Cue::of(&Event::Marked), Some(Cue::Marked));
        assert_eq!(Cue::of(&Event::Started { codec: "hevc".into(), w: 1, h: 1, fps: 60 }), None);
    }
}
