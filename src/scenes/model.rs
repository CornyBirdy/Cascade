//! What a scene is: when it comes on, what it does, and how both read.
//! Only data and words here (see `engine` for how scenes come on and go).

use serde::{Deserialize, Serialize};

use crate::clockdata::{days_text, time_text, EVERY_DAY};

/// One thing that has to be so for a scene to be on. Those with an `app`
/// hold its program's name (lowercase, no ".exe") and the name to show.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum When {
    /// Between two times of day (minutes; `to` may be past midnight), on
    /// these days (`clockdata`'s bits, the day it starts).
    Hours { from: u16, to: u16, days: u8 },
    /// At a time of day. A moment, not something that lasts.
    At { at: u16, days: u8 },
    /// A game is open: this one, or any (an empty `app`).
    Game { app: String, name: String },
    /// An app is running, in front or not.
    App { app: String, name: String },
    /// An app is the one in front.
    Front { app: String, name: String },
    Fullscreen,
    Plugged { on: bool },
    /// The battery is at this much or less.
    Battery { below: u8 },
    Wifi { name: String },
    Bluetooth { name: String },
    /// More than one screen is on.
    Screens,
    /// Sound plays through this device.
    Output { id: String, name: String },
    Playing,
    /// An app is using the microphone (a call), or the camera.
    Mic,
    Camera,
    /// Nothing touched for this many minutes.
    Idle { mins: u16 },
    Locked,
    /// The focus timer is running.
    Focus,
    /// Something in the calendar is on now.
    Event,
    /// Moments: the PC is unlocked, Cascade starts (as you sign in).
    Unlock,
    Start,
}

impl When {
    /// Something that happens rather than lasts: the scene runs once.
    pub fn moment(&self) -> bool {
        matches!(self, When::At { .. } | When::Unlock | When::Start)
    }

    pub fn icon(&self) -> u32 {
        match self {
            When::Hours { .. } | When::At { .. } => 0xE823,
            When::Game { .. } => 0xE7FC,
            When::App { .. } | When::Front { .. } => 0xE71D,
            When::Fullscreen => 0xE740,
            When::Plugged { on: true } => 0xE945,
            When::Plugged { on: false } | When::Battery { .. } => 0xE83F,
            When::Wifi { .. } => 0xE701,
            When::Bluetooth { .. } => 0xE702,
            When::Screens => 0xE7F4,
            When::Output { .. } => 0xE7F6,
            When::Playing => 0xE8D6,
            When::Mic => 0xE720,
            When::Camera => 0xE722,
            When::Idle { .. } => 0xE916,
            When::Locked => 0xE72E,
            When::Focus => 0xE916,
            When::Event => 0xE787,
            When::Unlock => 0xE785,
            When::Start => 0xE7E8,
        }
    }

