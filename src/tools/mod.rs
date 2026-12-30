//! Tools: small one-job utilities, found in Start's Tools page and its
//! search. Some answer inside Start as you type (`text`); the ones that work
//! on files open a small window of their own (`win`, run as
//! `cascade.exe --tool <id>`), which writes what it makes to a new folder in
//! Downloads and never changes the originals. Tools that need a big program
//! (FFmpeg for audio and video, qpdf for PDFs, Whisper for transcribing)
//! fetch it the first time they're used, into Cascade's own folder (`fetch`),
//! so none of it is in cascade.exe or on the PC until someone wants it.

pub mod awake;
pub mod fetch;
pub mod jobs;
pub mod picker;
pub mod plan;
pub mod text;
pub mod wic;
pub mod wifi;
pub mod win;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cat {
    Pictures,
    Text,
    Developer,
    Files,
    Audio,
    Video,
    Pc,
    /// Packages that are on, by their Start entries (see `packages`), and Settings' Features page.
    Packages,
}

impl Cat {
    pub const ALL: [Cat; 8] =
        [Cat::Pictures, Cat::Text, Cat::Developer, Cat::Files, Cat::Audio, Cat::Video, Cat::Pc, Cat::Packages];

    pub fn name(self) -> &'static str {
        match self {
            Cat::Pictures => "Pictures",
            Cat::Text => "Text",
            Cat::Developer => "Developer",
            Cat::Files => "Files & PDF",
            Cat::Audio => "Audio",
            Cat::Video => "Video",
            Cat::Pc => "PC",
            Cat::Packages => "Packages",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// Answers in Start as you type (see `text`), or one of Start's own (QR, Wi-Fi, keep awake).
    Inline,
    /// Opens the tool's own window (`--tool <id>`).
    Window,
    /// One of Cascade's apps, or a page of Windows', that already does the job.
    Open(&'static str),
}

#[derive(Clone, Copy)]
pub struct Tool {
    pub id: &'static str,
    pub name: &'static str,
    pub cat: Cat,
    /// Its picture: a glyph of Windows' icon font (Segoe Fluent Icons / MDL2 Assets).
    pub icon: u32,
    /// Other words it's found by in search.
    pub words: &'static [&'static str],
    /// One line on what it does.
    pub blurb: &'static str,
    pub kind: Kind,
    /// The search box's hint while it's open in Start (Inline tools).
    pub hint: &'static str,
}

const fn t(
    id: &'static str,
    name: &'static str,
    cat: Cat,
    icon: u32,
    words: &'static [&'static str],
    blurb: &'static str,
    kind: Kind,
    hint: &'static str,
) -> Tool {
    Tool { id, name, cat, icon, words, blurb, kind, hint }
}

use Cat::*;
use Kind::*;

