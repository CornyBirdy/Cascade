//! Steam's cards for Cascade's widgets panel: friends online and what
//! they're playing, your recent games with a Play button, downloads and
//! updates in progress on this PC, and wishlist games on sale.
//!
//! Downloads come from Steam's own files on this PC (each library's
//! `appmanifest_<id>.acf`), so that card never goes online. Friends and
//! recent games need a Web API key the user makes; the wishlist and its
//! prices are public and need none. Like every package, it only goes online
//! while the panel is open (see `kit::run`). A download under way is also a
//! row in the open notch.

#![windows_subsystem = "windows"]

mod vdf;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use kit::{fmt, http, Card, Ctx, Job, Jobs, Row, Service};
use serde_json::{json, Value};

const API: &str = "https://api.steampowered.com";
/// A SteamID64 is this plus the 32-bit account number.
const BASE_ID: u64 = 76_561_197_960_265_728;

/// Something kept until it's `max` old.
struct Kept<T> {
    at: Instant,
    max: Duration,
    what: T,
}

impl<T: Clone> Kept<T> {
    fn new(what: T, secs: u64) -> Kept<T> {
        Kept { at: Instant::now(), max: Duration::from_secs(secs), what }
    }
    fn fresh(k: &Option<Kept<T>>) -> Option<T> {
        k.as_ref().filter(|k| k.at.elapsed() < k.max).map(|k| k.what.clone())
    }
}

/// A game downloading, updating or waiting to.
#[derive(Clone, Debug, PartialEq)]
struct Download {
    appid: u64,
    name: String,
    state: State,
    done: u64,
    total: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    Downloading,
    Paused,
    Waiting,
}

/// A game's `StateFlags` (Steam's EAppState) as what the card says, or None
/// when it's installed and up to date.
fn state_of(flags: u64) -> Option<State> {
    const UPDATE_REQUIRED: u64 = 2;
    const UPDATE_RUNNING: u64 = 256;
    const UPDATE_PAUSED: u64 = 512;
    const UPDATE_STARTED: u64 = 1024;
    // Validating, adding files, preallocating, downloading, staging, committing.
    const BUSY: u64 = 131_072 | 262_144 | 524_288 | 1_048_576 | 2_097_152 | 4_194_304;
    if flags & UPDATE_PAUSED != 0 {
        Some(State::Paused)
    } else if flags & (UPDATE_RUNNING | UPDATE_STARTED | BUSY) != 0 {
        Some(State::Downloading)
    } else if flags & UPDATE_REQUIRED != 0 {
        Some(State::Waiting)
    } else {
        None
    }
}

/// A game's manifest as a download, if it's in progress.
fn download_of(acf: &str) -> Option<Download> {
    let v = vdf::parse(acf);
    let app = v.get("AppState")?;
    let num = |k: &str| app.str(k).and_then(|s| s.trim().parse::<u64>().ok()).unwrap_or(0);
    let state = state_of(num("StateFlags"))?;
    // Downloaded bytes first; once they're in, what's being put in place.
    let (mut done, mut total) = (num("BytesDownloaded"), num("BytesToDownload"));
    if total == 0 || done >= total {
        let (d, t) = (num("BytesStaged"), num("BytesToStage"));
        if t > 0 {
            (done, total) = (d, t);
        }
    }
    Some(Download {
        appid: num("appid"),
        name: app.str("name").unwrap_or("A game").to_string(),
        state,
        done: done.min(total),
        total,
    })
}

/// Steam's own folder, where it keeps its settings and first library.
fn steam_dir() -> Option<PathBuf> {
    let p = reg::text(reg::USER, "Software\\Valve\\Steam", "SteamPath")
        .or_else(|| reg::text(reg::MACHINE, "SOFTWARE\\WOW6432Node\\Valve\\Steam", "InstallPath"))
        .map(|s| PathBuf::from(s.replace('/', "\\")))
        .unwrap_or_else(|| PathBuf::from("C:\\Program Files (x86)\\Steam"));
    p.is_dir().then_some(p)
}

/// Every library's `steamapps` folder (Steam's own first).
fn libraries(steam: &Path) -> Vec<PathBuf> {
    let mut out = vec![steam.join("steamapps")];
    if let Ok(text) = std::fs::read_to_string(steam.join("steamapps").join("libraryfolders.vdf")) {
        let v = vdf::parse(&text);
        if let Some(list) = v.get("libraryfolders") {
            for (_, lib) in list.entries() {
                if let Some(p) = lib.str("path") {
                    let apps = PathBuf::from(p).join("steamapps");
                    if !out.iter().any(|o| o.as_os_str().eq_ignore_ascii_case(apps.as_os_str())) {
                        out.push(apps);
                    }
                }
            }
        }
    }
    out
}

