//! The tools that answer straight away inside Start: text in (typed, pasted
//! or taken from the clipboard), answers out, one per row, Enter to copy.
//! Plain Rust and nothing of Windows', so all of it is tested here.

use sha2::Digest;

/// What picking a row does.
#[derive(Clone, Debug, PartialEq)]
pub enum Do {
    /// Copy this (the row shows it, maybe shortened).
    Copy(String),
    /// Open this link or program.
    Open(String),
    /// Something Start does itself (keep awake, the QR picture...).
    Act(&'static str),
    /// Only says something (an error, a hint).
    Info,
}

/// One answer row.
#[derive(Clone, Debug, PartialEq)]
pub struct Out {
    /// What it is ("SHA-256", "camelCase"), shown small on the right.
    pub label: String,
    /// What the row shows.
    pub show: String,
    pub run: Do,
    /// A colour swatch in place of the icon (the colour tool).
    pub swatch: Option<[u8; 3]>,
}

impl Out {
    fn copy(label: &str, value: impl Into<String>) -> Self {
        let v = value.into();
        Out { label: label.into(), show: one_line(&v), run: Do::Copy(v), swatch: None }
    }

    fn info(label: &str, text: impl Into<String>) -> Self {
        Out { label: label.into(), show: text.into(), run: Do::Info, swatch: None }
    }

    fn open(label: &str, show: impl Into<String>, target: String) -> Self {
        Out { label: label.into(), show: show.into(), run: Do::Open(target), swatch: None }
    }

    pub fn act(label: &str, show: impl Into<String>, what: &'static str) -> Self {
        Out { label: label.into(), show: show.into(), run: Do::Act(what), swatch: None }
    }
}

/// What the tools need from outside, so they can be tested: the time, the
/// time zone and random bytes.
pub struct Ctx<'a> {
    /// Now, in milliseconds since 1970 (UTC).
    pub now_ms: i64,
    /// The local time zone, in minutes east of UTC.
    pub offset_min: i32,
    pub random: &'a mut dyn FnMut(&mut [u8]),
}

/// A long value on one line, for its row (the whole of it is copied).
fn one_line(s: &str) -> String {
    let flat: String = s.chars().map(|c| if c == '\n' || c == '\r' || c == '\t' { ' ' } else { c }).collect();
    if flat.chars().count() > 120 {
        let cut: String = flat.chars().take(117).collect();
        format!("{cut}\u{2026}")
    } else {
        flat
    }
}

/// The rows of tool `id` for `input`.
pub fn outputs(id: &str, input: &str, cx: &mut Ctx) -> Vec<Out> {
    let empty = input.trim().is_empty();
    match id {
        "base64" if empty => vec![Out::info("Base64", "Type or paste text to encode, or Base64 to decode")],
        "base64" => base64_rows(input),
        "url" if empty => vec![Out::info("URL", "Type or paste text to encode, or a %-encoded link to decode")],
        "url" => url_rows(input),
        "json" if empty => vec![Out::info("JSON", "Paste JSON to tidy it up or squash it")],
        "json" => json_rows(input),
        "hash" if empty => vec![Out::info("Hash", "Type or paste text to hash (for files, use File checksum)")],
        "hash" => hash_rows(input.as_bytes()),
        "uuid" => uuid_rows(cx),
        "password" => password_rows(input, cx),
        "case" if empty => vec![Out::info("Case", "Type or paste text to change its case")],
        "case" => case_rows(input),
        "count" => count_rows(input),
        "time" => time_rows(input, cx),
        "colour" if empty => {
            vec![Out::info("Colour", "Type a colour: #3B82F6, rgb(59, 130, 246) or hsl(217, 91%, 60%)")]
        }
        "colour" => colour_rows(input),
        "clean-link" if empty => vec![Out::info("Link", "Paste a link to take the tracking out of it")],
        "clean-link" => clean_rows(input),
        "translate" if empty => vec![Out::info("Translate", "Type or paste text to translate")],
        "translate" => translate_rows(input),
        "lorem" => lorem_rows(input),
        _ => Vec::new(),
    }
}

// --------------------------------------------------------------- base64 --

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(B64[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Base64 (standard or URL-safe, padded or not, spaces and line breaks
/// ignored) back to bytes.
pub fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let mut bits = 0u32;
    let mut have = 0;
    let mut out = Vec::new();
    let mut seen = 0usize;
    let mut ended = false;
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => {
                ended = true;
                continue;
            }
            b' ' | b'\n' | b'\r' | b'\t' => continue,
            _ => return None,
        };
        if ended {
            return None;
        }
        seen += 1;
        bits = bits << 6 | v as u32;
        have += 6;
        if have >= 8 {
            have -= 8;
            out.push((bits >> have) as u8);
            bits &= (1 << have) - 1;
        }
    }
    // A lone leftover character can't be whole bytes.
    (seen % 4 != 1 && seen > 0).then_some(out)
}

