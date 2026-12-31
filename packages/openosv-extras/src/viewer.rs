//! OpenOSV Viewer: double-click an .OSV, get a draggable 360 view.
//! The page (index.html, stitch.js) stitches both lenses live from what's
//! served here on localhost. Clips it can't play that way are rendered first
//! through OpenOSV's osvtool, which also makes the exports.

use std::collections::hash_map::DefaultHasher;
use std::fs::{self, File};
use std::hash::{Hash, Hasher};
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use crate::link;

pub mod app;
mod osv;

const INDEX_HTML: &str = include_str!("viewer/index.html");
const STITCH_JS: &str = include_str!("viewer/stitch.js");

#[derive(Default, Clone)]
struct Status {
    phase: String, // starting | still | video | done | error
    still: bool,
    video: bool,
    message: String,
    log: String,
    tail: Vec<String>,
    head: bool,
}

struct State {
    clip: PathBuf,
    cache: PathBuf,
    cli_dir: Option<PathBuf>,
    ffmpeg: Option<PathBuf>,
    cover: Option<Vec<u8>>,
    status: Mutex<Status>,
    last_ping: Mutex<Option<Instant>>,
    started: Instant,
    child: Mutex<Option<Child>>,
    live: Option<LiveClip>,
    calib: Mutex<CalibState>,
    audio_ready: std::sync::atomic::AtomicBool,
    attitude: Mutex<Option<Vec<u8>>>,
    export: Arc<Mutex<Option<ExportJob>>>,
    fallback_started: std::sync::atomic::AtomicBool,
}

struct ExportJob {
    child: Child,
    out: PathBuf,
    log: PathBuf,
}

struct LiveClip {
    osv: osv::Osv,
    slave: usize,
    master: usize,
    audio: Option<usize>,
    meta: Option<usize>, // djmd metadata track (per-frame attitude, calibration in sample 0)
}

#[derive(Default)]
struct CalibState {
    value: Option<serde_json::Value>,
    error: Option<String>,
    done: bool,
    rev: u32,
    source: &'static str,
}

fn exe_name(base: &str) -> String {
    if cfg!(windows) {
        format!("{base}.exe")
    } else {
        base.to_string()
    }
}

fn no_window(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        cmd.creation_flags(0x0800_0000);
    }
    cmd
}

pub fn local_appdata() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
}

/// Find the folder holding osvtool / osvgui.
fn find_cli_dir() -> Option<PathBuf> {
    let tool = exe_name("osvtool");
    let mut cands: Vec<PathBuf> = Vec::new();
    if let Some(d) = std::env::var_os("OPENOSV_DIR") {
        let d = PathBuf::from(d);
        cands.push(d.join("cli"));
        cands.push(d);
    }
    if let Some(la) = local_appdata() {
        let programs = la.join("Programs");
        cands.push(programs.join("OpenOSV").join("cli"));
        if let Ok(rd) = fs::read_dir(&programs) {
            for e in rd.flatten() {
                let n = e.file_name().to_string_lossy().to_lowercase();
                if n.starts_with("openosv") && n != "openosv-extras" {
                    cands.push(e.path().join("cli"));
                    cands.push(e.path());
                }
            }
        }
    }
    cands.push(PathBuf::from(r"C:\OpenOSV\cli"));
    cands.into_iter().find(|c| c.join(&tool).is_file())
}

fn log_path() -> PathBuf {
    local_appdata().unwrap_or_else(std::env::temp_dir).join("OpenOSV").join("viewer.log")
}

fn log(msg: &str) {
    use std::io::Write;
    let p = log_path();
    if let Some(d) = p.parent() {
        let _ = fs::create_dir_all(d);
    }
    // keep the log small
    if fs::metadata(&p).map(|m| m.len() > 512 * 1024).unwrap_or(false) {
        let _ = fs::remove_file(&p);
    }
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&p) {
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let _ = writeln!(f, "[{secs}] {msg}");
    }
}

/// Expand %VAR% references (Windows registry PATH values use them).
#[allow(dead_code)]
fn expand_vars(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('%') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        match after.find('%') {
            Some(j) => {
                let name = &after[..j];
                match std::env::var(name) {
                    Ok(v) => out.push_str(&v),
                    Err(_) => {
                        out.push('%');
                        out.push_str(name);
                        out.push('%');
                    }
                }
                rest = &after[j + 1..];
            }
            None => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// The user + machine PATH as stored in the registry. A program started from Explorer
/// can have an older PATH than this if Explorer started before something was installed.
#[cfg(windows)]
fn registry_path_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for key in [r"HKCU\Environment", r"HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Environment"] {
        let mut c = Command::new("reg.exe");
        c.args(["query", key, "/v", "Path"]);
        no_window(&mut c);
        if let Ok(out) = c.output() {
            let text = String::from_utf8_lossy(&out.stdout).to_string();
            for line in text.lines() {
                if let Some(idx) =
                    line.find("REG_EXPAND_SZ").map(|i| (i, 13)).or_else(|| line.find("REG_SZ").map(|i| (i, 6)))
                {
                    let val = line[idx.0 + idx.1..].trim();
                    for part in expand_vars(val).split(';') {
                        if !part.trim().is_empty() {
                            dirs.push(PathBuf::from(part.trim()));
                        }
                    }
                }
            }
        }
    }
    dirs
}
#[cfg(not(windows))]
fn registry_path_dirs() -> Vec<PathBuf> {
    Vec::new()
}

/// Look for ffmpeg.exe under `root`, at most `depth` folders down.
fn scan_for(root: &Path, name: &str, depth: u32) -> Option<PathBuf> {
    let direct = root.join(name);
    if direct.is_file() {
        return Some(direct);
    }
    if depth == 0 {
        return None;
    }
    let rd = fs::read_dir(root).ok()?;
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            if let Some(f) = scan_for(&p, name, depth - 1) {
                return Some(f);
            }
        }
    }
    None
}

