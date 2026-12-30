//! Host packages: ones that run in the background while they're on (their
//! manifest's `host`), started by Cascade and talking to it in lines.
//!
//! From the package (its stdout):
//! - `popup <kind>\t<text>[\t<file>]`: a notch pop-up. Kinds: `info`,
//!   `done`, `recording`, `problem`. A `done` pop-up with a file opens it.
//! - `log <text>`: a line in cascade.log.
//! - `card <widget>\t<json>`: what one of its widgets panel cards shows (see `cards`).
//! - `job <id>\t<json>` / `job-end <id>`: a long job it's doing, as a row in
//!   the open notch, and that it's over (see `jobs`).
//! - `notify <json>` and `unnotify <id>`: a notification, with buttons and a
//!   reply box if it asks for them, and taking it back (see `notes`).
//!
//! To the package (its stdin):
//! - `option <key>\t<value>`: each of its options (see `options`), first
//!   thing and whenever they change, then `refresh` after a change.
//! - `widgets <id>,<id>`: which of its widgets are on the panel (first
//!   thing, and when that changes; empty: none).
//! - `panel open` / `panel closed`: the widgets panel opened or closed.
//!   Read from the network only while it's open (Cascade's promise: nothing
//!   runs for what you can't see), and send the cards again when it opens.
//! - `refresh <widget>`: the card's refresh was clicked.
//! - `click <widget>\t<action>`: a row with an `action` was clicked.
//! - `job-stop <id>` / `job-open <id>`: its job's × was pressed, or its row
//!   clicked.
//! - `noted <id>\t<what>`: what was done with one of its notifications.
//! - `foreground <pid>\t<exe path>`: a window came to the front (only if
//!   its `host.events` has "foreground").
//! - `off`: it's being turned off or removed, not just stopped, so it can
//!   take out what it set up in Windows. `quit` comes next.
//! - `quit`: stop now. It's ended after 5 seconds if it hasn't.
//!
//! Lines either side doesn't know are ignored, so more can be added later.
//!
//! A package can ask for more in `host.events`: what's playing, stats, the
//! weather, power events and other packages' cards (see `share`).

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::share::{self, Ask, MediaKey};
use super::Package;
use crate::media::MediaInfo;
use crate::sysmon::Readings;
use crate::weather::Weather;

/// What a host package said (posted to Cascade's window as `msg::PACKAGE_SAID`,
/// boxed with the package's id).
#[derive(Clone, Debug, PartialEq)]
pub enum Said {
    Popup {
        kind: String,
        text: String,
        file: Option<PathBuf>,
    },
    /// What one of its widgets shows now.
    Card {
        widget: String,
        card: Box<super::cards::Card>,
    },
    /// A long job of its own, as it is now or over (see `jobs`), and the run
    /// it's from.
    Job(u32, super::jobs::News),
    /// A notification of its own, and one it takes back (see `notes`).
    Notify(Box<super::notes::Note>),
    Unnotify(String),
    /// It asked for something of Cascade's (see `share`), allowed by its `host.events`.
    Ask(Ask),
    /// Its process ended (the run's number, see `Run::n`).
    Ended(u32),
}

/// What Cascade does about a package's `Ask` (`Hosts::ask`).
#[derive(Clone, Debug, PartialEq)]
pub enum Then {
    Nothing,
    Media(MediaKey),
    /// A line to another package (a press on its card).
    Tell(String, String),
    /// A press on one of Cascade's own cards (see `builtin`): its name and
    /// the row's action.
    Builtin(String, String),
    /// Something of Cascade's own to do (`share::Control`).
    Control(share::Control),
}

