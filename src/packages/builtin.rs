//! Cascade's own widgets panel cards, written as package cards (see
//! `cards`), for a package that shows Cascade somewhere else: Desk
//! dashboard watches `cascade.calendar`, `cascade.timer` and so on, and
//! draws them like any other card. Their rows' actions come back as
//! `press cascade.<widget>\t<action>` (see `share`), which Cascade does as
//! if the card in the panel had been clicked (`ui`'s `builtin_press`).
//!
//! The music, weather and stats cards aren't here: they go as their own
//! lines (`media`, `weather`, `stats`), which a dashboard draws its own way.

use super::cards::{Card, Row};
use crate::clipboard::{Clips, Kind};
use crate::ics::Event;
use crate::notifications::{Access, Snapshot};
use crate::panelinfo::{self, Info, RecentFile};
use crate::pomodoro::{Pomodoro, QuickTimer};

/// The "package" Cascade's own cards are under: `cascade.<widget>`.
pub const ID: &str = "cascade";

/// The panel cards that can be shared, by their `widgets_panel` names.
pub const NAMES: &[&str] =
    &["notifications", "phone", "calendar", "focus", "timer", "clocks", "storage", "recycle", "files", "clipboard"];

/// What the cards are made from.
pub struct Src<'a> {
    pub notifs: &'a Snapshot,
    pub events: &'a [Event],
    /// Local time now, seconds (as the events are).
    pub now: i64,
    pub clips: &'a Clips,
    pub pomo: &'a Pomodoro,
    pub quick: Option<&'a QuickTimer>,
    pub info: &'a Info,
    /// The world clocks: place, its time ("3:04 PM") and the day there if
    /// it isn't today's ("Tomorrow").
    pub clocks: &'a [(String, String, String)],
}

/// Card `name` as it is now (None: not one of `NAMES`).
pub fn card(name: &str, s: &Src) -> Option<Card> {
    Some(match name {
        "notifications" => notifications(s, false),
        "phone" => notifications(s, true),
        "calendar" => calendar(s),
        "focus" => focus(s.pomo),
        "timer" => timer(s.quick),
        "clocks" => clocks(s.clocks),
        "storage" => storage(s.info),
        "recycle" => recycle(s.info),
        "files" => files(s.info),
        "clipboard" => clipboard(s.clips),
        _ => return None,
    })
}

fn notifications(s: &Src, phone: bool) -> Card {
    let mut c = Card { title: if phone { "Phone" } else { "Notifications" }.into(), ..Default::default() };
    if s.notifs.access == Access::Denied {
        c.error = "Windows isn't letting Cascade read notifications (Settings > Privacy > Notifications).".into();
        return c;
    }
    let list: Vec<_> = s
        .notifs
        .items
        .iter()
        .filter(|n| !phone || crate::media::is_phone(&n.aumid))
        .take(super::cards::MAX_ROWS - 1)
        .collect();
    if !list.is_empty() {
        c.badge = list.len().to_string();
    }
    for n in &list {
        let text = if n.title.is_empty() { n.app.clone() } else { n.title.clone() };
        let sub = match (n.app.is_empty() || phone, n.body.is_empty()) {
            (false, false) => format!("{} \u{b7} {}", n.app, n.body),
            (false, true) => n.app.clone(),
            (true, _) => n.body.clone(),
        };
        let mut r = Row::new(text).under(sub);
        if !phone {
            r = r.action(format!("open:{}", n.id));
        }
        c.rows.push(r);
    }
    if !phone && !list.is_empty() {
        c.rows.push(Row::new("Clear all").action("clear"));
    }
    c.empty = if phone { "Nothing from your phone" } else { "No new notifications" }.into();
    c
}

trait RowExt {
    fn under(self, s: String) -> Row;
    fn action(self, a: impl Into<String>) -> Row;
    fn value(self, v: String) -> Row;
}