/// Every tool, in the order the Tools page shows them.
pub const TOOLS: &[Tool] = &[
    // Pictures (Windows' own imaging, WIC).
    t(
        "resize",
        "Resize pictures",
        Pictures,
        0xE740,
        &["resize", "scale", "shrink", "image size", "smaller"],
        "Make pictures smaller or larger",
        Window,
        "",
    ),
    t(
        "convert-image",
        "Convert pictures",
        Pictures,
        0xE8AB,
        &["convert", "png", "jpg", "jpeg", "webp", "bmp", "tiff", "heic", "image format"],
        "PNG, JPG, BMP, TIFF, GIF, WebP",
        Window,
        "",
    ),
    t(
        "compress-image",
        "Compress pictures",
        Pictures,
        0xE73F,
        &["compress", "smaller file", "optimise", "optimize", "reduce"],
        "Smaller files, much the same look",
        Window,
        "",
    ),
    t(
        "strip-metadata",
        "Remove metadata",
        Pictures,
        0xE8D7,
        &["exif", "metadata", "gps", "location", "privacy", "strip"],
        "Take out the camera, place and time",
        Window,
        "",
    ),
    t(
        "rotate",
        "Rotate and flip",
        Pictures,
        0xE7AD,
        &["rotate", "flip", "mirror", "turn"],
        "Turn pictures or mirror them",
        Window,
        "",
    ),
    t(
        "images-to-pdf",
        "Pictures to PDF",
        Pictures,
        0xE8A5,
        &["pdf", "images to pdf", "photos to pdf", "scan"],
        "One PDF, a page a picture",
        Window,
        "",
    ),
    t(
        "ocr",
        "Text from picture",
        Pictures,
        0xE890,
        &["ocr", "extract text", "read text", "recognise", "recognize", "scan text"],
        "Read the words in a picture",
        Window,
        "",
    ),
    t(
        "qr-read",
        "Read a QR code",
        Pictures,
        0xED14,
        &["qr", "scan qr", "decode qr", "barcode"],
        "From a picture or the clipboard",
        Window,
        "",
    ),
    // Text.
    t(
        "case",
        "Change case",
        Text,
        0xE8D2,
        &["case", "upper", "lower", "title", "camel", "snake", "kebab"],
        "UPPER, lower, Title, camelCase\u{2026}",
        Inline,
        "Type or paste text",
    ),
    t(
        "count",
        "Word count",
        Text,
        0xE8FD,
        &["count", "words", "characters", "letters", "length"],
        "Words, characters, lines",
        Inline,
        "Type or paste text",
    ),
    t(
        "clean-link",
        "Clean a link",
        Text,
        0xE71B,
        &["link", "tracking", "utm", "url clean", "share link"],
        "Take the tracking out of a link",
        Inline,
        "Paste a link",
    ),
    t(
        "translate",
        "Translate",
        Text,
        0xE774,
        &["translate", "translation", "language"],
        "In your browser, from any language",
        Inline,
        "Type or paste text to translate",
    ),
    t(
        "lorem",
        "Placeholder text",
        Text,
        0xE8C1,
        &["lorem", "ipsum", "placeholder", "dummy text"],
        "Lorem ipsum, as much as you need",
        Inline,
        "How many paragraphs?",
    ),
    t(
        "qr",
        "Make a QR code",
        Text,
        0xED14,
        &["qr", "qr code", "make qr", "generate qr"],
        "From a link or any text",
        Inline,
        "Type or paste a link or text",
    ),
    // Developer.
    t(
        "json",
        "Format JSON",
        Developer,
        0xE943,
        &["json", "pretty", "minify", "format"],
        "Tidy it up or squash it",
        Inline,
        "Paste JSON",
    ),
    t(
        "base64",
        "Base64",
        Developer,
        0xE8C1,
        &["base64", "b64", "encode", "decode"],
        "Encode or decode",
        Inline,
        "Type or paste text or Base64",
    ),
    t(
        "url",
        "URL encode",
        Developer,
        0xE774,
        &["url encode", "url decode", "percent", "escape", "uri"],
        "Encode or decode %20 and the like",
        Inline,
        "Type or paste text or a link",
    ),
    t(
        "hash",
        "Hash text",
        Developer,
        0xE72E,
        &["hash", "md5", "sha", "sha1", "sha256", "sha512", "checksum"],
        "MD5, SHA-1, SHA-256, SHA-512",
        Inline,
        "Type or paste text",
    ),
    t("uuid", "UUID", Developer, 0xE8EC, &["uuid", "guid", "unique id"], "New random and time-ordered ids", Inline, ""),
    t(
        "time",
        "Timestamps",
        Developer,
        0xE823,
        &["timestamp", "unix", "epoch", "time", "date", "iso"],
        "Unix time to a date and back",
        Inline,
        "A Unix time or a date (blank: now)",
    ),
    t(
        "colour",
        "Colour codes",
        Developer,
        0xE790,
        &["colour", "color", "hex", "rgb", "hsl"],
        "HEX, RGB and HSL",
        Inline,
        "A colour: #3B82F6, rgb(...) or hsl(...)",
    ),
    t(
        "password",
        "Password",
        Developer,
        0xE8D7,
        &["password", "passphrase", "pin", "random"],
        "Strong and random",
        Inline,
        "How long? (blank: 20)",
    ),
    // Files and PDF.
    t(
        "zip",
        "Zip",
        Files,
        0xE7B8,
        &["zip", "compress files", "archive", "7z", "tar"],
        "ZIP, 7z or TAR from files and folders",
        Window,
        "",
    ),
    t(
        "unzip",
        "Unzip",
        Files,
        0xE8B7,
        &["unzip", "extract", "unpack", "7z", "rar", "tar"],
        "ZIP, 7z, RAR, TAR and more",
        Window,
        "",
    ),
    t(
        "pdf-merge",
        "Merge PDFs",
        Files,
        0xE8A5,
        &["pdf", "merge", "combine", "join"],
        "Several PDFs into one",
        Window,
        "",
    ),
    t("pdf-split", "Split a PDF", Files, 0xE8C6, &["pdf", "split", "pages", "separate"], "A PDF a page", Window, ""),
    t(
        "pdf-pages",
        "PDF pages",
        Files,
        0xE7C3,
        &["pdf", "delete pages", "remove pages", "extract pages", "rotate pages"],
        "Keep, drop or turn pages",
        Window,
        "",
    ),
    t(
        "md-to-pdf",
        "Markdown to PDF",
        Files,
        0xE70B,
        &["markdown", "md", "pdf", "readme"],
        "A tidy PDF from a .md file",
        Window,
        "",
    ),
    t(
        "checksum",
        "File checksum",
        Files,
        0xE72E,
        &["checksum", "hash file", "md5", "sha256", "verify"],
        "Check a download is what it says",
        Window,
        "",
    ),
    t(
        "duplicates",
        "Find duplicates",
        Files,
        0xE8C8,
        &["duplicate", "duplicates", "same files", "copies"],
        "The same file in more than one place",
        Window,
        "",
    ),
    t(
        "rename",
        "Rename files",
        Files,
        0xE8AC,
        &["rename", "batch rename", "numbering"],
        "Many files at once, with a pattern",
        Window,
        "",
    ),
    // Audio (FFmpeg, fetched on first use).
    t(
        "convert-audio",
        "Convert audio",
        Audio,
        0xEC4F,
        &["mp3", "wav", "flac", "m4a", "ogg", "audio convert"],
        "MP3, M4A, WAV, FLAC, OGG",
        Window,
        "",
    ),
    t(
        "trim-audio",
        "Trim audio",
        Audio,
        0xE8C6,
        &["trim", "cut audio", "clip"],
        "Keep only the part you want",
        Window,
        "",
    ),
    t(
        "extract-audio",
        "Audio from video",
        Audio,
        0xE8D6,
        &["extract audio", "rip audio", "soundtrack", "mp3 from video"],
        "The sound of a video, on its own",
        Window,
        "",
    ),
    t(
        "transcribe",
        "Transcribe",
        Audio,
        0xE720,
        &["transcribe", "speech to text", "subtitles", "captions", "whisper"],
        "Speech to text, on this PC",
        Window,
        "",
    ),
    t(
        "soundrec",
        "Sound Recorder",
        Audio,
        0xE720,
        &["record", "voice", "microphone"],
        "Record from a microphone",
        Open("cascade:soundrec"),
        "",
    ),
    // Video (FFmpeg and yt-dlp, fetched on first use).
    t(
        "convert-video",
        "Convert video",
        Video,
        0xE714,
        &["mp4", "mkv", "webm", "mov", "video convert"],
        "MP4, MKV, WebM, MOV",
        Window,
        "",
    ),
    t(
        "compress-video",
        "Compress video",
        Video,
        0xE73F,
        &["compress video", "smaller video", "shrink video", "discord"],
        "Smaller files, to share",
        Window,
        "",
    ),
    t(
        "trim-video",
        "Trim video",
        Video,
        0xE8C6,
        &["trim video", "cut video", "clip"],
        "Keep only the part you want",
        Window,
        "",
    ),
    t(
        "merge-video",
        "Merge videos",
        Video,
        0xE710,
        &["merge video", "join video", "combine video", "concat"],
        "Several clips into one",
        Window,
        "",
    ),
    t("gif", "Video to GIF", Video, 0xE786, &["gif", "animated", "meme"], "A short clip as a GIF", Window, ""),
    t(
        "frames",
        "Extract frames",
        Video,
        0xE91B,
        &["frames", "stills", "screenshots from video", "thumbnails"],
        "Pictures from a video",
        Window,
        "",
    ),
    t(
        "download-video",
        "Download video",
        Video,
        0xE896,
        &["download video", "youtube", "yt-dlp", "save video"],
        "From a link, for watching offline",
        Window,
        "",
    ),
    // PC.
    t(
        "awake",
        "Keep awake",
        Pc,
        0xE706,
        &["awake", "caffeine", "no sleep", "stay on", "amphetamine"],
        "Stop the PC sleeping for a while",
        Inline,
        "",
    ),
    t(
        "wifi",
        "Wi-Fi password",
        Pc,
        0xE701,
        &["wifi", "wi-fi", "password", "share wifi", "network key"],
        "And a QR code for your phone",
        Inline,
        "",
    ),
    t(
        "colour-picker",
        "Colour picker",
        Pc,
        0xEF3C,
        &["colour picker", "color picker", "eyedropper", "pick colour", "pick color"],
        "Any colour on the screen",
        Window,
        "",
    ),
    t(
        "snip",
        "Screenshot",
        Pc,
        0xE7B3,
        &["screenshot", "snip", "capture", "screen record"],
        "Snip, with recording",
        Open("cascade:snip"),
        "",
    ),
    t(
        "disk",
        "Disk Viewer",
        Pc,
        0xEDA2,
        &["disk", "space", "storage", "big files"],
        "What's using the space",
        Open("cascade:disk"),
        "",
    ),
    t(
        "uninstall",
        "Uninstall apps",
        Pc,
        0xE74D,
        &["uninstall", "remove app", "installed apps"],
        "Windows' list of apps",
        Open("ms-settings:appsfeatures"),
        "",
    ),
    // Packages: Settings' page that adds and removes them (theirs join this group, see `all`).
    t(
        "packages",
        "Get more features",
        Packages,
        0xE7B8,
        &["packages", "package", "add-ons", "addons", "plugins", "extensions", "install", "store"],
        "Install, update and remove parts of Cascade",
        Open("package:"),
        "",
    ),
];

