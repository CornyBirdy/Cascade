//! GitHub's cards for Cascade's widgets panel: pull requests waiting on
//! your review and your own open ones, and your notifications. Reads only
//! while the panel is open (see `kit::run`).

#![windows_subsystem = "windows"]

use kit::{fmt, http, time, Card, Ctx, Row, Service};
use serde_json::Value;

const API: &str = "https://api.github.com";

struct GitHub;

fn call(path: &str, token: &str) -> Result<Value, http::Error> {
    let auth = format!("Bearer {token}");
    let h = [
        ("Authorization", auth.as_str()),
        ("Accept", "application/vnd.github+json"),
        ("X-GitHub-Api-Version", "2022-11-28"),
        ("User-Agent", "Cascade"),
    ];
    http::get_json(&format!("{API}{path}"), &h)
}

/// "owner/repo" from an API link to a repo.
fn repo_of(api_url: &str) -> String {
    api_url.trim_start_matches("https://api.github.com/repos/").to_string()
}

/// An API link to a pull request, issue or commit as the page you'd open.
fn page_of(api_url: &str) -> String {
    let rest = api_url.trim_start_matches("https://api.github.com/repos/");
    if rest == api_url || rest.is_empty() {
        return "https://github.com/notifications".into();
    }
    format!("https://github.com/{}", rest.replacen("/pulls/", "/pull/", 1).replacen("/commits/", "/commit/", 1))
}

fn search(token: &str, q: &str) -> Result<Vec<Value>, http::Error> {
    let v = call(&format!("/search/issues?q={}&sort=updated&per_page=8", http::escape(q)), token)?;
    Ok(v["items"].as_array().cloned().unwrap_or_default())
}

fn prs(token: &str) -> Card {
    let review = match search(token, "is:open is:pr archived:false review-requested:@me") {
        Ok(v) => v,
        Err(e) => return Card::from_error(&e, "GitHub"),
    };
    let mine = search(token, "is:open is:pr archived:false author:@me").unwrap_or_default();
    let row = |it: &Value, value: &str, tone: &str| {
        let repo = repo_of(it["repository_url"].as_str().unwrap_or(""));
        let when = it["updated_at"].as_str().and_then(time::parse_iso).map(fmt::ago).unwrap_or_default();
        Row::new(it["title"].as_str().unwrap_or(""))
            .under(format!("{repo} #{} \u{b7} {when}", it["number"].as_u64().unwrap_or(0)))
            .value(value)
            .tone(tone)
            .url(it["html_url"].as_str().unwrap_or(""))
    };
    let mut rows: Vec<Row> = review.iter().map(|it| row(it, "Review", "warn")).collect();
    for it in &mine {
        let draft = it["draft"].as_bool().unwrap_or(false);
        rows.push(row(it, if draft { "Draft" } else { "Yours" }, ""));
    }
    Card {
        title: "Pull requests".into(),
        badge: if review.is_empty() { String::new() } else { review.len().to_string() },
        rows,
        empty: "No open pull requests".into(),
        link: "https://github.com/pulls".into(),
        ..Default::default()
    }
}

fn notifications(token: &str) -> Card {
    let list = match call("/notifications?per_page=12", token) {
        Ok(v) => v.as_array().cloned().unwrap_or_default(),
        Err(e) => return Card::from_error(&e, "GitHub"),
    };
    let rows = list
        .iter()
        .map(|n| {
            let s = &n["subject"];
            let icon = match s["type"].as_str().unwrap_or("") {
                "PullRequest" => "E943",
                "Issue" => "E91C",
                "Release" => "E7B8",
                "Discussion" => "E8F2",
                _ => "EA8F",
            };
            let reason = n["reason"].as_str().unwrap_or("").replace('_', " ");
            let when = n["updated_at"].as_str().and_then(time::parse_iso).map(fmt::ago).unwrap_or_default();
            Row::new(s["title"].as_str().unwrap_or(""))
                .under(format!("{} \u{b7} {reason}", n["repository"]["full_name"].as_str().unwrap_or("")))
                .value(when)
                .icon(icon)
                .url(page_of(s["url"].as_str().unwrap_or("")))
        })
        .collect::<Vec<_>>();
    Card {
        title: "GitHub notifications".into(),
        badge: if rows.is_empty() { String::new() } else { rows.len().to_string() },
        rows,
        empty: "You're all caught up".into(),
        link: "https://github.com/notifications".into(),
        ..Default::default()
    }
}

impl Service for GitHub {
    fn every(&self) -> u64 {
        120
    }

    fn read(&mut self, widget: &str, ctx: &Ctx) -> Card {
        let token = ctx.opt("token");
        if token.is_empty() {
            return Card::problem("Add a GitHub token in Set up to see this.", true);
        }
        match widget {
            "prs" => prs(token),
            "notifications" => notifications(token),
            _ => Card::default(),
        }
    }
}

fn main() {
    kit::run(GitHub);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_become_pages() {
        assert_eq!(page_of("https://api.github.com/repos/a/b/pulls/12"), "https://github.com/a/b/pull/12");
        assert_eq!(page_of("https://api.github.com/repos/a/b/issues/3"), "https://github.com/a/b/issues/3");
        assert_eq!(page_of(""), "https://github.com/notifications");
        assert_eq!(repo_of("https://api.github.com/repos/a/b"), "a/b");
    }
}