/// What's downloading or waiting to, read from every library on this PC.
fn downloads(libs: &[PathBuf]) -> Vec<Download> {
    let mut out = Vec::new();
    for lib in libs {
        let Ok(dir) = std::fs::read_dir(lib) else { continue };
        for e in dir.flatten() {
            let name = e.file_name();
            let name = name.to_string_lossy();
            if !(name.starts_with("appmanifest_") && name.ends_with(".acf")) {
                continue;
            }
            if let Some(d) = std::fs::read_to_string(e.path()).ok().as_deref().and_then(download_of) {
                out.push(d);
            }
        }
    }
    // Downloading first, then paused, then waiting.
    out.sort_by_key(|d| (d.state as u8, std::cmp::Reverse(d.total)));
    out
}

/// The account signed in to Steam on this PC: the one running now, or the
/// last to sign in.
fn local_account(steam: Option<&Path>) -> Option<u64> {
    if let Some(id) = reg::number(reg::USER, "Software\\Valve\\Steam\\ActiveProcess", "ActiveUser").filter(|&n| n > 0) {
        return Some(BASE_ID + id as u64);
    }
    let text = std::fs::read_to_string(steam?.join("config").join("loginusers.vdf")).ok()?;
    last_user(&text)
}

/// The user marked MostRecent in `loginusers.vdf` (or the only one there).
fn last_user(text: &str) -> Option<u64> {
    let v = vdf::parse(text);
    let users = v.get("users")?.entries();
    let pick = users.iter().find(|(_, u)| u.str("MostRecent") == Some("1")).or(users.first());
    pick.and_then(|(id, _)| id.parse().ok())
}

/// What the account option says: a SteamID64, or a custom URL name to look up.
#[derive(Debug, PartialEq)]
enum Account {
    Here,
    Id(u64),
    Name(String),
}

fn account_of(opt: &str) -> Account {
    let s = opt.trim().trim_end_matches('/');
    if s.is_empty() {
        return Account::Here;
    }
    let tail = s.rsplit('/').next().unwrap_or(s);
    if let Ok(id) = tail.parse::<u64>() {
        if id > BASE_ID {
            return Account::Id(id);
        }
    }
    let safe = tail.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').collect::<String>();
    if safe.is_empty() {
        Account::Here
    } else {
        Account::Name(safe)
    }
}

/// Hours as the card shows them: "45 min", "3.5 h", "1,204 h".
fn hours(minutes: u64) -> String {
    match minutes {
        0..60 => format!("{minutes} min"),
        60..6000 => format!("{:.1} h", minutes as f64 / 60.0).replace(".0 h", " h"),
        _ => format!("{} h", fmt::grouped((minutes / 60) as f64, 0)),
    }
}

fn bytes(b: u64) -> String {
    let b = b as f64;
    match b {
        x if x >= 1e9 => format!("{:.1} GB", x / 1e9),
        x if x >= 1e6 => format!("{:.0} MB", x / 1e6),
        x => format!("{:.0} KB", x / 1e3),
    }
}

/// A friend's `personastate` as words, and how the row sorts.
fn persona(state: u64) -> (&'static str, u8) {
    match state {
        1 => ("Online", 1),
        2 => ("Busy", 2),
        5 | 6 => ("Online", 1),
        3 => ("Away", 3),
        4 => ("Snoozing", 4),
        _ => ("Offline", 9),
    }
}

/// The friends card from GetPlayerSummaries' players: who's online, in a
/// game first.
fn friends_card(players: &[Value]) -> Card {
    let mut on: Vec<(u8, String, Row)> = players
        .iter()
        .filter_map(|p| {
            let (word, order) = persona(p["personastate"].as_u64().unwrap_or(0));
            if order == 9 {
                return None;
            }
            let name = p["personaname"].as_str().unwrap_or("").to_string();
            let game = p["gameextrainfo"].as_str().unwrap_or("");
            let row = Row::new(name.clone()).url(p["profileurl"].as_str().unwrap_or(""));
            Some(if game.is_empty() {
                (order, name, row.under(word).value(word).tone(if order == 1 { "" } else { "warn" }))
            } else {
                (0, name, row.under(game).value("In game").tone("good").icon("E7FC"))
            })
        })
        .collect();
    on.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase())));
    let playing = on.iter().filter(|r| r.0 == 0).count();
    Card {
        title: "Steam friends".into(),
        badge: if on.is_empty() { String::new() } else { format!("{} online", on.len()) },
        sub: if playing > 0 { format!("{playing} in a game") } else { String::new() },
        rows: on.into_iter().map(|r| r.2).collect(),
        empty: "None of your friends are online.".into(),
        link: "https://steamcommunity.com/my/friends".into(),
        ..Default::default()
    }
}

