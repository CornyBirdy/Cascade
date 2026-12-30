//! `cascade-pkg dev`: runs a package against a pretend Cascade in the
//! terminal. It's started the way Cascade starts it (its host args,
//! `CASCADE_PACKAGE`, in its folder), hears its options, which widgets are
//! on the panel and that the panel is open, and what it sends back is shown:
//! cards drawn as text, pop-ups, log lines, and any line Cascade would
//! ignore. Typed commands play the rest of Cascade's part (see `HELP`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::project::{self, Project};

const HELP: &str = "\
Commands (what Cascade would do):
  open | close               the widgets panel opens or closes
  widgets <a>,<b>            which of its widgets are on the panel (empty: none)
  refresh [<widget>]         a card's refresh button
  click <widget> <action>    a row with that action was clicked
  stop [<job>]               the × on its job in the notch
  job [<job>]                its job's row was clicked
  noted <id> <what> [<text>] something was done with a notification: open,
                             dismiss, reply <text> or action <button>
  option <key> <value>       sets an option (kept in .cascade-dev.json)
  fg <exe path>              a window of that program came to the front
  off                        it's turned off or removed: says off, then quit
  say <line>                 sends a line as it is
  wait <seconds>             waits (for scripts piping commands in)
  cards                      draws the last cards again
  r | rebuild                stops it, builds again and starts it
  q | quit                   says quit and ends
";

/// The dev settings kept beside the package (git-ignored by the templates).
const DEV_FILE: &str = ".cascade-dev.json";

enum Event {
    Line(String),
    Ended(u32),
    Typed(String),
    TypedEnd,
}

struct Running {
    child: Child,
    input: ChildStdin,
    n: u32,
}

impl Running {
    fn say(&mut self, line: &str) {
        println!("  \x1b[2m> {line}\x1b[0m");
        let _ = writeln!(self.input, "{line}");
        let _ = self.input.flush();
    }
}

/// What the pretend Cascade knows.
struct Host {
    p: Project,
    exe: PathBuf,
    release: bool,
    opts: BTreeMap<String, String>,
    placed: Vec<String>,
    open: bool,
    cards: HashMap<String, Value>,
    /// Its jobs in the notch, by id.
    jobs: BTreeMap<String, Value>,
    /// Warnings already shown, so a card sent every few seconds says each once.
    warned: HashSet<String>,
    run: Option<Running>,
    starts: u32,
}

pub fn run(dir: &Path, release: bool, build: bool) -> Result<(), String> {
    let (p, warn) = crate::check::findings(dir)?;
    for w in &warn {
        println!("warning: {w}");
    }
    if build {
        project::build(&p, release)?;
    }
    let exe = project::exe(&p, release);
    if !exe.is_file() {
        return Err(format!("{} isn't there. Build it first (or leave out --no-build)", exe.display()));
    }
    if p.m.host.is_none() {
        // Nothing to talk to: start it the way Start would.
        let args = p.m.start.first().map(|e| e.args.clone()).unwrap_or_default();
        println!("{} has no host, so there's nothing to talk to: starting it as Start would ({args:?}).", p.m.name);
        let status = Command::new(&exe)
            .args(&args)
            .current_dir(&p.dir)
            .env("CASCADE_PACKAGE", &p.m.id)
            .env("CASCADE_PACKAGE_DIR", &p.dir)
            .status()
            .map_err(|e| format!("{} couldn't start ({e})", exe.display()))?;
        println!("It ended ({status}).");
        return Ok(());
    }
    let opts = load_options(&p);
    let placed = p.m.widgets.iter().map(|w| w.id.clone()).collect();
    let mut host = Host {
        p,
        exe,
        release,
        opts,
        placed,
        open: true,
        cards: HashMap::new(),
        jobs: BTreeMap::new(),
        warned: HashSet::new(),
        run: None,
        starts: 0,
    };
    for o in host.p.m.options.iter().filter(|o| o.secret()) {
        if host.opts.get(&o.key).is_none_or(|v| v.is_empty()) {
            println!(
                "note: option \"{}\" ({}) isn't set. Type: option {} <value>   (kept in {DEV_FILE}, which the templates' .gitignore leaves out of git)",
                o.key, o.label, o.key
            );
        }
    }
    println!("Pretend Cascade for {} {}. Type help for commands.\n", host.p.m.name, host.p.m.version);
    let (tx, rx) = mpsc::channel();
    let typed = tx.clone();
    std::thread::spawn(move || {
        use std::io::IsTerminal;
        // Commands piped in (a script, an AI agent) get a moment each for
        // the package to answer, and `wait <seconds>` waits longer.
        let piped = !std::io::stdin().is_terminal();
        let pause = |secs: f64| std::thread::sleep(Duration::from_secs_f64(secs.clamp(0.0, 600.0)));
        if piped {
            pause(1.0);
        }
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if let Some(secs) = line.trim().strip_prefix("wait") {
                pause(secs.trim().parse().unwrap_or(1.0));
                continue;
            }
            if typed.send(Event::Typed(line)).is_err() {
                return;
            }
            if piped {
                pause(0.4);
            }
        }
        let _ = typed.send(Event::TypedEnd);
    });
    host.start(&tx)?;
    host.serve(&tx, &rx);
    Ok(())
}

