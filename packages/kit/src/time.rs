//! Times: now, today's start where you are, and ISO 8601 both ways.

use windows_sys::Win32::Foundation::SYSTEMTIME;
use windows_sys::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};

/// Seconds since 1970 (UTC).
pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Days since 1970-01-01 of a date (proleptic Gregorian).
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The date of a day number: (year, month, day).
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { yoe + era * 400 + 1 } else { yoe + era * 400 }, m, d)
}

fn secs_of(t: &SYSTEMTIME) -> i64 {
    days_from_civil(t.wYear as i64, t.wMonth as u32, t.wDay as u32) * 86_400
        + t.wHour as i64 * 3600
        + t.wMinute as i64 * 60
        + t.wSecond as i64
}

/// How far ahead of UTC the clock here is, in seconds.
pub fn offset() -> i64 {
    unsafe {
        let mut l: SYSTEMTIME = std::mem::zeroed();
        let mut u: SYSTEMTIME = std::mem::zeroed();
        GetLocalTime(&mut l);
        GetSystemTime(&mut u);
        // Rounded to the quarter hour (the two reads are a moment apart).
        ((secs_of(&l) - secs_of(&u)) as f64 / 900.0).round() as i64 * 900
    }
}

/// Seconds since 1970 of the start of today here.
pub fn today_start() -> u64 {
    let off = offset();
    let local = now() as i64 + off;
    (local - local.rem_euclid(86_400) - off).max(0) as u64
}

/// The hour of the day here (0 to 23) of a time in seconds since 1970.
pub fn local_hour(t: u64) -> u32 {
    ((t as i64 + offset()).rem_euclid(86_400) / 3600) as u32
}

/// A time as "3:05 pm" here.
pub fn clock(t: u64) -> String {
    let s = (t as i64 + offset()).rem_euclid(86_400);
    let (h, m) = (s / 3600, (s % 3600) / 60);
    let (h12, pm) = (if h % 12 == 0 { 12 } else { h % 12 }, h >= 12);
    format!("{h12}:{m:02} {}", if pm { "pm" } else { "am" })
}

/// "2026-12-24T08:00:00Z" for a time in seconds since 1970.
pub fn iso(t: u64) -> String {
    let days = (t / 86_400) as i64;
    let (y, m, d) = civil_from_days(days);
    let s = t % 86_400;
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", s / 3600, (s % 3600) / 60, s % 60)
}

/// Reads an ISO 8601 time ("2026-12-24T08:00:00.123Z", "...+10:00") as seconds since 1970.
pub fn parse_iso(s: &str) -> Option<u64> {
    let s = s.trim();
    let num = |a: usize, b: usize| s.get(a..b)?.parse::<i64>().ok();
    let (y, mo, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (h, mi, se) = (num(11, 13).unwrap_or(0), num(14, 16).unwrap_or(0), num(17, 19).unwrap_or(0));
    let mut t = days_from_civil(y, mo as u32, d as u32) * 86_400 + h * 3600 + mi * 60 + se;
    // A zone after the time: Z, or +hh:mm / -hh:mm.
    let tail = s.get(19..).unwrap_or("");
    let tail = tail.trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    if let Some(sign) = tail.chars().next().filter(|c| *c == '+' || *c == '-') {
        let z = &tail[1..];
        let zh: i64 = z.get(0..2)?.parse().ok()?;
        let zm: i64 = z.get(3..5).or(z.get(2..4)).and_then(|v| v.parse().ok()).unwrap_or(0);
        let off = zh * 3600 + zm * 60;
        t += if sign == '+' { -off } else { off };
    }
    (t >= 0).then_some(t as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_round_trip() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(civil_from_days(days_from_civil(2026, 12, 24)), (2026, 12, 24));
        assert_eq!(civil_from_days(days_from_civil(2024, 2, 29)), (2024, 2, 29));
        let t = parse_iso("2026-12-24T08:30:15Z").unwrap();
        assert_eq!(iso(t), "2026-12-24T08:30:15Z");
        assert_eq!(parse_iso("2026-12-24T18:30:15.250+10:00"), Some(t));
        assert_eq!(parse_iso("2026-12-24T03:30:15-05:00"), Some(t));
        assert_eq!(parse_iso("nope"), None);
    }
}
