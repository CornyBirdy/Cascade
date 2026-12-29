//! Notifications from packages: a host package can put one in the notch and
//! in the widgets panel's Notifications list, with buttons and a reply box
//! (Phone alerts passes on the phone's this way). Cascade draws it (see
//! `banner`), so every package's look and work alike.
//!
//! A package sends one as `notify <json>`, the JSON being a `Note`, and takes
//! it back with `unnotify <id>`. Sent again with the same id, it takes the
//! old one's place. What's done with it goes back to the package as
//! `noted <id>\t<what>`: `open` (clicked), `dismiss`, `reply\t<text>` or
//! `action\t<the button's text>`.

use serde::Deserialize;

/// Buttons a notification has at most (besides Reply and Dismiss).
pub const MAX_ACTIONS: usize = 3;

/// A package's notification.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Note {
    /// The package's own name for it.
    pub id: String,
    /// Who it's from, over the title.
    #[serde(default)]
    pub app: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub text: String,
    /// The full path of a PNG on this PC.
    #[serde(default)]
    pub icon: String,
    /// What the empty reply box says (none: it can't be replied to).
    #[serde(default)]
    pub reply: String,
    /// More buttons, by what they say.
    #[serde(default)]
    pub actions: Vec<String>,
    /// Listed without popping up.
    #[serde(default)]
    pub silent: bool,
    /// Pops up in Quiet hours too, and stays up longer.
    #[serde(default)]
    pub urgent: bool,
}

/// A line of text, at most `max` characters.
fn line(s: &str, max: usize) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(max).collect()
}

impl Note {
    /// Reads a `notify` line's JSON, kept within reason. None if it doesn't
    /// read, or has no id or nothing to say.
    pub fn parse(json: &str) -> Option<Note> {
        let mut n: Note = serde_json::from_str(json).ok()?;
        if n.id.is_empty() || n.id.len() > 200 || n.id.chars().any(char::is_control) {
            return None;
        }
        n.app = line(&n.app, 60);
        n.title = line(&n.title, 200);
        n.text = n.text.trim().chars().filter(|c| *c == '\n' || !c.is_control()).take(1000).collect();
        n.reply = line(&n.reply, 60);
        n.actions = n.actions.iter().map(|a| line(a, 60)).filter(|a| !a.is_empty()).take(MAX_ACTIONS).collect();
        // A file on this PC, and nowhere else.
        let icon = std::path::Path::new(&n.icon);
        if !icon.is_absolute() || n.icon.starts_with("\\\\") {
            n.icon.clear();
        }
        (!n.title.is_empty() || !n.text.is_empty()).then_some(n)
    }
}

/// What was done with a notification.
#[derive(Clone, Debug, PartialEq)]
pub enum Did {
    Open,
    Dismiss,
    Reply(String),
    Action(String),
}

impl Did {
    /// The line telling the package, about its notification `id`.
    pub fn line(&self, id: &str) -> String {
        let flat = |s: &str| s.replace(['\t', '\r', '\n'], " ");
        match self {
            Did::Open => format!("noted {id}\topen"),
            Did::Dismiss => format!("noted {id}\tdismiss"),
            Did::Reply(t) => format!("noted {id}\treply\t{}", flat(t)),
            Did::Action(a) => format!("noted {id}\taction\t{}", flat(a)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_note() {
        let n = Note::parse(
            r#"{"id":"n1","app":"WhatsApp","title":" Sam\n","text":"One\nTwo\u0007","reply":"Reply to Sam",
                "actions":["Mark as read","","Mute","Call","More"],"icon":"\\\\server\\a.png","later":1}"#,
        )
        .unwrap();
        assert_eq!((n.title.as_str(), n.text.as_str()), ("Sam", "One\nTwo"));
        assert_eq!(n.actions, ["Mark as read", "Mute", "Call"]);
        assert!(n.icon.is_empty() && !n.silent && !n.urgent);
    }

    #[test]
    fn nothing_to_show() {
        for bad in [r#"{"title":"No id"}"#, r#"{"id":"1"}"#, r#"{"id":"a\tb","title":"x"}"#, "{"] {
            assert_eq!(Note::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn tells_the_package() {
        assert_eq!(Did::Reply("on\tmy\nway".into()).line("n1"), "noted n1\treply\ton my way");
        assert_eq!(Did::Dismiss.line("n1"), "noted n1\tdismiss");
    }
}
