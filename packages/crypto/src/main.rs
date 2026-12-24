//! Crypto prices for Cascade's widgets panel, from CoinGecko's free,
//! keyless API: a list of your coins, and the first one with its week.

#![windows_subsystem = "windows"]

use std::time::{Duration, Instant};

use kit::{fmt, http, Card, Ctx, Row, Service};
use serde_json::Value;

#[derive(Default)]
struct Crypto {
    /// The last answer, kept briefly so both cards share one request.
    last: Option<(Instant, String, Vec<Value>)>,
}

/// The coins option as CoinGecko IDs (at most 10, made safe).
fn coins(opt: &str) -> Vec<String> {
    let list = if opt.trim().is_empty() { "bitcoin,ethereum,solana" } else { opt };
    list.split([',', ' ', ';'])
        .map(|c| c.trim().to_ascii_lowercase())
        .filter(|c| !c.is_empty() && c.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
        .take(10)
        .collect()
}

fn currency(ctx: &Ctx) -> String {
    let c = ctx.opt("currency").to_ascii_lowercase();
    if c.len() == 3 && c.bytes().all(|b| b.is_ascii_lowercase()) {
        c
    } else {
        "aud".into()
    }
}

impl Crypto {
    fn markets(&mut self, ctx: &Ctx) -> Result<Vec<Value>, http::Error> {
        let ids = coins(ctx.opt("coins")).join(",");
        let cur = currency(ctx);
        let key = format!("{ids}|{cur}");
        if let Some((t, k, v)) = &self.last {
            if *k == key && t.elapsed() < Duration::from_secs(30) {
                return Ok(v.clone());
            }
        }
        let url = format!(
            "https://api.coingecko.com/api/v3/coins/markets?vs_currency={cur}&ids={ids}&sparkline=true&price_change_percentage=24h"
        );
        let v = http::get_json(&url, &[("Accept", "application/json"), ("User-Agent", "Cascade")])?;
        let list = v.as_array().cloned().ok_or(http::Error::Bad("not a list".into()))?;
        // In the order you listed them, not CoinGecko's.
        let order = coins(ctx.opt("coins"));
        let mut list = list;
        list.sort_by_key(|c| order.iter().position(|o| c["id"].as_str() == Some(o)).unwrap_or(usize::MAX));
        self.last = Some((Instant::now(), key, list.clone()));
        Ok(list)
    }
}

fn row(c: &Value, cur: &str) -> Row {
    let pct = c["price_change_percentage_24h"].as_f64().unwrap_or(0.0);
    Row::new(c["name"].as_str().unwrap_or(""))
        .under(format!("{} \u{b7} {}", c["symbol"].as_str().unwrap_or("").to_ascii_uppercase(), fmt::change(pct)))
        .value(fmt::price(c["current_price"].as_f64().unwrap_or(0.0), cur))
        .tone(fmt::tone(pct))
        .url(format!("https://www.coingecko.com/en/coins/{}", c["id"].as_str().unwrap_or("")))
}

impl Service for Crypto {
    fn every(&self) -> u64 {
        90
    }

    fn options_changed(&mut self, _ctx: &Ctx) {
        self.last = None;
    }

    fn read(&mut self, widget: &str, ctx: &Ctx) -> Card {
        let cur = currency(ctx);
        let list = match self.markets(ctx) {
            Ok(l) => l,
            Err(http::Error::Status(429, _)) => {
                return Card::problem("CoinGecko asked to slow down. It tries again in a bit.", false)
            }
            Err(e) => return Card::from_error(&e, "CoinGecko"),
        };
        match widget {
            "prices" => Card {
                title: "Crypto".into(),
                rows: list.iter().map(|c| row(c, &cur)).collect(),
                empty: "None of those coins were found. Check their IDs in Set up.".into(),
                link: "https://www.coingecko.com/".into(),
                ..Default::default()
            },
            "coin" => {
                let Some(c) = list.first() else {
                    return Card::problem("That coin wasn't found. Check its ID in Set up.", true);
                };
                let pct = c["price_change_percentage_24h"].as_f64().unwrap_or(0.0);
                let week: Vec<f32> = c["sparkline_in_7d"]["price"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|p| p.as_f64()).map(|p| p as f32).collect())
                    .unwrap_or_default();
                Card {
                    title: c["name"].as_str().unwrap_or("").into(),
                    badge: c["symbol"].as_str().unwrap_or("").to_ascii_uppercase(),
                    value: fmt::price(c["current_price"].as_f64().unwrap_or(0.0), &cur),
                    delta: format!("{} today", fmt::change(pct)),
                    tone: fmt::tone(pct).into(),
                    sub: format!("Market cap {}", fmt::short(c["market_cap"].as_f64().unwrap_or(0.0))),
                    spark: fmt::thin(&week, 84),
                    link: format!("https://www.coingecko.com/en/coins/{}", c["id"].as_str().unwrap_or("")),
                    ..Default::default()
                }
            }
            _ => Card::default(),
        }
    }
}

fn main() {
    kit::run(Crypto::default());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coins_are_made_safe() {
        assert_eq!(coins("Bitcoin, ethereum ;bad&id,shiba-inu"), ["bitcoin", "ethereum", "shiba-inu"]);
        assert_eq!(coins(""), ["bitcoin", "ethereum", "solana"]);
    }
}
