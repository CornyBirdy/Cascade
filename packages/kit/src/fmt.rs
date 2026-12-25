//! Numbers as the cards show them: money, short counts, changes, "ago".

/// 1234567.891 -> "1,234,567.89" (`places` after the point).
pub fn grouped(v: f64, places: usize) -> String {
    let neg = v < 0.0;
    let s = format!("{:.*}", places, v.abs());
    let (int, frac) = s.split_once('.').map_or((s.as_str(), ""), |(a, b)| (a, b));
    let mut out = String::new();
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    if !frac.is_empty() {
        out.push('.');
        out.push_str(frac);
    }
    if neg {
        format!("-{out}")
    } else {
        out
    }
}

/// A currency's sign ("A$" for AUD), or its code after the amount.
fn symbol(code: &str) -> Option<&'static str> {
    Some(match code.to_ascii_lowercase().as_str() {
        "usd" => "$",
        "aud" => "A$",
        "cad" => "C$",
        "nzd" => "NZ$",
        "eur" => "\u{20ac}",
        "gbp" => "\u{a3}",
        "jpy" => "\u{a5}",
        "inr" => "\u{20b9}",
        "krw" => "\u{20a9}",
        "sgd" => "S$",
        "hkd" => "HK$",
        _ => return None,
    })
}

/// Currencies counted in whole units (no cents) by Stripe and the like.
pub fn zero_decimal(code: &str) -> bool {
    matches!(
        code.to_ascii_lowercase().as_str(),
        "bif"
            | "clp"
            | "djf"
            | "gnf"
            | "jpy"
            | "kmf"
            | "krw"
            | "mga"
            | "pyg"
            | "rwf"
            | "ugx"
            | "vnd"
            | "vuv"
            | "xaf"
            | "xof"
            | "xpf"
    )
}

/// An amount of money: "A$1,234.56", "1,234.56 CHF".
pub fn money(v: f64, code: &str) -> String {
    let places = if zero_decimal(code) { 0 } else { 2 };
    match symbol(code) {
        Some(s) if v < 0.0 => format!("-{s}{}", grouped(-v, places)),
        Some(s) => format!("{s}{}", grouped(v, places)),
        None => format!("{} {}", grouped(v, places), code.to_ascii_uppercase()),
    }
}

/// A price, with as many places as a small one needs: "A$98,123", "A$0.0421".
pub fn price(v: f64, code: &str) -> String {
    let places = match v.abs() {
        x if x >= 1000.0 => 0,
        x if x >= 1.0 => 2,
        x if x >= 0.01 => 4,
        _ => 6,
    };
    match symbol(code) {
        Some(s) => format!("{s}{}", grouped(v, places)),
        None => format!("{} {}", grouped(v, places), code.to_ascii_uppercase()),
    }
}

/// A big count made short: 950, 12.3k, 4.5M, 1.2B.
pub fn short(v: f64) -> String {
    let a = v.abs();
    let (n, unit) = match a {
        x if x >= 1e9 => (v / 1e9, "B"),
        x if x >= 1e6 => (v / 1e6, "M"),
        x if x >= 1e4 => (v / 1e3, "k"),
        _ => return grouped(v, 0),
    };
    let s = if n.abs() >= 100.0 { format!("{n:.0}") } else { format!("{n:.1}") };
    format!("{}{unit}", s.trim_end_matches(".0"))
}

/// A change in percent, signed: "+2.4%", "-0.8%".
pub fn change(pct: f64) -> String {
    format!("{}{:.1}%", if pct >= 0.0 { "+" } else { "" }, pct)
}

/// The tone for a change: good up, bad down.
pub fn tone(v: f64) -> &'static str {
    if v > 0.0 {
        "good"
    } else if v < 0.0 {
        "bad"
    } else {
        ""
    }
}

/// How long ago a time was, short: "now", "5m", "3h", "2d".
pub fn ago(t: u64) -> String {
    let s = crate::time::now().saturating_sub(t);
    match s {
        0..60 => "now".into(),
        60..3600 => format!("{}m", s / 60),
        3600..86_400 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86_400),
    }
}

/// `v` cut to about `n` points (evenly picked), for a small graph.
pub fn thin(v: &[f32], n: usize) -> Vec<f32> {
    if v.len() <= n || n < 2 {
        return v.to_vec();
    }
    (0..n).map(|i| v[i * (v.len() - 1) / (n - 1)]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_numbers() {
        assert_eq!(grouped(1234567.891, 2), "1,234,567.89");
        assert_eq!(grouped(999.0, 0), "999");
        assert_eq!(grouped(-1000.5, 1), "-1,000.5");
        assert_eq!(money(1234.5, "aud"), "A$1,234.50");
        assert_eq!(money(1200.0, "JPY"), "\u{a5}1,200");
        assert_eq!(money(5.0, "chf"), "5.00 CHF");
        assert_eq!(money(-3.0, "usd"), "-$3.00");
        assert_eq!(price(98123.4, "usd"), "$98,123");
        assert_eq!(price(0.04213, "usd"), "$0.0421");
        assert_eq!(short(950.0), "950");
        assert_eq!(short(12_340.0), "12.3k");
        assert_eq!(short(4_500_000.0), "4.5M");
        assert_eq!(short(2_000_000.0), "2M");
        assert_eq!(change(2.44), "+2.4%");
        assert_eq!(change(-0.8), "-0.8%");
        assert_eq!(thin(&[1.0, 2.0, 3.0, 4.0, 5.0], 3), vec![1.0, 3.0, 5.0]);
    }
}