fn find_ffmpeg() -> Option<PathBuf> {
    let name = exe_name("ffmpeg");
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    dirs.extend(registry_path_dirs());
    for d in &dirs {
        let p = d.join(&name);
        if p.is_file() {
            return Some(p);
        }
    }
    let mut roots: Vec<(PathBuf, u32)> = Vec::new();
    // Cascade's own, from Start's Tools.
    if let Some(la) = local_appdata() {
        roots.push((la.join("Cascade").join("Tools").join("ffmpeg"), 4));
        roots.push((la.join("Microsoft").join("WinGet").join("Links"), 0));
        roots.push((la.join("Microsoft").join("WinGet").join("Packages"), 5));
    }
    if let Some(h) = std::env::var_os("USERPROFILE") {
        let h = PathBuf::from(h);
        roots.push((h.join("ffmpeg"), 3));
        roots.push((h.join("scoop").join("shims"), 0));
    }
    for r in [r"C:\ffmpeg", r"C:\ProgramData\chocolatey\bin", r"C:\Program Files\ffmpeg", r"C:\Tools\ffmpeg"] {
        roots.push((PathBuf::from(r), 3));
    }
    for (r, d) in roots {
        if let Some(f) = scan_for(&r, &name, d) {
            return Some(f);
        }
    }
    None
}

/// PATH with `dir` first, for child processes.
fn path_with(dir: &Path) -> std::ffi::OsString {
    let mut parts = vec![dir.to_path_buf()];
    if let Some(p) = std::env::var_os("PATH") {
        parts.extend(std::env::split_paths(&p));
    }
    std::env::join_paths(parts).unwrap_or_default()
}

fn cache_dir_for(clip: &Path) -> PathBuf {
    let mut h = DefaultHasher::new();
    clip.to_string_lossy().to_lowercase().hash(&mut h);
    if let Ok(m) = fs::metadata(clip) {
        m.len().hash(&mut h);
        if let Ok(t) = m.modified() {
            t.hash(&mut h);
        }
    }
    let base = local_appdata().unwrap_or_else(std::env::temp_dir).join("OpenOSV").join("viewer-cache");
    base.join(format!("{:016x}", h.finish()))
}

fn set_status(st: &State, f: impl FnOnce(&mut Status)) {
    let mut s = st.status.lock().unwrap();
    f(&mut s);
}

/// Run osvtool with args, streaming its output into the status log. Returns success.
fn run_osvtool(st: &Arc<State>, args: &[String]) -> (bool, Vec<String>) {
    let Some(dir) = &st.cli_dir else { return (false, vec![]) };
    let mut cmd = Command::new(dir.join(exe_name("osvtool")));
    cmd.args(args).current_dir(dir).stdout(Stdio::piped()).stderr(Stdio::piped());
    if let Some(f) = &st.ffmpeg {
        if let Some(d) = f.parent() {
            cmd.env("PATH", path_with(d));
        }
    }
    no_window(&mut cmd);
    log(&format!("run: osvtool {}", args.join(" ")));
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            log(&format!("spawn failed: {e}"));
            set_status(st, |s| {
                s.phase = "error".into();
                s.message = format!("Could not start osvtool: {e}");
            });
            return (false, vec![]);
        }
    };
    let out = child.stdout.take();
    let err = child.stderr.take();
    *st.child.lock().unwrap() = Some(child);
    let mut handles = Vec::new();
    for stream in [out.map(|o| Box::new(o) as Box<dyn Read + Send>), err.map(|e| Box::new(e) as Box<dyn Read + Send>)]
        .into_iter()
        .flatten()
    {
        let st2 = st.clone();
        handles.push(thread::spawn(move || {
            // osvtool may redraw progress with \r; split on both.
            let mut r = BufReader::new(stream);
            let mut buf = Vec::new();
            let mut one = [0u8; 1];
            loop {
                match r.read(&mut one) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if one[0] == b'\n' || one[0] == b'\r' {
                            if !buf.is_empty() {
                                let line = String::from_utf8_lossy(&buf).trim().to_string();
                                if !line.is_empty() {
                                    log(&format!("osvtool: {line}"));
                                    set_status(&st2, |s| {
                                        s.log = line.chars().take(200).collect();
                                        s.tail.push(s.log.clone());
                                        if s.tail.len() > 8 {
                                            s.tail.remove(0);
                                        }
                                    });
                                }
                                buf.clear();
                            }
                        } else if buf.len() < 4096 {
                            buf.push(one[0]);
                        }
                    }
                }
            }
        }));
    }
    // Poll for exit without holding the lock while waiting.
    let mut code = None;
    let ok = loop {
        let done = {
            let mut g = st.child.lock().unwrap();
            match g.as_mut() {
                Some(c) => match c.try_wait() {
                    Ok(Some(status)) => {
                        code = status.code();
                        Some(status.success())
                    }
                    Ok(None) => None,
                    Err(_) => Some(false),
                },
                None => Some(false),
            }
        };
        match done {
            Some(v) => break v,
            None => thread::sleep(Duration::from_millis(150)),
        }
    };
    *st.child.lock().unwrap() = None;
    for h in handles {
        let _ = h.join();
    }
    log(&format!("exit: {:?} ok={}", code, ok));
    let tail = {
        let mut g = st.status.lock().unwrap();
        std::mem::take(&mut g.tail)
    };
    (ok, tail)
}

