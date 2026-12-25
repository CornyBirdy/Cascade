//! The big free programs some tools run, fetched the first time a tool needs
//! one (after asking), into %LOCALAPPDATA%\Cascade\Tools: FFmpeg for audio
//! and video, yt-dlp (with Deno) for downloading video, qpdf for PDFs, and whisper.cpp
//! with its speech model for transcribing. One already on the PC (on PATH)
//! is used instead. Cascade itself carries none of them.

use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Prog {
    Ffmpeg,
    YtDlp,
    /// The JavaScript runtime yt-dlp runs YouTube's player code with.
    Deno,
    Qpdf,
    Whisper,
}

impl Prog {
    pub fn name(self) -> &'static str {
        match self {
            Prog::Ffmpeg => "FFmpeg",
            Prog::YtDlp => "yt-dlp",
            Prog::Deno => "Deno",
            Prog::Qpdf => "qpdf",
            Prog::Whisper => "Whisper (whisper.cpp and its base speech model)",
        }
    }

    /// Roughly how much it downloads.
    pub fn size(self) -> &'static str {
        match self {
            Prog::Ffmpeg => "about 200 MB",
            Prog::YtDlp => "about 18 MB",
            Prog::Deno => "about 45 MB",
            Prog::Qpdf => "about 10 MB",
            Prog::Whisper => "about 150 MB",
        }
    }

    pub fn what(self) -> &'static str {
        match self {
            Prog::Ffmpeg => "the free audio and video converter most video apps are built on",
            Prog::YtDlp => "the free video downloader",
            Prog::Deno => "the free JavaScript engine yt-dlp needs for YouTube",
            Prog::Qpdf => "the free PDF toolkit",
            Prog::Whisper => "the free speech recogniser; it runs on this PC and nothing is uploaded",
        }
    }

    /// The program's file name.
    fn exe(self) -> &'static str {
        match self {
            Prog::Ffmpeg => "ffmpeg.exe",
            Prog::YtDlp => "yt-dlp.exe",
            Prog::Deno => "deno.exe",
            Prog::Qpdf => "qpdf.exe",
            Prog::Whisper => "whisper-cli.exe",
        }
    }
}

/// Where fetched programs live.
pub fn dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("Cascade").join("Tools")
}

/// The first file called `name` under `dir` (a few folders deep).
fn find_in(dir: &Path, name: &str, depth: u32) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut subdirs = Vec::new();
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            subdirs.push(p);
        } else if p.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(name)) {
            return Some(p);
        }
    }
    if depth == 0 {
        return None;
    }
    subdirs.into_iter().find_map(|d| find_in(&d, name, depth - 1))
}

fn on_path(exe: &str) -> Option<PathBuf> {
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .map(|d| d.join(exe))
        .find(|p| p.is_file())
}

/// The whisper.cpp speech model (multilingual "base").
pub fn whisper_model() -> PathBuf {
    dir().join("whisper").join("ggml-base.bin")
}

/// The program, if it's here.
pub fn find(p: Prog) -> Option<PathBuf> {
    let mine = dir().join(match p {
        Prog::Ffmpeg => "ffmpeg",
        Prog::YtDlp => "yt-dlp",
        Prog::Deno => "deno",
        Prog::Qpdf => "qpdf",
        Prog::Whisper => "whisper",
    });
    let found = find_in(&mine, p.exe(), 4).or_else(|| match p {
        // Older whisper.cpp builds call it main.exe.
        Prog::Whisper => find_in(&mine, "main.exe", 4),
        _ => on_path(p.exe()),
    });
    match p {
        Prog::Whisper => found.filter(|_| whisper_model().is_file()),
        _ => found,
    }
}

/// Runs `tar.exe` (in Windows since 2018; it reads ZIP, 7z, RAR and TAR) with `args`.
pub fn tar(args: &[&std::ffi::OsStr]) -> Result<(), String> {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    let tar = PathBuf::from(root).join("System32").join("tar.exe");
    if !tar.is_file() {
        return Err("Windows' tar.exe is missing (it comes with Windows 10 1803 and later)".into());
    }
    let out = crate::tools::jobs::quiet(&tar).args(args).output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(err.lines().last().unwrap_or("tar failed").trim().to_string())
    }
}

fn unpack(zip: &Path, into: &Path) -> Result<(), String> {
    let _ = std::fs::create_dir_all(into);
    tar(&["-x".as_ref(), "-f".as_ref(), zip.as_os_str(), "-C".as_ref(), into.as_os_str()])?;
    let _ = std::fs::remove_file(zip);
    Ok(())
}

