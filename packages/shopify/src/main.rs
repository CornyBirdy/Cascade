//! Shopify's cards for Cascade's widgets panel: today's sales (with the
//! last seven days as a small graph) and the latest orders.
//!
//! Signs in one of two ways: an app made in Shopify's Dev Dashboard (client
//! ID and secret, swapped for a key that lasts a day with the client
//! credentials grant), or an older admin-made custom app's `shpat_` token.

#![windows_subsystem = "windows"]

use kit::{fmt, http, time, Card, Ctx, Row, Service};
use serde_json::{json, Value};

const VERSION: &str = "2026-10";

#[derive(Default)]
struct Shopify {
    /// The day key from the client credentials grant, and when it runs out.
    key: Option<(String, u64)>,
}

/// "My-Store" / "https://my-store.myshopify.com/admin" -> "my-store.myshopify.com".
fn store_host(s: &str) -> Option<String> {
    let s = s.trim().trim_start_matches("https://").trim_start_matches("http://");
    let s = s.split('/').next().unwrap_or("").to_ascii_lowercase();
    let s = if s.contains('.') { s } else { format!("{s}.myshopify.com") };
    let name = s.strip_suffix(".myshopify.com")?;
    (!name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')).then_some(s)
}

impl Shopify {
    fn token(&mut self, host: &str, ctx: &Ctx) -> Result<String, Box<Card>> {
        let legacy = ctx.opt("token");
        if !legacy.is_empty() {
            return Ok(legacy.to_string());
        }
        let (id, secret) = (ctx.opt("client_id"), ctx.opt("client_secret"));
        if id.is_empty() || secret.is_empty() {
            return Err(Box::new(Card::problem("Add your app's client ID and secret in Set up to see this.", true)));
        }
        if let Some((k, until)) = &self.key {
            if time::now() + 300 < *until {
                return Ok(k.clone());
            }
        }
        let body = format!(
            "grant_type=client_credentials&client_id={}&client_secret={}",
            http::escape(id),
            http::escape(secret)
        );
        let h = [("Content-Type", "application/x-www-form-urlencoded"), ("User-Agent", "Cascade")];
        let v = match http::post_json(&format!("https://{host}/admin/oauth/access_token"), &h, body.as_bytes()) {
            Ok(v) => v,
            Err(http::Error::Status(400..=403, why)) => {
                let hint = if why.contains("shop_not_permitted") {
                    "Shopify says that app isn't for this store. Make it in the same Dev Dashboard as the store."
                } else {
                    "Shopify turned the client ID or secret down. Check them in Set up."
                };
                return Err(Box::new(Card::problem(hint, true)));
            }
            Err(e) => return Err(Box::new(Card::from_error(&e, "Shopify"))),
        };
        let Some(k) = v["access_token"].as_str() else {
            return Err(Box::new(Card::problem(
                "Shopify didn't give a key. Check the app is installed on the store.",
                true,
            )));
        };
        let life = v["expires_in"].as_u64().unwrap_or(86_400);
        self.key = Some((k.to_string(), time::now() + life));
        Ok(k.to_string())
    }

    fn query(&mut self, ctx: &Ctx, q: &str) -> Result<(String, Value), Box<Card>> {
        let Some(host) = store_host(ctx.opt("store")) else {
            return Err(Box::new(Card::problem("Add your store's myshopify.com address in Set up.", true)));
        };
        let token = self.token(&host, ctx)?;
        let body = json!({ "query": q }).to_string();
        let h = [
            ("X-Shopify-Access-Token", token.as_str()),
            ("Content-Type", "application/json"),
            ("User-Agent", "Cascade"),
        ];
        match http::post_json(&format!("https://{host}/admin/api/{VERSION}/graphql.json"), &h, body.as_bytes()) {
            Ok(v) => {
                if let Some(e) = v["errors"][0]["message"].as_str() {
                    let scope = e.contains("access") || e.contains("scope");
                    return Err(Box::new(Card::problem(
                        if scope {
                            "The app can't read orders. Give it the read_orders scope and install it again.".into()
                        } else {
                            format!("Shopify: {e}")
                        },
                        scope,
                    )));
                }
                Ok((host, v))
            }
            Err(e) => {
                if matches!(e, http::Error::Status(401, _)) {
                    self.key = None;
                }
                Err(Box::new(Card::from_error(&e, "Shopify")))
            }
        }
    }
}

fn orders_since(t: u64) -> String {
    format!(
        "{{ orders(first: 250, sortKey: CREATED_AT, reverse: true, query: \"created_at:>='{}' AND -status:cancelled\") \
         {{ nodes {{ createdAt totalPriceSet {{ shopMoney {{ amount currencyCode }} }} }} }} }}",
        time::iso(t)
    )
}

const LATEST: &str = "{ orders(first: 10, sortKey: CREATED_AT, reverse: true) { nodes { name createdAt \
    displayFinancialStatus displayFulfillmentStatus customer { displayName } \
    totalPriceSet { shopMoney { amount currencyCode } } } } }";

fn amount(n: &Value) -> (f64, String) {
    let m = &n["totalPriceSet"]["shopMoney"];
    let a = m["amount"].as_str().and_then(|s| s.parse().ok()).unwrap_or(0.0);
    (a, m["currencyCode"].as_str().unwrap_or("AUD").to_string())
}

/// Each of the last 7 days' totals (oldest first), and today's count.
fn by_day(nodes: &[Value], today: u64) -> ([f32; 7], usize, String) {
    let mut days = [0f32; 7];
    let mut count = 0;
    let mut code = String::from("AUD");
    for n in nodes {
        let Some(t) = n["createdAt"].as_str().and_then(time::parse_iso) else { continue };
        let (a, c) = amount(n);
        code = c;
        let back = if t >= today { 0 } else { (today - t).div_ceil(86_400) as usize };
        if back < 7 {
            days[6 - back] += a as f32;
        }
        if t >= today {
            count += 1;
        }
    }
    (days, count, code)
}

impl Service for Shopify {
    fn options_changed(&mut self, _ctx: &Ctx) {
        self.key = None;
    }

    fn read(&mut self, widget: &str, ctx: &Ctx) -> Card {
        match widget {
            "sales" => {
                let today = time::today_start();
                let (host, v) = match self.query(ctx, &orders_since(today - 6 * 86_400)) {
                    Ok(v) => v,
                    Err(c) => return *c,
                };
                let nodes = v["data"]["orders"]["nodes"].as_array().cloned().unwrap_or_default();
                let (days, count, code) = by_day(&nodes, today);
                let week: f32 = days.iter().sum();
                Card {
                    title: "Store sales".into(),
                    value: fmt::money(days[6] as f64, &code),
                    sub: format!(
                        "{count} order{} today \u{b7} {} this week",
                        if count == 1 { "" } else { "s" },
                        fmt::money(week as f64, &code)
                    ),
                    spark: days.to_vec(),
                    link: format!("https://{host}/admin/analytics"),
                    ..Default::default()
                }
            }
            "orders" => {
                let (host, v) = match self.query(ctx, LATEST) {
                    Ok(v) => v,
                    Err(c) => return *c,
                };
                let nodes = v["data"]["orders"]["nodes"].as_array().cloned().unwrap_or_default();
                let rows = nodes
                    .iter()
                    .map(|n| {
                        let (a, code) = amount(n);
                        let paid = n["displayFinancialStatus"].as_str().unwrap_or("").replace('_', " ").to_lowercase();
                        let sent =
                            n["displayFulfillmentStatus"].as_str().unwrap_or("").replace('_', " ").to_lowercase();
                        let when = n["createdAt"].as_str().and_then(time::parse_iso).map(fmt::ago).unwrap_or_default();
                        let who = n["customer"]["displayName"].as_str().unwrap_or("Guest");
                        Row::new(format!("{} \u{b7} {who}", n["name"].as_str().unwrap_or("")))
                            .under(format!("{paid} \u{b7} {sent} \u{b7} {when}"))
                            .value(fmt::money(a, &code))
                            .tone(if sent == "unfulfilled" { "warn" } else { "" })
                            .url(format!("https://{host}/admin/orders"))
                    })
                    .collect::<Vec<_>>();
                Card {
                    title: "Latest orders".into(),
                    rows,
                    empty: "No orders yet".into(),
                    link: format!("https://{host}/admin/orders"),
                    ..Default::default()
                }
            }
            _ => Card::default(),
        }
    }
}

fn main() {
    kit::run(Shopify::default());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stores_read_as_hosts() {
        assert_eq!(store_host("My-Store").as_deref(), Some("my-store.myshopify.com"));
        assert_eq!(store_host("https://a1.myshopify.com/admin").as_deref(), Some("a1.myshopify.com"));
        assert_eq!(store_host("evil.com"), None);
        assert_eq!(store_host("a.b.myshopify.com"), None);
        assert_eq!(store_host(""), None);
    }

    #[test]
    fn days_add_up() {
        let today = 1_000_000 * 86_400;
        let n = |t: u64, a: &str| json!({"createdAt": time::iso(t), "totalPriceSet": {"shopMoney": {"amount": a, "currencyCode": "AUD"}}});
        let nodes = [n(today + 60, "10.5"), n(today + 120, "4.5"), n(today - 3600, "7")];
        let (days, count, code) = by_day(&nodes, today);
        assert_eq!(days[6], 15.0);
        assert_eq!(days[5], 7.0);
        assert_eq!(count, 2);
        assert_eq!(code, "AUD");
    }
}
