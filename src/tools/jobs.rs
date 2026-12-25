//! What the file tools do, on a worker thread: each takes the files picked,
//! the options set, a folder to write into and a way to say how far along it
//! is. Originals are never changed (Rename files is the one tool whose job is
//! to change them, and it shows what it'll do first).

use std::collections::HashMap;
use std::io::{BufRead, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use super::fetch::{self, Prog};
use super::plan;
use super::wic::{self, Fmt};

/// How a job is going, shared with its window.
#[derive(Default)]
pub struct Progress {
    /// 0 to 1, or below 0 when it can't tell.
    pub done: f32,
    pub line: String,
    pub cancel: AtomicBool,
    /// The command running now, as it reads (file names, not whole paths).
    pub how: String,
    /// Every command this job has run: (as it reads, in full to copy).
    pub commands: Vec<(String, String)>,
    /// Where this step sits in the whole job, as (start, share) of 0 to 1: a
    /// job over several files reports each file's own 0 to 1 here, so the
    /// time left is worked out over the whole job rather than the file.
    pub span: Option<(f32, f32)>,
    pub(super) eta: Eta,
}

impl Progress {
    /// "about 3 min left", "Calculating…" while it's too early to say, or
    /// nothing when it can't tell how far it is.
    pub fn time_left(&self) -> Option<String> {
        self.eta.text()
    }
}

/// Time left, worked out from how fast the job has gone so far and smoothed
/// so the figure drifts down rather than jumping about.
#[derive(Default)]
pub(super) struct Eta {
    began: Option<std::time::Instant>,
    /// (seconds since it began, how far) at the last report.
    last: Option<(f64, f32)>,
    /// Smoothed seconds left.
    left: Option<f64>,
}

impl Eta {
    fn reset(&mut self) {
        *self = Eta::default();
    }

    fn feed(&mut self, frac: f32) {
        let now = self.began.get_or_insert_with(std::time::Instant::now).elapsed().as_secs_f64();
        self.update(now, frac);
    }

    fn update(&mut self, now: f64, frac: f32) {
        if let Some((_, was)) = self.last {
            // Went backwards (a retry on the processor): start measuring again.
            if frac + 0.02 < was {
                let began = self.began;
                self.reset();
                self.began = began;
                self.last = Some((now, frac));
                return;
            }
        }
        let dt = self.last.map_or(0.0, |(t, _)| now - t);
        self.last = Some((now, frac));
        if now < 4.0 || frac < 0.02 {
            return;
        }
        let raw = now * (1.0 - frac as f64) / frac as f64;
        self.left = Some(match self.left {
            // Counts down with the clock, and leans a little on the new guess.
            Some(prev) => ((prev - dt).max(0.0) * 0.85 + raw * 0.15).max(0.0),
            None => raw,
        });
    }

    fn text(&self) -> Option<String> {
        let (now, frac) = self.last?;
        if let Some(left) = self.left {
            return Some(if frac >= 0.995 { "Nearly done".into() } else { format!("{} left", left_text(left)) });
        }
        (now >= 1.5).then(|| "Calculating…".into())
    }
}

fn left_text(secs: f64) -> String {
    let s = secs.round().max(1.0) as u64;
    if s < 45 {
        format!("about {} sec", s.div_ceil(5) * 5)
    } else if s < 90 {
        "about 1 min".into()
    } else if s < 3600 {
        format!("about {} min", (s + 30) / 60)
    } else {
        let m = (s + 30) / 60;
        format!("about {} h {:02} min", m / 60, m % 60)
    }
}

pub type Shared = Arc<Mutex<Progress>>;

pub fn say(p: &Shared, done: f32, line: impl Into<String>) {
    if let Ok(mut g) = p.lock() {
        g.done = done;
        g.line = line.into();
        if done < 0.0 {
            g.eta.reset();
        } else {
            let (a, w) = g.span.unwrap_or((0.0, 1.0));
            g.eta.feed((a + done.clamp(0.0, 1.0) * w).clamp(0.0, 1.0));
        }
    }
}

/// Says the coming `say`s are for the `i`th of `n` steps of a longer job.
fn step(p: &Shared, i: usize, n: usize) {
    if let Ok(mut g) = p.lock() {
        g.span = Some((i as f32 / n.max(1) as f32, 1.0 / n.max(1) as f32));
    }
}

/// Notes a program about to run: shown while it runs and after, and copyable.
fn record(p: &Shared, program: &str, args: &[String]) {
    let short: Vec<String> = args
        .iter()
        .map(|a| {
            let path = Path::new(a);
            if path.is_absolute() {
                name(path)
            } else {
                a.clone()
            }
        })
        .collect();
    let (short, full) = (plan::command_line(program, &short), plan::command_line(program, args));
    if let Ok(mut g) = p.lock() {
        g.how = short.clone();
        g.commands.push((short, full));
    }
}

fn args_of(c: &std::process::Command) -> Vec<String> {
    c.get_args().map(|a| a.to_string_lossy().into_owned()).collect()
}

fn cancelled(p: &Shared) -> bool {
    p.lock().map(|g| g.cancel.load(Ordering::Relaxed)).unwrap_or(false)
}

/// What a finished job made.
#[derive(Default)]
pub struct Done {
    /// The folder it wrote to, if it wrote anything.
    pub folder: Option<PathBuf>,
    /// Text to show (and copy): what a picture says, checksums, a list of duplicates.
    pub text: Option<String>,
    /// One line on how it went.
    pub summary: String,
    /// A line a file: what it was and what it became ("42 MB to 6 MB").
    pub details: Vec<String>,
}

pub struct Job {
    pub tool: &'static str,
    pub files: Vec<PathBuf>,
    pub opts: HashMap<&'static str, String>,
    /// A picture pasted from the clipboard (Text from picture, Read a QR code).
    pub pasted: Option<wic::Img>,
}

impl Job {
    fn opt(&self, key: &str) -> &str {
        self.opts.get(key).map_or("", |s| s.as_str())
    }
}

/// A command with no console window.
pub fn quiet(exe: &Path) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut c = std::process::Command::new(exe);
    c.creation_flags(CREATE_NO_WINDOW);
    c
}

/// A file name in `dir` from `stem` and `ext` that isn't taken yet.
fn free_name(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let dot = if ext.is_empty() { String::new() } else { format!(".{ext}") };
    let first = dir.join(format!("{stem}{dot}"));
    if !first.exists() {
        return first;
    }
    (2..).map(|n| dir.join(format!("{stem} ({n}){dot}"))).find(|p| !p.exists()).unwrap_or(first)
}

fn stem(p: &Path) -> String {
    p.file_stem().map_or_else(|| "file".into(), |s| s.to_string_lossy().into_owned())
}

fn ext(p: &Path) -> String {
    p.extension().map_or_else(String::new, |s| s.to_string_lossy().to_ascii_lowercase())
}

fn name(p: &Path) -> String {
    p.file_name().map_or_else(String::new, |s| s.to_string_lossy().into_owned())
}

/// "1:23.5", "83", "1:02:03" as seconds.
pub fn parse_time(s: &str) -> Option<f64> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let mut total = 0.0;
    for part in s.split(':') {
        total = total * 60.0 + part.trim().parse::<f64>().ok()?;
    }
    Some(total)
}

/// What a tool needs fetched before it can run with these options.
pub fn needs(tool: &str, opts: &HashMap<&'static str, String>) -> Vec<Prog> {
    let o = |k: &str| opts.get(k).map_or("", |s| s.as_str());
    let mut v = match tool {
        "convert-image" if o("format") == "webp" => vec![Prog::Ffmpeg],
        "pdf-merge" | "pdf-split" | "pdf-pages" => vec![Prog::Qpdf],
        "convert-audio" | "trim-audio" | "extract-audio" => vec![Prog::Ffmpeg],
        "convert-video" | "compress-video" | "trim-video" | "merge-video" | "gif" | "frames" => vec![Prog::Ffmpeg],
        "transcribe" => vec![Prog::Ffmpeg, Prog::Whisper],
        "download-video" => vec![Prog::YtDlp, Prog::Ffmpeg, Prog::Deno],
        _ => Vec::new(),
    };
    v.retain(|p| fetch::find(*p).is_none());
    v
}

