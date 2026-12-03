//! What Bulk rename (see `bulkrename`) works out: from a set of items and
//! what's typed (search, replace, options) the new name of each, the ones
//! that can't be used and why, and the renames themselves.
//!
//! It follows PowerToys' PowerRename, so what's known from there works here:
//! - *Search for* is plain text, or a regular expression (see `rx`) when
//!   that's on; *Replace with* may use `$1`, `$2` and `$&` (the whole match)
//!   with regular expressions.
//! - `${start=1,increment=1,padding=3}` in the replacement is a counter
//!   (`001`, `002`...), each item's turn in the order given. The words in
//!   braces are optional.
//! - `$YYYY $YY $MMMM $MMM $MM $DDDD $DDD $DD $hh $mm $ss` are the item's
//!   date (as it was last changed) and time, in local time.
//! - The name, the extension or both can be worked on, files and folders can
//!   be included or left alone, and the result's capitals can be set.
//!
//! Nothing here touches the disk but `apply`; everything else is a plan.

use crate::rx::{Caps, Regex};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Part {
    Name,
    Extension,
    Both,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format {
    Keep,
    Lower,
    Upper,
    /// Each word starts with a capital, bar the small ones (of, the, and).
    Title,
    /// Only the first letter has a capital.
    Sentence,
}

#[derive(Clone, Debug)]
pub struct Options {
    pub search: String,
    pub replace: String,
    pub regex: bool,
    pub case: bool,
    /// Every match in a name is replaced (else only the first).
    pub all: bool,
    pub part: Part,
    pub format: Format,
    pub files: bool,
    pub folders: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            search: String::new(),
            replace: String::new(),
            regex: false,
            case: false,
            all: true,
            part: Part::Name,
            format: Format::Keep,
            files: true,
            folders: true,
        }
    }
}

/// A local date and time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

