# Making a Cascade package

To get started quickly (templates, a pretend Cascade to test against, zipping
and Developer mode), read the SDK guide, [sdk.md](sdk.md). This page is the
reference.

A package is an optional part of Cascade with its own program. Cascade finds it
by its folder, shows it in Settings > Cascade > Features, Start's Tools and
Files' sidebar, and starts it only while it's on. A package that's off is as
good as uninstalled: nothing of it runs, Start doesn't list or find it, and
only the Features page turns it back on. Nothing about a package is written
into Cascade's code: a new package is a `package.json` and an exe, zipped.

## The folder

Installed packages live in `%APPDATA%\Cascade\packages\<id>\`:

```
%APPDATA%\Cascade\packages\hello\
  package.json
  hello.exe
  (anything else it needs)
```

Cascade never writes into a package's folder. Keep your own settings there or
in `%APPDATA%\Cascade\<id>.json`. Which packages are off is kept in
`packages\state.json`.

## package.json

Only `id`, `name`, `version` and `entry` are needed. Copy this and delete what
you don't use:

```json
{
  "id": "hello",
  "name": "Hello",
  "version": "1.0.0",
  "publisher": "Your name",
  "description": "One line on what it does.",
  "icon": "E8BD",
  "tag": "Productivity",
  "min_cascade": 0,
  "entry": "hello.exe",
  "start": [{ "name": "Hello", "icon": "E8BD", "args": ["--window"] }],
  "files": [{ "name": "Hello files", "icon": "E8B7", "path": "%USERPROFILE%\\Documents\\Hello" }],
  "settings": ["--settings"],
  "host": { "args": ["--cascade-host"], "events": ["foreground"] },
  "source": { "github": "you/hello", "asset": "hello.zip" }
}
```

| Field | What it does |
| --- | --- |
| `id` | Folder name and key: lower-case letters, digits and `-` |
| `name`, `version`, `publisher`, `description` | What the Features page shows. Version like `1.2.3`, compared with release tags for updates |
| `icon` | A Segoe Fluent Icons glyph, as hex (`E714`) |
| `tag` | What it's filed under on the Features page, one of `Windows`, `Taskbar & Start`, `Notch`, `Productivity`, `Sound & devices`, `Gaming`, `Phone & chat`, `Developer` or `Money`. Without one of these it's under Other |
| `min_cascade` | The lowest Cascade build it needs (0 = any) |
| `entry` | Your exe, relative to the folder. It can't point outside it |
| `role` | A slot of Cascade's it takes over (only `clips` for now, see below). Leave it out otherwise |
| `start` | Cards in Start's Tools (Packages group) and Start search; each starts `entry` with its `args` |
| `files` | Folders in Files' sidebar (`%VAR%` allowed) |
| `settings` | Arguments that open your own settings (the Settings button on the Features page) |
| `host` | Run in the background while on, talking to Cascade (see below) |
| `widgets` | Cards it adds to the widgets panel (see "Widgets" below). Needs `host` |
| `options` | Settings Cascade asks for and keeps for it, such as a sign-in key (see "Options" below) |
| `source` | Where Update looks: a GitHub repo's latest release and the zip asset in it |

Cascade starts your exe with `CASCADE_PACKAGE=<id>` and
`CASCADE_PACKAGE_DIR=<its folder>` set, in that folder. Find your own files
through those, not the exe's own path: in Developer mode the exe that runs is
a copy (see [sdk.md](sdk.md)).

## Talking to Cascade (host packages)

With `host`, Cascade starts `<entry> <host.args>` when it starts or when the
package is turned on, and stops it when it's turned off, updated or removed.
It's plain text lines over stdin and stdout. Lines either side doesn't know
are ignored.

| Direction | Line | Meaning |
| --- | --- | --- |
| You to Cascade | `popup <kind>\t<text>[\t<file>]` | A notch pop-up. `kind`: `info`, `done`, `recording` or `problem`. A `done` pop-up with a file opens it when clicked; any other click starts your first `start` entry, or for `problem` opens the Features page. `info` and `recording` wait for Quiet hours to end |
| You to Cascade | `job <id>\t<json>` / `job-end <id>` | A long job of yours as a row in the open notch, and that it's over (see "Jobs in the notch") |
| You to Cascade | `log <text>` | A line in `%APPDATA%\Cascade\cascade.log` |
| Cascade to you | `foreground <pid>\t<exe path>` | A window came to the front (only with `"events": ["foreground"]`) |
| You to Cascade | `card <widget>\t<json>` | What one of your widgets shows now (see "Widgets") |
| Cascade to you | `option <key>\t<value>` | One of your options, sent when you start and whenever it changes (secrets decrypted) |
| Cascade to you | `widgets <a>,<b>` | Which of your widgets are on the panel now (empty: none) |
| Cascade to you | `panel open` / `panel closed` | The widgets panel opened or closed |
| Cascade to you | `refresh [<widget>]` | Read again now (the refresh button, or new options) |
| Cascade to you | `click <widget>\t<action>` | A row with an `action` was clicked |
| Cascade to you | `job-stop <id>` / `job-open <id>` | The × on one of your jobs was pressed, or its row was clicked |
| You to Cascade | `notify <json>`, `unnotify <id>` | A notification of yours, and taking it back (see "Notifications") |
| Cascade to you | `noted <id>\t<what>` | What was done with one of them |
| Cascade to you | `off` | You're being turned off or removed, not just stopped for an update or because Cascade is closing: take out anything you set up in Windows. `quit` comes straight after |
| Cascade to you | `quit` | Stop. After 5 seconds you're ended |

When you're off, you're not running: no process, thread, timer or hotkey.
And if you set something up in Windows (a file type, a shell extension), set
it up when you start and take it out on `off`, so off is as good as
uninstalled there too. OpenOSV Extras does (`packages/openosv-extras/src/shell.rs`).

### Jobs in the notch

Something that takes a while (a download, a backup, a print) can be a row in
the open notch, beside Cascade's own background jobs: there when you look,
never popping up by itself. Any host package can do it; there's nothing to
ask for in the manifest.

```
job 620\t{"title":"Downloading Portal 2","progress":0.42,"note":"42% · 35 MB/s","stop":true}
job-end 620
```

Send `job` again whenever it moves on (once a second is plenty), with the
same id: any text up to 64 characters. Its row stays until `job-end` or
until your package stops running, so end it however it ends, failed or
stopped too. Say how it went with a `popup`, if it's worth one.

| Field | Meaning |
| --- | --- |
| `title` | What it's doing: "Downloading Portal 2". The only one it needs |
| `progress` | 0 to 1, for the bar. Leave it out when you can't tell |
| `note` | Short, at the right (40 characters at most). Left out: the percentage |
| `icon` | A Segoe Fluent Icons glyph, as hex. Left out: your package's |
| `stop` | `true` gives the row a ×. Pressed, you hear `job-stop <id>`: stop, then send `job-end <id>` (the row says "Stopping…" until you do) |
| `url` | An https page a click opens |
| `open` | `true`: a click sends you `job-open <id>` instead |

The notch shows three jobs at a time and counts the rest; one package can
have eight. In Rust it's `kit::job(id, &Job::new("…").progress(0.42))` and
`kit::job_end(id)`, or `kit::Jobs` to hand over the whole list each time and
send only what changed.

### Sharing: Cascade somewhere else

A package that shows Cascade somewhere else (Desk dashboard shows it on a
phone beside the PC) can ask for more in `host.events`. Each event lets it
hear some lines and send others; Cascade ignores the rest. Settings >
Packages says on each card what its package can see.

| Event | Cascade to you | You to Cascade |
| --- | --- | --- |
| `power` | `power <what>`: `sleep`, `wake`, `shutdown`, `lock`, `unlock`, `display-off`, `display-on` | `power done` once you've acted on `sleep` or `shutdown` (Cascade waits up to 2 seconds for it, then Windows goes on) |
| `media` | `media <json>` on each change (`{}`: nothing playing), and before it `art <key>\t<w>\t<h>\t<base64>` once per album art (straight RGBA) | `media play-pause`, `next`, `previous`, `source` |
| `stats` | `stats <json>` each second, only while you're `showing` | `showing on` / `showing off` |
| `weather` | `weather <json>`, each new reading (every 30 minutes) | |
| `cards` | `cards-list <json>` (other packages' widgets, at the start and when packages change), `card-of <pkg>.<widget>\t<json>` (a card you watch, now and on each change) | `watch <pkg>.<widget>,…`, `press <pkg>.<widget>\t<action>` (a row's action on a watched card, as if clicked in the panel; only actions that card offers), `showing on` / `showing off` |
| `controls` | `mic muted` / `mic on`, after each `do mic` or `do mic-state` | `do clip`, `do shot`, `do record`, `do mark` (as if the game clips keys were pressed: save a clip, a screenshot, start or stop a recording, a bookmark), `do mic` (mute or unmute the default microphone, with a note in the notch), `do mic-state` |

`showing` is the debloated promise again: while you say your own screen is
on show, Cascade reads stats each second and tells the packages whose cards
you watch that their widgets are on an open panel, so they read them. Say
`showing off` when nobody can see it (Desk dashboard does when its page
goes hidden, the phone's screen off) and it all stops.

Cascade's own widgets panel cards can be watched the same way, under the
name `cascade`: `cascade.notifications`, `cascade.phone`, `cascade.calendar`,
`cascade.focus`, `cascade.timer`, `cascade.clocks`, `cascade.storage`,
`cascade.recycle`, `cascade.files` and `cascade.clipboard`. They come as
`card-of` lines like any card, made only while you're `showing` and watch
them, and their rows' actions (`toggle`, `start:5`, `open:<id>`, `empty`…)
go back with `press`, doing what the same click in the panel does. What's
playing, the weather and stats come as their own lines instead.

The JSON, field by field:

```json
media:   { "title": "Midnight City", "artist": "M83", "playing": true, "position": 83.2, "duration": 243.0,
           "source": "Spotify.exe", "phone": false, "sources": 1, "art": "9f3c…" }
