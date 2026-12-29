//! A share watchlist for Cascade's widgets panel, from Yahoo Finance's
//! public chart feed (no key). One request per symbol, every few minutes,
//! only while the panel is open.

#![windows_subsystem = "windows"]

use std::time::{Duration, Instant};

use kit::{fmt, http, Card, Ctx, Row, Service};
use serde_json::Value;

const DEFAULT: &str = "^AXJO,CBA.AX,BHP.AX,AAPL";

/// One symbol's day.
#[derive(Clone, Debug, Default, PartialEq)]
struct Quote {
    symbol: String,
    name: String,
    price: f64,
    prev: f64,
    currency: String,
    day: Vec<f32>,
}

impl Quote {
    fn pct(&self) -> f64 {
        if self.prev > 0.0 {
            (self.price - self.prev) / self.prev * 100.0
        } else {
            0.0
        }
    }

    fn url(&self) -> String {
        format!("https://finance.yahoo.com/quote/{}", http::escape(&self.symbol))
    }
}

#[derive(Default)]
struct Stocks {
    last: Option<(Instant, String, Vec<Quote>)>,
}

fn symbols(opt: &str) -> Vec<String> {
    let list = if opt.trim().is_empty() { DEFAULT } else { opt };
    list.split([',', ' ', ';'])
        .map(|s| s.trim().to_ascii_uppercase())
        .filter(|s| {
            !s.is_empty() && s.len() <= 16 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"^.-=".contains(&b))
        })
        .take(8)
        .collect()
}

/// Reads one chart answer.
fn quote(v: &Value) -> Option<Quote> {
    let r = &v["chart"]["result"][0];
    let m = &r["meta"];
    let price = m["regularMarketPrice"].as_f64()?;
    let day = r["indicators"]["quote"][0]["close"]
        .as_array()
        .map(|a| a.iter().filter_map(|p| p.as_f64()).map(|p| p as f32).collect())
        .unwrap_or_default();
    Some(Quote {
        symbol: m["symbol"].as_str()?.to_string(),
        name: m["shortName"].as_str().or(m["longName"].as_str()).unwrap_or("").to_string(),
        price,
        prev: m["chartPreviousClose"].as_f64().or(m["previousClose"].as_f64()).unwrap_or(0.0),
        currency: m["currency"].as_str().unwrap_or("USD").to_string(),
        day,
    })
}

fn fetch(symbol: &str) -> Result<Quote, http::Error> {
    let url =
        format!("https://query1.finance.yahoo.com/v8/finance/chart/{}?range=1d&interval=5m", http::escape(symbol));
    // Yahoo turns plain clients away; it answers a browser's name.
    let v = http::get_json(
        &url,
        &[("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64)"), ("Accept", "application/json")],
    )?;
    quote(&v).ok_or(http::Error::Bad(format!("no price for {symbol}")))
}

impl Stocks {
    fn quotes(&mut self, ctx: &Ctx) -> Result<Vec<Quote>, http::Error> {
        let list = symbols(ctx.opt("symbols"));
        let key = list.join(",");
        if let Some((t, k, q)) = &self.last {
            if *k == key && t.elapsed() < Duration::from_secs(30) {
                return Ok(q.clone());
            }
        }
        let mut out = Vec::new();
        let mut first_err = None;
        for s in &list {
            match fetch(s) {
                Ok(q) => out.push(q),
                Err(http::Error::Status(404, _)) | Err(http::Error::Bad(_)) => {}
                Err(e) => {
                    first_err.get_or_insert(e);
                }
            }
        }
        if out.is_empty() {
            if let Some(e) = first_err {
                return Err(e);
            }
        }
        self.last = Some((Instant::now(), key, out.clone()));
        Ok(out)
    }
}

impl Service for Stocks {
    fn every(&self) -> u64 {
        180
    }

    fn options_changed(&mut self, _ctx: &Ctx) {
        self.last = None;
    }

    fn read(&mut self, widget: &str, ctx: &Ctx) -> Card {
        let list = match self.quotes(ctx) {
            Ok(l) => l,
            Err(e) => return Card::from_error(&e, "Yahoo Finance"),
        };
        match widget {
            "watchlist" => Card {
                title: "Watchlist".into(),
                rows: list
                    .iter()
                    .map(|q| {
                        Row::new(&q.symbol)
                            .under(format!("{} \u{b7} {}", fmt::change(q.pct()), q.name))
                            .value(fmt::price(q.price, &q.currency))
                            .tone(fmt::tone(q.pct()))
                            .url(q.url())
                    })
                    .collect(),
                empty: "None of those symbols were found. Check them in Set up.".into(),
                link: "https://finance.yahoo.com/".into(),
                ..Default::default()
            },
            "ticker" => {
                let Some(q) = list.first() else {
                    return Card::problem("That symbol wasn't found. Check it in Set up.", true);
                };
                Card {
                    title: if q.name.is_empty() { q.symbol.clone() } else { q.name.clone() },
                    badge: q.symbol.clone(),
                    value: fmt::price(q.price, &q.currency),
                    delta: format!("{} today", fmt::change(q.pct())),
                    tone: fmt::tone(q.pct()).into(),
                    sub: format!("Closed yesterday at {}", fmt::price(q.prev, &q.currency)),
                    spark: fmt::thin(&q.day, 84),
                    link: q.url(),
                    ..Default::default()
                }
            }
            _ => Card::default(),
        }
    }
}

fn main() {
    kit::run(Stocks::default());
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn symbols_are_made_safe() {
        assert_eq!(symbols("cba.ax, ^axjo;bad/sym, aapl"), ["CBA.AX", "^AXJO", "AAPL"]);
        assert_eq!(symbols("").len(), 4);
    }

    #[test]
    fn charts_read_as_quotes() {
        let v = json!({"chart": {"result": [{"meta": {"symbol": "CBA.AX", "shortName": "CBA", "currency": "AUD",
            "regularMarketPrice": 110.0, "chartPreviousClose": 100.0},
            "indicators": {"quote": [{"close": [100.5, null, 109.0]}]}}]}});
        let q = quote(&v).unwrap();
        assert_eq!(q.day, vec![100.5, 109.0]);
        assert!((q.pct() - 10.0).abs() < 1e-9);
        assert_eq!(q.url(), "https://finance.yahoo.com/quote/CBA.AX");
    }
}
