//! Windows Update, as Windows' Settings has it: pause updates for a week or
//! up to five, active hours (automatic, or from and to), and the Advanced
//! options' switches (updates for other Microsoft products, get me up to
//! date, download over metered connections, restart notifications, and the
//! latest updates as soon as they're ready), plus the update history.
//! Windows keeps all of these for the whole PC (HKLM\...\WindowsUpdate\UX\
//! Settings), so changing one asks for permission, where Windows' own
//! Settings asks nothing because it's built in. Checking for updates is
//! `system::check_updates`.

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;

use super::{pick, reg_dword, reg_text};
use crate::config;

const UX: &str = "SOFTWARE\\Microsoft\\WindowsUpdate\\UX\\Settings";

/// The plain switches: (key, value).
fn switch(key: &str) -> Option<&'static str> {
    Some(match key {
        "win_wu_asap" => "IsContinuousInnovationOptedIn",
        "win_wu_other" => "AllowMUUpdateService",
        "win_wu_expedite" => "IsExpedited",
        "win_wu_metered" => "AllowAutoWindowsUpdateDownloadOverMeteredNetwork",
        "win_wu_restart_note" => "RestartNotificationsAllowed2",
        _ => return None,
    })
}

/// Runs `command` as administrator off the window's thread, then shows the new values.
fn admin(what: &'static str, command: String) {
    std::thread::spawn(move || {
        let r = super::run_admin(&command);
        config::log(&format!("windows update: {what}: {r:?}"));
        super::changed();
    });
}

fn reg_add_dword(value: &str, v: u32) -> String {
    format!("reg add \"HKLM\\{UX}\" /v {value} /t REG_DWORD /d {v} /f")
}

// ------------------------------------------------------------- the clock --

/// Days since 1970-01-01 -> (year, month, day), proleptic Gregorian.
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// (year, month, day) -> days since 1970-01-01.
fn days_from(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 } as i64;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Unix seconds as Windows Update writes its times: 2026-12-24T13:00:00Z.
fn stamp(secs: i64) -> String {
    let (y, m, d) = civil(secs.div_euclid(86_400));
    let s = secs.rem_euclid(86_400);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", s / 3600, s / 60 % 60, s % 60)
}

/// Back again (just the date and time it starts with).
fn parse_stamp(text: &str) -> Option<i64> {
    let t = text.trim();
    let (date, time) = t.split_once('T')?;
    let mut d = date.split('-').map(|p| p.parse::<i64>().ok());
    let (y, m, day) = (d.next()??, d.next()??, d.next()??);
    let mut c = time.trim_end_matches('Z').split(':').map(|p| p.parse::<i64>().ok());
    let (h, min) = (c.next()??, c.next()??);
    let sec = c.next().flatten().unwrap_or(0);
    Some(days_from(y, m as u32, day as u32) * 86_400 + h * 3600 + min * 60 + sec)
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Until when updates are paused, if they are (unix seconds).
fn paused_until() -> Option<i64> {
    let until = parse_stamp(&reg_text(HKEY_LOCAL_MACHINE, UX, "PauseUpdatesExpiryTime")?)?;
    (until > now()).then_some(until)
}

fn day_label(secs: i64) -> String {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let (y, m, d) = civil(secs.div_euclid(86_400));
    format!("{d} {} {y}", MONTHS[(m as usize).clamp(1, 12) - 1])
}

const PAUSE_VALUES: [&str; 6] = [
    "PauseUpdatesStartTime",
    "PauseUpdatesExpiryTime",
    "PauseFeatureUpdatesStartTime",
    "PauseFeatureUpdatesEndTime",
    "PauseQualityUpdatesStartTime",
    "PauseQualityUpdatesEndTime",
];

fn pause_for(weeks: i64) {
    let (from, to) = (stamp(now()), stamp(now() + weeks * 7 * 86_400));
    let lines: Vec<String> = PAUSE_VALUES
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let when = if i % 2 == 0 { &from } else { &to };
            format!("reg add \"HKLM\\{UX}\" /v {v} /t REG_SZ /d {when} /f")
        })
        .collect();
    admin("pause", lines.join(" & "));
}

fn resume() {
    let lines: Vec<String> = PAUSE_VALUES.iter().map(|v| format!("reg delete \"HKLM\\{UX}\" /v {v} /f")).collect();
    admin("resume", lines.join(" & ") + " & usoclient StartInteractiveScan");
}

fn hour_label(h: u32) -> String {
    match h % 24 {
        0 => "12 AM".into(),
        12 => "12 PM".into(),
        h if h < 12 => format!("{h} AM"),
        h => format!("{} PM", h - 12),
    }
}

// -------------------------------------------------------------- the page --