stats:   { "cpu": 21.5, "ram": 46.2, "ram_used": 14.8, "ram_total": 32.0, "gpu": 12.0, "disk": 3.0,
           "down": 1200000, "up": 80000,
           "gpus": [{ "name": "RTX 5070 Ti", "load": 40.0, "temp": 61.0, "mem_used": 6.2, "mem_total": 16.0, "power": 180.0, "fan": 40 }] }
weather: { "temp": 27.4, "high": 31, "low": 19, "code": 2, "describe": "Partly cloudy", "day": true, "place": "Melbourne",
           "unit": "C", "days": [{ "weekday": 4, "high": 31, "low": 19, "code": 2 }] }
cards-list: [{ "id": "discord.voice", "name": "Discord call", "icon": "E8BD", "description": "…", "package": "Discord" }]
```

`code` is Open-Meteo's weather code; `weekday` 0 is Monday. cascade-kit
reads all of these (`Said::Power`, `Said::Media`, `Said::Art`, …) and has
`kit::showing`, `kit::watch`, `kit::press`, `kit::media` and
`kit::power_done`.

### Notifications

`notify <json>` puts a notification in the notch and in the widgets panel's
Notifications list, where it stays until it's dismissed or you take it back
with `unnotify <id>`:

```json
{ "id": "42", "app": "WhatsApp", "title": "Sam", "text": "On my way",
  "icon": "C:\\Users\\you\\AppData\\Roaming\\Cascade\\hello\\whatsapp.png",
  "reply": "Reply to Sam", "actions": ["Mark as read"], "silent": false, "urgent": false }
