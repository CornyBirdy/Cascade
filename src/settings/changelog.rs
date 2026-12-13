//! The changelog page: the newest dated sections of CHANGELOG.md, read when
//! the program was built (so it works offline, and a beta build shows its
//! own entries), as a card for each change: its name, and the start of what
//! it says.

use super::{heading, row, Ctl, Row};

const TEXT: &str = include_str!("../../CHANGELOG.md");
/// How many dated sections to list (the rest are one click away on GitHub).
const SECTIONS: usize = 6;
/// About three lines of a card's description.
const SUMMARY: usize = 240;

fn leak(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

/// Plain text from a line of the changelog's markdown.
fn plain(s: &str) -> String {
    let s = s.replace("(untested on Windows)", "").replace(['*', '`'], "");
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// At most `max` characters, cut after a sentence or at a word.
fn shorten(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let cut: String = s.chars().take(max).collect();
    if let Some(i) = cut.rfind(". ").filter(|&i| i > max / 2) {
        return cut[..=i].to_string();
    }
    let at = cut.rfind(' ').unwrap_or(cut.len());
    format!("{}\u{2026}", cut[..at].trim_end_matches([',', ';', ':', ' ']))
}

fn parse() -> Vec<Row> {
    let mut out = vec![row(
        "changelog",
        "Release notes on GitHub",
        "Every build, with its full notes, on the project's releases page.",
        Ctl::Button("Open"),
    )];
    let (mut dates, mut n) = (0, 0);
    for line in TEXT.lines() {
        n += 1;
        if let Some(date) = line.strip_prefix("## ") {
            dates += 1;
            if dates > SECTIONS {
                break;
            }
            let title = if dates == 1 { format!("{} (newest)", date.trim()) } else { date.trim().to_string() };
            out.push(heading(leak(format!("cl_d{n}")), leak(title)));
        } else if dates == 0 {
            continue;
        } else if let Some(kind) = line.strip_prefix("**").and_then(|l| l.strip_suffix("**")) {
            out.push(heading(leak(format!("cl_k{n}")), leak(kind.to_string())));
        } else if let Some(item) = line.strip_prefix("- ") {
            // "**Name** (untested on Windows): what it does".
            let (name, rest) = match item.strip_prefix("**").and_then(|i| i.split_once("**")) {
                Some((name, rest)) => (plain(name), plain(rest)),
                None => (shorten(&plain(item), 70), String::new()),
            };
            let rest = rest.trim_start_matches([':', ',', ' ']);
            let rest = shorten(rest, SUMMARY);
            out.push(row(leak(format!("cl_{n}")), leak(name), leak(rest), Ctl::Note));
        }
    }
    out
}

pub(super) fn rows() -> Vec<Row> {
    thread_local! {
        static ROWS: Vec<Row> = parse();
    }
    ROWS.with(|r| r.clone())
}
