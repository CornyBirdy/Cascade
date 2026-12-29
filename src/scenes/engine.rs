//! How scenes come on and go: pure, so it's tested without Windows. It's
//! told what's going on (`Facts`) and answers with what to do (`Op`).
//!
//! A scene comes on as its conditions become true, and ends a few seconds
//! after they stop being (so a gap between songs, or a game's launcher
//! handing over, isn't an end). What it changed is kept with the value from
//! before (`Kept`) and put back then. Scenes can overlap: the one that came
//! on last wins, and when it ends the one under it has its value again. A
//! setting changed by hand meanwhile is left as it was put.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

use super::model::{Do, Scene, When, LAYOUT, SCREEN};

/// How long conditions have to be off before the scene ends (seconds).
const GRACE: i64 = 5;
/// A setting just changed may not read back as such yet (radios, the
/// dashboard): it's taken as set for this long (seconds).
const SETTLE: i64 = 10;
/// A time that went by while the PC slept still counts this much later (minutes).
const LATE: i64 = 10;

/// What's going on. Only what some scene asks about is filled in.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Facts {
    /// The wall clock, in minutes since 1970, the same at the last look,
    /// and the day (0 Monday).
    pub now: i64,
    pub before: i64,
    pub weekday: u32,
    pub games: Vec<String>,
    pub apps: Vec<String>,
    pub front: String,
    pub fullscreen: bool,
    pub plugged: bool,
    pub battery: Option<u8>,
    pub wifi: String,
    pub bluetooth: Vec<String>,
    pub screens: usize,
    pub output: String,
    pub playing: bool,
    pub mic: bool,
    pub camera: bool,
    pub idle: u16,
    pub locked: bool,
    pub focus: bool,
    pub event: bool,
    pub unlocked: bool,
    pub started: bool,
}

fn has_day(days: u8, weekday: u32) -> bool {
    days & (1 << (weekday % 7)) != 0
}

impl When {
    pub fn met(&self, f: &Facts) -> bool {
        match self {
            When::Hours { from, to, days } => {
                let m = f.now.rem_euclid(1440) as u16;
                let yesterday = (f.weekday + 6) % 7;
                if from < to {
                    (*from..*to).contains(&m) && has_day(*days, f.weekday)
                } else {
                    // Past midnight (or all day): the part before it, or after it from the day before.
                    (m >= *from && has_day(*days, f.weekday)) || (m < *to && has_day(*days, yesterday))
                }
            }
            When::At { at, days } => {
                let t = f.now - f.now.rem_euclid(1440) + *at as i64;
                let (t, day) = if t > f.now { (t - 1440, (f.weekday + 6) % 7) } else { (t, f.weekday) };
                has_day(*days, day) && t > f.before && f.now - t <= LATE
            }
            When::Game { app, .. } => {
                if app.is_empty() {
                    !f.games.is_empty()
                } else {
                    f.games.contains(app) || f.apps.contains(app)
                }
            }
            When::App { app, .. } => f.apps.contains(app),
            When::Front { app, .. } => f.front == *app,
            When::Fullscreen => f.fullscreen,
            When::Plugged { on } => f.plugged == *on,
            When::Battery { below } => f.battery.is_some_and(|b| b <= *below),
            When::Wifi { name } => f.wifi == *name,
            When::Bluetooth { name } => f.bluetooth.contains(name),
            When::Screens => f.screens > 1,
            When::Output { id, .. } => f.output == *id,
            When::Playing => f.playing,
            When::Mic => f.mic,
            When::Camera => f.camera,
            When::Idle { mins } => f.idle >= *mins,
            When::Locked => f.locked,
            When::Focus => f.focus,
            When::Event => f.event,
            When::Unlock => f.unlocked,
            When::Start => f.started,
        }
    }
}