impl RowExt for Row {
    fn under(mut self, s: String) -> Row {
        self.sub = s;
        self
    }
    fn action(mut self, a: impl Into<String>) -> Row {
        self.action = a.into();
        self
    }
    fn value(mut self, v: String) -> Row {
        self.value = v;
        self
    }
}

impl Row {
    fn new(text: impl Into<String>) -> Row {
        Row { text: text.into(), ..Default::default() }
    }
}

const DAY: i64 = 86_400;
const WEEKDAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

/// "3:04 PM".
pub fn clock_text(secs_of_day: i64) -> String {
    let (h, m) = (secs_of_day.rem_euclid(DAY) / 3600, secs_of_day.rem_euclid(3600) / 60);
    let ampm = if h >= 12 { "PM" } else { "AM" };
    format!("{}:{m:02} {ampm}", if h % 12 == 0 { 12 } else { h % 12 })
}

/// "Today", "Tomorrow", "Friday" (within the week), else "in 9 days".
fn day_text(day: i64, today: i64) -> String {
    match day - today {
        0 => "Today".into(),
        1 => "Tomorrow".into(),
        -1 => "Yesterday".into(),
        // 1970-01-01 was a Thursday.
        2..=6 => WEEKDAYS[(day + 3).rem_euclid(7) as usize].into(),
        n => format!("in {n} days"),
    }
}

fn calendar(s: &Src) -> Card {
    let today = s.now.div_euclid(DAY);
    let mut c = Card { title: "Calendar".into(), empty: "Nothing coming up this week".into(), ..Default::default() };
    for e in s.events.iter().filter(|e| e.end > s.now && e.start < s.now + 7 * DAY).take(super::cards::MAX_ROWS) {
        let day = e.start.div_euclid(DAY).max(today);
        let when = if e.all_day {
            format!("{} \u{b7} all day", day_text(day, today))
        } else if e.start <= s.now {
            format!("Now, until {}", clock_text(e.end))
        } else {
            format!("{} {}", day_text(day, today), clock_text(e.start))
        };
        let sub = if e.location.is_empty() { when } else { format!("{when} \u{b7} {}", e.location) };
        c.rows.push(Row::new(e.title.clone()).under(sub));
    }
    c
}

fn focus(p: &Pomodoro) -> Card {
    let mut c = Card {
        title: "Focus".into(),
        value: p.label(),
        sub: format!(
            "{} \u{b7} {}",
            if p.focus { "Focus" } else { "Break" },
            if p.running() { "running" } else { "paused" }
        ),
        tone: if p.running() { "good".into() } else { String::new() },
        ..Default::default()
    };
    c.rows.push(Row::new(if p.running() { "Pause" } else { "Start" }).action("toggle"));
    c.rows.push(Row::new("Reset").action("reset"));
    c.rows.push(Row::new(if p.focus { "Skip to break" } else { "Skip to focus" }).action("skip"));
    c
}

fn timer(q: Option<&QuickTimer>) -> Card {
    let mut c = Card { title: "Timer".into(), ..Default::default() };
    match q {
        Some(q) => {
            c.value = q.label();
            c.sub = if q.running() { "Running".into() } else { "Paused".into() };
            c.tone = if q.running() { "good".into() } else { String::new() };
            c.rows.push(Row::new(if q.running() { "Pause" } else { "Resume" }).action("toggle"));
            c.rows.push(Row::new("+1 minute").action("more"));
            c.rows.push(Row::new("Cancel").action("cancel"));
        }
        None => {
            c.value = "0:00".into();
            c.sub = "Start a timer".into();
            for m in [1, 5, 10, 15, 30, 60] {
                let text = if m == 60 { "1 hour".to_string() } else { format!("{m} min") };
                c.rows.push(Row::new(text).action(format!("start:{m}")));
            }
        }
    }
    c
}

fn clocks(list: &[(String, String, String)]) -> Card {
    let mut c = Card { title: "World clocks".into(), empty: "Add places in Settings".into(), ..Default::default() };
    for (place, time, day) in list {
        c.rows.push(Row::new(place.clone()).under(day.clone()).value(time.clone()));
    }
    c
}