fn base64_rows(input: &str) -> Vec<Out> {
    let mut rows = vec![Out::copy("Base64", base64_encode(input.as_bytes()))];
    let t = input.trim();
    // Decode only what looks like Base64 (not plain words that happen to be valid).
    let looks =
        t.len() >= 4 && !t.contains(' ') && (t.len().is_multiple_of(4) || t.contains(['+', '/', '-', '_', '=']));
    if let Some(text) = base64_decode(t).filter(|_| looks).and_then(|b| String::from_utf8(b).ok()) {
        if !text.chars().any(|c| c.is_control() && !c.is_whitespace()) {
            rows.insert(0, Out::copy("Decoded", text));
        }
    }
    rows
}

// ------------------------------------------------------------------ url --

pub fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

pub fn url_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' => {
                let hex = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

fn url_rows(input: &str) -> Vec<Out> {
    let t = input.trim();
    let mut rows = vec![Out::copy("Encoded", url_encode(t))];
    if t.contains('%') {
        if let Some(d) = url_decode(t).filter(|d| d != t) {
            rows.insert(0, Out::copy("Decoded", d));
        }
    }
    rows
}

// ----------------------------------------------------------------- json --

/// `json` laid out with `indent` spaces a level (0: all on one line), keys
/// in their own order and every string as it was written.
pub fn json_layout(json: &str, indent: usize) -> String {
    let mut out = String::with_capacity(json.len() * 2);
    let mut depth = 0usize;
    let mut chars = json.chars().peekable();
    let newline = |out: &mut String, depth: usize| {
        if indent > 0 {
            out.push('\n');
            out.extend(std::iter::repeat_n(' ', depth * indent));
        }
    };
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                out.push('"');
                let mut escaped = false;
                for c in chars.by_ref() {
                    out.push(c);
                    if escaped {
                        escaped = false;
                    } else if c == '\\' {
                        escaped = true;
                    } else if c == '"' {
                        break;
                    }
                }
            }
            '{' | '[' => {
                out.push(c);
                // An empty {} or [] stays together.
                while chars.peek().is_some_and(|c| c.is_whitespace()) {
                    chars.next();
                }
                if matches!(chars.peek(), Some('}') | Some(']')) {
                    out.push(chars.next().unwrap_or(']'));
                } else {
                    depth += 1;
                    newline(&mut out, depth);
                }
            }
            '}' | ']' => {
                depth = depth.saturating_sub(1);
                newline(&mut out, depth);
                out.push(c);
            }
            ',' => {
                out.push(',');
                newline(&mut out, depth);
            }
            ':' => {
                out.push(':');
                if indent > 0 {
                    out.push(' ');
                }
            }
            c if c.is_whitespace() => {}
            c => out.push(c),
        }
    }
    out
}

fn json_rows(input: &str) -> Vec<Out> {
    match serde_json::from_str::<serde_json::Value>(input) {
        Ok(_) => vec![
            Out::copy("Tidy", json_layout(input, 2)),
            Out::copy("Squashed", json_layout(input, 0)),
            Out::copy("Tabs", json_layout(input, 2).replace("  ", "\t")),
        ],
        Err(e) => vec![Out::info("JSON", format!("Not valid JSON: line {}, column {}", e.line(), e.column()))],
    }
}

// ----------------------------------------------------------------- hash --

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// (name, hex digest) of `data` for each hash the tools offer.
pub fn hashes(data: &[u8]) -> Vec<(&'static str, String)> {
    vec![
        ("MD5", hex(&md5::Md5::digest(data))),
        ("SHA-1", hex(&sha1::Sha1::digest(data))),
        ("SHA-256", hex(&sha2::Sha256::digest(data))),
        ("SHA-512", hex(&sha2::Sha512::digest(data))),
    ]
}

fn hash_rows(data: &[u8]) -> Vec<Out> {
    hashes(data).into_iter().map(|(name, h)| Out::copy(name, h)).collect()
}

// ----------------------------------------------------------------- uuid --