    /// Its title on its card (what it's about, without the values).
    pub fn title(&self) -> &'static str {
        match self {
            When::Hours { .. } => "Time of day",
            When::At { .. } => "At a time",
            When::Game { .. } => "A game is open",
            When::App { .. } => "An app is running",
            When::Front { .. } => "An app is in front",
            When::Fullscreen => "Something is fullscreen",
            When::Plugged { on: true } => "Plugged in",
            When::Plugged { on: false } => "Running on battery",
            When::Battery { .. } => "Battery is low",
            When::Wifi { .. } => "On a Wi-Fi network",
            When::Bluetooth { .. } => "A Bluetooth device is connected",
            When::Screens => "More than one screen is on",
            When::Output { .. } => "Sound plays through",
            When::Playing => "Music or a video is playing",
            When::Mic => "The microphone is in use",
            When::Camera => "The camera is in use",
            When::Idle { .. } => "You're away from the PC",
            When::Locked => "The PC is locked",
            When::Focus => "The focus timer is running",
            When::Event => "Something in your calendar is on",
            When::Unlock => "You unlock the PC",
            When::Start => "You sign in",
        }
    }

    /// It in a few words, for the scene's summary.
    pub fn short(&self, h24: bool) -> String {
        match self {
            When::Hours { from, to, days } => {
                let d = if *days == EVERY_DAY { String::new() } else { format!("{} ", days_text(*days)) };
                format!("{d}{} to {}", clock(*from, h24), clock(*to, h24))
            }
            When::At { at, days } => {
                let d = if *days == EVERY_DAY { String::new() } else { format!("{} ", days_text(*days)) };
                format!("{d}at {}", clock(*at, h24))
            }
            When::Game { app, name } => {
                if app.is_empty() {
                    "a game is open".into()
                } else {
                    format!("{name} is open")
                }
            }
            When::App { name, .. } => format!("{name} is running"),
            When::Front { name, .. } => format!("{name} is in front"),
            When::Fullscreen => "something is fullscreen".into(),
            When::Plugged { on: true } => "plugged in".into(),
            When::Plugged { on: false } => "on battery".into(),
            When::Battery { below } => format!("battery at {below}% or less"),
            When::Wifi { name } => format!("on {name}"),
            When::Bluetooth { name } => format!("{name} is connected"),
            When::Screens => "more than one screen".into(),
            When::Output { name, .. } => format!("sound plays through {name}"),
            When::Playing => "something is playing".into(),
            When::Mic => "the microphone is in use".into(),
            When::Camera => "the camera is in use".into(),
            When::Idle { mins } => format!("away for {}", mins_text(*mins)),
            When::Locked => "the PC is locked".into(),
            When::Focus => "the focus timer is running".into(),
            When::Event => "a calendar event is on".into(),
            When::Unlock => "you unlock the PC".into(),
            When::Start => "you sign in".into(),
        }
    }

    /// The values to pick on its card, left to right.
    pub fn chips(&self, h24: bool) -> Vec<String> {
        match self {
            When::Hours { from, to, days } => {
                vec![format!("From {}", clock(*from, h24)), format!("To {}", clock(*to, h24)), days_text(*days)]
            }
            When::At { at, days } => vec![clock(*at, h24), days_text(*days)],
            When::Game { app, name } => vec![if app.is_empty() { "Any game".into() } else { name.clone() }],
            When::App { name, .. } | When::Front { name, .. } => vec![name.clone()],
            When::Battery { below } => vec![format!("{below}% or less")],
            When::Wifi { name } | When::Bluetooth { name } | When::Output { name, .. } => vec![name.clone()],
            When::Idle { mins } => vec![format!("For {}", mins_text(*mins))],
            _ => Vec::new(),
        }
    }
}

/// Minutes into the day as the clock shows them.
pub fn clock(m: u16, h24: bool) -> String {
    time_text((m / 60 % 24) as u8, (m % 60) as u8, h24)
}

pub fn mins_text(m: u16) -> String {
    match m {
        1 => "1 minute".into(),
        60 => "1 hour".into(),
        m if m % 60 == 0 => format!("{} hours", m / 60),
        m => format!("{m} minutes"),
    }
}

/// Something a scene does.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Do {
    /// Sets one of `SETTINGS`.
    Set { key: String, value: String },
    /// The device sound plays through.
    Output { id: String, name: String },
    Wallpaper { path: String },
    /// The Desk dashboard's layout ("main" is its first), and its screen.
    Layout { name: String },
    Screen { on: bool },
    /// An app, file, folder or web page (`Web` is one typed in).
    Open { what: String, name: String },
    Web { url: String },
    Close { app: String, name: String },
    Media { play: bool },
    Focus { on: bool },
    /// Says something in the notch.
    Say { text: String },
    Pc { what: Pc },
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pc {
    Lock,
    Sleep,
    ScreenOff,
}

/// How a setting's value is picked.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// Its words for on and off.
    Switch(&'static str, &'static str),
    /// A level, kept as 0 to this.
    Level(f32),
    /// Its values and their names.
    Choice(&'static [(&'static str, &'static str)]),
}

/// A setting a scene can change.
pub struct Setting {
    pub key: &'static str,
    pub title: &'static str,
    pub icon: u32,
    pub kind: Kind,
    /// Its value on a card just added.
    pub start: &'static str,
}

const fn set(key: &'static str, title: &'static str, icon: u32, kind: Kind, start: &'static str) -> Setting {
    Setting { key, title, icon, kind, start }
}

const ON_OFF: Kind = Kind::Switch("On", "Off");
const SHOW: Kind = Kind::Switch("Show", "Hide");

/// Both of Windows' dark mode switches (its apps, and its taskbar and menus).
pub const DARK: &str = "dark";
/// Windows' power mode, kept as `POWER`'s words.
pub const POWER: &str = "power";
pub const POWER_MODES: [&str; 3] = ["efficiency", "balanced", "performance"];