fn render_pipeline(st: Arc<State>) {
    let _ = fs::create_dir_all(&st.cache);
    let clip = st.clip.to_string_lossy().to_string();
    let ffmpeg = st.ffmpeg.clone();
    log(&format!("clip: {}  cli: {:?}  ffmpeg: {:?}", clip, st.cli_dir, ffmpeg));
    let still = st.cache.join("still.png");
    let video = st.cache.join("preview.mp4");

    if st.cli_dir.is_none() {
        set_status(&st, |s| {
            s.phase = "error".into();
            s.message =
                "Couldn't find OpenOSV (osvtool). Expected it under %LOCALAPPDATA%\\Programs\\OpenOSV\\cli.".into();
        });
        return;
    }
    if still.is_file() {
        set_status(&st, |s| s.still = true);
    }
    if video.is_file() {
        set_status(&st, |s| {
            s.still = true;
            s.video = true;
            s.phase = "done".into();
        });
        return;
    }

    if !still.is_file() {
        set_status(&st, |s| {
            s.phase = "still".into();
            s.message = "Stitching the first frame…".into();
        });
        let tmp = st.cache.join("still.tmp.png");
        let _ = fs::remove_file(&tmp);
        let base: Vec<String> = [
            "render",
            &clip,
            "--mode",
            "equirect",
            "--frame",
            "0",
            "--size",
            "3840x1920",
            "--color",
            "709",
            "--look",
            "dji",
            "--stab",
            "off",
            "--out",
            &tmp.to_string_lossy(),
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let fast: Vec<String> =
            base.iter().cloned().chain(["--purpose", "interactive"].iter().map(|s| s.to_string())).collect();
        let (mut ok, mut tail) = run_osvtool(&st, &fast);
        if !ok {
            log("fast still failed, retrying with defaults");
            let r = run_osvtool(&st, &base);
            ok = r.0;
            tail = r.1;
        }
        // Be forgiving if osvtool numbers the file (e.g. still.tmp00000.png).
        let produced = if tmp.is_file() {
            Some(tmp.clone())
        } else {
            fs::read_dir(&st.cache).ok().and_then(|rd| {
                rd.flatten().map(|e| e.path()).find(|p| {
                    let n = p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
                    n.starts_with("still.tmp") && n.ends_with(".png")
                })
            })
        };
        match (ok, produced) {
            (true, Some(p)) => {
                let _ = fs::rename(p, &still);
                set_status(&st, |s| s.still = true);
            }
            _ => {
                if st.status.lock().unwrap().phase != "error" {
                    let detail = tail.join(" | ");
                    set_status(&st, |s| {
                        s.phase = "error".into();
                        s.message = format!("Rendering the first frame failed. {detail}\n(Details: %LOCALAPPDATA%\\OpenOSV\\viewer.log)");
                    });
                }
                return;
            }
        }
    }

    let head = st.cache.join("head.mp4");
    // 1) a quick 10-second head so playback starts fast (skipped if a full preview exists)
    if !head.is_file() {
        set_status(&st, |s| {
            s.phase = "video".into();
            s.message = "Rendering the first 10 seconds…".into();
        });
        if render_video(&st, &clip, &ffmpeg, Some("0-499"), &head).is_ok() {
            set_status(&st, |s| s.head = true);
        }
        if st.status.lock().unwrap().phase == "error" {
            return;
        }
    } else {
        set_status(&st, |s| s.head = true);
    }

    // 2) the whole clip
    set_status(&st, |s| {
        s.phase = "video".into();
        s.message = "Rendering the full clip…".into();
    });
    match render_video(&st, &clip, &ffmpeg, None, &video) {
        Ok(()) => set_status(&st, |s| {
            s.video = true;
            s.phase = "done".into();
            s.message.clear();
        }),
        Err(tail) => {
            let why = if ffmpeg.is_none() {
                "The viewer couldn't find ffmpeg.exe anywhere.".to_string()
            } else {
                format!("Last output: {}", tail.join(" | "))
            };
            set_status(&st, |s| {
                s.phase = "done".into();
                s.message = format!("Preview video couldn't be made. {why} Log: %LOCALAPPDATA%\\OpenOSV\\viewer.log");
            });
        }
    }
}

/// Render an equirect preview with osvtool. osvtool always writes 10-bit HEVC, so only HEVC encoders work.
fn render_video(
    st: &Arc<State>,
    clip: &str,
    ffmpeg: &Option<PathBuf>,
    range: Option<&str>,
    out: &Path,
) -> std::result::Result<(), Vec<String>> {
    let tmp = out.with_extension("tmp.mp4");
    let mut last_tail = Vec::new();
    // Benchmarked on an RTX 5070 Ti: classic engine + CUDA decode + blend = 29.7 fps,
    // plug-in engine = 14 fps. Fall back to the plug-in engine, then to CPU encoding.
    let attempts: [(&str, u8); 3] = [("hevc_nvenc", 0), ("hevc_nvenc", 1), ("libx265", 1)];
    for (codec, mode) in attempts {
        let _ = fs::remove_file(&tmp);
        let mut args: Vec<String> = [
            "render",
            clip,
            "--mode",
            "equirect",
            "--size",
            "2880x1440",
            "--color",
            "709",
            "--look",
            "dji",
            "--stab",
            "horizon",
            "--codec",
            codec,
            "--crf",
            "26",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        match range {
            Some(r) => {
                args.push("--range".into());
                args.push(r.into());
            }
            None => args.push("--all".into()),
        }
        let extra: &[&str] = if mode == 0 {
            &["--engine", "classic", "--hw", "cuda", "--device", "cuda", "--blend"]
        } else {
            &["--purpose", "interactive"]
        };
        for a in extra {
            args.push(a.to_string());
        }
        if let Some(f) = ffmpeg {
            args.push("--ffmpeg".into());
            args.push(f.to_string_lossy().to_string());
        }
        args.push("--out".into());
        args.push(tmp.to_string_lossy().to_string());
        let started = Instant::now();
        let (ok, tail) = run_osvtool(st, &args);
        if ok && tmp.is_file() {
            log(&format!("rendered {} in {:.1}s", out.display(), started.elapsed().as_secs_f32()));
            let _ = fs::rename(&tmp, out);
            return Ok(());
        }
        last_tail = tail;
        if st.status.lock().unwrap().phase == "error" {
            break;
        }
    }
    Err(last_tail)
}

fn b64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(data.len() * 4 / 3 + 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        s.push(T[(n >> 18) as usize & 63] as char);
        s.push(T[(n >> 12) as usize & 63] as char);
        s.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        s.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    s
}

fn open_live(clip: &Path) -> Option<LiveClip> {
    let o = match osv::parse(clip) {
        Ok(o) => o,
        Err(e) => {
            log(&format!("live: parse failed: {e}"));
            return None;
        }
    };
    let vids: Vec<usize> = o.tracks.iter().enumerate().filter(|(_, t)| t.is_video()).map(|(i, _)| i).collect();
    if vids.len() < 2 {
        log("live: clip does not have two video tracks");
        return None;
    }
    // tkhd flags tell OpenOSV which is which; track id 1 = slave, 2 = master on the Osmo 360.
    let (mut slave, mut master) = (vids[0], vids[1]);
    if o.tracks[slave].id > o.tracks[master].id {
        std::mem::swap(&mut slave, &mut master);
    }
    let audio = o.tracks.iter().position(|t| &t.handler == b"soun");
    let (a, b) = (&o.tracks[slave], &o.tracks[master]);
    log(&format!(
        "live: {}x{} {} @ {:.2} fps, {} frames, keyframes equal: {}",
        a.width,
        a.height,
        a.codec_string(),
        a.fps(),
        a.sizes.len(),
        a.keyframes() == b.keyframes()
    ));
    let meta = o.tracks.iter().position(|t| &t.codec == b"djmd");
    Some(LiveClip { osv: o, slave, master, audio, meta })
}

/// Lens calibration from `osvtool probe` (cached per clip).
static PROBING: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Run `osvtool probe` for `clip` into its cache folder (once; concurrent callers wait for the same run).
fn ensure_probe(cli_dir: &Option<PathBuf>, clip: &Path, cache: &Path) -> Result<PathBuf, String> {
    let probe = cache.join("probe.json");
    loop {
        if probe.is_file() {
            return Ok(probe);
        }
        let mut busy = PROBING.lock().unwrap();
        if busy.iter().any(|p| p == clip) {
            drop(busy);
            thread::sleep(Duration::from_millis(250));
            continue;
        }
        busy.push(clip.to_path_buf());
        break;
    }
    let done = |r: Result<PathBuf, String>| {
        PROBING.lock().unwrap().retain(|p| p != clip);
        r
    };
    let Some(dir) = cli_dir else { return done(Err("osvtool not found".into())) };
    let _ = fs::create_dir_all(cache);
    let tmp = cache.join("probe.tmp.json");
    let mut cmd = Command::new(dir.join(exe_name("osvtool")));
    cmd.arg("probe").arg(clip).arg("--json").arg(&tmp).current_dir(dir).stdout(Stdio::null()).stderr(Stdio::piped());
    no_window(&mut cmd);
    #[cfg(windows)]
    {
        cmd.creation_flags(0x0800_0000 | 0x0000_4000);
    } // no window, below-normal priority
    let t0 = Instant::now();
    match cmd.output() {
        Ok(_) if tmp.is_file() => {
            let _ = fs::rename(&tmp, &probe);
            log(&format!(
                "calibration: probe of {} took {:.1}s",
                clip.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
                t0.elapsed().as_secs_f32()
            ));
            done(Ok(probe))
        }
        Ok(out) => {
            done(Err(format!("probe failed: {}", String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or(""))))
        }
        Err(e) => done(Err(format!("could not run probe: {e}"))),
    }
}

fn calib_from_probe(probe: &Path) -> Result<serde_json::Value, String> {
    let v: serde_json::Value =
        fs::read(probe).ok().and_then(|b| serde_json::from_slice(&b).ok()).ok_or("probe.json unreadable")?;
    let c = &v["calibration"];
    let lens = |k: &str| -> serde_json::Value {
        let l = &c[k];
        serde_json::json!({ "fx": l["fx"], "fy": l["fy"], "cx": l["cx"], "cy": l["cy"], "k": l["k"], "q": l["q"],
            "width": l["width"], "height": l["height"], "occX": l["occlusionPtX"], "occY": l["occlusionPtY"] })
    };
    if c["master"]["fx"].is_null() || c["slave"]["fx"].is_null() {
        return Err("no lens calibration in this clip".into());
    }
    Ok(
        serde_json::json!({ "master": lens("master"), "slave": lens("slave"), "lensOrder": v["lensOrder"], "colorMode": v["colorModeName"] }),
    )
}

fn calib_from_meta(st: &State) -> Option<serde_json::Value> {
    let l = st.live.as_ref()?;
    let t = &l.osv.tracks[l.meta?];
    let (s, m) = osv::quick_calibration(&mut File::open(&st.clip).ok()?, t)?;
    let lens = |c: &osv::LensCal| {
        serde_json::json!({ "fx": c.fx, "fy": c.fy, "cx": c.cx, "cy": c.cy, "k": c.k, "q": c.q,
        "width": c.width, "height": c.height, "occX": c.occ_x, "occY": c.occ_y })
    };
    Some(serde_json::json!({ "master": lens(&m), "slave": lens(&s), "colorMode": "Normal" }))
}

/// Largest difference between two calibrations' focal lengths / centres / orientation.
fn calib_diff(a: &serde_json::Value, b: &serde_json::Value) -> f64 {
    let mut d = 0f64;
    for side in ["master", "slave"] {
        for k in ["fx", "fy", "cx", "cy"] {
            d = d.max((a[side][k].as_f64().unwrap_or(0.0) - b[side][k].as_f64().unwrap_or(0.0)).abs());
        }
        for i in 0..4 {
            d = d.max(
                1000.0 * (a[side]["q"][i].as_f64().unwrap_or(0.0) - b[side]["q"][i].as_f64().unwrap_or(0.0)).abs(),
            );
        }
    }
    d
}

fn load_calibration(st: &Arc<State>) {
    let set = |v: serde_json::Value, source: &'static str| {
        let mut c = st.calib.lock().unwrap();
        c.value = Some(v);
        c.done = true;
        c.rev += 1;
        c.source = source;
    };
    let cached = st.cache.join("probe.json");
    if cached.is_file() {
        match calib_from_probe(&cached) {
            Ok(v) => return set(v, "osvtool"),
            Err(e) => log(&format!("calibration: cached probe unusable: {e}")),
        }
    }
    // Instant: the calibration the camera recorded in the clip's first metadata sample.
    let t0 = Instant::now();
    let quick = calib_from_meta(st);
    if let Some(q) = &quick {
        log(&format!("calibration: read from clip metadata in {:.1} ms", t0.elapsed().as_secs_f64() * 1000.0));
        set(q.clone(), "metadata");
    }
    // OpenOSV picks the set to use (lens guards, underwater...). Ask it once, quietly, and switch if it differs.
    if quick.is_some() {
        thread::sleep(Duration::from_secs(45));
        if !Arc::ptr_eq(st, &app::current()) {
            return;
        }
    }
    match ensure_probe(&st.cli_dir, &st.clip, &st.cache).and_then(|p| calib_from_probe(&p)) {
        Ok(v) => match &quick {
            Some(q) if calib_diff(q, &v) < 0.01 => log("calibration: osvtool agrees with the clip metadata"),
            Some(q) => {
                log(&format!(
                    "calibration: osvtool chose a different set (max diff {:.3}); switching",
                    calib_diff(q, &v)
                ));
                set(v, "osvtool");
            }
            None => set(v, "osvtool"),
        },
        Err(e) => {
            log(&format!("calibration: {e}"));
            if quick.is_none() {
                let mut c = st.calib.lock().unwrap();
                c.error = Some(e);
                c.done = true;
            }
        }
    }
}

fn build_audio(st: &Arc<State>) {
    let Some(live) = &st.live else { return };
    let Some(ai) = live.audio else { return };
    let path = st.cache.join("audio.m4a");
    if !path.is_file() {
        let _ = fs::create_dir_all(&st.cache);
        let t0 = Instant::now();
        let res = File::open(&st.clip).and_then(|mut f| osv::build_m4a(&mut f, &live.osv, &live.osv.tracks[ai]));
        match res {
            Ok(bytes) => {
                let tmp = st.cache.join("audio.tmp.m4a");
                if fs::write(&tmp, &bytes).is_ok() {
                    let _ = fs::rename(&tmp, &path);
                }
                log(&format!("audio: built {} KB in {:.1}s", bytes.len() / 1024, t0.elapsed().as_secs_f32()));
            }
            Err(e) => {
                log(&format!("audio: failed: {e}"));
                return;
            }
        }
    }
    st.audio_ready.store(true, std::sync::atomic::Ordering::SeqCst);
}

fn build_attitude(st: &Arc<State>) {
    let Some(live) = &st.live else { return };
    let path = st.cache.join("attitude.f32");
    if let Ok(b) = fs::read(&path) {
        if !b.is_empty() {
            *st.attitude.lock().unwrap() = Some(b);
            return;
        }
    }
    let Some(t) = live.osv.tracks.iter().find(|t| &t.codec == b"djmd") else {
        log("attitude: no djmd track");
        return;
    };
    let t0 = Instant::now();
    let res = File::open(&st.clip).ok().and_then(|mut f| osv::attitudes(&mut f, t));
    match res {
        Some(v) => {
            let bytes: Vec<u8> = v.iter().flat_map(|x| x.to_le_bytes()).collect();
            let _ = fs::create_dir_all(&st.cache);
            let _ = fs::write(&path, &bytes);
            log(&format!("attitude: {} frames in {:.1}s", v.len() / 4, t0.elapsed().as_secs_f32()));
            *st.attitude.lock().unwrap() = Some(bytes);
        }
        None => log("attitude: could not decode the attitude track"),
    }
}

// ---------------------------------------------------------------- export (full-quality equirect via osvtool)

fn export_out_path(clip: &Path) -> PathBuf {
    let dir = clip.parent().map(Path::to_path_buf).unwrap_or_default();
    let stem = clip.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "clip".into());
    let mut p = dir.join(format!("{stem}_360.mp4"));
    let mut n = 2;
    while p.exists() {
        p = dir.join(format!("{stem}_360 ({n}).mp4"));
        n += 1;
    }
    p
}

