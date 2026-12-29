//! The window a file tool opens in (`cascade.exe --tool <id> [files]`): the
//! files to work on (picked, dropped on it, or a picture pasted), the tool's
//! few options, and Start. It runs on a thread of its own with a progress
//! bar, and ends with the folder it wrote to and any text it read.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use windows::core::w;
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::*;

use super::fetch::{self, Prog};
use super::jobs::{self, Done, Job, Progress, Shared};
use super::text;
use crate::apps::{style, App, Ctx, Kit, Look};
use crate::gfx::{Align, Color, Fonts, Painter};
use crate::theme::Depth;

/// What a tool works on.
#[derive(Clone, Copy, PartialEq)]
pub enum Input {
    /// Pictures Windows can open.
    Pictures,
    /// Files with these extensions (none: any file).
    Files(&'static [&'static str]),
    /// Files and folders (Zip).
    Anything,
    /// One folder.
    Folder,
    /// Nothing picked (a link typed, or the screen).
    None,
}

/// One of a tool's options.
pub enum Opt {
    /// Pick one (the first is the default): (value, label).
    Choice { key: &'static str, label: &'static str, items: &'static [(&'static str, &'static str)] },
    /// Type something.
    Text { key: &'static str, label: &'static str, hint: &'static str, default: &'static str },
}

pub struct Spec {
    pub input: Input,
    /// Takes more than one file.
    pub multi: bool,
    /// A picture can be pasted from the clipboard.
    pub paste: bool,
    pub opts: &'static [Opt],
    /// Under "Advanced": the settings a preset above stands for, one by one.
    /// Each first item (or blank box) leaves it to the preset.
    pub advanced: &'static [Opt],
    /// The button that starts it.
    pub go: &'static str,
}

const AUDIO: &[&str] = &["mp3", "wav", "m4a", "aac", "flac", "ogg", "opus", "wma", "aiff", "mka"];
const VIDEO: &[&str] =
    &["mp4", "mkv", "mov", "avi", "webm", "wmv", "m4v", "flv", "ts", "mts", "m2ts", "3gp", "mpg", "mpeg"];
const MEDIA: &[&str] = &[
    "mp3", "wav", "m4a", "aac", "flac", "ogg", "opus", "wma", "aiff", "mka", "mp4", "mkv", "mov", "avi", "webm", "wmv",
    "m4v", "flv", "ts", "mts", "m2ts", "3gp", "mpg", "mpeg",
];
const ARCHIVES: &[&str] = &["zip", "7z", "rar", "tar", "gz", "tgz", "bz2", "xz", "cab", "iso", "lzh", "cpio"];

const ENCODER: Opt = Opt::Choice {
    key: "encoder",
    label: "Encoder",
    items: &[("cpu", "Processor"), ("nvenc", "NVIDIA"), ("qsv", "Intel"), ("amf", "AMD")],
};
const QUALITY: Opt = Opt::Choice {
    key: "quality",
    label: "Quality",
    items: &[("high", "High"), ("medium", "Medium"), ("small", "Small")],
};
const START: Opt = Opt::Text { key: "start", label: "From", hint: "0:00", default: "0:00" };
const END: Opt = Opt::Text { key: "end", label: "To", hint: "1:30 (blank: the end)", default: "" };

const fn simple(input: Input, multi: bool, opts: &'static [Opt], go: &'static str) -> Spec {
    Spec { input, multi, paste: false, opts, advanced: &[], go }
}

/// `spec` with an Advanced section.
const fn adv(mut spec: Spec, advanced: &'static [Opt]) -> Spec {
    spec.advanced = advanced;
    spec
}

// Advanced settings. Each is one real setting behind the presets; its first
// item ("From the preset", Keep) or a blank box leaves the preset's own value.
const PRESET: &str = "From the preset";
const ADV_CODEC: Opt = Opt::Choice {
    key: "adv_codec",
    label: "Video codec",
    items: &[
        ("preset", PRESET),
        ("h264", "H.264 (plays everywhere)"),
        ("hevc", "H.265 / HEVC (smaller)"),
        ("av1", "AV1 (smallest)"),
        ("vp9", "VP9"),
    ],
};
const ADV_CRF: Opt = Opt::Text {
    key: "adv_crf",
    label: "Quality",
    hint: "18 to 35, lower is better and bigger (blank: preset)",
    default: "",
};
const ADV_KBPS: Opt = Opt::Text {
    key: "adv_kbps",
    label: "Video bitrate",
    hint: "kbps, like 4000, instead of Quality (blank: preset)",
    default: "",
};
const ADV_MB: Opt =
    Opt::Text { key: "adv_mb", label: "Fit in", hint: "MB, like 25, instead of Quality (blank: preset)", default: "" };
const ADV_RES: Opt = Opt::Choice {
    key: "adv_res",
    label: "Height",
    items: &[
        ("preset", PRESET),
        ("keep", "Keep"),
        ("2160", "2160p"),
        ("1440", "1440p"),
        ("1080", "1080p"),
        ("720", "720p"),
        ("480", "480p"),
        ("360", "360p"),
    ],
};
const ADV_FPS: Opt = Opt::Choice {
    key: "adv_fps",
    label: "Frame rate",
    items: &[("keep", "Keep"), ("60", "60"), ("30", "30"), ("24", "24"), ("15", "15")],
};
const ADV_SPEED: Opt = Opt::Choice {
    key: "adv_speed",
    label: "Speed",
    items: &[("balanced", "Balanced"), ("fast", "Faster, bigger"), ("slow", "Slower, smaller")],
};
const ADV_SOUND: Opt = Opt::Choice {
    key: "adv_audio",
    label: "Sound",
    items: &[
        ("preset", PRESET),
        ("copy", "Keep as it is"),
        ("192", "192 kbps"),
        ("128", "128 kbps"),
        ("96", "96 kbps"),
        ("64", "64 kbps"),
        ("off", "Remove"),
    ],
};
const ADV_CONTAINER: Opt = Opt::Choice {
    key: "adv_container",
    label: "Save as",
    items: &[("preset", PRESET), ("mp4", "MP4"), ("mkv", "MKV"), ("mov", "MOV"), ("webm", "WebM")],
};
const ADV_ENCODER: Opt = Opt::Choice {
    key: "adv_encoder",
    label: "Encoder",
    items: &[("preset", "Processor"), ("nvenc", "NVIDIA"), ("qsv", "Intel"), ("amf", "AMD")],
};
const ADV_DECODE: Opt = Opt::Choice {
    key: "adv_decode",
    label: "Decoding",
    items: &[("preset", "With the encoder"), ("gpu", "GPU"), ("cpu", "Processor")],
};
/// Decoding for tools with no encoder to follow (GIF, frames).
const ADV_DECODE_PLAIN: Opt =
    Opt::Choice { key: "adv_decode", label: "Decoding", items: &[("preset", "GPU"), ("cpu", "Processor")] };
const ADV_FFMPEG: Opt = Opt::Text {
    key: "adv_extra",
    label: "More options",
    hint: "FFmpeg options as you'd type them, added last: -tune film",
    default: "",
};
const ADV_BITRATE: Opt = Opt::Choice {
    key: "adv_bitrate",
    label: "Bitrate",
    items: &[
        ("preset", "From Quality"),
        ("320", "320 kbps"),
        ("256", "256 kbps"),
        ("192", "192 kbps"),
        ("160", "160 kbps"),
        ("128", "128 kbps"),
        ("96", "96 kbps"),
        ("64", "64 kbps"),
    ],
};
const ADV_RATE: Opt = Opt::Choice {
    key: "adv_rate",
    label: "Sample rate",
    items: &[("keep", "Keep"), ("48000", "48 kHz"), ("44100", "44.1 kHz"), ("32000", "32 kHz"), ("22050", "22 kHz")],
};
const ADV_CHANNELS: Opt = Opt::Choice {
    key: "adv_chan",
    label: "Channels",
    items: &[("keep", "Keep"), ("stereo", "Stereo"), ("mono", "Mono")],
};
const ADV_QUALITY: Opt = Opt::Text {
    key: "adv_quality",
    label: "JPEG quality",
    hint: "1 to 100, higher is better and bigger (blank: preset)",
    default: "",
};

/// The window of file tool `id`.
pub fn spec(id: &str) -> Option<Spec> {
    use Input::*;
    Some(match id {
        "resize" => adv(
            simple(
                Pictures,
                true,
                &[
                    Opt::Choice {
                        key: "size",
                        label: "Size",
                        items: &[
                            ("50%", "Half"),
                            ("25%", "Quarter"),
                            ("1920", "1920 px"),
                            ("1280", "1280 px"),
                            ("800", "800 px"),
                            ("custom", "Other"),
                        ],
                    },
                    Opt::Text { key: "custom", label: "Other size", hint: "1024, 75% or 800x600", default: "" },
                    Opt::Choice {
                        key: "format",
                        label: "Save as",
                        items: &[("same", "Same as now"), ("jpg", "JPG"), ("png", "PNG")],
                    },
                ],
                "Resize",
            ),
            &[ADV_QUALITY],
        ),
        "convert-image" => adv(
            simple(
                Pictures,
                true,
                &[
                    Opt::Choice {
                        key: "format",
                        label: "Into",
                        items: &[
                            ("png", "PNG"),
                            ("jpg", "JPG"),
                            ("webp", "WebP"),
                            ("bmp", "BMP"),
                            ("tif", "TIFF"),
                            ("gif", "GIF"),
                        ],
                    },
                    Opt::Choice {
                        key: "quality",
                        label: "Quality",
                        items: &[("0.92", "High"), ("0.8", "Medium"), ("0.6", "Small")],
                    },
                ],
                "Convert",
            ),
            &[ADV_QUALITY],
        ),
        "compress-image" => adv(
            simple(
                Pictures,
                true,
                &[
                    Opt::Choice {
                        key: "strength",
                        label: "Strength",
                        items: &[("0.8", "Light"), ("0.68", "Medium"), ("0.5", "Strong")],
                    },
                    Opt::Choice {
                        key: "max",
                        label: "Largest side",
                        items: &[("keep", "As it is"), ("2560", "2560 px"), ("1920", "1920 px"), ("1280", "1280 px")],
                    },
                ],
                "Compress",
            ),
            &[
                ADV_QUALITY,
                Opt::Text {
                    key: "adv_max",
                    label: "Largest side",
                    hint: "pixels, like 1600 (blank: preset)",
                    default: "",
                },
            ],
        ),
        "strip-metadata" => simple(Pictures, true, &[], "Remove metadata"),
        "rotate" => simple(
            Pictures,
            true,
            &[Opt::Choice {
                key: "turn",
                label: "Turn",
                items: &[("90", "Right"), ("270", "Left"), ("180", "Upside down"), ("h", "Mirror"), ("v", "Flip")],
            }],
            "Turn",
        ),
        "images-to-pdf" => simple(
            Pictures,
            true,
            &[
                Opt::Choice {
                    key: "paper",
                    label: "Pages",
                    items: &[("fit", "Fit each picture"), ("a4", "A4"), ("letter", "Letter")],
                },
                Opt::Choice { key: "order", label: "Order", items: &[("added", "As added"), ("name", "By name")] },
                Opt::Choice { key: "quality", label: "Quality", items: &[("0.9", "High"), ("0.75", "Smaller file")] },
            ],
            "Make PDF",
        ),
        "ocr" | "qr-read" => Spec { input: Pictures, multi: true, paste: true, opts: &[], advanced: &[], go: "Read" },
        "zip" => adv(
            simple(
                Anything,
                true,
                &[Opt::Choice {
                    key: "format",
                    label: "Kind",
                    items: &[("zip", "ZIP"), ("7z", "7z"), ("tar.gz", "TAR.GZ")],
                }],
                "Zip",
            ),
            &[Opt::Choice {
                key: "adv_level",
                label: "Compression",
                items: &[("preset", "Normal"), ("1", "Fastest, larger"), ("9", "Smallest, slower")],
            }],
        ),
        "unzip" => simple(Files(ARCHIVES), true, &[], "Unzip"),
        "pdf-merge" => simple(Files(&["pdf"]), true, &[], "Merge"),
        "pdf-split" => simple(
            Files(&["pdf"]),
            true,
            &[Opt::Text { key: "per", label: "Pages a file", hint: "1", default: "1" }],
            "Split",
        ),
        "pdf-pages" => simple(
            Files(&["pdf"]),
            false,
            &[
                Opt::Choice {
                    key: "action",
                    label: "Do",
                    items: &[("keep", "Keep only these"), ("drop", "Remove these"), ("rotate", "Turn these right")],
                },
                Opt::Text { key: "pages", label: "Pages", hint: "1-3, 5, 8-z (z is the last)", default: "" },
            ],
            "Make PDF",
        ),
        "md-to-pdf" => simple(Files(&["md", "markdown", "txt"]), true, &[], "Make PDF"),
        "checksum" => simple(
            Files(&[]),
            true,
            &[Opt::Text {
                key: "compare",
                label: "Compare with",
                hint: "Paste the checksum it should have (optional)",
                default: "",
            }],
            "Check",
        ),
        "duplicates" => simple(
            Folder,
            false,
            &[Opt::Choice {
                key: "action",
                label: "Then",
                items: &[("report", "Just list them"), ("recycle", "Recycle the extra copies")],
            }],
            "Find duplicates",
        ),
        "rename" => simple(
            Files(&[]),
            true,
            &[
                Opt::Text {
                    key: "pattern",
                    label: "New name",
                    hint: "{name}, {n} for a number, {date}",
                    default: "{name} {n}",
                },
                Opt::Text { key: "find", label: "Find", hint: "Text to change (optional)", default: "" },
                Opt::Text { key: "replace", label: "Replace with", hint: "", default: "" },
                Opt::Text { key: "start", label: "First number", hint: "1", default: "1" },
            ],
            "Rename",
        ),
        "convert-audio" => adv(
            simple(
                Files(MEDIA),
                true,
                &[
                    Opt::Choice {
                        key: "format",
                        label: "Into",
                        items: &[
                            ("mp3", "MP3"),
                            ("m4a", "M4A"),
                            ("wav", "WAV"),
                            ("flac", "FLAC"),
                            ("ogg", "OGG"),
                            ("opus", "Opus"),
                        ],
                    },
                    QUALITY,
                ],
                "Convert",
            ),
            &[ADV_BITRATE, ADV_RATE, ADV_CHANNELS, ADV_FFMPEG],
        ),
        "trim-audio" => simple(Files(AUDIO), true, &[START, END], "Trim"),
        "extract-audio" => adv(
            simple(
                Files(VIDEO),
                true,
                &[
                    Opt::Choice {
                        key: "format",
                        label: "As",
                        items: &[("mp3", "MP3"), ("m4a", "M4A"), ("wav", "WAV"), ("flac", "FLAC")],
                    },
                    QUALITY,
                ],
                "Extract",
            ),
            &[ADV_BITRATE, ADV_RATE, ADV_CHANNELS, ADV_FFMPEG],
        ),
        "transcribe" => simple(
            Files(MEDIA),
            true,
            &[
                Opt::Choice {
                    key: "language",
                    label: "Language",
                    items: &[
                        ("auto", "Detect"),
                        ("en", "English"),
                        ("es", "Spanish"),
                        ("fr", "French"),
                        ("de", "German"),
                        ("zh", "Chinese"),
                        ("ja", "Japanese"),
                    ],
                },
                Opt::Choice {
                    key: "mode",
                    label: "Write",
                    items: &[("transcribe", "What's said"), ("translate", "In English")],
                },
                Opt::Choice { key: "output", label: "As", items: &[("txt", "Text"), ("srt", "Subtitles (SRT)")] },
            ],
            "Transcribe",
        ),
        "convert-video" => adv(
            simple(
                Files(VIDEO),
                true,
                &[
                    Opt::Choice {
                        key: "format",
                        label: "Into",
                        items: &[("mp4", "MP4"), ("mkv", "MKV"), ("webm", "WebM"), ("mov", "MOV")],
                    },
                    ENCODER,
                ],
                "Convert",
            ),
            &[ADV_CODEC, ADV_CRF, ADV_RES, ADV_FPS, ADV_SPEED, ADV_SOUND, ADV_DECODE, ADV_FFMPEG],
        ),
        "compress-video" => adv(
            simple(
                Files(VIDEO),
                true,
                &[
                    Opt::Choice {
                        key: "target",
                        label: "Make it",
                        items: &[
                            ("some", "Smaller"),
                            ("much", "Much smaller"),
                            ("10", "Under 10 MB"),
                            ("25", "Under 25 MB"),
                            ("50", "Under 50 MB"),
                        ],
                    },
                    ENCODER,
                ],
                "Compress",
            ),
            &[
                ADV_CODEC,
                ADV_CRF,
                ADV_KBPS,
                ADV_MB,
                ADV_RES,
                ADV_FPS,
                ADV_SPEED,
                ADV_SOUND,
                ADV_CONTAINER,
                ADV_DECODE,
                ADV_FFMPEG,
            ],
        ),
        "trim-video" => adv(
            simple(
                Files(VIDEO),
                true,
                &[
                    START,
                    END,
                    Opt::Choice {
                        key: "mode",
                        label: "Cut",
                        items: &[("fast", "Fast (nearest keyframe)"), ("exact", "Exact (re-encodes)")],
                    },
                ],
                "Trim",
            ),
            &[ADV_ENCODER, ADV_CODEC, ADV_CRF, ADV_SPEED, ADV_SOUND, ADV_DECODE, ADV_FFMPEG],
        ),
        "merge-video" => adv(
            simple(
                Files(VIDEO),
                true,
                &[
                    Opt::Choice {
                        key: "mode",
                        label: "Clips",
                        items: &[("fast", "Same camera (fast)"), ("re-encode", "Mixed (re-encode)")],
                    },
                    Opt::Choice {
                        key: "height",
                        label: "Size",
                        items: &[("1080", "1080p"), ("720", "720p"), ("2160", "4K")],
                    },
                    ENCODER,
                ],
                "Merge",
            ),
            &[ADV_CODEC, ADV_CRF, ADV_SPEED, ADV_SOUND, ADV_DECODE, ADV_FFMPEG],
        ),
        "gif" => adv(
            simple(
                Files(VIDEO),
                false,
                &[
                    START,
                    Opt::Text { key: "length", label: "Seconds", hint: "5", default: "5" },
                    Opt::Choice {
                        key: "width",
                        label: "Width",
                        items: &[("480", "480 px"), ("320", "320 px"), ("640", "640 px"), ("800", "800 px")],
                    },
                    Opt::Choice {
                        key: "fps",
                        label: "Frames a second",
                        items: &[("15", "15"), ("10", "10"), ("24", "24")],
                    },
                ],
                "Make GIF",
            ),
            &[
                Opt::Choice {
                    key: "adv_colours",
                    label: "Colours",
                    items: &[("preset", "256 (best)"), ("128", "128"), ("64", "64"), ("32", "32"), ("16", "16")],
                },
                Opt::Choice {
                    key: "adv_dither",
                    label: "Dithering",
                    items: &[("preset", "Ordered (Bayer)"), ("floyd", "Smooth (Floyd-Steinberg)"), ("none", "None")],
                },
                Opt::Choice {
                    key: "adv_loop",
                    label: "Plays",
                    items: &[("preset", "Over and over"), ("once", "Once")],
                },
                ADV_DECODE_PLAIN,
            ],
        ),
        "frames" => adv(
            simple(
                Files(VIDEO),
                true,
                &[
                    Opt::Choice {
                        key: "every",
                        label: "Take",
                        items: &[
                            ("1", "Every second"),
                            ("0.2", "Every 5 seconds"),
                            ("scene", "At each new scene"),
                            ("all", "Every frame"),
                        ],
                    },
                    Opt::Choice { key: "format", label: "As", items: &[("jpg", "JPG"), ("png", "PNG")] },
                ],
                "Extract",
            ),
            &[ADV_DECODE_PLAIN],
        ),
        "download-video" => adv(
            simple(
                None,
                false,
                &[
                    Opt::Text { key: "url", label: "Link", hint: "Paste the video's link", default: "" },
                    Opt::Choice {
                        key: "quality",
                        label: "Quality",
                        items: &[
                            ("best", "Best"),
                            ("1080", "1080p"),
                            ("720", "720p"),
                            ("480", "480p"),
                            ("audio", "Sound only (MP3)"),
                        ],
                    },
                ],
                "Download",
            ),
            &[
                Opt::Choice {
                    key: "adv_container",
                    label: "Video file",
                    items: &[("preset", "MP4"), ("mkv", "MKV"), ("webm", "WebM")],
                },
                Opt::Choice {
                    key: "adv_audio",
                    label: "Sound only",
                    items: &[("preset", "MP3"), ("m4a", "M4A"), ("opus", "Opus"), ("flac", "FLAC"), ("wav", "WAV")],
                },
                Opt::Text {
                    key: "adv_extra",
                    label: "More options",
                    hint: "yt-dlp options as you'd type them, added last: --write-subs",
                    default: "",
                },
            ],
        ),
        "colour-picker" => simple(None, false, &[], "Pick from screen"),
        _ => return Option::None,
    })
}

// ------------------------------------------------------------------ app --

const ADD: u32 = 1;
const ADD_FOLDER: u32 = 2;
const PASTE: u32 = 3;
const CLEAR: u32 = 4;
const GO: u32 = 5;
const STOP: u32 = 6;
const SHOW: u32 = 7;
const COPY: u32 = 8;
const FETCH: u32 = 9;
const ADVANCED: u32 = 10;
const COPY_CMD: u32 = 11;
const SAVE_TO: u32 = 12;
const SAVE_RESET: u32 = 13;
const REMOVE: u32 = 100;
const CHOICE: u32 = 1000;
const FIELD: u32 = 5000;
const COPY_ROW: u32 = 6000;

/// Start picking a colour as soon as the window is up.
const AUTO_PICK: u32 = WM_APP + 1;

struct ToolWin {
    tool: &'static super::Tool,
    spec: Spec,
    files: Vec<PathBuf>,
    pasted: Option<super::wic::Img>,
    opts: HashMap<&'static str, String>,
    /// The text box being typed in.
    focus: Option<usize>,
    progress: Shared,
    worker: Option<JoinHandle<Result<Done, String>>>,
    /// A program being fetched (then the tool can run).
    fetching: Option<JoinHandle<Result<(), String>>>,
    result: Option<Result<Done, String>>,
    /// Programs this tool still needs, worked out when the options change.
    needs: Vec<Prog>,
    /// The picked colour (Colour picker).
    colour: Option<[u8; 3]>,
    scroll: f32,
    content_h: f32,
    view_h: f32,
    /// Advanced's settings are showing (and used).
    advanced: bool,
    /// What the last run was told to do, as the window described it then.
    ran: Option<String>,
}

impl ToolWin {
    /// The options a run uses: Advanced's only while Advanced is open, so
    /// closing it puts the presets back.
    fn effective(&self) -> HashMap<&'static str, String> {
        self.opts
            .iter()
            .filter(|(k, _)| self.advanced || !k.starts_with("adv_"))
            .map(|(k, v)| (*k, v.clone()))
            .collect()
    }