impl Host {
    fn start(&mut self, tx: &Sender<Event>) -> Result<(), String> {
        let args = self.p.m.host.as_ref().map(|h| h.args.clone()).unwrap_or_default();
        let mut child = Command::new(&self.exe)
            .args(&args)
            .current_dir(&self.p.dir)
            .env("CASCADE_PACKAGE", &self.p.m.id)
            .env("CASCADE_PACKAGE_DIR", &self.p.dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| format!("{} couldn't start ({e})", self.exe.display()))?;
        let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            return Err("Its stdin and stdout couldn't be reached".into());
        };
        self.starts += 1;
        let n = self.starts;
        let lines = tx.clone();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(output).lines() {
                let Ok(line) = line else { break };
                if lines.send(Event::Line(line)).is_err() {
                    return;
                }
            }
            let _ = lines.send(Event::Ended(n));
        });
        println!("Started {} {}", self.exe.display(), args.join(" "));
        let mut r = Running { child, input, n };
        // What Cascade says first (see Cascade's packages::host).
        for (k, v) in &self.opts {
            r.say(&format!("option {k}\t{}", v.replace(['\t', '\r', '\n'], " ")));
        }
        if !self.p.m.widgets.is_empty() {
            r.say(&format!("widgets {}", self.placed.join(",")));
            r.say(if self.open { "panel open" } else { "panel closed" });
        }
        self.run = Some(r);
        Ok(())
    }

    fn stop(&mut self) {
        let Some(mut r) = self.run.take() else { return };
        self.jobs.clear();
        r.say("quit");
        drop(r.input);
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(5) {
            if let Ok(Some(_)) = r.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        println!("It didn't quit within 5 seconds, so it was ended (Cascade does the same).");
        let _ = r.child.kill();
        let _ = r.child.wait();
    }

    fn say(&mut self, line: &str) {
        match &mut self.run {
            Some(r) => r.say(line),
            None => println!("It isn't running. Type r to start it again."),
        }
    }

    fn serve(&mut self, tx: &Sender<Event>, rx: &Receiver<Event>) {
        while let Ok(e) = rx.recv() {
            match e {
                Event::Line(line) => self.heard(&line),
                Event::Ended(n) => {
                    let Some(r) = self.run.as_mut().filter(|r| r.n == n) else { continue };
                    let code = r.child.wait().ok().and_then(|s| s.code());
                    self.run = None;
                    println!(
                        "\x1b[33mIt ended by itself{}. Cascade would leave it stopped until it's turned on again. Type r to start it.\x1b[0m",
                        code.map(|c| format!(" (exit code {c})")).unwrap_or_default()
                    );
                }
                Event::Typed(t) => {
                    if !self.typed(t.trim(), tx) {
                        break;
                    }
                }
                Event::TypedEnd => break,
            }
        }
        self.stop();
        // What it said on its way out.
        while let Ok(e) = rx.recv_timeout(Duration::from_millis(300)) {
            if let Event::Line(line) = e {
                self.heard(&line);
            }
        }
    }

    /// A typed command; false ends.
    fn typed(&mut self, t: &str, tx: &Sender<Event>) -> bool {
        let (cmd, rest) = t.split_once(' ').map_or((t, ""), |(c, r)| (c, r.trim()));
        match cmd {
            "" => {}
            "help" | "?" => print!("{HELP}"),
            "q" | "quit" | "exit" => return false,
            "open" | "close" => {
                self.open = cmd == "open";
                self.say(if self.open { "panel open" } else { "panel closed" });
            }
            "widgets" => {
                self.placed = rest.split(',').map(str::trim).filter(|w| !w.is_empty()).map(String::from).collect();
                for w in &self.placed {
                    if !self.p.m.widgets.iter().any(|x| &x.id == w) {
                        println!("note: {w} isn't one of its widgets; Cascade would never send it");
                    }
                }
                let line = format!("widgets {}", self.placed.join(","));
                self.say(&line);
            }
            "refresh" => self.say(&if rest.is_empty() { "refresh".to_string() } else { format!("refresh {rest}") }),
            "click" => match rest.split_once(' ') {
                Some((w, a)) => self.say(&format!("click {w}\t{a}")),
                None => println!("click <widget> <action>"),
            },
            "stop" | "job" => {
                // As its × or its row in the notch.
                let id = if rest.is_empty() { self.jobs.keys().next().cloned().unwrap_or_default() } else { rest.to_string() };
                let can = |k: &str| self.jobs.get(&id).and_then(|j| j.get(k)).and_then(Value::as_bool) == Some(true);
                match (self.jobs.contains_key(&id), cmd) {
                    (false, _) => println!("There's no job \"{id}\" in the notch."),
                    (_, "stop") if can("stop") => self.say(&format!("job-stop {id}")),
                    (_, "stop") => println!("Job {id} has no stop (\"stop\": true)."),
                    _ if can("open") => self.say(&format!("job-open {id}")),
                    _ => println!("A click on job {id} isn't for the package (\"open\": true)."),
                }
            }
            "noted" => {
                let mut parts = rest.splitn(3, ' ');
                match (parts.next().filter(|i| !i.is_empty()), parts.next(), parts.next()) {
                    (Some(id), Some(what @ ("open" | "dismiss")), None) => self.say(&format!("noted {id}\t{what}")),
                    (Some(id), Some(what @ ("reply" | "action")), Some(text)) => {
                        self.say(&format!("noted {id}\t{what}\t{text}"))
                    }
                    _ => println!("noted <id> open | dismiss | reply <text> | action <button>"),
                }
            }
            "option" => {
                let (k, v) = rest.split_once(' ').unwrap_or((rest, ""));
                if !self.p.m.options.iter().any(|o| o.key == k) {
                    println!("note: {k} isn't in package.json's options; Cascade would never send it");
                }
                self.opts.insert(k.to_string(), v.to_string());
                save_options(&self.p, &self.opts);
                self.say(&format!("option {k}\t{v}"));
                self.say("refresh");
            }
            "fg" => {
                if !self.p.m.host.as_ref().is_some_and(|h| h.events.iter().any(|e| e == "foreground")) {
                    println!("note: host.events has no \"foreground\", so Cascade wouldn't send this");
                }
                self.say(&format!("foreground 4242\t{rest}"));
            }
            "off" => {
                self.say("off");
                self.stop();
            }
            "say" => self.say(rest),
            "cards" => {
                let mut ids: Vec<String> = self.cards.keys().cloned().collect();
                ids.sort();
                if ids.is_empty() {
                    println!("No cards yet.");
                }
                for w in ids {
                    let card = self.cards[&w].clone();
                    self.draw(&w, &card);
                }
            }
            "r" | "rebuild" => {
                self.stop();
                match project::build(&self.p, self.release) {
                    Ok(()) => {
                        if let Err(e) = self.start(tx) {
                            println!("error: {e}");
                        }
                    }
                    Err(e) => println!("error: {e}. Fix it and type r again."),
                }
            }
            _ => println!("\"{cmd}\" isn't a command. Type help."),
        }
        true
    }

    /// A line the package sent.
    fn heard(&mut self, line: &str) {
        let line = line.trim_end_matches('\r');
        if let Some(text) = line.strip_prefix("log ") {
            println!("\x1b[2m[log] {text}\x1b[0m");
        } else if let Some(rest) = line.strip_prefix("popup ") {
            let (kind, rest) = rest.split_once(['\t', ' ']).unwrap_or((rest, ""));
            let mut parts = rest.split('\t');
            let text = parts.next().unwrap_or("").trim();
            let file = parts.next().unwrap_or("").trim();
            if !["info", "done", "recording", "problem"].contains(&kind) {
                self.warn_once(format!(
                    "pop-up kind \"{kind}\" isn't info, done, recording or problem: it shows as info"
                ));
            }
            if text.is_empty() {
                self.warn_once("a pop-up with no text isn't shown".into());
            }
            let file = if file.is_empty() { String::new() } else { format!("  (opens {file})") };
            println!("\x1b[36m[notch pop-up, {kind}] {text}{file}\x1b[0m");
        } else if let Some(id) = line.strip_prefix("job-end ") {
            let id = id.trim();
            if self.jobs.remove(id).is_none() {
                self.warn_once(format!("job-end {id}: there's no such job in the notch"));
            } else {
                println!("\x1b[36m[notch job over, {id}]\x1b[0m");
            }
        } else if let Some(rest) = line.strip_prefix("job ") {
            let Some((id, json)) = rest.split_once('\t') else {
                self.warn_once("a job line needs a tab between its id and the JSON".into());
                return;
            };
            let id = id.trim().to_string();
            match serde_json::from_str::<Value>(json) {
                Ok(job) => {
                    for problem in job_problems(&id, &job) {
                        self.warn_once(problem);
                    }
                    println!("\x1b[36m[notch job, {id}] {}\x1b[0m", job_text(&job));
                    self.jobs.insert(id, job);
                }
                Err(e) => self.warn_once(format!("job {id}: its JSON doesn't read ({e}), so Cascade drops it")),
            }
        } else if let Some(rest) = line.strip_prefix("card ") {
            let Some((w, json)) = rest.split_once('\t') else {
                self.warn_once("a card line needs a tab between the widget id and the JSON".into());
                return;
            };
            let w = w.trim().to_string();
            match serde_json::from_str::<Value>(json) {
                Ok(card) => {
                    for problem in card_problems(&self.p, &w, &card) {
                        self.warn_once(problem);
                    }
                    if !self.open && !self.p.m.widgets.iter().any(|x| x.id == w && x.start) {
                        self.warn_once(format!(
                            "{w} was sent while the panel is closed. Fine for something that happened, but a package shouldn't go online for cards nobody can see"
                        ));
                    }
                    self.draw(&w, &card);
                    self.cards.insert(w, card);
                }
                Err(e) => self.warn_once(format!("card {w}: its JSON doesn't read ({e}), so Cascade drops it")),
            }
        } else if let Some(json) = line.strip_prefix("notify ") {
            match serde_json::from_str::<Value>(json) {
                Ok(note) => {
                    for problem in note_problems(&note) {
                        self.warn_once(problem);
                    }
                    println!("{}", note_text(&note));
                }
                Err(e) => self.warn_once(format!("a notify line's JSON doesn't read ({e}), so Cascade drops it")),
            }
        } else if let Some(id) = line.strip_prefix("unnotify ") {
            println!("\x1b[36m[notification {id} taken back]\x1b[0m");
        } else if let Some(event) = ask_needs(line) {
            // A line asking for something of Cascade's (see docs/packages.md, "Sharing").
            println!("\x1b[35m[asks Cascade] {line}\x1b[0m");
            let has = self.p.m.host.as_ref().is_some_and(|h| h.events.iter().any(|e| event.split('|').any(|n| n == e)));
            if !has {
                self.warn_once(format!(
                    "\"{line}\" needs \"{}\" in host.events, or Cascade ignores it",
                    event.replace('|', "\" or \"")
                ));
            }
        } else {
            println!("\x1b[2m[ignored by Cascade] {line}\x1b[0m");
            self.warn_once(
                "Cascade ignores lines it doesn't know. stdout is Cascade's: write debugging to stderr (eprintln!) or as `log <text>`".into(),
            );
        }
    }

    fn warn_once(&mut self, w: String) {
        if self.warned.insert(w.clone()) {
            println!("\x1b[33mwarning: {w}\x1b[0m");
        }
    }

    /// A card, as text.
    fn draw(&self, w: &str, card: &Value) {
        let s = |k: &str| card.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let name = self.p.m.widgets.iter().find(|x| x.id == w).map(|x| x.name.clone()).unwrap_or_else(|| w.to_string());
        let title = if s("title").is_empty() { name } else { s("title") };
        let badge = if s("badge").is_empty() { String::new() } else { format!(" ({})", s("badge")) };
        println!("\x1b[1m┌─ {title}{badge}\x1b[0m   \x1b[2m[{w}]\x1b[0m");
        let tone = |t: &str| match t {
            "good" => "\x1b[32m",
            "bad" => "\x1b[31m",
            "warn" => "\x1b[33m",
            _ => "",
        };
        if !s("error").is_empty() {
            let setup = if card.get("setup").and_then(Value::as_bool) == Some(true) { "   [Set up]" } else { "" };
            println!("│ \x1b[31m{}\x1b[0m{setup}", s("error"));
        }
        if !s("value").is_empty() || !s("delta").is_empty() {
            println!("│ \x1b[1m{}\x1b[0m  {}{}\x1b[0m", s("value"), tone(&s("tone")), s("delta"));
        }
        if !s("sub").is_empty() {
            println!("│ {}", s("sub"));
        }
        if let Some(spark) = card.get("spark").and_then(Value::as_array) {
            let v: Vec<f64> = spark.iter().filter_map(Value::as_f64).collect();
            if !v.is_empty() {
                println!("│ {}", sparkline(&v));
            }
        }
        let rows = card.get("rows").and_then(Value::as_array).cloned().unwrap_or_default();
        for r in &rows {
            let g = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            let sub = if g("sub").is_empty() { String::new() } else { format!(" \x1b[2m· {}\x1b[0m", g("sub")) };
            let value = if g("value").is_empty() {
                String::new()
            } else {
                format!("  {}{}\x1b[0m", tone(&g("tone")), g("value"))
            };
            let act = if !g("action").is_empty() {
                format!("  \x1b[2m[click {w} {}]\x1b[0m", g("action"))
            } else if !g("url").is_empty() {
                format!("  \x1b[2m[{}]\x1b[0m", g("url"))
            } else {
                String::new()
            };
            println!("│ • {}{sub}{value}{act}", g("text"));
        }
        if rows.is_empty() && s("value").is_empty() && s("error").is_empty() && !s("empty").is_empty() {
            println!("│ \x1b[2m{}\x1b[0m", s("empty"));
        }
        println!("└─");
    }
}