fn uuid_string(b: &[u8; 16]) -> String {
    let h = hex(b);
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

pub fn uuid_v4(cx: &mut Ctx) -> String {
    let mut b = [0u8; 16];
    (cx.random)(&mut b);
    b[6] = b[6] & 0x0F | 0x40;
    b[8] = b[8] & 0x3F | 0x80;
    uuid_string(&b)
}

/// A time-ordered UUID (version 7): the time in milliseconds, then random bits.
pub fn uuid_v7(cx: &mut Ctx) -> String {
    let mut b = [0u8; 16];
    (cx.random)(&mut b);
    let ms = cx.now_ms.max(0) as u64;
    b[..6].copy_from_slice(&ms.to_be_bytes()[2..]);
    b[6] = b[6] & 0x0F | 0x70;
    b[8] = b[8] & 0x3F | 0x80;
    uuid_string(&b)
}

fn uuid_rows(cx: &mut Ctx) -> Vec<Out> {
    let v4 = uuid_v4(cx);
    vec![
        Out::copy("UUID v4", v4.clone()),
        Out::copy("v4, capitals", v4.to_uppercase()),
        Out::copy("v4, no dashes", v4.replace('-', "")),
        Out::copy("UUID v7 (time-ordered)", uuid_v7(cx)),
    ]
}

// ------------------------------------------------------------- password --

/// A random pick from `set`, without the bias of a plain modulo.
fn pick(set: &[u8], cx: &mut Ctx) -> u8 {
    let limit = 256 - 256 % set.len();
    loop {
        let mut b = [0u8; 1];
        (cx.random)(&mut b);
        if (b[0] as usize) < limit {
            return set[b[0] as usize % set.len()];
        }
    }
}

pub fn password(len: usize, set: &[u8], cx: &mut Ctx) -> String {
    (0..len).map(|_| pick(set, cx) as char).collect()
}

fn password_rows(input: &str, cx: &mut Ctx) -> Vec<Out> {
    // Letters that are easy to tell apart (no l/1/I, 0/O).
    const LETTERS: &[u8] = b"abcdefghijkmnopqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    const SYMBOLS: &[u8] = b"abcdefghijkmnopqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789!#$%&*+-=?@^_";
    let len = input.trim().parse::<usize>().unwrap_or(20).clamp(4, 128);
    let mut rows = vec![
        Out::copy(&format!("{len} characters with symbols"), password(len, SYMBOLS, cx)),
        Out::copy(&format!("{len} letters and digits"), password(len, LETTERS, cx)),
        Out::copy("PIN", password(len.clamp(4, 8), b"0123456789", cx)),
    ];
    if input.trim().is_empty() {
        rows.push(Out::info("Length", "Type a number for another length"));
    }
    rows
}

// ----------------------------------------------------------------- case --

/// The words of `s`, split at spaces, punctuation and camelCase humps.
fn words(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = s.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if !c.is_alphanumeric() {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            continue;
        }
        let prev = i.checked_sub(1).map(|j| chars[j]);
        let next = chars.get(i + 1);
        let hump = c.is_uppercase()
            && !cur.is_empty()
            && (prev.is_some_and(|p| p.is_lowercase() || p.is_ascii_digit())
                || (prev.is_some_and(|p| p.is_uppercase()) && next.is_some_and(|n| n.is_lowercase())));
        if hump {
            out.push(std::mem::take(&mut cur));
        }
        cur.push(c);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn capitalised(w: &str) -> String {
    let mut c = w.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c.flat_map(|c| c.to_lowercase())).collect(),
        None => String::new(),
    }
}

fn sentence_case(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut start = true;
    for c in s.chars() {
        if start && c.is_alphabetic() {
            out.extend(c.to_uppercase());
            start = false;
        } else {
            out.extend(c.to_lowercase());
            if matches!(c, '.' | '!' | '?' | '\n') {
                start = true;
            }
        }
    }
    out
}

pub fn cases(s: &str) -> Vec<(&'static str, String)> {
    let w = words(s);
    let lower: Vec<String> = w.iter().map(|w| w.to_lowercase()).collect();
    let camel: String =
        lower.iter().enumerate().map(|(i, w)| if i == 0 { w.clone() } else { capitalised(w) }).collect();
    let title: String = s.split(' ').map(capitalised).collect::<Vec<_>>().join(" ");
    vec![
        ("UPPER CASE", s.to_uppercase()),
        ("lower case", s.to_lowercase()),
        ("Title Case", title),
        ("Sentence case", sentence_case(s)),
        ("camelCase", camel),
        ("PascalCase", lower.iter().map(|w| capitalised(w)).collect()),
        ("snake_case", lower.join("_")),
        ("kebab-case", lower.join("-")),
        ("CONSTANT_CASE", lower.join("_").to_uppercase()),
    ]
}