/// Packages changed since `all` was built (see `refresh`).
static STALE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Every tool: `TOOLS`, then each Start entry of the packages that are on
/// (opened as `package:<id>:<n>`), then the Packages card. Built once and
/// again after `refresh`; what a package names is kept for good (a few
/// bytes each time packages change).
pub fn all() -> &'static [Tool] {
    use std::sync::atomic::Ordering;
    static ALL: std::sync::Mutex<Option<&'static [Tool]>> = std::sync::Mutex::new(None);
    let mut all = ALL.lock().unwrap_or_else(|e| e.into_inner());
    if STALE.swap(false, Ordering::AcqRel) || all.is_none() {
        let mut list = TOOLS.to_vec();
        let leak = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
        for p in crate::packages::all().into_iter().filter(|p| p.usable() && p.on()) {
            for (n, e) in p.m.start.iter().enumerate() {
                let words = vec![leak(e.name.to_lowercase()), leak(p.m.name.to_lowercase()), leak(p.m.id.clone())];
                let blurb = if p.m.description.is_empty() { p.m.name.clone() } else { p.m.description.clone() };
                let target = leak(format!("package:{}:{n}", p.m.id));
                list.push(Tool {
                    id: target,
                    name: leak(e.name.clone()),
                    cat: Packages,
                    icon: crate::packages::glyph(if e.icon.is_empty() { &p.m.icon } else { &e.icon }),
                    words: Box::leak(words.into_boxed_slice()),
                    blurb: leak(blurb),
                    kind: Open(target),
                    hint: "",
                });
            }
        }
        // The Packages card last in its group.
        if let Some(i) = list.iter().position(|t| t.id == "packages") {
            let card = list.remove(i);
            list.push(card);
        }
        *all = Some(Box::leak(list.into_boxed_slice()));
    }
    all.unwrap_or(TOOLS)
}