pub fn get(key: &str) -> Option<String> {
    if let Some(v) = switch(key) {
        return Some((reg_dword(HKEY_LOCAL_MACHINE, UX, v) == Some(1)).to_string());
    }
    Some(match key {
        "win_wu_pause" => match paused_until() {
            Some(t) => format!("Paused until {}", day_label(t)),
            None => "Not paused".into(),
        },
        // Unset is Windows' own default: automatic.
        "win_wu_hours_auto" => (reg_dword(HKEY_LOCAL_MACHINE, UX, "SmartActiveHoursState") != Some(0)).to_string(),
        "win_wu_hours_start" => hour_label(reg_dword(HKEY_LOCAL_MACHINE, UX, "ActiveHoursStart").unwrap_or(8)),
        "win_wu_hours_end" => hour_label(reg_dword(HKEY_LOCAL_MACHINE, UX, "ActiveHoursEnd").unwrap_or(17)),
        _ => return None,
    })
}

pub fn desc(key: &str) -> Option<String> {
    match key {
        "win_wu_pause" => Some(match paused_until() {
            Some(_) => "Updates are on hold. Resume to get them now.".into(),
            None => "Holds updates back for a while (up to 5 weeks), as Windows' Settings does.".into(),
        }),
        _ => None,
    }
}

pub fn shown(key: &str) -> Option<bool> {
    match key {
        "win_wu_hours_start" | "win_wu_hours_end" => {
            Some(reg_dword(HKEY_LOCAL_MACHINE, UX, "SmartActiveHoursState") == Some(0))
        }
        _ => None,
    }
}

pub fn set(key: &str, v: &str) -> Option<()> {
    let on = v == "true";
    if let Some(value) = switch(key) {
        admin("switch", reg_add_dword(value, on as u32));
        return Some(());
    }
    match key {
        "win_wu_hours_auto" => admin("active hours", reg_add_dword("SmartActiveHoursState", on as u32)),
        _ => return None,
    }
    Some(())
}

pub fn action(key: &str, owner: HWND) -> Option<()> {
    match key {
        "win_wu_pause" => {
            let mut names: Vec<String> = (1..=5)
                .map(|w| if w == 1 { "Pause for 1 week".into() } else { format!("Pause for {w} weeks") })
                .collect();
            let paused = paused_until().is_some();
            if paused {
                names.insert(0, "Resume updates".into());
            }
            if let Some(i) = pick(owner, &names, None) {
                if paused && i == 0 {
                    resume();
                } else {
                    pause_for((i + 1 - paused as usize) as i64);
                }
            }
        }
        "win_wu_hours_start" | "win_wu_hours_end" => {
            let value = if key == "win_wu_hours_start" { "ActiveHoursStart" } else { "ActiveHoursEnd" };
            let now =
                reg_dword(HKEY_LOCAL_MACHINE, UX, value).unwrap_or(if value == "ActiveHoursStart" { 8 } else { 17 });
            let names: Vec<String> = (0..24).map(hour_label).collect();
            if let Some(h) = pick(owner, &names, Some(now as usize % 24)) {
                admin("active hours", reg_add_dword(value, h as u32));
            }
        }
        "win_wu_history" => {
            // Windows Update's own record (its COM interface), the last 15.
            std::thread::spawn(|| {
                let script = "$s=New-Object -ComObject Microsoft.Update.Session; \
                    $h=$s.CreateUpdateSearcher(); $n=$h.GetTotalHistoryCount(); \
                    if ($n -gt 0) { $h.QueryHistory(0,[Math]::Min($n,15)) | ForEach-Object { \
                    $r=@{1='In progress';2='Installed';3='Installed, with errors';4='Failed';5='Cancelled'}[[int]$_.ResultCode]; \
                    '{0:d MMM yyyy}  {1}  ({2})' -f $_.Date, $_.Title, $r } } else { 'No updates yet.' }";
                let out = super::run_output("powershell.exe", &["-NoProfile", "-NonInteractive", "-Command", script])
                    .unwrap_or_default();
                let text = out.trim();
                super::tell(if text.is_empty() {
                    "Windows Update's history couldn't be read.".into()
                } else {
                    format!("Update history (newest first)\n\n{text}")
                });
            });
        }
        "win_wu_uninstall" => crate::shell::open("appwiz.cpl"),
        _ => return None,
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamps_go_there_and_back() {
        assert_eq!(stamp(0), "1970-01-01T00:00:00Z");
        assert_eq!(stamp(1_798_120_082), "2026-12-24T13:48:02Z");
        assert_eq!(parse_stamp("2026-12-24T13:48:02Z"), Some(1_798_120_082));
        assert_eq!(parse_stamp("2051-12-31T00:00:00Z").map(stamp).as_deref(), Some("2051-12-31T00:00:00Z"));
        assert_eq!(parse_stamp("nonsense"), None);
    }

    #[test]
    fn hours_read_as_on_a_clock() {
        assert_eq!(hour_label(0), "12 AM");
        assert_eq!(hour_label(8), "8 AM");
        assert_eq!(hour_label(12), "12 PM");
        assert_eq!(hour_label(17), "5 PM");
    }
}