impl Stamp {
    fn weekday(&self) -> usize {
        // Sakamoto's method: 0 is Sunday.
        const T: [i32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
        let y = if self.month < 3 { self.year - 1 } else { self.year };
        ((y + y / 4 - y / 100 + y / 400 + T[(self.month.clamp(1, 12) - 1) as usize] + self.day as i32) % 7) as usize
    }
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

/// One thing to rename.
#[derive(Clone, Debug)]
pub struct Input {
    pub path: String,
    pub folder: bool,
    pub stamp: Option<Stamp>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Problem {
    Empty,
    BadChars,
    BadEnd,
    Reserved,
    TooLong,
    Duplicate,
    Exists,
}

impl Problem {
    pub fn text(self) -> &'static str {
        match self {
            Problem::Empty => "The name would be empty",
            Problem::BadChars => "Names can't have \\ / : * ? \" < > |",
            Problem::BadEnd => "Names can't end in a dot or a space",
            Problem::Reserved => "Windows keeps that name for itself",
            Problem::TooLong => "The name is too long",
            Problem::Duplicate => "Another item gets the same name",
            Problem::Exists => "There's already one with that name",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Row {
    pub old: String,
    pub new: String,
    /// The item is one the options include (files or folders).
    pub eligible: bool,
    /// The item is ticked (it's renamed if it changes).
    pub on: bool,
    /// The new name differs from the old.
    pub changed: bool,
    pub problem: Option<Problem>,
}

impl Row {
    /// This row will be renamed.
    pub fn will(&self) -> bool {
        self.on && self.eligible && self.changed
    }
}

#[derive(Clone, Debug, Default)]
pub struct Plan {
    pub rows: Vec<Row>,
    /// The search isn't a valid pattern: why.
    pub error: Option<String>,
}

impl Plan {
    pub fn count(&self) -> usize {
        self.rows.iter().filter(|r| r.will()).count()
    }

    pub fn problems(&self) -> usize {
        self.rows.iter().filter(|r| r.will() && r.problem.is_some()).count()
    }

    /// (from, to) for every item that's renamed, as full paths.
    pub fn pairs(&self, inputs: &[Input]) -> Vec<(String, String)> {
        self.rows
            .iter()
            .zip(inputs)
            .filter(|(r, _)| r.will())
            .map(|(r, i)| (i.path.clone(), sibling(&i.path, &r.new)))
            .collect()
    }
}

/// `name` in the folder `path` is in.
pub fn sibling(path: &str, name: &str) -> String {
    match path.rfind(['\\', '/']) {
        Some(i) => format!("{}{name}", &path[..=i]),
        None => name.to_string(),
    }
}

/// The last part of a path.
pub fn file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

/// A name's text before its extension, and the extension (without the dot).
/// A folder's name is all text, and a name that only starts with a dot
/// (`.gitignore`) has no extension.
pub fn split(name: &str, folder: bool) -> (&str, &str) {
    if folder {
        return (name, "");
    }
    match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i + 1..]),
        _ => (name, ""),
    }
}

// ----------------------------------------------------------- templates --

#[derive(Clone, Copy, Debug, PartialEq)]
enum Date {
    Year4,
    Year2,
    MonthName,
    MonthShort,
    Month,
    DayName,
    DayShort,
    Day,
    Hour,
    Minute,
    Second,
}

#[derive(Clone, Debug)]
enum Piece {
    Lit(String),
    Group(usize),
    Counter { start: i64, step: i64, pad: usize },
    Date(Date),
}

/// "Replace with", broken into its parts.
struct Template(Vec<Piece>);

impl Template {
    fn parse(text: &str, regex: bool, groups: usize) -> Template {
        let s: Vec<char> = text.chars().collect();
        let mut out: Vec<Piece> = Vec::new();
        let mut lit = String::new();
        let mut i = 0;
        let flush = |lit: &mut String, out: &mut Vec<Piece>| {
            if !lit.is_empty() {
                out.push(Piece::Lit(std::mem::take(lit)));
            }
        };
        const DATES: [(&str, Date); 11] = [
            ("YYYY", Date::Year4),
            ("YY", Date::Year2),
            ("MMMM", Date::MonthName),
            ("MMM", Date::MonthShort),
            ("MM", Date::Month),
            ("DDDD", Date::DayName),
            ("DDD", Date::DayShort),
            ("DD", Date::Day),
            ("hh", Date::Hour),
            ("mm", Date::Minute),
            ("ss", Date::Second),
        ];
        while i < s.len() {
            if s[i] != '$' {
                lit.push(s[i]);
                i += 1;
                continue;
            }
            let rest: String = s[i + 1..].iter().collect();
            // $$ is a dollar sign.
            if rest.starts_with('$') {
                lit.push('$');
                i += 2;
                continue;
            }
            // ${...}: a counter, or a group's number.
            if let Some(inner) = rest.strip_prefix('{').and_then(|r| r.split('}').next().filter(|_| r.contains('}'))) {
                let used = inner.chars().count() + 2;
                if let Some(piece) = counter(inner) {
                    flush(&mut lit, &mut out);
                    out.push(piece);
                    i += 1 + used;
                    continue;
                }
                if regex {
                    if let Ok(n) = inner.trim().parse::<usize>() {
                        if n <= groups {
                            flush(&mut lit, &mut out);
                            out.push(Piece::Group(n));
                            i += 1 + used;
                            continue;
                        }
                    }
                }
            }
            if regex {
                if rest.starts_with('&') {
                    flush(&mut lit, &mut out);
                    out.push(Piece::Group(0));
                    i += 2;
                    continue;
                }
                let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).take(2).collect();
                if !digits.is_empty() {
                    // Two digits if there are that many groups, else one.
                    let two = digits.parse::<usize>().ok().filter(|&n| digits.len() == 2 && n <= groups);
                    let (n, used) = match two {
                        Some(n) => (n, 2),
                        None => (digits[..1].parse::<usize>().unwrap_or(0), 1),
                    };
                    if n <= groups {
                        flush(&mut lit, &mut out);
                        out.push(Piece::Group(n));
                        i += 1 + used;
                        continue;
                    }
                }
            }
            if let Some((word, d)) = DATES.iter().find(|(w, _)| rest.starts_with(w)) {
                flush(&mut lit, &mut out);
                out.push(Piece::Date(*d));
                i += 1 + word.len();
                continue;
            }
            lit.push('$');
            i += 1;
        }
        flush(&mut lit, &mut out);
        Template(out)
    }

    fn expand(&self, text: &[char], caps: Option<&Caps>, index: usize, stamp: Option<Stamp>) -> String {
        let mut out = String::new();
        for p in &self.0 {
            match p {
                Piece::Lit(s) => out.push_str(s),
                Piece::Group(n) => {
                    if let Some(Some((a, b))) = caps.and_then(|c| c.get(*n)) {
                        out.extend(&text[*a..*b]);
                    }
                }
                Piece::Counter { start, step, pad } => {
                    let v = start.saturating_add(step.saturating_mul(index as i64));
                    out.push_str(&format!("{v:0pad$}"));
                }
                Piece::Date(d) => {
                    let Some(t) = stamp else { continue };
                    out.push_str(&match d {
                        Date::Year4 => format!("{:04}", t.year),
                        Date::Year2 => format!("{:02}", t.year.rem_euclid(100)),
                        Date::MonthName => MONTHS[(t.month.clamp(1, 12) - 1) as usize].to_string(),
                        Date::MonthShort => MONTHS[(t.month.clamp(1, 12) - 1) as usize][..3].to_string(),
                        Date::Month => format!("{:02}", t.month),
                        Date::DayName => DAYS[t.weekday()].to_string(),
                        Date::DayShort => DAYS[t.weekday()][..3].to_string(),
                        Date::Day => format!("{:02}", t.day),
                        Date::Hour => format!("{:02}", t.hour),
                        Date::Minute => format!("{:02}", t.minute),
                        Date::Second => format!("{:02}", t.second),
                    });
                }
            }
        }
        out
    }
}

/// `start=1,increment=2,padding=3` (any of them, any order) as a counter.
fn counter(inner: &str) -> Option<Piece> {
    let (mut start, mut step, mut pad) = (1i64, 1i64, 0usize);
    let mut any = false;
    for kv in inner.split(',') {
        let (k, v) = kv.split_once('=')?;
        let v = v.trim();
        match k.trim().to_lowercase().as_str() {
            "start" => start = v.parse().ok()?,
            "increment" | "step" => step = v.parse().ok()?,
            "padding" | "pad" => pad = v.parse::<usize>().ok()?.min(20),
            _ => return None,
        }
        any = true;
    }
    any.then_some(Piece::Counter { start, step, pad })
}

// ------------------------------------------------------------- planning --

/// What `plan` does to each name, built once from the options.
struct Worker {
    rx: Option<Regex>,
    tpl: Template,
    all: bool,
    format: Format,
}

impl Worker {
    fn new(o: &Options) -> Result<Worker, String> {
        let rx = if o.search.is_empty() {
            None
        } else if o.regex {
            Some(Regex::new(&o.search, !o.case)?)
        } else {
            Some(Regex::literal(&o.search, !o.case))
        };
        let groups = rx.as_ref().map_or(0, Regex::groups);
        Ok(Worker { rx, tpl: Template::parse(&o.replace, o.regex, groups), all: o.all, format: o.format })
    }