/// Runs `job`, writing into a new folder in Downloads\Cascade Tools.
pub fn run(job: &Job, p: &Shared) -> Result<Done, String> {
    match job.tool {
        "resize" | "convert-image" | "compress-image" | "strip-metadata" | "rotate" => pictures(job, p),
        "images-to-pdf" => images_to_pdf(job, p),
        "ocr" | "qr-read" => read_pictures(job, p),
        "zip" => zip(job, p),
        "unzip" => unzip(job, p),
        "pdf-merge" | "pdf-split" | "pdf-pages" => pdf(job, p),
        "md-to-pdf" => md_to_pdf(job, p),
        "checksum" => checksum(job, p),
        "duplicates" => duplicates(job, p),
        "rename" => rename(job, p),
        "convert-audio" | "trim-audio" | "extract-audio" | "convert-video" | "compress-video" | "trim-video"
        | "gif" | "frames" => media(job, p),
        "merge-video" => merge_video(job, p),
        "transcribe" => transcribe(job, p),
        "download-video" => download_video(job, p),
        other => Err(format!("{other} isn't a tool")),
    }
}

fn out_dir(job: &Job) -> PathBuf {
    super::output_folder(job.tool)
}

fn finish(folder: PathBuf, made: usize, failed: &[String]) -> Result<Done, String> {
    if made == 0 {
        let _ = std::fs::remove_dir(&folder);
        return Err(failed.first().cloned().unwrap_or_else(|| "Nothing was made".into()));
    }
    let mut summary = format!("Made {made} file{}", if made == 1 { "" } else { "s" });
    if !failed.is_empty() {
        summary.push_str(&format!("; {} didn't work: {}", failed.len(), failed.join("; ")));
    }
    Ok(Done { folder: Some(folder), text: None, summary, ..Default::default() })
}

// ------------------------------------------------------------- pictures --

/// "1920" (longest side, px) or "50%": the new size of a w x h picture.
fn target_size(spec: &str, w: u32, h: u32) -> Option<(u32, u32)> {
    let spec = spec.trim().to_lowercase();
    if let Some(pc) = spec.strip_suffix('%') {
        let k = pc.trim().parse::<f32>().ok()? / 100.0;
        return (k > 0.0 && k <= 10.0)
            .then(|| (((w as f32 * k).round() as u32).max(1), ((h as f32 * k).round() as u32).max(1)));
    }
    if let Some((a, b)) = spec.split_once(['x', '\u{d7}', '*']) {
        let (a, b) = (a.trim().parse::<u32>().ok()?, b.trim().parse::<u32>().ok()?);
        return (a > 0 && b > 0 && a <= 30000 && b <= 30000).then_some((a, b));
    }
    let long = spec.trim_end_matches("px").trim().parse::<u32>().ok().filter(|v| (1..=30000).contains(v))?;
    let k = long as f32 / w.max(h) as f32;
    Some((((w as f32 * k).round() as u32).max(1), ((h as f32 * k).round() as u32).max(1)))
}

fn pictures(job: &Job, p: &Shared) -> Result<Done, String> {
    let dir = out_dir(job);
    let (mut made, mut failed) = (0, Vec::new());
    let n = job.files.len();
    for (i, file) in job.files.iter().enumerate() {
        if cancelled(p) {
            break;
        }
        say(p, i as f32 / n as f32, format!("{} ({}/{n})", name(file), i + 1));
        match picture(job, file, &dir) {
            Ok(()) => made += 1,
            Err(e) => failed.push(format!("{}: {e}", name(file))),
        }
    }
    finish(dir, made, &failed)
}

fn picture(job: &Job, file: &Path, dir: &Path) -> Result<(), String> {
    let img = wic::load(file)?;
    let same = Fmt::from_ext(&ext(file)).unwrap_or(Fmt::Png);
    let (img, fmt, quality, webp) = match job.tool {
        "resize" => {
            let spec = if job.opt("size") == "custom" { job.opt("custom") } else { job.opt("size") };
            let (w, h) = target_size(spec, img.w, img.h).ok_or("Type a size like 1024, 75% or 800x600")?;
            let fmt = Fmt::from_ext(job.opt("format")).unwrap_or(same);
            (wic::resize(&img, w, h)?, fmt, plan::picture_quality("resize", &job.opts), false)
        }
        "convert-image" => {
            let q = plan::picture_quality("convert-image", &job.opts);
            match job.opt("format") {
                "webp" => (img, Fmt::Png, q, true),
                f => (img, Fmt::from_ext(f).unwrap_or(Fmt::Png), q, false),
            }
        }
        "compress-image" => {
            let q = plan::picture_quality("compress-image", &job.opts);
            let img = match plan::longest_side(&job.opts) {
                Some(m) if m > 0 && img.w.max(img.h) > m => {
                    let (w, h) = target_size(&m.to_string(), img.w, img.h).unwrap_or((img.w, img.h));
                    wic::resize(&img, w, h)?
                }
                _ => img,
            };
            // Pictures with see-through parts stay PNG; the rest become JPEG.
            let fmt = if wic::has_alpha(&img) { Fmt::Png } else { Fmt::Jpeg };
            (img, fmt, q, false)
        }
        "strip-metadata" => (img, same, 0.95, false),
        "rotate" => {
            let turned = match job.opt("turn") {
                "h" => wic::flip(&img, true),
                "v" => wic::flip(&img, false),
                d => wic::rotate(&img, d.parse().unwrap_or(90)),
            };
            (turned, same, 0.95, false)
        }
        _ => return Err("unknown".into()),
    };
    if webp {
        // WIC reads WebP but can't write it: FFmpeg does, from a lossless PNG.
        let ff = fetch::find(Prog::Ffmpeg).ok_or("WebP needs FFmpeg")?;
        let tmp = free_name(dir, &format!("{}.tmp", stem(file)), "png");
        wic::save(&img, &tmp, Fmt::Png, 1.0)?;
        let out = free_name(dir, &stem(file), "webp");
        let q = ((quality * 100.0) as u32).to_string();
        let r = quiet(&ff)
            .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
            .arg(&tmp)
            .args(["-c:v", "libwebp", "-quality", &q])
            .arg(&out)
            .output();
        let _ = std::fs::remove_file(&tmp);
        return match r {
            Ok(o) if o.status.success() => Ok(()),
            Ok(o) => Err(String::from_utf8_lossy(&o.stderr).lines().last().unwrap_or("FFmpeg failed").to_string()),
            Err(e) => Err(e.to_string()),
        };
    }
    wic::save(&img, &free_name(dir, &stem(file), fmt.ext()), fmt, quality)
}

/// A PDF with one page a picture (`pages`: JPEG bytes with their pixel size).
pub fn pdf_of_jpegs(pages: &[(Vec<u8>, u32, u32)], paper: &str) -> Vec<u8> {
    let mut out: Vec<u8> = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offsets: Vec<usize> = Vec::new();
    let n = pages.len();
    // Objects: 1 catalog, 2 pages, then per page: page, contents, image.
    let page_ids: Vec<usize> = (0..n).map(|i| 3 + i * 3).collect();
    let obj = |out: &mut Vec<u8>, offsets: &mut Vec<usize>, body: &[u8]| {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", offsets.len()).as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    };
    obj(&mut out, &mut offsets, b"<< /Type /Catalog /Pages 2 0 R >>");
    let kids: Vec<String> = page_ids.iter().map(|id| format!("{id} 0 R")).collect();
    obj(&mut out, &mut offsets, format!("<< /Type /Pages /Kids [{}] /Count {n} >>", kids.join(" ")).as_bytes());
    for (i, (jpeg, w, h)) in pages.iter().enumerate() {
        let (w, h) = (*w as f32, *h as f32);
        // Pixels at 96 dpi, or fitted on the paper (turned to suit the picture) with a margin.
        let (pw, ph, dw, dh) = match paper {
            "a4" | "letter" => {
                let (a, b) = if paper == "a4" { (595.0, 842.0) } else { (612.0, 792.0) };
                let (pw, ph) = if w > h { (b, a) } else { (a, b) };
                let k = ((pw - 72.0) / w).min((ph - 72.0) / h);
                (pw, ph, w * k, h * k)
            }
            _ => (w * 0.75, h * 0.75, w * 0.75, h * 0.75),
        };
        let (x, y) = ((pw - dw) / 2.0, (ph - dh) / 2.0);
        let id = page_ids[i];
        obj(
            &mut out,
            &mut offsets,
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {pw:.2} {ph:.2}] /Contents {} 0 R /Resources << /XObject << /Im0 {} 0 R >> >> >>",
                id + 1,
                id + 2
            )
            .as_bytes(),
        );
        let content = format!("q {dw:.2} 0 0 {dh:.2} {x:.2} {y:.2} cm /Im0 Do Q");
        obj(
            &mut out,
            &mut offsets,
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()).as_bytes(),
        );
        let mut img = format!(
            "<< /Type /XObject /Subtype /Image /Width {} /Height {} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n",
            w as u32,
            h as u32,
            jpeg.len()
        )
        .into_bytes();
        img.extend_from_slice(jpeg);
        img.extend_from_slice(b"\nendstream");
        obj(&mut out, &mut offsets, &img);
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes());
    for o in &offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", offsets.len() + 1).as_bytes(),
    );
    out
}