/// A job's row, as text.
fn job_text(job: &Value) -> String {
    let s = |k: &str| job.get(k).and_then(Value::as_str).unwrap_or("");
    let percent = job.get("progress").and_then(Value::as_f64).map(|p| format!("{:.0}%", (p.clamp(0.0, 1.0) * 100.0).floor()));
    let note = if s("note").is_empty() { percent.unwrap_or_default() } else { s("note").to_string() };
    let stop = if job.get("stop").and_then(Value::as_bool) == Some(true) { "  [×]" } else { "" };
    format!("{}  {note}{stop}", s("title")).trim_end().to_string()
}

/// What Cascade would ignore or change in a job.
pub fn job_problems(id: &str, job: &Value) -> Vec<String> {
    const FIELDS: &[&str] = &["title", "note", "progress", "icon", "stop", "url", "open"];
    let mut out = Vec::new();
    let Some(obj) = job.as_object() else {
        return vec![format!("job {id}: a job is a JSON object")];
    };
    if id.is_empty() || id.len() > 64 {
        out.push("a job's id is 1 to 64 characters, or Cascade drops it".into());
    }
    for k in obj.keys().filter(|k| !FIELDS.contains(&k.as_str())) {
        out.push(format!("job {id}: Cascade doesn't know \"{k}\" and ignores it"));
    }
    let text = |k: &str| obj.get(k).and_then(Value::as_str).unwrap_or("");
    if text("title").trim().is_empty() {
        out.push(format!("job {id}: it needs a title, or Cascade drops it"));
    }
    if text("note").chars().count() > 40 {
        out.push(format!("job {id}: the note is cut to 40 characters"));
    }
    for k in ["stop", "open"] {
        if obj.get(k).is_some_and(|v| !v.is_boolean()) {
            out.push(format!("job {id}: \"{k}\" is true or false, or Cascade drops the job"));
        }
    }
    match obj.get("progress") {
        None | Some(Value::Null) => {}
        Some(p) => match p.as_f64() {
            Some(p) if (0.0..=1.0).contains(&p) => {}
            Some(_) => out.push(format!("job {id}: progress goes from 0 to 1 (0.42, not 42)")),
            None => out.push(format!("job {id}: progress is a number, or Cascade drops the job")),
        },
    }
    if !text("url").is_empty() && !text("url").starts_with("https://") {
        out.push(format!("job {id}: url isn't https://, so it doesn't open"));
    }
    out
}