fn recent_card(games: &[Value], running: u64) -> Card {
    Card {
        title: "Recently played".into(),
        rows: games
            .iter()
            .map(|g| {
                let id = g["appid"].as_u64().unwrap_or(0);
                let two = g["playtime_2weeks"].as_u64().unwrap_or(0);
                let all = g["playtime_forever"].as_u64().unwrap_or(0);
                let row = Row::new(g["name"].as_str().unwrap_or("A game"))
                    .under(format!("{} past 2 weeks \u{b7} {} total", hours(two), hours(all)))
                    .action(format!("launch {id}"));
                if id == running && id != 0 {
                    row.value("Playing").tone("good").icon("E7FC")
                } else {
                    row.value("Play").icon("E768")
                }
            })
            .collect(),
        empty: "No games played in the last two weeks.".into(),
        link: "https://steamcommunity.com/my/games/?tab=recent".into(),
        ..Default::default()
    }
}

fn downloads_card(list: &[Download], speed: &HashMap<u64, f64>) -> Card {
    let busy = list.iter().filter(|d| d.state == State::Downloading).count();
    Card {
        title: "Steam downloads".into(),
        badge: if busy > 0 { format!("{busy} downloading") } else { String::new() },
        rows: list
            .iter()
            .take(8)
            .map(|d| {
                let pct = if d.total > 0 { d.done as f64 * 100.0 / d.total as f64 } else { 0.0 };
                let size = if d.total > 0 { format!("{} of {}", bytes(d.done), bytes(d.total)) } else { String::new() };
                let row = Row::new(d.name.clone());
                match d.state {
                    State::Downloading => {
                        let rate = speed
                            .get(&d.appid)
                            .filter(|&&s| s > 0.0)
                            .map(|&s| format!(" \u{b7} {}/s", bytes(s as u64)));
                        row.under(format!("{size}{}", rate.unwrap_or_default()))
                            .value(if d.total > 0 { format!("{pct:.0}%") } else { "Starting".into() })
                            .tone("good")
                            .icon("E896")
                    }
                    State::Paused => row
                        .under(if size.is_empty() { "Paused".into() } else { format!("Paused \u{b7} {size}") })
                        .value("Paused")
                        .tone("warn"),
                    State::Waiting => row.under("Waiting to update").value("Queued"),
                }
            })
            .collect(),
        empty: "Nothing downloading or waiting to update.".into(),
        ..Default::default()
    }
}

/// A download as a row in the open notch.
fn job_of(d: &Download, speed: Option<f64>) -> Job {
    let j = Job::new(format!("Downloading {}", d.name)).icon("E896").opens();
    if d.total == 0 {
        return j.note("Starting");
    }
    let share = d.done as f64 / d.total as f64;
    let rate = speed.filter(|&s| s >= 1000.0).map(|s| format!(" \u{b7} {}/s", bytes(s as u64))).unwrap_or_default();
    j.progress(share as f32).note(format!("{:.0}%{rate}", (share * 100.0).floor()))
}

/// A download whose bytes haven't moved for this long isn't shown in the
/// notch: Steam leaves its files saying so when it's closed, or waits its turn.
const STALLED: Duration = Duration::from_secs(180);

/// What Steam has part of on this PC (each library's `downloading` folder):
/// quick to read, so a new download is noticed soon after it starts.
fn parts(libs: &[PathBuf]) -> Vec<std::ffi::OsString> {
    let mut out: Vec<_> = libs
        .iter()
        .filter_map(|l| std::fs::read_dir(l.join("downloading")).ok())
        .flat_map(|d| d.flatten().map(|e| e.file_name()))
        .collect();
    out.sort();
    out
}

fn steam_running() -> bool {
    reg::number(reg::USER, "Software\\Valve\\Steam\\ActiveProcess", "pid").is_some_and(|p| p != 0)
}