fn images_to_pdf(job: &Job, p: &Shared) -> Result<Done, String> {
    let mut files = job.files.clone();
    if job.opt("order") == "name" {
        files.sort_by_key(|f| name(f).to_lowercase());
    }
    let q = job.opt("quality").parse().unwrap_or(0.88);
    let mut pages = Vec::new();
    let mut failed = Vec::new();
    for (i, f) in files.iter().enumerate() {
        if cancelled(p) {
            return Err("Stopped".into());
        }
        say(p, i as f32 / files.len() as f32, format!("Adding {}", name(f)));
        match wic::load(f).and_then(|img| Ok((wic::jpeg_bytes(&img, q)?, img.w, img.h))) {
            Ok(page) => pages.push(page),
            Err(e) => failed.push(format!("{}: {e}", name(f))),
        }
    }
    if pages.is_empty() {
        return Err(failed.first().cloned().unwrap_or_else(|| "No pictures".into()));
    }
    let dir = out_dir(job);
    let out = free_name(&dir, &stem(&files[0]), "pdf");
    std::fs::write(&out, pdf_of_jpegs(&pages, job.opt("paper"))).map_err(|e| e.to_string())?;
    let mut d = finish(dir, 1, &failed)?;
    d.summary = format!("A PDF of {} page{}", pages.len(), if pages.len() == 1 { "" } else { "s" });
    Ok(d)
}

fn read_pictures(job: &Job, p: &Shared) -> Result<Done, String> {
    let mut pics: Vec<(String, Result<wic::Img, String>)> = Vec::new();
    if let Some(img) = &job.pasted {
        pics.push(("Pasted picture".into(), Ok(img.clone())));
    }
    for f in &job.files {
        pics.push((name(f), wic::load(f)));
    }
    let mut parts = Vec::new();
    let n = pics.len();
    for (i, (label, img)) in pics.into_iter().enumerate() {
        say(p, i as f32 / n as f32, format!("Reading {label}"));
        let text = img.and_then(|img| {
            if job.tool == "ocr" {
                wic::ocr(&img)
            } else {
                let codes = wic::read_qr(&img);
                if codes.is_empty() {
                    Err("No QR code found".into())
                } else {
                    Ok(codes.join("\r\n"))
                }
            }
        });
        let body = text.unwrap_or_else(|e| format!("({e})"));
        parts.push(if n > 1 { format!("{label}\r\n{body}") } else { body });
    }
    let text = parts.join("\r\n\r\n");
    let summary = if text.trim().is_empty() { "No words found".into() } else { "Done: copy it below".into() };
    Ok(Done { folder: None, text: Some(text), summary, ..Default::default() })
}

// ---------------------------------------------------------------- files --

fn zip(job: &Job, p: &Shared) -> Result<Done, String> {
    let first = job.files.first().ok_or("Add some files")?;
    let parent = first.parent().ok_or("No folder")?.to_path_buf();
    let dir = out_dir(job);
    let kind = job.opt("format");
    let ext = match kind {
        "7z" => "7z",
        "tar.gz" => "tar.gz",
        _ => "zip",
    };
    let base = if job.files.len() == 1 { stem(first) } else { name(&parent) };
    let out = free_name(&dir, if base.is_empty() { "Archive" } else { &base }, ext);
    say(p, -1.0, format!("Packing {}", name(&out)));
    let mut args: Vec<std::ffi::OsString> = vec!["-c".into()];
    match kind {
        "7z" => args.extend(["--format".into(), "7zip".into()]),
        "tar.gz" => args.push("-z".into()),
        _ => args.extend(["--format".into(), "zip".into()]),
    }
    args.extend(plan::zip(kind, &job.opts).0.into_iter().map(std::ffi::OsString::from));
    args.extend(["-f".into(), out.clone().into_os_string(), "-C".into(), parent.clone().into_os_string()]);
    // Items from other folders go in by their full path.
    for f in &job.files {
        match f.strip_prefix(&parent) {
            Ok(rel) => args.push(rel.as_os_str().to_owned()),
            Err(_) => args.push(f.as_os_str().to_owned()),
        }
    }
    let refs: Vec<&std::ffi::OsStr> = args.iter().map(|a| a.as_os_str()).collect();
    let shown: Vec<String> = args.iter().map(|a| a.to_string_lossy().into_owned()).collect();
    record(p, "tar", &shown);
    fetch::tar(&refs)?;
    finish(dir, 1, &[])
}

fn unzip(job: &Job, p: &Shared) -> Result<Done, String> {
    let dir = out_dir(job);
    let (mut made, mut failed) = (0, Vec::new());
    for (i, f) in job.files.iter().enumerate() {
        say(p, i as f32 / job.files.len() as f32, format!("Unpacking {}", name(f)));
        let into = free_name(&dir, stem(f).trim_end_matches(".tar"), "");
        let _ = std::fs::create_dir_all(&into);
        match fetch::tar(&["-x".as_ref(), "-f".as_ref(), f.as_os_str(), "-C".as_ref(), into.as_os_str()]) {
            Ok(()) => made += 1,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&into);
                failed.push(format!("{}: {e}", name(f)));
            }
        }
    }
    finish(dir, made, &failed)
}

/// "1-3, 5, 8-z" in qpdf's form ("1-3,5,8-z"), checked.
fn page_ranges(s: &str) -> Result<String, String> {
    let parts: Vec<String> =
        s.split([',', ' ', ';']).filter(|p| !p.is_empty()).map(|p| p.trim().to_lowercase()).collect();
    let ok = |v: &str| v == "z" || v.strip_prefix('r').unwrap_or(v).parse::<u32>().is_ok_and(|n| n > 0);
    for part in &parts {
        let good = match part.split_once('-') {
            Some((a, b)) => ok(a) && ok(b),
            None => ok(part),
        };
        if !good {
            return Err(format!("\u{201c}{part}\u{201d} isn't a page or range (try 1-3, 5, 8-z)"));
        }
    }
    if parts.is_empty() {
        return Err("Type the pages, like 1-3, 5, 8-z (z is the last page)".into());
    }
    Ok(parts.join(","))
}

fn qpdf(args: &[std::ffi::OsString]) -> Result<(), String> {
    let exe = fetch::find(Prog::Qpdf).ok_or("qpdf isn't here yet")?;
    let out = quiet(&exe).args(args).output().map_err(|e| e.to_string())?;
    // 3 is "worked, with warnings".
    match out.status.code() {
        Some(0) | Some(3) => Ok(()),
        _ => Err(String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or("qpdf failed").to_string()),
    }
}