/// Packages changed: `all` lists them again next time.
pub fn refresh() {
    STALE.store(true, std::sync::atomic::Ordering::Release);
}

pub fn get(id: &str) -> Option<&'static Tool> {
    all().iter().find(|t| t.id == id)
}

/// How well `tool` matches `query` (lower is better; None for no match):
/// its name, then a word of its name, then the words it's found by.
fn score(tool: &Tool, query: &str) -> Option<u32> {
    let q = query.trim().to_lowercase();
    if q.chars().count() < 2 {
        return None;
    }
    let name = tool.name.to_lowercase();
    if name.starts_with(&q) {
        return Some(0);
    }
    if name.split(' ').any(|w| w.starts_with(&q)) {
        return Some(1);
    }
    // The words need three letters, so "re" doesn't find every tool.
    if q.chars().count() >= 3 && tool.words.iter().any(|w| w.starts_with(&q) || q == *w) {
        return Some(2);
    }
    None
}

/// The tools that match `query`, best first.
pub fn find(query: &str) -> Vec<&'static Tool> {
    let mut hits: Vec<(u32, usize, &'static Tool)> =
        all().iter().enumerate().filter_map(|(i, t)| score(t, query).map(|s| (s, i, t))).collect();
    hits.sort_by_key(|h| (h.0, h.1));
    hits.into_iter().map(|h| h.2).collect()
}