    /// Option number `i`, counting the ones under Advanced when they're showing.
    fn opt_at(&self, i: usize) -> Option<&'static Opt> {
        let n = self.spec.opts.len();
        if i < n {
            self.spec.opts.get(i)
        } else if self.advanced {
            self.spec.advanced.get(i - n)
        } else {
            None
        }
    }

    fn opt_count(&self) -> usize {
        self.spec.opts.len() + if self.advanced { self.spec.advanced.len() } else { 0 }
    }

    fn running(&self) -> bool {
        self.worker.is_some() || self.fetching.is_some()
    }

    fn accepts(&self, p: &std::path::Path) -> bool {
        let ext = p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        match self.spec.input {
            Input::Pictures => p.is_file() && super::wic::PICTURES.contains(&ext.as_str()),
            Input::Files(exts) => p.is_file() && (exts.is_empty() || exts.contains(&ext.as_str())),
            Input::Anything => p.exists(),
            Input::Folder => p.is_dir(),
            Input::None => false,
        }
    }

    fn add(&mut self, paths: Vec<PathBuf>) -> usize {
        let mut added = 0;
        for p in paths {
            if !self.accepts(&p) || self.files.contains(&p) {
                continue;
            }
            if !self.spec.multi {
                self.files.clear();
            }
            self.files.push(p);
            added += 1;
        }
        if added > 0 {
            self.result = None;
        }
        added
    }

    fn recheck(&mut self) {
        self.needs = jobs::needs(self.tool.id, &self.effective());
    }

    fn filters(&self) -> Vec<(String, String)> {
        let list = |exts: &[&str]| exts.iter().map(|e| format!("*.{e}")).collect::<Vec<_>>().join(";");
        match self.spec.input {
            Input::Pictures => vec![("Pictures".into(), list(super::wic::PICTURES))],
            Input::Files(e) if !e.is_empty() => {
                vec![(format!("{} files", self.tool.name), list(e)), ("All files".into(), "*.*".into())]
            }
            _ => vec![("All files".into(), "*.*".into())],
        }
    }

    fn start(&mut self, ctx: &Ctx) {
        if self.running() {
            return;
        }
        if self.tool.id == "colour-picker" {
            self.pick(ctx);
            return;
        }
        if self.spec.input != Input::None && self.files.is_empty() && self.pasted.is_none() {
            self.result = Some(Err(match self.spec.input {
                Input::Folder => "Choose a folder first".into(),
                _ => "Add some files first".into(),
            }));
            return;
        }
        self.focus = None;
        self.result = None;
        self.progress = Arc::new(Mutex::new(Progress { done: -1.0, ..Default::default() }));
        let opts = self.effective();
        self.ran = super::plan::describe(self.tool.id, &opts);
        let job = Job { tool: self.tool.id, files: self.files.clone(), opts, pasted: self.pasted.clone() };
        let p = self.progress.clone();
        let row = row(self.tool.name, &self.progress, ctx.hwnd, true);
        self.worker = Some(std::thread::spawn(move || {
            let _row = row;
            unsafe {
                let _ = windows::Win32::System::Com::CoInitializeEx(
                    None,
                    windows::Win32::System::Com::COINIT_MULTITHREADED,
                );
            }
            jobs::run(&job, &p)
        }));
    }

    fn fetch(&mut self, ctx: &Ctx) {
        if self.running() || self.needs.is_empty() {
            return;
        }
        self.progress = Arc::new(Mutex::new(Progress::default()));
        let p = self.progress.clone();
        let needs = self.needs.clone();
        let row = row("", &self.progress, ctx.hwnd, false);
        self.fetching = Some(std::thread::spawn(move || {
            let _row = row;
            for prog in needs {
                let label = format!("Downloading {}", prog.name());
                jobs::say(&p, 0.0, label.clone());
                let q = p.clone();
                fetch::fetch(prog, &move |done, total| {
                    let f = if total > 0 { done as f32 / total as f32 } else { -1.0 };
                    jobs::say(&q, f, format!("{label}: {}", crate::appwin::size_text(done)));
                })?;
            }
            Ok(())
        }));
    }

    fn pick(&mut self, ctx: &Ctx) {
        unsafe {
            let _ = ShowWindow(ctx.hwnd, SW_HIDE);
        }
        // Give the window a moment to go before the screen is captured.
        std::thread::sleep(std::time::Duration::from_millis(180));
        if let Some(c) = super::picker::pick() {
            self.colour = Some(c);
            crate::shell::copy_text(&format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2]));
        }
        unsafe {
            let _ = ShowWindow(ctx.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(ctx.hwnd);
        }
    }

    fn pick_files(&mut self, folders: bool) {
        let multi = self.spec.multi;
        let filters = self.filters();
        let picked = std::thread::spawn(move || choose(multi, folders, &filters)).join().unwrap_or_default();
        self.add(picked);
    }

    fn colour_rows(&self) -> Vec<text::Out> {
        self.colour.map(text::colour_values).unwrap_or_default()
    }
}

