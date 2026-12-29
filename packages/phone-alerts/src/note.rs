//! One of the phone's notifications: what the phone says of it, whether
//! it's news, and how it's shown.

use std::time::{Duration, Instant};

use kit::{time, Note};
use serde_json::Value;

use crate::proto::Packet;

/// The longest title and text passed on.
const TITLE: usize = 200;
const TEXT: usize = 1000;
/// How long after a reply or a button the phone's changes to it aren't news.
const HUSH: Duration = Duration::from_secs(8);

#[derive(Clone, Debug, Default)]
pub struct Alert {
    /// The phone it's on, and the phone's own key for it.
    pub phone: String,
    pub key: String,
    /// What Cascade knows it by.
    pub name: String,
    /// Which came last, of two about the same notification.
    pub seq: u64,
    pub app: String,
    pub title: String,
    /// All of its text, and only what's new since last time (as chats add a
    /// line for each message).
    pub text: String,
    pub fresh: String,
    /// What to reply with (empty: it can't be replied to).
    pub reply: String,
    pub actions: Vec<String>,
    pub icon: Option<std::path::PathBuf>,
    /// When it came (Unix seconds).
    pub at: u64,
    /// It was on the phone already, or the app asked for no sound again.
    silent: bool,
    once: bool,
    /// Cascade has it in its list.
    pub listed: bool,
    /// It hasn't been named since the phone came back.
    pub stale: bool,
    pub hush: Option<Instant>,
}

/// At most `max` characters, without control characters (lines are kept).
fn trim(s: &str, max: usize) -> String {
    let mut out: String = s.trim().chars().filter(|c| *c == '\n' || !c.is_control()).take(max).collect();
    if s.trim().chars().count() > max {
        out.push('\u{2026}');
    }
    out
}