fn start_export(st: &Arc<State>) -> serde_json::Value {
    let mut g = st.export.lock().unwrap();
    if let Some(job) = g.as_mut() {
        if matches!(job.child.try_wait(), Ok(None)) {
            return serde_json::json!({"ok": true, "already": true});
        }
    }
    let Some(dir) = &st.cli_dir else { return serde_json::json!({"ok": false, "error": "osvtool not found"}) };
    let out = export_out_path(&st.clip);
    let _ = fs::create_dir_all(&st.cache);
    let logp = st.cache.join("export.log");
    let Ok(lf) = File::create(&logp) else {
        return serde_json::json!({"ok": false, "error": "cannot write export log"});
    };
    let Ok(lf2) = lf.try_clone() else { return serde_json::json!({"ok": false, "error": "cannot write export log"}) };
    // Same settings as an OpenOSV Studio export: full plug-in engine, smooth horizon, flare removal.
    let mut cmd = Command::new(dir.join(exe_name("osvtool")));
    cmd.arg("render").arg(&st.clip).args([
        "--mode",
        "equirect",
        "--tone",
        "aces-bright",
        "--look",
        "dji",
        "--stab",
        "smooth-horizon",
        "--flare",
        "--codec",
        "hevc_nvenc",
        "--crf",
        "18",
        "--all",
    ]);
    if let Some(f) = &st.ffmpeg {
        cmd.arg("--ffmpeg").arg(f);
        cmd.env("PATH", path_with(f.parent().unwrap_or(Path::new("."))));
    }
    cmd.arg("--out").arg(&out).current_dir(dir).stdout(Stdio::from(lf)).stderr(Stdio::from(lf2)).stdin(Stdio::null());
    no_window(&mut cmd);
    match cmd.spawn() {
        Ok(child) => {
            log(&format!("export: started -> {}", out.display()));
            *g = Some(ExportJob { child, out: out.clone(), log: logp });
            let st = st.clone();
            thread::spawn(move || watch_export(&st));
            serde_json::json!({"ok": true, "out": out.to_string_lossy()})
        }
        Err(e) => serde_json::json!({"ok": false, "error": format!("could not start osvtool: {e}")}),
    }
}