/// A store item's price on sale: (now, before, percent off), or None when
/// it isn't on sale.
fn sale_of(item: &Value, cur: &str) -> Option<(String, String, u64)> {
    let best = &item["best_purchase_option"];
    let opt = if best.is_object() {
        best.clone()
    } else {
        item["purchase_options"].as_array()?.iter().max_by_key(|o| o["discount_pct"].as_u64().unwrap_or(0))?.clone()
    };
    let pct = opt["discount_pct"].as_u64().unwrap_or(0);
    if pct == 0 {
        return None;
    }
    let cents = |k: &str| opt[k].as_str().and_then(|s| s.parse::<f64>().ok()).or_else(|| opt[k].as_f64());
    let now = opt["formatted_final_price"]
        .as_str()
        .map(String::from)
        .or_else(|| cents("final_price_in_cents").map(|c| fmt::money(c / 100.0, cur)))?;
    let was = opt["formatted_original_price"]
        .as_str()
        .map(String::from)
        .or_else(|| cents("original_price_in_cents").map(|c| fmt::money(c / 100.0, cur)))
        .unwrap_or_default();
    Some((now, was, pct))
}

/// The store's currency for a region, for prices it sends only as cents.
fn currency_of(region: &str) -> &'static str {
    match region {
        "NZ" => "nzd",
        "US" => "usd",
        "GB" => "gbp",
        "CA" => "cad",
        "DE" => "eur",
        _ => "aud",
    }
}

fn wishlist_card(items: &[Value], wished: usize, cur: &str) -> Card {
    let mut sales: Vec<(u64, Row)> = items
        .iter()
        .filter_map(|it| {
            let (now, was, pct) = sale_of(it, cur)?;
            let id = it["appid"].as_u64().or_else(|| it["id"].as_u64()).unwrap_or(0);
            let name = it["name"].as_str().filter(|n| !n.is_empty()).map(String::from).unwrap_or(format!("App {id}"));
            let sub = if was.is_empty() { format!("-{pct}%") } else { format!("-{pct}% \u{b7} was {was}") };
            Some((
                pct,
                Row::new(name)
                    .under(sub)
                    .value(now)
                    .tone("good")
                    .url(format!("https://store.steampowered.com/app/{id}")),
            ))
        })
        .collect();
    sales.sort_by_key(|s| std::cmp::Reverse(s.0));
    Card {
        title: "Wishlist sales".into(),
        badge: if sales.is_empty() { String::new() } else { format!("{} on sale", sales.len()) },
        sub: format!("{wished} on your wishlist"),
        rows: sales.into_iter().map(|s| s.1).collect(),
        empty: "Nothing on your wishlist is on sale right now.".into(),
        link: "https://store.steampowered.com/wishlist/".into(),
        ..Default::default()
    }
}

#[derive(Default)]
struct Steam {
    steam: Option<PathBuf>,
    libs: Vec<PathBuf>,
    /// The account the cards are for, with the option it came from.
    account: Option<(String, u64)>,
    friends: Option<Kept<Vec<String>>>,
    players: Option<Kept<Card>>,
    recent: Option<Kept<Vec<Value>>>,
    wishlist: Option<Kept<Card>>,
    /// The last downloads read, when, and their bytes then for the speed.
    dl: Vec<Download>,
    dl_at: Option<Instant>,
    speed: HashMap<u64, f64>,
    dl_card: Option<Card>,
    /// The downloads in the notch, when each one's bytes last moved, and
    /// what Steam had part of when that was last looked at.
    jobs: Jobs,
    moved: HashMap<u64, Instant>,
    parts: Vec<std::ffi::OsString>,
    parts_at: Option<Instant>,
}

fn call(path: &str) -> Result<Value, http::Error> {
    http::get_json(&format!("{API}{path}"), &[("Accept", "application/json"), ("User-Agent", "Cascade")])
}

/// The error card for a failed Web API call.
fn problem(e: &http::Error, private: &str) -> Card {
    match e {
        // Steam answers 401 for something private and 403 for a bad key.
        http::Error::Status(401, _) => Card::problem(private, false),
        http::Error::Status(403, _) => {
            Card::problem("Steam turned the Web API key down. Copy it again from Steam's key page in Set up.", true)
        }
        e => Card::from_error(e, "Steam"),
    }
}

fn need_key() -> Card {
    Card::problem("Add a free Steam Web API key in Set up to see this.", true)
}

impl Steam {
    fn find_steam(&mut self) {
        if self.steam.is_none() {
            self.steam = steam_dir();
            self.libs = self.steam.as_deref().map(libraries).unwrap_or_default();
        }
    }

