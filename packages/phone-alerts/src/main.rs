//! Phone alerts: an Android phone's notifications in Cascade's notch (see
//! package.json and docs/packages.md).
//!
//! The phone runs KDE Connect, a free and open app that passes its
//! notifications on over your own network. This is the PC's end of it, in
//! KDE Connect's own protocol: it finds the phone (`find`), connects to it
//! (`link`), pairs once, and then
//! - shows each new notification in the notch (`kit::notify`), with the
//!   app's icon, a reply box where the phone's has one, and its buttons,
//! - passes back what's done with it: a reply, a button, or dismissing it,
//!   which dismisses it on the phone,
//! - takes it away when it goes from the phone,
//! - keeps a card in the widgets panel: the phone, its battery and what's
//!   on it now.
//!
//! Nothing listens on the network: the PC makes every connection.

#![windows_subsystem = "windows"]

mod find;
mod link;
mod note;
mod proto;
mod store;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use kit::{fmt, time, Card, Ctx, Did, Note, Row, Said};
use serde_json::json;

use find::{Browse, Found};
use link::{Link, Me, Peer};
use note::Alert;
use proto::Packet;
use store::Phone;

const GET_APP: &str = "https://play.google.com/store/apps/details?id=org.kde.kdeconnect_tp";
/// How long a pairing waits for its answer (KDE Connect's own).
const PAIR_FOR: Duration = Duration::from_secs(30);
/// How far apart the two clocks may be for pairing, in seconds (KDE Connect's own).
const CLOCKS: i64 = 1800;

enum Ev {
    Cascade(Said),
    Net(link::Event),
    Found(Found),
    /// A notification's icon came (or didn't): it can be shown.
    Ready(Box<Alert>),
}

/// A pairing being asked for.
struct Ask {
    /// By this PC, or by the phone.
    ours: bool,
    /// When (Unix seconds): part of the code.
    at: i64,
    until: Instant,
}

/// A phone that's connected.
struct Live {
    n: u32,
    peer: Peer,
    link: Arc<Link>,
    paired: bool,
    ask: Option<Ask>,
    /// Its battery: percent, and whether it's charging.
    battery: Option<(i64, bool)>,
    /// What it had was asked for: asked again at the first (in case it wasn't
    /// ready), and what it hasn't named by the second is gone from it.
    again: Option<Instant>,
    settled: Option<Instant>,
}

impl Live {
    fn code(&self, me: &Me) -> String {
        let at = self.ask.as_ref().map_or(0, |a| a.at);
        proto::cert_parts(&me.cert).map_or(String::new(), |(_, key)| proto::code(&key, &self.peer.key, at))
    }
}

struct App {
    me: Me,
    ctx: Ctx,
    tx: Sender<Ev>,
    phones: Vec<Phone>,
    links: HashMap<String, Live>,
    /// Connections being made: where to, by their number.
    dials: HashMap<u32, SocketAddr>,
    /// When each address was last tried.
    tried: HashMap<SocketAddr, Instant>,
    next: u32,
    found: HashMap<String, Found>,
    /// Devices the notch has already offered to pair.
    offered: Vec<String>,
    browse: Option<Browse>,
    browsed: Option<Instant>,
    /// What's on the phones, newest first.
    alerts: Vec<Alert>,
    seq: u64,
    card: Option<Card>,
}

