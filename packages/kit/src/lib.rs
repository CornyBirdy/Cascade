//! cascade-kit, the Cascade package SDK for Rust (see docs/sdk.md and
//! docs/packages.md). Cascade's own packages use it too.
//!
//! What Cascade's packages share: talking to Cascade
//! over stdin and stdout, the cards they put in the widgets panel, HTTPS
//! through Windows' own WinHTTP, and numbers and times written the way the
//! cards show them.
//!
//! A widget package is a `Service`: Cascade tells it which of its cards are
//! on the panel and when the panel opens, and `run` asks the service for
//! each card while the panel is open (every `every` seconds), never while
//! it's closed. That's the promise: nothing goes online for a card you
//! can't see.

pub mod fmt;
pub mod http;
pub mod seal;
pub mod time;

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use serde::Serialize;

/// A line on a card (see Cascade's `packages::cards::Row`).
#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct Row {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub sub: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub value: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tone: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub icon: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub action: String,
}

impl Row {
    pub fn new(text: impl Into<String>) -> Row {
        Row { text: text.into(), ..Default::default() }
    }
    pub fn under(mut self, s: impl Into<String>) -> Row {
        self.sub = s.into();
        self
    }
    pub fn value(mut self, s: impl Into<String>) -> Row {
        self.value = s.into();
        self
    }
    pub fn tone(mut self, s: &str) -> Row {
        self.tone = s.to_string();
        self
    }
    pub fn icon(mut self, s: &str) -> Row {
        self.icon = s.to_string();
        self
    }
    pub fn url(mut self, s: impl Into<String>) -> Row {
        self.url = s.into();
        self
    }
    pub fn action(mut self, s: impl Into<String>) -> Row {
        self.action = s.into();
        self
    }
}

/// What a card shows (see Cascade's `packages::cards::Card`).
#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct Card {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub badge: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub value: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub delta: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tone: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub sub: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub spark: Vec<f32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rows: Vec<Row>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub empty: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub setup: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub link: String,
    #[serde(skip_serializing_if = "is_zero")]
    pub updated: u64,
}

fn is_zero(v: &u64) -> bool {
    *v == 0
}

impl Card {
    /// Something went wrong; `setup`: the package's settings fix it.
    pub fn problem(text: impl Into<String>, setup: bool) -> Card {
        Card { error: text.into(), setup, updated: time::now(), ..Default::default() }
    }

    /// The usual problem for a failed request: offline, or turned down.
    pub fn from_error(e: &http::Error, service: &str) -> Card {
        match e {
            http::Error::Offline => Card::problem(format!("Can't reach {service}. It tries again in a bit."), false),
            http::Error::Status(401 | 403, _) => {
                Card::problem(format!("{service} turned the sign-in down. Make a new key in Set up."), true)
            }
            http::Error::Status(429, _) => {
                Card::problem(format!("{service} asked to slow down. It tries again in a bit."), false)
            }
            http::Error::Status(s, _) => {
                Card::problem(format!("{service} answered {s}. It tries again in a bit."), false)
            }
            http::Error::Bad(why) => Card::problem(format!("{service} sent something unexpected ({why})."), false),
        }
    }
}

/// Sends a line to Cascade.
pub fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

/// Sends what card `widget` shows now.
pub fn send(widget: &str, card: &Card) {
    if let Ok(json) = serde_json::to_string(card) {
        say(&format!("card {widget}\t{json}"));
    }
}

/// A line in Cascade's log.
pub fn log(text: &str) {
    say(&format!("log {}", text.replace(['\r', '\n'], " ")));
}

/// A notch pop-up: `kind` is info, done, recording or problem.
pub fn popup(kind: &str, text: &str) {
    say(&format!("popup {kind}\t{}", text.replace(['\t', '\r', '\n'], " ")));
}

