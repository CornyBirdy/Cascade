//! Widget cards from packages: what a host package shows in the widgets
//! panel. The package sends what's on a card and Cascade draws it in its
//! own look (see `widgets::pkg`), so a package needs no drawing code and
//! every card from every package looks of a piece.
//!
//! A package sends a card as one line: `card <widget id>\t<json>`, the JSON
//! being a `Card`. Send it again whenever it changes; the last one sent
//! stands. Every field may be left out:
//!
//! ```json
//! {
//!   "title": "Pull requests", "badge": "3",
//!   "value": "$1,204.50", "delta": "+12%", "tone": "good", "sub": "Today, 14 payments",
//!   "spark": [3, 5, 4, 8],
//!   "rows": [{ "text": "Fix the dock", "sub": "cascade #182", "value": "2h",
//!              "tone": "warn", "icon": "E73E", "url": "https://github.com/...", "action": "pr-182" }],
//!   "empty": "Nothing to review", "error": "Your token was turned down", "setup": true,
//!   "link": "https://github.com/pulls", "updated": 1766550000
//! }
//! ```
//!
//! A row with a `url` opens it (https only); one with an `action` sends
//! `click <widget>\t<action>` back to the package. An `error` with `setup`
//! offers a button that opens the package's settings.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// A line on a card.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct Row {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub sub: String,
    /// On the right: a number, a time, a status.
    #[serde(default)]
    pub value: String,
    /// The value's colour: `good`, `bad`, `warn` (or none).
    #[serde(default)]
    pub tone: String,
    /// A glyph of Windows' icon font, as hex.
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub action: String,
}

/// What a package's card shows.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct Card {
    /// Over the card (else the widget's name from the manifest).
    #[serde(default)]
    pub title: String,
    /// A count beside the title.
    #[serde(default)]
    pub badge: String,
    /// One big figure (a total, a price), its change and a line under it.
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub delta: String,
    #[serde(default)]
    pub tone: String,
    #[serde(default)]
    pub sub: String,
    /// A small graph under the figure, oldest first.
    #[serde(default)]
    pub spark: Vec<f32>,
    #[serde(default)]
    pub rows: Vec<Row>,
    /// What it says when there are no rows and no figure.
    #[serde(default)]
    pub empty: String,
    /// Something went wrong (signed out, offline); `setup`: the package's settings fix it.
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub setup: bool,
    /// What the card's title opens (https).
    #[serde(default)]
    pub link: String,
    /// When its data was read (seconds since 1970), shown as "2 min ago".
    #[serde(default)]
    pub updated: u64,
}

/// Rows a card keeps at most (more is never shown).
pub const MAX_ROWS: usize = 12;

impl Card {
    /// Reads a card line's JSON (kept within reason: long lists are cut).
    pub fn parse(json: &str) -> Option<Card> {
        let mut c: Card = serde_json::from_str(json).ok()?;
        c.rows.truncate(MAX_ROWS);
        c.spark.retain(|v| v.is_finite());
        if c.spark.len() > 200 {
            c.spark.drain(..c.spark.len() - 200);
        }
        for r in &mut c.rows {
            if !safe_link(&r.url) {
                r.url.clear();
            }
        }
        if !safe_link(&c.link) {
            c.link.clear();
        }
        Some(c)
    }

    /// Whether there's anything to show but its title.
    pub fn is_blank(&self) -> bool {
        self.value.is_empty() && self.rows.is_empty() && self.spark.len() < 2
    }
}

/// Only web pages open from a card (never a file or a program).
pub fn safe_link(url: &str) -> bool {
    url.is_empty() || (url.starts_with("https://") && !url.chars().any(|c| c.is_whitespace() || c == '"'))
}

/// Every package card sent so far: (package id, widget id) to its card.
pub type Store = HashMap<(String, String), Card>;

/// One line from a host package: `card <widget>\t<json>`.
pub fn parse_line(line: &str) -> Option<(String, Card)> {
    let rest = line.strip_prefix("card ")?;
    let (widget, json) = rest.split_once('\t')?;
    let widget = widget.trim();
    if !super::valid_id(widget) {
        return None;
    }
    Some((widget.to_string(), Card::parse(json)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_card_lines() {
        let (w, c) = parse_line(
            r#"card prs	{"title":"Pull requests","badge":"2","rows":[{"text":"Fix it","url":"https://github.com/a/b/pull/1"},{"text":"Bad","url":"file:///C:/x.exe"}]}"#,
        )
        .unwrap();
        assert_eq!(w, "prs");
        assert_eq!(c.badge, "2");
        assert_eq!(c.rows[0].url, "https://github.com/a/b/pull/1");
        // Only web pages open from a card.
        assert_eq!(c.rows[1].url, "");
        assert!(parse_line("card Bad Id\t{}").is_none());
        assert!(parse_line("card prs\tnot json").is_none());
        assert!(parse_line("popup info\thi").is_none());
        assert!(Card::default().is_blank());
    }
}
