//! Claude Code usage for Cascade's widgets panel, read from the logs
//! Claude Code writes on this PC (`.claude\projects\**\*.jsonl`): tokens
//! today by model, and the current 5-hour window. Nothing goes online.

#![windows_subsystem = "windows"]

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use kit::{fmt, time, Card, Ctx, Row, Service};
use serde_json::Value;

const WINDOW: u64 = 5 * 3600;

/// One reply's use.
#[derive(Clone, Debug, PartialEq)]
struct Use {
    at: u64,
    model: String,
    input: u64,
    output: u64,
    cache: u64,
}

impl Use {
    fn total(&self) -> u64 {
        self.input + self.output + self.cache
    }
}

/// Where Claude Code keeps its files.
fn roots(ctx: &Ctx) -> Vec<PathBuf> {
    let opt = ctx.opt("folder");
    let list = if !opt.is_empty() {
        opt.to_string()
    } else if let Ok(d) = std::env::var("CLAUDE_CONFIG_DIR") {
        d
    } else {
        let home = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).unwrap_or_default();
        format!("{home}\\.claude")
    };
    list.split([',', ';']).map(str::trim).filter(|s| !s.is_empty()).map(|s| Path::new(s).join("projects")).collect()
}

/// The .jsonl files under `dir` changed since `since`.
fn logs(dir: &Path, since: SystemTime, depth: u32, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let Ok(ft) = e.file_type() else { continue };
        let p = e.path();
        if ft.is_dir() && depth < 4 {
            logs(&p, since, depth + 1, out);
        } else if ft.is_file()
            && p.extension().is_some_and(|x| x == "jsonl")
            && e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t >= since)
        {
            out.push(p);
        }
    }
}