/// Last "N/M frames X fps" progress in a log file, plus the last few lines.
fn parse_progress(logp: &Path) -> (Option<(u64, u64, f64)>, Vec<String>) {
    let Ok(bytes) = fs::read(logp) else { return (None, vec![]) };
    let tail = &bytes[bytes.len().saturating_sub(64 * 1024)..];
    let text = String::from_utf8_lossy(tail);
    let lines: Vec<String> = text.split(['\n', '\r']).map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
    let mut prog = None;
    for l in lines.iter().rev() {
        let parts: Vec<&str> = l.split_whitespace().collect();
        if parts.len() >= 4 && parts[1] == "frames" && parts[3] == "fps" {
            if let (Some((a, b)), Ok(fps)) = (parts[0].split_once('/'), parts[2].parse::<f64>()) {
                if let (Ok(a), Ok(b)) = (a.parse(), b.parse()) {
                    prog = Some((a, b, fps));
                    break;
                }
            }
        }
    }
    let last: Vec<String> = lines.iter().rev().take(3).rev().cloned().collect();
    (prog, last)
}

fn export_status(st: &State) -> serde_json::Value {
    let mut g = st.export.lock().unwrap();
    let Some(job) = g.as_mut() else { return serde_json::json!({"state": "idle"}) };
    let (prog, last) = parse_progress(&job.log);
    let (done, total, fps) = prog.unwrap_or((0, 0, 0.0));
    let out = job.out.to_string_lossy().to_string();
    match job.child.try_wait() {
        Ok(None) => serde_json::json!({"state": "running", "done": done, "total": total, "fps": fps, "out": out}),
        Ok(Some(code)) if code.success() && job.out.is_file() => {
            serde_json::json!({"state": "done", "done": total, "total": total, "out": out})
        }
        Ok(Some(code)) => {
            serde_json::json!({"state": "failed", "code": code.code(), "error": last.join(" | "), "out": out})
        }
        Err(e) => serde_json::json!({"state": "failed", "error": e.to_string()}),
    }
}