    /// The SteamID64 the cards are for.
    fn steamid(&mut self, ctx: &Ctx) -> Result<u64, Box<Card>> {
        let opt = ctx.opt("account").to_string();
        if let Some((o, id)) = &self.account {
            if *o == opt {
                return Ok(*id);
            }
        }
        let id = match account_of(&opt) {
            Account::Id(id) => id,
            Account::Here => {
                self.find_steam();
                local_account(self.steam.as_deref()).ok_or_else(|| {
                    Box::new(Card::problem("Couldn't tell which Steam account is yours. Sign in to Steam, or put your profile link in Set up.", true))
                })?
            }
            Account::Name(name) => {
                let key = ctx.opt("key");
                if key.is_empty() {
                    return Err(Box::new(need_key()));
                }
                let v = call(&format!(
                    "/ISteamUser/ResolveVanityURL/v1/?key={}&vanityurl={}",
                    http::escape(key),
                    http::escape(&name)
                ))
                .map_err(|e| Box::new(problem(&e, "Steam wouldn't look that profile up.")))?;
                v["response"]["steamid"].as_str().and_then(|s| s.parse().ok()).ok_or_else(|| {
                    Box::new(Card::problem(
                        format!("Steam has no profile called \u{201c}{name}\u{201d}. Check the account in Set up."),
                        true,
                    ))
                })?
            }
        };
        self.account = Some((opt, id));
        Ok(id)
    }

    fn friends(&mut self, ctx: &Ctx) -> Card {
        if let Some(c) = Kept::fresh(&self.players) {
            return c;
        }
        let key = ctx.opt("key").to_string();
        if key.is_empty() {
            return need_key();
        }
        let id = match self.steamid(ctx) {
            Ok(id) => id,
            Err(c) => return *c,
        };
        let k = http::escape(&key);
        let ids = match Kept::fresh(&self.friends) {
            Some(ids) => ids,
            None => {
                let v = match call(&format!("/ISteamUser/GetFriendList/v1/?key={k}&steamid={id}&relationship=friend")) {
                    Ok(v) => v,
                    Err(e) => return problem(&e, "Steam only shares your friends when your friends list is public. In Steam: your profile, Edit Profile, Privacy Settings, Friends List: Public."),
                };
                let ids: Vec<String> = v["friendslist"]["friends"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|f| f["steamid"].as_str().map(String::from)).collect())
                    .unwrap_or_default();
                self.friends = Some(Kept::new(ids.clone(), 600));
                ids
            }
        };
        let mut players = Vec::new();
        for chunk in ids.chunks(100) {
            match call(&format!("/ISteamUser/GetPlayerSummaries/v2/?key={k}&steamids={}", chunk.join(","))) {
                Ok(v) => players.extend(v["response"]["players"].as_array().cloned().unwrap_or_default()),
                Err(e) => return problem(&e, "Steam wouldn't share your friends' status."),
            }
        }
        let card = friends_card(&players);
        self.players = Some(Kept::new(card.clone(), 55));
        card
    }

    fn recent(&mut self, ctx: &Ctx) -> Card {
        let running = reg::number(reg::USER, "Software\\Valve\\Steam", "RunningAppID").unwrap_or(0) as u64;
        if let Some(games) = Kept::fresh(&self.recent) {
            return recent_card(&games, running);
        }
        let key = ctx.opt("key").to_string();
        if key.is_empty() {
            return need_key();
        }
        let id = match self.steamid(ctx) {
            Ok(id) => id,
            Err(c) => return *c,
        };
        let v = match call(&format!(
            "/IPlayerService/GetRecentlyPlayedGames/v1/?key={}&steamid={id}&count=8",
            http::escape(&key)
        )) {
            Ok(v) => v,
            Err(e) => {
                return problem(&e, "Steam only shares recent games when that profile's game details are public.")
            }
        };
        let games = v["response"]["games"].as_array().cloned().unwrap_or_default();
        self.recent = Some(Kept::new(games.clone(), 300));
        recent_card(&games, running)
    }

    fn wishlist(&mut self, ctx: &Ctx) -> Card {
        if let Some(c) = Kept::fresh(&self.wishlist) {
            return c;
        }
        let id = match self.steamid(ctx) {
            Ok(id) => id,
            Err(c) => return *c,
        };
        let v = match call(&format!("/IWishlistService/GetWishlist/v1/?steamid={id}")) {
            Ok(v) => v,
            Err(e) => return Card::from_error(&e, "Steam"),
        };
        let Some(list) = v["response"]["items"].as_array() else {
            // A private wishlist answers with an empty response.
            return Card {
                title: "Wishlist sales".into(),
                empty: "Your wishlist is empty, or private: Steam shares it only when your profile's game details are public.".into(),
                link: "https://steamcommunity.com/my/edit/settings".into(),
                ..Default::default()
            };
        };
        let mut wished: Vec<(u64, u64)> = list
            .iter()
            .filter_map(|w| Some((w["priority"].as_u64().unwrap_or(u64::MAX), w["appid"].as_u64()?)))
            .collect();
        wished.sort();
        let region = match ctx.opt("region") {
            r if r.len() == 2 && r.bytes().all(|b| b.is_ascii_uppercase()) => r.to_string(),
            _ => "AU".into(),
        };
        let mut items = Vec::new();
        for chunk in wished.iter().take(300).collect::<Vec<_>>().chunks(50) {
            let input = json!({
                "ids": chunk.iter().map(|(_, a)| json!({ "appid": a })).collect::<Vec<_>>(),
                "context": { "language": "english", "country_code": region },
                "data_request": { "include_all_purchase_options": true }
            });
            match call(&format!("/IStoreBrowseService/GetItems/v1/?input_json={}", http::escape(&input.to_string()))) {
                Ok(v) => items.extend(v["response"]["store_items"].as_array().cloned().unwrap_or_default()),
                Err(e) => return Card::from_error(&e, "Steam's store"),
            }
        }
        let card = wishlist_card(&items, wished.len(), currency_of(&region));
        self.wishlist = Some(Kept::new(card.clone(), 1800));
        card
    }

    /// Reads the downloads again: popping up any that finished, and the card
    /// if it changed.
    fn scan(&mut self, ctx: &Ctx) -> Option<Card> {
        self.find_steam();
        let now = downloads(&self.libs);
        let dt = self.dl_at.map(|t| t.elapsed().as_secs_f64()).unwrap_or(0.0);
        let mut speed = HashMap::new();
        for d in now.iter().filter(|d| d.state == State::Downloading) {
            if let Some(old) = self.dl.iter().find(|o| o.appid == d.appid) {
                if dt > 0.5 && d.done >= old.done {
                    let s = (d.done - old.done) as f64 / dt;
                    // Smoothed, since Steam writes its progress in steps.
                    let prev = self.speed.get(&d.appid).copied().unwrap_or(s);
                    speed.insert(d.appid, prev * 0.6 + s * 0.4);
                }
            }
        }
        if self.dl_at.is_some() && ctx.opt("popups") != "false" {
            for old in self.dl.iter().filter(|o| o.state == State::Downloading) {
                // Gone from the list and still installed: done (not cancelled).
                let kept = self.libs.iter().any(|l| l.join(format!("appmanifest_{}.acf", old.appid)).is_file());
                if kept && !now.iter().any(|d| d.appid == old.appid) {
                    kit::popup("done", &format!("{} is ready to play", old.name));
                }
            }
        }
        self.moved.retain(|id, _| now.iter().any(|d| d.appid == *id && d.state == State::Downloading));
        for d in now.iter().filter(|d| d.state == State::Downloading) {
            if !self.moved.contains_key(&d.appid) || !self.dl.contains(d) {
                self.moved.insert(d.appid, Instant::now());
            }
        }
        self.dl = now;
        self.dl_at = Some(Instant::now());
        self.speed = speed;
        self.show_jobs(ctx);
        let card = downloads_card(&self.dl, &self.speed);
        if self.dl_card.as_ref() == Some(&card) {
            return None;
        }
        self.dl_card = Some(card.clone());
        Some(card)
    }
}

