//! The time in other places, for the widgets panel's World clocks card:
//! Windows' own time zones (summer time included), found by city name from
//! a short list, or by a Windows time zone's name ("Label=Tokyo Standard
//! Time"). Nothing is looked up online.

use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};
use windows::Win32::System::Time::{
    EnumDynamicTimeZoneInformation, SystemTimeToTzSpecificLocalTimeEx, DYNAMIC_TIME_ZONE_INFORMATION,
};

/// Cities and the Windows time zone each is in.
const CITIES: &[(&str, &str)] = &[
    ("Sydney", "AUS Eastern Standard Time"),
    ("Melbourne", "AUS Eastern Standard Time"),
    ("Canberra", "AUS Eastern Standard Time"),
    ("Brisbane", "E. Australia Standard Time"),
    ("Adelaide", "Cen. Australia Standard Time"),
    ("Darwin", "AUS Central Standard Time"),
    ("Perth", "W. Australia Standard Time"),
    ("Hobart", "Tasmania Standard Time"),
    ("Auckland", "New Zealand Standard Time"),
    ("Wellington", "New Zealand Standard Time"),
    ("Tokyo", "Tokyo Standard Time"),
    ("Seoul", "Korea Standard Time"),
    ("Beijing", "China Standard Time"),
    ("Shanghai", "China Standard Time"),
    ("Hong Kong", "China Standard Time"),
    ("Taipei", "Taipei Standard Time"),
    ("Singapore", "Singapore Standard Time"),
    ("Manila", "Singapore Standard Time"),
    ("Kuala Lumpur", "Singapore Standard Time"),
    ("Bangkok", "SE Asia Standard Time"),
    ("Jakarta", "SE Asia Standard Time"),
    ("Hanoi", "SE Asia Standard Time"),
    ("Mumbai", "India Standard Time"),
    ("Delhi", "India Standard Time"),
    ("Dubai", "Arabian Standard Time"),
    ("Moscow", "Russian Standard Time"),
    ("Istanbul", "Turkey Standard Time"),
    ("Athens", "GTB Standard Time"),
    ("Cairo", "Egypt Standard Time"),
    ("Johannesburg", "South Africa Standard Time"),
    ("Berlin", "W. Europe Standard Time"),
    ("Amsterdam", "W. Europe Standard Time"),
    ("Rome", "W. Europe Standard Time"),
    ("Stockholm", "W. Europe Standard Time"),
    ("Paris", "Romance Standard Time"),
    ("Madrid", "Romance Standard Time"),
    ("Brussels", "Romance Standard Time"),
    ("London", "GMT Standard Time"),
    ("Dublin", "GMT Standard Time"),
    ("Lisbon", "GMT Standard Time"),
    ("Reykjavik", "Greenwich Standard Time"),
    ("UTC", "UTC"),
    ("São Paulo", "E. South America Standard Time"),
    ("Sao Paulo", "E. South America Standard Time"),
    ("Buenos Aires", "Argentina Standard Time"),
    ("New York", "Eastern Standard Time"),
    ("Toronto", "Eastern Standard Time"),
    ("Washington", "Eastern Standard Time"),
    ("Chicago", "Central Standard Time"),
    ("Mexico City", "Central Standard Time (Mexico)"),
    ("Denver", "Mountain Standard Time"),
    ("Phoenix", "US Mountain Standard Time"),
    ("Los Angeles", "Pacific Standard Time"),
    ("San Francisco", "Pacific Standard Time"),
    ("Seattle", "Pacific Standard Time"),
    ("Vancouver", "Pacific Standard Time"),
    ("Anchorage", "Alaskan Standard Time"),
    ("Honolulu", "Hawaiian Standard Time"),
];

/// One clock on the card: its name and Windows' time zone (None: not found).
pub struct Clock {
    pub label: String,
    zone: Option<DYNAMIC_TIME_ZONE_INFORMATION>,
}

impl Clock {
    /// The time there now.
    pub fn now(&self) -> Option<SYSTEMTIME> {
        let zone = self.zone.as_ref()?;
        let utc = unsafe { GetSystemTime() };
        let mut out = SYSTEMTIME::default();
        unsafe { SystemTimeToTzSpecificLocalTimeEx(Some(zone), &utc, &mut out).ok()? };
        Some(out)
    }
}