impl Scene {
    fn met(&self, f: &Facts) -> bool {
        if self.any {
            self.when.iter().any(|w| w.met(f))
        } else {
            !self.when.is_empty() && self.when.iter().all(|w| w.met(f))
        }
    }

    /// One of its moments is now.
    fn pulse(&self, f: &Facts) -> bool {
        self.when.iter().any(|w| w.moment() && w.met(f))
    }
}

/// Something for Cascade to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    /// Change a setting (a slot of `Do::slots`).
    Set(String, String),
    /// Do something that's done once.
    Run(Do),
    /// Say that a scene came on or went.
    Say(String, bool),
}

/// A scene that's on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Active {
    pub id: u32,
    /// Turned on by hand: it stays until it's turned off by hand.
    pub by_hand: bool,
    name: String,
    say: bool,
    /// What it holds changed.
    slots: Vec<(String, String)>,
}

/// A setting scenes hold changed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Kept {
    /// Before any scene.
    was: String,
    /// As a scene last put it, and when.
    set: String,
    at: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Engine {
    /// The scenes that are on, the latest last.
    pub active: Vec<Active>,
    kept: BTreeMap<String, Kept>,
    /// Automatic scenes whose conditions are met (on, or turned off by hand since).
    met: BTreeSet<u32>,
    /// When each of `met` stopped being so.
    #[serde(skip)]
    lapsed: HashMap<u32, i64>,
}

/// The value of a slot now, if it can be read.
pub type Read<'a> = &'a dyn Fn(&str) -> Option<String>;

/// Whether two values of a slot are the same (levels come back rounded).
fn same(slot: &str, a: &str, b: &str) -> bool {
    let near = match slot {
        "win_volume" | "win_mic" => 0.015,
        "win_brightness" => 1.5,
        _ => return a.eq_ignore_ascii_case(b),
    };
    match (a.parse::<f32>(), b.parse::<f32>()) {
        (Ok(a), Ok(b)) => (a - b).abs() <= near,
        _ => a == b,
    }
}

impl Engine {
    pub fn is_on(&self, id: u32) -> bool {
        self.active.iter().any(|a| a.id == id)
    }

    /// Cascade started with the PC, not again after an update: what was on
    /// by itself starts over, so its apps open and its settings are put.
    pub fn fresh(&mut self) {
        self.active.retain(|a| a.by_hand);
        self.met.clear();
    }

    /// Time went by, or something happened. `now` is in seconds.
    pub fn step(&mut self, scenes: &[Scene], f: &Facts, now: i64, read: Read) -> Vec<Op> {
        let mut ops = Vec::new();
        for s in scenes.iter().filter(|s| s.auto && !s.when.is_empty()) {
            let was = self.met.contains(&s.id);
            if s.met(f) {
                self.lapsed.remove(&s.id);
                self.met.insert(s.id);
                if (!was || (s.once() && s.pulse(f))) && !self.is_on(s.id) {
                    self.start(s, false, now, read, &mut ops);
                }
            } else if was {
                let since = *self.lapsed.entry(s.id).or_insert(now);
                if s.once() || now - since >= GRACE {
                    self.lapsed.remove(&s.id);
                    self.met.remove(&s.id);
                    if self.active.iter().any(|a| a.id == s.id && !a.by_hand) {
                        self.end(s.id, now, read, &mut ops);
                    }
                }
            }
        }
        // Held by a scene that isn't on any more (see `fresh`).
        let loose: Vec<String> = self.kept.keys().filter(|k| self.holder(k).is_none()).cloned().collect();
        for k in loose {
            self.settle(&k, now, read, &mut ops);
        }
        ops
    }

    /// Something is on its way to ending: look again soon, even if nothing changes.
    pub fn waiting(&self) -> bool {
        !self.lapsed.is_empty()
    }