impl Steam {
    /// The downloads under way, in the notch (none when that's off).
    fn show_jobs(&mut self, ctx: &Ctx) {
        let on = ctx.opt("notch") != "false" && steam_running();
        let live = |d: &&Download| self.moved.get(&d.appid).is_some_and(|t| t.elapsed() < STALLED);
        let now = self.dl.iter().filter(|_| on).filter(live);
        let now = now.map(|d| (d.appid.to_string(), job_of(d, self.speed.get(&d.appid).copied()))).collect();
        self.jobs.show(now);
    }

    /// Steam has part of something new (looked at every 10 seconds).
    fn new_parts(&mut self) -> bool {
        if self.parts_at.is_some_and(|t| t.elapsed() < Duration::from_secs(10)) {
            return false;
        }
        self.parts_at = Some(Instant::now());
        self.find_steam();
        let now = parts(&self.libs);
        let new = now.iter().any(|p| !self.parts.contains(p));
        self.parts = now;
        new
    }
}

impl Service for Steam {
    fn every(&self) -> u64 {
        60
    }

    fn options_changed(&mut self, ctx: &Ctx) {
        self.show_jobs(ctx);
        self.account = None;
        self.friends = None;
        self.players = None;
        self.recent = None;
        self.wishlist = None;
    }