    fn run(&self, text: &str, index: usize, stamp: Option<Stamp>) -> String {
        let chars: Vec<char> = text.chars().collect();
        let mut out = String::new();
        if let Some(rx) = &self.rx {
            let (mut pos, mut at) = (0, 0);
            while at <= chars.len() {
                let Some(caps) = rx.find(&chars, at) else { break };
                let Some((s, e)) = caps[0] else { break };
                out.extend(&chars[pos..s]);
                out.push_str(&self.tpl.expand(&chars, Some(&caps), index, stamp));
                pos = e;
                if !self.all {
                    break;
                }
                if e == s {
                    // Nothing matched: step over a character so it ends.
                    if s >= chars.len() {
                        break;
                    }
                    out.push(chars[s]);
                    pos = s + 1;
                    at = s + 1;
                } else {
                    at = e;
                }
            }
            out.extend(&chars[pos.min(chars.len())..]);
        } else {
            out = text.to_string();
        }
        set_case(&out, self.format)
    }

    fn name(&self, old: &str, folder: bool, part: Part, index: usize, stamp: Option<Stamp>) -> String {
        let (stem, ext) = split(old, folder);
        match part {
            Part::Both => self.run(old, index, stamp),
            Part::Name => {
                let ext = if ext.is_empty() { String::new() } else { format!(".{ext}") };
                format!("{}{ext}", self.run(stem, index, stamp))
            }
            Part::Extension if ext.is_empty() => old.to_string(),
            Part::Extension => {
                let e = self.run(ext, index, stamp);
                if e.is_empty() {
                    stem.to_string()
                } else {
                    format!("{stem}.{e}")
                }
            }
        }
    }
}

const SMALL: [&str; 17] =
    ["a", "an", "and", "as", "at", "but", "by", "for", "in", "nor", "of", "on", "or", "the", "to", "up", "via"];

/// `s` with its capitals set as `f` says.
pub fn set_case(s: &str, f: Format) -> String {
    match f {
        Format::Keep => s.to_string(),
        Format::Lower => s.to_lowercase(),
        Format::Upper => s.to_uppercase(),
        Format::Sentence => {
            let mut done = false;
            s.chars()
                .map(|c| {
                    if !done && c.is_alphabetic() {
                        done = true;
                        c.to_uppercase().collect::<String>()
                    } else {
                        c.to_lowercase().collect::<String>()
                    }
                })
                .collect()
        }
        Format::Title => {
            let chars: Vec<char> = s.chars().collect();
            let mut out = String::new();
            let (mut i, mut first) = (0, true);
            while i < chars.len() {
                if !chars[i].is_alphanumeric() {
                    out.push(chars[i]);
                    i += 1;
                    continue;
                }
                // A word: letters and digits, with apostrophes inside it.
                let from = i;
                while i < chars.len()
                    && (chars[i].is_alphanumeric()
                        || (matches!(chars[i], '\'' | '\u{2019}')
                            && chars.get(i + 1).is_some_and(|c| c.is_alphabetic())))
                {
                    i += 1;
                }
                let word: String = chars[from..i].iter().collect::<String>().to_lowercase();
                if !first && SMALL.contains(&word.as_str()) {
                    out.push_str(&word);
                } else {
                    let mut w = word.chars();
                    if let Some(c) = w.next() {
                        out.extend(c.to_uppercase());
                        out.push_str(w.as_str());
                    }
                }
                first = false;
            }
            out
        }
    }
}

/// Plans the renames: each input's new name and what's wrong with it.
/// `ticked[i]` false leaves item `i` out (as a ticked box in the list does);
/// `exists(path)` says whether something is on disk there.
pub fn plan(inputs: &[Input], ticked: &[bool], o: &Options, exists: &dyn Fn(&str) -> bool) -> Plan {
    let worker = match Worker::new(o) {
        Ok(w) => w,
        Err(e) => {
            let rows = inputs
                .iter()
                .map(|i| {
                    let old = file_name(&i.path).to_string();
                    Row { new: old.clone(), old, eligible: false, on: false, changed: false, problem: None }
                })
                .collect();
            return Plan { rows, error: Some(e) };
        }
    };
    let mut rows: Vec<Row> = Vec::with_capacity(inputs.len());
    let mut number = 0usize;
    for (n, i) in inputs.iter().enumerate() {
        let old = file_name(&i.path).to_string();
        let eligible = if i.folder { o.folders } else { o.files };
        let new = if eligible {
            let name = worker.name(&old, i.folder, o.part, number, i.stamp);
            number += 1;
            name
        } else {
            old.clone()
        };
        let changed = new != old;
        rows.push(Row { old, new, eligible, on: ticked.get(n).copied().unwrap_or(true), changed, problem: None });
    }
    // Where each item ends up (the ones not renamed stay where they are).
    let key = |path: &str| path.to_lowercase().replace('/', "\\");
    let end = |i: usize| -> String {
        if rows[i].will() {
            key(&sibling(&inputs[i].path, &rows[i].new))
        } else {
            key(&inputs[i].path)
        }
    };
    let ends: Vec<String> = (0..rows.len()).map(end).collect();
    let leaving: std::collections::HashSet<String> =
        (0..rows.len()).filter(|&i| rows[i].will()).map(|i| key(&inputs[i].path)).collect();
    for i in 0..rows.len() {
        if !rows[i].will() {
            continue;
        }
        rows[i].problem = check(&rows[i].new).or_else(|| {
            if ends.iter().enumerate().any(|(j, e)| j != i && *e == ends[i]) {
                return Some(Problem::Duplicate);
            }
            let own = key(&inputs[i].path);
            let target = sibling(&inputs[i].path, &rows[i].new);
            // On disk already, and not an item that's moving out of the way.
            (ends[i] != own && !leaving.contains(&ends[i]) && exists(&target)).then_some(Problem::Exists)
        });
    }
    Plan { rows, error: None }
}

/// What's wrong with `name` as a file's name, in itself.
fn check(name: &str) -> Option<Problem> {
    if name.trim().is_empty() {
        return Some(Problem::Empty);
    }
    if name.chars().any(|c| "\\/:*?\"<>|".contains(c) || c.is_control()) {
        return Some(Problem::BadChars);
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return Some(Problem::BadEnd);
    }
    if name.encode_utf16().count() > 255 {
        return Some(Problem::TooLong);
    }
    let base = name.split('.').next().unwrap_or("").trim_end().to_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&base.as_str())
        || (base.len() == 4
            && (base.starts_with("COM") || base.starts_with("LPT"))
            && base.ends_with(|c: char| ('1'..='9').contains(&c)));
    reserved.then_some(Problem::Reserved)
}

