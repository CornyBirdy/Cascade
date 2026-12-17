//! Every app's sound, each as a track of its own: Windows' per-process
//! loopback hears one app (and the processes it started) whatever output it
//! plays to. The game is always a track, the microphone is one when it's on,
//! and every other app playing sound gets one as it starts (up to the limit,
//! then they share "Other apps"). Kept as plain 48 kHz samples, so nothing is
//! encoded while you play: mixing and AAC happen when a clip is saved.

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::core::Interface;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};

use super::{now, Chunk, Shared, RATE, SECOND};
use crate::audio::{app_client, processes, Event};
use crate::capture::games::stem;
use crate::capture::settings::names;

enum Kind {
    /// An app's sound: 48 kHz stereo floats (as asked for). The event has
    /// to live as long as the client (this kind of client needs one set).
    App { client: IAudioClient, capture: IAudioCaptureClient, _ready: Event },
    /// The microphone, in whatever form it has.
    Mic(crate::recorder::Loopback),
}

struct Source {
    track: usize,
    kind: Kind,
}

/// What to call the app at `path`.
fn app_name(path: &str) -> String {
    crate::icons::exe_description(path).unwrap_or_else(|| {
        let file = path.rsplit(['\\', '/']).next().unwrap_or(path);
        file.trim_end_matches(".exe").trim_end_matches(".EXE").to_string()
    })
}

/// The top of `pid`'s own tree: up while the parent is the same program.
fn root(procs: &[(u32, u32, String)], mut pid: u32) -> u32 {
    let exe = |p: u32| procs.iter().find(|x| x.0 == p).map(|x| x.2.as_str());
    for _ in 0..16 {
        let Some(&(_, parent, ref name)) = procs.iter().find(|p| p.0 == pid) else { break };
        if parent == 0 || parent == pid || exe(parent) != Some(name.as_str()) {
            break;
        }
        pid = parent;
    }
    pid
}

/// Whether `pid` is the game or was started by it.
fn in_tree(procs: &[(u32, u32, String)], mut pid: u32, game: u32) -> bool {
    for _ in 0..16 {
        if pid == game {
            return true;
        }
        let Some(&(_, parent, _)) = procs.iter().find(|p| p.0 == pid) else { return false };
        if parent == 0 || parent == pid {
            return false;
        }
        pid = parent;
    }
    false
}

/// The processes playing through any output now (their audio sessions).
unsafe fn session_pids() -> Vec<u32> {
    let mut out = Vec::new();
    let Ok(e) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else { return out };
    let Ok(devices) = e.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) else { return out };
    for i in 0..devices.GetCount().unwrap_or(0) {
        let Ok(d) = devices.Item(i) else { continue };
        let Ok(m) = d.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { continue };
        let Ok(list) = m.GetSessionEnumerator() else { continue };
        for j in 0..list.GetCount().unwrap_or(0) {
            let Ok(s) = list.GetSession(j) else { continue };
            if s.GetState().is_ok_and(|st| st == AudioSessionStateExpired) {
                continue;
            }
            let Ok(s2) = s.cast::<IAudioSessionControl2>() else { continue };
            if s2.IsSystemSoundsSession().0 == 0 {
                continue; // S_OK means it is the system sounds
            }
            if let Ok(pid) = s2.GetProcessId() {
                if pid != 0 && !out.contains(&pid) {
                    out.push(pid);
                }
            }
        }
    }
    out
}

unsafe fn open_app(pid: u32) -> Option<Kind> {
    let (client, _fmt, ready) = app_client(pid).ok()?;
    let capture: IAudioCaptureClient = client.GetService().ok()?;
    client.Start().ok()?;
    Some(Kind::App { client, capture, _ready: ready })
}

pub fn run(shared: &Shared) {
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        listen(shared);
    }
}