/// Windows' Open box: files (or folders), one or many.
fn choose(multi: bool, folders: bool, filters: &[(String, String)]) -> Vec<PathBuf> {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::*;
    let mut out = Vec::new();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let Ok(dlg) = CoCreateInstance::<_, IFileOpenDialog>(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) else {
            return out;
        };
        let names: Vec<(HSTRING, HSTRING)> =
            filters.iter().map(|(a, b)| (HSTRING::from(a), HSTRING::from(b))).collect();
        let specs: Vec<COMDLG_FILTERSPEC> = names
            .iter()
            .map(|(a, b)| COMDLG_FILTERSPEC { pszName: PCWSTR(a.as_ptr()), pszSpec: PCWSTR(b.as_ptr()) })
            .collect();
        if !folders {
            let _ = dlg.SetFileTypes(&specs);
        }
        if let Ok(o) = dlg.GetOptions() {
            let mut o = o | FOS_FORCEFILESYSTEM;
            if multi {
                o |= FOS_ALLOWMULTISELECT;
            }
            if folders {
                o |= FOS_PICKFOLDERS;
            }
            let _ = dlg.SetOptions(o);
        }
        if dlg.Show(None).is_err() {
            return out;
        }
        let Ok(items) = dlg.GetResults() else { return out };
        let n = items.GetCount().unwrap_or(0);
        for i in 0..n {
            if let Ok(item) = items.GetItemAt(i) {
                if let Ok(name) = item.GetDisplayName(SIGDN_FILESYSPATH) {
                    if let Ok(s) = name.to_string() {
                        out.push(PathBuf::from(s));
                    }
                    CoTaskMemFree(Some(name.0 as *const _));
                }
            }
        }
    }
    out
}

