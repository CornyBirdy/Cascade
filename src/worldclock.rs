//! The time in other places, for the widgets panel's World clocks card:
//! Windows' own time zones (summer time included), found by city name from
//! a short list, or by a Windows time zone's name ("Label=Tokyo Standard
//! Time"). Nothing is looked up online. Clock's World clock uses it too:
//! search over every Windows time zone's cities, where a city sits on the
//! map, and the time there at another moment (Compare).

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
        self.at(0)
    }

    /// The time there `offset_ms` from now (Compare's slider).
    pub fn at(&self, offset_ms: i64) -> Option<SYSTEMTIME> {
        let zone = self.zone.as_ref()?;
        let utc = utc_at(offset_ms)?;
        let mut out = SYSTEMTIME::default();
        unsafe { SystemTimeToTzSpecificLocalTimeEx(Some(zone), &utc, &mut out).ok()? };
        Some(out)
    }
}

/// UTC `offset_ms` from now.
pub fn utc_at(offset_ms: i64) -> Option<SYSTEMTIME> {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToFileTime};
    let now = unsafe { GetSystemTime() };
    if offset_ms == 0 {
        return Some(now);
    }
    let mut ft = FILETIME::default();
    unsafe { SystemTimeToFileTime(&now, &mut ft).ok()? };
    let t = ((ft.dwHighDateTime as i64) << 32 | ft.dwLowDateTime as i64) + offset_ms * 10_000;
    let ft = FILETIME { dwLowDateTime: t as u32, dwHighDateTime: (t >> 32) as u32 };
    let mut out = SYSTEMTIME::default();
    unsafe { FileTimeToSystemTime(&ft, &mut out).ok()? };
    Some(out)
}

/// The time here `offset_ms` from now.
pub fn local_at(offset_ms: i64) -> Option<SYSTEMTIME> {
    use windows::Win32::System::Time::SystemTimeToTzSpecificLocalTime;
    if offset_ms == 0 {
        return Some(unsafe { GetLocalTime() });
    }
    let utc = utc_at(offset_ms)?;
    let mut out = SYSTEMTIME::default();
    unsafe { SystemTimeToTzSpecificLocalTime(None, &utc, &mut out).ok()? };
    Some(out)
}

/// Where cities sit, for the World clock's map: (city, latitude, longitude).
const POSITIONS: &[(&str, f32, f32)] = &[
    ("Sydney", -33.9, 151.2),
    ("Melbourne", -37.8, 145.0),
    ("Canberra", -35.3, 149.1),
    ("Brisbane", -27.5, 153.0),
    ("Adelaide", -34.9, 138.6),
    ("Darwin", -12.5, 130.8),
    ("Perth", -31.95, 115.9),
    ("Hobart", -42.9, 147.3),
    ("Auckland", -36.8, 174.8),
    ("Wellington", -41.3, 174.8),
    ("Tokyo", 35.7, 139.7),
    ("Seoul", 37.6, 127.0),
    ("Beijing", 39.9, 116.4),
    ("Shanghai", 31.2, 121.5),
    ("Hong Kong", 22.3, 114.2),
    ("Taipei", 25.0, 121.6),
    ("Singapore", 1.35, 103.8),
    ("Manila", 14.6, 121.0),
    ("Kuala Lumpur", 3.1, 101.7),
    ("Bangkok", 13.8, 100.5),
    ("Jakarta", -6.2, 106.8),
    ("Hanoi", 21.0, 105.8),
    ("Mumbai", 19.1, 72.9),
    ("Delhi", 28.6, 77.2),
    ("Dubai", 25.2, 55.3),
    ("Moscow", 55.8, 37.6),
    ("Istanbul", 41.0, 29.0),
    ("Athens", 38.0, 23.7),
    ("Cairo", 30.0, 31.2),
    ("Johannesburg", -26.2, 28.0),
    ("Berlin", 52.5, 13.4),
    ("Amsterdam", 52.4, 4.9),
    ("Rome", 41.9, 12.5),
    ("Stockholm", 59.3, 18.1),
    ("Paris", 48.9, 2.35),
    ("Madrid", 40.4, -3.7),
    ("Brussels", 50.85, 4.35),
    ("London", 51.5, -0.1),
    ("Dublin", 53.35, -6.3),
    ("Lisbon", 38.7, -9.1),
    ("Reykjavik", 64.1, -21.9),
    ("São Paulo", -23.55, -46.6),
    ("Sao Paulo", -23.55, -46.6),
    ("Buenos Aires", -34.6, -58.4),
    ("New York", 40.7, -74.0),
    ("Toronto", 43.65, -79.4),
    ("Washington", 38.9, -77.0),
    ("Chicago", 41.9, -87.6),
    ("Mexico City", 19.4, -99.1),
    ("Denver", 39.7, -105.0),
    ("Phoenix", 33.4, -112.1),
    ("Los Angeles", 34.05, -118.25),
    ("San Francisco", 37.8, -122.4),
    ("Seattle", 47.6, -122.3),
    ("Vancouver", 49.3, -123.1),
    ("Anchorage", 61.2, -149.9),
    ("Honolulu", 21.3, -157.9),
];

/// Where `city` is on the map (latitude, longitude), if it's a known one.
pub fn position(city: &str) -> Option<(f32, f32)> {
    let c = city.trim();
    POSITIONS.iter().find(|(n, ..)| n.eq_ignore_ascii_case(c)).map(|&(_, lat, lon)| (lat, lon))
}

/// A Windows time zone's name as Settings shows it ("(UTC+10:00) Canberra,
/// Melbourne, Sydney"), from the registry.
fn display_name(key: &str) -> Option<String> {
    crate::winset::reg_text(
        windows::Win32::System::Registry::HKEY_LOCAL_MACHINE,
        &format!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Time Zones\\{key}"),
        "Display",
    )
}

/// Places to add for what was typed: (city, Windows time zone, how it's
/// shown under it). Cities on the short list first, then every city in
/// Windows' time zones' names.
pub fn search(q: &str) -> Vec<(String, String, String)> {
    let q = q.trim().to_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<(String, String, String)> = Vec::new();
    let mut push = |city: &str, zone: &str, shown: String| {
        if !out.iter().any(|(c, z, _)| c.eq_ignore_ascii_case(city) && z == zone) {
            out.push((city.to_string(), zone.to_string(), shown));
        }
    };
    for (city, zone) in CITIES.iter().filter(|(c, _)| c.to_lowercase().starts_with(&q)) {
        push(city, zone, display_name(zone).unwrap_or_else(|| zone.to_string()));
    }
    for z in all_zones() {
        let key = key_name(&z);
        let shown = display_name(&key).unwrap_or_else(|| key.clone());
        let cities = shown.split_once(") ").map_or(shown.as_str(), |(_, rest)| rest);
        for city in cities.split(',').map(str::trim).filter(|c| !c.is_empty()) {
            if city.to_lowercase().contains(&q) {
                push(city, &key, shown.clone());
            }
        }
        if key.to_lowercase().contains(&q) {
            push(&key.replace(" Standard Time", ""), &key, shown.clone());
        }
    }
    out.truncate(40);
    out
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
