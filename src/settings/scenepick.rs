//! The Scenes editor's menus: what to add, and what each value can be. A
//! menu waits for its answer, so `ask` leaves word and Cascade's window
//! runs `run` once the settings window's handler has returned; the scene
//! comes back with what was picked in it (`Settings::scene_picked`).

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

use super::scenes::ScPart;
use crate::capture::games::{stem, Games};
use crate::clockdata::{time_text, windows_24h, EVERY_DAY, WEEKDAYS, WEEKEND};
use crate::menu::{self, Entry, Item, Place};
use crate::scenes::model::{self, Do, Kind, Pc, Scene, When, DARK, ICONS, POWER, SETTINGS};
use crate::scenes::{act, watch};

/// The queued action (`winset::queue`) that runs these.
pub const SCENE_PICK: &str = "scene_pick";

struct Ask {
    scene: Scene,
    part: ScPart,
    at: RECT,
}

static ASKED: Mutex<Option<Ask>> = Mutex::new(None);

/// Has the menu for `part` of `scene` open under `at` (screen pixels).
pub(super) fn ask(scene: Scene, part: ScPart, at: RECT) {
    *ASKED.lock().unwrap_or_else(|e| e.into_inner()) = Some(Ask { scene, part, at });
    crate::winset::queue(SCENE_PICK);
}

/// Runs the menu asked for. `apps`: Start's apps (name, target). None if
/// nothing was picked, or it comes later (a file box).
pub fn run(owner: HWND, apps: &[(String, String)]) -> Option<Scene> {
    let Ask { mut scene, part, at } = ASKED.lock().unwrap_or_else(|e| e.into_inner()).take()?;
    let m = Menu { owner, at };
    match part {
        ScPart::Icon => {
            let list: Vec<Entry> = ICONS
                .iter()
                .enumerate()
                .map(|(i, (g, n))| entry(i + 1, n, *g, *g == scene.icon))
                .collect();
            scene.icon = ICONS.get(m.show(list).checked_sub(1)?)?.0;
        }
        ScPart::WhenAdd => {
            let w = m.new_when(&scene)?;
            let w = m.when_value(w, 0, true, &scene, None)?;
            scene.when.push(w);
        }
        ScPart::WhenChip(k, n) => {
            let w = scene.when.get(k)?.clone();
            let w = m.when_value(w, n, false, &scene, Some(k))?;
            scene.when[k] = w;
        }
        ScPart::DoAdd => {
            let d = m.new_do(&scene)?;
            let d = m.do_value(d, true, &scene, None, apps)?;
            scene.does.push(d);
        }
        ScPart::DoChip(k, _) => {
            let d = scene.does.get(k)?.clone();
            let d = m.do_value(d, false, &scene, Some(k), apps)?;
            scene.does[k] = d;
        }
        _ => return None,
    }
    Some(scene)
}

fn entry(id: usize, text: &str, icon: u32, checked: bool) -> Entry {
    Entry::Item(Item { id, text: text.into(), icon, checked, enabled: true, ..Default::default() })
}

/// What an exe calls itself, or its file's name.
fn app_name(path: &str) -> String {
    crate::icons::exe_description(path).filter(|n| !n.trim().is_empty()).unwrap_or_else(|| stem(path))
}

/// The apps with a window open: (program, name).
fn open_apps() -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for (_, pid) in watch::windows(true) {
        let Some(path) = crate::dock::process_path(pid) else { continue };
        let app = stem(&path);
        if app != "explorer" && !out.iter().any(|(a, _)| *a == app) {
            out.push((app, app_name(&path)));
        }
    }
    out.sort_by_key(|(_, n)| n.to_lowercase());
    out
}

/// Asks for a file on a thread of its own (Windows' Open box is slow to
/// load without Explorer), then has `put` add it to the scene.
fn choose(
    scene: &Scene,
    title: &'static str,
    filters: &'static [(&'static str, &'static str)],
    put: impl FnOnce(&mut Scene, PathBuf) + Send + 'static,
) {
    let mut scene = scene.clone();
    crate::shell::off_thread(move || {
        let Some(path) = crate::shell::choose_file(title, filters) else { return };
        put(&mut scene, path);
        let p = Box::into_raw(Box::new(scene));
        if !crate::msg::post(crate::msg::SCENES, crate::scenes::PICKED, p as isize) {
            drop(unsafe { Box::from_raw(p) });
        }
    });
}