/// Shows the export in Cascade's notch (see `link`) until it's over, and says how it went.
fn watch_export(st: &Arc<State>) {
    let name = |p: &str| Path::new(p).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let clip = name(&st.clip.to_string_lossy());
    let stop = {
        let st = st.clone();
        Arc::new(move || cancel_export(&st))
    };
    let mut notch = link::Notch::new(stop, Arc::new(|| app::notify(app::UserEvent::Focus)));
    loop {
        let s = export_status(st);
        let (done, total) = (s["done"].as_f64().unwrap_or(0.0), s["total"].as_f64().unwrap_or(0.0));
        let out = s["out"].as_str().unwrap_or_default().to_string();
        match s["state"].as_str() {
            Some("running") => {
                let mut job = kit::Job::new(format!("Exporting {clip}")).stoppable().opens();
                if total > 0.0 {
                    job = job.progress((done / total) as f32);
                    let fps = s["fps"].as_f64().unwrap_or(0.0);
                    if fps > 0.0 {
                        job = job.note(link::left((total - done) / fps));
                    }
                }
                notch.job(&job);
            }
            Some("done") => {
                notch.done(&format!("Exported {}", name(&out)), &out);
                break;
            }
            Some("failed") => {
                notch.failed(&format!("{clip} couldn't be exported"));
                break;
            }
            _ => break, // cancelled
        }
        thread::sleep(Duration::from_secs(1));
    }
    drop(notch);
    app::notify(app::UserEvent::ExportOver);
}

/// An export is running (the window can close, the viewer stays for it).
fn exporting(export: &Mutex<Option<ExportJob>>) -> bool {
    export.lock().unwrap().as_mut().is_some_and(|j| matches!(j.child.try_wait(), Ok(None)))
}

fn cancel_export(st: &State) {
    let mut g = st.export.lock().unwrap();
    if let Some(job) = g.as_mut() {
        if matches!(job.child.try_wait(), Ok(None)) {
            let _ = job.child.kill();
            let _ = job.child.wait();
            thread::sleep(Duration::from_millis(300));
            let _ = fs::remove_file(&job.out);
            log("export: cancelled");
        }
    }
    *g = None;
}

// ---------------------------------------------------------------- other clips in the same folder

fn siblings(clip: &Path) -> Vec<PathBuf> {
    let Some(dir) = clip.parent() else { return vec![] };
    let mut v: Vec<PathBuf> = fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file() && p.extension().map(|e| e.eq_ignore_ascii_case("osv")).unwrap_or(false))
                .collect()
        })
        .unwrap_or_default();
    v.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default());
    v
}

fn live_info(st: &State) -> serde_json::Value {
    let Some(l) = &st.live else { return serde_json::json!({ "ok": false, "error": "not a dual-lens OSV" }) };
    let (s, m) = (&l.osv.tracks[l.slave], &l.osv.tracks[l.master]);
    let tr = |t: &osv::Track, role: &str| serde_json::json!({ "role": role, "id": t.id, "codec": t.codec_string(), "description": b64(&t.config), "width": t.width, "height": t.height });
    let c = st.calib.lock().unwrap();
    serde_json::json!({
        "ok": true, "fps": s.fps(), "count": s.sizes.len().min(m.sizes.len()),
        "keyframes": s.keyframes(), "keyframesEqual": s.keyframes() == m.keyframes(),
        "tracks": [tr(s, "slave"), tr(m, "master")],
        "calib": c.value, "calibError": c.error, "calibDone": c.done, "calibRev": c.rev, "calibSource": c.source,
        "audio": st.audio_ready.load(std::sync::atomic::Ordering::SeqCst),
        "attitude": st.attitude.lock().unwrap().is_some(),
    })
}