fn pdf(job: &Job, p: &Shared) -> Result<Done, String> {
    let dir = out_dir(job);
    let first = job.files.first().ok_or("Add a PDF")?;
    let os = |s: &str| std::ffi::OsString::from(s);
    match job.tool {
        "pdf-merge" => {
            say(p, -1.0, format!("Merging {} PDFs", job.files.len()));
            let out = free_name(&dir, &format!("{} (merged)", stem(first)), "pdf");
            let mut a = vec![os("--empty"), os("--pages")];
            a.extend(job.files.iter().map(|f| f.clone().into_os_string()));
            a.extend([os("--"), out.into_os_string()]);
            qpdf(&a)?;
            finish(dir, 1, &[])
        }
        "pdf-split" => {
            let (mut made, mut failed) = (0, Vec::new());
            let per = job.opt("per").trim().parse::<u32>().unwrap_or(1).max(1);
            for f in &job.files {
                say(p, -1.0, format!("Splitting {}", name(f)));
                let pattern = dir.join(format!("{} page %d.pdf", stem(f)));
                match qpdf(&[os(&format!("--split-pages={per}")), f.clone().into_os_string(), pattern.into_os_string()])
                {
                    Ok(()) => made += 1,
                    Err(e) => failed.push(format!("{}: {e}", name(f))),
                }
            }
            finish(dir, made, &failed)
        }
        _ => {
            let ranges = page_ranges(job.opt("pages"))?;
            say(p, -1.0, format!("Working on {}", name(first)));
            let out = free_name(&dir, &format!("{} (edited)", stem(first)), "pdf");
            let a = match job.opt("action") {
                "rotate" => {
                    vec![first.clone().into_os_string(), out.into_os_string(), os(&format!("--rotate=+90:{ranges}"))]
                }
                "drop" => {
                    let drop: Vec<String> = ranges.split(',').map(|r| format!("x{r}")).collect();
                    vec![
                        first.clone().into_os_string(),
                        os("--pages"),
                        os("."),
                        os(&format!("1-z,{}", drop.join(","))),
                        os("--"),
                        out.into_os_string(),
                    ]
                }
                _ => vec![
                    first.clone().into_os_string(),
                    os("--pages"),
                    os("."),
                    os(&ranges),
                    os("--"),
                    out.into_os_string(),
                ],
            };
            qpdf(&a)?;
            finish(dir, 1, &[])
        }
    }
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Bold, italics, code, links and pictures within a line of Markdown.
fn md_inline(s: &str) -> String {
    let mut out = String::new();
    let c: Vec<char> = s.chars().collect();
    let mut i = 0;
    let find = |from: usize, pat: &[char]| (from..c.len()).find(|&j| c[j..].starts_with(pat));
    while i < c.len() {
        if c[i] == '`' {
            if let Some(end) = find(i + 1, &['`']) {
                out.push_str(&format!("<code>{}</code>", html_escape(&c[i + 1..end].iter().collect::<String>())));
                i = end + 1;
                continue;
            }
        }
        let image = c[i] == '!' && c.get(i + 1) == Some(&'[');
        if c[i] == '[' || image {
            let open = if image { i + 1 } else { i };
            if let Some(close) = find(open + 1, &[']', '(']) {
                if let Some(end) = find(close + 2, &[')']) {
                    let text: String = c[open + 1..close].iter().collect();
                    let url: String = c[close + 2..end].iter().collect();
                    let url = html_escape(url.split_whitespace().next().unwrap_or(""));
                    if image {
                        out.push_str(&format!("<img src=\"{url}\" alt=\"{}\">", html_escape(&text)));
                    } else {
                        out.push_str(&format!("<a href=\"{url}\">{}</a>", md_inline(&text)));
                    }
                    i = end + 1;
                    continue;
                }
            }
        }
        for (mark, tag) in [(&['*', '*'][..], "strong"), (&['_', '_'][..], "strong"), (&['~', '~'][..], "del")] {
            if c[i..].starts_with(mark) {
                if let Some(end) = find(i + 2, mark) {
                    out.push_str(&format!("<{tag}>{}</{tag}>", md_inline(&c[i + 2..end].iter().collect::<String>())));
                    i = end + 2;
                    break;
                }
            }
        }
        if i >= c.len() {
            break;
        }
        if (c[i] == '*' || c[i] == '_') && c.get(i + 1).is_some_and(|n| !n.is_whitespace()) {
            if let Some(end) = find(i + 1, &[c[i]]) {
                if end > i + 1 {
                    out.push_str(&format!("<em>{}</em>", md_inline(&c[i + 1..end].iter().collect::<String>())));
                    i = end + 1;
                    continue;
                }
            }
        }
        match c[i] {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            ch => out.push(ch),
        }
        i += 1;
    }
    out
}

/// Markdown as an HTML page (headings, lists, quotes, code, tables, links, pictures).
pub fn markdown_html(md: &str, title: &str, base: &str) -> String {
    let mut body = String::new();
    let mut para: Vec<String> = Vec::new();
    let mut list: Option<&str> = None;
    let mut lines = md.lines().peekable();
    let flush = |body: &mut String, para: &mut Vec<String>| {
        if !para.is_empty() {
            body.push_str(&format!("<p>{}</p>\n", md_inline(&para.join(" "))));
            para.clear();
        }
    };
    let close_list = |body: &mut String, list: &mut Option<&str>| {
        if let Some(tag) = list.take() {
            body.push_str(&format!("</{tag}>\n"));
        }
    };
    while let Some(line) = lines.next() {
        let t = line.trim();
        if t.starts_with("```") || t.starts_with("~~~") {
            flush(&mut body, &mut para);
            close_list(&mut body, &mut list);
            let mut code = String::new();
            for l in lines.by_ref() {
                if l.trim().starts_with("```") || l.trim().starts_with("~~~") {
                    break;
                }
                code.push_str(&html_escape(l));
                code.push('\n');
            }
            body.push_str(&format!("<pre><code>{code}</code></pre>\n"));
            continue;
        }
        if t.is_empty() {
            flush(&mut body, &mut para);
            close_list(&mut body, &mut list);
            continue;
        }
        let hashes = t.chars().take_while(|&c| c == '#').count();
        if (1..=6).contains(&hashes) && t[hashes..].starts_with(' ') {
            flush(&mut body, &mut para);
            close_list(&mut body, &mut list);
            body.push_str(&format!("<h{hashes}>{}</h{hashes}>\n", md_inline(t[hashes..].trim().trim_end_matches('#'))));
            continue;
        }
        if t.len() >= 3 && (t.chars().all(|c| c == '-') || t.chars().all(|c| c == '*') || t.chars().all(|c| c == '_')) {
            flush(&mut body, &mut para);
            close_list(&mut body, &mut list);
            body.push_str("<hr>\n");
            continue;
        }
        if let Some(q) = t.strip_prefix('>') {
            flush(&mut body, &mut para);
            close_list(&mut body, &mut list);
            body.push_str(&format!("<blockquote>{}</blockquote>\n", md_inline(q.trim())));
            continue;
        }
        if t.starts_with('|') && lines.peek().is_some_and(|n| n.trim().starts_with('|') && n.contains("--")) {
            flush(&mut body, &mut para);
            close_list(&mut body, &mut list);
            let cells = |l: &str| -> Vec<String> {
                l.trim().trim_matches('|').split('|').map(|c| md_inline(c.trim())).collect()
            };
            body.push_str("<table><tr>");
            for c in cells(t) {
                body.push_str(&format!("<th>{c}</th>"));
            }
            body.push_str("</tr>\n");
            lines.next();
            while lines.peek().is_some_and(|n| n.trim().starts_with('|')) {
                body.push_str("<tr>");
                for c in cells(lines.next().unwrap_or("")) {
                    body.push_str(&format!("<td>{c}</td>"));
                }
                body.push_str("</tr>\n");
            }
            body.push_str("</table>\n");
            continue;
        }
        let bullet = ["- ", "* ", "+ "].iter().find_map(|b| t.strip_prefix(b));
        let numbered = t.split_once(". ").filter(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
        if let Some(item) = bullet.or(numbered.map(|(_, rest)| rest)) {
            flush(&mut body, &mut para);
            let tag = if bullet.is_some() { "ul" } else { "ol" };
            if list != Some(tag) {
                close_list(&mut body, &mut list);
                body.push_str(&format!("<{tag}>\n"));
                list = Some(tag);
            }
            let item = match item.strip_prefix("[ ] ").or(item.strip_prefix("[x] ")) {
                Some(rest) => format!("{} {}", if item.starts_with("[x]") { "\u{2611}" } else { "\u{2610}" }, rest),
                None => item.to_string(),
            };
            body.push_str(&format!("<li>{}</li>\n", md_inline(&item)));
            continue;
        }
        close_list(&mut body, &mut list);
        para.push(t.to_string());
    }
    flush(&mut body, &mut para);
    close_list(&mut body, &mut list);
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><base href=\"{base}\"><title>{}</title><style>\
body{{font-family:'Segoe UI',system-ui,sans-serif;font-size:11pt;line-height:1.55;color:#1a1a1a;max-width:46em;margin:0 auto;padding:0 1em}}\
h1,h2,h3,h4{{line-height:1.25;margin:1.4em 0 .5em}}h1{{font-size:1.9em;border-bottom:1px solid #ddd;padding-bottom:.25em}}\
h2{{font-size:1.45em;border-bottom:1px solid #eee;padding-bottom:.2em}}code{{font-family:Consolas,monospace;background:#f3f3f3;padding:.1em .3em;border-radius:3px;font-size:.92em}}\
pre{{background:#f6f6f6;padding:.8em 1em;border-radius:6px;overflow-x:auto}}pre code{{background:none;padding:0}}\
blockquote{{margin:0;padding:0 1em;color:#555;border-left:4px solid #ddd}}table{{border-collapse:collapse}}\
th,td{{border:1px solid #ccc;padding:.35em .7em}}th{{background:#f3f3f3}}img{{max-width:100%}}a{{color:#0b62c4}}\
hr{{border:0;border-top:1px solid #ddd;margin:1.6em 0}}@page{{margin:18mm}}</style></head><body>\n{body}</body></html>",
        html_escape(title)
    )
}

fn edge() -> Option<PathBuf> {
    let candidates = [
        std::env::var("ProgramFiles(x86)").ok(),
        std::env::var("ProgramFiles").ok(),
        std::env::var("LOCALAPPDATA").ok(),
    ];
    candidates
        .into_iter()
        .flatten()
        .map(|b| PathBuf::from(b).join("Microsoft\\Edge\\Application\\msedge.exe"))
        .find(|p| p.is_file())
}

fn file_url(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    let enc: String = s
        .chars()
        .map(|c| match c {
            ' ' => "%20".to_string(),
            '#' => "%23".to_string(),
            '%' => "%25".to_string(),
            c => c.to_string(),
        })
        .collect();
    format!("file:///{enc}")
}

fn md_to_pdf(job: &Job, p: &Shared) -> Result<Done, String> {
    let edge = edge().ok_or("Markdown to PDF prints with Microsoft Edge, which isn't installed")?;
    let dir = out_dir(job);
    let (mut made, mut failed) = (0, Vec::new());
    let profile = std::env::temp_dir().join("cascade-tools-edge");
    for (i, f) in job.files.iter().enumerate() {
        say(p, i as f32 / job.files.len() as f32, format!("Printing {}", name(f)));
        let r = (|| -> Result<(), String> {
            let md = std::fs::read_to_string(f).map_err(|e| e.to_string())?;
            let base = f.parent().map(|d| file_url(d) + "/").unwrap_or_default();
            let html = std::env::temp_dir().join(format!("cascade-md-{}-{i}.html", std::process::id()));
            std::fs::write(&html, markdown_html(&md, &stem(f), &base)).map_err(|e| e.to_string())?;
            let out = free_name(&dir, &stem(f), "pdf");
            let status = quiet(&edge)
                .arg("--headless")
                .arg("--disable-gpu")
                .arg("--no-pdf-header-footer")
                .arg("--print-to-pdf-no-header")
                .arg(format!("--user-data-dir={}", profile.display()))
                .arg(format!("--print-to-pdf={}", out.display()))
                .arg(file_url(&html))
                .status()
                .map_err(|e| e.to_string());
            let _ = std::fs::remove_file(&html);
            status?;
            if out.is_file() {
                Ok(())
            } else {
                Err("Edge didn't make the PDF".into())
            }
        })();
        match r {
            Ok(()) => made += 1,
            Err(e) => failed.push(format!("{}: {e}", name(f))),
        }
    }
    finish(dir, made, &failed)
}

fn checksum(job: &Job, p: &Shared) -> Result<Done, String> {
    use sha2::Digest;
    let want = job.opt("compare").trim().to_lowercase();
    let mut text = String::new();
    let mut matched = false;
    for (i, f) in job.files.iter().enumerate() {
        let size = std::fs::metadata(f).map(|m| m.len()).unwrap_or(0).max(1);
        let mut file = std::fs::File::open(f).map_err(|e| format!("{}: {e}", name(f)))?;
        let (mut md5, mut sha1, mut sha256, mut sha512) =
            (md5::Md5::new(), sha1::Sha1::new(), sha2::Sha256::new(), sha2::Sha512::new());
        let mut buf = vec![0u8; 1 << 20];
        let mut read = 0u64;
        loop {
            if cancelled(p) {
                return Err("Stopped".into());
            }
            let n = file.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            read += n as u64;
            md5.update(&buf[..n]);
            sha1.update(&buf[..n]);
            sha256.update(&buf[..n]);
            sha512.update(&buf[..n]);
            let whole = (i as f32 + read as f32 / size as f32) / job.files.len() as f32;
            say(p, whole, format!("Reading {}", name(f)));
        }
        let hex = |b: &[u8]| b.iter().map(|v| format!("{v:02x}")).collect::<String>();
        let sums = [
            ("MD5", hex(&md5.finalize())),
            ("SHA-1", hex(&sha1.finalize())),
            ("SHA-256", hex(&sha256.finalize())),
            ("SHA-512", hex(&sha512.finalize())),
        ];
        text.push_str(&format!("{}\r\n", name(f)));
        for (n, h) in &sums {
            let mark = if !want.is_empty() && *h == want {
                matched = true;
                "   \u{2714} matches"
            } else {
                ""
            };
            text.push_str(&format!("{n}: {h}{mark}\r\n"));
        }
        text.push_str("\r\n");
    }
    let summary = match (want.is_empty(), matched) {
        (true, _) => "Done".to_string(),
        (false, true) => "\u{2714} It matches the checksum you gave".to_string(),
        (false, false) => "\u{2716} None of them match the checksum you gave".to_string(),
    };
    Ok(Done { folder: None, text: Some(text.trim_end().to_string()), summary, ..Default::default() })
}

fn walk(dir: &Path, out: &mut Vec<(PathBuf, u64)>, p: &Shared) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        if cancelled(p) {
            return;
        }
        let Ok(t) = e.file_type() else { continue };
        if t.is_symlink() {
            continue;
        }
        if t.is_dir() {
            walk(&e.path(), out, p);
        } else if let Ok(m) = e.metadata() {
            if m.len() > 0 {
                out.push((e.path(), m.len()));
            }
        }
    }
}