fn case_rows(s: &str) -> Vec<Out> {
    cases(s).into_iter().map(|(name, v)| Out::copy(name, v)).collect()
}

// ---------------------------------------------------------------- count --

pub struct Counts {
    pub words: usize,
    pub chars: usize,
    pub no_spaces: usize,
    pub lines: usize,
    pub sentences: usize,
}

pub fn counts(s: &str) -> Counts {
    Counts {
        words: s.split_whitespace().count(),
        chars: s.chars().count(),
        no_spaces: s.chars().filter(|c| !c.is_whitespace()).count(),
        lines: if s.is_empty() { 0 } else { s.lines().count() },
        sentences: s.split(['.', '!', '?']).filter(|p| p.chars().any(|c| c.is_alphanumeric())).count(),
    }
}

fn count_rows(s: &str) -> Vec<Out> {
    if s.trim().is_empty() {
        return vec![Out::info("Count", "Type or paste text to count its words")];
    }
    let c = counts(s);
    // About 230 words a minute.
    let minutes = (c.words as f64 / 230.0).ceil().max(1.0) as usize;
    vec![
        Out::copy("Words", c.words.to_string()),
        Out::copy("Characters", c.chars.to_string()),
        Out::copy("Characters without spaces", c.no_spaces.to_string()),
        Out::copy("Sentences", c.sentences.to_string()),
        Out::copy("Lines", c.lines.to_string()),
        Out::info("Reading time", format!("About {minutes} min")),
    ]
}

// ----------------------------------------------------------------- time --

/// Days since 1970-01-01 to (year, month, day).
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