/// The download link of the first asset `wanted` in GitHub's list of releases
/// (newest first).
fn pick_asset(releases: &serde_json::Value, wanted: impl Fn(&str) -> bool) -> Option<String> {
    releases
        .as_array()?
        .iter()
        .flat_map(|r| r["assets"].as_array().into_iter().flatten())
        .find(|a| a["name"].as_str().is_some_and(&wanted))
        .and_then(|a| a["browser_download_url"].as_str())
        .map(str::to_string)
}

/// The newest asset `wanted` among GitHub `repo`'s last `count` releases. Not
/// just the latest one: a release can be published before (or without) its
/// Windows files.
fn release_asset(repo: &str, count: u32, wanted: impl Fn(&str) -> bool) -> Result<String, String> {
    let url = format!("https://api.github.com/repos/{repo}/releases?per_page={count}");
    let r = crate::http::get(&url, &[("Accept", "application/vnd.github+json")], true).ok_or("No connection")?;
    if r.status != 200 {
        return Err(format!("GitHub said {}", r.status));
    }
    let v: serde_json::Value = serde_json::from_slice(&r.body).map_err(|e| e.to_string())?;
    pick_asset(&v, wanted).ok_or_else(|| format!("{repo} has no Windows download at the moment"))
}

/// FFmpeg's fixed link. BtbN's builds moved to this organisation in 2026.
const FFMPEG: &str =
    "https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip";

/// Fetches `p` (calling `progress(done, total)`), and says where it is.
pub fn fetch(p: Prog, progress: &dyn Fn(u64, u64)) -> Result<PathBuf, String> {
    let root = dir();
    std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    match p {
        Prog::Ffmpeg => {
            let zip = root.join("ffmpeg.zip");
            if let Err(e) = crate::http::download(FFMPEG, &zip, progress) {
                // The "latest" release is emptied and refilled with every
                // build; the dated ones keep their files.
                let url = release_asset("FFmpeg-Builds/FFmpeg-Builds", 10, |n| n.ends_with("-win64-gpl.zip"))
                    .map_err(|_| e)?;
                crate::http::download(&url, &zip, progress)?;
            }
            unpack(&zip, &root.join("ffmpeg"))?;
        }
        Prog::YtDlp => {
            let d = root.join("yt-dlp");
            let _ = std::fs::create_dir_all(&d);
            crate::http::download(
                "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe",
                &d.join("yt-dlp.exe"),
                progress,
            )?;
        }
        Prog::Deno => {
            let zip = root.join("deno.zip");
            crate::http::download(
                "https://github.com/denoland/deno/releases/latest/download/deno-x86_64-pc-windows-msvc.zip",
                &zip,
                progress,
            )?;
            unpack(&zip, &root.join("deno"))?;
        }
        Prog::Qpdf => {
            let url = release_asset("qpdf/qpdf", 10, |n| n.ends_with("msvc64.zip"))?;
            let zip = root.join("qpdf.zip");
            crate::http::download(&url, &zip, progress)?;
            unpack(&zip, &root.join("qpdf"))?;
        }
        Prog::Whisper => {
            let d = root.join("whisper");
            if find_in(&d, "whisper-cli.exe", 4).or_else(|| find_in(&d, "main.exe", 4)).is_none() {
                let zip = root.join("whisper.zip");
                let url = release_asset("ggml-org/whisper.cpp", 30, |n| n == "whisper-bin-x64.zip")?;
                crate::http::download(&url, &zip, progress)?;
                unpack(&zip, &d)?;
            }
            if !whisper_model().is_file() {
                let part = whisper_model().with_extension("part");
                crate::http::download(
                    "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base.bin",
                    &part,
                    progress,
                )?;
                std::fs::rename(&part, whisper_model()).map_err(|e| e.to_string())?;
            }
        }
    }
    find(p).ok_or_else(|| format!("{} downloaded, but {} wasn't in it", p.name(), p.exe()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newest_release_with_the_file() {
        let v = serde_json::json!([
            { "assets": [] },
            { "assets": [{ "name": "ffmpeg-N-2-win64-gpl-shared.zip", "browser_download_url": "shared" },
                         { "name": "ffmpeg-N-2-win64-gpl.zip", "browser_download_url": "new" }] },
            { "assets": [{ "name": "ffmpeg-N-1-win64-gpl.zip", "browser_download_url": "old" }] },
        ]);
        let gpl = |n: &str| n.ends_with("-win64-gpl.zip");
        assert_eq!(pick_asset(&v, gpl).as_deref(), Some("new"));
        assert_eq!(pick_asset(&v, |n| n == "missing.zip"), None);
    }
}