/// What Cascade would quietly drop or show differently in a card.
pub fn card_problems(p: &Project, w: &str, card: &Value) -> Vec<String> {
    const FIELDS: &[&str] = &[
        "title", "badge", "value", "delta", "tone", "sub", "spark", "rows", "empty", "error", "setup", "link",
        "updated",
    ];
    const ROW_FIELDS: &[&str] = &["text", "sub", "value", "tone", "icon", "url", "action"];
    let mut out = Vec::new();
    if !p.m.widgets.iter().any(|x| x.id == w) {
        out.push(format!("card {w}: there's no widget \"{w}\" in package.json, so it's never shown"));
    }
    let Some(obj) = card.as_object() else {
        return vec![format!("card {w}: a card is a JSON object")];
    };
    for k in obj.keys().filter(|k| !FIELDS.contains(&k.as_str())) {
        out.push(format!("card {w}: Cascade doesn't know \"{k}\" and ignores it"));
    }
    let tone_ok =
        |t: Option<&Value>| t.and_then(Value::as_str).is_none_or(|t| ["", "good", "bad", "warn"].contains(&t));
    if !tone_ok(obj.get("tone")) {
        out.push(format!("card {w}: tone is good, bad or warn"));
    }
    if let Some(l) = obj.get("link").and_then(Value::as_str) {
        if !l.is_empty() && !l.starts_with("https://") {
            out.push(format!("card {w}: link isn't https://, so it doesn't open"));
        }
    }
    if obj.get("spark").is_some_and(|s| !s.as_array().is_some_and(|a| a.iter().all(Value::is_number))) {
        out.push(format!("card {w}: spark is a list of numbers"));
    }
    if let Some(rows) = obj.get("rows").and_then(Value::as_array) {
        if rows.len() > 12 {
            out.push(format!("card {w}: {} rows, Cascade shows 12 at most", rows.len()));
        }
        for r in rows {
            let Some(r) = r.as_object() else {
                out.push(format!("card {w}: each row is a JSON object"));
                continue;
            };
            for k in r.keys().filter(|k| !ROW_FIELDS.contains(&k.as_str())) {
                out.push(format!("card {w}: rows don't have \"{k}\", it's ignored"));
            }
            if !tone_ok(r.get("tone")) {
                out.push(format!("card {w}: a row's tone is good, bad or warn"));
            }
            if let Some(u) = r.get("url").and_then(Value::as_str) {
                if !u.is_empty() && !u.starts_with("https://") {
                    out.push(format!("card {w}: row url \"{u}\" isn't https://, so it doesn't open"));
                }
            }
            if let Some(icon) = r.get("icon").and_then(Value::as_str) {
                if !icon.is_empty() && cascade_manifest::glyph(icon).is_none() {
                    out.push(format!("card {w}: row icon \"{icon}\" isn't a glyph (hex E000 to F8FF)"));
                }
            }
        }
    }
    out
}

