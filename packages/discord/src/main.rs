//! Discord's cards for Cascade's widgets panel, over Discord's own local
//! RPC (the `discord-ipc-N` pipe the Discord app opens): whether you're
//! muted or deafened, who's in your voice call and who's talking, with
//! rows that mute, deafen or leave. Optional: friends as they come online,
//! if Discord lets your app have the `relationships.read` scope.
//!
//! Signs in with an application you make on Discord's developer site
//! (RPC is open to an app's owner and its testers): Discord asks you once,
//! in its own window, then the token is kept encrypted (`kit::seal`).
//! The pipe is local; discord.com is only reached to sign in.

#![windows_subsystem = "windows"]

use std::time::{Duration, Instant};

use kit::{fmt, http, time, Card, Ctx, Row, Service};
use serde_json::{json, Value};

const REDIRECT: &str = "http://localhost";
const VOICE: [&str; 3] = ["rpc", "rpc.voice.read", "rpc.voice.write"];

// ------------------------------------------------------------------ pipe --

#[cfg(windows)]
mod pipe {
    use std::fs::File;
    use std::io::{Read, Write};
    use std::os::windows::io::AsRawHandle;

    use windows_sys::Win32::System::Pipes::PeekNamedPipe;

    pub struct Pipe(File);

    impl Pipe {
        /// Discord's pipe (it may be any of 0 to 9).
        pub fn open() -> Option<Pipe> {
            (0..10).find_map(|n| {
                let name = format!(r"\\.\pipe\discord-ipc-{n}");
                std::fs::OpenOptions::new().read(true).write(true).open(name).ok().map(Pipe)
            })
        }

        pub fn send(&mut self, op: u32, body: &[u8]) -> bool {
            let mut frame = Vec::with_capacity(8 + body.len());
            frame.extend_from_slice(&op.to_le_bytes());
            frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
            frame.extend_from_slice(body);
            self.0.write_all(&frame).is_ok()
        }

        fn waiting(&self) -> Option<u32> {
            let mut avail = 0u32;
            // SAFETY: the handle is this pipe's, open for as long as `self`.
            let ok = unsafe {
                PeekNamedPipe(
                    self.0.as_raw_handle() as _,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    &mut avail,
                    std::ptr::null_mut(),
                )
            };
            (ok != 0).then_some(avail)
        }

        /// The next frame if one has come (never waits for one to start):
        /// Ok(None) when there's nothing yet, Err when the pipe closed.
        pub fn next(&mut self) -> Result<Option<(u32, Vec<u8>)>, ()> {
            let avail = self.waiting().ok_or(())?;
            if avail < 8 {
                return Ok(None);
            }
            let mut head = [0u8; 8];
            self.0.read_exact(&mut head).map_err(|_| ())?;
            let op = u32::from_le_bytes([head[0], head[1], head[2], head[3]]);
            let len = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as usize;
            if len > 4 << 20 {
                return Err(());
            }
            let mut body = vec![0u8; len];
            self.0.read_exact(&mut body).map_err(|_| ())?;
            Ok(Some((op, body)))
        }
    }
}

#[cfg(not(windows))]
mod pipe {
    pub struct Pipe;

    impl Pipe {
        pub fn open() -> Option<Pipe> {
            None
        }
        pub fn send(&mut self, _op: u32, _body: &[u8]) -> bool {
            false
        }
        pub fn next(&mut self) -> Result<Option<(u32, Vec<u8>)>, ()> {
            Err(())
        }
    }
}

use pipe::Pipe;

// ----------------------------------------------------------------- state --