fn main() {
    let (tx, rx) = mpsc::channel();
    let cascade = kit::listen();
    let t = tx.clone();
    std::thread::spawn(move || {
        for s in cascade {
            if t.send(Ev::Cascade(s)).is_err() {
                return;
            }
        }
    });
    let name = std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_default();
    let name = Some(proto::clean_name(&name)).filter(|n| !n.is_empty()).unwrap_or("Windows PC".into());
    let Some(me) = store::me(&name) else {
        kit::popup("problem", "Phone alerts couldn't make its certificate");
        return;
    };
    let mut app = App {
        me,
        ctx: Ctx::default(),
        tx,
        phones: store::phones(),
        links: HashMap::new(),
        dials: HashMap::new(),
        tried: HashMap::new(),
        next: 0,
        found: HashMap::new(),
        offered: Vec::new(),
        browse: None,
        browsed: None,
        alerts: Vec::new(),
        seq: 0,
        card: None,
    };
    store::tidy_icons();
    // Cascade's first lines (the options) come before anything's done with them.
    let mut begun = false;
    let mut due = Instant::now() + Duration::from_millis(300);
    loop {
        match rx.recv_timeout(due.saturating_duration_since(Instant::now())) {
            Ok(Ev::Cascade(Said::Quit)) | Err(RecvTimeoutError::Disconnected) => break,
            Ok(ev) => app.hear(ev),
            Err(RecvTimeoutError::Timeout) => {}
        }
        // A pairing just asked for is watched more closely.
        if begun && app.busy() {
            due = due.min(Instant::now() + Duration::from_millis(500));
        }
        if Instant::now() >= due {
            begun = true;
            app.work();
            due = Instant::now() + if app.busy() { Duration::from_millis(500) } else { Duration::from_secs(5) };
        }
        app.show_card();
    }
    for l in app.links.values() {
        l.link.close();
    }
}

impl App {
    /// Something here is about to be due (a pairing's end, a second ask).
    fn busy(&self) -> bool {
        self.links.values().any(|l| l.ask.is_some() || l.again.is_some() || l.settled.is_some())
    }

    /// Any phone may connect, not only the paired ones: none is paired, or
    /// another is being looked for.
    fn open(&self) -> bool {
        self.phones.is_empty() || self.ctx.opt("more") == "true"
    }

    fn hear(&mut self, ev: Ev) {
        match ev {
            Ev::Cascade(s) => self.cascade(s),
            Ev::Found(f) => {
                if f.id != self.me.id && (f.kind == "phone" || f.kind == "smartphone" || f.kind == "tablet") {
                    // It's just said it's there: worth trying again now.
                    self.tried.remove(&f.addr);
                    self.found.insert(f.id.clone(), f);
                    self.dial_due();
                }
            }
            Ev::Net(e) => self.net(e),
            Ev::Ready(a) => self.arrive(*a),
        }
    }

    fn cascade(&mut self, s: Said) {
        match s {
            Said::Option(k, v) => {
                self.ctx.opts.insert(k, v);
            }
            Said::Refresh(_) => {
                self.card = None;
                self.tried.clear();
                self.browse = None;
                self.browsed = None;
                self.work();
            }
            Said::Widgets(w) => {
                self.ctx.placed = w;
                self.card = None;
            }
            Said::Panel(open) => self.ctx.open = open,
            Said::Click(_, action) => {
                let (verb, arg) = action.split_once(':').unwrap_or((&action, ""));
                match verb {
                    "pair" => self.pair(arg),
                    "stop" => self.unpair(arg, "Pairing stopped"),
                    // Out of the notch again, to read it all or reply.
                    "show" => {
                        if let Some(a) = self.alerts.iter().find(|a| a.name == arg) {
                            kit::notify(&Note { urgent: true, ..a.note(self.ctx.opt("show")) });
                        }
                    }
                    "clear" => {
                        for name in self.alerts.iter().map(|a| a.name.clone()).collect::<Vec<_>>() {
                            self.dismiss(&name);
                        }
                    }
                    _ => {}
                }
            }
            Said::Noted(id, did) => self.noted(&id, did),
            Said::Power(p) => match p.as_str() {
                "sleep" | "shutdown" => kit::power_done(),
                // Whatever was connected isn't any more.
                "wake" => {
                    for l in self.links.values() {
                        l.link.close();
                    }
                    self.tried.clear();
                    self.browse = None;
                    self.browsed = None;
                }
                _ => {}
            },
            _ => {}
        }
    }