/// Samples [from, to] of both lenses: u32 n, then n x (u32 slave_size, u32 master_size), then the data in that order.
fn live_frames(st: &State, from: usize, to: usize) -> Option<Vec<u8>> {
    let l = st.live.as_ref()?;
    let (s, m) = (&l.osv.tracks[l.slave], &l.osv.tracks[l.master]);
    let count = s.sizes.len().min(m.sizes.len());
    if from >= count {
        return Some(0u32.to_be_bytes().to_vec());
    }
    let to = to.min(count - 1).min(from + 149);
    let n = to - from + 1;
    let total: usize = (from..=to).map(|i| (s.sizes[i] + m.sizes[i]) as usize).sum();
    let mut out = Vec::with_capacity(4 + n * 8 + total);
    out.extend((n as u32).to_be_bytes());
    for i in from..=to {
        out.extend(s.sizes[i].to_be_bytes());
        out.extend(m.sizes[i].to_be_bytes());
    }
    let mut f = File::open(&st.clip).ok()?;
    for i in from..=to {
        for t in [s, m] {
            let start = out.len();
            out.resize(start + t.sizes[i] as usize, 0);
            f.seek(SeekFrom::Start(t.offsets[i])).ok()?;
            f.read_exact(&mut out[start..]).ok()?;
        }
    }
    // u32 count, then count x (w, x, y, z) f32 little-endian; NaN where a frame has no reading
    match l.meta.map(|i| &l.osv.tracks[i]).filter(|t| t.sizes.len() > to) {
        Some(t) => {
            out.extend((n as u32).to_be_bytes());
            let mut buf = Vec::new();
            for i in from..=to {
                buf.resize(t.sizes[i] as usize, 0);
                let q = if f.seek(SeekFrom::Start(t.offsets[i])).is_ok() && f.read_exact(&mut buf).is_ok() {
                    osv::quat_from_djmd(&buf)
                } else {
                    None
                };
                for v in q.unwrap_or([f32::NAN; 4]) {
                    out.extend(v.to_le_bytes());
                }
            }
        }
        None => out.extend(0u32.to_be_bytes()),
    }
    Some(out)
}

fn query(url: &str, key: &str) -> Option<String> {
    url.split_once('?')?.1.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        if k == key {
            Some(v.to_string())
        } else {
            None
        }
    })
}

fn hdr(k: &str, v: &str) -> Header {
    Header::from_bytes(k.as_bytes(), v.as_bytes()).unwrap()
}

fn respond_bytes(req: Request, bytes: Vec<u8>, ctype: &str) {
    let _ = req.respond(
        Response::from_data(bytes)
            .with_header(hdr("Content-Type", ctype))
            .with_header(hdr("Cache-Control", "no-store")),
    );
}

fn respond_json(req: Request, v: serde_json::Value) {
    respond_bytes(req, v.to_string().into_bytes(), "application/json");
}

fn serve_file(req: Request, path: &Path, ctype: &str) {
    let Ok(mut f) = File::open(path) else {
        let _ = req.respond(Response::empty(StatusCode(404)));
        return;
    };
    let total = f.metadata().map(|m| m.len()).unwrap_or(0);
    let range = req.headers().iter().find(|h| h.field.equiv("Range")).map(|h| h.value.as_str().to_string());
    let (start, end, partial) = match range.as_deref().and_then(|r| r.strip_prefix("bytes=")) {
        Some(r) => {
            let mut it = r.splitn(2, '-');
            let s: u64 = it.next().and_then(|x| x.parse().ok()).unwrap_or(0);
            let e: u64 = it
                .next()
                .and_then(|x| if x.is_empty() { None } else { x.parse().ok() })
                .unwrap_or(total.saturating_sub(1));
            (s.min(total.saturating_sub(1)), e.min(total.saturating_sub(1)), true)
        }
        None => (0, total.saturating_sub(1), false),
    };
    if total == 0 {
        let _ = req.respond(Response::empty(StatusCode(404)));
        return;
    }
    let len = end - start + 1;
    let _ = f.seek(SeekFrom::Start(start));
    let reader = f.take(len);
    let mut resp = Response::new(
        StatusCode(if partial { 206 } else { 200 }),
        vec![hdr("Content-Type", ctype), hdr("Accept-Ranges", "bytes"), hdr("Cache-Control", "no-store")],
        reader,
        Some(len as usize),
        None,
    );
    if partial {
        resp.add_header(hdr("Content-Range", &format!("bytes {start}-{end}/{total}")));
    }
    let _ = req.respond(resp);
}

/// Only the viewer's own page and hand-offs (which send no Origin) are
/// answered, not a website that guessed the port.
fn ours(req: &Request) -> bool {
    let get = |k: &'static str| req.headers().iter().find(|h| h.field.equiv(k)).map(|h| h.value.as_str().to_string());
    let local = |host: &str| host.split(':').next() == Some("127.0.0.1");
    get("Host").is_some_and(|h| local(&h)) && get("Origin").is_none_or(|o| o.strip_prefix("http://").is_some_and(local))
}