pub const SETTINGS: &[Setting] = &[
    set("win_dnd", "Do not disturb", 0xE708, ON_OFF, "true"),
    set("win_volume", "Volume", 0xE767, Kind::Level(1.0), "0.3"),
    set("win_mic", "Microphone level", 0xE720, Kind::Level(1.0), "0"),
    set("ducker", "Auto ducker", 0xE995, ON_OFF, "true"),
    set("win_brightness", "Screen brightness", 0xE706, Kind::Level(100.0), "40"),
    set("win_night", "Night light", 0xE793, ON_OFF, "true"),
    set(DARK, "Light or dark", 0xE790, Kind::Choice(&[("true", "Dark"), ("false", "Light")]), "true"),
    set("win_hdr", "HDR", 0xE7F4, ON_OFF, "true"),
    set("theme", "Cascade's theme", 0xE771, Kind::Choice(&[("acrylic", "Acrylic"), ("liquid_glass", "Liquid Glass")]), "acrylic"),
    set("dock_autohide", "Taskbar auto-hide", 0xE90E, ON_OFF, "true"),
    set("notch", "Notch", 0xE8A7, SHOW, "false"),
    set("animations", "Cascade's animations", 0xE768, ON_OFF, "false"),
    set("clips_capture", "Game clipping", 0xE714, ON_OFF, "true"),
    set(
        POWER,
        "Power mode",
        0xE945,
        Kind::Choice(&[
            ("efficiency", "Best power efficiency"),
            ("balanced", "Balanced"),
            ("performance", "Best performance"),
        ]),
        "performance",
    ),
    set("win_wifi", "Wi-Fi", 0xE701, ON_OFF, "false"),
    set("win_bt", "Bluetooth", 0xE702, ON_OFF, "true"),
    set("win_airplane", "Airplane mode", 0xE709, ON_OFF, "true"),
];

pub fn setting(key: &str) -> Option<&'static Setting> {
    SETTINGS.iter().find(|s| s.key == key)
}

/// The setting (of Cascade's or Windows', as Settings knows them) behind a
/// slot of `Do::slots`; None for the ones in `act`.
pub fn settable(slot: &str) -> Option<&'static str> {
    match slot {
        "win_dark_apps" => Some("win_dark_apps"),
        "win_dark_windows" => Some("win_dark_windows"),
        DARK | POWER => None,
        k => setting(k).map(|s| s.key),
    }
}

/// A setting's value in words ("On", "30%", "Dark").
pub fn value_text(key: &str, value: &str) -> String {
    match setting(key).map(|s| s.kind) {
        Some(Kind::Switch(on, off)) => if value == "true" { on } else { off }.into(),
        Some(Kind::Level(most)) => {
            let v = value.parse::<f32>().unwrap_or(0.0) / most * 100.0;
            format!("{}%", v.round())
        }
        Some(Kind::Choice(list)) => {
            list.iter().find(|(v, _)| *v == value).map_or_else(|| value.to_string(), |(_, n)| n.to_string())
        }
        None => value.to_string(),
    }
}

/// The things `Do` changes that aren't in `SETTINGS`, by the name the
/// engine keeps their old values under.
pub const OUTPUT: &str = "output";
pub const WALLPAPER: &str = "wallpaper";
pub const LAYOUT: &str = "dash_layout";
pub const SCREEN: &str = "dash_screen";

impl Do {
    pub fn set(key: &str, value: &str) -> Do {
        Do::Set { key: key.into(), value: value.into() }
    }

    /// What it leaves changed, and to what: put back when the scene ends.
    /// Empty for things that are done once.
    pub fn slots(&self) -> Vec<(String, String)> {
        let one = |k: &str, v: &str| vec![(k.to_string(), v.to_string())];
        match self {
            Do::Set { key, value } if key == DARK => {
                [one("win_dark_apps", value), one("win_dark_windows", value)].concat()
            }
            Do::Set { key, value } => one(key, value),
            Do::Output { id, .. } => one(OUTPUT, id),
            Do::Wallpaper { path } => one(WALLPAPER, path),
            Do::Layout { name } => one(LAYOUT, name),
            Do::Screen { on } => one(SCREEN, &on.to_string()),
            _ => Vec::new(),
        }
    }

    pub fn icon(&self) -> u32 {
        match self {
            Do::Set { key, .. } => setting(key).map_or(0xE713, |s| s.icon),
            Do::Output { .. } => 0xE7F6,
            Do::Wallpaper { .. } => 0xE8B9,
            Do::Layout { .. } | Do::Screen { .. } => 0xE8EA,
            Do::Open { .. } => 0xE8E5,
            Do::Web { .. } => 0xE774,
            Do::Close { .. } => 0xE711,
            Do::Media { play: true } => 0xE768,
            Do::Media { play: false } => 0xE769,
            Do::Focus { .. } => 0xE916,
            Do::Say { .. } => 0xE8BD,
            Do::Pc { what: Pc::Lock } => 0xE72E,
            Do::Pc { what: Pc::Sleep } => 0xE708,
            Do::Pc { what: Pc::ScreenOff } => 0xE7E8,
        }
    }