const PROGRAMS: &[(&str, &str)] = &[("Programs", "*.exe")];
const PICTURES: &[(&str, &str)] =
    &[("Pictures", "*.jpg;*.jpeg;*.png;*.bmp;*.gif;*.tif;*.tiff;*.webp;*.jxr;*.heic"), ("All files", "*.*")];

/// `put` for a condition: in place of `k`, or at the end.
fn put_when(s: &mut Scene, k: Option<usize>, w: When) {
    match k.and_then(|k| s.when.get_mut(k)) {
        Some(o) => *o = w,
        None => s.when.push(w),
    }
}

fn put_do(s: &mut Scene, k: Option<usize>, d: Do) {
    match k.and_then(|k| s.does.get_mut(k)) {
        Some(o) => *o = d,
        None => s.does.push(d),
    }
}

fn app_of(path: &Path) -> (String, String) {
    let p = path.to_string_lossy();
    (stem(&p), app_name(&p))
}

struct Menu {
    owner: HWND,
    at: RECT,
}

impl Menu {
    fn show(&self, entries: Vec<Entry>) -> usize {
        menu::set_anchor(self.at);
        menu::show(self.owner, entries, Place::Cursor)
    }

    /// One of `list`, `now` ticked.
    fn one(&self, list: &[String], now: Option<usize>) -> Option<usize> {
        self.show(list.iter().enumerate().map(|(i, t)| menu::check(i + 1, t, now == Some(i))).collect()).checked_sub(1)
    }

    /// One of `groups` (heading, items): what's picked.
    fn grouped<T: Clone>(&self, groups: Vec<(&str, Vec<T>)>, look: impl Fn(&T) -> (u32, String)) -> Option<T> {
        let (mut entries, mut all) = (Vec::new(), Vec::new());
        for (head, items) in groups.into_iter().filter(|(_, i)| !i.is_empty()) {
            entries.push(Entry::Header(head.into()));
            for t in items {
                let (icon, text) = look(&t);
                all.push(t);
                entries.push(entry(all.len(), &text, icon, false));
            }
        }
        all.get(self.show(entries).checked_sub(1)?).cloned()
    }

    fn new_when(&self, s: &Scene) -> Option<When> {
        let app = String::new;
        let mut power = SYSTEM_POWER_STATUS::default();
        // 128: no battery.
        let battery = unsafe { GetSystemPowerStatus(&mut power) }.is_ok() && power.BatteryFlag & 128 == 0;
        let mut groups = vec![
            ("Time", vec![When::Hours { from: 22 * 60, to: 7 * 60, days: EVERY_DAY }]),
            (
                "Apps and games",
                vec![
                    When::Game { app: app(), name: app() },
                    When::App { app: app(), name: app() },
                    When::Front { app: app(), name: app() },
                    When::Fullscreen,
                ],
            ),
            ("You", vec![When::Mic, When::Camera, When::Playing, When::Focus, When::Event, When::Idle { mins: 10 }, When::Locked]),
            (
                "This PC",
                vec![
                    When::Plugged { on: true },
                    When::Plugged { on: false },
                    When::Battery { below: 20 },
                    When::Wifi { name: app() },
                    When::Bluetooth { name: app() },
                    When::Output { id: app(), name: app() },
                    When::Screens,
                ],
            ),
            (
                "A moment (it runs once, with nothing to put back)",
                vec![When::At { at: 8 * 60, days: EVERY_DAY }, When::Unlock, When::Start],
            ),
        ];
        for (_, g) in &mut groups {
            g.retain(|w| {
                let there = match w {
                    When::Plugged { .. } | When::Battery { .. } => battery,
                    When::Wifi { .. } => crate::winset::net::radio(crate::winset::net::RadioKind::WiFi).is_some(),
                    _ => true,
                };
                // Ones without a value are only worth having once.
                there && !(w.chips(false).is_empty() && s.when.contains(w))
            });
        }
        self.grouped(groups, |w| (w.icon(), w.title().to_string()))
    }