    /// What was done with a notification in Cascade.
    fn noted(&mut self, id: &str, did: Did) {
        if let Some(phone) = id.strip_prefix("pair:") {
            let phone = phone.to_string();
            match did {
                Did::Action(a) if a == "Pair" => self.pair(&phone),
                Did::Dismiss if self.links.get(&phone).is_some_and(|l| l.ask.is_some()) => self.unpair(&phone, ""),
                _ => {}
            }
            return;
        }
        let Some(i) = self.alerts.iter().position(|a| a.name == id) else { return };
        match did {
            Did::Open => {}
            Did::Dismiss => self.dismiss(id),
            Did::Reply(text) => {
                let a = &mut self.alerts[i];
                let who = if a.title.is_empty() { a.app.clone() } else { a.title.clone() };
                let ok = self.links.get(&a.phone).is_some_and(|l| {
                    l.link.send(proto::NOTIFICATION_REPLY, json!({ "requestReplyId": a.reply, "message": text }))
                });
                if ok {
                    // The phone shows it with your reply in it: not news.
                    a.hush = Some(Instant::now());
                    kit::popup("done", &format!("Reply sent to {who}"));
                } else {
                    kit::popup("problem", &format!("Couldn't reply to {who}: the phone isn't connected"));
                }
            }
            Did::Action(action) => {
                let a = &mut self.alerts[i];
                a.hush = Some(Instant::now());
                let ok = self.links.get(&a.phone).is_some_and(|l| {
                    l.link.send(proto::NOTIFICATION_ACTION, json!({ "key": a.key, "action": action }))
                });
                // A sign-in code's Copy button: wanted here, not on the phone.
                if let Some(code) = note::code_in(&action) {
                    if copy(&code) {
                        kit::popup("done", "Code copied");
                    }
                } else if !ok {
                    kit::popup("problem", "Couldn't do that: the phone isn't connected");
                }
            }
        }
    }

    fn dismiss(&mut self, name: &str) {
        let Some(i) = self.alerts.iter().position(|a| a.name == name) else { return };
        let a = self.alerts.remove(i);
        kit::unnotify(&a.name);
        if let Some(l) = self.links.get(&a.phone) {
            l.link.send(proto::NOTIFICATION_REQUEST, json!({ "cancel": a.key }));
        }
    }

    // -------------------------------------------------------- connecting --

    fn work(&mut self) {
        let now = Instant::now();
        let mut late = Vec::new();
        for (id, l) in &mut self.links {
            if l.ask.as_ref().is_some_and(|a| a.until <= now) {
                late.push(id.clone());
            }
            if l.again.is_some_and(|t| t <= now) {
                l.again = None;
                l.link.send(proto::NOTIFICATION_REQUEST, json!({ "request": true }));
            }
            if l.settled.is_some_and(|t| t <= now) {
                l.settled = None;
                // What it had before and hasn't named since has gone from it.
                self.alerts.retain(|a| {
                    let gone = a.stale && a.phone == *id;
                    if gone {
                        kit::unnotify(&a.name);
                    }
                    !gone
                });
            }
        }
        for id in late {
            self.unpair(&id, "Pairing timed out");
        }
        // Looking takes a search of the network: only while a phone's wanted,
        // and started afresh now and then in case an answer was missed.
        let wanted = self.open() || self.phones.iter().any(|p| !self.links.contains_key(&p.id));
        if !wanted {
            self.browse = None;
            self.browsed = None;
        } else if self.browsed.is_none_or(|t| t.elapsed() > Duration::from_secs(120)) {
            self.browse = None;
            let (tx, rx) = mpsc::channel();
            let out = self.tx.clone();
            self.browse = Browse::start(tx);
            self.browsed = Some(now);
            if self.browse.is_some() {
                std::thread::spawn(move || {
                    for f in rx {
                        if out.send(Ev::Found(f)).is_err() {
                            return;
                        }
                    }
                });
            }
        }
        self.dial_due();
    }