/// The job's row in the open notch: how far it is, for whoever looks. An
/// empty `title` shows the job's own line ("Downloading FFmpeg: 40 MB").
fn row(title: &'static str, p: &Shared, hwnd: windows::Win32::Foundation::HWND, can_stop: bool) -> crate::bgtasks::Guard {
    let (seen, halt) = (p.clone(), p.clone());
    let stop = move || {
        if let Ok(g) = halt.lock() {
            g.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    };
    crate::bgtasks::follow(
        if can_stop { 0xE90F } else { 0xE896 },
        Some(hwnd),
        move || {
            let g = seen.lock().ok()?;
            let (from, share) = g.span.unwrap_or((0.0, 1.0));
            let frac = (g.done >= 0.0).then(|| from + g.done.clamp(0.0, 1.0) * share);
            let title = if title.is_empty() { g.line.clone() } else { title.to_string() };
            Some(crate::bgtasks::State { title, note: String::new(), frac })
        },
        can_stop.then(|| Box::new(stop) as Box<dyn Fn() + Send>),
    )
}

/// Text on the clipboard.
pub fn clipboard_text() -> Option<String> {
    use windows::Win32::System::DataExchange::*;
    use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
    const CF_UNICODETEXT: u32 = 13;
    unsafe {
        if IsClipboardFormatAvailable(CF_UNICODETEXT).is_err() || OpenClipboard(None).is_err() {
            return Option::None;
        }
        let mut out = Option::None;
        if let Ok(h) = GetClipboardData(CF_UNICODETEXT) {
            let g = windows::Win32::Foundation::HGLOBAL(h.0);
            let p = GlobalLock(g) as *const u16;
            if !p.is_null() {
                let len = (0..).take_while(|&i| *p.add(i) != 0).count();
                out = Some(String::from_utf16_lossy(std::slice::from_raw_parts(p, len)));
                let _ = GlobalUnlock(g);
            }
        }
        let _ = CloseClipboard();
        out
    }
}

/// How tall `text` is when wrapped to `w`, `line` high a line (an estimate that errs tall).
fn wrap_height(
    p: &Painter,
    text: &str,
    font: &windows::Win32::Graphics::DirectWrite::IDWriteTextFormat,
    w: f32,
    line: f32,
) -> f32 {
    let lines: f32 = text.split('\n').map(|l| (p.measure(l, font) / w.max(1.0) * 1.1).ceil().max(1.0)).sum();
    lines * line + 4.0
}

const PAD: f32 = 22.0;
const LABEL_W: f32 = 120.0;

impl App for ToolWin {
    fn draw(&mut self, p: &Painter, f: &Fonts, w: f32, h: f32, kit: &mut Kit) {
        self.view_h = h;
        // Content can shrink (a result cleared, files removed): don't stay
        // scrolled past its end.
        self.scroll = self.scroll.min((self.content_h - h).max(0.0));
        let st = style();
        let ink = st.ink(0.95);
        let dim = st.ink(0.6);
        let accent = st.accent;
        let cw = w - PAD * 2.0;
        let mut y = PAD - self.scroll;

        // Header: the tool's picture, name and what it does.
        p.circle(PAD + 20.0, y + 20.0, 20.0, accent.alpha(0.9));
        if let (Some(font), Some(c)) = (&f.icons, char::from_u32(self.tool.icon)) {
            p.text(&c.to_string(), font, PAD, y, 40.0, 40.0, Align::Center, st.on_accent);
        }
        p.text(self.tool.name, &f.title, PAD + 54.0, y + 1.0, cw - 54.0, 22.0, Align::Left, ink);
        p.text(self.tool.blurb, &f.small, PAD + 54.0, y + 22.0, cw - 54.0, 18.0, Align::Left, dim);
        y += 60.0;

        // A program to fetch first.
        if !self.needs.is_empty() && self.fetching.is_none() {
            let names: Vec<String> = self.needs.iter().map(|n| format!("{} ({})", n.name(), n.size())).collect();
            let what: Vec<&str> = self.needs.iter().map(|n| n.what()).collect();
            let msg = format!(
                "This tool uses {}: {}. Cascade downloads it once into its own folder (%LOCALAPPDATA%\\Cascade\\Tools); nothing else on your PC changes, and you can delete that folder any time.",
                match names.split_last() {
                    Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
                    _ => names.concat(),
                },
                what.join("; ")
            );
            let lines = (p.measure(&msg, &f.body) / (cw - 24.0)).ceil().max(1.0) + 1.0;
            let ph = lines * 19.0 + 60.0;
            st.surface(p, PAD, y, cw, ph, st.radius.min(8.0), Depth::Raised);
            p.text_wrap(&msg, &f.body, PAD + 12.0, y + 10.0, cw - 24.0, lines * 19.0, st.ink(0.88));
            kit.button(
                p,
                f,
                PAD + 12.0,
                y + ph - 44.0,
                200.0,
                32.0,
                "Download and continue",
                Some(0xE896),
                Look::Accent,
                FETCH,
            );
            y += ph + 16.0;
        }

        // What it works on.
        let input = self.spec.input;
        if input != Input::None {
            let heading = match input {
                Input::Folder => "Folder",
                Input::Pictures => "Pictures",
                _ => "Files",
            };
            p.text(heading, &f.label, PAD, y, 200.0, 20.0, Align::Left, ink);
            y += 26.0;
            let rename = (self.tool.id == "rename").then(|| jobs::rename_plan(&self.files, &self.opts));
            if self.files.is_empty() && self.pasted.is_none() {
                st.surface(p, PAD, y, cw, 70.0, st.radius.min(8.0), Depth::Raised);
                let hint = match input {
                    Input::Folder => "Drop a folder here, or choose one",
                    _ if self.spec.paste => "Drop pictures here, choose them, or paste one you copied",
                    _ => "Drop files here, or choose them",
                };
                p.text(hint, &f.body, PAD, y, cw, 70.0, Align::Center, dim);
                y += 80.0;
            } else {
                if self.pasted.is_some() {
                    st.surface(p, PAD, y, cw, 30.0, st.radius.min(6.0), Depth::Raised);
                    p.text("Picture from the clipboard", &f.body, PAD + 10.0, y, cw - 60.0, 30.0, Align::Left, ink);
                    y += 34.0;
                }
                for (i, file) in self.files.iter().enumerate() {
                    st.surface(p, PAD, y, cw, 30.0, st.radius.min(6.0), Depth::Raised);
                    let name = file
                        .file_name()
                        .map_or_else(|| file.display().to_string(), |n| n.to_string_lossy().into_owned());
                    let label = match &rename {
                        Some(plan) => format!("{name}  \u{2192}  {}", plan.get(i).map_or("", |p| p.1.as_str())),
                        None => name,
                    };
                    p.text(&label, &f.body, PAD + 10.0, y, cw - 140.0, 30.0, Align::Left, ink);
                    if let Ok(m) = std::fs::metadata(file) {
                        if m.is_file() {
                            p.text(
                                &crate::appwin::size_text(m.len()),
                                &f.small,
                                PAD,
                                y,
                                cw - 44.0,
                                30.0,
                                Align::Right,
                                dim,
                            );
                        }
                    }
                    if !self.running() {
                        kit.button(
                            p,
                            f,
                            PAD + cw - 34.0,
                            y + 3.0,
                            28.0,
                            24.0,
                            "",
                            Some(0xE711),
                            Look::Plain,
                            REMOVE + i as u32,
                        );
                    }
                    y += 34.0;
                }
            }
            if !self.running() {
                let mut x = PAD;
                let (label, icon) = match input {
                    Input::Folder => ("Choose folder\u{2026}", 0xE8B7),
                    _ => ("Add files\u{2026}", 0xE710),
                };
                kit.button(
                    p,
                    f,
                    x,
                    y,
                    140.0,
                    32.0,
                    label,
                    Some(icon),
                    Look::Key,
                    if input == Input::Folder { ADD_FOLDER } else { ADD },
                );
                x += 148.0;
                if input == Input::Anything {
                    kit.button(p, f, x, y, 140.0, 32.0, "Add folder\u{2026}", Some(0xE8B7), Look::Key, ADD_FOLDER);
                    x += 148.0;
                }
                if self.spec.paste {
                    kit.button(p, f, x, y, 140.0, 32.0, "Paste picture", Some(0xE77F), Look::Key, PASTE);
                    x += 148.0;
                }
                if !self.files.is_empty() || self.pasted.is_some() {
                    kit.button(p, f, x, y, 90.0, 32.0, "Clear", None, Look::Plain, CLEAR);
                }
                y += 46.0;
            }
        }

        // Options, then Advanced (a button that opens the settings behind the presets).
        let n_main = self.spec.opts.len();
        let has_adv = !self.spec.advanced.is_empty();
        let adv_button = |p: &Painter, kit: &mut Kit, y: f32| {
            let (icon, look) = if self.advanced { (0xE70E, Look::Accent) } else { (0xE70D, Look::Key) };
            kit.button(p, f, PAD, y, 130.0, 32.0, "Advanced", Some(icon), look, ADVANCED);
            let hint = if self.advanced {
                "These replace the presets above, one setting at a time"
            } else {
                "Choose each setting a preset stands for"
            };
            p.text(hint, &f.small, PAD + 142.0, y, cw - 142.0, 32.0, Align::Left, dim);
        };
        for oi in 0..self.opt_count() {
            if oi == n_main {
                adv_button(p, kit, y);
                y += 46.0;
            }
            let Some(opt) = self.opt_at(oi) else { continue };
            match opt {
                Opt::Choice { key, label, items } => {
                    let value = self.opts.get(key).cloned().unwrap_or_default();
                    p.text(label, &f.body, PAD, y, LABEL_W, 32.0, Align::Left, dim);
                    let mut x = PAD + LABEL_W;
                    for (ii, (v, l)) in items.iter().enumerate() {
                        let bw = p.measure(l, &f.body) + 26.0;
                        if x + bw > PAD + cw && x > PAD + LABEL_W {
                            x = PAD + LABEL_W;
                            y += 38.0;
                        }
                        let look = if *v == value { Look::Accent } else { Look::Key };
                        kit.button(p, f, x, y, bw, 32.0, l, None, look, CHOICE + oi as u32 * 20 + ii as u32);
                        x += bw + 6.0;
                    }
                    y += 42.0;
                }
                Opt::Text { key, label, hint, .. } => {
                    let value = self.opts.get(key).cloned().unwrap_or_default();
                    p.text(label, &f.body, PAD, y, LABEL_W, 32.0, Align::Left, dim);
                    let fx = PAD + LABEL_W;
                    let fw = cw - LABEL_W;
                    let focused = self.focus == Some(oi);
                    p.rrect(fx, y, fw, 32.0, 6.0, if focused { st.field() } else { st.wash(0.06) });
                    if focused {
                        p.rrect(fx + 6.0, y + 30.0, fw - 12.0, 2.0, 1.0, accent);
                    }
                    if value.is_empty() {
                        p.text(hint, &f.body, fx + 10.0, y, fw - 20.0, 32.0, Align::Left, st.ink(0.38));
                    } else {
                        p.text(&value, &f.body, fx + 10.0, y, fw - 20.0, 32.0, Align::Left, ink);
                    }
                    if focused {
                        let tw = p.measure(&value, &f.body).min(fw - 22.0);
                        p.line(fx + 11.0 + tw, y + 8.0, fx + 11.0 + tw, y + 24.0, st.ink(0.85), 1.2);
                    }
                    kit.hit(fx, y, fw, 32.0, FIELD + oi as u32);
                    y += 42.0;
                }
            }
        }
        if has_adv && !self.advanced {
            adv_button(p, kit, y);
            y += 46.0;
        }

        // Where the results go: Downloads\Cascade Tools unless a folder was chosen.
        if self.tool.id != "colour-picker" && !self.running() {
            let chosen = super::chosen_output();
            p.text("Save to", &f.body, PAD, y, LABEL_W, 32.0, Align::Left, dim);
            let fx = PAD + LABEL_W;
            let reset_w = if chosen.is_some() { 78.0 } else { 0.0 };
            let bw = cw - LABEL_W - reset_w;
            let shown = chosen
                .as_ref()
                .map_or_else(|| "Downloads\\Cascade Tools".to_string(), |c| c.to_string_lossy().into_owned());
            kit.button(p, f, fx, y, bw, 32.0, &shown, Some(0xE8B7), Look::Key, SAVE_TO);
            if chosen.is_some() {
                kit.button(p, f, fx + bw + 6.0, y, reset_w - 6.0, 32.0, "Reset", None, Look::Plain, SAVE_RESET);
            }
            y += 46.0;
        }

        // What it will do with these settings: a preset spelled out, live.
        if let Some(what) = super::plan::describe(self.tool.id, &self.effective()) {
            let tw = cw - 24.0;
            let th = wrap_height(p, &what, &f.body, tw, 19.0);
            st.surface(p, PAD, y, cw, th + 36.0, st.radius.min(8.0), Depth::Raised);
            p.text("What this will do", &f.small, PAD + 12.0, y + 8.0, tw, 16.0, Align::Left, st.ink(0.55));
            p.text_wrap(&what, &f.body, PAD + 12.0, y + 26.0, tw, th, st.ink(0.9));
            y += th + 48.0;
        }

        // Start, or how it's going.
        y += 4.0;
        if self.running() {
            let (done, mut line, how) = self.progress.lock().map(|g| (g.done, g.line.clone(), g.how.clone())).unwrap_or((
                -1.0,
                String::new(),
                String::new(),
            ));
            if let Some(left) = self.progress.lock().ok().and_then(|g| g.time_left()) {
                line = format!("{line}  ·  {left}");
            }
            let bw = cw - 110.0;
            p.rrect(PAD, y + 12.0, bw, 6.0, 3.0, st.wash(0.1));
            if done >= 0.0 {
                p.rrect(PAD, y + 12.0, bw * done.clamp(0.0, 1.0), 6.0, 3.0, accent);
            } else {
                // Can't tell how far: a piece that slides along.
                let t =
                    (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis())
                        % 1600) as f32
                        / 1600.0;
                let seg = bw * 0.25;
                let x0 = PAD + (bw + seg) * t - seg;
                p.clip(PAD, y + 10.0, bw, 10.0);
                p.rrect(x0, y + 12.0, seg, 6.0, 3.0, accent);
                p.unclip();
            }
            kit.button(p, f, PAD + cw - 96.0, y, 96.0, 32.0, "Stop", None, Look::Key, STOP);
            p.text(&line, &f.small, PAD, y + 24.0, bw, 20.0, Align::Left, dim);
            y += 52.0;
            if !how.is_empty() {
                // The command it's running, as typed.
                let th = wrap_height(p, &how, &f.small, cw, 16.0).min(16.0 * 6.0);
                p.text_wrap(&how, &f.small, PAD, y, cw, th, st.ink(0.5));
                y += th + 10.0;
            }
        } else if self.needs.is_empty() {
            let icon = if self.tool.id == "colour-picker" { Some(0xEF3C) } else { Some(0xE768) };
            kit.button(p, f, PAD, y, 180.0, 36.0, self.spec.go, icon, Look::Accent, GO);
            y += 50.0;
        }

        // The colour picked.
        let rows = self.colour_rows();
        if let Some(c) = self.colour {
            p.rrect(
                PAD,
                y,
                64.0,
                64.0 + 2.0 * 40.0,
                10.0,
                Color(c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0, 1.0),
            );
            for (i, r) in rows.iter().enumerate() {
                let ry = y + i as f32 * 48.0;
                p.text(&r.label, &f.small, PAD + 80.0, ry, 80.0, 40.0, Align::Left, dim);
                p.text(&r.show, &f.title, PAD + 130.0, ry, cw - 230.0, 40.0, Align::Left, ink);
                kit.button(
                    p,
                    f,
                    PAD + cw - 90.0,
                    ry + 4.0,
                    90.0,
                    32.0,
                    "Copy",
                    Some(0xE8C8),
                    Look::Key,
                    COPY_ROW + i as u32,
                );
            }
            y += 160.0;
        }

        // How it went.
        if let Some(r) = &self.result {
            match r {
                Ok(done) => {
                    p.text(&done.summary, &f.body, PAD, y, cw, 22.0, Align::Left, ink);
                    y += 30.0;
                    for d in done.details.iter().take(8) {
                        p.text(d, &f.small, PAD, y - 4.0, cw, 20.0, Align::Left, dim);
                        y += 20.0;
                    }
                    if done.details.len() > 8 {
                        p.text(
                            &format!("and {} more", done.details.len() - 8),
                            &f.small,
                            PAD,
                            y - 4.0,
                            cw,
                            20.0,
                            Align::Left,
                            dim,
                        );
                        y += 20.0;
                    }
                    if !done.details.is_empty() {
                        y += 6.0;
                    }
                    let mut x = PAD;
                    if done.folder.is_some() {
                        kit.button(p, f, x, y, 140.0, 32.0, "Show files", Some(0xE8B7), Look::Key, SHOW);
                        x += 148.0;
                    }
                    if done.text.is_some() {
                        kit.button(p, f, x, y, 120.0, 32.0, "Copy text", Some(0xE8C8), Look::Key, COPY);
                    }
                    if done.folder.is_some() || done.text.is_some() {
                        y += 44.0;
                    }
                    if let Some(t) = &done.text {
                        let tw = cw - 24.0;
                        let lines: f32 =
                            t.lines().map(|l| (p.measure(l, &f.body) / tw).ceil().max(1.0)).sum::<f32>().max(1.0);
                        let th = lines * 19.0 + 4.0;
                        st.surface(p, PAD, y, cw, th + 20.0, st.radius.min(8.0), Depth::Raised);
                        p.text_wrap(t, &f.body, PAD + 12.0, y + 10.0, tw, th, st.ink(0.9));
                        y += th + 30.0;
                    }
                }
                Err(e) => {
                    let lines = (p.measure(e, &f.body) / cw).ceil().max(1.0);
                    p.text_wrap(
                        e,
                        &f.body,
                        PAD,
                        y,
                        cw,
                        lines * 19.0 + 4.0,
                        if st.dark { Color(1.0, 0.55, 0.5, 1.0) } else { Color(0.75, 0.15, 0.1, 1.0) },
                    );
                    y += lines * 19.0 + 14.0;
                }
            }
        }

        // How it was made: the settings that ran and the command that did it.
        if self.result.is_some() && !self.running() {
            let cmds = self.progress.lock().map(|g| g.commands.clone()).unwrap_or_default();
            let mut what = String::new();
            if let Some(r) = &self.ran {
                what.push_str(r);
            }
            if !cmds.is_empty() {
                if !what.is_empty() {
                    what.push_str("\n\n");
                }
                let shown: Vec<&str> = cmds.iter().take(2).map(|c| c.0.as_str()).collect();
                what.push_str(&shown.join("\n\n"));
                if cmds.len() > 2 {
                    what.push_str(&format!("\n\n\u{2026} and {} more with the same settings", cmds.len() - 2));
                }
            }
            if !what.is_empty() {
                y += 6.0;
                let tw = cw - 24.0;
                let th = wrap_height(p, &what, &f.small, tw, 16.0);
                st.surface(p, PAD, y, cw, th + 36.0, st.radius.min(8.0), Depth::Raised);
                let head = if cmds.is_empty() { "Settings used" } else { "Settings used, and the command" };
                p.text(head, &f.small, PAD + 12.0, y + 8.0, tw, 16.0, Align::Left, st.ink(0.55));
                p.text_wrap(&what, &f.small, PAD + 12.0, y + 26.0, tw, th, st.ink(0.85));
                y += th + 46.0;
                if !cmds.is_empty() {
                    kit.button(p, f, PAD, y, 160.0, 32.0, "Copy command", Some(0xE8C8), Look::Key, COPY_CMD);
                    y += 44.0;
                }
            }
        }
        self.content_h = y + self.scroll + PAD;
    }

    fn press(&mut self, id: u32, ctx: &Ctx) {
        if id != FIELD && !(FIELD..FIELD + 50).contains(&id) {
            self.focus = None;
        }
        match id {
            ADD => self.pick_files(false),
            ADD_FOLDER => self.pick_files(true),
            PASTE => {
                if let Some(img) = super::wic::from_clipboard() {
                    self.pasted = Some(img);
                    self.result = None;
                } else {
                    self.result = Some(Err("There's no picture on the clipboard".into()));
                }
            }
            CLEAR => {
                self.files.clear();
                self.pasted = None;
                self.result = None;
            }
            SAVE_TO => {
                if let Some(dir) = std::thread::spawn(|| choose(false, true, &[])).join().unwrap_or_default().pop() {
                    crate::config::Config::set("tools_output_dir", &dir.to_string_lossy());
                }
            }
            SAVE_RESET => crate::config::Config::set("tools_output_dir", ""),
            GO => self.start(ctx),
            STOP => {
                if let Ok(g) = self.progress.lock() {
                    g.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                }
            }
            SHOW => {
                if let Some(Ok(Done { folder: Some(d), .. })) = &self.result {
                    crate::shell::open(&d.to_string_lossy());
                }
            }
            COPY => {
                if let Some(Ok(Done { text: Some(t), .. })) = &self.result {
                    crate::shell::copy_text(t);
                }
            }
            FETCH => self.fetch(ctx),
            ADVANCED => {
                self.advanced = !self.advanced;
                self.focus = None;
                self.recheck();
            }
            COPY_CMD => {
                let all: Vec<String> =
                    self.progress.lock().map(|g| g.commands.iter().map(|c| c.1.clone()).collect()).unwrap_or_default();
                crate::shell::copy_text(&all.join("\r\n"));
            }
            i if (REMOVE..REMOVE + 900).contains(&i) => {
                let n = (i - REMOVE) as usize;
                if n < self.files.len() {
                    self.files.remove(n);
                }
            }
            i if (CHOICE..CHOICE + 2000).contains(&i) => {
                let (oi, ii) = (((i - CHOICE) / 20) as usize, ((i - CHOICE) % 20) as usize);
                if let Some(Opt::Choice { key, items, .. }) = self.opt_at(oi) {
                    if let Some((v, _)) = items.get(ii) {
                        self.opts.insert(key, v.to_string());
                        self.recheck();
                    }
                }
            }
            i if (FIELD..FIELD + 50).contains(&i) => self.focus = Some((i - FIELD) as usize),
            i if (COPY_ROW..COPY_ROW + 10).contains(&i) => {
                if let Some(text::Out { run: text::Do::Copy(v), .. }) = self.colour_rows().get((i - COPY_ROW) as usize)
                {
                    crate::shell::copy_text(v);
                }
            }
            _ => {}
        }
    }

    fn key(&mut self, vk: u16, ctx: &Ctx) -> bool {
        const ENTER: u16 = 0x0D;
        const ESC: u16 = 0x1B;
        const TAB: u16 = 0x09;
        const BACK: u16 = 0x08;
        let ctrl = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState(0x11) } < 0;
        match vk {
            ENTER => {
                self.focus = None;
                self.start(ctx);
                true
            }
            ESC if self.focus.is_some() => {
                self.focus = None;
                true
            }
            TAB => {
                let fields: Vec<usize> =
                    (0..self.opt_count()).filter(|&i| matches!(self.opt_at(i), Some(Opt::Text { .. }))).collect();
                if fields.is_empty() {
                    return false;
                }
                let next = match self.focus.and_then(|f| fields.iter().position(|&x| x == f)) {
                    Some(at) => fields[(at + 1) % fields.len()],
                    None => fields[0],
                };
                self.focus = Some(next);
                true
            }
            BACK => {
                if let Some(Opt::Text { key, .. }) = self.focus.and_then(|i| self.opt_at(i)) {
                    if let Some(v) = self.opts.get_mut(key) {
                        if ctrl {
                            v.clear();
                        } else {
                            v.pop();
                        }
                    }
                    self.result = None;
                    return true;
                }
                false
            }
            0x56 if ctrl => {
                // Ctrl+V: text into the box being typed in, else pictures or files.
                if let Some(Opt::Text { key, .. }) = self.focus.and_then(|i| self.opt_at(i)) {
                    if let Some(t) = clipboard_text() {
                        let line = t.lines().next().unwrap_or("").to_string();
                        self.opts.entry(key).or_default().push_str(&line);
                    }
                } else if self.spec.paste {
                    self.press(PASTE, ctx);
                }
                true
            }
            _ => false,
        }
    }

    fn char(&mut self, c: char, _: &Ctx) -> bool {
        if c.is_control() {
            return false;
        }
        if let Some(Opt::Text { key, .. }) = self.focus.and_then(|i| self.opt_at(i)) {
            self.opts.entry(key).or_default().push(c);
            self.result = None;
            return true;
        }
        false
    }

    fn tick_ms(&self) -> u32 {
        if self.running() {
            50
        } else {
            0
        }
    }

    fn tick(&mut self, ctx: &Ctx) -> bool {
        if self.worker.as_ref().is_some_and(|w| w.is_finished()) {
            if let Some(w) = self.worker.take() {
                self.result = Some(w.join().unwrap_or_else(|_| Err("The tool stopped unexpectedly".into())));
                // Let the taskbar say it's done if the window is behind others.
                unsafe {
                    let fi = FLASHWINFO {
                        cbSize: std::mem::size_of::<FLASHWINFO>() as u32,
                        hwnd: ctx.hwnd,
                        dwFlags: FLASHW_TRAY | FLASHW_TIMERNOFG,
                        uCount: 3,
                        dwTimeout: 0,
                    };
                    let _ = FlashWindowEx(&fi);
                }
            }
        }
        if self.fetching.as_ref().is_some_and(|w| w.is_finished()) {
            if let Some(w) = self.fetching.take() {
                match w.join().unwrap_or_else(|_| Err("The download stopped unexpectedly".into())) {
                    Ok(()) => self.result = None,
                    Err(e) => self.result = Some(Err(format!("Couldn't download it: {e}"))),
                }
                self.recheck();
            }
        }
        true
    }

    fn wheel(&mut self, delta: i32, _: &Ctx) -> bool {
        let max = (self.content_h - self.view_h).max(0.0);
        self.scroll = (self.scroll - delta as f32 / 120.0 * 48.0).clamp(0.0, max);
        true
    }

    fn dropped(&mut self, files: Vec<PathBuf>, _: &Ctx) -> bool {
        if self.running() {
            return false;
        }
        let added = self.add(files);
        if added == 0 && self.spec.input != Input::None {
            self.result = Some(Err(format!("{} doesn't take those", self.tool.name)));
        }
        true
    }

    fn message(&mut self, m: u32, _: WPARAM, _: LPARAM, ctx: &Ctx) -> bool {
        if m == AUTO_PICK {
            self.pick(ctx);
            return true;
        }
        false
    }

    fn closing(&mut self, _: &Ctx) -> bool {
        if let Ok(g) = self.progress.lock() {
            g.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        true
    }
}