    /// Turned on or off by hand. Off, it stays off until its conditions
    /// have stopped and come back.
    pub fn turn(&mut self, s: &Scene, on: bool, now: i64, read: Read) -> Vec<Op> {
        let mut ops = Vec::new();
        if !on {
            self.end(s.id, now, read, &mut ops);
        } else if let Some(a) = self.active.iter_mut().find(|a| a.id == s.id) {
            a.by_hand = true;
        } else {
            self.start(s, true, now, read, &mut ops);
        }
        ops
    }

    /// The scenes were edited: ones gone or no longer automatic end, and
    /// ones that are on have what's new in them.
    pub fn sync(&mut self, scenes: &[Scene], now: i64, read: Read) -> Vec<Op> {
        let mut ops = Vec::new();
        self.met.retain(|id| scenes.iter().any(|s| s.id == *id && s.auto && !s.when.is_empty()));
        let met = &self.met;
        self.lapsed.retain(|id, _| met.contains(id));
        for a in self.active.clone() {
            let Some(s) = scenes.iter().find(|s| s.id == a.id) else {
                self.end(a.id, now, read, &mut ops);
                continue;
            };
            if (!a.by_hand && !self.met.contains(&s.id)) || s.once() {
                self.end(a.id, now, read, &mut ops);
                continue;
            }
            let slots = if s.restore { s.slots() } else { Vec::new() };
            if let Some(mine) = self.active.iter_mut().find(|x| x.id == s.id) {
                mine.name = s.name.clone();
                mine.say = s.say;
                mine.slots = slots.clone();
            }
            for (k, v) in &slots {
                if !a.slots.contains(&(k.clone(), v.clone())) {
                    self.put(k, v, now, read, &mut ops);
                }
            }
            for (k, _) in a.slots.iter().filter(|(k, _)| !slots.iter().any(|(n, _)| n == k)) {
                self.settle(k, now, read, &mut ops);
            }
        }
        ops
    }

    fn start(&mut self, s: &Scene, by_hand: bool, now: i64, read: Read, ops: &mut Vec<Op>) {
        let holds = s.restore && !s.once();
        for d in &s.does {
            let slots = d.slots();
            if slots.is_empty() {
                ops.push(Op::Run(d.clone()));
            }
            for (k, v) in slots {
                if holds {
                    self.put(&k, &v, now, read, ops);
                } else {
                    // For good: a scene that's on goes back to this.
                    if let Some(kept) = self.kept.get_mut(&k) {
                        *kept = Kept { was: v.clone(), set: v.clone(), at: now };
                    }
                    ops.push(Op::Set(k, v));
                }
            }
        }
        if !s.once() {
            let slots = if holds { s.slots() } else { Vec::new() };
            self.active.push(Active { id: s.id, by_hand, name: s.name.clone(), say: s.say, slots });
        }
        if s.say {
            ops.push(Op::Say(s.name.clone(), true));
        }
    }

    fn end(&mut self, id: u32, now: i64, read: Read, ops: &mut Vec<Op>) {
        let Some(at) = self.active.iter().position(|a| a.id == id) else { return };
        let a = self.active.remove(at);
        for (k, _) in &a.slots {
            self.settle(k, now, read, ops);
        }
        if a.say {
            ops.push(Op::Say(a.name, false));
        }
    }

    /// The value the latest scene that's on wants for `slot`.
    fn holder(&self, slot: &str) -> Option<String> {
        self.active.iter().rev().find_map(|a| a.slots.iter().rev().find(|(k, _)| k == slot).map(|(_, v)| v.clone()))
    }

    /// Whether `slot` is still as a scene put it.
    fn untouched(slot: &str, k: &Kept, now: i64, read: Read) -> bool {
        now - k.at < SETTLE || read(slot).is_none_or(|v| same(slot, &v, &k.set))
    }