```

Only `id` and a `title` or `text` are needed. Sent again with the same `id`,
it takes the old one's place. `icon` is the full path of a PNG on the PC.
`reply` gives it a Reply button and is what the empty box says; `actions` are
up to three more buttons; Dismiss is always there. `silent` lists it without
popping up. In Quiet hours it waits, as Windows' do, unless it's `urgent`
(which also keeps it up for 20 seconds): keep that for something the person
is waiting for this moment, like a pairing code.

What's done with it comes back as `noted <id>\t<what>`: `open` (it was
clicked), `dismiss` (it's gone from Cascade already), `reply\t<text>` or
`action\t<the button's text>`. After a reply or a button it stays in the list
until you send `unnotify`. When your package stops, its notifications go.

For something that just happened and needs no answer, use `popup` instead. In
cascade-kit: `kit::notify(&Note { .. })`, `kit::unnotify(id)` and
`Said::Noted(id, Did)` from `kit::listen()`.

### A minimal host package

```rust
// hello.exe: says hello in the notch when it starts, and whenever Notepad comes to the front.
use std::io::{BufRead, Write};

fn main() {
    let mut out = std::io::stdout();
    writeln!(out, "popup info\tHello from a package").ok();
    out.flush().ok();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        if line == "quit" {
            break;
        }
        if let Some(rest) = line.strip_prefix("foreground ") {
            if rest.to_lowercase().ends_with("notepad.exe") {
                writeln!(out, "popup info\tNotepad's in front").ok();
                out.flush().ok();
            }
        }
    }
}
```

