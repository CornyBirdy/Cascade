//! What the audio, video and picture tools will do, worked out in one place.
//! A preset ("Smaller", "Medium", "Under 25 MB") is a set of real settings
//! (codec, quality, size, frame rate, sound); Advanced can change any of them,
//! and the job runs exactly what is described here, so the line the window
//! shows ("H.264 on the NVIDIA GPU, CQ 27, audio AAC 128 kbps, MP4") is what
//! happens. Nothing here touches Windows.

use std::collections::HashMap;

pub type Opts = HashMap<&'static str, String>;

fn get<'a>(o: &'a Opts, k: &str) -> &'a str {
    o.get(k).map_or("", |s| s.trim())
}

/// An Advanced choice or box: blank and "preset" mean leave it to the preset.
fn adv<'a>(o: &'a Opts, k: &str) -> Option<&'a str> {
    let v = get(o, k);
    (!v.is_empty() && v != "preset").then_some(v)
}

/// Words as typed, split on spaces, with "double quotes" holding words together.
pub fn split_args(s: &str) -> Vec<String> {
    let (mut out, mut cur, mut quoted, mut any) = (Vec::new(), String::new(), false, false);
    for c in s.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            c if c.is_whitespace() && !quoted => {
                if any {
                    out.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            c => {
                cur.push(c);
                any = true;
            }
        }
    }
    if any {
        out.push(cur);
    }
    out
}

/// A command as one line to read (and paste): words with spaces are quoted.
pub fn command_line(program: &str, args: &[String]) -> String {
    let mut s = program.to_string();
    for a in args {
        s.push(' ');
        if a.is_empty() || a.contains(char::is_whitespace) || a.contains('"') {
            s.push('"');
            s.push_str(&a.replace('"', "\\\""));
            s.push('"');
        } else {
            s.push_str(a);
        }
    }
    s
}

// ---------------------------------------------------------------- video --

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Codec {
    H264,
    Hevc,
    Av1,
    Vp9,
}

