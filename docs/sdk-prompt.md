# Make a Cascade package

You are helping me make a package for Cascade. Cascade replaces Windows'
explorer.exe shell with its own notch, dock, Start, widgets panel and apps
(https://github.com/CornyBirdy/Cascade). A package is an optional add-on:
a `package.json` and a Windows exe, zipped. Everything you need is below.
Follow it exactly: Cascade checks packages when it installs them and drops
anything it doesn't understand.

Start by asking me what the package should do, unless I've already said.
Then write every file in full (no "..." or "rest stays the same"), and tell
me the commands to build, test and install it. Prefer Rust with the
cascade-kit library (below). If I ask for another language, that works too,
as long as it ends up as a Windows .exe that reads stdin and writes stdout.

## What a package can do

- **Widget cards** in Cascade's widgets panel (and, optionally, in Start).
  The package sends what a card says as JSON and Cascade draws it in its
  own look. The package never draws a card itself.
- **Run in the background** while Cascade runs ("host"), hearing about
  windows coming to the front and putting pop-ups in the notch.
- **Jobs in the notch**: something that takes a while (a download, a backup)
  as a row with a progress bar in the open notch, with a stop button if you
  want one.
- **Start entries**: things to launch from Start's Tools and Start search.
- **Folders** in the Files app's sidebar.
- **Options** that Cascade asks the user for and keeps, such as an API key,
  shown in a settings window that Cascade draws for it.

A package that's turned off is as good as uninstalled: nothing of it runs.

## Files

```
my-package/
  package.json          what the package is (below)
  Cargo.toml            a Rust project whose binary is the entry exe
  src/main.rs
  .gitignore            /target, /dist and .cascade-dev.json
```

## package.json

Only `id`, `name`, `version` and `entry` are required.

```json
{
  "id": "my-package",
  "name": "My package",
  "version": "0.1.0",
  "publisher": "Your name",
  "description": "One line on what it does.",
  "icon": "E8BD",
  "tag": "Productivity",
  "min_cascade": 0,
  "entry": "my-package.exe",
  "host": { "args": [], "events": ["foreground"] },
  "widgets": [
    { "id": "main", "name": "My card", "icon": "E8BD", "description": "What it shows",
      "min": [2, 1], "max": [4, 4], "start": false }
  ],
  "options": [
    { "key": "token", "label": "API key", "description": "Where to get one.", "kind": "secret",
      "link": "https://example.com/keys" },
    { "key": "units", "label": "Units", "kind": "choice", "choices": [["c", "Celsius"], ["f", "Fahrenheit"]],
      "default": "c" }
  ],
  "start": [{ "name": "My package", "icon": "E8BD", "args": ["--window"] }],
  "files": [{ "name": "My files", "icon": "E8B7", "path": "%USERPROFILE%\\Documents\\Mine" }],
  "settings": ["--settings"],
  "source": { "github": "owner/repo", "asset": "my-package.zip" }
}
```

Rules Cascade enforces (a package that breaks one won't install):

- `id`: lower-case letters, digits and `-`, at most 48 characters, not
  starting with `-`. It's also the folder name.
- `name` and `version` can't be empty. Write the version like `1.2.3`:
  Update compares it with the release tag (`v1.2.3`).
- `entry`: a relative path to the exe inside the package, never `..` or a
  drive. Name the Rust package so its binary is this file.
- Widget ids: like package ids, each used once. Widgets need `host`,
  because the running package feeds them.
- Option keys: lower-case letters, digits, `-` and `_`, each used once.

Other fields:

- `icon`, and every other `icon`: a Segoe Fluent Icons glyph as hex, from
  E000 to F8FF. Some useful ones: E8BD (chat), E80F (home), E713
  (settings), E721 (search), E774 (globe), E8B7 (folder), E8A5 (document),
  E70B (note), E787 (calendar), E823 (clock), E916 (stopwatch), E8C7
  (money), E9D2 (chart), E7C3 (page), E734 (star), E8FB (check), E7BA
  (warning), E946 (info), E753 (cloud), E706 (sun), E9F5 (process), E737
  (window), E768 (play), E769 (pause), E8D6 (music), E720 (microphone),
  E77B (person), E716 (people), E715 (mail), E943 (code), E8B0 (pointer),
  E7FC (game), E895 (sync), E72C (refresh), E7E7 (light).
- `tag`: what it's filed under in Cascade's Settings: `Windows`,
  `Taskbar & Start`, `Notch`, `Productivity`, `Sound & devices`, `Gaming`,
  `Phone & chat`, `Developer` or `Money`.
- `min_cascade`: the lowest Cascade build it needs; 0 means any.
- `host.args`: arguments Cascade starts the exe with in the background.
  `host.events`: `"foreground"`, plus what a package that shows Cascade
  somewhere else needs: `"power"`, `"media"`, `"stats"`, `"weather"`,
  `"cards"` (see "Sharing" below). Ask only for what it uses: the Features
  page shows what each package can see.
- Widget `min`/`max`: the smallest and biggest the card can be, in cells
  [across, down], from [1, 1] up to [4, 9]. `"start": true` lets the card
  show in Start too; Start doesn't say when it's open, so such a card should
  be sent whenever it changes.
- Option `kind`: `text` (the default), `secret` (encrypted to the Windows
  account, never shown again), `toggle` (`"true"`/`"false"`) or `choice`
  (`choices` is a list of [value, label]). `link` is an https page that helps
  fill it in. A package installed with a secret not set yet opens its
  settings straight away.
- `start`: each entry starts `entry` with its `args`.
- `files`: folders for the Files sidebar; `%VAR%` is filled in.
- `settings`: arguments that open the package's own settings. Leave it out
  to have Cascade draw a settings window from `options`.
- `source`: the GitHub repo and zip asset Update looks for.
- `role`: leave it out (it's for packages that take over a part of Cascade).

Cascade starts the exe in the package's folder, with the environment
variables `CASCADE_PACKAGE` (the id) and `CASCADE_PACKAGE_DIR` (the folder).

## Talking to Cascade (packages with "host")

Plain text lines over stdin and stdout, UTF-8, one message per line, fields
split by a tab (`\t`). Lines either side doesn't know are ignored, so
**never print anything else to stdout**: write debugging to stderr or send
it as a `log` line.

From the package (stdout):

| Line | Meaning |
| --- | --- |
| `card <widget>\t<json>` | What that widget's card shows now (JSON below). Send it again whenever it changes; the last one stands |
| `popup <kind>\t<text>[\t<file>]` | A pop-up in the notch. `kind`: `info`, `done`, `recording` or `problem`. A `done` pop-up with a file opens it when clicked |
| `job <id>\t<json>` | A long job as a row in the open notch: `{"title": "Backing up Photos", "progress": 0.42, "note": "3 min left", "icon": "E896", "stop": true, "url": "https://…", "open": false}`. Only `title` is needed; `progress` is 0 to 1. Send it again as it moves on, with the same id |
| `job-end <id>` | That job is over, however it ended. Its row stays until this |
| `notify <json>` | A notification in the notch and the Notifications list: `{"id": "42", "app": "Mail", "title": "Sam", "text": "Hi", "icon": "<full path of a PNG>", "reply": "Reply to Sam", "actions": ["Archive"], "silent": false, "urgent": false}`. Only `id` and a `title` or `text` are needed. `reply` (what the empty box says) adds a reply box, `actions` up to three buttons; Dismiss is always there. The same `id` again replaces it. `silent`: listed only. `urgent`: shown in Quiet hours too, only for something the person is waiting for right now |
| `unnotify <id>` | Takes it back |
| `log <text>` | A line in Cascade's log (%APPDATA%\Cascade\cascade.log) |

From Cascade (stdin):

| Line | Meaning |
| --- | --- |
| `option <key>\t<value>` | Each option, when the package starts and whenever it changes (secrets decrypted) |
| `widgets <a>,<b>` | Which of its widgets are on the panel now (empty: none) |
| `panel open` / `panel closed` | The widgets panel opened or closed |
| `refresh` / `refresh <widget>` | Read again now (the refresh button, or new options) |
| `click <widget>\t<action>` | A card row with that `action` was clicked |
| `job-stop <id>` | The × on that job (one with `"stop": true`) was pressed: stop it, then send `job-end` |
| `job-open <id>` | That job's row was clicked (one with `"open": true`) |
| `noted <id>\t<what>` | What was done with a notification: `open`, `dismiss`, `reply\t<text>` or `action\t<button>`. After a reply or a button it stays listed until `unnotify` |
| `foreground <pid>\t<exe path>` | A window came to the front (only with `"events": ["foreground"]`) |
| `off` | It's being turned off or removed, not just stopped: take out anything it set up in Windows (file types, registry values). `quit` comes next |
| `quit` | Stop now. After 5 seconds the package is ended |

A closed stdin means Cascade went away: quit then too.

**Sharing** (only for the events in `host.events`; JSON on one line):

| Line | Meaning |
| --- | --- |
| `power <what>` | `sleep`, `wake`, `shutdown`, `lock`, `unlock`, `display-off`, `display-on`. After `sleep` or `shutdown`, act quickly and answer `power done` (Cascade waits up to 2 s) |
| `media <json>` | What's playing: title, artist, playing, position, duration (seconds), source, phone, sources, art (`{}` when nothing) |
| `art <key>\t<w>\t<h>\t<base64>` | The album art a `media` line's `art` names, straight RGBA. Sent once per picture, before that `media` line |
| `stats <json>` | cpu, ram, ram_used, ram_total, gpu, disk, down, up (bytes/s), gpus [name, load, temp, mem_used, mem_total, power, fan]: each second while the package says `showing on` |
| `weather <json>` | temp, high, low, code, describe, day, place, unit ("C"/"F"), days [weekday 0 = Monday, high, low, code] |
| `cards-list <json>` | Other packages' widgets: [{id: "<pkg>.<widget>", name, icon, description, package}] |
| `card-of <pkg>.<widget>\t<json>` | A card the package `watch`es, as its package last sent it. Cascade's own panel cards are `cascade.notifications`, `.phone`, `.calendar`, `.focus`, `.timer`, `.clocks`, `.storage`, `.recycle`, `.files`, `.clipboard` |

And to Cascade: `showing on` / `showing off` (its own screen is on show:
stats are read and watched cards are read as if the panel were open, only
then), `watch <pkg>.<widget>,…`, `press <pkg>.<widget>\t<action>` (a row's
button on a watched card), `media play-pause|next|previous|source`.

**The debloated promise:** go online only while the panel is open, and only
for the widgets on it. Something that happens by itself (a message, a timer
ending) may still be sent at any time. Use little memory and no CPU while
idle: block on stdin or sleep, never spin.

## Card JSON

Every field is optional:

```json
{
  "title": "Sales", "badge": "3",
  "value": "A$1,240.00", "delta": "+12%", "tone": "good",
  "sub": "8 payments today",
  "spark": [3, 5, 2, 8],
  "rows": [
    { "text": "Jo Smith", "sub": "Paid · 5m", "value": "A$40.00", "tone": "good",
      "icon": "E8C7", "url": "https://example.com/1", "action": "" }
  ],
  "empty": "No payments yet",
  "error": "", "setup": false,
  "link": "https://example.com",
  "updated": 1766540000
}
```

- `title` replaces the widget's name over the card; `badge` is a count beside it.
- `value` is the big number, `delta` the change beside it, coloured by
  `tone` (`good`, `bad` or `warn`); `sub` is a line under it.
- `spark` is a small line graph of numbers.
- `rows`: at most 12. A row opens its `url` (https only) or, with an
  `action`, Cascade sends `click <widget>\t<action>` back.
- `empty` shows when there's nothing else. `error` shows a problem; with
  `"setup": true` it gets a Set up button that opens the options.
- `link` is where the card's title goes when clicked (https only).
- `updated` is a Unix time in seconds.

## cascade-kit (Rust)

In Cargo.toml:

```toml
[package]
name = "my-package"
version = "0.1.0"
edition = "2021"
publish = false

[dependencies]
kit = { package = "cascade-kit", git = "https://github.com/CornyBirdy/Cascade", branch = "beta" }

[profile.release]
opt-level = "s"
lto = true
codegen-units = 1
panic = "abort"
strip = true
```

cascade-kit's crate name is `kit`. It brings serde and serde_json; add
`serde_json = "1"` yourself if you use `serde_json::Value`. Don't add other
dependencies unless the package really needs them. Use `kit::http` for
HTTPS rather than reqwest or ureq: it goes through Windows' own WinHTTP and
keeps the exe small.

For widgets, implement `kit::Service` and call `kit::run`. It keeps the
debloated promise for you: `read` is only called while the panel is open,
for widgets on it, every `every()` seconds (15 at least), and again on
`refresh`.

```rust
#![windows_subsystem = "windows"] // no console window

use kit::{Card, Ctx, Row, Service};

#[derive(Default)]
struct App {
    clicks: u32,
}

impl Service for App {
    fn every(&self) -> u64 {
        120
    }

    // What card `widget` shows now. It may go online: the panel is open.
    fn read(&mut self, widget: &str, ctx: &Ctx) -> Card {
        match widget {
            "main" => {
                let key = ctx.opt("token"); // "" when not set
                if key.is_empty() {
                    return Card::problem("Add your API key in Set up.", true);
                }
                match kit::http::get_json("https://api.example.com/today", &[("Authorization", &format!("Bearer {key}"))]) {
                    Ok(v) => Card {
                        title: "Today".into(),
                        value: v["total"].as_f64().map(|t| kit::fmt::money(t, "aud")).unwrap_or_default(),
                        rows: vec![Row::new("Click me").under("Counts up").action("count")],
                        ..Default::default()
                    },
                    Err(e) => Card::from_error(&e, "Example"),
                }
            }
            _ => Card::default(),
        }
    }

    // A row with an action was clicked; true reads its card again.
    fn click(&mut self, _widget: &str, action: &str, _ctx: &Ctx) -> bool {
        if action == "count" {
            self.clicks += 1;
            return true;
        }
        false
    }
}

fn main() {
    kit::run(App::default());
}
```

The rest of kit:

- `kit::Service`, also: `tick(&mut self, ctx) -> Vec<(String, Card)>`,
  called a few times a second whatever the panel's doing, for cards pushed
  as things happen; `options_changed(&mut self, ctx)` to forget what was
  read with old options; `job_stop(&mut self, id, ctx)` and
  `job_open(&mut self, id, ctx)` for a job's × and its row.
- `kit::Ctx`: `opt(key) -> &str` (trimmed, "" when not set), `on(widget) ->
  bool` (it's on the panel), `open` (the panel's open), `opts`, `placed`.
- `kit::Card { title, badge, value, delta, tone, sub, spark: Vec<f32>, rows:
  Vec<Row>, empty, error, setup: bool, link, updated: u64 }` (Strings unless
  shown), plus `Card::problem(text, setup)` and `Card::from_error(&http_error,
  "Service name")`.
- `kit::Row::new(text)` then `.under(sub)`, `.value(v)`, `.tone("good")`,
  `.icon("E8C7")`, `.url("https://...")`, `.action("name")`.
- `kit::Job::new("Backing up Photos")` then `.progress(0.42)`, `.note("3 min
  left")`, `.icon("E896")`, `.stoppable()`, `.url("https://...")`, `.opens()`;
  `kit::job(id, &job)` shows it or how it is now, `kit::job_end(id)` takes it
  away. `kit::Jobs::default()` then `.show(vec![(id, job)])` keeps the rows
  the same as a list, sending only what changed.
- `kit::send(widget, &card)`, `kit::popup(kind, text)`, `kit::log(text)`,
  `kit::say(raw_line)`.
- `kit::notify(&Note { id, app, title, text, icon, reply, actions, silent,
  urgent })` (Strings, `actions: Vec<String>`, two bools; `..Default::default()`
  for the rest) and `kit::unnotify(id)`. What's done with it is `Said::Noted(id,
  Did)`, `Did` being `Open`, `Dismiss`, `Reply(text)` or `Action(button)`, from
  `kit::listen()` (not passed on by `run`).
- `kit::listen() -> Receiver<Said>` for packages that don't use `run`: `Said`
  is `Option(key, value)`, `Widgets(Vec<String>)`, `Panel(open)`,
  `Refresh(Option<widget>)`, `Click(widget, action)`, `JobStop(id)`,
  `JobOpen(id)`, `Foreground(pid,
  exe_path)` or `Quit`. A closed stdin arrives as `Quit`. For example:
  `for said in kit::listen() { match said { kit::Said::Quit => break, _ => {} } }`
- `kit::http`: `get_json(url, headers)`, `post_json(url, headers, body)`,
  `request(method, url, headers, body) -> Result<Vec<u8>, Error>`, `escape(s)`
  for query strings. HTTPS only. `Error` is `Offline`, `Status(code, body)`
  or `Bad(why)`.
- `kit::seal`: `store(name, text)`, `load(name)`, `forget(name)`: small
  secrets encrypted to the Windows account (removed with the package).
  Options of kind `secret` are already kept this way; use seal for tokens
  the package gets by itself, such as OAuth refresh tokens.
- `kit::fmt`: `money(v, "aud")` ("A$1,234.56"), `price(v, code)`,
  `grouped(v, places)`, `short(v)` ("12.3k"), `change(pct)` ("+2.4%"),
  `tone(v)` ("good"/"bad"), `ago(unix_secs)` ("5m"), `thin(&values, n)`.
- `kit::time`: `now()`, `today_start()`, `local_hour(t)`, `clock(t)`
  ("14:05"), `iso(t)`, `parse_iso(s)`.

A package that opens windows must be built with
`#![windows_subsystem = "windows"]`, and it can't use stdout for anything
but Cascade's lines either way.

## Building, testing, installing

With cascade-pkg (cascade-pkg.exe on Cascade's releases, or `cargo install
--git https://github.com/CornyBirdy/Cascade --branch beta cascade-pkg`):

```
cascade-pkg new my-package --kind widget   (or background, or window)
cascade-pkg check     checks package.json the way Install does
cascade-pkg dev       runs it against a pretend Cascade in the terminal
cascade-pkg link      loads the folder into Cascade; it restarts after each cargo build
cascade-pkg pack      builds a release and writes dist\my-package.zip
```

To install the zip: Cascade's Settings > Cascade > Features > Add your own > From a file…
To publish: push a tag `v0.1.0` (matching package.json's version) to a
GitHub repo whose release has the zip attached; anyone can then paste
`owner/repo` into the box there, and Update finds new versions.

Without cascade-pkg: `cargo build --release`, then zip `package.json` and
`target\release\my-package.exe` together at the top of the zip.

## Checklist before you hand it over

- package.json follows every rule above, and its widget ids match what the
  code sends.
- Nothing but Cascade's lines goes to stdout.
- The package quits on `quit` and when stdin closes.
- Network reads happen only for widgets on an open panel.
- Errors show on the card (`Card::problem` / `from_error`), never a panic.
- Secrets are options of kind `secret` (or `kit::seal`), never in plain files.