/// One line of a host package's output.
pub fn parse(line: &str) -> Option<Said> {
    let line = line.trim_end_matches(['\r', '\n']);
    if let Some(json) = line.strip_prefix("notify ") {
        return super::notes::Note::parse(json).map(|n| Said::Notify(Box::new(n)));
    }
    if let Some(id) = line.strip_prefix("unnotify ") {
        return Some(Said::Unnotify(id.to_string()));
    }
    let rest = line.strip_prefix("popup ")?;
    let (kind, rest) = rest.split_once(['\t', ' ']).unwrap_or((rest, ""));
    let mut parts = rest.split('\t');
    let text = parts.next().unwrap_or("").trim().to_string();
    let file = parts.next().map(str::trim).filter(|f| !f.is_empty()).map(PathBuf::from);
    let kind = match kind {
        "info" | "done" | "recording" | "problem" => kind.to_string(),
        _ => "info".to_string(),
    };
    (!text.is_empty()).then_some(Said::Popup { kind, text, file })
}

struct Run {
    id: String,
    child: Child,
    input: ChildStdin,
    /// What it asked to hear about (`host.events`).
    events: Vec<String>,
    /// Its own screen is on show (`showing on`), and the other packages'
    /// cards it shows (`watch`).
    showing: bool,
    watch: Vec<String>,
    /// Counts its `power done` lines (its reader thread adds to it).
    power_done: Arc<AtomicU32>,
    /// Which start this is, so a late "ended" from an earlier one is ignored.
    n: u32,
    /// It has widgets, and what it was last told about the panel: its
    /// widgets on it, and whether it's open.
    widgets: bool,
    told: Option<(String, bool)>,
}

impl Run {
    fn has(&self, event: &str) -> bool {
        self.events.iter().any(|e| e == event)
    }

    fn say(&mut self, line: &str) {
        let _ = writeln!(self.input, "{line}");
        let _ = self.input.flush();
    }

    /// Its options, as lines (see `options`).
    fn send_options(&mut self, p: &Package) {
        for (k, v) in super::options::load(&p.m) {
            let v = v.replace(['\t', '\r', '\n'], " ");
            self.say(&format!("option {k}\t{v}"));
        }
    }

    /// Tells it which of its widgets are on the panel and whether that's
    /// open, if that's news to it.
    fn tell_panel(&mut self, open: bool, placed: &[String]) {
        if !self.widgets {
            return;
        }
        let prefix = format!("{}.", self.id);
        let mine: Vec<&str> = placed.iter().filter_map(|c| c.strip_prefix(&prefix)).collect();
        let now = (mine.join(","), open);
        if self.told.as_ref() == Some(&now) {
            return;
        }
        if self.told.as_ref().map(|t| &t.0) != Some(&now.0) {
            self.say(&format!("widgets {}", now.0));
        }
        if self.told.as_ref().map(|t| t.1) != Some(open) {
            self.say(if open { "panel open" } else { "panel closed" });
        }
        self.told = Some(now);
    }
}

/// The host packages running now.
#[derive(Default)]
pub struct Hosts {
    running: Vec<Run>,
    starts: u32,
    /// The widgets panel: open, and the package cards on it ("<id>.<widget>").
    panel_open: bool,
    placed: Vec<String>,
    /// The last `media`, `art` (its key and line) and `weather` lines, for
    /// a package that starts later.
    media: String,
    art: Option<(String, String)>,
    weather: Option<String>,
    /// Game clips can save clips, record and bookmark (Clips on, and
    /// clipping in it), for the packages with `"controls"`.
    clips: Option<bool>,
    /// Cascade's own cards as last sent (see `builtin`), by name: their
    /// JSON (to send only changes) and the card (for a press's check).
    builtins: std::collections::HashMap<String, (String, super::cards::Card)>,
}

impl Hosts {
    /// Starts the host packages that are on and stops the rest (after
    /// `packages::reload`, or when Cascade starts). Reads only the packages
    /// folder: nothing runs for a package that's off.
    pub fn sync(&mut self) {
        let wanted: Vec<Package> =
            super::all().into_iter().filter(|p| p.m.host.is_some() && !p.bundled() && p.usable() && p.on()).collect();
        let stale: Vec<String> =
            self.running.iter().filter(|r| !wanted.iter().any(|p| p.m.id == r.id)).map(|r| r.id.clone()).collect();
        for id in stale {
            // Turned off, or gone: not only stopped for an update.
            if super::get(&id).is_none_or(|p| !p.on()) {
                self.tell(&id, "off");
            }
            self.stop(&id);
        }
        for p in wanted {
            if !self.running.iter().any(|r| r.id == p.m.id) {
                self.start(&p);
            }
        }
        self.tell_cards_list();
        // Linked packages (Developer mode) restart when they're rebuilt.
        super::dev::watch();
    }