fn handle(st: &Arc<State>, req: Request) {
    let url = req.url().split('?').next().unwrap_or("/").to_string();
    let method = req.method().clone();
    match (method, url.as_str()) {
        (Method::Get, "/") => respond_bytes(req, INDEX_HTML.as_bytes().to_vec(), "text/html; charset=utf-8"),
        (Method::Get, "/stitch.js") => {
            respond_bytes(req, STITCH_JS.as_bytes().to_vec(), "text/javascript; charset=utf-8")
        }
        (Method::Get, "/live/info") => respond_json(req, live_info(st)),
        (Method::Get, "/live/frames") => {
            let full = req.url().to_string();
            let from = query(&full, "from").and_then(|v| v.parse().ok()).unwrap_or(0usize);
            let to = query(&full, "to").and_then(|v| v.parse().ok()).unwrap_or(from);
            match live_frames(st, from, to) {
                Some(b) => respond_bytes(req, b, "application/octet-stream"),
                None => {
                    let _ = req.respond(Response::empty(StatusCode(500)));
                }
            }
        }
        (Method::Get, "/live/attitude") => match st.attitude.lock().unwrap().clone() {
            Some(b) => respond_bytes(req, b, "application/octet-stream"),
            None => {
                let _ = req.respond(Response::empty(StatusCode(404)));
            }
        },
        (Method::Post, "/export") => respond_json(req, start_export(st)),
        (Method::Get, "/export/status") => respond_json(req, export_status(st)),
        (Method::Post, "/export/cancel") => {
            cancel_export(st);
            respond_json(req, serde_json::json!({"ok": true}))
        }
        (Method::Get, "/siblings") => {
            let list = siblings(&st.clip);
            let me = st.clip.file_name().map(|n| n.to_string_lossy().to_lowercase());
            let idx = list.iter().position(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()) == me);
            let names: Vec<String> = list
                .iter()
                .map(|p| p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default())
                .collect();
            respond_json(req, serde_json::json!({"index": idx, "names": names}))
        }
        (Method::Post, "/open") => {
            let full = req.url().to_string();
            let i = query(&full, "i").and_then(|v| v.parse().ok()).unwrap_or(usize::MAX);
            match siblings(&st.clip).get(i).cloned() {
                Some(t) => respond_json(req, app::switch_to(t, false)),
                None => respond_json(req, serde_json::json!({"ok": false, "error": "no such clip"})),
            }
        }
        (Method::Post, "/open-path") => {
            let full = req.url().to_string();
            let p = query(&full, "p").map(|v| app::pct_decode(&v)).unwrap_or_default();
            let r = app::switch_to(PathBuf::from(p), true);
            if query(&full, "focus").is_some() {
                app::notify(app::UserEvent::Focus);
            }
            respond_json(req, r)
        }
        (Method::Get, "/live/audio.m4a") => serve_file(req, &st.cache.join("audio.m4a"), "audio/mp4"),
        (Method::Post, "/log") => {
            let mut body = String::new();
            let mut req = req;
            let _ = req.as_reader().take(16 * 1024).read_to_string(&mut body);
            log(&format!("client: {}", body.trim()));
            let _ = req.respond(Response::empty(StatusCode(204)));
        }
        (Method::Post, "/fallback") => {
            if !st.fallback_started.swap(true, std::sync::atomic::Ordering::SeqCst) {
                log("fallback: starting pre-render pipeline");
                let st2 = st.clone();
                thread::spawn(move || render_pipeline(st2));
            }
            respond_json(req, serde_json::json!({"ok": true}));
        }
        (Method::Get, "/status") => {
            let s = st.status.lock().unwrap().clone();
            let studio = st.cli_dir.as_ref().map(|d| d.join(exe_name("osvgui")).is_file()).unwrap_or(false);
            respond_json(
                req,
                serde_json::json!({
                    "phase": s.phase, "still": s.still, "video": s.video, "head": s.head, "message": s.message, "log": s.log,
                    "name": st.clip.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
                    "path": st.clip.to_string_lossy(),
                    "hasCover": st.cover.is_some(), "studio": studio, "ffmpeg": st.ffmpeg.is_some(),
                    "version": env!("CARGO_PKG_VERSION"), "elapsed": st.started.elapsed().as_secs(),
                }),
            );
        }
        (Method::Get, "/cover.jpg") => match &st.cover {
            Some(c) => respond_bytes(req, c.clone(), "image/jpeg"),
            None => {
                let _ = req.respond(Response::empty(StatusCode(404)));
            }
        },
        (Method::Get, "/still.png") => serve_file(req, &st.cache.join("still.png"), "image/png"),
        (Method::Get, "/preview.mp4") => serve_file(req, &st.cache.join("preview.mp4"), "video/mp4"),
        (Method::Get, "/head.mp4") => serve_file(req, &st.cache.join("head.mp4"), "video/mp4"),
        (Method::Post, "/ping") => {
            *st.last_ping.lock().unwrap() = Some(Instant::now());
            respond_json(req, serde_json::json!({"ok": true}));
        }
        (Method::Post, "/quit") => {
            let _ = req.respond(Response::empty(StatusCode(204)));
            // pages reload in place on clip switches, so the window (or the ping timeout) decides when to quit
            let _ = st;
        }
        (Method::Post, "/open-studio") => {
            let ok = match st.cli_dir.as_ref().map(|d| d.join(exe_name("osvgui"))) {
                Some(p) if p.is_file() => {
                    let mut c = Command::new(&p);
                    c.arg(&st.clip).current_dir(p.parent().unwrap());
                    if let Some(f) = &st.ffmpeg {
                        if let Some(d) = f.parent() {
                            c.env("PATH", path_with(d));
                        }
                    }
                    log(&format!("open studio: {:?} {}", p, st.clip.display()));
                    no_window(&mut c);
                    c.spawn().is_ok()
                }
                _ => false,
            };
            respond_json(req, serde_json::json!({"ok": ok, "path": st.clip.to_string_lossy()}));
        }
        (Method::Post, "/reveal") => {
            let full = req.url().to_string();
            let target = if query(&full, "export").is_some() {
                st.export.lock().unwrap().as_ref().map(|j| j.out.clone()).unwrap_or_else(|| st.clip.clone())
            } else {
                st.clip.clone()
            };
            app::reveal(&target);
            respond_json(req, serde_json::json!({"ok": true}));
        }
        _ => {
            let _ = req.respond(Response::empty(StatusCode(404)));
        }
    }
}

impl State {
    /// Stand-in before the first clip is loaded.
    fn placeholder() -> State {
        State {
            clip: PathBuf::new(),
            cache: std::env::temp_dir(),
            cli_dir: None,
            ffmpeg: None,
            cover: None,
            status: Mutex::new(Status::default()),
            last_ping: Mutex::new(None),
            started: Instant::now(),
            child: Mutex::new(None),
            live: None,
            calib: Mutex::new(CalibState::default()),
            audio_ready: std::sync::atomic::AtomicBool::new(false),
            attitude: Mutex::new(None),
            export: Arc::new(Mutex::new(None)),
            fallback_started: std::sync::atomic::AtomicBool::new(true),
        }
    }
}

struct FileReader(PathBuf);
impl openosv_extras_thumb::cover::ReadAt for FileReader {
    fn len(&self) -> u64 {
        fs::metadata(&self.0).map(|m| m.len()).unwrap_or(0)
    }
    fn read_at(&self, off: u64, buf: &mut [u8]) -> usize {
        let Ok(mut f) = File::open(&self.0) else { return 0 };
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