    fn read(&mut self, widget: &str, ctx: &Ctx) -> Card {
        match widget {
            "friends" => self.friends(ctx),
            "recent" => self.recent(ctx),
            "wishlist" => self.wishlist(ctx),
            "downloads" => {
                self.dl_card = None;
                self.scan(ctx).unwrap_or_default()
            }
            _ => Card::default(),
        }
    }

    fn click(&mut self, _widget: &str, action: &str, _ctx: &Ctx) -> bool {
        if let Some(id) = action.strip_prefix("launch ").and_then(|s| s.trim().parse::<u64>().ok()) {
            shell::open(&format!("steam://rungameid/{id}"));
        }
        false
    }

    fn job_open(&mut self, _id: &str, _ctx: &Ctx) {
        shell::open("steam://open/downloads");
    }

    fn tick(&mut self, ctx: &Ctx) -> Vec<(String, Card)> {
        // Every 3 s while the card is open; every 5 s for the notch's row and
        // 15 s for the pop-up, and only while something's downloading (or
        // once a minute, or when Steam starts on something, to notice).
        let shown = ctx.open && ctx.on("downloads");
        let notch = ctx.opt("notch") != "false";
        if !shown && !notch && ctx.opt("popups") == "false" {
            return Vec::new();
        }
        let busy = self.dl.iter().any(|d| d.state == State::Downloading);
        let moving = self.moved.values().any(|t| t.elapsed() < STALLED);
        let every = match (shown, busy) {
            (true, _) => 3,
            (false, true) if notch && moving => 5,
            (false, true) => 15,
            (false, false) if notch && self.new_parts() => 0,
            (false, false) => 60,
        };
        if self.dl_at.is_some_and(|t| t.elapsed() < Duration::from_secs(every)) {
            return Vec::new();
        }
        match self.scan(ctx) {
            Some(card) if shown => vec![("downloads".into(), card)],
            _ => Vec::new(),
        }
    }
}

fn main() {
    kit::run(Steam::default());
}

/// The bits of the registry Steam leaves its state in.
mod reg {
    #[cfg(windows)]
    pub use windows_sys::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER as USER, HKEY_LOCAL_MACHINE as MACHINE};
    #[cfg(not(windows))]
    pub type HKEY = isize;
    #[cfg(not(windows))]
    pub const USER: HKEY = 1;
    #[cfg(not(windows))]
    pub const MACHINE: HKEY = 2;

    #[cfg(windows)]
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// A text value.
    #[cfg(windows)]
    pub fn text(root: HKEY, key: &str, name: &str) -> Option<String> {
        use windows_sys::Win32::System::Registry::{RegGetValueW, RRF_RT_REG_SZ};
        let (k, n) = (wide(key), wide(name));
        let mut buf = vec![0u16; 1024];
        let mut len = (buf.len() * 2) as u32;
        let r = unsafe {
            RegGetValueW(
                root,
                k.as_ptr(),
                n.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut len,
            )
        };
        if r != 0 {
            return None;
        }
        let s = String::from_utf16_lossy(&buf[..(len as usize / 2)]);
        let s = s.trim_end_matches('\0').to_string();
        (!s.is_empty()).then_some(s)
    }

    /// A number (DWORD) value.
    #[cfg(windows)]
    pub fn number(root: HKEY, key: &str, name: &str) -> Option<u32> {
        use windows_sys::Win32::System::Registry::{RegGetValueW, RRF_RT_REG_DWORD};
        let (k, n) = (wide(key), wide(name));
        let mut v = 0u32;
        let mut len = 4u32;
        let r = unsafe {
            RegGetValueW(
                root,
                k.as_ptr(),
                n.as_ptr(),
                RRF_RT_REG_DWORD,
                std::ptr::null_mut(),
                (&mut v as *mut u32).cast(),
                &mut len,
            )
        };
        (r == 0).then_some(v)
    }

    #[cfg(not(windows))]
    pub fn text(_: HKEY, _: &str, _: &str) -> Option<String> {
        None
    }
    #[cfg(not(windows))]
    pub fn number(_: HKEY, _: &str, _: &str) -> Option<u32> {
        None
    }
}

mod shell {
    /// Opens a link with whatever handles it (`steam://` goes to Steam).
    #[cfg(windows)]
    pub fn open(link: &str) {
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let w: Vec<u16> = link.encode_utf16().chain(std::iter::once(0)).collect();
        let verb: Vec<u16> = "open\0".encode_utf16().collect();
        unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                w.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            );
        }
    }
    #[cfg(not(windows))]
    pub fn open(_: &str) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACF: &str = r#"