fn file_hash(path: &Path, limit: Option<u64>) -> Option<[u8; 32]> {
    use sha2::Digest;
    let mut f = std::fs::File::open(path).ok()?;
    let mut h = sha2::Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut left = limit.unwrap_or(u64::MAX);
    while left > 0 {
        let want = buf.len().min(left.min(usize::MAX as u64) as usize);
        let n = f.read(&mut buf[..want]).ok()?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        left -= n as u64;
    }
    Some(h.finalize().into())
}

/// Sends files to the Recycle Bin (so they can be put back).
fn recycle(paths: &[PathBuf]) -> bool {
    use windows::Win32::UI::Shell::*;
    let mut from: Vec<u16> = Vec::new();
    for p in paths {
        from.extend(p.as_os_str().to_string_lossy().encode_utf16());
        from.push(0);
    }
    from.push(0);
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: windows::core::PCWSTR(from.as_ptr()),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI).0 as u16,
        ..Default::default()
    };
    unsafe { SHFileOperationW(&mut op) == 0 }
}

fn duplicates(job: &Job, p: &Shared) -> Result<Done, String> {
    let root = job.files.first().ok_or("Pick a folder")?;
    say(p, -1.0, "Listing files");
    let mut files = Vec::new();
    walk(root, &mut files, p);
    let mut by_size: HashMap<u64, Vec<PathBuf>> = HashMap::new();
    for (path, size) in files {
        by_size.entry(size).or_default().push(path);
    }
    let candidates: Vec<(u64, Vec<PathBuf>)> = by_size.into_iter().filter(|(_, v)| v.len() > 1).collect();
    let total = candidates.len().max(1);
    let mut groups: Vec<(u64, Vec<PathBuf>)> = Vec::new();
    for (i, (size, paths)) in candidates.into_iter().enumerate() {
        if cancelled(p) {
            return Err("Stopped".into());
        }
        say(p, i as f32 / total as f32, "Comparing files of the same size");
        // The first 64 KB first, then the whole of those still alike.
        let mut quick: HashMap<[u8; 32], Vec<PathBuf>> = HashMap::new();
        for path in paths {
            if let Some(h) = file_hash(&path, Some(65_536)) {
                quick.entry(h).or_default().push(path);
            }
        }
        for same in quick.into_values().filter(|v| v.len() > 1) {
            let mut full: HashMap<[u8; 32], Vec<PathBuf>> = HashMap::new();
            for path in same {
                let h = if size <= 65_536 { file_hash(&path, Some(65_536)) } else { file_hash(&path, None) };
                if let Some(h) = h {
                    full.entry(h).or_default().push(path);
                }
            }
            groups.extend(full.into_values().filter(|v| v.len() > 1).map(|v| (size, v)));
        }
    }
    if groups.is_empty() {
        return Ok(Done {
            folder: None,
            text: None,
            summary: "No duplicates: every file is one of a kind".into(),
            ..Default::default()
        });
    }
    groups.sort_by_key(|g| std::cmp::Reverse(g.0 * g.1.len() as u64));
    let wasted: u64 = groups.iter().map(|(s, v)| s * (v.len() as u64 - 1)).sum();
    let mut text = String::new();
    let mut extras = Vec::new();
    for (size, mut paths) in groups.clone() {
        // Keep the oldest copy.
        paths.sort_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok());
        text.push_str(&format!("{} \u{d7} {}\r\n", paths.len(), crate::appwin::size_text(size)));
        for (j, path) in paths.iter().enumerate() {
            text.push_str(&format!("  {}{}\r\n", path.display(), if j == 0 { "   (kept)" } else { "" }));
        }
        text.push_str("\r\n");
        extras.extend(paths.into_iter().skip(1));
    }
    let mut summary =
        format!("{} sets of duplicates, {} of extra copies", groups.len(), crate::appwin::size_text(wasted));
    if job.opt("action") == "recycle" {
        say(p, -1.0, "Sending the extra copies to the Recycle Bin");
        if recycle(&extras) {
            summary = format!(
                "Sent {} extra copies to the Recycle Bin ({} freed)",
                extras.len(),
                crate::appwin::size_text(wasted)
            );
        } else {
            summary.push_str(". Couldn't recycle them");
        }
    }
    Ok(Done { folder: None, text: Some(text.trim_end().to_string()), summary, ..Default::default() })
}

