//! Linear's card for Cascade's widgets panel: the issues assigned to you
//! that aren't done or cancelled, most recently changed first.

#![windows_subsystem = "windows"]

use kit::{http, Card, Ctx, Row, Service};
use serde_json::{json, Value};

const QUERY: &str = "query { viewer { assignedIssues(first: 12, orderBy: updatedAt, \
    filter: { state: { type: { nin: [\"completed\", \"canceled\"] } } }) \
    { nodes { identifier title url priority state { name type } } } } }";

struct Linear;

/// Linear's priority (0 none, 1 urgent .. 4 low) as a tone.
fn tone(priority: u64) -> &'static str {
    match priority {
        1 => "bad",
        2 => "warn",
        _ => "",
    }
}

fn issues(key: &str) -> Card {
    let body = json!({ "query": QUERY }).to_string();
    let h = [("Authorization", key), ("Content-Type", "application/json"), ("User-Agent", "Cascade")];
    let v = match http::post_json("https://api.linear.app/graphql", &h, body.as_bytes()) {
        Ok(v) => v,
        Err(e) => return Card::from_error(&e, "Linear"),
    };
    if let Some(err) = v["errors"][0]["message"].as_str() {
        let auth = v["errors"][0]["extensions"]["type"].as_str() == Some("authentication error");
        return Card::problem(
            if auth {
                "Linear turned the key down. Make a new one in Set up.".into()
            } else {
                format!("Linear: {err}")
            },
            auth,
        );
    }
    let nodes = v["data"]["viewer"]["assignedIssues"]["nodes"].as_array().cloned().unwrap_or_default();
    let rows: Vec<Row> = nodes.iter().map(row).collect();
    let started = nodes.iter().filter(|n| n["state"]["type"] == "started").count();
    Card {
        title: "My issues".into(),
        badge: if nodes.is_empty() { String::new() } else { nodes.len().to_string() },
        sub: if started > 0 { format!("{started} in progress") } else { String::new() },
        rows,
        empty: "Nothing assigned to you".into(),
        link: "https://linear.app/my-issues".into(),
        ..Default::default()
    }
}

fn row(n: &Value) -> Row {
    let state = n["state"]["name"].as_str().unwrap_or("");
    let icon = match n["state"]["type"].as_str().unwrap_or("") {
        "started" => "E916",
        "backlog" => "E9AE",
        _ => "EA3A",
    };
    Row::new(n["title"].as_str().unwrap_or(""))
        .under(format!("{} \u{b7} {state}", n["identifier"].as_str().unwrap_or("")))
        .icon(icon)
        .tone(tone(n["priority"].as_u64().unwrap_or(0)))
        .url(n["url"].as_str().unwrap_or(""))
}

impl Service for Linear {
    fn read(&mut self, widget: &str, ctx: &Ctx) -> Card {
        let key = ctx.opt("key");
        if key.is_empty() {
            return Card::problem("Add a Linear API key in Set up to see this.", true);
        }
        match widget {
            "issues" => issues(key),
            _ => Card::default(),
        }
    }
}

fn main() {
    kit::run(Linear);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_read_issues() {
        let n = json!({"identifier": "ENG-12", "title": "Fix it", "url": "https://linear.app/x/issue/ENG-12",
            "priority": 1, "state": {"name": "In Progress", "type": "started"}});
        let r = row(&n);
        assert_eq!(r.sub, "ENG-12 \u{b7} In Progress");
        assert_eq!(r.tone, "bad");
    }
}