    /// Connects to every phone that's wanted and due another try.
    fn dial_due(&mut self) {
        let mut list: Vec<(SocketAddr, Option<String>)> = Vec::new();
        for p in self.phones.iter().filter(|p| !self.links.contains_key(&p.id)) {
            // Where it says it is now, or else where it was last.
            if let Some(a) = self.found.get(&p.id).map(|f| f.addr).or(p.addr) {
                list.push((a, Some(p.id.clone())));
            }
        }
        if self.open() {
            for f in self.found.values().filter(|f| f.protocol >= proto::VERSION && !self.links.contains_key(&f.id)) {
                list.push((f.addr, Some(f.id.clone())));
            }
        }
        let given = self.ctx.opt("address");
        let given = given.parse().ok().or_else(|| given.parse().ok().map(|ip| SocketAddr::new(ip, proto::PORT)));
        if let Some(a) = given.filter(|a| !self.links.values().any(|l| l.link.addr.ip() == a.ip())) {
            if self.open() || self.phones.iter().any(|p| !self.links.contains_key(&p.id)) {
                list.push((a, None));
            }
        }
        for (addr, to) in list {
            let waiting = self.tried.get(&addr).is_some_and(|t| t.elapsed() < Duration::from_secs(30));
            if waiting || self.dials.values().any(|a| *a == addr) || !proto::PORTS.contains(&addr.port()) {
                continue;
            }
            self.tried.insert(addr, Instant::now());
            self.next += 1;
            self.dials.insert(self.next, addr);
            let (tx, rx) = mpsc::channel();
            let out = self.tx.clone();
            std::thread::spawn(move || {
                for e in rx {
                    if out.send(Ev::Net(e)).is_err() {
                        return;
                    }
                }
            });
            link::dial(self.next, addr, to, &self.me, tx);
        }
    }

    fn net(&mut self, e: link::Event) {
        match e {
            link::Event::Up { n, peer, link } => {
                self.dials.remove(&n);
                let id = peer.id.clone();
                let open = self.open();
                let known = self.phones.iter_mut().find(|p| p.id == id);
                let paired = known.is_some();
                match known {
                    // The same id with another certificate isn't the phone that was paired.
                    Some(p) if p.cert != peer.cert => {
                        kit::log(&format!("{} has another certificate than when it was paired: turned away", p.name));
                        link.close();
                        return;
                    }
                    Some(p) => {
                        if p.addr != Some(link.addr) || p.name != peer.name {
                            p.addr = Some(link.addr);
                            p.name = peer.name.clone();
                            store::keep_phones(&self.phones);
                        }
                    }
                    None if !open => {
                        link.close();
                        return;
                    }
                    None => {}
                }
                kit::log(&format!("connected to {} ({})", peer.name, if paired { "paired" } else { "not paired" }));
                let mut live = Live { n, peer, link, paired, ask: None, battery: None, again: None, settled: None };
                if paired {
                    self.ask_all(&id, &mut live);
                } else if self.phones.is_empty() && !self.offered.contains(&id) {
                    self.offered.push(id.clone());
                    kit::notify(&Note {
                        id: format!("pair:{id}"),
                        app: "Phone alerts".into(),
                        title: format!("{} is here", live.peer.name),
                        text: "Pair it to see its notifications in the notch.".into(),
                        actions: vec!["Pair".into()],
                        ..Default::default()
                    });
                }
                if let Some(old) = self.links.insert(id, live) {
                    old.link.close();
                }
            }
            link::Event::Packet { n, packet } => {
                let Some(id) = self.links.iter().find(|(_, l)| l.n == n).map(|(id, _)| id.clone()) else { return };
                self.packet(&id, packet);
            }
            link::Event::Down { n, addr, why } => {
                self.dials.remove(&n);
                let id = self.links.iter().find(|(_, l)| l.n == n).map(|(id, _)| id.clone());
                if let Some(l) = id.and_then(|id| self.links.remove(&id)) {
                    kit::log(&format!("{} disconnected", l.peer.name));
                    if l.ask.is_some() || !l.paired {
                        kit::unnotify(&format!("pair:{}", l.peer.id));
                    }
                    // Tried again soon, but not at once: it may only be leaving.
                    self.tried.insert(addr, Instant::now() - Duration::from_secs(20).min(boot()));
                } else if let Some(why) = why {
                    // A phone that's away says the same every time: once will do.
                    if self.found.values().any(|f| f.addr == addr) {
                        kit::log(&format!("couldn't connect to {addr}: {why}"));
                    }
                }
            }
        }
    }

    /// Asks a phone for what's on it, now and once more in a while.
    fn ask_all(&mut self, id: &str, l: &mut Live) {
        for a in self.alerts.iter_mut().filter(|a| a.phone == id) {
            a.stale = true;
        }
        l.link.send(proto::NOTIFICATION_REQUEST, json!({ "request": true }));
        l.again = Some(Instant::now() + Duration::from_secs(4));
        l.settled = Some(Instant::now() + Duration::from_secs(12));
    }