    /// Picks value `n` of `w` (its `n`th chip). `new`: it was just added, so
    /// ones that start with a sensible value are left at it. `at`: its place.
    fn when_value(&self, w: When, n: usize, new: bool, s: &Scene, at: Option<usize>) -> Option<When> {
        Some(match w {
            When::Hours { .. } | When::At { .. } | When::Idle { .. } | When::Battery { .. } if new => w,
            When::Hours { from, to, days } => match n {
                0 => When::Hours { from: self.time(from)?, to, days },
                1 => When::Hours { from, to: self.time(to)?, days },
                _ => When::Hours { from, to, days: self.days(days)? },
            },
            When::At { at, days } => match n {
                0 => When::At { at: self.time(at)?, days },
                _ => When::At { at, days: self.days(days)? },
            },
            When::Game { app, .. } => {
                let games = Games::load(&crate::config::Config::load().clips);
                let mut list: Vec<(String, String)> = Vec::new();
                for (_, pid) in watch::windows(false) {
                    let Some(p) = crate::dock::process_path(pid).filter(|p| games.is_game(p)) else { continue };
                    if !list.iter().any(|(a, _)| *a == stem(&p)) {
                        list.push((stem(&p), app_name(&p)));
                    }
                }
                let (app, name) = self.app(&app, Some("Any game"), "Open now", list, "Another game\u{2026}", || {
                    choose(s, "Choose the game's program", PROGRAMS, move |s, p| {
                        let (app, name) = app_of(&p);
                        put_when(s, at, When::Game { app, name });
                    })
                })?;
                When::Game { app, name }
            }
            When::App { app, .. } => {
                let (app, name) = self.app(&app, None, "Open now", open_apps(), "Another app\u{2026}", || {
                    choose(s, "Choose the app's program", PROGRAMS, move |s, p| {
                        let (app, name) = app_of(&p);
                        put_when(s, at, When::App { app, name });
                    })
                })?;
                When::App { app, name }
            }
            When::Front { app, .. } => {
                let (app, name) = self.app(&app, None, "Open now", open_apps(), "Another app\u{2026}", || {
                    choose(s, "Choose the app's program", PROGRAMS, move |s, p| {
                        let (app, name) = app_of(&p);
                        put_when(s, at, When::Front { app, name });
                    })
                })?;
                When::Front { app, name }
            }
            When::Battery { below } => {
                const AT: [u8; 9] = [10, 15, 20, 25, 30, 40, 50, 60, 80];
                let list: Vec<String> = AT.iter().map(|b| format!("{b}% or less")).collect();
                When::Battery { below: AT[self.one(&list, AT.iter().position(|b| *b == below))?] }
            }
            When::Idle { mins } => {
                const FOR: [u16; 10] = [1, 2, 5, 10, 15, 20, 30, 45, 60, 120];
                let list: Vec<String> = FOR.iter().map(|m| model::mins_text(*m)).collect();
                When::Idle { mins: FOR[self.one(&list, FOR.iter().position(|m| *m == mins))?] }
            }
            When::Wifi { name } => {
                let mut list = crate::winset::net::known();
                if let Some(now) = crate::winset::netcfg::wifi_name().filter(|n| !list.contains(n)) {
                    list.insert(0, now);
                }
                When::Wifi { name: self.name(list, &name, "Windows doesn't know any Wi-Fi networks yet")? }
            }
            When::Bluetooth { name } => {
                crate::bt::refresh();
                let list = crate::bt::report().devices.into_iter().map(|d| d.name).collect();
                When::Bluetooth { name: self.name(list, &name, "No Bluetooth devices are paired")? }
            }
            When::Output { id, .. } => {
                let (id, name) = self.output(&id)?;
                When::Output { id, name }
            }
            other => other,
        })
    }