/// What Rename files would call each file: (the file, its new name).
pub fn rename_plan(files: &[PathBuf], opts: &HashMap<&'static str, String>) -> Vec<(PathBuf, String)> {
    let o = |k: &str| opts.get(k).map_or("", |s| s.as_str());
    let pattern = if o("pattern").trim().is_empty() { "{name}" } else { o("pattern") };
    let start = o("start").trim().parse::<u64>().unwrap_or(1);
    let digits = (start + files.len() as u64).to_string().len().max(2);
    files
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let mut base = stem(f);
            if !o("find").is_empty() {
                base = base.replace(o("find"), o("replace"));
            }
            let date = std::fs::metadata(f)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| {
                    let days = d.as_secs() as i64 / 86_400;
                    let (y, m, dd) = civil(days);
                    format!("{y:04}-{m:02}-{dd:02}")
                })
                .unwrap_or_default();
            let new = pattern
                .replace("{name}", &base)
                .replace("{n}", &format!("{:0digits$}", start + i as u64))
                .replace("{date}", &date);
            let new: String = new.chars().filter(|c| !"\\/:*?\"<>|".contains(*c)).collect();
            let e = f.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
            (f.clone(), format!("{}{e}", new.trim()))
        })
        .collect()
}

fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

fn rename(job: &Job, p: &Shared) -> Result<Done, String> {
    let plan = rename_plan(&job.files, &job.opts);
    let mut failed = Vec::new();
    // Through a temporary name first, so swapping two names works.
    let mut moved = Vec::new();
    for (i, (from, to)) in plan.iter().enumerate() {
        say(p, i as f32 / plan.len() as f32 * 0.5, format!("Renaming {}", name(from)));
        if name(from) == *to {
            continue;
        }
        let target = from.with_file_name(to);
        if target.exists() && !plan.iter().any(|(f, _)| *f == target) {
            failed.push(format!("{to} is taken"));
            continue;
        }
        let tmp = from.with_file_name(format!(".cascade-rename-{i}-{}", std::process::id()));
        match std::fs::rename(from, &tmp) {
            Ok(()) => moved.push((tmp, target)),
            Err(e) => failed.push(format!("{}: {e}", name(from))),
        }
    }
    let mut done = 0;
    for (tmp, target) in moved {
        match std::fs::rename(&tmp, &target) {
            Ok(()) => done += 1,
            Err(e) => failed.push(format!("{}: {e}", name(&target))),
        }
    }
    let mut summary = format!("Renamed {done} file{}", if done == 1 { "" } else { "s" });
    if !failed.is_empty() {
        summary.push_str(&format!("; {} didn't: {}", failed.len(), failed.join("; ")));
    }
    Ok(Done {
        folder: job.files.first().and_then(|f| f.parent()).map(Path::to_path_buf),
        text: None,
        summary,
        ..Default::default()
    })
}

// --------------------------------------------------------- audio, video --

/// How long a media file is, from FFmpeg's look at it.
fn duration(ff: &Path, file: &Path) -> Option<f64> {
    let out = quiet(ff).arg("-hide_banner").arg("-i").arg(file).output().ok()?;
    let err = String::from_utf8_lossy(&out.stderr);
    let at = err.find("Duration: ")? + 10;
    parse_time(err[at..].split(',').next()?)
}

/// Runs FFmpeg with `args`, following its progress through a file `length` seconds long.
fn ffmpeg(args: &[std::ffi::OsString], length: Option<f64>, label: &str, p: &Shared) -> Result<(), String> {
    let ff = fetch::find(Prog::Ffmpeg).ok_or("FFmpeg isn't here yet")?;
    // What's run, as it would be typed (without the progress plumbing).
    let typed: Vec<String> = args.iter().map(|a| a.to_string_lossy().into_owned()).collect();
    record(p, "ffmpeg", &typed);
    let mut child = quiet(&ff)
        .args(["-hide_banner", "-loglevel", "error", "-nostats", "-progress", "pipe:1", "-y"])
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .stdin(std::process::Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut stderr = child.stderr.take();
    let errors = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(e) = stderr.as_mut() {
            let _ = e.read_to_string(&mut s);
        }
        s
    });
    if let Some(out) = child.stdout.take() {
        for line in std::io::BufReader::new(out).lines().map_while(Result::ok) {
            if cancelled(p) {
                let _ = child.kill();
                break;
            }
            if let Some(us) = line.strip_prefix("out_time_us=").or(line.strip_prefix("out_time_ms=")) {
                if let (Ok(us), Some(len)) = (us.trim().parse::<f64>(), length) {
                    say(p, (us / 1e6 / len).clamp(0.0, 1.0) as f32, label);
                }
            }
        }
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    let errors = errors.join().unwrap_or_default();
    if cancelled(p) {
        return Err("Stopped".into());
    }
    if status.success() {
        Ok(())
    } else {
        Err(errors.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("FFmpeg failed").trim().to_string())
    }
}