    fn packet(&mut self, id: &str, p: Packet) {
        let Some(l) = self.links.get_mut(id) else { return };
        match p.kind.as_str() {
            proto::PAIR => self.pairing(id, p),
            // Nothing else counts from a phone that isn't paired.
            _ if !l.paired => {}
            proto::BATTERY => {
                l.battery =
                    p.number("currentCharge").filter(|c| (0..=100).contains(c)).map(|c| (c, p.flag("isCharging")));
            }
            proto::NOTIFICATION if p.flag("isCancel") => {
                self.seq += 1;
                let key = p.text("id");
                let key = key.strip_prefix("org.kde.kdeconnect_tp::").unwrap_or(&key);
                self.alerts.retain(|a| {
                    let gone = a.phone == id && a.key == key;
                    if gone {
                        kit::unnotify(&a.name);
                    }
                    !gone
                });
            }
            proto::NOTIFICATION => {
                self.seq += 1;
                let Some(mut a) = Alert::read(id, self.seq, &p) else { return };
                let icon = store::icon(&p.text("payloadHash"));
                match (icon, p.payload) {
                    (Some(path), _) if path.is_file() => a.icon = Some(path),
                    // Its icon is fetched first (a moment on the same Wi-Fi).
                    (Some(path), Some((size, port))) => {
                        let (me, cert, ip) = (self.me.clone(), l.peer.cert.clone(), l.link.addr.ip());
                        let out = self.tx.clone();
                        std::thread::spawn(move || {
                            if link::fetch(ip, port, size, &me, &cert, &path).is_ok() {
                                a.icon = Some(path);
                            }
                            let _ = out.send(Ev::Ready(Box::new(a)));
                        });
                        return;
                    }
                    _ => {}
                }
                self.arrive(a);
            }
            _ => {}
        }
    }

    /// A notification from the phone, new or changed: listed, and out of
    /// the notch if it's news.
    fn arrive(&mut self, mut a: Alert) {
        if !self.links.get(&a.phone).is_some_and(|l| l.paired) {
            return;
        }
        let old = self.alerts.iter().position(|o| o.phone == a.phone && o.key == a.key);
        let old = match old {
            // One that came while this one's icon was fetched stands.
            Some(i) if self.alerts[i].seq > a.seq => return,
            Some(i) => Some(self.alerts.remove(i)),
            None => None,
        };
        // Its icon only comes the first time; another of the app's will do.
        if a.icon.is_none() {
            a.icon = old
                .as_ref()
                .and_then(|o| o.icon.clone())
                .or_else(|| self.alerts.iter().find(|o| o.app == a.app).and_then(|o| o.icon.clone()));
        }
        let news = a.news(old.as_ref()) && !note::quiet(self.ctx.opt("mute"), &a.app);
        match &old {
            Some(o) => {
                a.name = o.name.clone();
                a.hush = o.hush;
                a.listed = o.listed;
            }
            None => {
                self.next += 1;
                a.name = format!("n{}", self.next);
            }
        }
        // What was already on the phone is on the widget, not in Cascade's
        // list: only what comes while it's connected goes there.
        if news || a.listed {
            a.listed = true;
            kit::notify(&Note { silent: !news, ..a.note(self.ctx.opt("show")) });
        }
        // Changed, not new: it keeps its place in time.
        self.alerts.push(a);
        self.alerts.sort_by_key(|a| std::cmp::Reverse(a.at));
        for a in self.alerts.drain(self.alerts.len().min(60)..) {
            if a.listed {
                kit::unnotify(&a.name);
            }
        }
    }

    // ----------------------------------------------------------- pairing --

    /// Pairs with a connected phone: asks it, or says yes if it asked.
    fn pair(&mut self, id: &str) {
        let Some(l) = self.links.get_mut(id).filter(|l| !l.paired) else {
            kit::unnotify(&format!("pair:{id}"));
            return;
        };
        match &l.ask {
            Some(a) if a.ours => {}
            Some(_) => {
                if l.link.send(proto::PAIR, json!({ "pair": true })) {
                    self.paired(id);
                }
            }
            None => {
                let at = time::now() as i64;
                l.link.send(proto::PAIR, json!({ "pair": true, "timestamp": at }));
                l.ask = Some(Ask { ours: true, at, until: Instant::now() + PAIR_FOR });
                kit::notify(&Note {
                    id: format!("pair:{id}"),
                    app: "Phone alerts".into(),
                    title: format!("Accept on {}", l.peer.name),
                    text: format!("Check that it shows the same code: {}", l.code(&self.me)),
                    urgent: true,
                    ..Default::default()
                });
            }
        }
    }