/// The Windows time zone a name stands for: a city on the list, or the
/// zone's own name ("Tokyo Standard Time", any case).
pub fn zone_name(name: &str) -> Option<&'static str> {
    let n = name.trim();
    CITIES.iter().find(|(c, _)| c.eq_ignore_ascii_case(n)).map(|(_, z)| *z)
}

/// The `world_clocks` setting ("London, New York, Work=Tokyo Standard Time")
/// as (label, zone name) pairs, at most `max`.
pub fn parse(list: &str, max: usize) -> Vec<(String, String)> {
    list.split(',')
        .filter_map(|part| {
            let part = part.trim();
            if part.is_empty() {
                return None;
            }
            let (label, zone) = match part.split_once('=') {
                Some((l, z)) => (l.trim().to_string(), z.trim().to_string()),
                None => (part.to_string(), part.to_string()),
            };
            let zone = zone_name(&zone).map(str::to_string).unwrap_or(zone);
            Some((label, zone))
        })
        .take(max)
        .collect()
}

/// The clocks for `list`, each with Windows' time zone looked up.
pub fn clocks(list: &str, max: usize) -> Vec<Clock> {
    let wanted = parse(list, max);
    if wanted.is_empty() {
        return Vec::new();
    }
    let zones = all_zones();
    wanted
        .into_iter()
        .map(|(label, zone)| {
            let zone = zones.iter().find(|z| key_name(z).eq_ignore_ascii_case(&zone)).copied();
            Clock { label, zone }
        })
        .collect()
}

fn key_name(z: &DYNAMIC_TIME_ZONE_INFORMATION) -> String {
    let n = z.TimeZoneKeyName.iter().position(|&c| c == 0).unwrap_or(z.TimeZoneKeyName.len());
    String::from_utf16_lossy(&z.TimeZoneKeyName[..n])
}

fn all_zones() -> Vec<DYNAMIC_TIME_ZONE_INFORMATION> {
    let mut out = Vec::new();
    for i in 0..400u32 {
        let mut z = DYNAMIC_TIME_ZONE_INFORMATION::default();
        if unsafe { EnumDynamicTimeZoneInformation(i, &mut z) } != 0 {
            break;
        }
        out.push(z);
    }
    out
}

/// Minutes `there` is ahead of the clock here (negative: behind).
pub fn minutes_ahead(there: &SYSTEMTIME) -> i64 {
    let here = unsafe { GetLocalTime() };
    let mins = |t: &SYSTEMTIME| {
        crate::ics::days_from_civil(t.wYear as i32, t.wMonth as u32, t.wDay as u32) * 1440
            + t.wHour as i64 * 60
            + t.wMinute as i64
    };
    mins(there) - mins(&here)
}

/// "+9 h", "−2 h 30", "Same time", for the line under a clock's name, and
/// whether it's another day there ("Tomorrow, +9 h").
pub fn difference(there: &SYSTEMTIME) -> String {
    let ahead = minutes_ahead(there);
    let here = unsafe { GetLocalTime() };
    let day = if there.wDay != here.wDay {
        if ahead > 0 {
            "Tomorrow, "
        } else {
            "Yesterday, "
        }
    } else {
        "Today, "
    };
    if ahead == 0 {
        return format!("{day}same time");
    }
    let sign = if ahead > 0 { "+" } else { "\u{2212}" };
    let (h, m) = (ahead.abs() / 60, ahead.abs() % 60);
    if m == 0 {
        format!("{day}{sign}{h} h")
    } else {
        format!("{day}{sign}{h} h {m:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cities_and_zones_parse() {
        let p = parse("London, new york ,Work=Tokyo Standard Time,, Nowhere", 6);
        assert_eq!(p[0], ("London".to_string(), "GMT Standard Time".to_string()));
        assert_eq!(p[1], ("new york".to_string(), "Eastern Standard Time".to_string()));
        assert_eq!(p[2], ("Work".to_string(), "Tokyo Standard Time".to_string()));
        assert_eq!(p[3], ("Nowhere".to_string(), "Nowhere".to_string()));
        assert_eq!(parse("A,B,C", 2).len(), 2);
    }
}