    /// An app: `any` (if there's such a choice), one of `list`, or `more`,
    /// which asks for a file (and so answers later).
    fn app(
        &self,
        now: &str,
        any: Option<&str>,
        head: &str,
        mut list: Vec<(String, String)>,
        more: &str,
        ask: impl FnOnce(),
    ) -> Option<(String, String)> {
        const ANY: usize = 1;
        const MORE: usize = 2;
        const FIRST: usize = 10;
        list.sort_by_key(|(_, n)| n.to_lowercase());
        let mut entries = Vec::new();
        if let Some(t) = any {
            entries.push(menu::check(ANY, t, now.is_empty()));
        }
        if !list.is_empty() {
            entries.push(Entry::Header(head.into()));
            entries.extend(list.iter().enumerate().map(|(i, (a, n))| menu::check(FIRST + i, n, a == now)));
        }
        if !entries.is_empty() {
            entries.push(Entry::Separator);
        }
        entries.push(entry(MORE, more, 0xE838, false));
        match self.show(entries) {
            0 => None,
            ANY => Some((String::new(), String::new())),
            MORE => {
                ask();
                None
            }
            n => list.get(n - FIRST).cloned(),
        }
    }

    /// One of `list` by name; `none` is said when it's empty.
    fn name(&self, list: Vec<String>, now: &str, none: &str) -> Option<String> {
        if list.is_empty() {
            self.show(vec![Entry::Item(Item { text: none.into(), ..Default::default() })]);
            return None;
        }
        let i = self.one(&list, list.iter().position(|n| n == now))?;
        list.get(i).cloned()
    }

    fn output(&self, now: &str) -> Option<(String, String)> {
        let list = crate::winset::audio::devices(false);
        let names: Vec<String> = list.iter().map(|(_, n)| n.clone()).collect();
        let i = self.one(&names, list.iter().position(|(id, _)| id == now))?;
        list.get(i).cloned()
    }

    /// A time of day: an hour, then its minutes beside it.
    fn time(&self, now: u16) -> Option<u16> {
        let h24 = windows_24h();
        let entries = (0..24u16)
            .map(|h| {
                let minutes = (0..12u16)
                    .map(|m| h * 60 + m * 5)
                    .map(|t| menu::check(t as usize + 1, time_text(h as u8, (t % 60) as u8, h24), t == now))
                    .collect();
                Entry::Item(Item {
                    text: time_text(h as u8, 0, h24),
                    checked: now / 60 == h,
                    enabled: true,
                    icon: 0xE823,
                    sub: minutes,
                    ..Default::default()
                })
            })
            .collect();
        self.show(entries).checked_sub(1).map(|t| t as u16)
    }

    /// The days: the menu stays up while days are ticked.
    fn days(&self, now: u8) -> Option<u8> {
        const SETS: [(&str, u8); 3] = [("Every day", EVERY_DAY), ("Weekdays", WEEKDAYS), ("Weekends", WEEKEND)];
        const DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
        const DAY: usize = 10;
        let mut days = now;
        loop {
            let mut entries: Vec<Entry> =
                SETS.iter().enumerate().map(|(i, (t, d))| menu::check(i + 1, *t, *d == days)).collect();
            entries.push(Entry::Separator);
            entries.extend(DAYS.iter().enumerate().map(|(i, t)| menu::check(DAY + i, *t, days & (1 << i) != 0)));
            match self.show(entries) {
                0 => return (days != 0 && days != now).then_some(days),
                n if n >= DAY => days ^= 1 << (n - DAY),
                n => return Some(SETS[n - 1].1),
            }
        }
    }

    fn new_do(&self, s: &Scene) -> Option<Do> {
        let set = |keys: &[&str]| -> Vec<Do> {
            keys.iter()
                .filter(|k| setting_there(k) && !s.does.iter().any(|d| matches!(d, Do::Set { key, .. } if key == *k)))
                .filter_map(|k| SETTINGS.iter().find(|s| s.key == *k))
                .map(|s| Do::set(s.key, s.start))
                .collect()
        };
        let none = String::new;
        let mut sound = set(&["win_dnd", "win_volume", "win_mic", "ducker"]);
        sound.push(Do::Output { id: none(), name: none() });
        sound.extend([Do::Media { play: false }, Do::Media { play: true }]);
        let mut look = set(&["win_brightness", "win_night", DARK, "win_hdr", "theme", "dock_autohide", "notch", "animations"]);
        look.push(Do::Wallpaper { path: none() });
        let apps = vec![
            Do::Open { what: none(), name: none() },
            Do::Web { url: none() },
            Do::Close { app: none(), name: none() },
        ];
        let dash = if act::dash_present() {
            vec![Do::Layout { name: none() }, Do::Screen { on: true }]
        } else {
            Vec::new()
        };
        let mut pc = set(&[POWER, "win_wifi", "win_bt", "win_airplane", "clips_capture"]);
        pc.extend([Do::Focus { on: true }, Do::Focus { on: false }, Do::Say { text: none() }]);
        pc.extend([Pc::Lock, Pc::ScreenOff, Pc::Sleep].map(|what| Do::Pc { what }));
        let groups = vec![
            ("Sound and pop-ups", sound),
            ("Screen and look", look),
            ("Apps", apps),
            ("Desk dashboard", dash),
            ("This PC", pc),
        ];
        self.grouped(groups, |d| (d.icon(), d.title().to_string()))
    }

