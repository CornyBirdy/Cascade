//! Stripe's cards for Cascade's widgets panel: sales today (with the last
//! seven days as a small graph), the balance, and the latest payments.
//! Asks for a restricted key that can only read charges and the balance.

#![windows_subsystem = "windows"]

use std::collections::HashMap;

use kit::{fmt, http, time, Card, Ctx, Row, Service};
use serde_json::Value;

const API: &str = "https://api.stripe.com/v1";

struct Stripe;

fn call(path: &str, key: &str) -> Result<Value, http::Error> {
    let auth = format!("Bearer {key}");
    http::get_json(&format!("{API}{path}"), &[("Authorization", auth.as_str()), ("User-Agent", "Cascade")])
}

/// Stripe's amounts are in the smallest unit (cents) but for a few currencies.
fn units(amount: i64, code: &str) -> f64 {
    if fmt::zero_decimal(code) {
        amount as f64
    } else {
        amount as f64 / 100.0
    }
}

fn problem(e: &http::Error) -> Card {
    if let http::Error::Status(403, _) = e {
        return Card::problem("The key can't read this. Give it Read on Charges and Balance.", true);
    }
    Card::from_error(e, "Stripe")
}

/// Charges since `t`, newest first (at most 500).
fn charges_since(key: &str, t: u64) -> Result<Vec<Value>, http::Error> {
    let mut out = Vec::new();
    let mut after = String::new();
    for _ in 0..5 {
        let v = call(&format!("/charges?limit=100&created[gte]={t}{after}"), key)?;
        let page = v["data"].as_array().cloned().unwrap_or_default();
        let more = v["has_more"].as_bool().unwrap_or(false);
        if let Some(id) = page.last().and_then(|c| c["id"].as_str()) {
            after = format!("&starting_after={id}");
        }
        out.extend(page);
        if !more {
            break;
        }
    }
    Ok(out)
}

/// Each of the last 7 days' net sales in the most used currency (oldest
/// first), today's count, and that currency.
fn by_day(charges: &[Value], today: u64) -> ([f32; 7], usize, String) {
    let mut per: HashMap<String, ([f32; 7], usize)> = HashMap::new();
    for c in charges {
        if c["status"] != "succeeded" || c["paid"] != true {
            continue;
        }
        let t = c["created"].as_u64().unwrap_or(0);
        let code = c["currency"].as_str().unwrap_or("aud").to_string();
        let net = c["amount"].as_i64().unwrap_or(0) - c["amount_refunded"].as_i64().unwrap_or(0);
        let back = if t >= today { 0 } else { (today - t).div_ceil(86_400) as usize };
        if back >= 7 {
            continue;
        }
        let e = per.entry(code.clone()).or_default();
        e.0[6 - back] += units(net, &code) as f32;
        if back == 0 {
            e.1 += 1;
        }
    }
    let top = per.iter().max_by(|a, b| a.1 .0.iter().sum::<f32>().total_cmp(&b.1 .0.iter().sum::<f32>()));
    match top {
        Some((code, (days, n))) => (*days, *n, code.clone()),
        None => ([0.0; 7], 0, "aud".into()),
    }
}

fn sales(key: &str) -> Card {
    let today = time::today_start();
    let charges = match charges_since(key, today - 6 * 86_400) {
        Ok(c) => c,
        Err(e) => return problem(&e),
    };
    let (days, count, code) = by_day(&charges, today);
    let week: f32 = days.iter().sum();
    let before = days[..6].iter().sum::<f32>() / 6.0;
    let (delta, tone) = if before > 0.0 {
        let pct = (days[6] - before) as f64 / before as f64 * 100.0;
        (format!("{} vs daily average", fmt::change(pct)), fmt::tone(pct))
    } else {
        (String::new(), "")
    };
    Card {
        title: "Stripe sales".into(),
        value: fmt::money(days[6] as f64, &code),
        delta,
        tone: tone.into(),
        sub: format!(
            "{count} payment{} today \u{b7} {} this week",
            if count == 1 { "" } else { "s" },
            fmt::money(week as f64, &code)
        ),
        spark: days.to_vec(),
        link: "https://dashboard.stripe.com/payments".into(),
        ..Default::default()
    }
}

