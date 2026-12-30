# The Cascade package SDK

Make your own Cascade packages: cards for the widgets panel, programs that
run beside Cascade, and things to start from Start. This page covers getting
started. [packages.md](packages.md) is the full reference for `package.json`,
the lines a package and Cascade send each other, and card JSON.

The SDK has four parts:

| Part | What it is | Where |
| --- | --- | --- |
| **cascade-pkg** | A tool that starts, checks, tests, zips and loads packages | `cascade-pkg.exe` on each Cascade release, or `packages/sdk` |
| **cascade-kit** | A Rust library: talking to Cascade, cards, HTTPS, secrets, numbers | `packages/kit` (used as a git dependency) |
| **The AI prompt** | Everything an AI chat needs to write a package for you | [sdk-prompt.md](sdk-prompt.md), or **Copy AI prompt** in Cascade |
| **Developer mode** | Cascade runs a package straight from the folder you're making it in | Settings > Cascade > Features > Add your own |

Packages talk to Cascade in plain text lines over stdin and stdout, so any
language that makes a Windows exe works. cascade-kit is just the quickest
way, and the templates use it.

## In Cascade

**Settings > Cascade > Features > Add your own** installs a package from a link
or a zip, and under **Make your own packages** has:

- **Copy AI prompt**: copies [sdk-prompt.md](sdk-prompt.md). Paste it into
  any AI chat (Claude, ChatGPT and so on) and say what the package should
  do. It asks what you want, writes every file, and says how to build it.
- **Guide**: this page.
- **Developer mode**: a switch. While it's on, **Load a folder…** appears:
  pick a package's folder and Cascade runs it from there, with no zip and no
  install. Its row on the Features page says **Developer copy** under
  **Details**, with **Reload** and **Unload** in place of Remove. Unload only forgets the link:
  your folder is never touched. Turning Developer mode off stops every
  loaded package without forgetting them.

Cascade runs a loaded package from a copy of its newest build (its entry in
the folder, or the newest of `target\debug` and `target\release`), so
`cargo build` never finds the exe in use. While a loaded package runs in
the background, Cascade notices each new build and restarts it, with a
"reloaded" pop-up in the notch.

## Get cascade-pkg