    /// Picks what `d` sets or opens (see `when_value`).
    fn do_value(&self, d: Do, new: bool, s: &Scene, at: Option<usize>, apps: &[(String, String)]) -> Option<Do> {
        Some(match d {
            Do::Set { key, value } => {
                let kind = model::setting(&key)?.kind;
                let value = match kind {
                    Kind::Switch(..) => value,
                    Kind::Level(most) => {
                        let pct = (value.parse::<f32>().unwrap_or(0.0) / most * 100.0).round() as usize;
                        let list: Vec<String> = (0..=10).map(|t| format!("{}%", t * 10)).collect();
                        let t = self.one(&list, (!new && pct.is_multiple_of(10)).then_some(pct / 10))?;
                        (t as f32 / 10.0 * most).to_string()
                    }
                    Kind::Choice(list) => {
                        let names: Vec<String> = list.iter().map(|(_, n)| n.to_string()).collect();
                        let now = list.iter().position(|(v, _)| *v == value && !new);
                        list[self.one(&names, now)?].0.to_string()
                    }
                };
                Do::Set { key, value }
            }
            Do::Output { id, .. } => {
                let (id, name) = self.output(&id)?;
                Do::Output { id, name }
            }
            Do::Wallpaper { .. } => {
                choose(s, "Choose a wallpaper", PICTURES, move |s, p| {
                    put_do(s, at, Do::Wallpaper { path: p.to_string_lossy().into_owned() })
                });
                return None;
            }
            Do::Layout { name } => {
                let list = act::layouts();
                let names: Vec<String> =
                    list.iter().map(|n| if n == "main" { "Main".to_string() } else { n.clone() }).collect();
                let i = self.one(&names, list.iter().position(|n| *n == name))?;
                Do::Layout { name: list[i].clone() }
            }
            Do::Open { what, .. } => {
                const FILE: usize = 1;
                const FIRST: usize = 10;
                let mut entries = vec![entry(FILE, "A file\u{2026}", 0xE838, false), Entry::Header("Apps".into())];
                entries.extend(apps.iter().enumerate().map(|(i, (n, t))| menu::check(FIRST + i, n, *t == what)));
                match self.show(entries) {
                    0 => return None,
                    FILE => {
                        choose(s, "Choose what to open", &[("All files", "*.*")], move |s, p| {
                            let name = p.file_stem().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                            put_do(s, at, Do::Open { what: p.to_string_lossy().into_owned(), name })
                        });
                        return None;
                    }
                    n => {
                        let (name, what) = apps.get(n - FIRST)?.clone();
                        Do::Open { what, name }
                    }
                }
            }
            Do::Close { app, .. } => {
                let (app, name) = self.app(&app, None, "Open now", open_apps(), "Another app\u{2026}", || {
                    choose(s, "Choose the app's program", PROGRAMS, move |s, p| {
                        let (app, name) = app_of(&p);
                        put_do(s, at, Do::Close { app, name });
                    })
                })?;
                Do::Close { app, name }
            }
            other => other,
        })
    }
}

/// Whether this PC has what setting `key` changes.
fn setting_there(key: &str) -> bool {
    use crate::winset::net::RadioKind;
    match key {
        "win_brightness" => crate::brightness::known().is_some(),
        "win_hdr" => crate::winset::display::hdr().is_some(),
        "win_wifi" => crate::winset::net::radio(RadioKind::WiFi).is_some(),
        "win_bt" => crate::winset::net::radio(RadioKind::Bluetooth).is_some(),
        "clips_capture" => crate::config::Config::load().get("clips") == "true",
        _ => true,
    }
}