/// Opens Rename in bulk (what the old Rename files tool became) on `files`, or on what
/// the person picks in Windows' Open box when none came with it.
fn rename_in_bulk(files: Vec<String>) {
    let files = if files.is_empty() {
        let picked = std::thread::spawn(|| choose(true, false, &[])).join().unwrap_or_default();
        picked.iter().map(|p| p.to_string_lossy().into_owned()).collect()
    } else {
        files
    };
    if files.is_empty() {
        return;
    }
    let list = std::env::temp_dir().join(format!("cascade-rename-tool-{}.txt", std::process::id()));
    if std::fs::write(&list, files.join("\n")).is_err() {
        return;
    }
    // Returns when the window closes.
    crate::bulkrename::run(Some(list.to_string_lossy().into_owned()));
    let _ = std::fs::remove_file(&list);
    let _ = std::fs::remove_file(format!("{}.done", list.display()));
}

/// `cascade.exe --tool <id> [files...]`.
pub fn run(id: &str, files: Vec<String>) {
    // Rename files is Rename in bulk now: one rename experience, with a live preview.
    if id == "rename" {
        rename_in_bulk(files);
        return;
    }
    let Some(tool) = super::get(id) else { return };
    let Some(spec) = spec(id) else { return };
    let h = match spec.input {
        Input::None if id == "colour-picker" => 420,
        _ if !spec.advanced.is_empty() => 700,
        _ => 620,
    };
    crate::apps::run(w!("CascadeTool"), tool.name, "Cascade.Tools", 600, h, move |ctx| {
        let mut opts = HashMap::new();
        for o in spec.opts.iter().chain(spec.advanced) {
            match o {
                Opt::Choice { key, items, .. } => {
                    opts.insert(*key, items.first().map_or("", |i| i.0).to_string());
                }
                Opt::Text { key, default, .. } => {
                    opts.insert(*key, default.to_string());
                }
            }
        }
        unsafe {
            windows::Win32::UI::Shell::DragAcceptFiles(ctx.hwnd, spec.input != Input::None);
            if id == "colour-picker" {
                let _ = PostMessageW(Some(ctx.hwnd), AUTO_PICK, WPARAM(0), LPARAM(0));
            }
        }
        let mut win = ToolWin {
            tool,
            spec,
            files: Vec::new(),
            pasted: None,
            needs: Vec::new(),
            opts,
            focus: None,
            progress: Arc::new(Mutex::new(Progress::default())),
            worker: None,
            fetching: None,
            result: None,
            colour: None,
            scroll: 0.0,
            content_h: 0.0,
            view_h: 0.0,
            advanced: false,
            ran: None,
        };
        win.add(files.into_iter().map(PathBuf::from).collect());
        if id == "download-video" {
            // Straight to the link box, with a copied link already in it.
            win.focus = Some(0);
            if let Some(link) = clipboard_text().map(|t| t.trim().to_string()) {
                if link.starts_with("http") && !link.contains(char::is_whitespace) {
                    win.opts.insert("url", link);
                }
            }
        }
        win.recheck();
        Box::new(win)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key_of(o: &Opt) -> &'static str {
        match o {
            Opt::Choice { key, .. } | Opt::Text { key, .. } => key,
        }
    }

    fn defaults(spec: &Spec) -> HashMap<&'static str, String> {
        let mut m = HashMap::new();
        for o in spec.opts.iter().chain(spec.advanced) {
            match o {
                Opt::Choice { key, items, .. } => m.insert(*key, items.first().map_or("", |i| i.0).to_string()),
                Opt::Text { key, default, .. } => m.insert(*key, default.to_string()),
            };
        }
        m
    }

    #[test]
    fn advanced_settings_are_marked_and_work_one_by_one() {
        for tool in super::super::all().iter().filter(|t| t.kind == super::super::Kind::Window) {
            let Some(spec) = spec(tool.id) else { continue };
            for o in spec.advanced {
                assert!(key_of(o).starts_with("adv_"), "{}: {}", tool.id, key_of(o));
            }
            for o in spec.opts {
                assert!(!key_of(o).starts_with("adv_"), "{}: {}", tool.id, key_of(o));
            }
            if spec.advanced.is_empty() {
                continue;
            }
            let base = defaults(&spec);
            assert!(super::super::plan::describe(tool.id, &base).is_some(), "{} says nothing", tool.id);
            // Every choice on its own, over the defaults, gives settings (no error).
            for o in spec.advanced {
                if let Opt::Choice { key, items, .. } = o {
                    for (v, _) in *items {
                        let mut m = base.clone();
                        m.insert(key, v.to_string());
                        if tool.id.ends_with("video") && tool.id != "download-video" {
                            let r = super::super::plan::video(tool.id, &m, Some(60.0), true);
                            assert!(r.is_ok(), "{} {key}={v}: {:?}", tool.id, r.err());
                        }
                    }
                }
            }
        }
    }
}