fn balance(key: &str) -> Card {
    let v = match call("/balance", key) {
        Ok(v) => v,
        Err(e) => return problem(&e),
    };
    let list = |k: &str| -> Vec<(String, f64)> {
        v[k].as_array()
            .map(|a| {
                a.iter()
                    .map(|b| {
                        let code = b["currency"].as_str().unwrap_or("aud").to_string();
                        let amt = units(b["amount"].as_i64().unwrap_or(0), &code);
                        (code, amt)
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let (avail, pending) = (list("available"), list("pending"));
    let Some((code, first)) = avail.first().cloned() else {
        return Card { title: "Stripe balance".into(), empty: "No balance yet".into(), ..Default::default() };
    };
    let soon = pending.iter().find(|(c, _)| *c == code).map_or(0.0, |p| p.1);
    let mut rows = Vec::new();
    for (c, a) in avail.iter().skip(1) {
        rows.push(Row::new(c.to_ascii_uppercase()).value(fmt::money(*a, c)).under("Available"));
    }
    Card {
        title: "Stripe balance".into(),
        value: fmt::money(first, &code),
        sub: format!("Available \u{b7} {} on the way", fmt::money(soon, &code)),
        rows,
        link: "https://dashboard.stripe.com/balance/overview".into(),
        ..Default::default()
    }
}

fn payments(key: &str) -> Card {
    let v = match call("/charges?limit=10", key) {
        Ok(v) => v,
        Err(e) => return problem(&e),
    };
    let rows = v["data"].as_array().map(|a| a.iter().map(payment_row).collect::<Vec<_>>()).unwrap_or_default();
    Card {
        title: "Latest payments".into(),
        rows,
        empty: "No payments yet".into(),
        link: "https://dashboard.stripe.com/payments".into(),
        ..Default::default()
    }
}

fn payment_row(c: &Value) -> Row {
    let code = c["currency"].as_str().unwrap_or("aud");
    let amount = units(c["amount"].as_i64().unwrap_or(0), code);
    let who = [&c["billing_details"]["name"], &c["billing_details"]["email"], &c["description"]]
        .into_iter()
        .find_map(|v| v.as_str().filter(|s| !s.is_empty()))
        .unwrap_or("Payment");
    let (state, tone) = if c["refunded"] == true {
        ("Refunded", "")
    } else if c["disputed"] == true {
        ("Disputed", "bad")
    } else {
        match c["status"].as_str().unwrap_or("") {
            "succeeded" => ("Paid", "good"),
            "failed" => ("Failed", "bad"),
            _ => ("Pending", "warn"),
        }
    };
    let id = c["id"].as_str().unwrap_or("");
    let pi = c["payment_intent"].as_str().unwrap_or(id);
    Row::new(who)
        .under(format!("{state} \u{b7} {}", fmt::ago(c["created"].as_u64().unwrap_or(0))))
        .value(fmt::money(amount, code))
        .tone(tone)
        .url(format!("https://dashboard.stripe.com/payments/{pi}"))
}

impl Service for Stripe {
    fn read(&mut self, widget: &str, ctx: &Ctx) -> Card {
        let key = ctx.opt("key");
        if key.is_empty() {
            return Card::problem("Add a Stripe restricted key in Set up to see this.", true);
        }
        if key.starts_with("sk_") {
            return Card::problem(
                "That's a secret key that can do anything. Make a restricted key (rk_) in Set up instead.",
                true,
            );
        }
        match widget {
            "sales" => sales(key),
            "balance" => balance(key),
            "payments" => payments(key),
            _ => Card::default(),
        }
    }
}

fn main() {
    kit::run(Stripe);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sales_add_up_in_the_main_currency() {
        let today = 1_000_000 * 86_400;
        let c = |t: u64, a: i64, r: i64, cur: &str| json!({"status": "succeeded", "paid": true, "created": t, "amount": a, "amount_refunded": r, "currency": cur});
        let list = [
            c(today + 5, 1000, 0, "aud"),
            c(today + 9, 500, 200, "aud"),
            c(today - 10, 300, 0, "aud"),
            c(today, 100, 0, "usd"),
        ];
        let (days, n, code) = by_day(&list, today);
        assert_eq!(code, "aud");
        assert_eq!(days[6], 13.0);
        assert_eq!(days[5], 3.0);
        assert_eq!(n, 2);
        assert_eq!(units(500, "jpy"), 500.0);
    }

    #[test]
    fn payments_name_who_paid() {
        let r = payment_row(&json!({"id": "ch_1", "payment_intent": "pi_1", "amount": 1999, "currency": "aud",
            "status": "succeeded", "billing_details": {"name": null, "email": "a@b.c"}, "created": 0}));
        assert_eq!(r.text, "a@b.c");
        assert_eq!(r.value, "A$19.99");
        assert_eq!(r.url, "https://dashboard.stripe.com/payments/pi_1");
    }
}