fn media(job: &Job, p: &Shared) -> Result<Done, String> {
    let ff = fetch::find(Prog::Ffmpeg).ok_or("FFmpeg isn't here yet")?;
    let dir = out_dir(job);
    let (mut made, mut failed, mut details) = (0, Vec::new(), Vec::new());
    let n = job.files.len();
    for (i, file) in job.files.iter().enumerate() {
        if cancelled(p) {
            break;
        }
        let label = if n > 1 { format!("{} ({}/{n})", name(file), i + 1) } else { name(file) };
        step(p, i, n);
        say(p, 0.0, label.clone());
        let mut fell_back = false;
        let r = (|| -> Result<PathBuf, String> {
            let length = duration(&ff, file);
            let os = |s: &str| std::ffi::OsString::from(s);
            let oss = |v: &[String]| v.iter().map(|s| os(s)).collect::<Vec<_>>();
            // Before -i (where to start), after it (the settings), and the
            // same with the GPU decoding: its own words before -i and its
            // own settings after.
            let mut pre: Vec<std::ffi::OsString> = Vec::new();
            let mut post: Vec<std::ffi::OsString> = Vec::new();
            let mut gpu: Option<(Vec<String>, Vec<std::ffi::OsString>)> = None;
            let start = parse_time(job.opt("start"));
            let end = parse_time(job.opt("end"));
            let mut span = length;
            let out: PathBuf = match job.tool {
                "convert-audio" | "extract-audio" => {
                    let e = job.opt("format");
                    post.push(os("-vn"));
                    post.extend(oss(&plan::audio(e, &job.opts).0));
                    free_name(&dir, &stem(file), e)
                }
                "trim-audio" | "trim-video" => {
                    if let Some(s) = start {
                        pre.extend([os("-ss"), os(&s.to_string())]);
                    }
                    if let Some(e) = end {
                        pre.extend([os("-to"), os(&e.to_string())]);
                    }
                    span = match (end.or(length), start) {
                        (Some(e), s) => Some(e - s.unwrap_or(0.0)),
                        _ => None,
                    };
                    if job.tool == "trim-video" && job.opt("mode") == "exact" {
                        let e = plan::video("trim-video", &job.opts, length, true)?;
                        post.extend(oss(&e.args));
                        gpu = e.gpu.map(|g| (g.input, oss(&g.args)));
                    } else if job.tool == "trim-video" {
                        post.extend(["-c", "copy", "-avoid_negative_ts", "make_zero"].map(os));
                    }
                    free_name(&dir, &format!("{} (trimmed)", stem(file)), &ext(file))
                }
                "convert-video" | "compress-video" => {
                    // The same settings the window described (a preset, or what Advanced changed).
                    let e = plan::video(job.tool, &job.opts, length, true)?;
                    post.extend(oss(&e.args));
                    gpu = e.gpu.map(|g| (g.input, oss(&g.args)));
                    if job.tool == "compress-video" {
                        free_name(&dir, &format!("{} (small)", stem(file)), &e.ext)
                    } else {
                        free_name(&dir, &stem(file), &e.ext)
                    }
                }
                "gif" => {
                    let s = start.unwrap_or(0.0);
                    let len = parse_time(job.opt("length")).unwrap_or(5.0).clamp(0.5, 60.0);
                    span = Some(len);
                    pre.extend([os("-ss"), os(&s.to_string()), os("-t"), os(&len.to_string())]);
                    let g = plan::gif(&job.opts);
                    post.extend([os("-vf"), os(&g.filter), os("-loop"), os(g.looping)]);
                    if g.decode != plan::Decode::Cpu {
                        gpu = Some((g.decode.input(), post.clone()));
                    }
                    free_name(&dir, &stem(file), "gif")
                }
                "frames" => {
                    let sub = free_name(&dir, &stem(file), "");
                    std::fs::create_dir_all(&sub).map_err(|e| e.to_string())?;
                    match job.opt("every") {
                        "all" => {}
                        "scene" => post.extend(["-vf", "select='gt(scene,0.35)'", "-fps_mode", "vfr"].map(os)),
                        r => post.extend([os("-vf"), os(&format!("fps={r}"))]),
                    }
                    if job.opt("format") == "jpg" {
                        post.extend(["-q:v", "2"].map(os));
                    }
                    let d = plan::Decode::plain(&job.opts);
                    if d != plan::Decode::Cpu {
                        gpu = Some((d.input(), post.clone()));
                    }
                    sub.join(format!("frame %05d.{}", if job.opt("format") == "jpg" { "jpg" } else { "png" }))
                }
                _ => return Err("unknown".into()),
            };
            let run = |input: &[String], after: &[std::ffi::OsString]| {
                let mut a = pre.clone();
                a.extend(oss(input));
                a.extend([os("-i"), file.clone().into_os_string()]);
                a.extend(after.iter().cloned());
                a.push(out.clone().into_os_string());
                ffmpeg(&a, span, &label, p)
            };
            // The GPU first; if it can't decode this file (or its frames
            // won't go through), the processor does it all again.
            if let Some((input, after)) = &gpu {
                match run(input, after) {
                    Ok(()) => return Ok(out),
                    Err(e) if e == "Stopped" => return Err(e),
                    Err(_) => {
                        fell_back = true;
                        say(p, 0.0, format!("{label} (decoding on the processor)"));
                    }
                }
            }
            run(&[], &post)?;
            Ok(out)
        })();
        if fell_back && r.is_ok() {
            details.push(format!("{}: the GPU couldn't decode it, so the processor did", name(file)));
        }
        match r {
            Ok(out) => {
                made += 1;
                if matches!(job.tool, "compress-video" | "convert-video" | "convert-audio" | "extract-audio") {
                    let size = |f: &Path| std::fs::metadata(f).map(|m| m.len()).ok();
                    if let (Some(before), Some(after)) = (size(file), size(&out)) {
                        let change = if before > 0 {
                            let pc = (after as f64 / before as f64 - 1.0) * 100.0;
                            format!(" ({}{:.0}%)", if pc <= 0.0 { "\u{2212}" } else { "+" }, pc.abs())
                        } else {
                            String::new()
                        };
                        details.push(format!(
                            "{}: {} \u{2192} {}{change}",
                            name(file),
                            crate::appwin::size_text(before),
                            crate::appwin::size_text(after)
                        ));
                    }
                }
            }
            Err(e) => failed.push(format!("{}: {e}", name(file))),
        }
    }
    let mut d = finish(dir, made, &failed)?;
    d.details = details;
    Ok(d)
}

fn merge_video(job: &Job, p: &Shared) -> Result<Done, String> {
    let ff = fetch::find(Prog::Ffmpeg).ok_or("FFmpeg isn't here yet")?;
    if job.files.len() < 2 {
        return Err("Add two or more videos".into());
    }
    let dir = out_dir(job);
    let first = &job.files[0];
    let total: f64 = job.files.iter().filter_map(|f| duration(&ff, f)).sum();
    let os = |s: &str| std::ffi::OsString::from(s);
    let mut a: Vec<std::ffi::OsString> = Vec::new();
    let out = free_name(&dir, &format!("{} (merged)", stem(first)), "mp4");
    // Marks where each clip's decoding words go (before its -i); never passed to FFmpeg.
    const INPUT: &str = "\u{0}decode";
    let mut decode: Vec<String> = Vec::new();
    let list = std::env::temp_dir().join(format!("cascade-merge-{}.txt", std::process::id()));
    if job.opt("mode") == "fast" {
        // Same kind of clips: joined as they are, no re-encoding.
        let body: String =
            job.files.iter().map(|f| format!("file '{}'\n", f.to_string_lossy().replace('\'', "'\\''"))).collect();
        std::fs::write(&list, body).map_err(|e| e.to_string())?;
        a.extend(["-f", "concat", "-safe", "0", "-i"].map(os));
        a.push(list.clone().into_os_string());
        a.extend(["-c", "copy"].map(os));
    } else {
        // Any clips: each scaled and padded to one size, then joined. The
        // scaling is done in memory, so the GPU only decodes (frames come back).
        decode = plan::plan("merge-video", &job.opts)?.decode.input();
        let h: u32 = job.opt("height").parse().unwrap_or(1080);
        let w = h * 16 / 9;
        let mut filter = String::new();
        for (i, f) in job.files.iter().enumerate() {
            a.push(os(INPUT));
            a.extend([os("-i"), f.clone().into_os_string()]);
            filter.push_str(&format!(
                "[{i}:v]scale={w}:{h}:force_original_aspect_ratio=decrease,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2,setsar=1,fps=30[v{i}];[{i}:a]aresample=48000[a{i}];"
            ));
        }
        for i in 0..job.files.len() {
            filter.push_str(&format!("[v{i}][a{i}]"));
        }
        filter.push_str(&format!("concat=n={}:v=1:a=1[v][a]", job.files.len()));
        a.extend([os("-filter_complex"), os(&filter), os("-map"), os("[v]"), os("-map"), os("[a]")]);
        a.extend(plan::video("merge-video", &job.opts, None, true)?.args.iter().map(|s| os(s)));
    }
    a.push(out.into_os_string());
    let length = (total > 0.0).then_some(total);
    // With the GPU decoding each clip first, then (if that fails) the processor.
    let with = |input: &[String]| -> Vec<std::ffi::OsString> {
        a.iter()
            .flat_map(|x| match x.to_str() {
                Some(INPUT) => input.iter().map(|s| os(s)).collect(),
                _ => vec![x.clone()],
            })
            .collect()
    };
    let mut r = Err("Stopped".to_string());
    if !decode.is_empty() {
        r = ffmpeg(&with(&decode), length, "Merging", p);
        if r.is_err() && !cancelled(p) {
            say(p, 0.0, "Merging (decoding on the processor)");
        }
    }
    if r.is_err() && !cancelled(p) {
        r = ffmpeg(&with(&[]), length, "Merging", p);
    }
    let _ = std::fs::remove_file(&list);
    match r {
        Ok(()) => finish(dir, 1, &[]),
        Err(e) if job.opt("mode") == "fast" => {
            Err(format!("{e}. If the clips are from different cameras, pick Re-encode"))
        }
        Err(e) => Err(format!("{e}. Every clip needs a sound track for Re-encode")),
    }
}