/// A long job of the package's (a download, a backup, a print), as a row in
/// the open notch: there when you look, never popping up by itself.
///
/// ```
/// # use kit::Job;
/// let j = Job::new("Backing up Photos").progress(0.42).note("3 min left").stoppable();
/// ```
#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct Job {
    pub title: String,
    /// Short, at the right. Empty: the percentage, if there's a progress.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub note: String,
    /// 0 to 1; None when it can't tell.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress: Option<f32>,
    /// A glyph of Windows' icon font, as hex. Empty: the package's own.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub icon: String,
    /// It gets a ×: `Said::JobStop` (`Service::job_stop`) says it was pressed.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub stop: bool,
    /// What a click opens (https only).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub url: String,
    /// A click is told to the package: `Said::JobOpen` (`Service::job_open`).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub open: bool,
}

impl Job {
    pub fn new(title: impl Into<String>) -> Job {
        Job { title: title.into(), ..Default::default() }
    }
    pub fn note(mut self, s: impl Into<String>) -> Job {
        self.note = s.into();
        self
    }
    pub fn progress(mut self, p: f32) -> Job {
        self.progress = p.is_finite().then(|| p.clamp(0.0, 1.0));
        self
    }
    pub fn icon(mut self, s: &str) -> Job {
        self.icon = s.to_string();
        self
    }
    pub fn stoppable(mut self) -> Job {
        self.stop = true;
        self
    }
    pub fn url(mut self, s: impl Into<String>) -> Job {
        self.url = s.into();
        self
    }
    pub fn opens(mut self) -> Job {
        self.open = true;
        self
    }
}

/// Shows job `id` in the open notch, or how it is now. Its row stays until
/// `job_end` or the package stops running.
pub fn job(id: &str, j: &Job) {
    if let Ok(json) = serde_json::to_string(j) {
        say(&format!("job {}\t{json}", clean_id(id)));
    }
}

/// Job `id` is over (done, failed or stopped): its row goes.
pub fn job_end(id: &str) {
    say(&format!("job-end {}", clean_id(id)));
}

fn clean_id(id: &str) -> String {
    id.replace(['\t', '\r', '\n'], " ")
}

/// Keeps the notch's rows the same as a list of what's running now, for a
/// package that reads its jobs again and again: only what changed is sent.
#[derive(Default)]
pub struct Jobs {
    shown: HashMap<String, Job>,
}

impl Jobs {
    /// Exactly these jobs are running (ids and how they are).
    pub fn show(&mut self, now: Vec<(String, Job)>) {
        let (changed, over) = self.changes(now);
        for id in over {
            job_end(&id);
        }
        for id in changed {
            job(&id, &self.shown[&id]);
        }
    }

    /// The jobs that are new or changed, and the ones that are over.
    fn changes(&mut self, now: Vec<(String, Job)>) -> (Vec<String>, Vec<String>) {
        let over: Vec<String> = self.shown.keys().filter(|id| !now.iter().any(|(n, _)| n == *id)).cloned().collect();
        for id in &over {
            self.shown.remove(id);
        }
        let mut changed = Vec::new();
        for (id, j) in now {
            if self.shown.get(&id) != Some(&j) {
                self.shown.insert(id.clone(), j);
                changed.push(id);
            }
        }
        (changed, over)
    }
}

/// A notification: it pops out of the notch and is listed with Windows' own
/// in the widgets panel until it's dismissed or you take it back
/// (`unnotify`). What's done with it comes back as `Said::Noted`.
#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct Note {
    /// Yours to choose. Sent again with the same id, it takes the old one's place.
    pub id: String,
    /// Who it's from, over the title.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub app: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub text: String,
    /// The full path of a PNG.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub icon: String,
    /// It can be replied to: what the empty reply box says ("Reply to Sam").
    #[serde(skip_serializing_if = "String::is_empty")]
    pub reply: String,
    /// Up to three buttons, by what they say.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<String>,
    /// Only listed, without popping up.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub silent: bool,
    /// Pops up in Quiet hours too: only for something you're waiting for.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub urgent: bool,
}