    /// The phone asked to pair, said yes, or no.
    fn pairing(&mut self, id: &str, p: Packet) {
        let Some(l) = self.links.get_mut(id) else { return };
        if !p.flag("pair") {
            if l.paired || l.ask.is_some() {
                let why = if l.paired { "is no longer paired" } else { "said no to pairing" };
                let why = format!("{} {why}", l.peer.name);
                self.forget(id);
                kit::popup("info", &why);
            }
            return;
        }
        if l.ask.as_ref().is_some_and(|a| a.ours) {
            self.paired(id);
            return;
        }
        if l.ask.is_some() {
            return;
        }
        let at = p.number("timestamp").unwrap_or(0);
        if (at - time::now() as i64).abs() > CLOCKS {
            l.link.send(proto::PAIR, json!({ "pair": false }));
            let text = format!("Couldn't pair with {}: its clock and this PC's don't agree", l.peer.name);
            kit::popup("problem", &text);
            return;
        }
        if l.paired {
            // It forgot this PC and is asking afresh.
            self.forget(id);
        }
        let Some(l) = self.links.get_mut(id) else { return };
        l.ask = Some(Ask { ours: false, at, until: Instant::now() + PAIR_FOR });
        kit::notify(&Note {
            id: format!("pair:{id}"),
            app: "Phone alerts".into(),
            title: format!("{} wants to pair", l.peer.name),
            text: format!("Check that it shows the same code: {}", l.code(&self.me)),
            actions: vec!["Pair".into()],
            urgent: true,
            ..Default::default()
        });
    }

    fn paired(&mut self, id: &str) {
        let Some(mut l) = self.links.remove(id) else { return };
        l.ask = None;
        l.paired = true;
        self.phones.retain(|p| p.id != id);
        self.phones.push(Phone {
            id: id.to_string(),
            name: l.peer.name.clone(),
            cert: l.peer.cert.clone(),
            addr: Some(l.link.addr),
        });
        if !store::keep_phones(&self.phones) {
            kit::log("couldn't keep the pairing: it will have to be paired again next time");
        }
        kit::unnotify(&format!("pair:{id}"));
        kit::popup("done", &format!("Paired with {}", l.peer.name));
        self.ask_all(id, &mut l);
        self.links.insert(id.to_string(), l);
        // The others were only connected to be paired.
        if !self.open() {
            for o in self.links.values().filter(|o| !o.paired) {
                o.link.close();
            }
        }
    }

    /// Ends a pairing that's being asked for, saying `why` in the notch.
    fn unpair(&mut self, id: &str, why: &str) {
        let Some(l) = self.links.get(id).filter(|l| l.ask.is_some()) else { return };
        l.link.send(proto::PAIR, json!({ "pair": false }));
        self.forget(id);
        if !why.is_empty() {
            kit::popup("info", why);
        }
    }

    /// A phone isn't paired (any more): what came from it goes.
    fn forget(&mut self, id: &str) {
        kit::unnotify(&format!("pair:{id}"));
        if let Some(l) = self.links.get_mut(id) {
            l.ask = None;
            l.paired = false;
            l.again = None;
            l.settled = None;
            l.battery = None;
        }
        self.alerts.retain(|a| {
            if a.phone == id {
                kit::unnotify(&a.name);
            }
            a.phone != id
        });
        if self.phones.iter().any(|p| p.id == id) {
            self.phones.retain(|p| p.id != id);
            store::keep_phones(&self.phones);
        }
    }

    // -------------------------------------------------------------- card --

    fn show_card(&mut self) {
        // (With the panel closed, once is enough: it's sent again as it opens.)
        if !self.ctx.on("phone") || (!self.ctx.open && self.card.is_some()) {
            return;
        }
        let c = self.make_card();
        if self.card.as_ref() != Some(&c) {
            kit::send("phone", &c);
            self.card = Some(c);
        }
    }