"AppState"
{
	"appid"		"1086940"
	"name"		"Baldur's Gate 3"
	"StateFlags"		"1026"
	"installdir"		"Baldurs Gate 3"
	"BytesToDownload"		"4000000000"
	"BytesDownloaded"		"1000000000"
	"BytesToStage"		"8000000000"
	"BytesStaged"		"0"
}
"#;

    #[test]
    fn reads_a_download_in_progress() {
        let d = download_of(ACF).unwrap();
        assert_eq!((d.appid, d.name.as_str(), d.state), (1086940, "Baldur's Gate 3", State::Downloading));
        assert_eq!((d.done, d.total), (1_000_000_000, 4_000_000_000));
        let installed = ACF.replace("1026", "4");
        assert_eq!(download_of(&installed), None);
        assert_eq!(download_of(&ACF.replace("1026", "6")).unwrap().state, State::Waiting);
        assert_eq!(download_of(&ACF.replace("1026", "1542")).unwrap().state, State::Paused);
    }

    #[test]
    fn a_download_as_the_notch_shows_it() {
        let mut d = download_of(ACF).unwrap();
        let j = job_of(&d, Some(35_400_000.0));
        assert_eq!((j.title.as_str(), j.note.as_str()), ("Downloading Baldur's Gate 3", "25% \u{b7} 35 MB/s"));
        assert_eq!((j.progress, j.open, j.stop), (Some(0.25), true, false));
        assert_eq!(job_of(&d, Some(0.0)).note, "25%");
        d.total = 0;
        assert_eq!((job_of(&d, None).note.as_str(), job_of(&d, None).progress), ("Starting", None));
    }

    #[test]
    fn finds_the_last_user() {
        let text = r#""users"
{
	"76561197960287930"
	{
		"AccountName"		"a"
		"MostRecent"		"0"
	}
	"76561198000000001"
	{
		"AccountName"		"b"
		"MostRecent"		"1"
	}
}"#;
        assert_eq!(last_user(text), Some(76561198000000001));
    }

    #[test]
    fn reads_the_account_option() {
        assert_eq!(account_of(""), Account::Here);
        assert_eq!(account_of("76561197960287930"), Account::Id(76561197960287930));
        assert_eq!(
            account_of("https://steamcommunity.com/profiles/76561197960287930/"),
            Account::Id(76561197960287930)
        );
        assert_eq!(
            account_of("https://steamcommunity.com/id/gabelogannewell"),
            Account::Name("gabelogannewell".into())
        );
        assert_eq!(account_of("some name&x"), Account::Name("somenamex".into()));
    }

    #[test]
    fn friends_in_a_game_come_first() {
        let players = vec![
            json!({ "personaname": "zed", "personastate": 1, "profileurl": "https://steamcommunity.com/id/zed/" }),
            json!({ "personaname": "amy", "personastate": 0 }),
            json!({ "personaname": "bo", "personastate": 1, "gameextrainfo": "Portal 2" }),
            json!({ "personaname": "cy", "personastate": 3 }),
        ];
        let c = friends_card(&players);
        let names: Vec<&str> = c.rows.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(names, ["bo", "zed", "cy"]);
        assert_eq!(c.rows[0].sub, "Portal 2");
        assert_eq!(c.badge, "3 online");
    }

    #[test]
    fn wishlist_shows_only_sales() {
        let items = vec![
            json!({ "appid": 620, "name": "Portal 2", "best_purchase_option": { "discount_pct": 90, "formatted_final_price": "A$1.45", "formatted_original_price": "A$14.50" } }),
            json!({ "appid": 400, "name": "Portal", "best_purchase_option": { "formatted_final_price": "A$14.50" } }),
            json!({ "appid": 70, "name": "Half-Life", "purchase_options": [{ "discount_pct": 50, "final_price_in_cents": "725" }] }),
        ];
        let c = wishlist_card(&items, 3, "aud");
        assert_eq!(c.rows.len(), 2);
        assert_eq!(
            (c.rows[0].text.as_str(), c.rows[0].value.as_str(), c.rows[0].sub.as_str()),
            ("Portal 2", "A$1.45", "-90% \u{b7} was A$14.50")
        );
        assert_eq!((c.rows[1].value.as_str(), c.rows[1].sub.as_str()), ("A$7.25", "-50%"));
        assert_eq!(c.badge, "2 on sale");
    }

    #[test]
    fn hours_read_well() {
        assert_eq!(hours(45), "45 min");
        assert_eq!(hours(210), "3.5 h");
        assert_eq!(hours(120), "2 h");
        assert_eq!(hours(72_240), "1,204 h");
    }
}