    pub fn title(&self) -> &'static str {
        match self {
            Do::Set { key, .. } => setting(key).map_or("Setting", |s| s.title),
            Do::Output { .. } => "Play sound through",
            Do::Wallpaper { .. } => "Wallpaper",
            Do::Layout { .. } => "Desk dashboard layout",
            Do::Screen { .. } => "Desk dashboard's screen",
            Do::Open { .. } => "Open",
            Do::Web { .. } => "Open a web page",
            Do::Close { .. } => "Close an app",
            Do::Media { play: true } => "Play the music",
            Do::Media { play: false } => "Pause the music",
            Do::Focus { on: true } => "Start the focus timer",
            Do::Focus { on: false } => "Stop the focus timer",
            Do::Say { .. } => "Say in the notch",
            Do::Pc { what: Pc::Lock } => "Lock the PC",
            Do::Pc { what: Pc::Sleep } => "Put the PC to sleep",
            Do::Pc { what: Pc::ScreenOff } => "Turn the screen off",
        }
    }

    pub fn chips(&self) -> Vec<String> {
        match self {
            Do::Set { key, value } => vec![value_text(key, value)],
            Do::Output { name, .. } | Do::Open { name, .. } | Do::Close { name, .. } => vec![name.clone()],
            Do::Wallpaper { path } => vec![file_name(path)],
            Do::Layout { name } => vec![layout_name(name)],
            Do::Screen { on } => vec![if *on { "On" } else { "Off" }.into()],
            Do::Web { url } => vec![if url.is_empty() { "Type its address".into() } else { url.clone() }],
            Do::Say { text } => vec![if text.is_empty() { "Type what to say".into() } else { text.clone() }],
            _ => Vec::new(),
        }
    }

    pub fn short(&self) -> String {
        match self {
            Do::Set { key, value } => {
                let v = value_text(key, value);
                match setting(key).map(|s| s.kind) {
                    Some(Kind::Choice(_)) if key == DARK => format!("{} mode", v.to_lowercase()),
                    Some(Kind::Choice(_)) => v,
                    Some(Kind::Level(_)) => format!("{} {v}", self.title().to_lowercase()),
                    _ => format!("{} {}", self.title(), v.to_lowercase()),
                }
            }
            Do::Output { name, .. } => format!("sound through {name}"),
            Do::Wallpaper { .. } => "change the wallpaper".into(),
            Do::Layout { name } => format!("dashboard shows {}", layout_name(name)),
            Do::Screen { on } => format!("dashboard's screen {}", if *on { "on" } else { "off" }),
            Do::Open { name, .. } => format!("open {name}"),
            Do::Web { url } => format!("open {url}"),
            Do::Close { name, .. } => format!("close {name}"),
            Do::Say { text } => format!("say \u{201c}{text}\u{201d}"),
            other => {
                let t = other.title();
                t[..1].to_lowercase() + &t[1..]
            }
        }
    }

    /// Whether its value is typed rather than picked.
    pub fn typed(&self) -> bool {
        matches!(self, Do::Web { .. } | Do::Say { .. })
    }
}

fn file_name(path: &str) -> String {
    path.rsplit(['\\', '/']).next().unwrap_or(path).to_string()
}

fn layout_name(name: &str) -> String {
    if name == "main" { "Main".into() } else { name.to_string() }
}

fn yes() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Scene {
    pub id: u32,
    pub name: String,
    pub icon: u32,
    /// Comes on by itself when its conditions are met.
    #[serde(default = "yes")]
    pub auto: bool,
    #[serde(default)]
    pub when: Vec<When>,
    /// Any one of `when` is enough, rather than all of them.
    #[serde(default)]
    pub any: bool,
    #[serde(default, rename = "then")]
    pub does: Vec<Do>,
    /// What it changed goes back as it was when it ends.
    #[serde(default = "yes")]
    pub restore: bool,
    /// The notch says when it comes on and goes.
    #[serde(default = "yes")]
    pub say: bool,
}

impl Scene {
    pub fn new(id: u32) -> Scene {
        Scene {
            id,
            name: String::new(),
            icon: ICONS[0].0,
            auto: true,
            when: Vec::new(),
            any: false,
            does: Vec::new(),
            restore: true,
            say: true,
        }
    }

    /// What New scene opens.
    pub fn blank(id: u32) -> Scene {
        Scene { name: "New scene".into(), ..Scene::new(id) }
    }

    /// Still just as New scene opened it (or with its name wiped): leaving
    /// the editor any way but Done then makes no scene.
    pub fn untouched(&self) -> bool {
        let blank = Scene::blank(self.id);
        let name = if self.name.is_empty() { blank.name.clone() } else { self.name.clone() };
        Scene { name, ..self.clone() } == blank
    }

