//! The printer's camera on the dashboard: the printer streams H.264 over
//! RTSP, which a phone's browser can't show, so FFmpeg turns it into small
//! JPEGs (540 lines, 8 a second) served as an MJPEG stream (`GET
//! /printer/cam`), which an `<img>` shows as it comes.
//!
//! FFmpeg only runs while a page is watching, and stops a few seconds after
//! the last one goes. It's the copy Cascade's Tools fetched
//! (`%LOCALAPPDATA%\Cascade\Tools\ffmpeg`), one on the PATH, or one named in
//! the options; this package downloads none.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// The latest picture, and who's watching.
#[derive(Default)]
pub struct Camera {
    /// Its number (counts up) and JPEG.
    frame: Mutex<(u64, Option<Arc<Vec<u8>>>)>,
    fresh: Condvar,
    viewers: AtomicUsize,
    /// What's run: the stream's address and FFmpeg (None: not set up).
    source: Mutex<Option<(String, PathBuf)>>,
    /// Why there's no picture, in words.
    pub problem: Mutex<Option<String>>,
    running: Mutex<bool>,
}

/// An FFmpeg to run: `given`, Cascade's own, or one on the PATH.
pub fn find_ffmpeg(given: &str) -> Option<PathBuf> {
    let given = given.trim().trim_matches('"');
    if !given.is_empty() {
        return Some(PathBuf::from(given)).filter(|p| p.is_file());
    }
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?;
    find_in(&local.join("Cascade").join("Tools").join("ffmpeg"), 4).or_else(|| {
        std::env::var_os("PATH")
            .and_then(|path| std::env::split_paths(&path).map(|d| d.join("ffmpeg.exe")).find(|p| p.is_file()))
    })
}

fn find_in(dir: &Path, depth: u32) -> Option<PathBuf> {
    let mut subdirs = Vec::new();
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        let p = e.path();
        if p.is_dir() {
            subdirs.push(p);
        } else if p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("ffmpeg.exe")) {
            return Some(p);
        }
    }
    if depth == 0 {
        return None;
    }
    subdirs.into_iter().find_map(|d| find_in(&d, depth - 1))
}

/// Splits whole JPEGs off the front of `buf` (each from its FFD8 start to
/// its FFD9 end: inside a JPEG's data an FF byte is always followed by 00).
pub fn take_jpegs(buf: &mut Vec<u8>) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let Some(start) = buf.windows(2).position(|w| w == [0xFF, 0xD8]) else {
            buf.clear();
            break;
        };
        let Some(end) = buf[start + 2..].windows(2).position(|w| w == [0xFF, 0xD9]).map(|e| start + 2 + e + 2) else {
            buf.drain(..start);
            break;
        };
        out.push(buf[start..end].to_vec());
        buf.drain(..end);
    }
    out
}

fn no_window(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd
}

impl Camera {
    /// The stream to show, and the FFmpeg for it (None: no camera).
    pub fn set_source(self: &Arc<Self>, source: Option<(String, PathBuf)>) {
        *self.source.lock().unwrap() = source;
    }

    /// Whether there's one to show.
    pub fn ready(&self) -> bool {
        self.source.lock().unwrap().is_some()
    }

    /// FFmpeg, while anyone watches (a thread; it ends a few seconds after
    /// the last viewer, or when the source goes).
    fn ensure_running(self: &Arc<Self>) {
        let mut running = self.running.lock().unwrap();
        if *running {
            return;
        }
        *running = true;
        let me = self.clone();
        std::thread::spawn(move || {
            let mut fails = 0u32;
            let mut idle_since: Option<Instant> = None;
            loop {
                let source = me.source.lock().unwrap().clone();
                let watching = me.viewers.load(Ordering::Acquire) > 0;
                if watching {
                    idle_since = None;
                }
                let idle = idle_since.get_or_insert_with(Instant::now);
                if source.is_none() || (!watching && idle.elapsed() > Duration::from_secs(5)) {
                    break;
                }
                let Some((url, ffmpeg)) = source.filter(|_| watching) else {
                    std::thread::sleep(Duration::from_millis(500));
                    continue;
                };
                let started = Instant::now();
                let why = me.stream(&url, &ffmpeg);
                if started.elapsed() > Duration::from_secs(30) {
                    fails = 0;
                }
                fails += 1;
                kit::log(&format!("camera: {why}"));
                *me.problem.lock().unwrap() = Some(why);
                me.fresh.notify_all();
                std::thread::sleep(Duration::from_secs((2u64 << fails.min(4)).min(30)));
            }
            *me.running.lock().unwrap() = false;
        });
    }