    /// Stops package `id` and starts it again from its newest build (a
    /// linked package was rebuilt, or its Reload was clicked); true if it runs.
    pub fn restart(&mut self, id: &str) -> bool {
        self.stop(id);
        let Some(p) = super::get(id).filter(|p| p.m.host.is_some() && !p.bundled() && p.usable() && p.on()) else {
            return false;
        };
        self.start(&p);
        self.running.iter().any(|r| r.id == id)
    }

    fn start(&mut self, p: &Package) {
        let (Some(exe), Some(host)) = (p.exe(), p.m.host.clone()) else { return };
        let mut cmd = Command::new(&exe);
        cmd.args(&host.args).env(super::GUARD, &p.m.id);
        if let Some(d) = &p.dir {
            cmd.current_dir(d).env(super::DIR_VAR, d);
        }
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                crate::config::log(&format!("packages: {} couldn't start ({e})", p.m.id));
                return;
            }
        };
        let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            return;
        };
        self.starts = self.starts.wrapping_add(1);
        let n = self.starts;
        let id = p.m.id.clone();
        let tag = id.clone();
        let events = host.events.clone();
        let power_done = Arc::new(AtomicU32::new(0));
        let done = power_done.clone();
        crate::named("package reader", move || {
            for line in std::io::BufReader::new(output).lines() {
                let Ok(line) = line else { break };
                if let Some(text) = line.strip_prefix("log ") {
                    crate::config::log(&format!("{tag}: {text}"));
                } else if let Some((widget, card)) = super::cards::parse_line(&line) {
                    post(&tag, Said::Card { widget, card: Box::new(card) });
                } else if let Some(job) = super::jobs::parse(&line) {
                    post(&tag, Said::Job(n, job));
                } else if let Some(s) = parse(&line) {
                    post(&tag, s);
                } else if let Some(ask) = share::parse(&line).filter(|a| share::allowed(a, &events)) {
                    // Counted here: Cascade may be waiting for it (`power`).
                    if ask == Ask::PowerDone {
                        done.fetch_add(1, Ordering::AcqRel);
                    } else {
                        post(&tag, Said::Ask(ask));
                    }
                }
            }
            post(&tag, Said::Ended(n));
        });
        crate::config::log(&format!("packages: started {id}"));
        let mut run = Run {
            id,
            child,
            input,
            events: host.events.clone(),
            showing: false,
            watch: Vec::new(),
            power_done,
            n,
            widgets: !p.m.widgets.is_empty(),
            told: None,
        };
        run.send_options(p);
        // What it asked to hear about, as it is now.
        if run.has(share::CARDS) {
            run.say(&format!("cards-list {}", share::cards_list(&run.id)));
        }
        if run.has(share::MEDIA) {
            if let Some((_, line)) = &self.art {
                run.say(line);
            }
            if !self.media.is_empty() {
                run.say(&format!("media {}", self.media));
            }
        }
        if let Some(w) = self.weather.as_ref().filter(|_| run.has(share::WEATHER)) {
            run.say(&format!("weather {w}"));
        }
        if let Some(on) = self.clips.filter(|_| run.has(share::CONTROLS)) {
            run.say(if on { "clips on" } else { "clips off" });
        }
        self.running.push(run);
        self.retell();
    }

    /// The panel as each package should hear of it: open, or a package's
    /// own screen showing cards it watches, and the cards on either.
    fn retell(&mut self) {
        let mut dash: Vec<String> = Vec::new();
        for r in self.running.iter().filter(|r| r.showing && r.has(share::CARDS)) {
            for c in &r.watch {
                if !dash.contains(c) {
                    dash.push(c.clone());
                }
            }
        }
        let open = self.panel_open || !dash.is_empty();
        let mut placed = if self.panel_open { self.placed.clone() } else { Vec::new() };
        for c in dash {
            if !placed.contains(&c) {
                placed.push(c);
            }
        }
        for r in &mut self.running {
            r.tell_panel(open, &placed);
        }
    }

    /// The widgets panel opened or closed, or the package cards on it
    /// changed ("<id>.<widget>"): the packages with widgets are told.
    pub fn set_panel(&mut self, open: bool, placed: Vec<String>) {
        self.panel_open = open;
        self.placed = placed;
        self.retell();
    }

    /// Packages changed: the ones that show other packages' cards hear the new list.
    fn tell_cards_list(&mut self) {
        for r in self.running.iter_mut().filter(|r| r.has(share::CARDS)) {
            let line = format!("cards-list {}", share::cards_list(&r.id));
            r.say(&line);
        }
    }

    /// A package asked for something (see `share`): what Cascade does about it.
    /// `store` holds every package card, for a `watch` (sent the ones it has
    /// straight away) and a `press` (only an action the card offers).
    pub fn ask(&mut self, id: &str, ask: Ask, store: &super::cards::Store) -> Then {
        match ask {
            Ask::Showing(on) => {
                let Some(r) = self.running.iter_mut().find(|r| r.id == id) else { return Then::Nothing };
                if r.showing != on {
                    r.showing = on;
                    crate::config::log(&format!("packages: {id} is {}showing", if on { "" } else { "not " }));
                    self.retell();
                }
                Then::Nothing
            }
            Ask::Watch(list) => {
                let Some(r) = self.running.iter_mut().find(|r| r.id == id) else { return Then::Nothing };
                let list: Vec<String> = list.into_iter().filter(|c| !c.starts_with(&format!("{id}."))).collect();
                let new: Vec<String> = list.iter().filter(|c| !r.watch.contains(c)).cloned().collect();
                for c in &new {
                    if let Some((p, w)) = c.split_once('.') {
                        if p == super::builtin::ID {
                            if let Some((json, _)) = self.builtins.get(w) {
                                r.say(&format!("card-of {c}\t{json}"));
                            }
                        } else if let Some(card) = store.get(&(p.to_string(), w.to_string())) {
                            if let Ok(json) = serde_json::to_string(card) {
                                r.say(&format!("card-of {c}\t{json}"));
                            }
                        }
                    }
                }
                r.watch = list;
                self.retell();
                Then::Nothing
            }
            Ask::Press(p, w, action) if p == super::builtin::ID => {
                let offered = self.builtins.get(&w).is_some_and(|(_, c)| c.rows.iter().any(|r| r.action == action));
                if offered { Then::Builtin(w, action) } else { Then::Nothing }
            }
            Ask::Press(p, w, action) => {
                let offered = store
                    .get(&(p.clone(), w.clone()))
                    .is_some_and(|c| c.rows.iter().any(|r| r.action == action));
                if !offered || p == id {
                    return Then::Nothing;
                }
                Then::Tell(p, format!("click {w}\t{action}"))
            }
            Ask::Media(key) => Then::Media(key),
            Ask::PowerDone => Then::Nothing,
            Ask::Do(c) => Then::Control(c),
        }
    }

    /// Whether game clips can save clips, record and bookmark now, to the
    /// packages with `"controls"` (when it changes, and as each starts).
    pub fn clips(&mut self, on: bool) {
        if self.clips == Some(on) {
            return;
        }
        self.clips = Some(on);
        let line = if on { "clips on" } else { "clips off" };
        for r in self.running.iter_mut().filter(|r| r.has(share::CONTROLS)) {
            r.say(line);
        }
    }

    /// The microphone's mute, to the packages with `"controls"`.
    pub fn mic(&mut self, muted: bool) {
        let line = if muted { "mic muted" } else { "mic on" };
        for r in self.running.iter_mut().filter(|r| r.has(share::CONTROLS)) {
            r.say(line);
        }
    }

    /// A package sent a card: the packages watching it hear it too.
    pub fn card(&mut self, pkg: &str, widget: &str, card: &super::cards::Card) {
        let key = format!("{pkg}.{widget}");
        let mut json = None;
        for r in self.running.iter_mut().filter(|r| r.has(share::CARDS) && r.watch.contains(&key)) {
            let j = json.get_or_insert_with(|| serde_json::to_string(card).unwrap_or_default());
            if !j.is_empty() {
                let line = format!("card-of {key}\t{j}");
                r.say(&line);
            }
        }
    }

    /// Which of Cascade's own cards (`builtin::NAMES`) a package showing
    /// now watches: only those are made and sent.
    pub fn builtins_wanted(&self) -> Vec<&'static str> {
        let prefix = format!("{}.", super::builtin::ID);
        super::builtin::NAMES
            .iter()
            .copied()
            .filter(|n| {
                self.running.iter().any(|r| {
                    r.showing && r.has(share::CARDS) && r.watch.iter().any(|w| w.strip_prefix(&prefix) == Some(n))
                })
            })
            .collect()
    }

    /// One of Cascade's own cards as it is now: sent to the packages
    /// watching it if it changed.
    pub fn builtin(&mut self, name: &str, card: super::cards::Card) {
        let json = serde_json::to_string(&card).unwrap_or_default();
        if json.is_empty() || self.builtins.get(name).is_some_and(|(j, _)| *j == json) {
            return;
        }
        let key = format!("{}.{name}", super::builtin::ID);
        let line = format!("card-of {key}\t{json}");
        for r in self.running.iter_mut().filter(|r| r.has(share::CARDS) && r.watch.contains(&key)) {
            r.say(&line);
        }
        self.builtins.insert(name.to_string(), (json, card));
    }

    /// What's playing changed.
    pub fn media(&mut self, m: Option<&MediaInfo>) {
        let (json, key) = share::media_json(m);
        let mut art_line = None;
        if !key.is_empty() && self.art.as_ref().map(|a| &a.0) != Some(&key) {
            if let Some(a) = m.and_then(|m| m.art.as_ref()) {
                let line = share::art_line(&key, a.width, a.height, &a.pixels);
                self.art = Some((key, line.clone()));
                art_line = Some(line);
            }
        }
        if json == self.media && art_line.is_none() {
            return;
        }
        self.media = json;
        let line = format!("media {}", self.media);
        for r in self.running.iter_mut().filter(|r| r.has(share::MEDIA)) {
            if let Some(a) = &art_line {
                r.say(a);
            }
            r.say(&line);
        }
    }

    /// Whether a package showing its screen wants stats (`arm_stats` reads them then).
    pub fn wants_stats(&self) -> bool {
        self.running.iter().any(|r| r.showing && r.has(share::STATS))
    }

    /// A stats reading.
    pub fn stats(&mut self, readings: &Readings) {
        if !self.wants_stats() {
            return;
        }
        let line = format!("stats {}", share::stats_json(readings));
        for r in self.running.iter_mut().filter(|r| r.showing && r.has(share::STATS)) {
            r.say(&line);
        }
    }

    /// A new weather reading.
    pub fn weather(&mut self, w: &Weather) {
        let json = share::weather_json(w);
        if self.weather.as_ref() == Some(&json) {
            return;
        }
        let line = format!("weather {json}");
        self.weather = Some(json);
        for r in self.running.iter_mut().filter(|r| r.has(share::WEATHER)) {
            r.say(&line);
        }
    }

    /// The PC is going to sleep, waking, shutting down, locking and so on
    /// (see `share`). With `wait`, Cascade waits (up to then) for each
    /// package told to say `power done`: the PC goes on regardless.
    pub fn power(&mut self, what: &str, wait: Option<Duration>) {
        let mut waiting: Vec<(Arc<AtomicU32>, u32)> = Vec::new();
        for r in self.running.iter_mut().filter(|r| r.has(share::POWER)) {
            waiting.push((r.power_done.clone(), r.power_done.load(Ordering::Acquire)));
            r.say(&format!("power {what}"));
        }
        let Some(wait) = wait.filter(|_| !waiting.is_empty()) else { return };
        let until = Instant::now() + wait;
        while Instant::now() < until && waiting.iter().any(|(c, was)| c.load(Ordering::Acquire) == *was) {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// A package's options changed (its settings window): each running
    /// package hears its own again, then `refresh`.
    pub fn resend_options(&mut self) {
        super::reload();
        for r in &mut self.running {
            if let Some(p) = super::get(&r.id).filter(|p| !p.m.options.is_empty()) {
                r.send_options(&p);
                r.say("refresh");
            }
        }
    }

    /// Whether package `id` is running, and whether that's its run `n`.
    pub fn running(&self, id: &str) -> bool {
        self.running.iter().any(|r| r.id == id)
    }

    pub fn is_run(&self, id: &str, n: u32) -> bool {
        self.running.iter().any(|r| r.id == id && r.n == n)
    }

    /// A line to package `id`, if it's running (a card's refresh or a row's click).
    pub fn tell(&mut self, id: &str, line: &str) {
        if let Some(r) = self.running.iter_mut().find(|r| r.id == id) {
            r.say(&line.replace(['\r', '\n'], " "));
        }
    }

    /// Tells a package to quit, and ends it if it hasn't in 5 seconds.
    fn stop(&mut self, id: &str) {
        let Some(i) = self.running.iter().position(|r| r.id == id) else { return };
        let mut r = self.running.remove(i);
        if r.showing {
            self.retell();
        }
        let _ = writeln!(r.input, "quit");
        let _ = r.input.flush();
        drop(r.input);
        crate::named("package stop", move || {
            for _ in 0..50 {
                if matches!(r.child.try_wait(), Ok(Some(_))) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            let _ = r.child.kill();
            let _ = r.child.wait();
        });
    }

    /// Stops every host package (one is being updated or removed); `sync` starts them again.
    pub fn let_go(&mut self) {
        let ids: Vec<String> = self.running.iter().map(|r| r.id.clone()).collect();
        for id in ids {
            self.stop(&id);
        }
    }

    /// A package's process ended by itself.
    pub fn ended(&mut self, id: &str, n: u32) {
        if let Some(i) = self.running.iter().position(|r| r.id == id && r.n == n) {
            let mut r = self.running.remove(i);
            let _ = r.child.wait();
            crate::config::log(&format!("packages: {id} stopped"));
            if r.showing {
                self.retell();
            }
        }
    }

    /// A window came to the front: told to the packages that asked.
    pub fn on_foreground(&mut self, pid: u32) {
        if !self.running.iter().any(|r| r.has("foreground")) {
            return;
        }
        let path = crate::dock::process_path(pid).unwrap_or_default();
        for r in self.running.iter_mut().filter(|r| r.has("foreground")) {
            r.say(&format!("foreground {pid}\t{path}"));
        }
    }
}

impl Drop for Hosts {
    fn drop(&mut self) {
        for mut r in self.running.drain(..) {
            let _ = writeln!(r.input, "quit");
            let _ = r.input.flush();
            let _ = r.child.kill();
        }
    }
}

fn post(id: &str, s: Said) {
    let ptr = Box::into_raw(Box::new((id.to_string(), s)));
    if !crate::msg::post(crate::msg::PACKAGE_SAID, 0, ptr as isize) {
        drop(unsafe { Box::from_raw(ptr) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_lines() {
        assert_eq!(
            parse("popup done\tSaved the file\tC:\\a b\\c.txt"),
            Some(Said::Popup {
                kind: "done".into(),
                text: "Saved the file".into(),
                file: Some("C:\\a b\\c.txt".into())
            })
        );
        assert_eq!(
            parse("popup info Hello there"),
            Some(Said::Popup { kind: "info".into(), text: "Hello there".into(), file: None })
        );
        assert_eq!(
            parse("popup weird\tStill shown"),
            Some(Said::Popup { kind: "info".into(), text: "Still shown".into(), file: None })
        );
        assert_eq!(parse("popup info\t"), None);
        assert!(matches!(parse(r#"notify {"id":"a b","title":"Hi"}"#), Some(Said::Notify(n)) if n.id == "a b"));
        assert_eq!(parse("unnotify a b"), Some(Said::Unnotify("a b".into())));
        assert_eq!(parse("hello"), None);
    }
}