    fn make_card(&self) -> Card {
        let mut c = Card { title: "Phone alerts".into(), ..Default::default() };
        // Pairing comes first: it's waited for.
        for (id, l) in self.links.iter().filter(|(_, l)| !l.paired) {
            match &l.ask {
                Some(a) => {
                    let text = if a.ours {
                        format!("Accept on {}", l.peer.name)
                    } else {
                        format!("{} wants to pair", l.peer.name)
                    };
                    let row = Row::new(text).under(format!("Same code on both? {}", l.code(&self.me)));
                    c.rows.push(if a.ours { row } else { row.value("Pair").action(format!("pair:{id}")) });
                    c.rows.push(Row::new("Cancel").action(format!("stop:{id}")));
                }
                None => c.rows.push(
                    Row::new(l.peer.name.clone()).under("Not paired yet").value("Pair").action(format!("pair:{id}")),
                ),
            }
        }
        let old = |f: &&Found| f.protocol < proto::VERSION && !self.links.contains_key(&f.id);
        for f in self.found.values().filter(old).filter(|_| self.open()) {
            c.rows.push(Row::new(f.name.clone()).under("Update KDE Connect on it to pair").url(GET_APP));
        }
        if self.phones.is_empty() {
            if c.rows.is_empty() {
                c.rows.push(Row::new("Get KDE Connect").under("Install it on your phone and open it").url(GET_APP));
                c.sub = "Looking for your phone on this network".into();
            }
            return c;
        }
        let here: Vec<&Live> = self.links.values().filter(|l| l.paired).collect();
        match here.first() {
            Some(l) => {
                c.title = l.peer.name.clone();
                c.sub = match l.battery {
                    Some((b, true)) => format!("Connected \u{b7} {b}%, charging"),
                    Some((b, false)) => format!("Connected \u{b7} {b}%"),
                    None => "Connected".into(),
                };
            }
            None => {
                c.title = self.phones[0].name.clone();
                c.sub = "Not connected".into();
            }
        }
        if !self.alerts.is_empty() {
            c.badge = self.alerts.len().to_string();
        }
        let show = self.ctx.opt("show");
        // Twelve rows at most, the last of them Clear all.
        let room = 11usize.saturating_sub(c.rows.len());
        for a in self.alerts.iter().take(room) {
            let n = a.note(show);
            let sub = if n.text.is_empty() { n.app } else { format!("{} \u{b7} {}", n.app, n.text.replace('\n', " ")) };
            let text = if n.title.is_empty() { a.app.clone() } else { n.title };
            c.rows.push(Row::new(text).under(sub).value(fmt::ago(a.at)).action(format!("show:{}", a.name)));
        }
        if self.alerts.len() > 1 && !here.is_empty() {
            c.rows.push(Row::new("Clear all").action("clear"));
        }
        c.empty = if here.is_empty() {
            "It connects by itself on the same Wi-Fi"
        } else {
            "Nothing new. If nothing ever comes, allow KDE Connect to read notifications on the phone"
        }
        .into();
        c
    }
}

/// How long this PC has been up, near enough: an `Instant` can't go back past it.
fn boot() -> Duration {
    (0..=20).rev().map(Duration::from_secs).find(|d| Instant::now().checked_sub(*d).is_some()).unwrap_or_default()
}

/// Puts `text` on the clipboard.
#[cfg(windows)]
fn copy(text: &str) -> bool {
    use windows_sys::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
    use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    const CF_UNICODETEXT: u32 = 13;
    let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
    // SAFETY: the block is as big as what's copied into it, and is the
    // clipboard's once it's set.
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return false;
        }
        EmptyClipboard();
        let block = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2);
        let at = if block.is_null() { std::ptr::null_mut() } else { GlobalLock(block) as *mut u16 };
        let mut ok = false;
        if !at.is_null() {
            std::ptr::copy_nonoverlapping(wide.as_ptr(), at, wide.len());
            GlobalUnlock(block);
            ok = !SetClipboardData(CF_UNICODETEXT, block).is_null();
        }
        CloseClipboard();
        ok
    }
}

#[cfg(not(windows))]
fn copy(_: &str) -> bool {
    false
}