    /// Runs FFmpeg on the stream until it ends or nobody's watching; why it stopped.
    fn stream(&self, url: &str, ffmpeg: &Path) -> String {
        let child = no_window(
            Command::new(ffmpeg)
                .args(["-hide_banner", "-loglevel", "error", "-fflags", "nobuffer", "-flags", "low_delay"])
                .args(["-rtsp_transport", "tcp", "-i", url, "-an", "-vf", "scale=-2:540", "-r", "8", "-q:v", "7"])
                .args(["-f", "mjpeg", "pipe:1"]),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
        let mut child = match child {
            Ok(c) => c,
            Err(e) => return format!("Couldn't run FFmpeg ({e})"),
        };
        let mut out = child.stdout.take().unwrap();
        let mut err = child.stderr.take().unwrap();
        let said = Arc::new(Mutex::new(String::new()));
        let said2 = said.clone();
        std::thread::spawn(move || {
            let mut s = String::new();
            let _ = err.read_to_string(&mut s);
            *said2.lock().unwrap() = s;
        });
        let mut buf = Vec::new();
        let mut chunk = vec![0u8; 64 * 1024];
        let mut got_one = false;
        let why = loop {
            if self.viewers.load(Ordering::Acquire) == 0 {
                break "Nobody's watching".to_string();
            }
            match out.read(&mut chunk) {
                Ok(0) | Err(_) => {
                    let _ = child.wait();
                    std::thread::sleep(Duration::from_millis(100));
                    let s = said.lock().unwrap().clone();
                    break explain(&s, got_one);
                }
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    if buf.len() > 8 << 20 {
                        buf.clear();
                    }
                    for jpeg in take_jpegs(&mut buf) {
                        if !got_one {
                            got_one = true;
                            *self.problem.lock().unwrap() = None;
                        }
                        let mut f = self.frame.lock().unwrap();
                        f.0 += 1;
                        f.1 = Some(Arc::new(jpeg));
                        self.fresh.notify_all();
                    }
                }
            }
        };
        let _ = child.kill();
        let _ = child.wait();
        why
    }

    /// Serves the stream to one page until it goes (or the camera stops).
    pub fn serve(self: &Arc<Self>, mut s: TcpStream) -> std::io::Result<()> {
        if !self.ready() {
            let msg = b"No camera";
            write!(s, "HTTP/1.1 404 Not Found\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", msg.len())?;
            return s.write_all(msg);
        }
        s.write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: multipart/x-mixed-replace; boundary=frame\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        )?;
        let _ = s.set_nodelay(true);
        let _ = s.set_write_timeout(Some(Duration::from_secs(10)));
        self.viewers.fetch_add(1, Ordering::AcqRel);
        self.ensure_running();
        let r = (|| {
            let mut seen = 0u64;
            loop {
                let jpeg = {
                    let mut f = self.frame.lock().unwrap();
                    while f.0 == seen {
                        let (g, t) = self.fresh.wait_timeout(f, Duration::from_secs(15)).unwrap();
                        f = g;
                        if t.timed_out() && f.0 == seen {
                            // A part with no picture keeps the connection
                            // honest: a page that went away fails the write.
                            break;
                        }
                    }
                    seen = f.0;
                    f.1.clone()
                };
                match jpeg {
                    Some(j) => {
                        write!(s, "--frame\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\n", j.len())?;
                        s.write_all(&j)?;
                        s.write_all(b"\r\n")?;
                    }
                    None => s.write_all(b"\r\n")?,
                }
                s.flush()?;
                if !self.ready() {
                    return Ok(());
                }
            }
        })();
        self.viewers.fetch_sub(1, Ordering::AcqRel);
        r
    }
}

/// FFmpeg's complaint, as the tile says it.
pub fn explain(said: &str, got_one: bool) -> String {
    let s = said.to_ascii_lowercase();
    if s.contains("401") || s.contains("unauthorized") {
        "The camera turned the access code down".into()
    } else if s.contains("connection refused") || s.contains("timed out") || s.contains("no route") {
        "The camera didn't answer: turn on LAN only liveview on the printer".into()
    } else if got_one {
        "The camera stopped".into()
    } else {
        let last = said.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("FFmpeg stopped");
        format!("No picture ({})", last.trim().chars().take(80).collect::<String>())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_jpegs() {
        let mut buf = vec![0x00, 0xFF, 0xD8, 1, 0xFF, 0x00, 2, 0xFF, 0xD9, 0xFF, 0xD8, 3];
        let got = take_jpegs(&mut buf);
        assert_eq!(got, vec![vec![0xFF, 0xD8, 1, 0xFF, 0x00, 2, 0xFF, 0xD9]]);
        assert_eq!(buf, vec![0xFF, 0xD8, 3]);
        buf.extend_from_slice(&[0xFF, 0xD9]);
        assert_eq!(take_jpegs(&mut buf).len(), 1);
        assert!(buf.is_empty());
    }

    #[test]
    fn says_why() {
        assert!(explain("method DESCRIBE failed: 401 Unauthorized", false).contains("access code"));
        assert!(explain("Connection to tcp://1.2.3.4:322 failed: Connection refused", false).contains("liveview"));
    }
}