fn transcribe(job: &Job, p: &Shared) -> Result<Done, String> {
    let whisper = fetch::find(Prog::Whisper).ok_or("Whisper isn't here yet")?;
    let dir = out_dir(job);
    let (mut made, mut failed) = (0, Vec::new());
    let mut text = String::new();
    for (i, file) in job.files.iter().enumerate() {
        let label = format!("Transcribing {}", name(file));
        say(p, -1.0, format!("Preparing {}", name(file)));
        let r = (|| -> Result<(), String> {
            // Whisper wants 16 kHz mono WAV.
            let wav = std::env::temp_dir().join(format!("cascade-whisper-{}-{i}.wav", std::process::id()));
            let os = |s: &str| std::ffi::OsString::from(s);
            let a = vec![
                os("-i"),
                file.clone().into_os_string(),
                os("-vn"),
                os("-ar"),
                os("16000"),
                os("-ac"),
                os("1"),
                os("-c:a"),
                os("pcm_s16le"),
                wav.clone().into_os_string(),
            ];
            ffmpeg(&a, None, "Preparing", p)?;
            say(p, -1.0, label.clone());
            let base = free_name(&dir, &stem(file), "");
            let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(8).to_string();
            let mut cmd = quiet(&whisper);
            cmd.arg("-m").arg(fetch::whisper_model()).arg("-f").arg(&wav).args([
                "-t",
                &threads,
                "-l",
                job.opt("language"),
            ]);
            if job.opt("mode") == "translate" {
                cmd.arg("-tr");
            }
            cmd.arg(if job.opt("output") == "srt" { "-osrt" } else { "-otxt" }).arg("-of").arg(&base);
            record(p, "whisper-cli", &args_of(&cmd));
            let out = cmd.output().map_err(|e| e.to_string());
            let _ = std::fs::remove_file(&wav);
            let out = out?;
            if !out.status.success() {
                return Err(String::from_utf8_lossy(&out.stderr)
                    .lines()
                    .last()
                    .unwrap_or("Whisper failed")
                    .to_string());
            }
            let made_file = base.with_extension(if job.opt("output") == "srt" { "srt" } else { "txt" });
            let made_file = if made_file.is_file() {
                made_file
            } else {
                PathBuf::from(format!("{}.{}", base.display(), if job.opt("output") == "srt" { "srt" } else { "txt" }))
            };
            if job.opt("output") != "srt" {
                if let Ok(t) = std::fs::read_to_string(&made_file) {
                    text.push_str(t.trim());
                    text.push_str("\r\n\r\n");
                }
            }
            Ok(())
        })();
        match r {
            Ok(()) => made += 1,
            Err(e) => failed.push(format!("{}: {e}", name(file))),
        }
    }
    let mut d = finish(dir, made, &failed)?;
    if !text.trim().is_empty() {
        d.text = Some(text.trim().to_string());
    }
    Ok(d)
}

fn download_video(job: &Job, p: &Shared) -> Result<Done, String> {
    let ytdlp = fetch::find(Prog::YtDlp).ok_or("yt-dlp isn't here yet")?;
    let url = job.opt("url").trim().to_string();
    if !url.starts_with("http") {
        return Err("Paste the video's link first".into());
    }
    let dir = out_dir(job);
    let mut cmd = quiet(&ytdlp);
    cmd.args(["--newline", "--no-playlist", "--restrict-filenames", "-P"]).arg(&dir).args(["-o", "%(title)s.%(ext)s"]);
    if let Some(ff) = fetch::find(Prog::Ffmpeg) {
        cmd.arg("--ffmpeg-location").arg(ff.parent().unwrap_or(&ff));
    }
    // One on PATH yt-dlp finds by itself; the fetched one it has to be told of.
    if let Some(deno) = fetch::find(Prog::Deno).filter(|d| d.starts_with(fetch::dir())) {
        let mut runtime = std::ffi::OsString::from("deno:");
        runtime.push(deno);
        cmd.arg("--js-runtimes").arg(runtime);
    }
    cmd.args(plan::download(&job.opts).0);
    cmd.arg(&url).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    record(p, "yt-dlp", &args_of(&cmd));
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let mut stderr = child.stderr.take();
    let errors = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(e) = stderr.as_mut() {
            let _ = e.read_to_string(&mut s);
        }
        s
    });
    say(p, -1.0, "Looking at the link");
    if let Some(out) = child.stdout.take() {
        for line in std::io::BufReader::new(out).lines().map_while(Result::ok) {
            if cancelled(p) {
                let _ = child.kill();
                break;
            }
            if let Some(rest) = line.strip_prefix("[download]") {
                if let Some(pc) = rest.split_whitespace().next().and_then(|v| v.strip_suffix('%')) {
                    if let Ok(v) = pc.parse::<f32>() {
                        say(p, v / 100.0, format!("Downloading: {}", rest.trim()));
                    }
                }
            } else if line.starts_with("[Merger]") || line.starts_with("[ExtractAudio]") {
                say(p, -1.0, "Putting it together");
            }
        }
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    let errors = errors.join().unwrap_or_default();
    if cancelled(p) {
        return Err("Stopped".into());
    }
    if !status.success() {
        return Err(errors.lines().rev().find(|l| l.contains("ERROR")).unwrap_or("yt-dlp failed").trim().to_string());
    }
    finish(dir, 1, &[])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(target_size("50%", 4000, 3000), Some((2000, 1500)));
        assert_eq!(target_size("1920", 4000, 3000), Some((1920, 1440)));
        assert_eq!(target_size("1920", 3000, 4000), Some((1440, 1920)));
        assert_eq!(target_size("800x600", 4000, 3000), Some((800, 600)));
        assert_eq!(target_size("big", 4000, 3000), None);
    }

    #[test]
    fn times_and_pages() {
        assert_eq!(parse_time("1:30"), Some(90.0));
        assert_eq!(parse_time("1:02:03.5"), Some(3723.5));
        assert_eq!(parse_time(""), None);
        assert_eq!(page_ranges("1-3, 5, 8-z").unwrap(), "1-3,5,8-z");
        assert!(page_ranges("1-x").is_err());
        assert!(page_ranges("").is_err());
    }

    #[test]
    fn markdown() {
        let h = markdown_html(
            "# Title\n\nSome **bold** and *it* `code`.\n\n- a\n- b\n\n| x | y |\n|---|---|\n| 1 | 2 |\n",
            "t",
            "",
        );
        assert!(h.contains("<h1>Title</h1>"));
        assert!(h.contains("<strong>bold</strong> and <em>it</em> <code>code</code>"));
        assert!(h.contains("<ul>\n<li>a</li>\n<li>b</li>\n</ul>"));
        assert!(h.contains("<th>x</th>") && h.contains("<td>2</td>"));
        assert!(md_inline("[link](https://x.org) <b>").contains("<a href=\"https://x.org\">link</a> &lt;b&gt;"));
    }

    #[test]
    fn pdf_is_well_formed() {
        let pdf = pdf_of_jpegs(&[(vec![0xFF, 0xD8, 0xFF, 0xD9], 100, 50)], "a4");
        assert!(pdf.starts_with(b"%PDF-1.4"));
        let find = |pat: &[u8]| pdf.windows(pat.len()).position(|w| w == pat);
        assert!(find(b"/Count 1").is_some());
        assert!(pdf.ends_with(b"%%EOF\n"));
        // The xref's offsets point at their objects.
        let xref = find(b"xref\n").unwrap();
        let table = String::from_utf8_lossy(&pdf[xref..]).into_owned();
        let first = table.lines().nth(3).unwrap()[..10].parse::<usize>().unwrap();
        assert!(pdf[first..].starts_with(b"1 0 obj"));
    }

    #[test]
    fn rename_plans() {
        let files = vec![PathBuf::from("IMG_001.jpg"), PathBuf::from("IMG_002.jpg")];
        let mut o = HashMap::new();
        o.insert("pattern", "Trip {n}".to_string());
        o.insert("start", "1".to_string());
        let plan = rename_plan(&files, &o);
        assert_eq!(plan[0].1, "Trip 01.jpg");
        assert_eq!(plan[1].1, "Trip 02.jpg");
        o.insert("pattern", "{name}".to_string());
        o.insert("find", "IMG_".to_string());
        o.insert("replace", "Photo ".to_string());
        assert_eq!(rename_plan(&files, &o)[1].1, "Photo 002.jpg");
    }
}

#[cfg(test)]
mod eta_tests {
    use super::*;

    #[test]
    fn waits_then_estimates() {
        let mut e = Eta::default();
        e.update(1.0, 0.1);
        assert!(e.left.is_none());
        e.update(10.0, 0.25);
        // 10 s for a quarter: 30 s to go.
        assert!((e.left.unwrap() - 30.0).abs() < 0.01);
    }

    #[test]
    fn smooths_and_counts_down() {
        let mut e = Eta::default();
        e.update(10.0, 0.25);
        e.update(11.0, 0.26);
        let l = e.left.unwrap();
        assert!(l < 30.0 && l > 27.0, "{l}");
    }

    #[test]
    fn restarts_when_it_goes_back() {
        let mut e = Eta::default();
        e.update(10.0, 0.5);
        e.update(12.0, 0.0);
        assert!(e.left.is_none());
    }

    #[test]
    fn words() {
        assert_eq!(left_text(12.0), "about 15 sec");
        assert_eq!(left_text(60.0), "about 1 min");
        assert_eq!(left_text(200.0), "about 3 min");
        assert_eq!(left_text(3900.0), "about 1 h 05 min");
    }
}