fn storage(info: &Info) -> Card {
    let mut c = Card { title: "Storage".into(), empty: "Reading the drives…".into(), ..Default::default() };
    for d in &info.drives {
        let letter = d.root.trim_end_matches('\\');
        let name = if d.label.is_empty() { format!("Drive ({letter})") } else { format!("{} ({letter})", d.label) };
        let used = d.used();
        let mut r = Row::new(name)
            .under(format!("{} free of {}", panelinfo::size(d.free), panelinfo::size(d.total)))
            .value(format!("{:.0}%", used * 100.0));
        if used >= 0.9 {
            r.tone = "bad".into();
        } else if used >= 0.8 {
            r.tone = "warn".into();
        }
        c.rows.push(r);
    }
    c
}

fn recycle(info: &Info) -> Card {
    let mut c = Card { title: "Recycle Bin".into(), ..Default::default() };
    match &info.bin {
        Some(b) => {
            c.value = panelinfo::size(b.bytes);
            c.sub = match (b.items, b.fill()) {
                (0, _) => "Empty".into(),
                (n, Some(f)) => format!("{n} item{} \u{b7} {:.0}% full", if n == 1 { "" } else { "s" }, f * 100.0),
                (n, None) => format!("{n} item{}", if n == 1 { "" } else { "s" }),
            };
            c.rows.push(Row::new("Open on the PC").action("open"));
            if b.items > 0 {
                c.rows.push(Row::new("Empty it").action("empty"));
            }
        }
        None => c.empty = "Reading the Recycle Bin…".into(),
    }
    c
}

/// The recent files, newest first, as the Files card lists them (and as
/// `file:<n>` counts them).
pub fn recent(info: &Info) -> Vec<(&RecentFile, &'static str)> {
    let mut all: Vec<(&RecentFile, &'static str)> = info
        .downloads
        .iter()
        .map(|f| (f, "Downloads"))
        .chain(info.screenshots.iter().map(|f| (f, "Screenshots")))
        .collect();
    all.sort_by_key(|a| std::cmp::Reverse(a.0.modified));
    all.truncate(super::cards::MAX_ROWS);
    all
}

fn files(info: &Info) -> Card {
    let mut c = Card {
        title: "Recent files".into(),
        empty: "Nothing new in Downloads or Screenshots".into(),
        ..Default::default()
    };
    for (i, (f, from)) in recent(info).into_iter().enumerate() {
        c.rows.push(
            Row::new(f.name.clone())
                .under(format!("{from} \u{b7} {}", panelinfo::ago(f.modified)))
                .value(panelinfo::size(f.bytes))
                .action(format!("file:{i}")),
        );
    }
    c
}

fn clipboard(clips: &Clips) -> Card {
    let mut c = Card { title: "Clipboard".into(), empty: "Nothing copied yet".into(), ..Default::default() };
    for item in clips.items.iter().take(super::cards::MAX_ROWS) {
        let text: String = match item.kind {
            Kind::Text => item.text.chars().take(80).collect(),
            Kind::Image => "A picture".into(),
            Kind::Files => format!("Files: {}", item.text.chars().take(60).collect::<String>()),
            Kind::Other => item.text.chars().take(60).collect(),
        };
        let mut r = Row::new(text).action(format!("copy:{}", item.id));
        if item.pinned {
            r.sub = "Pinned".into();
        }
        c.rows.push(r);
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_and_days_read_well() {
        assert_eq!(clock_text(0), "12:00 AM");
        assert_eq!(clock_text(13 * 3600 + 5 * 60), "1:05 PM");
        assert_eq!(clock_text(12 * 3600), "12:00 PM");
        assert_eq!(day_text(10, 10), "Today");
        assert_eq!(day_text(11, 10), "Tomorrow");
        // Day 0 (1970-01-01) was a Thursday.
        assert_eq!(day_text(2, 0), "Saturday");
        assert_eq!(day_text(19, 10), "in 9 days");
    }
}