#[derive(Clone, Debug, PartialEq)]
enum Phase {
    /// Discord isn't open (or its pipe closed).
    Closed,
    /// Waiting for Discord's hello.
    Hello,
    /// Needs you to press Connect (Discord then asks you to allow it).
    NeedAuth,
    /// Discord is asking you.
    Asking,
    Signing,
    Ready,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Member {
    id: String,
    name: String,
    mute: bool,
    deaf: bool,
    speaking: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Friend {
    id: String,
    name: String,
    status: String,
    activity: String,
    since: u64,
}

struct Discord {
    pipe: Option<Pipe>,
    next_try: Instant,
    nonce: u64,
    phase: Phase,
    /// Why it's not working (shown on the card), if it isn't.
    note: String,
    /// The note is fixed in Set up (a wrong ID or secret).
    note_setup: bool,
    client_id: String,
    me: String,
    mute: bool,
    deaf: bool,
    /// Voice settings read at least once (pop-ups only for changes after).
    known: bool,
    channel: Option<(String, String)>,
    members: Vec<Member>,
    friends: Vec<Friend>,
    /// Friends asked for in the last sign-in, and Discord said no to them.
    friends_asked: bool,
    friends_denied: bool,
    dirty: bool,
}

impl Default for Discord {
    fn default() -> Self {
        Discord {
            pipe: None,
            next_try: Instant::now(),
            nonce: 0,
            phase: Phase::Closed,
            note: String::new(),
            note_setup: false,
            client_id: String::new(),
            me: String::new(),
            mute: false,
            deaf: false,
            known: false,
            channel: None,
            members: Vec::new(),
            friends: Vec::new(),
            friends_asked: false,
            friends_denied: false,
            dirty: true,
        }
    }
}

/// What's kept from a sign-in.
fn saved_token(client_id: &str) -> Option<(String, String, u64)> {
    let v: Value = serde_json::from_str(&kit::seal::load("token")?).ok()?;
    (v["client_id"] == client_id).then(|| {
        (
            v["access_token"].as_str().unwrap_or("").to_string(),
            v["refresh_token"].as_str().unwrap_or("").to_string(),
            v["expires_at"].as_u64().unwrap_or(0),
        )
    })
}

fn keep_token(client_id: &str, v: &Value) -> Option<String> {
    let access = v["access_token"].as_str()?.to_string();
    let kept = json!({
        "client_id": client_id,
        "access_token": access,
        "refresh_token": v["refresh_token"].as_str().unwrap_or(""),
        "expires_at": time::now() + v["expires_in"].as_u64().unwrap_or(604_800),
    });
    kit::seal::store("token", &kept.to_string());
    Some(access)
}

/// Swaps an authorisation code or a refresh token for a token.
fn exchange(client_id: &str, secret: &str, grant: (&str, &str)) -> Result<Value, String> {
    let (kind, value) = grant;
    let field = if kind == "refresh_token" { "refresh_token" } else { "code" };
    let base = format!(
        "client_id={}&client_secret={}&grant_type={kind}&{field}={}",
        http::escape(client_id),
        http::escape(secret),
        http::escape(value)
    );
    let h = [("Content-Type", "application/x-www-form-urlencoded"), ("User-Agent", "Cascade")];
    let url = "https://discord.com/api/oauth2/token";
    let with_redirect = format!("{base}&redirect_uri={}", http::escape(REDIRECT));
    let body = if kind == "refresh_token" { base.clone() } else { with_redirect };
    match http::post_json(url, &h, body.as_bytes()) {
        Ok(v) => Ok(v),
        // Some apps want no redirect at all for an RPC code: try once without.
        Err(http::Error::Status(400, why)) if kind != "refresh_token" && why.contains("redirect") => {
            http::post_json(url, &h, base.as_bytes()).map_err(|e| why_not(&e))
        }
        Err(e) => Err(why_not(&e)),
    }
}

fn why_not(e: &http::Error) -> String {
    match e {
        http::Error::Offline => "Can't reach discord.com to sign in.".into(),
        http::Error::Status(401, _) => "Discord turned the client secret down. Check it in Set up.".into(),
        http::Error::Status(400, why) if why.contains("invalid_client") => {
            "Discord turned the Application ID or secret down. Check them in Set up.".into()
        }
        http::Error::Status(400, why) if why.contains("redirect") => {
            "Add http://localhost under OAuth2 > Redirects for your app, then Connect again.".into()
        }
        http::Error::Status(s, _) => format!("Discord answered {s} when signing in."),
        http::Error::Bad(why) => format!("Discord sent something unexpected ({why})."),
    }
}

/// A person's name as the call shows it: their nickname there, else theirs.
fn name_of(v: &Value) -> String {
    let u = &v["user"];
    [&v["nick"], &u["global_name"], &u["username"]]
        .into_iter()
        .find_map(|n| n.as_str().filter(|s| !s.is_empty()))
        .unwrap_or("Someone")
        .to_string()
}

fn member_of(v: &Value) -> Member {
    let s = &v["voice_state"];
    let on = |k: &str| s[k].as_bool().unwrap_or(false);
    Member {
        id: v["user"]["id"].as_str().unwrap_or("").to_string(),
        name: name_of(v),
        mute: on("mute") || on("self_mute") || on("suppress"),
        deaf: on("deaf") || on("self_deaf"),
        speaking: false,
    }
}

impl Discord {
    fn send(&mut self, cmd: &str, args: Value, evt: Option<&str>) {
        self.nonce += 1;
        let mut v = json!({ "cmd": cmd, "args": args, "nonce": self.nonce.to_string() });
        if let Some(e) = evt {
            v["evt"] = json!(e);
        }
        let Some(p) = self.pipe.as_mut() else { return };
        if !p.send(1, v.to_string().as_bytes()) {
            self.closed();
        }
    }

    fn closed(&mut self) {
        self.pipe = None;
        if self.phase != Phase::Closed {
            self.phase = Phase::Closed;
            self.channel = None;
            self.members.clear();
            self.known = false;
            self.dirty = true;
        }
        self.next_try = Instant::now() + Duration::from_secs(10);
    }

    fn problem(&mut self, text: impl Into<String>, setup: bool) {
        self.note = text.into();
        self.note_setup = setup;
        self.dirty = true;
    }

    /// Asks Discord to let this app in (Discord shows its own prompt).
    fn authorize(&mut self, ctx: &Ctx) {
        let mut scopes: Vec<&str> = VOICE.to_vec();
        self.friends_asked = ctx.opt("friends") == "true" && !self.friends_denied;
        if self.friends_asked {
            scopes.push("relationships.read");
        }
        self.phase = Phase::Asking;
        self.note.clear();
        self.dirty = true;
        let id = self.client_id.clone();
        self.send("AUTHORIZE", json!({ "client_id": id, "scopes": scopes }), None);
    }

    fn authenticate(&mut self, ctx: &Ctx) {
        let Some((access, refresh, until)) = saved_token(&self.client_id) else {
            self.phase = Phase::NeedAuth;
            self.dirty = true;
            return;
        };
        let access = if time::now() + 3600 > until && !refresh.is_empty() {
            match exchange(&self.client_id, ctx.opt("client_secret"), ("refresh_token", &refresh)) {
                Ok(v) => keep_token(&self.client_id, &v).unwrap_or(access),
                Err(_) => access,
            }
        } else {
            access
        };
        self.phase = Phase::Signing;
        self.send("AUTHENTICATE", json!({ "access_token": access }), None);
    }

    /// Signed in: reads what there is, and asks to be told of changes.
    fn ready(&mut self, data: &Value) {
        self.phase = Phase::Ready;
        self.me = data["user"]["id"].as_str().unwrap_or("").to_string();
        self.note.clear();
        self.dirty = true;
        self.send("GET_VOICE_SETTINGS", json!({}), None);
        self.send("SUBSCRIBE", json!({}), Some("VOICE_SETTINGS_UPDATE"));
        self.send("SUBSCRIBE", json!({}), Some("VOICE_CHANNEL_SELECT"));
        self.send("GET_SELECTED_VOICE_CHANNEL", json!({}), None);
        let granted = data["scopes"]
            .as_array()
            .is_some_and(|s| s.iter().any(|x| x == "relationships.read" || x == "relationships_read"));
        if granted {
            self.send("SUBSCRIBE", json!({}), Some("RELATIONSHIP_UPDATE"));
        } else if self.friends_asked {
            self.friends_denied = true;
        }
    }

    fn set_channel(&mut self, data: &Value) {
        let old = self.channel.as_ref().map(|c| c.0.clone());
        let new = data["id"].as_str().map(String::from);
        if old != new {
            for evt in
                ["VOICE_STATE_CREATE", "VOICE_STATE_UPDATE", "VOICE_STATE_DELETE", "SPEAKING_START", "SPEAKING_STOP"]
            {
                if let Some(o) = &old {
                    self.send("UNSUBSCRIBE", json!({ "channel_id": o }), Some(evt));
                }
                if let Some(n) = &new {
                    self.send("SUBSCRIBE", json!({ "channel_id": n }), Some(evt));
                }
            }
        }
        self.channel = new.map(|id| (id, data["name"].as_str().unwrap_or("Voice").to_string()));
        self.members = data["voice_states"].as_array().map(|a| a.iter().map(member_of).collect()).unwrap_or_default();
        self.dirty = true;
    }

    fn voice_settings(&mut self, data: &Value, ctx: &Ctx) {
        let (mute, deaf) = (data["mute"].as_bool().unwrap_or(false), data["deaf"].as_bool().unwrap_or(false));
        if self.known && ctx.opt("popups") != "false" {
            let say = if deaf != self.deaf {
                Some(if deaf { "Deafened on Discord" } else { "Undeafened on Discord" })
            } else if mute != self.mute {
                Some(if mute { "Muted on Discord" } else { "Unmuted on Discord" })
            } else {
                None
            };
            if let Some(s) = say {
                kit::popup("info", s);
            }
        }
        self.known = true;
        if (mute, deaf) != (self.mute, self.deaf) {
            self.mute = mute;
            self.deaf = deaf;
            self.dirty = true;
        }
    }

    fn friend(&mut self, data: &Value, ctx: &Ctx) {
        // Friends only (type 1); anything else, or 0 (removed), drops them.
        let id = data["user"]["id"].as_str().unwrap_or("").to_string();
        let status = data["presence"]["status"].as_str().unwrap_or("offline").to_string();
        let was = self.friends.iter().position(|f| f.id == id);
        if data["type"].as_u64() != Some(1) || status == "offline" {
            if let Some(i) = was {
                self.friends.remove(i);
                self.dirty = true;
            }
            return;
        }
        let activity = data["presence"]["activity"]["name"].as_str().unwrap_or("").to_string();
        let name = name_of(data);
        let came = was.is_none();
        if let Some(i) = was {
            self.friends.remove(i);
        }
        if came && ctx.opt("popups") != "false" && status == "online" {
            kit::popup("info", &format!("{name} is online on Discord"));
        }
        self.friends.insert(0, Friend { id, name, status, activity, since: time::now() });
        self.friends.truncate(30);
        self.dirty = true;
    }

    fn on_frame(&mut self, op: u32, body: &[u8], ctx: &Ctx) {
        let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
        match op {
            // Close: a wrong Application ID comes this way.
            2 => {
                let msg = v["message"].as_str().unwrap_or("Discord closed the connection.").to_string();
                let code = v["code"].as_u64().unwrap_or(0);
                self.closed();
                if code == 4000 || msg.to_ascii_lowercase().contains("client id") {
                    self.problem("Discord didn't know that Application ID. Check it in Set up.", true);
                    self.next_try = Instant::now() + Duration::from_secs(60);
                }
                return;
            }
            3 => {
                if let Some(p) = self.pipe.as_mut() {
                    p.send(4, body);
                }
                return;
            }
            1 => {}
            _ => return,
        }
        let (cmd, evt, data) = (v["cmd"].as_str().unwrap_or(""), v["evt"].as_str().unwrap_or(""), &v["data"]);
        let failed = evt == "ERROR";
        match (cmd, evt) {
            ("DISPATCH", "READY") => self.authenticate(ctx),
            ("AUTHORIZE", _) if failed => {
                let msg = data["message"].as_str().unwrap_or("").to_string();
                if self.friends_asked && msg.to_ascii_lowercase().contains("scope") {
                    // Discord won't give this app friends: ask again without.
                    self.friends_denied = true;
                    self.authorize(ctx);
                    return;
                }
                self.phase = Phase::NeedAuth;
                let fix = msg.to_ascii_lowercase().contains("client") || msg.to_ascii_lowercase().contains("tester");
                let text = if msg.contains("cancel") || msg.contains("denied") {
                    "You said no in Discord. Press Connect to ask again.".to_string()
                } else if msg.is_empty() {
                    "Discord didn't let it in.".to_string()
                } else {
                    format!("Discord said: {msg}")
                };
                self.problem(text, fix);
            }
            ("AUTHORIZE", _) => {
                let code = data["code"].as_str().unwrap_or("").to_string();
                self.phase = Phase::Signing;
                self.dirty = true;
                match exchange(&self.client_id, ctx.opt("client_secret"), ("authorization_code", &code)) {
                    Ok(t) => match keep_token(&self.client_id, &t) {
                        Some(access) => self.send("AUTHENTICATE", json!({ "access_token": access }), None),
                        None => {
                            self.phase = Phase::NeedAuth;
                            self.problem("Discord didn't give a token.", false);
                        }
                    },
                    Err(why) => {
                        self.phase = Phase::NeedAuth;
                        let setup = why.contains("Set up") || why.contains("Redirects");
                        self.problem(why, setup);
                    }
                }
            }
            ("AUTHENTICATE", _) if failed => {
                // The kept token's no good any more: sign in again.
                kit::seal::forget("token");
                self.phase = Phase::NeedAuth;
                self.problem("Discord wants you to connect again.", false);
            }
            ("AUTHENTICATE", _) => self.ready(data),
            ("GET_VOICE_SETTINGS" | "SET_VOICE_SETTINGS", _) if !failed => self.voice_settings(data, ctx),
            ("SET_VOICE_SETTINGS", _) => {
                let msg = data["message"].as_str().unwrap_or("Discord didn't change it.").to_string();
                self.problem(msg, false);
            }
            ("GET_SELECTED_VOICE_CHANNEL" | "SELECT_VOICE_CHANNEL", _) if !failed => {
                if data.is_object() {
                    self.set_channel(data);
                } else {
                    self.set_channel(&json!({}));
                }
            }
            ("DISPATCH", "VOICE_SETTINGS_UPDATE") => self.voice_settings(data, ctx),
            ("DISPATCH", "VOICE_CHANNEL_SELECT") => {
                let now = data["channel_id"].as_str().map(String::from);
                if now != self.channel.as_ref().map(|c| c.0.clone()) {
                    if now.is_some() {
                        self.send("GET_SELECTED_VOICE_CHANNEL", json!({}), None);
                    } else {
                        self.set_channel(&json!({}));
                    }
                }
            }
            ("DISPATCH", "VOICE_STATE_CREATE" | "VOICE_STATE_UPDATE") => {
                let m = member_of(data);
                match self.members.iter_mut().find(|x| x.id == m.id) {
                    Some(x) => {
                        let speaking = x.speaking;
                        *x = Member { speaking, ..m };
                    }
                    None => self.members.push(m),
                }
                self.dirty = true;
            }
            ("DISPATCH", "VOICE_STATE_DELETE") => {
                let id = data["user"]["id"].as_str().unwrap_or("");
                self.members.retain(|m| m.id != id);
                self.dirty = true;
            }
            ("DISPATCH", "SPEAKING_START" | "SPEAKING_STOP") => {
                let on = evt == "SPEAKING_START";
                let id = data["user_id"].as_str().unwrap_or("");
                if let Some(m) = self.members.iter_mut().find(|m| m.id == id) {
                    if m.speaking != on {
                        m.speaking = on;
                        self.dirty = true;
                    }
                }
            }
            ("DISPATCH", "RELATIONSHIP_UPDATE") => self.friend(data, ctx),
            _ => {}
        }
    }

    fn voice_card(&self) -> Card {
        let title = self.channel.as_ref().map_or("Discord".to_string(), |c| c.1.clone());
        let mut card = Card { title, ..Default::default() };
        match self.phase {
            Phase::Closed | Phase::Hello => {
                card.empty = "Discord isn't open".into();
                return self.noted(card);
            }
            Phase::NeedAuth => {
                card.rows.push(
                    Row::new("Connect to Discord").under("Discord asks you to allow it").icon("E71B").action("connect"),
                );
                return self.noted(card);
            }
            Phase::Asking => {
                card.empty = "Allow it in Discord's window".into();
                return card;
            }
            Phase::Signing => {
                card.empty = "Signing in\u{2026}".into();
                return card;
            }
            Phase::Ready => {}
        }
        card.badge = if self.deaf {
            "Deafened".into()
        } else if self.mute {
            "Muted".into()
        } else {
            String::new()
        };
        card.tone = if self.mute || self.deaf { "bad".into() } else { String::new() };
        card.rows.push(
            Row::new("Microphone")
                .icon(if self.mute || self.deaf { "EC54" } else { "E720" })
                .value(if self.mute || self.deaf { "Muted" } else { "On" })
                .tone(if self.mute || self.deaf { "bad" } else { "good" })
                .action("mute"),
        );
        card.rows.push(
            Row::new("Sound")
                .icon("E7F6")
                .value(if self.deaf { "Deafened" } else { "On" })
                .tone(if self.deaf { "bad" } else { "" })
                .action("deaf"),
        );
        if self.channel.is_none() {
            card.sub = "Not in a voice call".into();
            return self.noted(card);
        }
        let mut people: Vec<&Member> = self.members.iter().collect();
        people.sort_by_key(|m| (!m.speaking, m.id != self.me, m.name.to_lowercase()));
        for m in people.iter().take(8) {
            let state = if m.speaking {
                "Talking"
            } else if m.deaf {
                "Deafened"
            } else if m.mute {
                "Muted"
            } else {
                ""
            };
            let name = if m.id == self.me { format!("{} (you)", m.name) } else { m.name.clone() };
            let mut r = Row::new(name).icon(if m.speaking { "E995" } else { "E77B" }).value(state);
            r = r.tone(if m.speaking {
                "good"
            } else if m.mute || m.deaf {
                "bad"
            } else {
                ""
            });
            card.rows.push(r);
        }
        card.sub = format!("{} in the call", self.members.len());
        card.rows.push(Row::new("Leave call").icon("E711").action("leave"));
        self.noted(card)
    }

    fn friends_card(&self, ctx: &Ctx) -> Card {
        let mut card = Card { title: "Discord friends".into(), ..Default::default() };
        if ctx.opt("friends") != "true" {
            card.empty = "Turn on Friends coming online in Set up".into();
            return card;
        }
        if self.phase != Phase::Ready {
            return self.voice_card_note(card);
        }
        if self.friends_denied {
            card.error =
                "Discord didn't let your app see friends. It only allows that for apps it has approved.".into();
            return card;
        }
        card.rows = self
            .friends
            .iter()
            .take(10)
            .map(|f| {
                let what = if f.activity.is_empty() { f.status.clone() } else { format!("Playing {}", f.activity) };
                Row::new(&f.name)
                    .under(format!("{what} \u{b7} {}", fmt::ago(f.since)))
                    .icon("E77B")
                    .tone(if f.status == "online" { "good" } else { "warn" })
            })
            .collect();
        card.empty = "Friends who come online show here".into();
        card
    }

    fn voice_card_note(&self, mut card: Card) -> Card {
        card.empty = match self.phase {
            Phase::Closed | Phase::Hello => "Discord isn't open".into(),
            _ => "Connect on the Discord call card first".into(),
        };
        card
    }

    fn noted(&self, mut card: Card) -> Card {
        if !self.note.is_empty() {
            if card.rows.is_empty() {
                card.error = self.note.clone();
                card.setup = self.note_setup;
            } else {
                card.sub = self.note.clone();
            }
        }
        card
    }
}

impl Service for Discord {
    fn every(&self) -> u64 {
        // Nothing to fetch: the cards are sent as things change.
        600
    }

    fn options_changed(&mut self, ctx: &Ctx) {
        let id = ctx.opt("client_id").to_string();
        if id != self.client_id {
            self.client_id = id;
            self.friends_denied = false;
            self.note.clear();
            self.closed();
            self.next_try = Instant::now();
        }
        self.dirty = true;
    }

    fn read(&mut self, widget: &str, ctx: &Ctx) -> Card {
        if ctx.opt("client_id").is_empty() || ctx.opt("client_secret").is_empty() {
            return Card::problem("Make a Discord application and add its ID and secret in Set up.", true);
        }
        match widget {
            "voice" => self.voice_card(),
            "friends" => self.friends_card(ctx),
            _ => Card::default(),
        }
    }

    fn click(&mut self, _widget: &str, action: &str, ctx: &Ctx) -> bool {
        match action {
            "connect" => {
                if self.pipe.is_none() {
                    self.next_try = Instant::now();
                    self.problem("Open Discord first.", false);
                } else {
                    self.authorize(ctx);
                }
            }
            "mute" if self.phase == Phase::Ready => {
                // Unmuting while deafened undeafens too, as Discord's own button does.
                let args =
                    if self.deaf { json!({ "deaf": false, "mute": false }) } else { json!({ "mute": !self.mute }) };
                self.send("SET_VOICE_SETTINGS", args, None);
            }
            "deaf" if self.phase == Phase::Ready => {
                self.send("SET_VOICE_SETTINGS", json!({ "deaf": !self.deaf }), None)
            }
            "leave" if self.phase == Phase::Ready => {
                self.send("SELECT_VOICE_CHANNEL", json!({ "channel_id": null }), None)
            }
            _ => {}
        }
        self.dirty = true;
        false
    }

    fn tick(&mut self, ctx: &Ctx) -> Vec<(String, Card)> {
        if self.client_id.is_empty() || ctx.opt("client_secret").is_empty() {
            return Vec::new();
        }
        if self.pipe.is_none() && Instant::now() >= self.next_try {
            match Pipe::open() {
                Some(mut p) => {
                    let hello = json!({ "v": 1, "client_id": self.client_id }).to_string();
                    if p.send(0, hello.as_bytes()) {
                        self.pipe = Some(p);
                        self.phase = Phase::Hello;
                        self.dirty = true;
                    } else {
                        self.closed();
                    }
                }
                None => self.closed(),
            }
        }
        // Everything Discord has said since last time.
        for _ in 0..64 {
            let Some(p) = self.pipe.as_mut() else { break };
            match p.next() {
                Ok(Some((op, body))) => self.on_frame(op, &body, ctx),
                Ok(None) => break,
                Err(()) => {
                    self.closed();
                    break;
                }
            }
        }
        if !self.dirty {
            return Vec::new();
        }
        self.dirty = false;
        let mut out = vec![("voice".to_string(), self.read("voice", ctx))];
        if ctx.on("friends") {
            out.push(("friends".to_string(), self.read("friends", ctx)));
        }
        out
    }
}

fn main() {
    kit::run(Discord::default());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> Ctx {
        let mut c = Ctx::default();
        c.opts.insert("client_id".into(), "1".into());
        c.opts.insert("client_secret".into(), "s".into());
        c.opts.insert("popups".into(), "false".into());
        c
    }

    fn frame(d: &mut Discord, v: Value) {
        d.on_frame(1, v.to_string().as_bytes(), &ctx());
    }

    #[test]
    fn calls_list_who_is_in_them() {
        let mut d = Discord { phase: Phase::Ready, me: "1".into(), ..Default::default() };
        frame(
            &mut d,
            json!({"cmd": "GET_SELECTED_VOICE_CHANNEL", "data": {"id": "9", "name": "Squad", "voice_states": [
                {"nick": null, "user": {"id": "1", "username": "me", "global_name": "Me"}, "voice_state": {"self_mute": true}},
                {"nick": "Sam", "user": {"id": "2", "username": "sam1"}, "voice_state": {}}
            ]}}),
        );
        frame(&mut d, json!({"cmd": "DISPATCH", "evt": "SPEAKING_START", "data": {"user_id": "2"}}));
        frame(&mut d, json!({"cmd": "GET_VOICE_SETTINGS", "data": {"mute": true, "deaf": false}}));
        let c = d.voice_card();
        assert_eq!(c.title, "Squad");
        assert_eq!(c.badge, "Muted");
        assert_eq!(c.rows[0].action, "mute");
        assert_eq!(c.rows[2].text, "Sam");
        assert_eq!(c.rows[2].value, "Talking");
        assert_eq!(c.rows[3].text, "Me (you)");
        assert_eq!(c.rows[3].value, "Muted");
        assert_eq!(c.rows.last().unwrap().action, "leave");
        frame(&mut d, json!({"cmd": "DISPATCH", "evt": "VOICE_STATE_DELETE", "data": {"user": {"id": "2"}}}));
        assert_eq!(d.members.len(), 1);
        frame(&mut d, json!({"cmd": "DISPATCH", "evt": "VOICE_CHANNEL_SELECT", "data": {"channel_id": null}}));
        assert_eq!(d.voice_card().sub, "Not in a voice call");
    }

    #[test]
    fn friends_come_and_go() {
        let mut d = Discord { phase: Phase::Ready, ..Default::default() };
        let c = ctx();
        d.friend(&json!({"type": 1, "user": {"id": "5", "username": "kim"}, "presence": {"status": "online", "activity": {"name": "Minecraft"}}}), &c);
        assert_eq!(d.friends[0].activity, "Minecraft");
        d.friend(&json!({"type": 1, "user": {"id": "5"}, "presence": {"status": "offline"}}), &c);
        assert!(d.friends.is_empty());
        d.friend(&json!({"type": 5, "user": {"id": "6"}, "presence": {"status": "online"}}), &c);
        assert!(d.friends.is_empty());
    }

    #[test]
    fn closed_discord_says_so() {
        let d = Discord::default();
        assert_eq!(d.voice_card().empty, "Discord isn't open");
        let d = Discord { phase: Phase::NeedAuth, ..Default::default() };
        assert_eq!(d.voice_card().rows[0].action, "connect");
    }
}