/// Shows a notification.
pub fn notify(n: &Note) {
    if let Ok(json) = serde_json::to_string(n) {
        say(&format!("notify {json}"));
    }
}

/// Takes a notification back.
pub fn unnotify(id: &str) {
    say(&format!("unnotify {id}"));
}

/// What was done with a notification of yours.
#[derive(Clone, Debug, PartialEq)]
pub enum Did {
    /// It was clicked (Cascade shows it again from the panel's list).
    Open,
    /// Dismissed: it's gone from Cascade already.
    Dismiss,
    /// Replied to.
    Reply(String),
    /// One of its buttons was clicked.
    Action(String),
}

/// What Cascade has told the package.
#[derive(Default, Debug)]
pub struct Ctx {
    /// Its options (see the manifest's `options`), as Cascade keeps them.
    pub opts: HashMap<String, String>,
    /// Its widgets on the panel, and whether the panel is open.
    pub placed: Vec<String>,
    pub open: bool,
}

impl Ctx {
    /// An option's value, trimmed ("" when not set).
    pub fn opt(&self, key: &str) -> &str {
        self.opts.get(key).map_or("", |v| v.trim())
    }

    pub fn on(&self, widget: &str) -> bool {
        self.placed.iter().any(|w| w == widget)
    }
}

/// A line from Cascade.
#[derive(Debug, PartialEq)]
pub enum Said {
    Option(String, String),
    Widgets(Vec<String>),
    Panel(bool),
    /// Read again: one widget, or all of them.
    Refresh(Option<String>),
    Click(String, String),
    /// The × on one of its jobs was pressed (its id): stop it, then `job_end`.
    JobStop(String),
    /// The row of a job with `open` was clicked.
    JobOpen(String),
    /// A window came to the front: its process id and exe path (only with
    /// `"events": ["foreground"]` in the manifest's `host`).
    Foreground(u32, String),
    /// The PC's power (`"power"`): sleep, wake, shutdown, lock, unlock,
    /// display-off, display-on. Answer `power_done()` after sleep or shutdown.
    Power(String),
    /// What's playing, as JSON (`"media"`; `{}` for nothing).
    Media(String),
    /// Album art named by a `Media`'s `art`: its key, width, height and
    /// straight RGBA pixels, base64.
    Art {
        key: String,
        w: u32,
        h: u32,
        rgba64: String,
    },
    /// The PC's stats, as JSON (`"stats"`, while you're `showing`).
    Stats(String),
    /// The weather, as JSON (`"weather"`).
    Weather(String),
    /// Other packages' widgets, as a JSON list (`"cards"`).
    CardsList(String),
    /// Another package's card you `watch`: `<pkg>.<widget>` and its JSON.
    CardOf(String, String),
    /// Something was done with a notification you sent (`notify`).
    Noted(String, Did),
    /// It's being turned off or removed, not just stopped (`Quit` comes
    /// next): put back anything you set up in Windows.
    Off,
    Quit,
}