unsafe fn listen(shared: &Shared) {
    let s = &shared.settings;
    let include = names(&s.include);
    let exclude = names(&s.exclude);
    let mut sources: Vec<Source> = Vec::new();
    // The game first, always.
    if shared.game_pid != 0 {
        let game_track = shared.add_track("Game");
        if let Some(k) = open_app(shared.game_pid) {
            sources.push(Source { track: game_track, kind: k });
        }
    } else if s.audio == "game_mic" {
        // The whole screen, with no one game: everything the PC plays, as one track.
        if let Some(lb) = crate::recorder::open_sound(false) {
            if lb.client.Start().is_ok() {
                sources.push(Source { track: shared.add_track("PC sound"), kind: Kind::Mic(lb) });
            }
        }
    }
    if s.mic {
        // The microphone picked in Clips' settings, or Windows' default one.
        if let Some(lb) = crate::recorder::open_device(true, &s.mic_device) {
            if lb.client.Start().is_ok() {
                sources.push(Source { track: shared.add_track("Microphone"), kind: Kind::Mic(lb) });
            }
        }
    }
    let others = s.audio != "game_mic";
    // Apps already listened to, by the top of their tree.
    let mut heard: HashMap<u32, ()> = HashMap::new();
    heard.insert(shared.game_pid, ());
    let mut last_scan = Instant::now() - Duration::from_secs(10);
    let own = std::env::current_exe().map(|p| stem(&p.to_string_lossy())).unwrap_or_default();

    while !shared.stop.load(Ordering::Acquire) {
        if others && last_scan.elapsed() > Duration::from_secs(2) {
            last_scan = Instant::now();
            let procs = processes();
            for pid in session_pids() {
                let top = root(&procs, pid);
                if heard.contains_key(&top) || in_tree(&procs, pid, shared.game_pid) || top == std::process::id() {
                    continue;
                }
                heard.insert(top, ());
                let Some(path) = crate::dock::process_path(top) else { continue };
                let (name, exe) = (app_name(&path), stem(&path));
                // Cascade itself (its sound cues for clips, its sounds) isn't an app to record.
                if exe == own {
                    continue;
                }
                let lname = name.to_ascii_lowercase();
                let listed = |l: &[String]| l.iter().any(|n| *n == exe || *n == lname);
                if listed(&exclude) || (s.audio == "picked" && !listed(&include)) {
                    continue;
                }
                if let Some(k) = open_app(top) {
                    sources.push(Source { track: shared.add_track(&name), kind: k });
                }
            }
        }
        std::thread::sleep(Duration::from_millis(10));
        for src in &sources {
            drain(shared, src);
        }
    }
    for src in &sources {
        let _ = match &src.kind {
            Kind::App { client, .. } => client.Stop(),
            Kind::Mic(lb) => lb.client.Stop(),
        };
    }
}

/// Moves what a source has captured into its track.
unsafe fn drain(shared: &Shared, src: &Source) {
    let capture = match &src.kind {
        Kind::App { capture, .. } => capture,
        Kind::Mic(lb) => &lb.capture,
    };
    loop {
        let Ok(n) = capture.GetNextPacketSize() else { return };
        if n == 0 {
            return;
        }
        let mut data: *mut u8 = std::ptr::null_mut();
        let (mut frames, mut flags, mut qpc_pos) = (0u32, 0u32, 0u64);
        if capture.GetBuffer(&mut data, &mut frames, &mut flags, None, Some(&mut qpc_pos)).is_err() {
            return;
        }
        let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
        let pcm: Vec<i16> = match &src.kind {
            Kind::App { .. } => {
                let f = std::slice::from_raw_parts(data as *const f32, frames as usize * 2);
                f.iter().map(|&x| if silent { 0 } else { (x.clamp(-1.0, 1.0) * 32767.0) as i16 }).collect()
            }
            Kind::Mic(lb) => {
                let bytes = crate::recorder::to_pcm16(lb, data, frames as usize, silent);
                let pcm: Vec<i16> = bytes.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b)).collect();
                resample(&pcm, lb.rate)
            }
        };
        let _ = capture.ReleaseBuffer(frames);
        let rate = match &src.kind {
            Kind::App { .. } => RATE,
            Kind::Mic(lb) => lb.rate,
        };
        // When it was heard, on the picture's clock.
        let time = if qpc_pos != 0 { qpc_pos as i64 } else { now() - frames as i64 * SECOND / rate as i64 };
        shared.push_sound(src.track, Chunk { time, pcm: Arc::from(pcm) });
    }
}

/// Stereo samples at `rate` as 48 kHz (straight lines between samples: fine for a voice).
pub fn resample(pcm: &[i16], rate: u32) -> Vec<i16> {
    if rate == RATE || rate == 0 {
        return pcm.to_vec();
    }
    let frames = pcm.len() / 2;
    let out_frames = (frames as u64 * RATE as u64 / rate as u64) as usize;
    let mut out = Vec::with_capacity(out_frames * 2);
    for i in 0..out_frames {
        let pos = i as f64 * rate as f64 / RATE as f64;
        let (a, t) = (pos as usize, pos.fract());
        let b = (a + 1).min(frames.saturating_sub(1));
        for c in 0..2 {
            let (x, y) = (pcm[a * 2 + c] as f64, pcm[b * 2 + c] as f64);
            out.push((x + (y - x) * t) as i16);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resamples_to_48k() {
        let one_sec: Vec<i16> = vec![100; 44_100 * 2];
        let out = resample(&one_sec, 44_100);
        assert_eq!(out.len(), 48_000 * 2);
        assert!(out.iter().all(|&s| s == 100));
    }

    #[test]
    fn walks_process_trees() {
        let procs = vec![(1, 0, "explorer.exe".into()), (10, 1, "chrome.exe".into()), (11, 10, "chrome.exe".into()), (20, 1, "game.exe".into()), (21, 20, "helper.exe".into())];
        assert_eq!(root(&procs, 11), 10);
        assert_eq!(root(&procs, 21), 21);
        assert!(in_tree(&procs, 21, 20));
        assert!(!in_tree(&procs, 11, 20));
    }
}