With this `package.json`:

```json
{
  "id": "hello",
  "name": "Hello",
  "version": "1.0.0",
  "entry": "hello.exe",
  "host": { "args": [], "events": ["foreground"] }
}
```

Build it as a Windows-subsystem exe (`#![windows_subsystem = "windows"]`) if
it opens windows, so no console flashes.

## Widgets

A host package can add cards to the widgets panel. List them in `widgets`:

```json
"widgets": [
  { "id": "prs", "name": "Pull requests", "icon": "E943", "description": "Reviews asked of you",
    "min": [2, 1], "max": [4, 6], "start": false }
]
```

`min` and `max` are the smallest and biggest the card can be made (cells
across, down; at most 4 by 9). They show up in the panel's **Add widget** and
in the widget bank on Settings > Personalisation > Widgets (saved as `<package>.<widget>`). With `"start": true`
the card can show in Start too, under the left column (Sticky notes' list does).

A card is JSON, every field optional:

```json
{ "title": "Stripe sales", "badge": "3", "value": "A$1,240.00", "delta": "+12%", "tone": "good",
  "sub": "8 payments today", "spark": [3, 5, 2, 8], "link": "https://dashboard.stripe.com",
  "rows": [{ "text": "Jo Smith", "sub": "Paid · 5m", "value": "A$40.00", "tone": "good",
             "icon": "E8C7", "url": "https://…", "action": "" }],
  "empty": "No payments yet", "error": "", "setup": false, "updated": 1766540000 }
```

`tone` is `good`, `bad` or `warn`. A row opens its `url` (https only) or, with
an `action`, Cascade sends you `click <widget>\t<action>`. `error` shows a
problem, and with `setup: true` a **Set up** button that opens your options.
Twelve rows at most.

**The debloated promise:** packages that go online should only do so while
the panel is open (`panel open`), and only for the widgets on it. Cascade's
own packages use `packages/kit` (cascade-kit, the SDK's Rust library), which does this for you: implement
`kit::Service` (`read` a widget's card; `tick` for one that pushes cards as
things happen, like Discord or Sticky notes) and call `kit::run`.

## Options

```json
"options": [
  { "key": "token", "label": "Personal access token", "description": "…",
    "kind": "secret", "link": "https://github.com/settings/tokens/new" },
  { "key": "currency", "label": "Prices in", "kind": "choice",
    "choices": [["aud", "AUD"], ["usd", "USD"]], "default": "aud" }
]
```

`kind` is `text`, `secret`, `toggle` (`true`/`false`) or `choice`. Cascade
draws the settings window from them (the **Set up** / **Settings** button on
the Features page, or `cascade.exe --package-setup <id>`) unless you have your
own `settings`. Values are kept in `packages\.options\<id>.json`; secrets are
encrypted to the Windows account (DPAPI) and only decrypted to send them to
you. A package that's installed with a secret not set yet opens its settings
straight away. Removing the package deletes its options, and anything it kept
with `kit::seal` (`packages\.secrets\<id>.*`).

## Cascade's own packages

`packages/` in this repo is a cargo workspace of its own (`packages/Cargo.toml`):
`kit` (cascade-kit: talking to Cascade, cards, WinHTTP, DPAPI, numbers),
`manifest` (cascade-manifest: package.json and the checks Install makes,
used by cascade.exe too), `sdk` (cascade-pkg, the SDK's tool) and one crate
per package, the folder named after the package's id. CI builds each into
`<id>.zip` (its exe and `package.json`) on the same release as `cascade.exe`,
and `src/packages/catalog.rs` lists their manifests, so Settings > Features
lists them (**Not installed** shows only those) and installs them from the release
that matches the Cascade running. To add one: make the crate, add it to the
workspace's `members` and its `package.json` to `catalog.rs`'s `LIST`.

| Package | Cards | Signs in with |
| --- | --- | --- |
| GitHub | Pull requests, notifications | A personal access token |
| Linear | My issues | A personal API key |
| Stripe | Sales (with the week), balance, latest payments | A restricted key (read Charges and Balance) |
| Shopify | Sales (with the week), latest orders | A Dev Dashboard app's client ID and secret, or an older `shpat_` token |
| Crypto prices | Prices, one coin's week | Nothing (CoinGecko's free API) |
| Stocks | Watchlist, one symbol's day | Nothing (Yahoo Finance's public charts) |
| Claude Code usage | Today by model, the 5-hour window | Nothing (reads Claude Code's own logs on the PC, offline) |
| Sticky notes | Notes list (also in Start), latest note | Nothing (offline; notes in `%APPDATA%\Cascade\sticky-notes`) |
| Discord | Call (mute, deafen, who's in it and talking), friends online | Your own Discord application (RPC over the local pipe) |
| Steam | Friends playing, recent games (also in Start, with Play), downloads, wishlist sales | A Web API key for friends and recent games; downloads (also a row in the open notch) are read offline from each library's `appmanifest_*.acf`, the wishlist and prices need nothing |
| Desk dashboard | The phone's screen (on, off, open the dashboard, edit it) | Nothing (an Android phone on USB or Wi-Fi with USB debugging on; adb comes from Google the first time) |
| Macros | Steps done one after another (keys, text, waits, apps, websites, commands, media, volume, Cascade's clip keys), from a hotkey, a panel card or the Desk dashboard's deck | Nothing: macros are made in its editor (Start > Edit macros) |
| 3D printer | A Bambu Lab printer: what's printing, how far along, time left, temperatures (also in the notch, and with its camera on the Desk dashboard) | The printer's IP address, serial number and LAN access code |
| OpenOSV Extras | None: a viewer for DJI Osmo 360 clips, their pictures in Files and File Explorer, 360 exports in the open notch | Nothing (offline). Exports and a few clips need OpenOSV and FFmpeg |
| Phone alerts | The phone (battery, its notifications) | Nothing (the free KDE Connect app on an Android phone, on the same network) |

Phone alerts speaks KDE Connect's own protocol (version 8), written from the
protocol and with none of KDE Connect's code, so the phone needs only the KDE
Connect app and the PC only the package. It finds the phone with Windows' own
mDNS search (`_kdeconnect._udp`) and always makes the connection itself, so
Windows' firewall has nothing to ask. Everything after the first hello is
encrypted (TLS), and once paired the phone's certificate is pinned: another
device can't pass itself off as it. The PC's certificate and the paired phones
are kept with `kit::seal`, the apps' icons in
`%APPDATA%\Cascade\phone-alerts\icons`. It uses only the notification and
battery parts of KDE Connect and says so when connecting, so the phone doesn't
offer it anything else. Android hides sign-in codes from apps like KDE Connect
since version 15, so those may come without the code.

OpenOSV Extras is `openosv-extras.exe`, the viewer: a WebView2 window that
stitches both lenses of an .osv live, with its files served on localhost to
its own page only. `--host` is what Cascade runs. It adds the viewer to
"Open with" and the clips' covers as thumbnails for the signed-in user, keeps
what each registry value was in
`%APPDATA%\Cascade\openosv-extras\windows-before.json`, and puts it back on
`off`. The covers come from a shell extension, `thumb/`, which Windows and
Cascade load: a copy of it in `%LOCALAPPDATA%\OpenOSV` is what's registered,
so the package's folder is never in use when it's updated. It's built with
`cargo build --profile dll`, where a panic is caught rather than ending the
program it's in. It doesn't open 360 photos: Cascade's own Photos does.

Desk dashboard serves a page at `http://localhost:8777` (127.0.0.1 only)
and passes it to the phone with `adb reverse` (over USB or Wi-Fi); the
phone opens it in its browser. It talks to adb's server in its own protocol
(no adb.exe per command), turns the phone's screen on and off with `power`
lines (`input keyevent 224` / `223`, `svc power stayon true` so it doesn't
time out while on any charger), and its layout (tiles: clock, now playing, PC stats, CPU, GPU,
memory, network, weather, 3D printer, button deck, Cascade's own panel cards, other packages'
cards, each with a few settings of its own in `opts`) is changed in Settings >
Personalisation > Widgets, on the phone by holding a tile, or at
`http://localhost:8777/?edit`, and kept in
`%APPDATA%\Cascade\desk-dashboard\layout.json`. The CPU's temperature
comes from LibreHardwareMonitor's web server when that's turned on, as
Windows gives it to no program.

With **Connect over Wi-Fi** on, a phone plugged in is set up for Wi-Fi
(`adb tcpip 5555`, its `wlan0` address kept in `wifi.json`) and connected
to there too, so it can be unplugged; that lasts until the phone restarts.
Without USB it pairs with Wireless debugging (Android 11 and later): the
code typed in its settings goes to `adb pair`, the phone's address coming
from mDNS (`adb mdns services`). With no phone, it looks every 10 seconds:
the kept address, then mDNS (`_adb._tcp` named for its serial, or
`_adb-tls-connect._tcp`). adb.exe runs only for these; moving between USB
and Wi-Fi doesn't open the page again.

**3D printer** (`bambu-printer`) reads a Bambu Lab printer (a P2S, say) on
the same network, the way Bambu Studio does in LAN mode: MQTT over TLS on
port 8883, user `bblp` and the printer's access code,
`device/<serial>/report` merged report by report after a `pushall`. While
something prints it's a row in the open notch too (see "Jobs in the
notch"), so one quiet connection to the printer stays up while it's set up.
With **Prints in the notch** off it's connected only while its card is on
an open panel or a Desk dashboard printer tile can be seen. Its camera is
RTSP over TLS on port 322 (LAN Only Liveview on); FFmpeg turns it into
pictures, only while something watches. It serves `/status` (JSON) and
`/cam` (`multipart/x-mixed-replace`) on 127.0.0.1, at the port and with
the key in `%APPDATA%\Cascade\bambu-printer\link.json` (`?k=<key>` on
each ask). The Desk dashboard's printer tile asks for `/status` every 2
seconds while it can be seen, and passes `/cam` on at its own
`/printer/cam`.

The **button deck** has up to 12 keys. Its `opts` say what each does
(`b1` to `b12`), what with (`p1`…: an app, file or folder, a website, a
shortcut such as `Ctrl+Shift+M`, a layout's name), a game's key (`g1`…),
a name of its own (`l1`…), an icon (`i1`…, one of `DECK_ICONS` in
dash.html) and a colour (`c1`…, one of `DECK_COLOURS`). The page only posts `{"do": "key", "tile":
<place among the tiles showing>, "n": <key>}`: what's done is read from
the saved layout (`deck.rs`). Save a clip, screenshot, record, bookmark
and mute the mic go to Cascade with the `controls` event; play/pause, next
and previous are media keys; volume and shortcuts are key presses; a game
is one of the Steam or Epic games found on the PC, started by its own
launcher; a website must be http or https; a command (`17`) is run by
`cmd /c` with no window, in the user's folder. Cascade says `clips on` or
`clips off` to packages with `controls`; the deck hides its clip, record
and bookmark keys while it's off. The package writes the games it finds
to `games.json` beside the layout (`[{"key", "name"}]`), so Cascade's
Settings can offer them for a deck key too: every key can be set there,
as on the phone.

**Macros** (`macros`) keeps its macros in
`%APPDATA%\Cascade\macros\macros.json` (`{"macros": [{"name", "hotkey",
"steps": [{"do": "keys|text|wait|open|web|command|media|volume|cascade", ...}]}]}`,
see `steps.rs`) and serves its editor on 127.0.0.1, at the port and with
the key in `link.json` beside it. Every ask needs `?k=<key>` and a `Host`
of that port on 127.0.0.1 or localhost: `GET /` (the editor), `GET /list`,
`POST /save` and `POST /run` (`{"name": ...}`). The deck's "Run a macro"
key (`18`, the macro's name in `p<n>`) asks `/run`. Hotkeys are Windows'
own (RegisterHotKey, with Ctrl, Alt or Win, or F13 to F24 alone); one
another app has is said on the card and in the editor. A macro started by
its hotkey waits for Ctrl, Shift, Alt and Win to be let go first.

A tile can be put in a cell of its own: `"at": [column, row]`, counted
from 0 across every page. Those are placed first and the rest fill the
cells left, in order (CSS grid's own rule; Settings' picture packs them
the same way, `widgetboard::dash_pack`). One that doesn't fit across the
screen, or covers one placed before it, flows with the rest.

A host package starts in its own folder. One that starts a program which
keeps running (adb's server, say) should move to another folder first
(`set_current_dir`), or that program holds the folder; Cascade's update
then moves the files one by one instead of the whole folder.

`layout.json` can hold named layouts besides the main tiles:
`"layouts": [{"name": "Gaming", "tiles": [...]}]`, and `"using": "Gaming"`
says which shows (missing, or `"main"`, is the main tiles; `main` is kept
for those). Editing, on the phone or in Settings, changes the one showing.
Cascade's routines switch it: `POST /do` on the dashboard's port (written
to `%APPDATA%\Cascade\desk-dashboard\port`) with the `X-Desk-Dash: 1`
header and `{"do": "use", "layout": "Gaming"}`. `desk-dashboard.exe
--layout Gaming` does the same. A name it doesn't have is ignored.

Discord's friends card needs the `relationships.read` scope, which Discord
may only grant to apps it has approved; the call card works for an app's
owner and its testers.

Steam's friends card needs the friends list public (Steam answers 401
otherwise) and shows a friend's game only when their game details are
public. The wishlist comes from `IWishlistService/GetWishlist` and its
prices from `IStoreBrowseService/GetItems` in the chosen store region.

## Packaging and installing

`cascade-pkg pack` does all of this and checks the zip (see [sdk.md](sdk.md)).
By hand:

1. Zip `package.json` and your files, either at the top of the zip or in one
   folder inside it.
2. Install it: Settings > Cascade > Features > Add your own > **From a file…**, or attach the zip to a
   GitHub release and paste `owner/repo` (or the zip's link) into the box at
   the top, then **Install**.
3. For updates, add `source` and publish each version as a release whose tag
   is the version (`v1.1.0`). The Features page shows **Update** when the
   latest tag is newer than the installed `version`.

The zip is unpacked with Windows' tar.exe into `packages\.incoming`, checked
(the JSON reads, the id is valid, the entry is inside and there,
`min_cascade` fits: `cascade_manifest::check_folder`, which `cascade-pkg
check` and `pack` run too), then swapped in for the old copy, which is
stopped first.

## Developer mode

Settings > Cascade > Features > Add your own has a Developer mode
switch; while it's on, **Load a folder…** runs a package straight from the
folder it's made in (`cascade-pkg link` does the same). The links are kept in
`packages\state.json` as `dev` (`{ "dir": "...", "target": "..." }`, where
`target` is a cargo target folder outside the package's own) and only count
while `dev_mode` is true. A loaded package stands in for an installed one
with the same id, runs from a copy of its newest build in
`packages\.dev\<id>\`, and is restarted when it's rebuilt (`msg::PACKAGES`
with wParam 3: lParam is its place in `packages::all()` plus one, or 0 for
all). Unload forgets the link; Cascade never deletes a loaded folder.

## Roles

A role package takes over a job Cascade already drives, keeping Cascade's
side of it (the hotkeys, the notch, watching the window in front). It must
answer the same command lines cascade.exe answers for that role. The roles
are listed in `src/packages/mod.rs` (`ROLES`), each with the setting that
turns it on.

| Role | Switch | Command lines |
| --- | --- | --- |
| `clips` | `clips` | `--capture <pid> <hwnd> <name>` (lines on stdout: `started <codec> <w>x<h> <fps>`, `saved <secs> <path>`, `recording`, `recorded <secs> <path>`, `marked`, `error <text>`; stdin: `clip`, `record`, `mark`, `app <name>`, `quit`); `--clips [file]` for the gallery |

Clips ships inside cascade.exe as a *bundled* package: its manifest is
`packages/clips/package.json` in this repo. An installed package with
`"role": "clips"` that's usable takes over from it; remove it and the bundled
copy is used again.

A package's switch and its features are separate. The role's switch is the
package itself (off: as good as uninstalled, managed only on Settings >
Cascade > Features); what it does inside is turned on and off by its own
settings. For Clips, `clips_capture` is clipping: off, nothing records, but
Clips, the clips already saved and the screenshot key stay. A new package's
features get settings of their own the same way, never its role switch.

## Adding a bundled package to Cascade

Most packages never need this. To ship one inside cascade.exe: add its
manifest under `packages/<id>/package.json` (with `"entry": "cascade.exe"`),
list it in `BUNDLED` in `src/packages/mod.rs`, and make cascade.exe answer its
arguments in `src/main.rs`.