/// One log line as a use (None for anything that isn't a reply with usage).
fn read_line(line: &str, seen: &mut HashSet<String>) -> Option<Use> {
    if !line.contains("\"usage\"") {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    let m = &v["message"];
    let u = &m["usage"];
    if !u.is_object() {
        return None;
    }
    // The same reply is written again when a session is resumed or forked.
    let key = format!("{}:{}", m["id"].as_str().unwrap_or(""), v["requestId"].as_str().unwrap_or(""));
    if key != ":" && !seen.insert(key) {
        return None;
    }
    let n = |k: &str| u[k].as_u64().unwrap_or(0);
    Some(Use {
        at: time::parse_iso(v["timestamp"].as_str()?)?,
        model: m["model"].as_str().unwrap_or("").to_string(),
        input: n("input_tokens"),
        output: n("output_tokens"),
        cache: n("cache_creation_input_tokens") + n("cache_read_input_tokens"),
    })
}

/// "claude-opus-5-5-20261201" -> "Opus 5.5".
fn model_name(m: &str) -> String {
    let rest = m.trim_start_matches("claude-");
    let mut parts = rest.split('-').filter(|p| p.len() < 8);
    let Some(family) = parts.next() else { return "Other".into() };
    if family.is_empty() || family == "<synthetic>" {
        return "Other".into();
    }
    let ver: Vec<&str> = parts.take_while(|p| p.chars().all(|c| c.is_ascii_digit())).collect();
    let mut name = family[..1].to_ascii_uppercase() + &family[1..];
    if !ver.is_empty() {
        name.push(' ');
        name.push_str(&ver.join("."));
    }
    name
}

/// The 5-hour window that `now` is in (its start), as Claude Code counts
/// them: one opens on the hour of the first message after a quiet spell
/// and lasts five hours.
fn window(uses: &[Use], now: u64) -> Option<u64> {
    let mut start: Option<u64> = None;
    let mut last = 0;
    for u in uses {
        let open = start.is_some_and(|s| u.at < s + WINDOW && u.at < last + WINDOW);
        if !open {
            start = Some(u.at - u.at % 3600);
        }
        last = u.at;
    }
    start.filter(|s| now < s + WINDOW)
}

#[derive(Default)]
struct ClaudeCode;

impl ClaudeCode {
    fn uses(&self, ctx: &Ctx) -> Vec<Use> {
        let since = SystemTime::now() - Duration::from_secs(2 * 86_400);
        let mut files = Vec::new();
        for r in roots(ctx) {
            logs(&r, since, 0, &mut files);
        }
        let from = time::now().saturating_sub(36 * 3600);
        let mut seen = HashSet::new();
        let mut out: Vec<Use> = Vec::new();
        for f in files {
            let Ok(text) = std::fs::read_to_string(&f) else { continue };
            out.extend(text.lines().filter_map(|l| read_line(l, &mut seen)).filter(|u| u.at >= from));
        }
        out.sort_by_key(|u| u.at);
        out
    }
}

impl Service for ClaudeCode {
    fn every(&self) -> u64 {
        60
    }

    fn read(&mut self, widget: &str, ctx: &Ctx) -> Card {
        let uses = self.uses(ctx);
        let now = time::now();
        match widget {
            "usage" => {
                let today = time::today_start();
                let mut by: BTreeMap<String, (u64, u64)> = BTreeMap::new();
                let mut total = 0;
                let mut count = 0;
                let mut hours = [0f32; 24];
                for u in uses.iter().filter(|u| u.at >= today) {
                    let e = by.entry(model_name(&u.model)).or_default();
                    e.0 += u.total();
                    e.1 += 1;
                    total += u.total();
                    count += 1;
                    hours[(time::local_hour(u.at) as usize).min(23)] += u.total() as f32;
                }
                let upto = time::local_hour(now) as usize + 1;
                let mut rows: Vec<(String, (u64, u64))> = by.into_iter().collect();
                rows.sort_by_key(|r| std::cmp::Reverse(r.1 .0));
                Card {
                    title: "Claude Code today".into(),
                    value: format!("{} tokens", fmt::short(total as f64)),
                    sub: format!("{count} repl{}", if count == 1 { "y" } else { "ies" }),
                    spark: if total > 0 { hours[..upto.min(24)].to_vec() } else { Vec::new() },
                    rows: rows
                        .into_iter()
                        .map(|(m, (t, n))| {
                            Row::new(m)
                                .value(fmt::short(t as f64))
                                .under(format!("{n} repl{}", if n == 1 { "y" } else { "ies" }))
                        })
                        .collect(),
                    empty: "No Claude Code yet today".into(),
                    ..Default::default()
                }
            }
            "block" => {
                let Some(start) = window(&uses, now) else {
                    return Card {
                        title: "Claude Code window".into(),
                        value: "Not started".into(),
                        sub: "A new 5-hour window starts with your next message".into(),
                        ..Default::default()
                    };
                };
                let inside: Vec<&Use> = uses.iter().filter(|u| u.at >= start).collect();
                let total: u64 = inside.iter().map(|u| u.total()).sum();
                let out: u64 = inside.iter().map(|u| u.output).sum();
                let left = start + WINDOW - now;
                let mut spark = [0f32; 20];
                for u in &inside {
                    spark[(((u.at - start) / 900) as usize).min(19)] += u.total() as f32;
                }
                let done = (((now - start) / 900) as usize + 1).min(20);
                Card {
                    title: "Claude Code window".into(),
                    badge: format!("{}h {:02}m left", left / 3600, (left % 3600) / 60),
                    value: format!("{} tokens", fmt::short(total as f64)),
                    delta: format!("{} written", fmt::short(out as f64)),
                    sub: format!(
                        "Resets at {} \u{b7} {} repl{}",
                        time::clock(start + WINDOW),
                        inside.len(),
                        if inside.len() == 1 { "y" } else { "ies" }
                    ),
                    spark: spark[..done].to_vec(),
                    tone: if left < 1800 { "warn".into() } else { String::new() },
                    ..Default::default()
                }
            }
            _ => Card::default(),
        }
    }
}

fn main() {
    kit::run(ClaudeCode);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_read_once() {
        let l = r#"{"type":"assistant","timestamp":"2026-12-24T01:02:03.000Z","requestId":"r1","message":{"id":"m1","model":"claude-opus-5-5","usage":{"input_tokens":10,"output_tokens":20,"cache_read_input_tokens":5}}}"#;
        let mut seen = HashSet::new();
        let u = read_line(l, &mut seen).unwrap();
        assert_eq!((u.input, u.output, u.cache, u.total()), (10, 20, 5, 35));
        assert_eq!(read_line(l, &mut seen), None);
        assert_eq!(read_line(r#"{"type":"user"}"#, &mut seen), None);
    }

    #[test]
    fn models_get_short_names() {
        assert_eq!(model_name("claude-opus-5-5"), "Opus 5.5");
        assert_eq!(model_name("claude-sonnet-4-5-20250929"), "Sonnet 4.5");
        assert_eq!(model_name("claude-haiku-5-5"), "Haiku 5.5");
        assert_eq!(model_name("<synthetic>"), "Other");
    }

    #[test]
    fn windows_open_on_the_hour() {
        let u = |at: u64| Use { at, model: String::new(), input: 1, output: 0, cache: 0 };
        let h = 3600;
        let uses = [u(10 * h + 1200), u(11 * h), u(14 * h + 59 * 60)];
        assert_eq!(window(&uses, 14 * h + 59 * 60 + 30), Some(10 * h));
        // Past five hours a new one opens.
        let uses = [u(10 * h + 1200), u(15 * h + 300)];
        assert_eq!(window(&uses, 15 * h + 400), Some(15 * h));
        assert_eq!(window(&uses, 21 * h), None);
    }
}