impl Alert {
    /// What packet `p` from `phone` says; None if there's nothing in it to show.
    pub fn read(phone: &str, seq: u64, p: &Packet) -> Option<Alert> {
        let mut title = trim(&p.text("title"), TITLE);
        let mut text = trim(&p.text("text"), TEXT);
        let group = trim(&p.text("groupName"), TITLE);
        // A chat comes with its messages apart from each other.
        let said: Vec<String> = p
            .body
            .get("conversation")
            .and_then(Value::as_array)
            .map(|l| {
                l.iter()
                    .filter_map(|m| {
                        let part = |k: &str| m.get(k).and_then(Value::as_str).unwrap_or("").trim();
                        let (who, what) = (part("sender"), part("content"));
                        (!what.is_empty()).then(|| {
                            if group.is_empty() || who.is_empty() {
                                what.to_string()
                            } else {
                                format!("{who}: {what}")
                            }
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        if !said.is_empty() {
            let all = said.join("\n");
            // The newest are at the end: a long chat loses its start.
            let from = all.char_indices().rev().nth(TEXT - 1).map_or(0, |(i, _)| i);
            text = trim(&all[from..], TEXT);
            if !group.is_empty() {
                title = group;
            }
        }
        if title.is_empty() && text.is_empty() {
            text = trim(&p.text("ticker"), TEXT);
        }
        let key = p.text("id");
        if key.is_empty() || (title.is_empty() && text.is_empty()) {
            return None;
        }
        let actions = p.body.get("actions").and_then(Value::as_array);
        let actions = actions.map(|l| l.iter().filter_map(|a| a.as_str().map(String::from)).collect());
        let app = trim(&p.text("appName"), 60);
        // (Milliseconds, written out as text.)
        let at = p.text("time").parse::<u64>().map_or(0, |t| t / 1000);
        Some(Alert {
            phone: phone.to_string(),
            key,
            seq,
            title: if title == app && !text.is_empty() { String::new() } else { title },
            app,
            fresh: text.clone(),
            text,
            reply: p.text("requestReplyId"),
            actions: actions.unwrap_or_default(),
            at: if at == 0 { time::now() } else { at.min(time::now()) },
            silent: p.flag("silent"),
            once: p.flag("onlyOnce"),
            ..Default::default()
        })
    }

    /// Whether it's worth the notch, given how it was before. Works out
    /// which part of its text is new.
    pub fn news(&mut self, old: Option<&Alert>) -> bool {
        let Some(old) = old else { return !self.silent };
        if let Some(more) = self.text.strip_prefix(old.text.as_str()).and_then(|m| m.strip_prefix('\n')) {
            self.fresh = more.trim().to_string();
        }
        let same = old.title == self.title && old.text == self.text;
        if same {
            self.fresh = old.fresh.clone();
        }
        let grew = self.fresh != self.text;
        !self.silent && !same && (grew || !self.once) && old.hush.is_none_or(|t| t.elapsed() > HUSH)
    }

    /// As Cascade shows it. `show`: everything, only who it's from
    /// (`title`), or only the app (`app`).
    pub fn note(&self, show: &str) -> Note {
        let who = if self.title.is_empty() { &self.app } else { &self.title };
        let mut n = Note {
            id: self.name.clone(),
            app: self.app.clone(),
            title: self.title.clone(),
            text: self.fresh.clone(),
            icon: self.icon.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
            reply: if self.reply.is_empty() { String::new() } else { format!("Reply to {who}") },
            actions: self.actions.iter().take(3).cloned().collect(),
            ..Default::default()
        };
        match show {
            // (With no title, its text may be all there is, and that's hidden.)
            "title" => {
                n.text = String::new();
                // A button can say a sign-in code.
                n.actions.retain(|a| code_in(a).is_none());
                if n.title.is_empty() {
                    n.title = "New notification".into();
                }
            }
            "app" => {
                n = Note {
                    title: "New notification".into(),
                    text: String::new(),
                    reply: String::new(),
                    actions: Vec::new(),
                    ..n
                }
            }
            _ => {}
        }
        n
    }
}

/// Whether `app` is one of the quiet ones (`list`: names with commas between).
pub fn quiet(list: &str, app: &str) -> bool {
    list.split(',').map(str::trim).any(|q| !q.is_empty() && q.to_lowercase() == app.trim().to_lowercase())
}

/// The sign-in code in a button's words ("Copy 123456"): 4 to 10 digits by
/// themselves. (Android puts invisible separators between them.)
pub fn code_in(action: &str) -> Option<String> {
    let s: String = action.chars().filter(|c| *c != '\u{2063}').collect();
    let words = s.split(|c: char| !c.is_alphanumeric());
    words.filter(|w| (4..=10).contains(&w.len()) && w.bytes().all(|b| b.is_ascii_digit())).map(String::from).next()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(body: &str) -> Option<Alert> {
        let line = format!(r#"{{"type":"kdeconnect.notification","body":{body}}}"#);
        Alert::read("p", 1, &Packet::parse(line.as_bytes()).unwrap())
    }

    #[test]
    fn a_message() {
        let mut a = read(
            r#"{"id":"k","appName":"Messages","title":"Sam","text":"Hi","time":"1700000000000","requestReplyId":"r1","actions":["Mark as read"]}"#,
        )
        .unwrap();
        assert_eq!((a.at, a.reply.as_str()), (1_700_000_000, "r1"));
        assert!(a.news(None));
        let n = a.note("all");
        assert_eq!((n.app.as_str(), n.title.as_str(), n.text.as_str()), ("Messages", "Sam", "Hi"));
        assert_eq!((n.reply.as_str(), n.actions.len()), ("Reply to Sam", 1));
        let n = a.note("title");
        assert_eq!((n.title.as_str(), n.text.as_str(), n.reply.as_str()), ("Sam", "", "Reply to Sam"));
        let n = a.note("app");
        assert_eq!((n.title.as_str(), n.text.as_str(), n.reply.as_str()), ("New notification", "", ""));
        assert!(n.actions.is_empty());
    }

    #[test]
    fn nothing_to_show() {
        assert!(read(r#"{"id":"k","appName":"X"}"#).is_none());
        assert!(read(r#"{"title":"no key"}"#).is_none());
        assert_eq!(read(r#"{"id":"k","ticker":"Old style"}"#).unwrap().text, "Old style");
    }

    #[test]
    fn a_chat_shows_what_is_new() {
        let old = read(r#"{"id":"k","title":"Sam","text":"one"}"#).unwrap();
        let mut a = read(r#"{"id":"k","title":"Sam","text":"one\ntwo","onlyOnce":true}"#).unwrap();
        assert!(a.news(Some(&old)));
        assert_eq!(a.note("all").text, "two");
        // The same again isn't news, and keeps what it showed.
        let mut b = read(r#"{"id":"k","title":"Sam","text":"one\ntwo"}"#).unwrap();
        assert!(!b.news(Some(&a)));
        assert_eq!(b.note("all").text, "two");
        // An app that only wants to be heard once, changing its words.
        let mut c = read(r#"{"id":"k","title":"Sam","text":"50%","onlyOnce":true}"#).unwrap();
        assert!(!c.news(Some(&old)));
        // Changed by our own reply.
        let hushed = Alert { hush: Some(Instant::now()), ..old.clone() };
        let mut d = read(r#"{"id":"k","title":"Sam","text":"one\nyou: ok"}"#).unwrap();
        assert!(!d.news(Some(&hushed)));
    }

    #[test]
    fn already_there_is_not_news() {
        assert!(!read(r#"{"id":"k","title":"Sam","text":"one","silent":true}"#).unwrap().news(None));
    }

    #[test]
    fn groups_say_who() {
        let a = read(
            r#"{"id":"k","title":"x","text":"y","groupName":"Family","conversation":[{"sender":"Mum","content":"Dinner?"},{"sender":"Dad","content":"Yes"}]}"#,
        )
        .unwrap();
        assert_eq!((a.title.as_str(), a.text.as_str()), ("Family", "Mum: Dinner?\nDad: Yes"));
    }

    #[test]
    fn codes_and_quiet_apps() {
        assert_eq!(
            code_in("Copy \u{201c}1\u{2063}2\u{2063}3\u{2063}4\u{2063}5\u{2063}6\u{201d}").as_deref(),
            Some("123456")
        );
        assert_eq!(code_in("Mark as read"), None);
        assert_eq!(code_in("Archive 12"), None);
        assert!(quiet("Spotify, steam ", "Steam") && !quiet("", "Steam") && !quiet("Steam", "Steam Chat"));
    }
}