/// (year, month, day) to days since 1970-01-01.
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// "2026-12-01 14:03:07" for `secs` since 1970, shifted `offset_min`.
fn datetime(secs: i64, offset_min: i32) -> String {
    let t = secs + offset_min as i64 * 60;
    let (y, mo, d) = civil(t.div_euclid(86_400));
    let s = t.rem_euclid(86_400);
    format!("{y:04}-{mo:02}-{d:02} {:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

fn iso(secs: i64) -> String {
    datetime(secs, 0).replacen(' ', "T", 1) + "Z"
}

fn offset_name(min: i32) -> String {
    let sign = if min < 0 { '-' } else { '+' };
    format!("UTC{sign}{:02}:{:02}", min.abs() / 60, min.abs() % 60)
}

/// "2026-12-01", "2026-12-01 14:03", "2026-12-01T14:03:07Z": seconds since
/// 1970, read as local time unless it ends in Z.
pub fn parse_datetime(s: &str, offset_min: i32) -> Option<i64> {
    let s = s.trim();
    let (s, utc) = match s.strip_suffix(['Z', 'z']) {
        Some(rest) => (rest, true),
        None => (s, false),
    };
    let (date, time) = match s.split_once(['T', ' ']) {
        Some((d, t)) => (d, t),
        None => (s, ""),
    };
    let mut d = date.split('-');
    let y: i64 = d.next()?.parse().ok()?;
    let m: u32 = d.next()?.parse().ok()?;
    let day: u32 = d.next()?.parse().ok()?;
    if d.next().is_some() || !(1..=12).contains(&m) || !(1..=31).contains(&day) || date.len() < 8 {
        return None;
    }
    let mut t = time.split(':');
    let h: i64 = t.next().filter(|v| !v.is_empty()).map_or(Some(0), |v| v.parse().ok())?;
    let mi: i64 = t.next().map_or(Some(0), |v| v.parse().ok())?;
    let sec: f64 = t.next().map_or(Some(0.0), |v| v.parse().ok())?;
    let local = days_from_civil(y, m, day) * 86_400 + h * 3600 + mi * 60 + sec as i64;
    Some(if utc { local } else { local - offset_min as i64 * 60 })
}

fn time_rows(input: &str, cx: &mut Ctx) -> Vec<Out> {
    let t = input.trim();
    let zone = offset_name(cx.offset_min);
    let at = |secs: i64, ms: i64, label: &str| {
        vec![
            Out::copy(&format!("Local ({zone})"), datetime(secs, cx.offset_min)),
            Out::copy("UTC, ISO 8601", iso(secs)),
            Out::copy("Unix seconds", secs.to_string()),
            Out::copy("Unix milliseconds", ms.to_string()),
            Out::info(label, ""),
        ]
    };
    let mut rows = if t.is_empty() || t.eq_ignore_ascii_case("now") {
        at(cx.now_ms.div_euclid(1000), cx.now_ms, "Now")
    } else if let Ok(n) = t.parse::<i64>() {
        // Big numbers are milliseconds (seconds that big are past the year 5000).
        if n.abs() >= 100_000_000_000 {
            at(n.div_euclid(1000), n, "Read as milliseconds")
        } else {
            at(n, n * 1000, "Read as seconds")
        }
    } else if let Some(secs) = parse_datetime(t, cx.offset_min) {
        at(secs, secs * 1000, "Read as a date")
    } else {
        vec![Out::info("Time", "Type a Unix time (1764597600) or a date (2026-12-01 14:00)")]
    };
    rows.retain(|r| !(r.run == Do::Info && r.show.is_empty() && r.label == "Now"));
    for r in &mut rows {
        if r.run == Do::Info && r.show.is_empty() {
            r.show = std::mem::take(&mut r.label);
            r.label = "Time".into();
        }
    }
    rows
}

// --------------------------------------------------------------- colour --

pub fn parse_colour(s: &str) -> Option<[u8; 3]> {
    let s = s.trim().to_ascii_lowercase();
    let hexpart = s.strip_prefix('#').or_else(|| s.strip_prefix("0x")).unwrap_or(&s);
    if hexpart.chars().all(|c| c.is_ascii_hexdigit()) && matches!(hexpart.len(), 3 | 6) {
        let full: String =
            if hexpart.len() == 3 { hexpart.chars().flat_map(|c| [c, c]).collect() } else { hexpart.into() };
        let v = u32::from_str_radix(&full, 16).ok()?;
        return Some([(v >> 16) as u8, (v >> 8) as u8, v as u8]);
    }
    let (kind, body) = match s.split_once('(') {
        Some((k, b)) => (k.trim(), b.trim_end_matches(')')),
        None => ("rgb", s.as_str()),
    };
    let nums: Vec<f64> = body
        .split([',', ' ', '/'])
        .filter(|p| !p.is_empty())
        .map(|p| p.trim_end_matches(['%', '\u{b0}']).trim_end_matches("deg").parse::<f64>())
        .collect::<Result<_, _>>()
        .ok()?;
    if nums.len() < 3 {
        return None;
    }
    match kind {
        "rgb" | "rgba" => {
            if nums[..3].iter().any(|v| !(0.0..=255.0).contains(v)) {
                return None;
            }
            Some([nums[0].round() as u8, nums[1].round() as u8, nums[2].round() as u8])
        }
        "hsl" | "hsla" => Some(hsl_to_rgb(nums[0], nums[1] / 100.0, nums[2] / 100.0)),
        _ => None,
    }
}

fn hsl_to_rgb(h: f64, s: f64, l: f64) -> [u8; 3] {
    let (s, l) = (s.clamp(0.0, 1.0), l.clamp(0.0, 1.0));
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = h.rem_euclid(360.0) / 60.0;
    let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
    let (r, g, b) = match hp as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    let to = |v: f64| ((v + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    [to(r), to(g), to(b)]
}

pub fn rgb_to_hsl(c: [u8; 3]) -> (f64, f64, f64) {
    let [r, g, b] = c.map(|v| v as f64 / 255.0);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let l = (max + min) / 2.0;
    let d = max - min;
    if d == 0.0 {
        return (0.0, 0.0, l * 100.0);
    }
    let s = d / (1.0 - (2.0 * l - 1.0).abs());
    let h = if max == r {
        60.0 * ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    (h, s * 100.0, l * 100.0)
}

/// A colour's rows: hex, rgb() and hsl(), each with its swatch.
pub fn colour_values(c: [u8; 3]) -> Vec<Out> {
    let (h, s, l) = rgb_to_hsl(c);
    let mut rows = vec![
        Out::copy("HEX", format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2])),
        Out::copy("RGB", format!("rgb({}, {}, {})", c[0], c[1], c[2])),
        Out::copy("HSL", format!("hsl({}, {}%, {}%)", h.round(), s.round(), l.round())),
    ];
    for r in &mut rows {
        r.swatch = Some(c);
    }
    rows
}

fn colour_rows(input: &str) -> Vec<Out> {
    match parse_colour(input) {
        Some(c) => colour_values(c),
        None => vec![Out::info("Colour", "Not a colour yet: try #3B82F6, rgb(59, 130, 246) or hsl(217, 91%, 60%)")],
    }
}

// ----------------------------------------------------------- clean link --

/// Query keys that only say where a click came from.
const TRACKERS: &[&str] = &[
    "fbclid",
    "gclid",
    "gclsrc",
    "dclid",
    "msclkid",
    "igshid",
    "igsh",
    "mc_cid",
    "mc_eid",
    "yclid",
    "_hsenc",
    "_hsmi",
    "mkt_tok",
    "oly_anon_id",
    "oly_enc_id",
    "vero_id",
    "wickedid",
    "twclid",
    "ttclid",
    "si",
    "s_cid",
    "ref_src",
    "ref_url",
    "spm",
    "scm",
    "share_id",
    "feature",
    "pp",
    "trk",
    "trackingid",
    "ncid",
    "srsltid",
];

/// `link` without its tracking: utm_* and the like dropped, and a Google or
/// Facebook redirect followed to where it goes.
pub fn clean_link(link: &str) -> String {
    let link = link.trim();
    let (base, query) = match link.split_once('?') {
        Some((b, q)) => (b, q),
        None => return link.to_string(),
    };
    let (query, fragment) = match query.split_once('#') {
        Some((q, f)) => (q, Some(f)),
        None => (query, None),
    };
    // Redirects: google.com/url?q=..., l.facebook.com/l.php?u=...
    let lower = base.to_ascii_lowercase();
    if lower.contains("google.") && lower.ends_with("/url") || lower.contains("facebook.com/l.php") {
        for pair in query.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                if matches!(k, "q" | "url" | "u") {
                    if let Some(target) = url_decode(v).filter(|t| t.starts_with("http")) {
                        return clean_link(&target);
                    }
                }
            }
        }
    }
    let kept: Vec<&str> = query
        .split('&')
        .filter(|pair| {
            let key = pair.split('=').next().unwrap_or("").to_ascii_lowercase();
            !pair.is_empty() && !key.starts_with("utm_") && !TRACKERS.contains(&key.as_str())
        })
        .collect();
    // Amazon's /ref=... path piece is tracking too.
    let base = match base.find("/ref=") {
        Some(i) if lower.contains("amazon.") => &base[..i],
        _ => base,
    };
    let mut out = base.to_string();
    if !kept.is_empty() {
        out.push('?');
        out.push_str(&kept.join("&"));
    }
    if let Some(f) = fragment {
        out.push('#');
        out.push_str(f);
    }
    out
}

fn clean_rows(input: &str) -> Vec<Out> {
    let t = input.trim();
    let clean = clean_link(t);
    let mut rows = vec![Out::copy("Clean link", clean.clone())];
    if clean == t {
        rows.push(Out::info("Link", "Nothing to take out: it was clean already"));
    } else if clean.starts_with("http") {
        rows.push(Out::open("Open", "Open the clean link", clean));
    }
    rows
}

// ------------------------------------------------------------ translate --

fn translate_rows(input: &str) -> Vec<Out> {
    let q = url_encode(input.trim());
    vec![
        Out::open(
            "Google Translate",
            "Translate into English",
            format!("https://translate.google.com/?sl=auto&tl=en&text={q}&op=translate"),
        ),
        Out::open(
            "Bing Translator",
            "Translate with Bing",
            format!("https://www.bing.com/translator?from=auto-detect&to=en&text={q}"),
        ),
        Out::info("Translate", "Opens in your browser: translating needs a service on the web"),
    ]
}

// ---------------------------------------------------------------- lorem --

const LOREM: &str = "Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do eiusmod tempor incididunt ut \
labore et dolore magna aliqua. Ut enim ad minim veniam, quis nostrud exercitation ullamco laboris nisi ut aliquip \
ex ea commodo consequat. Duis aute irure dolor in reprehenderit in voluptate velit esse cillum dolore eu fugiat \
nulla pariatur. Excepteur sint occaecat cupidatat non proident, sunt in culpa qui officia deserunt mollit anim id \
est laborum.";

fn lorem_rows(input: &str) -> Vec<Out> {
    let n = input.trim().parse::<usize>().unwrap_or(1).clamp(1, 20);
    let words: Vec<&str> = LOREM.split(' ').collect();
    vec![
        Out::copy(&format!("{n} paragraph{}", if n == 1 { "" } else { "s" }), vec![LOREM; n].join("\n\n")),
        Out::copy("One sentence", words[..19].join(" ")),
        Out::copy("Ten words", words[..10].join(" ").trim_end_matches(',').to_string()),
        Out::info("Lorem ipsum", "Type a number for more paragraphs"),
    ]
}

// ------------------------------------------------------------------- qr --

/// The QR code for `text`: its width in modules and which are dark, row by row.
pub fn qr(text: &str) -> Option<(usize, Vec<bool>)> {
    use qrcodegen::{QrCode, QrCodeEcc};
    let code = QrCode::encode_text(text, QrCodeEcc::Medium).ok()?;
    let n = code.size() as usize;
    let mut dark = Vec::with_capacity(n * n);
    for y in 0..n as i32 {
        for x in 0..n as i32 {
            dark.push(code.get_module(x, y));
        }
    }
    Some((n, dark))
}

/// The text of a Wi-Fi QR code (phones join the network by scanning it).
pub fn wifi_qr_text(ssid: &str, password: &str, open: bool) -> String {
    let esc = |s: &str| {
        s.chars()
            .flat_map(|c| if matches!(c, '\\' | ';' | ',' | ':' | '"') { vec!['\\', c] } else { vec![c] })
            .collect::<String>()
    };
    if open {
        format!("WIFI:T:nopass;S:{};;", esc(ssid))
    } else {
        format!("WIFI:T:WPA;S:{};P:{};;", esc(ssid), esc(password))
    }
}

/// A QR code as a picture: BGRA pixels, `scale` px a module, with the usual
/// four-module quiet border, black on white.
pub fn qr_pixels(n: usize, dark: &[bool], scale: usize) -> (usize, Vec<u8>) {
    let side = (n + 8) * scale;
    let mut px = vec![255u8; side * side * 4];
    for y in 0..n {
        for x in 0..n {
            if dark[y * n + x] {
                for dy in 0..scale {
                    let row = ((y + 4) * scale + dy) * side;
                    for dx in 0..scale {
                        let i = (row + (x + 4) * scale + dx) * 4;
                        px[i..i + 3].copy_from_slice(&[0, 0, 0]);
                    }
                }
            }
        }
    }
    (side, px)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cx_with<R>(f: impl FnOnce(&mut Ctx) -> R) -> R {
        let mut n = 0u8;
        let mut rnd = |b: &mut [u8]| {
            for v in b {
                n = n.wrapping_mul(97).wrapping_add(31);
                *v = n;
            }
        };
        let mut cx = Ctx { now_ms: 1_764_597_787_000, offset_min: 600, random: &mut rnd };
        f(&mut cx)
    }

    #[test]
    fn base64_round_trips() {
        assert_eq!(base64_encode(b"hello"), "aGVsbG8=");
        assert_eq!(base64_encode(b"hi!"), "aGkh");
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_decode("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(base64_decode("aGVsbG8").unwrap(), b"hello");
        assert_eq!(base64_decode("a-_z").unwrap(), base64_decode("a+/z").unwrap());
        assert_eq!(base64_decode("a"), None);
        assert_eq!(base64_decode("ab$c"), None);
        let rows = base64_rows("aGVsbG8gd29ybGQ=");
        assert_eq!(rows[0].run, Do::Copy("hello world".into()));
        // Plain words aren't decoded.
        assert_eq!(base64_rows("hello there").len(), 1);
    }

    #[test]
    fn urls() {
        assert_eq!(url_encode("a b&c/é"), "a%20b%26c%2F%C3%A9");
        assert_eq!(url_decode("a%20b+c%C3%A9").unwrap(), "a b cé");
        assert_eq!(url_decode("%zz"), None);
    }

    #[test]
    fn json_keeps_order() {
        let j = r#"{"b":1,"a":[1,2,{}],"s":"x, {y}: \"z\""}"#;
        assert_eq!(
            json_layout(j, 2),
            "{\n  \"b\": 1,\n  \"a\": [\n    1,\n    2,\n    {}\n  ],\n  \"s\": \"x, {y}: \\\"z\\\"\"\n}"
        );
        assert_eq!(json_layout(&json_layout(j, 2), 0), j);
        assert!(matches!(json_rows("{oops").as_slice(), [Out { run: Do::Info, .. }]));
    }

    #[test]
    fn hashes_are_right() {
        let h = hashes(b"abc");
        assert_eq!(h[0].1, "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(h[1].1, "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(h[2].1, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    #[test]
    fn uuids_have_their_version() {
        cx_with(|cx| {
            let v4 = uuid_v4(cx);
            assert_eq!(v4.len(), 36);
            assert_eq!(&v4[14..15], "4");
            assert!("89ab".contains(&v4[19..20]));
            let v7 = uuid_v7(cx);
            assert_eq!(&v7[14..15], "7");
            // The time is up front.
            let ms = format!("{:012x}", 1_764_597_787_000u64);
            assert_eq!(&v7[..13], format!("{}-{}", &ms[..8], &ms[8..12]));
        });
    }

    #[test]
    fn passwords() {
        cx_with(|cx| {
            let rows = password_rows("12", cx);
            match &rows[0].run {
                Do::Copy(p) => assert_eq!(p.len(), 12),
                _ => panic!(),
            }
            match &rows[2].run {
                Do::Copy(p) => assert!(p.chars().all(|c| c.is_ascii_digit()) && p.len() == 8),
                _ => panic!(),
            }
        });
    }

    #[test]
    fn case_changes() {
        let c: std::collections::HashMap<_, _> = cases("helloWorld from HTTPServer").into_iter().collect();
        assert_eq!(c["snake_case"], "hello_world_from_http_server");
        assert_eq!(c["camelCase"], "helloWorldFromHttpServer");
        assert_eq!(c["kebab-case"], "hello-world-from-http-server");
        assert_eq!(c["CONSTANT_CASE"], "HELLO_WORLD_FROM_HTTP_SERVER");
        assert_eq!(cases("hi there. bye now")[3].1, "Hi there. Bye now");
        assert_eq!(cases("the quick fox")[2].1, "The Quick Fox");
    }

    #[test]
    fn counting() {
        let c = counts("One two three.\nFour five! Six?");
        assert_eq!((c.words, c.lines, c.sentences), (6, 2, 3));
        assert_eq!(c.chars, 30);
    }

    #[test]
    fn times() {
        assert_eq!(iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso(1_764_597_787), "2025-12-01T14:03:07Z");
        assert_eq!(datetime(1_764_597_787, 600), "2025-12-02 00:03:07");
        assert_eq!(parse_datetime("2025-12-01T14:03:07Z", 600), Some(1_764_597_787));
        assert_eq!(parse_datetime("2025-12-02 00:03:07", 600), Some(1_764_597_787));
        assert_eq!(parse_datetime("2025-12-01", 0), Some(1_764_547_200));
        assert_eq!(parse_datetime("hello", 0), None);
        for d in [-1000, 0, 59, 10_000, 20_000, 738_000] {
            let (y, m, dd) = civil(d);
            assert_eq!(days_from_civil(y, m, dd), d);
        }
        cx_with(|cx| {
            let rows = time_rows("1764597787000", cx);
            assert_eq!(rows[1].run, Do::Copy("2025-12-01T14:03:07Z".into()));
            assert_eq!(rows[0].label, "Local (UTC+10:00)");
            let now = time_rows("", cx);
            assert_eq!(now[2].run, Do::Copy("1764597787".into()));
        });
    }

    #[test]
    fn colours() {
        assert_eq!(parse_colour("#3B82F6"), Some([0x3B, 0x82, 0xF6]));
        assert_eq!(parse_colour("fff"), Some([255, 255, 255]));
        assert_eq!(parse_colour("rgb(59, 130, 246)"), Some([59, 130, 246]));
        assert_eq!(parse_colour("10 20 30"), Some([10, 20, 30]));
        assert_eq!(parse_colour("hsl(0, 100%, 50%)"), Some([255, 0, 0]));
        assert_eq!(parse_colour("hsl(120deg 100% 25%)"), Some([0, 128, 0]));
        assert_eq!(parse_colour("rgb(300, 0, 0)"), None);
        assert_eq!(parse_colour("banana"), None);
        let rows = colour_values([255, 0, 0]);
        assert_eq!(rows[2].run, Do::Copy("hsl(0, 100%, 50%)".into()));
    }

    #[test]
    fn links_lose_tracking() {
        assert_eq!(
            clean_link("https://example.com/a?id=5&utm_source=x&fbclid=abc#top"),
            "https://example.com/a?id=5#top"
        );
        assert_eq!(clean_link("https://youtu.be/xyz?si=AbC"), "https://youtu.be/xyz");
        assert_eq!(
            clean_link("https://www.google.com/url?sa=t&url=https%3A%2F%2Fsite.org%2Fp%3Futm_medium%3Dz&ved=1"),
            "https://site.org/p"
        );
        assert_eq!(
            clean_link("https://www.amazon.com.au/dp/B0X/ref=sr_1_1?keywords=x"),
            "https://www.amazon.com.au/dp/B0X?keywords=x"
        );
        assert_eq!(clean_link("https://example.com"), "https://example.com");
    }

    #[test]
    fn qr_codes() {
        let (n, dark) = qr("https://example.com").unwrap();
        assert_eq!(dark.len(), n * n);
        assert!(n >= 21);
        // A finder pattern's corner is dark.
        assert!(dark[0]);
        let (side, px) = qr_pixels(n, &dark, 4);
        assert_eq!(side, (n + 8) * 4);
        assert_eq!(px.len(), side * side * 4);
        assert_eq!(wifi_qr_text("My;Net", "p:w", false), "WIFI:T:WPA;S:My\\;Net;P:p\\:w;;");
    }
}