- Download `cascade-pkg.exe` from the same release as your Cascade build
  (https://github.com/CornyBirdy/Cascade/releases) and put it somewhere on
  your `PATH`, or
- build it: `cargo install --git https://github.com/CornyBirdy/Cascade --branch beta cascade-pkg`

You'll want Rust (https://rustup.rs) for the templates.

## Make one

```
cascade-pkg new my-widget            a card in the widgets panel
cascade-pkg new my-helper --kind background
cascade-pkg new my-app --kind window
```

Each makes a folder with:

| File | What it is |
| --- | --- |
| `package.json` | What the package is (the reference: [packages.md](packages.md)) |
| `Cargo.toml`, `src/main.rs` | A working example to change |
| `.gitignore` | Leaves out `target`, `dist` and your test options |
| `.github/workflows/release.yml` | Builds and attaches the zip to a GitHub release when you push a tag like `v0.1.0` |
| `README.md` | These commands, for the package's own repo |
| `AGENTS.md` | The AI prompt, so an AI coding tool opened in the folder knows how packages work |

Add `--name "My widget"` for a name other than the id's, and `--repo
owner/name` for the GitHub repo that updates come from.

The widget template in full:

```rust
#![windows_subsystem = "windows"]

use kit::{Card, Ctx, Row, Service};

#[derive(Default)]
struct App {
    clicks: u32,
}

impl Service for App {
    fn every(&self) -> u64 {
        60 // seconds between reads while the panel is open
    }

    // What the card shows now. Only called while the panel is open.
    fn read(&mut self, _widget: &str, ctx: &Ctx) -> Card {
        Card {
            title: format!("Hello, {}", ctx.opt("name")),
            value: self.clicks.to_string(),
            rows: vec![Row::new("Click me").action("count")],
            ..Default::default()
        }
    }

    // A row with an action was clicked: true reads the card again.
    fn click(&mut self, _widget: &str, action: &str, _ctx: &Ctx) -> bool {
        if action == "count" {
            self.clicks += 1;
        }
        true
    }
}

fn main() {
    kit::run(App::default());
}
```

## Try it

```
cascade-pkg dev
```

builds the package and runs it against a pretend Cascade in your terminal.
It's started the way Cascade starts it and hears what Cascade would say
first (its options, which widgets are on the panel, that the panel is open).
What it sends back is shown as it comes: cards drawn as text, pop-ups, log
lines, and any line Cascade would ignore. It warns about anything Cascade
would drop, such as a field a card doesn't have or a link that isn't https.

Then type what Cascade would do:

| Command | What Cascade does |
| --- | --- |
| `open`, `close` | The widgets panel opens or closes |
| `widgets a,b` | These widgets are on the panel |
| `refresh [widget]` | The refresh button |
| `click <widget> <action>` | A row with that action was clicked |
| `noted <id> <what> [<text>]` | Something was done with a notification: `open`, `dismiss`, `reply <text>` or `action <button>` |
| `option <key> <value>` | An option changed (kept in `.cascade-dev.json`, which git leaves out) |
| `fg <exe path>` | A window of that program came to the front |
| `off` | It's turned off or removed (`off`, then `quit`) |
| `say <line>` | Sends a line as it is |
| `r` | Stops it, builds it again and starts it |
| `q` | Quits |

Commands can be piped in too (`wait <seconds>` waits for answers), which is
how an AI coding tool can test a package by itself.

When it looks right, load it into Cascade itself:

```
cascade-pkg link
```

That builds it, turns on Developer mode and loads the folder, as **Load a
folder…** does. From then on every `cargo build` restarts it in Cascade.
`cascade-pkg reload` restarts it by hand, and `cascade-pkg unlink <id>` takes
it out again.

## Ship it

```
cascade-pkg check
cascade-pkg pack
```

`check` runs the checks Cascade's Install runs (the same code: the
`cascade-manifest` crate), and warns about things that won't work as meant:
a glyph that isn't one, a widget bigger than the panel allows, a version
Update can't compare. `pack` builds a release and writes
`dist\<id>.zip`, then unpacks it again and checks it the way Install would.

To publish, push the package to a GitHub repo, set `source` in package.json
to `{ "github": "you/repo", "asset": "<id>.zip" }`, and push a tag that
matches the version:

```
git tag v0.1.0
git push origin v0.1.0
```

The template's workflow builds the zip and attaches it to a release. Anyone
can then paste `you/repo` into the box at the top of Settings > Cascade >
Packages and press **Install**, and **Update** shows when you tag a newer
version.

## cascade-kit

In `Cargo.toml` (the templates already have it):

```toml
kit = { package = "cascade-kit", git = "https://github.com/CornyBirdy/Cascade", branch = "beta" }
```

| Item | What it does |
| --- | --- |
| `kit::run(service)` | Runs a widget package: calls your `Service` while the panel is open, for the widgets on it |
| `Service::read`, `click`, `every`, `tick`, `options_changed` | What a card shows, a clicked row, how often to read, cards pushed as things happen, new options |
| `kit::Card`, `kit::Row` | A card and its rows; `Card::problem(text, setup)`, `Card::from_error(&e, "Service")` |
| `kit::send`, `kit::popup`, `kit::log`, `kit::say` | Send a card, a notch pop-up, a log line, any line |
| `kit::job`, `kit::job_end`, `kit::Jobs` | A long job as a row in the open notch, with a stop if it has one (`Service::job_stop`, `job_open`) |
| `kit::notify`, `kit::unnotify`, `kit::Note` | A notification in the notch and the Notifications list, with buttons and a reply box; what's done with it is `Said::Noted` |
| `kit::listen()` | Cascade's lines as `Said` values, for packages that don't use `run` |
| `kit::http` | `get_json`, `post_json`, `request` over Windows' own WinHTTP (HTTPS only) |
| `kit::seal` | Small secrets encrypted to the Windows account, deleted with the package |
| `kit::fmt` | `money`, `price`, `short`, `change`, `ago` and more, written the way cards show them |
| `kit::time` | Now, today's start, local hours, clock times, ISO dates |

Cascade's own packages in `packages/` (GitHub, Stripe, Discord, Steam, Sticky
notes and the rest) all use it and are good examples.

## Other languages

Any Windows exe that reads lines on stdin and writes them on stdout can be
a package: C#, Go, C++, Python bundled with PyInstaller, and so on. Read
[packages.md](packages.md) for the lines and card JSON, keep stdout for
Cascade's lines only (debug output goes to stderr), and `cascade-pkg check`,
`dev`, `pack` and `link` all work on a folder without a `Cargo.toml`: they
use the `entry` exe in the folder as it is.