    /// Changes `slot`, remembering what it was.
    fn put(&mut self, slot: &str, v: &str, now: i64, read: Read, ops: &mut Vec<Op>) {
        let current = read(slot);
        match self.kept.get_mut(slot) {
            Some(k) => {
                if !Self::untouched(slot, k, now, read) {
                    k.was = current.clone().unwrap_or_default();
                }
                k.set = v.into();
                k.at = now;
            }
            None => {
                let was = current.clone().or_else(|| match slot {
                    // The dashboard doesn't say whether its screen is on.
                    SCREEN => Some((v != "true").to_string()),
                    LAYOUT => Some("main".into()),
                    _ => None,
                });
                if let Some(was) = was {
                    self.kept.insert(slot.into(), Kept { was, set: v.into(), at: now });
                }
            }
        }
        if !current.is_some_and(|c| same(slot, &c, v)) {
            ops.push(Op::Set(slot.into(), v.into()));
        }
    }

    /// A scene let go of `slot`: it's the next one's, or as it was.
    fn settle(&mut self, slot: &str, now: i64, read: Read, ops: &mut Vec<Op>) {
        let next = self.holder(slot);
        let Some(k) = self.kept.get_mut(slot) else { return };
        let to = next.clone().unwrap_or_else(|| k.was.clone());
        let mine = Self::untouched(slot, k, now, read);
        if mine && !same(slot, &to, &k.set) {
            ops.push(Op::Set(slot.into(), to.clone()));
            k.at = now;
        }
        if next.is_some() {
            if mine {
                k.set = to;
            }
        } else {
            self.kept.remove(slot);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clockdata::{EVERY_DAY, WEEKDAYS};
    use std::cell::RefCell;

    /// A PC to run what the engine says on.
    struct Pc(RefCell<HashMap<String, String>>);

    impl Pc {
        fn new(v: &[(&str, &str)]) -> Pc {
            Pc(RefCell::new(v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()))
        }
        fn get(&self, k: &str) -> String {
            self.0.borrow().get(k).cloned().unwrap_or_default()
        }
        fn put(&self, k: &str, v: &str) {
            self.0.borrow_mut().insert(k.into(), v.into());
        }
        fn run(&self, ops: Vec<Op>) -> Vec<Op> {
            for o in &ops {
                if let Op::Set(k, v) = o {
                    self.put(k, v);
                }
            }
            ops
        }
    }

    fn scene(id: u32, when: Vec<When>, does: Vec<Do>) -> Scene {
        Scene { name: format!("S{id}"), when, does, ..Scene::new(id) }
    }

    fn game() -> When {
        When::Game { app: String::new(), name: String::new() }
    }

    fn playing_game() -> Facts {
        Facts { games: vec!["cs2".into()], ..Default::default() }
    }

    macro_rules! step {
        ($e:expr, $pc:expr, $s:expr, $f:expr, $t:expr) => {{
            let ops = $e.step($s, $f, $t, &|k| $pc.0.borrow().get(k).cloned());
            $pc.run(ops)
        }};
    }
    macro_rules! turn {
        ($e:expr, $pc:expr, $s:expr, $on:expr, $t:expr) => {{
            let ops = $e.turn($s, $on, $t, &|k| $pc.0.borrow().get(k).cloned());
            $pc.run(ops)
        }};
    }

    #[test]
    fn comes_on_and_puts_things_back() {
        let pc = Pc::new(&[("win_dnd", "false"), ("win_volume", "0.8")]);
        let s = [scene(1, vec![game()], vec![Do::set("win_dnd", "true"), Do::set("win_volume", "0.3")])];
        let mut e = Engine::default();
        assert!(step!(e, pc, &s, &Facts::default(), 0).is_empty());
        let ops = step!(e, pc, &s, &playing_game(), 100);
        assert_eq!(ops.last(), Some(&Op::Say("S1".into(), true)));
        assert_eq!((pc.get("win_dnd"), pc.get("win_volume")), ("true".into(), "0.3".into()));
        // Nothing more while it's on, and a short gap isn't an end.
        assert!(step!(e, pc, &s, &playing_game(), 200).is_empty());
        assert!(step!(e, pc, &s, &Facts::default(), 300).is_empty());
        assert!(e.waiting());
        assert!(step!(e, pc, &s, &playing_game(), 302).is_empty());
        assert!(!e.waiting());
        step!(e, pc, &s, &Facts::default(), 400);
        step!(e, pc, &s, &Facts::default(), 405);
        assert_eq!((pc.get("win_dnd"), pc.get("win_volume")), ("false".into(), "0.8".into()));
        assert_eq!(e, Engine::default());
    }

    #[test]
    fn leaves_what_was_changed_by_hand() {
        let pc = Pc::new(&[("win_volume", "0.8")]);
        let s = [scene(1, vec![game()], vec![Do::set("win_volume", "0.3")])];
        let mut e = Engine::default();
        step!(e, pc, &s, &playing_game(), 0);
        pc.put("win_volume", "0.5");
        step!(e, pc, &s, &Facts::default(), 100);
        step!(e, pc, &s, &Facts::default(), 110);
        assert_eq!(pc.get("win_volume"), "0.5");
        assert_eq!(e, Engine::default());
        // Read back a little off, it's still the scene's.
        step!(e, pc, &s, &playing_game(), 200);
        pc.put("win_volume", "0.2999");
        step!(e, pc, &s, &Facts::default(), 300);
        step!(e, pc, &s, &Facts::default(), 310);
        assert_eq!(pc.get("win_volume"), "0.5");
    }

    #[test]
    fn the_latest_scene_wins_and_hands_back() {
        let pc = Pc::new(&[("win_brightness", "90")]);
        let s = [
            scene(1, vec![game()], vec![Do::set("win_brightness", "60")]),
            scene(2, vec![When::Mic], vec![Do::set("win_brightness", "20")]),
        ];
        let mut e = Engine::default();
        let (g, both) = (playing_game(), Facts { mic: true, ..playing_game() });
        step!(e, pc, &s, &g, 0);
        step!(e, pc, &s, &both, 100);
        assert_eq!(pc.get("win_brightness"), "20");
        // The one under it ends first: nothing to see.
        let mic = Facts { mic: true, ..Default::default() };
        step!(e, pc, &s, &mic, 200);
        step!(e, pc, &s, &mic, 210);
        assert_eq!(pc.get("win_brightness"), "20");
        step!(e, pc, &s, &both, 300);
        assert_eq!(pc.get("win_brightness"), "60", "came on last");
        step!(e, pc, &s, &mic, 400);
        step!(e, pc, &s, &mic, 410);
        assert_eq!(pc.get("win_brightness"), "20");
        step!(e, pc, &s, &Facts::default(), 500);
        step!(e, pc, &s, &Facts::default(), 510);
        assert_eq!(pc.get("win_brightness"), "90");
    }

    #[test]
    fn by_hand() {
        let pc = Pc::new(&[("win_dnd", "false")]);
        let s = [scene(1, vec![game()], vec![Do::set("win_dnd", "true")])];
        let mut e = Engine::default();
        // Off by hand while its game runs: it stays off until the next game.
        step!(e, pc, &s, &playing_game(), 0);
        turn!(e, pc, &s[0], false, 100);
        assert_eq!(pc.get("win_dnd"), "false");
        assert!(step!(e, pc, &s, &playing_game(), 102).is_empty());
        step!(e, pc, &s, &Facts::default(), 200);
        step!(e, pc, &s, &Facts::default(), 210);
        step!(e, pc, &s, &playing_game(), 300);
        assert_eq!(pc.get("win_dnd"), "true");
        // On by hand: the game ending doesn't end it.
        turn!(e, pc, &s[0], true, 310);
        step!(e, pc, &s, &Facts::default(), 400);
        step!(e, pc, &s, &Facts::default(), 410);
        assert!(e.is_on(1));
        turn!(e, pc, &s[0], false, 500);
        assert_eq!(pc.get("win_dnd"), "false");
    }

    #[test]
    fn a_quick_off_puts_back_what_reads_late() {
        // Wi-Fi still reads on a moment after it was turned off.
        let pc = Pc::new(&[("win_wifi", "true")]);
        let s = scene(1, vec![], vec![Do::set("win_wifi", "false")]);
        let mut e = Engine::default();
        let read = |k: &str| pc.0.borrow().get(k).cloned();
        assert_eq!(e.turn(&s, true, 0, &read)[0], Op::Set("win_wifi".into(), "false".into()));
        assert_eq!(e.turn(&s, false, 2, &read)[0], Op::Set("win_wifi".into(), "true".into()));
    }

    #[test]
    fn moments_run_once() {
        let pc = Pc::new(&[("win_volume", "0.8")]);
        let at = When::At { at: 8 * 60, days: WEEKDAYS };
        let web = Do::Web { url: "example.com".into() };
        let s = [scene(1, vec![at], vec![Do::set("win_volume", "0.4"), web.clone()])];
        let mut e = Engine::default();
        // 1970-01-05 was a Monday.
        let monday = 4 * 1440;
        let at = |m: i64, before: i64, weekday: u32| Facts { now: monday + m, before: monday + before, weekday, ..Default::default() };
        assert!(step!(e, pc, &s, &at(479, 478, 0), 0).is_empty());
        let ops = step!(e, pc, &s, &at(480, 479, 0), 60);
        assert_eq!(ops, vec![Op::Set("win_volume".into(), "0.4".into()), Op::Run(web), Op::Say("S1".into(), true)]);
        assert!(!e.is_on(1));
        assert!(step!(e, pc, &s, &at(481, 480, 0), 120).is_empty());
        assert_eq!(pc.get("win_volume"), "0.4");
        // Asleep over it: soon after is fine, hours after isn't. Not at the weekend.
        assert!(!step!(e, pc, &s, &at(1440 + 485, 1000, 1), 180).is_empty());
        assert!(step!(e, pc, &s, &at(1440 + 486, 1440 + 485, 1), 240).is_empty());
        assert!(step!(e, pc, &s, &at(2 * 1440 + 600, 2 * 1440 + 10, 2), 300).is_empty());
        assert!(step!(e, pc, &s, &at(5 * 1440 + 480, 5 * 1440 + 479, 5), 360).is_empty());
    }

    #[test]
    fn hours_run_past_midnight() {
        let night = When::Hours { from: 22 * 60, to: 7 * 60, days: 1 << 4 };
        let at = |m: i64, weekday: u32| Facts { now: m, weekday, ..Default::default() };
        assert!(night.met(&at(23 * 60, 4)));
        assert!(night.met(&at(6 * 60, 5)), "Friday's night is Saturday's morning");
        assert!(!night.met(&at(6 * 60, 4)));
        assert!(!night.met(&at(23 * 60, 5)));
        assert!(!night.met(&at(7 * 60, 5)));
        let day = When::Hours { from: 9 * 60, to: 17 * 60, days: EVERY_DAY };
        assert!(day.met(&at(9 * 60, 0)) && !day.met(&at(17 * 60, 0)));
    }

    #[test]
    fn all_or_any() {
        let mut s = scene(1, vec![When::Mic, When::Camera], vec![]);
        let mic = Facts { mic: true, ..Default::default() };
        assert!(!s.met(&mic));
        s.any = true;
        assert!(s.met(&mic) && !s.met(&Facts::default()));
        s.when.clear();
        assert!(!s.met(&mic));
    }

    #[test]
    fn edits_apply_to_a_scene_that_is_on() {
        let pc = Pc::new(&[("win_dnd", "false"), ("win_volume", "0.8")]);
        let mut s = vec![scene(1, vec![game()], vec![Do::set("win_dnd", "true")])];
        let mut e = Engine::default();
        step!(e, pc, &s, &playing_game(), 0);
        s[0].does = vec![Do::set("win_volume", "0.2")];
        let ops = e.sync(&s, 100, &|k| pc.0.borrow().get(k).cloned());
        pc.run(ops);
        assert_eq!((pc.get("win_dnd"), pc.get("win_volume")), ("false".into(), "0.2".into()));
        // Its switch goes off: it ends.
        s[0].auto = false;
        let ops = e.sync(&s, 200, &|k| pc.0.borrow().get(k).cloned());
        pc.run(ops);
        assert_eq!(pc.get("win_volume"), "0.8");
        assert_eq!(e, Engine::default());
        // Deleted while it's on.
        s[0].auto = true;
        step!(e, pc, &s, &playing_game(), 300);
        let ops = e.sync(&[], 400, &|k| pc.0.borrow().get(k).cloned());
        pc.run(ops);
        assert_eq!(pc.get("win_volume"), "0.8");
        assert_eq!(e, Engine::default());
    }

    #[test]
    fn survives_a_restart() {
        let pc = Pc::new(&[("win_dnd", "false")]);
        let open = Do::Web { url: "example.com".into() };
        let s = [scene(1, vec![game()], vec![Do::set("win_dnd", "true"), open.clone()])];
        let mut e = Engine::default();
        step!(e, pc, &s, &playing_game(), 0);
        let saved = serde_json::to_string(&e).unwrap();
        // After an update: nothing happens again.
        let mut again: Engine = serde_json::from_str(&saved).unwrap();
        assert!(step!(again, pc, &s, &playing_game(), 100).is_empty());
        // With the PC: its page opens again, and Do not disturb still goes back to off.
        let mut boot: Engine = serde_json::from_str(&saved).unwrap();
        boot.fresh();
        assert!(step!(boot, pc, &s, &playing_game(), 100).contains(&Op::Run(open)));
        step!(boot, pc, &s, &Facts::default(), 200);
        step!(boot, pc, &s, &Facts::default(), 210);
        assert_eq!(pc.get("win_dnd"), "false");
        // With the PC, but the game's gone: put back straight away.
        pc.put("win_dnd", "true");
        let mut boot: Engine = serde_json::from_str(&saved).unwrap();
        boot.fresh();
        step!(boot, pc, &s, &Facts::default(), 100);
        assert_eq!(pc.get("win_dnd"), "false");
    }

    #[test]
    fn keeps_changes_when_told_to() {
        let pc = Pc::new(&[("win_dnd", "false"), ("win_volume", "0.8")]);
        let mut s = [scene(1, vec![game()], vec![Do::set("win_volume", "0.3")])];
        s[0].restore = false;
        let mut e = Engine::default();
        step!(e, pc, &s, &playing_game(), 0);
        assert!(e.is_on(1));
        step!(e, pc, &s, &Facts::default(), 100);
        step!(e, pc, &s, &Facts::default(), 110);
        assert_eq!(pc.get("win_volume"), "0.3");
        // By hand, with nothing to put back, it's a button.
        s[0].when.clear();
        assert!(s[0].once());
        turn!(e, pc, &s[0], true, 200);
        assert!(!e.is_on(1));
    }

    #[test]
    fn dashboard_layout_goes_back() {
        // The package isn't up, so its layout can't be read: back to the main one.
        let pc = Pc::new(&[]);
        let s = [scene(1, vec![game()], vec![Do::Layout { name: "Racing".into() }, Do::Screen { on: true }])];
        let mut e = Engine::default();
        step!(e, pc, &s, &playing_game(), 0);
        assert_eq!((pc.get(LAYOUT), pc.get(SCREEN)), ("Racing".into(), "true".into()));
        step!(e, pc, &s, &Facts::default(), 100);
        step!(e, pc, &s, &Facts::default(), 110);
        assert_eq!((pc.get(LAYOUT), pc.get(SCREEN)), ("main".into(), "false".into()));
    }
}