pub fn parse(line: &str) -> Option<Said> {
    let line = line.trim_end_matches(['\r', '\n']);
    if line == "quit" {
        return Some(Said::Quit);
    }
    if line == "off" {
        return Some(Said::Off);
    }
    if line == "refresh" {
        return Some(Said::Refresh(None));
    }
    if let Some(w) = line.strip_prefix("refresh ") {
        return Some(Said::Refresh(Some(w.trim().to_string())));
    }
    if let Some(rest) = line.strip_prefix("option ") {
        let (k, v) = rest.split_once('\t').unwrap_or((rest, ""));
        return Some(Said::Option(k.trim().to_string(), v.to_string()));
    }
    if let Some(rest) = line.strip_prefix("widgets") {
        let list = rest.trim().split(',').map(str::trim).filter(|w| !w.is_empty()).map(String::from).collect();
        return Some(Said::Widgets(list));
    }
    if let Some(rest) = line.strip_prefix("panel ") {
        return Some(Said::Panel(rest.trim() == "open"));
    }
    if let Some(rest) = line.strip_prefix("foreground ") {
        let (pid, path) = rest.split_once('\t').unwrap_or((rest, ""));
        return Some(Said::Foreground(pid.trim().parse().unwrap_or(0), path.to_string()));
    }
    if let Some(rest) = line.strip_prefix("click ") {
        let (w, a) = rest.split_once('\t').unwrap_or((rest, ""));
        return Some(Said::Click(w.trim().to_string(), a.to_string()));
    }
    if let Some(id) = line.strip_prefix("job-stop ") {
        return Some(Said::JobStop(id.trim().to_string()));
    }
    if let Some(id) = line.strip_prefix("job-open ") {
        return Some(Said::JobOpen(id.trim().to_string()));
    }
    if let Some(rest) = line.strip_prefix("power ") {
        return Some(Said::Power(rest.trim().to_string()));
    }
    if let Some(rest) = line.strip_prefix("media ") {
        return Some(Said::Media(rest.to_string()));
    }
    if let Some(rest) = line.strip_prefix("art ") {
        let mut p = rest.splitn(4, '\t');
        let (key, w, h, data) = (p.next()?, p.next()?, p.next()?, p.next()?);
        return Some(Said::Art {
            key: key.to_string(),
            w: w.parse().ok()?,
            h: h.parse().ok()?,
            rgba64: data.to_string(),
        });
    }
    if let Some(rest) = line.strip_prefix("stats ") {
        return Some(Said::Stats(rest.to_string()));
    }
    if let Some(rest) = line.strip_prefix("weather ") {
        return Some(Said::Weather(rest.to_string()));
    }
    if let Some(rest) = line.strip_prefix("cards-list ") {
        return Some(Said::CardsList(rest.to_string()));
    }
    if let Some(rest) = line.strip_prefix("card-of ") {
        let (c, j) = rest.split_once('\t')?;
        return Some(Said::CardOf(c.trim().to_string(), j.to_string()));
    }
    if let Some(rest) = line.strip_prefix("noted ") {
        let mut p = rest.splitn(3, '\t');
        let (id, what, text) = (p.next()?, p.next()?, p.next().unwrap_or(""));
        let did = match what.trim() {
            "open" => Did::Open,
            "dismiss" => Did::Dismiss,
            "reply" if !text.trim().is_empty() => Did::Reply(text.to_string()),
            "action" => Did::Action(text.to_string()),
            _ => return None,
        };
        return Some(Said::Noted(id.to_string(), did));
    }
    None
}

/// Your own screen is on show now, or not (needs `"stats"` or `"cards"` in
/// `host.events`): Cascade reads stats and the cards you `watch` only while it is.
pub fn showing(on: bool) {
    say(if on { "showing on" } else { "showing off" });
}

/// The other packages' cards you show (`<pkg>.<widget>`; needs `"cards"`).
pub fn watch(cards: &[String]) {
    say(&format!("watch {}", cards.join(",")));
}

/// Clicks a row's `action` on another package's card (needs `"cards"`).
pub fn press(card: &str, action: &str) {
    say(&format!("press {card}\t{}", action.replace(['\r', '\n'], " ")));
}

/// A media key: play-pause, next, previous or source (needs `"media"`).
pub fn media(key: &str) {
    say(&format!("media {key}"));
}

/// You've done what a `power sleep` or `power shutdown` needed.
pub fn power_done() {
    say("power done");
}

/// Cascade's lines, read on a thread of their own: a closed stdin (Cascade
/// went away) reads as `Quit`.
pub fn listen() -> mpsc::Receiver<Said> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if let Some(s) = parse(&line) {
                let quit = s == Said::Quit;
                if tx.send(s).is_err() || quit {
                    return;
                }
            }
        }
        let _ = tx.send(Said::Quit);
    });
    rx
}