// ---------------------------------------------------------------- doing --

/// What `apply` did: the renames that went through (from, to) and what
/// didn't (a line each, saying which and why).
#[derive(Default, Debug)]
pub struct Applied {
    pub done: Vec<(String, String)>,
    pub failed: Vec<String>,
}

/// Renames each (from, to). Every item goes to a temporary name first and
/// then to its own, so names can be swapped or shifted along (a to b, b to
/// c) and a change of capitals works. An item that can't go is put back.
pub fn apply(pairs: &[(String, String)]) -> Applied {
    let mut out = Applied::default();
    let mut moved: Vec<(usize, String)> = Vec::new();
    let tag = std::process::id();
    for (n, (from, to)) in pairs.iter().enumerate() {
        if from == to {
            continue;
        }
        let tmp = sibling(from, &format!(".cascade-rename-{tag}-{n}"));
        match std::fs::rename(from, &tmp) {
            Ok(()) => moved.push((n, tmp)),
            Err(e) => out.failed.push(format!("{}: {e}", file_name(from))),
        }
    }
    for (n, tmp) in moved {
        let (from, to) = &pairs[n];
        // Never over something that's there (a race, or a name not checked).
        let free = !std::path::Path::new(to).exists() || to.eq_ignore_ascii_case(from);
        let result = if free { std::fs::rename(&tmp, to) } else { Err(std::io::Error::other("it already exists")) };
        match result {
            Ok(()) => out.done.push((from.clone(), to.clone())),
            Err(e) => {
                let _ = std::fs::rename(&tmp, from);
                out.failed.push(format!("{}: {e}", file_name(to)));
            }
        }
    }
    out
}