/// A search with words after a tool's own ("base64 hello", "sha256 abc"):
/// the tool, and what's after its word (to start it with).
pub fn with_input(query: &str) -> Option<(&'static Tool, String)> {
    let q = query.trim();
    let (first, rest) = q.split_once(' ')?;
    let first = first.to_lowercase();
    let tool =
        all().iter().filter(|t| t.kind == Kind::Inline).find(|t| t.id == first || t.words.contains(&first.as_str()))?;
    Some((tool, rest.trim().to_string()))
}

/// The folder the tools save into, as chosen in the Tools window or Settings
/// (a folder that's there), else None for the default.
pub fn chosen_output() -> Option<std::path::PathBuf> {
    let v = crate::config::Config::load().tools_output_dir;
    let p = std::path::PathBuf::from(v.trim());
    (!v.trim().is_empty() && p.is_dir()).then_some(p)
}

/// Where a tool writes what it makes: a new folder in the chosen output
/// folder, else in Downloads\Cascade Tools.
pub fn output_folder(tool: &str) -> std::path::PathBuf {
    let name = get(tool).map_or(tool, |t| t.name);
    let stamp = crate::apps::stamped(name, "x");
    let stamp = stamp.trim_end_matches(".x");
    if let Some(base) = chosen_output() {
        let dir = base.join(stamp);
        if std::fs::create_dir_all(&dir).is_ok() {
            return dir;
        }
    }
    let downloads =
        crate::apps::known_folder(&windows::Win32::UI::Shell::FOLDERID_Downloads).unwrap_or_else(std::env::temp_dir);
    let dir = downloads.join("Cascade Tools").join(stamp);
    let _ = std::fs::create_dir_all(&dir);
    dir
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_known() {
        for (i, t) in TOOLS.iter().enumerate() {
            assert!(TOOLS[..i].iter().all(|o| o.id != t.id), "{} twice", t.id);
            if t.kind == Kind::Window {
                assert!(win::spec(t.id).is_some(), "{} has no window", t.id);
            }
        }
        for c in Cat::ALL {
            assert!(TOOLS.iter().any(|t| t.cat == c));
        }
    }

    #[test]
    fn search_finds_tools() {
        assert_eq!(find("resize")[0].id, "resize");
        assert_eq!(find("sha256")[0].id, "hash");
        assert!(find("json").iter().any(|t| t.id == "json"));
        assert!(find("q").is_empty());
        assert_eq!(with_input("base64 hello").map(|(t, r)| (t.id, r)), Some(("base64", "hello".into())));
        assert!(with_input("chrome beta").is_none());
    }
}