/// A widget package.
pub trait Service {
    /// Seconds between reads of a card while the panel is open.
    fn every(&self) -> u64 {
        120
    }
    /// What card `widget` shows now (it may go online: the panel is open).
    fn read(&mut self, widget: &str, ctx: &Ctx) -> Card;
    /// A row with an `action` was clicked; true reads its card again.
    fn click(&mut self, _widget: &str, _action: &str, _ctx: &Ctx) -> bool {
        false
    }
    /// The × on its job `id` was pressed: stop it, then `job_end(id)`.
    fn job_stop(&mut self, _id: &str, _ctx: &Ctx) {}
    /// The row of its job `id` was clicked (a job with `open`).
    fn job_open(&mut self, _id: &str, _ctx: &Ctx) {}
    /// Called often (a few times a second) whatever the panel's doing, for a
    /// service that pushes its cards as things happen: cards to send now.
    fn tick(&mut self, _ctx: &Ctx) -> Vec<(String, Card)> {
        Vec::new()
    }
    /// Its options changed (or arrived): forget what was read with the old ones.
    fn options_changed(&mut self, _ctx: &Ctx) {}
}

/// Runs a widget package until Cascade says `quit`.
pub fn run<S: Service>(mut s: S) {
    let rx = listen();
    let mut ctx = Ctx::default();
    let mut last: HashMap<String, Instant> = HashMap::new();
    let mut opts_dirty = false;
    loop {
        let mut force: Vec<String> = Vec::new();
        match rx.recv_timeout(Duration::from_millis(250)) {
            Ok(Said::Quit) | Err(RecvTimeoutError::Disconnected) => return,
            Ok(Said::Option(k, v)) => {
                ctx.opts.insert(k, v);
                opts_dirty = true;
                continue;
            }
            Ok(Said::Widgets(w)) => ctx.placed = w,
            Ok(Said::Panel(open)) => {
                ctx.open = open;
                // Opened: anything not read for a while is read now.
                if open {
                    last.retain(|_, t| t.elapsed() < Duration::from_secs(30));
                }
            }
            Ok(Said::Refresh(w)) => {
                if opts_dirty {
                    s.options_changed(&ctx);
                    opts_dirty = false;
                }
                match w {
                    Some(w) => force.push(w),
                    None => force.extend(ctx.placed.iter().cloned()),
                }
            }
            Ok(Said::Click(w, a)) => {
                if s.click(&w, &a, &ctx) {
                    force.push(w);
                }
            }
            Ok(Said::JobStop(id)) => s.job_stop(&id, &ctx),
            Ok(Said::JobOpen(id)) => s.job_open(&id, &ctx),
            Ok(Said::Foreground(..))
            | Ok(Said::Power(_))
            | Ok(Said::Media(_))
            | Ok(Said::Art { .. })
            | Ok(Said::Stats(_))
            | Ok(Said::Weather(_))
            | Ok(Said::CardsList(_))
            | Ok(Said::CardOf(..))
            | Ok(Said::Noted(..))
            | Ok(Said::Off)
            | Err(RecvTimeoutError::Timeout) => {}
        }
        if opts_dirty {
            s.options_changed(&ctx);
            opts_dirty = false;
        }
        for (w, card) in s.tick(&ctx) {
            send(&w, &card);
        }
        if !ctx.open {
            continue;
        }
        let every = Duration::from_secs(s.every().max(15));
        for w in ctx.placed.clone() {
            let due = last.get(&w).is_none_or(|t| t.elapsed() >= every);
            if due || force.contains(&w) {
                let mut card = s.read(&w, &ctx);
                if card.updated == 0 {
                    card.updated = time::now();
                }
                send(&w, &card);
                last.insert(w, Instant::now());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notifications() {
        let n = Note { id: "7".into(), title: "Sam".into(), reply: "Reply".into(), ..Default::default() };
        assert_eq!(serde_json::to_string(&n).unwrap(), r#"{"id":"7","title":"Sam","reply":"Reply"}"#);
        assert_eq!(parse("noted 7\topen"), Some(Said::Noted("7".into(), Did::Open)));
        assert_eq!(parse("noted 7\treply\ton my way"), Some(Said::Noted("7".into(), Did::Reply("on my way".into()))));
        assert_eq!(
            parse("noted 7\taction\tMark as read"),
            Some(Said::Noted("7".into(), Did::Action("Mark as read".into())))
        );
        assert_eq!(parse("noted 7\treply\t "), None);
        assert_eq!(parse("noted 7\tsomething"), None);
    }

    #[test]
    fn reads_cascades_lines() {
        assert_eq!(parse("option token\tabc\tdef"), Some(Said::Option("token".into(), "abc\tdef".into())));
        assert_eq!(parse("widgets prs,notifications"), Some(Said::Widgets(vec!["prs".into(), "notifications".into()])));
        assert_eq!(parse("widgets "), Some(Said::Widgets(vec![])));
        assert_eq!(parse("panel open"), Some(Said::Panel(true)));
        assert_eq!(parse("panel closed"), Some(Said::Panel(false)));
        assert_eq!(parse("refresh"), Some(Said::Refresh(None)));
        assert_eq!(parse("refresh prs"), Some(Said::Refresh(Some("prs".into()))));
        assert_eq!(parse("click prs\tgo"), Some(Said::Click("prs".into(), "go".into())));
        assert_eq!(parse("job-stop 620"), Some(Said::JobStop("620".into())));
        assert_eq!(parse("job-open 620"), Some(Said::JobOpen("620".into())));
        assert_eq!(parse("quit"), Some(Said::Quit));
        assert_eq!(parse("off"), Some(Said::Off));
        assert_eq!(parse("foreground 12\tC:\\x.exe"), Some(Said::Foreground(12, "C:\\x.exe".into())));
        assert_eq!(parse("hello"), None);
        assert_eq!(parse("power sleep"), Some(Said::Power("sleep".into())));
        assert_eq!(parse("media {\"title\":\"x\"}"), Some(Said::Media("{\"title\":\"x\"}".into())));
        assert_eq!(
            parse("art k1\t2\t3\tAAAA"),
            Some(Said::Art { key: "k1".into(), w: 2, h: 3, rgba64: "AAAA".into() })
        );
        assert_eq!(parse("art k1\tx\t3\tAAAA"), None);
        assert_eq!(parse("card-of discord.voice\t{}"), Some(Said::CardOf("discord.voice".into(), "{}".into())));
        assert_eq!(parse("cards-list []"), Some(Said::CardsList("[]".into())));
    }

    #[test]
    fn jobs_send_only_what_changed() {
        let a = Job::new("A").progress(0.5).stoppable();
        assert_eq!(serde_json::to_string(&a).unwrap(), r#"{"title":"A","progress":0.5,"stop":true}"#);
        assert_eq!(Job::new("A").progress(f32::NAN).progress, None);
        let none = Vec::<String>::new();
        let mut j = Jobs::default();
        assert_eq!(j.changes(vec![("a".into(), a.clone())]), (vec!["a".into()], none.clone()));
        assert_eq!(j.changes(vec![("a".into(), a.clone())]), (none.clone(), none.clone()));
        let (b, a2) = (Job::new("B"), a.progress(0.6));
        assert_eq!(j.changes(vec![("a".into(), a2), ("b".into(), b.clone())]), (vec!["a".into(), "b".into()], none.clone()));
        assert_eq!(j.changes(vec![("b".into(), b)]), (none.clone(), vec!["a".into()]));
        assert_eq!(j.changes(Vec::new()), (none, vec!["b".into()]));
    }

    #[test]
    fn cards_leave_out_what_is_empty() {
        let c = Card { title: "T".into(), rows: vec![Row::new("a").value("1")], ..Default::default() };
        assert_eq!(serde_json::to_string(&c).unwrap(), r#"{"title":"T","rows":[{"text":"a","value":"1"}]}"#);
    }
}