/// The same renames the other way round (to take them back).
pub fn reversed(pairs: &[(String, String)]) -> Vec<(String, String)> {
    pairs.iter().map(|(a, b)| (b.clone(), a.clone())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(path: &str) -> Input {
        Input { path: path.into(), folder: false, stamp: None }
    }

    fn names(plan: &Plan) -> Vec<String> {
        plan.rows.iter().map(|r| r.new.clone()).collect()
    }

    fn run(files: &[&str], o: &Options) -> Plan {
        let inputs: Vec<Input> = files.iter().map(|f| input(f)).collect();
        plan(&inputs, &[], o, &|_| false)
    }

    #[test]
    fn plain_text_replace() {
        let o = Options { search: "IMG_".into(), replace: "Trip ".into(), ..Default::default() };
        let p = run(&["C:\\p\\IMG_001.jpg", "C:\\p\\IMG_002.jpg"], &o);
        assert_eq!(names(&p), ["Trip 001.jpg", "Trip 002.jpg"]);
        assert_eq!(p.count(), 2);
    }

    #[test]
    fn extension_survives_a_name_change() {
        let o = Options { search: "jpg".into(), replace: "x".into(), ..Default::default() };
        // The name's "jpg" goes, the extension's stays.
        assert_eq!(names(&run(&["C:\\a\\jpg.jpg"], &o)), ["x.jpg"]);
        let o = Options { search: "jpg".into(), replace: "png".into(), part: Part::Extension, ..Default::default() };
        assert_eq!(names(&run(&["C:\\a\\jpg.jpg"], &o)), ["jpg.png"]);
        let o = Options { search: "jpg".into(), replace: "png".into(), part: Part::Both, ..Default::default() };
        assert_eq!(names(&run(&["C:\\a\\jpg.jpg"], &o)), ["png.png"]);
    }

    #[test]
    fn match_case_and_first_only() {
        let mut o = Options { search: "a".into(), replace: "-".into(), ..Default::default() };
        assert_eq!(names(&run(&["C:\\x\\AaA.txt"], &o)), ["---.txt"]);
        o.case = true;
        assert_eq!(names(&run(&["C:\\x\\AaA.txt"], &o)), ["A-A.txt"]);
        o.case = false;
        o.all = false;
        assert_eq!(names(&run(&["C:\\x\\AaA.txt"], &o)), ["-aA.txt"]);
    }

    #[test]
    fn regex_groups_and_whole_match() {
        let o = Options { search: r"(\d+)-(\d+)".into(), replace: "$2_$1".into(), regex: true, ..Default::default() };
        assert_eq!(names(&run(&["C:\\x\\12-34.txt"], &o)), ["34_12.txt"]);
        let o = Options { search: r"\d+".into(), replace: "[$&]".into(), regex: true, ..Default::default() };
        assert_eq!(names(&run(&["C:\\x\\a1b22.txt"], &o)), ["a[1]b[22].txt"]);
        // Without regular expressions $1 is just text.
        let o = Options { search: "a".into(), replace: "$1".into(), ..Default::default() };
        assert_eq!(names(&run(&["C:\\x\\a.txt"], &o)), ["$1.txt"]);
    }

    #[test]
    fn anchors_add_to_the_ends() {
        let o = Options { search: "^".into(), replace: "New ".into(), regex: true, ..Default::default() };
        assert_eq!(names(&run(&["C:\\x\\a.txt"], &o)), ["New a.txt"]);
        let o = Options { search: "$".into(), replace: " copy".into(), regex: true, ..Default::default() };
        assert_eq!(names(&run(&["C:\\x\\a.txt"], &o)), ["a copy.txt"]);
    }

    #[test]
    fn counters() {
        let o = Options {
            search: "^.*$".into(),
            replace: "Holiday ${start=1,increment=1,padding=3}".into(),
            regex: true,
            ..Default::default()
        };
        let p = run(&["C:\\x\\a.jpg", "C:\\x\\b.jpg", "C:\\x\\c.jpg"], &o);
        assert_eq!(names(&p), ["Holiday 001.jpg", "Holiday 002.jpg", "Holiday 003.jpg"]);
        let o = Options {
            search: "^".into(),
            replace: "${start=10,increment=5}-".into(),
            regex: true,
            ..Default::default()
        };
        assert_eq!(names(&run(&["C:\\x\\a", "C:\\x\\b"], &o)), ["10-a", "15-b"]);
        // A counter next to a group number doesn't blur into it.
        let o = Options { search: "(a)".into(), replace: "$1${start=5}".into(), regex: true, ..Default::default() };
        assert_eq!(names(&run(&["C:\\x\\a"], &o)), ["a5"]);
    }

    #[test]
    fn dates() {
        let stamp = Stamp { year: 2026, month: 12, day: 3, hour: 9, minute: 5, second: 7 };
        let inputs = vec![Input { path: "C:\\x\\a.txt".into(), folder: false, stamp: Some(stamp) }];
        let o = Options {
            search: "^".into(),
            replace: "$YYYY-$MM-$DD $hh.$mm.$ss ".into(),
            regex: true,
            ..Default::default()
        };
        let p = plan(&inputs, &[], &o, &|_| false);
        assert_eq!(p.rows[0].new, "2026-12-03 09.05.07 a.txt");
        let o = Options { search: "^".into(), replace: "$DDDD $MMMM $YY ".into(), regex: true, ..Default::default() };
        assert_eq!(plan(&inputs, &[], &o, &|_| false).rows[0].new, "Thursday December 26 a.txt");
    }

    #[test]
    fn capitals() {
        assert_eq!(set_case("the lord OF the rings", Format::Title), "The Lord of the Rings");
        assert_eq!(set_case("don't STOP", Format::Title), "Don't Stop");
        assert_eq!(set_case("hello WORLD", Format::Sentence), "Hello world");
        assert_eq!(set_case("Hello", Format::Upper), "HELLO");
        let o = Options { format: Format::Upper, ..Default::default() };
        // No search: the capitals alone still apply (to the name, not the extension).
        assert_eq!(names(&run(&["C:\\x\\abc.txt"], &o)), ["ABC.txt"]);
    }

    #[test]
    fn files_and_folders() {
        let inputs = vec![input("C:\\x\\a.txt"), Input { path: "C:\\x\\a".into(), folder: true, stamp: None }];
        let o = Options { search: "a".into(), replace: "b".into(), folders: false, ..Default::default() };
        let p = plan(&inputs, &[], &o, &|_| false);
        assert_eq!(names(&p), ["b.txt", "a"]);
        assert_eq!(p.count(), 1);
        // A folder with a dot in it keeps all of its name.
        assert_eq!(split("v1.2", true), ("v1.2", ""));
        assert_eq!(split(".gitignore", false), (".gitignore", ""));
        assert_eq!(split("a.tar.gz", false), ("a.tar", "gz"));
    }

    #[test]
    fn unticked_items_stay() {
        let inputs = vec![input("C:\\x\\a.txt"), input("C:\\x\\ab.txt")];
        let o = Options { search: "a".into(), replace: "z".into(), ..Default::default() };
        let p = plan(&inputs, &[true, false], &o, &|_| false);
        assert_eq!(p.count(), 1);
        assert_eq!(p.pairs(&inputs), vec![("C:\\x\\a.txt".to_string(), "C:\\x\\z.txt".to_string())]);
    }

    #[test]
    fn problems() {
        let o = Options { search: "a".into(), replace: "".into(), ..Default::default() };
        assert_eq!(run(&["C:\\x\\a.txt"], &o).rows[0].new, ".txt");
        let o = Options { search: "a".into(), replace: "?".into(), ..Default::default() };
        assert_eq!(run(&["C:\\x\\a.txt"], &o).rows[0].problem, Some(Problem::BadChars));
        let o = Options { search: "a".into(), replace: "con".into(), ..Default::default() };
        assert_eq!(run(&["C:\\x\\a.txt"], &o).rows[0].problem, Some(Problem::Reserved));
        let o = Options { search: "a".into(), replace: "x ".into(), ..Default::default() };
        assert_eq!(run(&["C:\\x\\a.txt"], &o).rows[0].problem, None);
        let o = Options { search: ".txt".into(), replace: ".".into(), part: Part::Both, ..Default::default() };
        assert_eq!(run(&["C:\\x\\a.txt"], &o).rows[0].problem, Some(Problem::BadEnd));
    }

    #[test]
    fn two_items_the_same_name() {
        let o = Options { search: "[12]".into(), replace: "x".into(), regex: true, ..Default::default() };
        let p = run(&["C:\\x\\a1.txt", "C:\\x\\a2.txt", "C:\\x\\b.txt"], &o);
        assert_eq!(p.rows[0].problem, Some(Problem::Duplicate));
        assert_eq!(p.rows[1].problem, Some(Problem::Duplicate));
        assert_eq!(p.problems(), 2);
    }

    #[test]
    fn names_already_taken() {
        let inputs = vec![input("C:\\x\\a.txt"), input("C:\\x\\b.txt")];
        let o = Options { search: "a".into(), replace: "c".into(), ..Default::default() };
        let taken = |p: &str| p == "C:\\x\\c.txt";
        let p = plan(&inputs, &[], &o, &taken);
        assert_eq!(p.rows[0].problem, Some(Problem::Exists));
        // But a name that's about to be freed is fine (a to b, b to c).
        let inputs = vec![input("C:\\x\\a"), input("C:\\x\\b")];
        let o = Options { search: "a".into(), replace: "b".into(), ..Default::default() };
        let p = plan(&inputs, &[], &o, &|t| t == "C:\\x\\b");
        // b isn't renamed (nothing to change), so a can't take its name.
        assert_eq!(p.rows[0].problem, Some(Problem::Duplicate));
        // Only the capitals change: the same file, so no clash.
        let inputs = vec![input("C:\\x\\a.txt")];
        let o = Options { format: Format::Upper, ..Default::default() };
        let p = plan(&inputs, &[], &o, &|t| t.eq_ignore_ascii_case("C:\\x\\A.txt"));
        assert_eq!(p.rows[0].problem, None);
    }

    #[test]
    fn a_bad_pattern_is_an_error_not_a_crash() {
        let o = Options { search: "(a".into(), replace: "b".into(), regex: true, ..Default::default() };
        let p = run(&["C:\\x\\a.txt"], &o);
        assert!(p.error.is_some());
        assert_eq!(p.count(), 0);
    }

    #[test]
    fn renaming_on_disk_with_a_swap() {
        let dir = std::env::temp_dir().join(format!("cascade-renamer-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b, c) = (dir.join("a.txt"), dir.join("b.txt"), dir.join("c.txt"));
        std::fs::write(&a, "A").unwrap();
        std::fs::write(&b, "B").unwrap();
        let s = |p: &std::path::Path| p.to_string_lossy().into_owned();
        // a and b swap, a free name is taken, and a missing file fails alone.
        let pairs = vec![(s(&a), s(&b)), (s(&b), s(&a)), (s(&dir.join("gone.txt")), s(&c))];
        let r = apply(&pairs);
        assert_eq!(r.done.len(), 2);
        assert_eq!(r.failed.len(), 1);
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "B");
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "A");
        // And back again.
        let back = apply(&reversed(&r.done));
        assert_eq!(back.done.len(), 2);
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "A");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