impl Codec {
    fn parse(s: &str) -> Option<Codec> {
        Some(match s {
            "h264" => Codec::H264,
            "hevc" => Codec::Hevc,
            "av1" => Codec::Av1,
            "vp9" => Codec::Vp9,
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            Codec::H264 => "H.264",
            Codec::Hevc => "H.265 (HEVC)",
            Codec::Av1 => "AV1",
            Codec::Vp9 => "VP9",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hw {
    Cpu,
    Nvenc,
    Qsv,
    Amf,
}

impl Hw {
    fn parse(s: &str) -> Hw {
        match s {
            "nvenc" => Hw::Nvenc,
            "qsv" => Hw::Qsv,
            "amf" => Hw::Amf,
            _ => Hw::Cpu,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Hw::Cpu => "the processor",
            Hw::Nvenc => "the NVIDIA GPU",
            Hw::Qsv => "the Intel GPU",
            Hw::Amf => "the AMD GPU",
        }
    }
}

/// Where the video is decoded (read back into pictures) before it is filtered
/// and encoded. On the GPU the processor is left free, which is what holds a
/// GPU encoder back when the processor decodes; if the GPU can't decode a
/// file, the job runs again with the processor decoding (see jobs.rs).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Decode {
    Cpu,
    /// NVIDIA's decoder (NVDEC).
    Cuda,
    /// Windows' own GPU decoding (Direct3D 11), on any GPU: Intel, AMD or NVIDIA.
    D3d11,
}

impl Decode {
    /// From Advanced's Decoding choice and the encoder picked: "With the
    /// encoder" decodes on the GPU when a GPU encodes.
    fn parse(o: &Opts, picked: Hw) -> Decode {
        match (adv(o, "adv_decode"), picked) {
            (Some("cpu"), _) => Decode::Cpu,
            (_, Hw::Nvenc) => Decode::Cuda,
            (Some("gpu"), _) | (_, Hw::Qsv | Hw::Amf) => Decode::D3d11,
            _ => Decode::Cpu,
        }
    }

    /// For tools with no encoder to follow (GIF, frames): the GPU unless Advanced says the processor.
    pub fn plain(o: &Opts) -> Decode {
        if adv(o, "adv_decode") == Some("cpu") {
            Decode::Cpu
        } else {
            Decode::D3d11
        }
    }

    /// What goes before -i. Frames are copied back to memory for the filters
    /// and encoder, and FFmpeg decodes on the processor by itself when the GPU
    /// doesn't know the codec.
    pub fn input(self) -> Vec<String> {
        match self {
            Decode::Cpu => Vec::new(),
            Decode::Cuda => s(&["-hwaccel", "cuda"]),
            Decode::D3d11 => s(&["-hwaccel", "d3d11va"]),
        }
    }

    /// A few words for the summary (None on the processor, which is the usual).
    pub fn said(self) -> Option<&'static str> {
        match self {
            Decode::Cpu => None,
            Decode::Cuda => Some("decoded on the NVIDIA GPU (the processor if it can't)"),
            Decode::D3d11 => Some("decoded on the GPU (the processor if it can't)"),
        }
    }
}

/// How the video's quality or size is set.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Rate {
    /// A preset's quality, in H.264 CRF terms; other codecs get their equivalent.
    Level(u32),
    /// A quality number for the chosen encoder as it is (lower is better).
    Crf(u32),
    /// A video bitrate in kbps.
    Kbps(u32),
    /// A file size in MB to fit in; the bitrate is worked out from the length.
    Size(f64),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Speed {
    Fast,
    Balanced,
    Slow,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Audio {
    Copy,
    Aac(u32),
    Opus(u32),
    Off,
}

#[derive(Clone, Debug)]
pub struct Plan {
    pub codec: Codec,
    pub hw: Hw,
    pub decode: Decode,
    pub rate: Rate,
    pub height: Option<u32>,
    pub fps: Option<u32>,
    pub speed: Speed,
    pub audio: Audio,
    /// "mp4", "mkv", "mov", "webm"; blank when the input's own kind is kept.
    pub container: String,
    /// The picture is copied, not re-encoded.
    pub copy: bool,
    pub extra: Vec<String>,
    /// A size target drops to 720p when it leaves too little bitrate.
    pub auto_small: bool,
    codec_set: bool,
}

/// What a video tool will make: the settings for FFmpeg (between the input
/// and the output file), a line saying what they are, and the file's kind.
#[derive(Debug)]
pub struct Encode {
    /// The settings with the processor decoding (and the fallback when the GPU can't).
    pub args: Vec<String>,
    pub summary: String,
    pub ext: String,
    /// GPU decoding, tried first: None when the processor decodes (or nothing is decoded).
    pub gpu: Option<Gpu>,
}

/// How to run with the GPU decoding.
#[derive(Debug)]
pub struct Gpu {
    /// Goes before -i.
    pub input: Vec<String>,
    /// Goes after it, in place of `Encode::args`.
    pub args: Vec<String>,
}

fn level_to_crf(codec: Codec, hw: Hw, level: u32) -> u32 {
    if hw != Hw::Cpu {
        return level;
    }
    match codec {
        Codec::H264 => level,
        Codec::Hevc => level + 4,
        Codec::Av1 => level + 9,
        Codec::Vp9 => level + 8,
    }
}

/// The starting point of `tool`, from its presets.
fn base(tool: &str, o: &Opts) -> Plan {
    let mut p = Plan {
        codec: Codec::H264,
        hw: Hw::parse(adv(o, "adv_encoder").unwrap_or_else(|| get(o, "encoder"))),
        decode: Decode::Cpu,
        rate: Rate::Level(20),
        height: None,
        fps: None,
        speed: Speed::Balanced,
        audio: Audio::Aac(192),
        container: "mp4".into(),
        copy: false,
        extra: Vec::new(),
        auto_small: false,
        codec_set: false,
    };
    match tool {
        "compress-video" => match get(o, "target") {
            "much" => {
                p.rate = Rate::Level(32);
                p.height = Some(720);
                p.audio = Audio::Aac(96);
            }
            t @ ("10" | "25" | "50") => {
                p.rate = Rate::Size(t.parse().unwrap_or(10.0));
                p.auto_small = true;
                p.audio = Audio::Aac(96);
            }
            _ => {
                p.rate = Rate::Level(27);
                p.audio = Audio::Aac(128);
            }
        },
        "convert-video" => match get(o, "format") {
            "mkv" => {
                p.container = "mkv".into();
                p.copy = true;
                p.audio = Audio::Copy;
            }
            "webm" => {
                p.container = "webm".into();
                p.codec = Codec::Vp9;
                p.rate = Rate::Crf(32);
                p.audio = Audio::Opus(128);
            }
            "mov" => p.container = "mov".into(),
            _ => {}
        },
        "trim-video" => {
            p.container = String::new();
            p.rate = Rate::Level(18);
        }
        _ => {}
    }
    p
}

/// `base` with what Advanced changed.
pub fn plan(tool: &str, o: &Opts) -> Result<Plan, String> {
    let mut p = base(tool, o);
    p.decode = Decode::parse(o, p.hw);
    let mut encodes = false;
    if let Some(c) = adv(o, "adv_codec").and_then(Codec::parse) {
        p.codec = c;
        p.codec_set = true;
        encodes = true;
    }
    if let Some(v) = adv(o, "adv_crf") {
        let n = v.parse::<u32>().ok().filter(|n| (0..=63).contains(n));
        p.rate = Rate::Crf(n.ok_or("Quality should be a number like 23 (lower is better quality, a bigger file)")?);
        encodes = true;
    } else if let Some(v) = adv(o, "adv_kbps") {
        let n = v.trim_end_matches("k").trim().parse::<u32>().ok().filter(|n| (50..=300_000).contains(n));
        p.rate = Rate::Kbps(n.ok_or("Video bitrate should be kbps, like 4000")?);
        encodes = true;
    } else if let Some(v) = adv(o, "adv_mb") {
        let n = v.parse::<f64>().ok().filter(|n| *n > 0.0 && *n < 100_000.0);
        p.rate = Rate::Size(n.ok_or("File size should be megabytes, like 25")?);
        p.auto_small = true;
        encodes = true;
    }
    match adv(o, "adv_res") {
        Some("keep") => {
            p.height = None;
            p.auto_small = false;
            encodes = true;
        }
        Some(h) => {
            if let Ok(h) = h.parse::<u32>() {
                p.height = Some(h);
                p.auto_small = false;
                encodes = true;
            }
        }
        None => {}
    }
    if let Some(f) = adv(o, "adv_fps").and_then(|f| f.parse::<u32>().ok()) {
        p.fps = Some(f);
        encodes = true;
    }
    match adv(o, "adv_speed") {
        Some("fast") => p.speed = Speed::Fast,
        Some("slow") => p.speed = Speed::Slow,
        Some(_) => p.speed = Speed::Balanced,
        None => {}
    }
    if let Some(c) = adv(o, "adv_container") {
        p.container = c.to_string();
    }
    if p.container == "webm" {
        if !p.codec_set && p.codec != Codec::Av1 {
            p.codec = Codec::Vp9;
        }
        if matches!(p.codec, Codec::H264 | Codec::Hevc) {
            return Err("WebM only holds VP9 or AV1 video: pick one of those, or another container".into());
        }
        if let Audio::Aac(k) = p.audio {
            p.audio = Audio::Opus(k);
        }
    }
    if let Some(a) = adv(o, "adv_audio") {
        let webm = p.container == "webm";
        p.audio = match a {
            "copy" => Audio::Copy,
            "off" => Audio::Off,
            k => match k.parse::<u32>() {
                Ok(k) if webm => Audio::Opus(k),
                Ok(k) => Audio::Aac(k),
                Err(_) => p.audio,
            },
        };
    }
    if let Some(x) = adv(o, "adv_extra") {
        p.extra = split_args(x);
    }
    if encodes {
        p.copy = false;
    }
    Ok(p)
}

struct Enc {
    name: &'static str,
    /// What the quality number is called.
    q: &'static str,
    /// Said when the chosen encoder can't be used.
    note: Option<&'static str>,
}

fn encoder(codec: Codec, hw: Hw) -> (Enc, Hw) {
    let plain = |name, q| Enc { name, q, note: None };
    match (codec, hw) {
        (Codec::H264, Hw::Cpu) => (plain("libx264", "CRF"), hw),
        (Codec::Hevc, Hw::Cpu) => (plain("libx265", "CRF"), hw),
        (Codec::Av1, Hw::Cpu) => (plain("libsvtav1", "CRF"), hw),
        (Codec::H264, Hw::Nvenc) => (plain("h264_nvenc", "CQ"), hw),
        (Codec::Hevc, Hw::Nvenc) => (plain("hevc_nvenc", "CQ"), hw),
        (Codec::Av1, Hw::Nvenc) => (plain("av1_nvenc", "CQ"), hw),
        (Codec::H264, Hw::Qsv) => (plain("h264_qsv", "quality"), hw),
        (Codec::Hevc, Hw::Qsv) => (plain("hevc_qsv", "quality"), hw),
        (Codec::Av1, Hw::Qsv) => (plain("av1_qsv", "quality"), hw),
        (Codec::H264, Hw::Amf) => (plain("h264_amf", "QP"), hw),
        (Codec::Hevc, Hw::Amf) => (plain("hevc_amf", "QP"), hw),
        (Codec::Av1, Hw::Amf) => (plain("av1_amf", "QP"), hw),
        (Codec::Vp9, h) => {
            let note = (h != Hw::Cpu).then_some("VP9 has no GPU encoder here, so the processor does it");
            (Enc { name: "libvpx-vp9", q: "CRF", note }, Hw::Cpu)
        }
    }
}

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

/// kbps that fit `mb` megabytes into `secs` seconds, less `audio_k` for the sound.
pub fn kbps_for(mb: f64, secs: f64, audio_k: u32) -> u32 {
    (((mb * 8192.0 * 0.94) / secs.max(0.1)) - audio_k as f64).max(100.0) as u32
}

/// The settings for `tool` from its options. `length` is the video's seconds
/// (a size target needs it); `real` is false when only describing, so a size
/// target without a length isn't an error.
pub fn video(tool: &str, o: &Opts, length: Option<f64>, real: bool) -> Result<Encode, String> {
    let p = plan(tool, o)?;
    let mut parts: Vec<String> = Vec::new();
    let mut args: Vec<String> = Vec::new();
    let flags = matches!(p.container.as_str(), "mp4" | "mov");
    let ext = if p.container.is_empty() { String::new() } else { p.container.clone() };
    let audio_k = match p.audio {
        Audio::Aac(k) | Audio::Opus(k) => k,
        _ => 128,
    };

    // The video settings with the frames kept on the GPU, when they can be.
    let mut gpu_video: Option<Vec<String>> = None;
    if p.copy {
        args.extend(s(&["-map", "0", "-c", "copy"]));
        parts.push("Picture and sound copied as they are (no re-encoding, nothing lost)".into());
    } else {
        let (enc, hw) = encoder(p.codec, p.hw);
        // The bitrate a size target allows, when the length is known.
        let mut height = p.height;
        let mut kbps_now: Option<u32> = None;
        let rate_text;
        let mut rate_args: Vec<String> = Vec::new();
        let kbps = |k: u32| {
            vec![
                "-b:v".to_string(),
                format!("{k}k"),
                "-maxrate".into(),
                format!("{}k", k * 3 / 2),
                "-bufsize".into(),
                format!("{}k", k * 2),
            ]
        };
        let quality = |q: u32| -> Vec<String> {
            match (enc.name, hw) {
                (_, Hw::Nvenc) => {
                    vec!["-rc".into(), "vbr".into(), "-cq".into(), q.to_string(), "-b:v".into(), "0".into()]
                }
                (_, Hw::Qsv) => vec!["-global_quality".into(), q.to_string()],
                (_, Hw::Amf) => {
                    vec!["-rc".into(), "cqp".into(), "-qp_i".into(), q.to_string(), "-qp_p".into(), q.to_string()]
                }
                ("libvpx-vp9", _) => {
                    vec!["-crf".into(), q.to_string(), "-b:v".into(), "0".into(), "-row-mt".into(), "1".into()]
                }
                _ => vec!["-crf".into(), q.to_string()],
            }
        };
        match p.rate {
            Rate::Level(l) | Rate::Crf(l) => {
                let q = if let Rate::Level(_) = p.rate { level_to_crf(p.codec, hw, l) } else { l };
                rate_args = quality(q);
                rate_text = format!("quality {} {q} (lower is better)", enc.q);
            }
            Rate::Kbps(k) => {
                kbps_now = Some(k);
                rate_text = format!("bitrate {k} kbps");
            }
            Rate::Size(mb) => match length {
                Some(secs) => {
                    let k = kbps_for(mb, secs, audio_k);
                    kbps_now = Some(k);
                    rate_text = format!("fit in {mb} MB (video bitrate {k} kbps, worked out from the length)");
                }
                None if real => return Err("Couldn't tell how long the video is".into()),
                None => rate_text = format!("fit in {mb} MB (the bitrate is worked out from each video's length)"),
            },
        }
        if let Some(k) = kbps_now {
            rate_args = kbps(k);
            if hw == Hw::Amf {
                rate_args.splice(0..0, s(&["-rc", "vbr_peak"]));
            } else if hw == Hw::Nvenc {
                rate_args.splice(0..0, s(&["-rc", "vbr"]));
            } else if enc.name == "libvpx-vp9" {
                rate_args.extend(s(&["-row-mt", "1"]));
            }
            if p.auto_small && height.is_none() && k < 1500 {
                height = Some(720);
            }
        }
        args.extend(["-c:v".to_string(), enc.name.to_string()]);
        let pick = |a: &'static str, b: &'static str, c: &'static str| match p.speed {
            Speed::Fast => a,
            Speed::Balanced => b,
            Speed::Slow => c,
        };
        let speed_args: Vec<String> = match (enc.name, hw) {
            (_, Hw::Nvenc) => s(&["-preset", pick("p3", "p5", "p7")]),
            (_, Hw::Qsv) => s(&["-preset", pick("fast", "medium", "slow")]),
            (_, Hw::Amf) => s(&["-quality", pick("speed", "balanced", "quality")]),
            ("libsvtav1", _) => s(&["-preset", pick("10", "8", "5")]),
            ("libvpx-vp9", _) => s(&["-deadline", "good", "-cpu-used", pick("4", "2", "1")]),
            _ => s(&["-preset", pick("fast", "medium", "slow")]),
        };
        args.extend(speed_args);
        args.extend(rate_args);
        // NVIDIA decoding into NVIDIA encoding: the frames can stay on the
        // GPU, resized and made 8-bit there (scale_cuda), so the processor
        // never touches them. Not with extra options, which may add filters
        // that only work in memory, nor when merging (its scaling and padding
        // are done in memory).
        let on_gpu = p.decode == Decode::Cuda && hw == Hw::Nvenc && p.extra.is_empty() && tool != "merge-video";
        let mut gpu_args = on_gpu.then(|| args.clone());
        if p.codec == Codec::H264 && hw != Hw::Qsv {
            args.extend(s(&["-pix_fmt", "yuv420p"]));
        }
        if p.codec == Codec::Hevc && flags {
            args.extend(s(&["-tag:v", "hvc1"]));
            if let Some(g) = gpu_args.as_mut() {
                g.extend(s(&["-tag:v", "hvc1"]));
            }
        }
        let mut filters: Vec<String> = Vec::new();
        if let Some(h) = height {
            filters.push(format!("scale=-2:'min({h},ih)'"));
        }
        if let Some(f) = p.fps {
            filters.push(format!("fps={f}"));
        }
        if !filters.is_empty() {
            args.extend(["-vf".to_string(), filters.join(",")]);
        }
        if let Some(g) = gpu_args.as_mut() {
            // The same as -pix_fmt yuv420p (8-bit 4:2:0) in the GPU's own layout.
            let format = (p.codec == Codec::H264).then_some("format=nv12");
            let scale = match (height, format) {
                (Some(h), Some(f)) => Some(format!("scale_cuda=-2:'min({h},ih)':{f}")),
                (Some(h), None) => Some(format!("scale_cuda=-2:'min({h},ih)'")),
                (None, Some(f)) => Some(format!("scale_cuda={f}")),
                (None, None) => None,
            };
            let filters: Vec<String> = scale.into_iter().chain(p.fps.map(|f| format!("fps={f}"))).collect();
            if !filters.is_empty() {
                g.extend(["-vf".to_string(), filters.join(",")]);
            }
        }
        gpu_video = gpu_args;

        parts.push(format!("{} on {} ({})", p.codec.name(), hw.name(), enc.name));
        if let Some(n) = enc.note {
            parts.push(n.to_string());
        }
        if let Some(d) = p.decode.said() {
            parts.push(if on_gpu { format!("{d}, frames kept on the GPU") } else { d.to_string() });
        }
        parts.push(rate_text);
        parts.push(
            match p.speed {
                Speed::Fast => "faster, a little bigger",
                Speed::Balanced => "balanced speed",
                Speed::Slow => "slower, a little smaller",
            }
            .into(),
        );
        parts.push(match height {
            Some(h) => format!("up to {h}p (never enlarged)"),
            None => "size kept".into(),
        });
        parts.push(match p.fps {
            Some(f) => format!("{f} fps"),
            None => "frame rate kept".into(),
        });
    }
    // Where the video's part ends and the sound's begins.
    let video_end = args.len();
    match p.audio {
        Audio::Copy => {
            if !p.copy {
                args.extend(s(&["-c:a", "copy"]));
                parts.push("sound copied".into());
            }
        }
        Audio::Aac(k) => {
            args.extend(["-c:a".to_string(), "aac".into(), "-b:a".into(), format!("{k}k")]);
            parts.push(format!("sound AAC {k} kbps"));
        }
        Audio::Opus(k) => {
            args.extend(["-c:a".to_string(), "libopus".into(), "-b:a".into(), format!("{k}k")]);
            parts.push(format!("sound Opus {k} kbps"));
        }
        Audio::Off => {
            args.push("-an".into());
            parts.push("no sound".into());
        }
    }
    if flags {
        args.extend(s(&["-movflags", "+faststart"]));
    }
    if !p.container.is_empty() {
        parts.push(p.container.to_uppercase());
    }
    if !p.extra.is_empty() {
        parts.push(format!("plus {}", p.extra.join(" ")));
        args.extend(p.extra.iter().cloned());
    }
    // The GPU's version: the same, with its own video part when frames stay on it.
    let gpu = (!p.copy && p.decode != Decode::Cpu).then(|| match gpu_video {
        Some(mut g) => {
            g.extend(args[video_end..].iter().cloned());
            Gpu { input: s(&["-hwaccel", "cuda", "-hwaccel_output_format", "cuda"]), args: g }
        }
        None => Gpu { input: p.decode.input(), args: args.clone() },
    });
    Ok(Encode { args, summary: parts.join(" \u{b7} "), ext, gpu })
}

// ---------------------------------------------------------------- audio --

/// FFmpeg's settings for sound as `format` (mp3, m4a, ogg, opus, flac, wav) and a line saying what they are.
pub fn audio(format: &str, o: &Opts) -> (Vec<String>, String) {
    let quality = get(o, "quality");
    let pick = |hi: &'static str, mid: &'static str, lo: &'static str| match quality {
        "small" => lo,
        "medium" => mid,
        _ => hi,
    };
    let kbps = adv(o, "adv_bitrate").and_then(|b| b.parse::<u32>().ok());
    let (mut a, mut sum): (Vec<String>, String) = match (format, kbps) {
        ("mp3", Some(k)) => {
            (s(&["-c:a", "libmp3lame", "-b:a", &format!("{k}k")]), format!("MP3 \u{b7} fixed {k} kbps"))
        }
        ("mp3", None) => {
            let (q, about) = (pick("0", "2", "5"), pick("about 245", "about 190", "about 130"));
            (s(&["-c:a", "libmp3lame", "-q:a", q]), format!("MP3 \u{b7} variable quality {q} ({about} kbps)"))
        }
        ("m4a", k) => {
            let b = k.map_or(pick("256", "192", "128").to_string(), |k| k.to_string());
            (s(&["-c:a", "aac", "-b:a", &format!("{b}k")]), format!("AAC in M4A \u{b7} {b} kbps"))
        }
        ("ogg", Some(k)) => {
            (s(&["-c:a", "libvorbis", "-b:a", &format!("{k}k")]), format!("Ogg Vorbis \u{b7} {k} kbps"))
        }
        ("ogg", None) => {
            let q = pick("8", "5", "3");
            (s(&["-c:a", "libvorbis", "-q:a", q]), format!("Ogg Vorbis \u{b7} variable quality {q}"))
        }
        ("opus", k) => {
            let b = k.map_or(pick("160", "128", "64").to_string(), |k| k.to_string());
            (s(&["-c:a", "libopus", "-b:a", &format!("{b}k")]), format!("Opus \u{b7} {b} kbps"))
        }
        ("flac", _) => (s(&["-c:a", "flac"]), "FLAC \u{b7} lossless, no quality to set".into()),
        _ => (s(&["-c:a", "pcm_s16le"]), "WAV \u{b7} uncompressed 16-bit, no quality to set".into()),
    };
    if let Some(r) = adv(o, "adv_rate") {
        if r != "keep" {
            a.extend(s(&["-ar", r]));
            sum.push_str(&format!(" \u{b7} {r} Hz"));
        }
    }
    match adv(o, "adv_chan") {
        Some("mono") => {
            a.extend(s(&["-ac", "1"]));
            sum.push_str(" \u{b7} mono");
        }
        Some("stereo") => {
            a.extend(s(&["-ac", "2"]));
            sum.push_str(" \u{b7} stereo");
        }
        _ => {}
    }
    if let Some(x) = adv(o, "adv_extra") {
        let extra = split_args(x);
        sum.push_str(&format!(" \u{b7} plus {}", extra.join(" ")));
        a.extend(extra);
    }
    (a, sum)
}

// ------------------------------------------------------------------ gif --

pub struct Gif {
    /// The -vf filter graph.
    pub filter: String,
    /// The value of -loop (0 forever, -1 once).
    pub looping: &'static str,
    /// Where the clip is decoded (the GPU unless Advanced says the processor).
    pub decode: Decode,
    pub summary: String,
}

pub fn gif(o: &Opts) -> Gif {
    let (fps, width) = (get(o, "fps"), get(o, "width"));
    let colours =
        adv(o, "adv_colours").and_then(|c| c.parse::<u32>().ok()).filter(|c| (2..=256).contains(c)).unwrap_or(256);
    let (dither, dither_name) = match adv(o, "adv_dither") {
        Some("none") => ("none".to_string(), "no dithering"),
        Some("floyd") => ("floyd_steinberg".to_string(), "Floyd-Steinberg dithering"),
        _ => ("bayer:bayer_scale=4".to_string(), "ordered (Bayer) dithering"),
    };
    let (looping, loop_name) = match adv(o, "adv_loop") {
        Some("once") => ("-1", "plays once"),
        _ => ("0", "loops forever"),
    };
    let decode = Decode::plain(o);
    let decoded = decode.said().map_or(String::new(), |d| format!(" \u{b7} {d}"));
    Gif {
        decode,
        filter: format!(
            "fps={fps},scale={width}:-1:flags=lanczos,split[a][b];[a]palettegen=max_colors={colours}:stats_mode=diff[p];[b][p]paletteuse=dither={dither}"
        ),
        looping,
        summary: format!(
            "{fps} frames a second \u{b7} {width} px wide \u{b7} {colours} colours (a palette made for the clip) \u{b7} {dither_name} \u{b7} {loop_name}{decoded}"
        ),
    }
}

// ------------------------------------------------------------- pictures --

/// JPEG/WebP quality from 0 to 1 for a picture tool.
pub fn picture_quality(tool: &str, o: &Opts) -> f32 {
    if let Some(q) = adv(o, "adv_quality").and_then(|q| q.trim_end_matches('%').parse::<f32>().ok()) {
        return (q / 100.0).clamp(0.01, 1.0);
    }
    match tool {
        "compress-image" => get(o, "strength").parse().unwrap_or(0.75),
        "convert-image" => get(o, "quality").parse().unwrap_or(0.9),
        _ => 0.92,
    }
}

/// The longest side a compressed picture is cut to, if any.
pub fn longest_side(o: &Opts) -> Option<u32> {
    adv(o, "adv_max")
        .and_then(|m| m.trim_end_matches("px").trim().parse::<u32>().ok())
        .or_else(|| get(o, "max").parse().ok())
}

pub fn picture_summary(tool: &str, o: &Opts) -> String {
    let q = (picture_quality(tool, o) * 100.0).round() as u32;
    match tool {
        "compress-image" => {
            let side = longest_side(o).map_or("size kept".to_string(), |m| format!("longest side at most {m} px"));
            format!("JPEG at quality {q} (pictures with see-through parts stay PNG) \u{b7} {side}")
        }
        "convert-image" => format!(
            "{} \u{b7} quality {q} (JPG and WebP; PNG, BMP, TIFF and GIF don't lose quality)",
            get(o, "format").to_uppercase()
        ),
        _ => format!("JPG saved at quality {q} (PNG stays lossless); the size is what you choose above"),
    }
}

// ------------------------------------------------------------------ zip --

/// tar.exe's extra settings for an archive of `kind` and a line saying what they are.
pub fn zip(kind: &str, o: &Opts) -> (Vec<String>, String) {
    let module = match kind {
        "7z" => "7zip",
        "tar.gz" => "gzip",
        _ => "zip",
    };
    let kind_name = match kind {
        "7z" => "7z (LZMA2)",
        "tar.gz" => "TAR.GZ (gzip)",
        _ => "ZIP (deflate)",
    };
    match adv(o, "adv_level") {
        Some(l @ ("1" | "9")) => (
            s(&["--options", &format!("{module}:compression-level={l}")]),
            format!("{kind_name} \u{b7} {}", if l == "1" { "fastest, largest" } else { "smallest, slowest" }),
        ),
        _ => (Vec::new(), format!("{kind_name} \u{b7} normal compression")),
    }
}

// ---------------------------------------------------------------- video download --

/// yt-dlp's format settings and a line saying what they are.
pub fn download(o: &Opts) -> (Vec<String>, String) {
    let container = adv(o, "adv_container").filter(|c| matches!(*c, "mkv" | "webm")).unwrap_or("mp4");
    let mut a: Vec<String> = Vec::new();
    let mut sum = match get(o, "quality") {
        "audio" => {
            let f = adv(o, "adv_audio").filter(|f| matches!(*f, "m4a" | "opus" | "flac" | "wav")).unwrap_or("mp3");
            a.extend(s(&["-x", "--audio-format", f]));
            format!("Sound only, as {}", f.to_uppercase())
        }
        h @ ("1080" | "720" | "480") => {
            a.extend(s(&["-f", &format!("bv*[height<={h}]+ba/b[height<={h}]"), "--merge-output-format", container]));
            format!("Best picture up to {h}p and the best sound, as {}", container.to_uppercase())
        }
        _ => {
            a.extend(s(&["-f", "bv*+ba/b", "--merge-output-format", container]));
            format!("The best picture and the best sound, as {}", container.to_uppercase())
        }
    };
    if let Some(x) = adv(o, "adv_extra") {
        let extra = split_args(x);
        sum.push_str(&format!(" \u{b7} plus {}", extra.join(" ")));
        a.extend(extra);
    }
    (a, sum)
}

// --------------------------------------------------------------- frames --

/// What Extract frames will do.
pub fn frames_summary(o: &Opts) -> String {
    let every = match get(o, "every") {
        "all" => "Every frame".to_string(),
        "scene" => "A frame at each new scene".to_string(),
        "0.2" => "A frame every 5 seconds".to_string(),
        _ => "A frame every second".to_string(),
    };
    let kind = if get(o, "format") == "png" { "PNG" } else { "JPG" };
    let decoded = Decode::plain(o).said().unwrap_or("decoded on the processor");
    format!("{every}, as {kind} \u{b7} {decoded}")
}

// ------------------------------------------------------------- describe --

/// One line on what `tool` will do with these options (None: nothing hidden to say).
pub fn describe(tool: &str, o: &Opts) -> Option<String> {
    match tool {
        "compress-video" | "convert-video" | "merge-video" | "trim-video" => {
            if tool == "trim-video" && get(o, "mode") != "exact" {
                return Some(
                    "The video is cut where it is, nothing re-encoded. Advanced applies to Exact cuts.".into(),
                );
            }
            if tool == "merge-video" && get(o, "mode") == "fast" {
                return Some(
                    "The clips are joined as they are, nothing re-encoded. Advanced applies to Re-encode.".into(),
                );
            }
            Some(match video(tool, o, None, false) {
                Ok(e) => e.summary,
                Err(e) => e,
            })
        }
        "convert-audio" | "extract-audio" => Some(audio(get(o, "format"), o).1),
        "gif" => Some(gif(o).summary),
        "frames" => Some(frames_summary(o)),
        "compress-image" | "convert-image" | "resize" => Some(picture_summary(tool, o)),
        "zip" => Some(zip(get(o, "format"), o).1),
        "download-video" => Some(download(o).1),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(v: &[(&'static str, &str)]) -> Opts {
        v.iter().map(|(k, x)| (*k, x.to_string())).collect()
    }

    fn has(a: &[String], w: &[&str]) -> bool {
        a.windows(w.len()).any(|x| x.iter().zip(w).all(|(a, b)| a == b))
    }

    #[test]
    fn presets_match_what_they_did_before() {
        let e = video("compress-video", &opts(&[("target", "some"), ("encoder", "cpu")]), Some(60.0), true).unwrap();
        assert!(has(&e.args, &["-c:v", "libx264"]) && has(&e.args, &["-crf", "27"]) && has(&e.args, &["-b:a", "128k"]));
        assert_eq!(e.ext, "mp4");
        let e = video("compress-video", &opts(&[("target", "much"), ("encoder", "nvenc")]), Some(60.0), true).unwrap();
        assert!(has(&e.args, &["-c:v", "h264_nvenc"]) && has(&e.args, &["-cq", "32"]));
        assert!(has(&e.args, &["-vf", "scale=-2:'min(720,ih)'"]) && has(&e.args, &["-b:a", "96k"]));
        // 25 MB in 2 minutes: (25*8192*0.94)/120 - 96 = ~1508 kbps.
        let e = video("compress-video", &opts(&[("target", "25"), ("encoder", "cpu")]), Some(120.0), true).unwrap();
        assert!(has(&e.args, &["-b:v", "1508k"]), "{:?}", e.args);
        assert!(!e.args.contains(&"-vf".to_string()));
        // Longer: too little bitrate, so 720p.
        let e = video("compress-video", &opts(&[("target", "25"), ("encoder", "cpu")]), Some(600.0), true).unwrap();
        assert!(has(&e.args, &["-vf", "scale=-2:'min(720,ih)'"]));
        assert!(video("compress-video", &opts(&[("target", "25")]), None, true).is_err());
        assert!(video("compress-video", &opts(&[("target", "25")]), None, false).is_ok());
    }

    #[test]
    fn gpu_decoding() {
        // NVIDIA encoding: NVIDIA decoding, frames kept on the GPU, made 8-bit and resized there.
        let e = video("compress-video", &opts(&[("target", "much"), ("encoder", "nvenc")]), Some(60.0), true).unwrap();
        let g = e.gpu.as_ref().unwrap();
        assert_eq!(g.input, s(&["-hwaccel", "cuda", "-hwaccel_output_format", "cuda"]));
        assert!(has(&g.args, &["-vf", "scale_cuda=-2:'min(720,ih)':format=nv12"]), "{:?}", g.args);
        assert!(!g.args.contains(&"-pix_fmt".to_string()) && has(&g.args, &["-cq", "32"]));
        assert!(has(&g.args, &["-b:a", "96k"]) && g.args.ends_with(&s(&["-movflags", "+faststart"])));
        // The fallback is exactly what ran before.
        assert!(has(&e.args, &["-pix_fmt", "yuv420p"]) && has(&e.args, &["-vf", "scale=-2:'min(720,ih)'"]));
        assert!(e.summary.contains("decoded on the NVIDIA GPU") && e.summary.contains("kept on the GPU"));
        // Nothing to resize: only the 8-bit conversion; HEVC keeps its tag and needs no filter.
        let e = video("compress-video", &opts(&[("target", "some"), ("encoder", "nvenc")]), Some(60.0), true).unwrap();
        assert!(has(&e.gpu.unwrap().args, &["-vf", "scale_cuda=format=nv12"]));
        let o = opts(&[("target", "some"), ("encoder", "nvenc"), ("adv_codec", "hevc"), ("adv_fps", "30")]);
        let g = video("compress-video", &o, Some(60.0), true).unwrap().gpu.unwrap();
        assert!(has(&g.args, &["-tag:v", "hvc1"]) && has(&g.args, &["-vf", "fps=30"]));
        // Extra options or VP9 (processor encoding): NVIDIA decodes, frames come back to memory.
        let o = opts(&[("target", "some"), ("encoder", "nvenc"), ("adv_extra", "-tune hq")]);
        let e = video("compress-video", &o, Some(60.0), true).unwrap();
        let g = e.gpu.unwrap();
        assert_eq!(g.input, s(&["-hwaccel", "cuda"]));
        assert_eq!(g.args, e.args);
        let e = video("convert-video", &opts(&[("format", "webm"), ("encoder", "nvenc")]), None, false).unwrap();
        assert_eq!(e.gpu.unwrap().input, s(&["-hwaccel", "cuda"]));
        // Merging scales in memory, so frames come back there too.
        let e = video("merge-video", &opts(&[("encoder", "nvenc")]), None, true).unwrap();
        assert_eq!(e.gpu.unwrap().input, s(&["-hwaccel", "cuda"]));
        assert!(!e.summary.contains("kept on the GPU"));
        // Intel and AMD: Windows' own GPU decoding.
        for hw in ["qsv", "amf"] {
            let e = video("compress-video", &opts(&[("target", "some"), ("encoder", hw)]), None, false).unwrap();
            let g = e.gpu.unwrap();
            assert_eq!(g.input, s(&["-hwaccel", "d3d11va"]));
            assert_eq!(g.args, e.args);
        }
        // The processor encoding decodes there too, unless Advanced says GPU.
        let e = video("compress-video", &opts(&[("target", "some"), ("encoder", "cpu")]), None, false).unwrap();
        assert!(e.gpu.is_none() && !e.summary.contains("decoded"));
        let o = opts(&[("target", "some"), ("encoder", "cpu"), ("adv_decode", "gpu")]);
        assert_eq!(video("compress-video", &o, None, false).unwrap().gpu.unwrap().input, s(&["-hwaccel", "d3d11va"]));
        // Advanced can keep it all on the processor.
        let o = opts(&[("target", "some"), ("encoder", "nvenc"), ("adv_decode", "cpu")]);
        assert!(video("compress-video", &o, None, false).unwrap().gpu.is_none());
        // Copying decodes nothing.
        assert!(video("convert-video", &opts(&[("format", "mkv"), ("encoder", "nvenc")]), None, false)
            .unwrap()
            .gpu
            .is_none());
        // GIF and frames: the GPU unless Advanced says the processor.
        assert_eq!(gif(&opts(&[("fps", "15"), ("width", "480")])).decode, Decode::D3d11);
        assert_eq!(gif(&opts(&[("adv_decode", "cpu")])).decode, Decode::Cpu);
        assert!(frames_summary(&opts(&[("every", "1"), ("format", "jpg")])).contains("decoded on the GPU"));
    }

    #[test]
    fn advanced_changes_one_thing_at_a_time() {
        let o = opts(&[
            ("target", "some"),
            ("encoder", "nvenc"),
            ("adv_codec", "hevc"),
            ("adv_res", "1080"),
            ("adv_audio", "off"),
        ]);
        let e = video("compress-video", &o, Some(60.0), true).unwrap();
        assert!(has(&e.args, &["-c:v", "hevc_nvenc"]) && has(&e.args, &["-tag:v", "hvc1"]));
        assert!(has(&e.args, &["-vf", "scale=-2:'min(1080,ih)'"]) && e.args.contains(&"-an".to_string()));
        assert!(e.summary.contains("H.265") && e.summary.contains("no sound"), "{}", e.summary);
        // Explicit quality, in the encoder's own numbers.
        let o =
            opts(&[("target", "some"), ("encoder", "cpu"), ("adv_codec", "av1"), ("adv_crf", "30"), ("adv_fps", "30")]);
        let e = video("compress-video", &o, Some(60.0), true).unwrap();
        assert!(
            has(&e.args, &["-c:v", "libsvtav1"]) && has(&e.args, &["-crf", "30"]) && has(&e.args, &["-vf", "fps=30"])
        );
        // A preset's quality follows the codec.
        let e = video(
            "compress-video",
            &opts(&[("target", "some"), ("encoder", "cpu"), ("adv_codec", "hevc")]),
            None,
            false,
        )
        .unwrap();
        assert!(has(&e.args, &["-crf", "31"]));
        // Bad numbers say so.
        assert!(video("compress-video", &opts(&[("adv_crf", "lots")]), None, false).is_err());
        // Blank and "preset" leave things alone.
        let e = video(
            "compress-video",
            &opts(&[("target", "some"), ("adv_codec", "preset"), ("adv_crf", " ")]),
            None,
            false,
        )
        .unwrap();
        assert!(has(&e.args, &["-crf", "27"]));
    }

    #[test]
    fn containers() {
        let o = opts(&[("target", "some"), ("adv_container", "webm")]);
        let e = video("compress-video", &o, None, false).unwrap();
        assert!(has(&e.args, &["-c:v", "libvpx-vp9"]) && has(&e.args, &["-c:a", "libopus"]) && e.ext == "webm");
        assert!(!e.args.contains(&"-movflags".to_string()));
        let o = opts(&[("target", "some"), ("adv_container", "webm"), ("adv_codec", "h264")]);
        assert!(video("compress-video", &o, None, false).is_err());
        // Converting to MKV copies; changing anything makes it encode.
        let e = video("convert-video", &opts(&[("format", "mkv")]), None, false).unwrap();
        assert!(has(&e.args, &["-map", "0", "-c", "copy"]) && e.ext == "mkv");
        let e = video("convert-video", &opts(&[("format", "mkv"), ("adv_audio", "off")]), None, false).unwrap();
        assert!(has(&e.args, &["-c", "copy"]) && e.args.contains(&"-an".to_string()));
        let e = video("convert-video", &opts(&[("format", "mkv"), ("adv_res", "720")]), None, false).unwrap();
        assert!(has(&e.args, &["-c:v", "libx264"]) && e.ext == "mkv");
        // Webm with a GPU: said, and the processor is used.
        let e = video("convert-video", &opts(&[("format", "webm"), ("encoder", "nvenc")]), None, false).unwrap();
        assert!(e.summary.contains("no GPU encoder") && has(&e.args, &["-crf", "32"]));
    }

    #[test]
    fn encoders_and_extra() {
        for (hw, enc, rc) in
            [("qsv", "h264_qsv", "-global_quality"), ("amf", "h264_amf", "-qp_i"), ("cpu", "libx264", "-crf")]
        {
            let e = video("compress-video", &opts(&[("target", "some"), ("encoder", hw)]), None, false).unwrap();
            assert!(has(&e.args, &["-c:v", enc]) && e.args.contains(&rc.to_string()), "{hw}");
        }
        let o =
            opts(&[("target", "some"), ("adv_speed", "slow"), ("adv_extra", "-tune film \"-metadata\" \"title=a b\"")]);
        let e = video("compress-video", &o, None, false).unwrap();
        assert!(has(&e.args, &["-preset", "slow"]));
        assert!(e.args.ends_with(&s(&["-tune", "film", "-metadata", "title=a b"])));
        let e = video(
            "compress-video",
            &opts(&[("target", "some"), ("adv_kbps", "4000"), ("encoder", "amf")]),
            None,
            false,
        )
        .unwrap();
        assert!(has(&e.args, &["-rc", "vbr_peak"]) && has(&e.args, &["-b:v", "4000k"]));
    }

    #[test]
    fn trim_and_merge_describe() {
        assert!(describe("trim-video", &opts(&[("mode", "fast")])).unwrap().contains("nothing re-encoded"));
        let d = describe("trim-video", &opts(&[("mode", "exact")])).unwrap();
        assert!(d.contains("libx264") && d.contains("quality CRF 18"), "{d}");
        assert!(describe("merge-video", &opts(&[("mode", "fast")])).unwrap().contains("joined"));
    }

    #[test]
    fn sound() {
        let (a, d) = audio("mp3", &opts(&[("quality", "high")]));
        assert!(has(&a, &["-q:a", "0"]) && d.contains("variable"));
        let (a, _) = audio(
            "mp3",
            &opts(&[("quality", "high"), ("adv_bitrate", "320"), ("adv_rate", "44100"), ("adv_chan", "mono")]),
        );
        assert!(has(&a, &["-b:a", "320k"]) && has(&a, &["-ar", "44100"]) && has(&a, &["-ac", "1"]));
        let (a, _) = audio("opus", &opts(&[("quality", "small")]));
        assert!(has(&a, &["-b:a", "64k"]));
        assert!(audio("flac", &opts(&[("adv_bitrate", "128")])).1.contains("lossless"));
    }

    #[test]
    fn gifs_pictures_zips_downloads() {
        let g = gif(&opts(&[("fps", "15"), ("width", "480")]));
        assert!(
            g.filter.contains("max_colors=256") && g.filter.ends_with("dither=bayer:bayer_scale=4") && g.looping == "0"
        );
        let g = gif(&opts(&[
            ("fps", "10"),
            ("width", "320"),
            ("adv_colours", "64"),
            ("adv_dither", "none"),
            ("adv_loop", "once"),
        ]));
        assert!(g.filter.contains("max_colors=64") && g.filter.ends_with("dither=none") && g.looping == "-1");
        assert_eq!(picture_quality("compress-image", &opts(&[("strength", "0.68")])), 0.68);
        assert_eq!(picture_quality("compress-image", &opts(&[("strength", "0.68"), ("adv_quality", "85")])), 0.85);
        assert_eq!(longest_side(&opts(&[("max", "1920"), ("adv_max", "1000")])), Some(1000));
        assert_eq!(longest_side(&opts(&[("max", "keep")])), None);
        assert!(zip("zip", &opts(&[])).0.is_empty());
        assert_eq!(zip("7z", &opts(&[("adv_level", "9")])).0, s(&["--options", "7zip:compression-level=9"]));
        let (a, d) = download(&opts(&[("quality", "720"), ("adv_container", "mkv")]));
        assert!(has(&a, &["--merge-output-format", "mkv"]) && d.contains("720p"));
        assert!(has(&download(&opts(&[("quality", "audio"), ("adv_audio", "flac")])).0, &["--audio-format", "flac"]));
    }

    #[test]
    fn words_and_commands() {
        assert_eq!(split_args("  -a  \"b c\" d\"\" "), s(&["-a", "b c", "d"]));
        assert_eq!(command_line("ffmpeg", &s(&["-i", "my clip.mp4", "out.mp4"])), "ffmpeg -i \"my clip.mp4\" out.mp4");
    }
}