fn sparkline(v: &[f64]) -> String {
    const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let (lo, hi) = v.iter().fold((f64::MAX, f64::MIN), |(a, b), &x| (a.min(x), b.max(x)));
    v.iter()
        .map(|&x| {
            let t = if hi > lo { (x - lo) / (hi - lo) } else { 0.5 };
            BARS[((t * 7.0).round() as usize).min(7)]
        })
        .collect()
}

/// Options as Cascade would send them: the manifest's defaults, then what's
/// kept in `.cascade-dev.json`.
fn load_options(p: &Project) -> BTreeMap<String, String> {
    let mut out: BTreeMap<String, String> = p.m.options.iter().map(|o| (o.key.clone(), o.default.clone())).collect();
    let kept = std::fs::read_to_string(p.dir.join(DEV_FILE))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.get("options").and_then(Value::as_object).cloned())
        .unwrap_or_default();
    for (k, v) in kept {
        if let Some(v) = v.as_str() {
            out.insert(k, v.to_string());
        }
    }
    out
}

fn save_options(p: &Project, opts: &BTreeMap<String, String>) {
    let v = serde_json::json!({ "options": opts });
    if let Ok(text) = serde_json::to_string_pretty(&v) {
        let _ = std::fs::write(p.dir.join(DEV_FILE), text);
    }
}