    pub fn slots(&self) -> Vec<(String, String)> {
        self.does.iter().flat_map(Do::slots).collect()
    }

    /// Runs and is done, rather than being on for a while: a moment starts
    /// it, or it's turned on by hand and leaves nothing to put back.
    pub fn once(&self) -> bool {
        self.when.iter().any(When::moment)
            || (self.when.is_empty() && (!self.restore || self.slots().is_empty()))
    }

    pub fn when_text(&self, h24: bool) -> String {
        if self.when.is_empty() {
            return "By hand".into();
        }
        let list: Vec<String> = self.when.iter().map(|w| w.short(h24)).collect();
        upper(&list.join(if self.any { " or " } else { ", and " }))
    }

    pub fn does_text(&self) -> String {
        if self.does.is_empty() {
            return "Does nothing yet".into();
        }
        let list: Vec<String> = self.does.iter().map(Do::short).collect();
        upper(&list.join(", "))
    }
}

/// `s` with its first letter a capital.
fn upper(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or(String::new(), |f| f.to_uppercase().collect::<String>() + c.as_str())
}

/// The pictures a scene can have.
pub const ICONS: [(u32, &str); 18] = [
    (0xE945, "Lightning"),
    (0xE7FC, "Controller"),
    (0xE708, "Moon"),
    (0xE706, "Sun"),
    (0xE8B2, "Film"),
    (0xE720, "Microphone"),
    (0xE8D6, "Music"),
    (0xE7F6, "Headphones"),
    (0xE916, "Timer"),
    (0xE821, "Work"),
    (0xE80F, "Home"),
    (0xE7F4, "Screen"),
    (0xE83F, "Battery"),
    (0xE8EA, "Phone"),
    (0xE82D, "Book"),
    (0xE734, "Star"),
    (0xEB51, "Heart"),
    (0xE709, "Plane"),
];

/// Ready-made scenes to start from: each with what it's for.
pub fn templates() -> Vec<(Scene, &'static str)> {
    let make = |name: &str, icon: u32, when: Vec<When>, does: Vec<Do>| Scene {
        name: name.into(),
        icon,
        when,
        does,
        ..Scene::new(0)
    };
    vec![
        (
            make(
                "Gaming",
                0xE7FC,
                vec![When::Game { app: String::new(), name: String::new() }],
                vec![Do::set("win_dnd", "true"), Do::set(POWER, "performance")],
            ),
            "While a game is open: no pop-ups, and full power.",
        ),
        (
            make(
                "Bedtime",
                0xE708,
                vec![When::Hours { from: 22 * 60, to: 7 * 60, days: EVERY_DAY }],
                vec![Do::set("win_night", "true"), Do::set("win_brightness", "30"), Do::set("win_dnd", "true")],
            ),
            "At night: warm colours, a dim screen and no pop-ups.",
        ),
        (
            make(
                "In a call",
                0xE720,
                vec![When::Mic],
                vec![Do::set("win_dnd", "true"), Do::Media { play: false }],
            ),
            "While an app uses the microphone: music pauses, no pop-ups.",
        ),
        (
            make("Focus", 0xE916, vec![When::Focus], vec![Do::set("win_dnd", "true")]),
            "While the focus timer runs: no pop-ups.",
        ),
        (
            make(
                "Movie",
                0xE8B2,
                Vec::new(),
                vec![Do::set("win_dnd", "true"), Do::set("win_brightness", "40"), Do::set("dock_autohide", "true")],
            ),
            "Turned on by hand: dim, quiet and nothing in the way.",
        ),
        (
            make(
                "Battery low",
                0xE83F,
                vec![When::Plugged { on: false }, When::Battery { below: 20 }],
                vec![Do::set(POWER, "efficiency"), Do::set("win_brightness", "30"), Do::set("animations", "false")],
            ),
            "On the last of the battery: saves what's left.",
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_new_scene_left_as_it_was_is_untouched() {
        assert!(Scene::blank(3).untouched());
        assert!(Scene { name: String::new(), ..Scene::blank(3) }.untouched());
        // A name alone is enough to keep it.
        assert!(!Scene { name: "test scene".into(), ..Scene::blank(3) }.untouched());
        assert!(!Scene { icon: ICONS[1].0, ..Scene::blank(3) }.untouched());
        assert!(!Scene { say: false, ..Scene::blank(3) }.untouched());
        assert!(!Scene { when: vec![When::Mic], ..Scene::blank(3) }.untouched());
        for (t, _) in templates() {
            assert!(!t.untouched(), "{}", t.name);
        }
    }
}