/// The event (in `host.events`) a line asking Cascade for something needs,
/// if it's one of those (`a|b`: either).
fn ask_needs(line: &str) -> Option<&'static str> {
    let word = line.split([' ', '\t']).next().unwrap_or("");
    Some(match word {
        "showing" => "stats|cards",
        "watch" | "press" => "cards",
        "media" => "media",
        "power" if line.trim() == "power done" => "power",
        _ => return None,
    })
}

/// A notification, as text.
fn note_text(note: &Value) -> String {
    let s = |k: &str| note.get(k).and_then(Value::as_str).unwrap_or("");
    let silent = if note.get("silent").and_then(Value::as_bool) == Some(true) { ", listed only" } else { "" };
    let mut out = format!("\x1b[36m[notification {}{silent}] {}: {}", s("id"), s("app"), s("title"));
    for line in s("text").lines() {
        out.push_str(&format!("\n    {line}"));
    }
    let mut buttons = Vec::new();
    if !s("reply").is_empty() {
        buttons.push("Reply");
    }
    buttons.extend(note.get("actions").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str));
    buttons.push("Dismiss");
    out.push_str(&format!("\n    [{}]\x1b[0m", buttons.join("] [")));
    out
}

/// What's wrong with a notification, as Cascade would see it.
fn note_problems(note: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let Some(map) = note.as_object() else { return vec!["a notification is a JSON object".into()] };
    for (k, v) in map {
        let ok = match k.as_str() {
            "id" | "app" | "title" | "text" | "icon" | "reply" => v.is_string(),
            "actions" => v.as_array().is_some_and(|l| l.iter().all(Value::is_string)),
            "silent" | "urgent" => v.is_boolean(),
            _ => {
                out.push(format!("a notification has no \"{k}\": Cascade ignores it"));
                continue;
            }
        };
        if !ok {
            out.push(format!("a notification's \"{k}\" is the wrong kind of value, so Cascade drops it"));
        }
    }
    let s = |k: &str| note.get(k).and_then(Value::as_str).unwrap_or("");
    if s("id").is_empty() || s("id").chars().any(char::is_control) {
        out.push("a notification needs an \"id\" (without tabs or new lines), or Cascade drops it".into());
    }
    if s("title").trim().is_empty() && s("text").trim().is_empty() {
        out.push("a notification needs a \"title\" or \"text\", or Cascade drops it".into());
    }
    if note.get("actions").and_then(Value::as_array).is_some_and(|l| l.len() > 3) {
        out.push("a notification shows three \"actions\" at most".into());
    }
    if !s("icon").is_empty() && (!Path::new(s("icon")).is_absolute() || !Path::new(s("icon")).is_file()) {
        out.push(format!("a notification's icon is a PNG's full path; {} isn't there", s("icon")));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use cascade_manifest::Manifest;

    fn proj() -> Project {
        let m = Manifest::parse(
            r#"{"id":"x","name":"X","version":"1.0.0","entry":"x.exe","host":{},
                "widgets":[{"id":"main","name":"Main"}]}"#,
        )
        .unwrap();
        Project { dir: PathBuf::from("."), m, cargo: false }
    }

    #[test]
    fn finds_card_problems() {
        let p = proj();
        let good: Value = serde_json::from_str(r#"{"title":"T","rows":[{"text":"a","url":"https://x.y"}]}"#).unwrap();
        assert!(card_problems(&p, "main", &good).is_empty());
        let bad: Value = serde_json::from_str(
            r#"{"titel":"T","tone":"red","spark":["a"],"rows":[{"text":"a","url":"file:///c:/x","colour":"red","icon":"zz"}]}"#,
        )
        .unwrap();
        let all = card_problems(&p, "other", &bad).join("\n");
        for bit in ["no widget \"other\"", "\"titel\"", "tone is", "spark", "file:///", "\"colour\"", "icon"] {
            assert!(all.contains(bit), "missing {bit} in {all}");
        }
    }

    #[test]
    fn finds_job_problems() {
        let good: Value = serde_json::from_str(r#"{"title":"Backing up","progress":0.427,"stop":true}"#).unwrap();
        assert!(job_problems("a", &good).is_empty());
        assert_eq!(job_text(&good), "Backing up  42%  [×]");
        let bad: Value =
            serde_json::from_str(r#"{"titel":"T","progress":42,"stop":"yes","url":"http://x.y"}"#).unwrap();
        let all = job_problems("a", &bad).join("\n");
        for bit in ["\"titel\"", "needs a title", "0.42, not 42", "\"stop\"", "https://"] {
            assert!(all.contains(bit), "missing {bit} in {all}");
        }
    }

    #[test]
    fn finds_notification_problems() {
        let good: Value =
            serde_json::from_str(r#"{"id":"1","app":"Mail","title":"Hi","reply":"Reply","actions":["Archive"]}"#)
                .unwrap();
        assert!(note_problems(&good).is_empty());
        assert!(note_text(&good).contains("[Reply] [Archive] [Dismiss]"));
        let bad: Value =
            serde_json::from_str(r#"{"body":"x","actions":["a","b","c","d"],"silent":"yes","icon":"icon.png"}"#)
                .unwrap();
        let all = note_problems(&bad).join("\n");
        for bit in ["\"body\"", "an \"id\"", "a \"title\"", "three", "\"silent\"", "icon.png"] {
            assert!(all.contains(bit), "missing {bit} in {all}");
        }
    }

    #[test]
    fn draws_sparklines() {
        assert_eq!(sparkline(&[0.0, 7.0]), "▁█");
        assert_eq!(sparkline(&[3.0, 3.0]), "▅▅");
    }
}
