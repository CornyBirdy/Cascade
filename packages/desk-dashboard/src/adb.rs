//! Talking to the phone through adb's server (127.0.0.1:5037) in its own
//! protocol, instead of starting adb.exe for each command: a command then
//! takes milliseconds, not the few hundred a new adb.exe does, and the
//! server says when phones come and go (`track`), so nothing polls.
//!
//! adb.exe is needed once, to start the server (`ensure_server`): the one
//! named in the options, else one on the PATH, else Google's platform-tools,
//! downloaded the first time into `%APPDATA%\Cascade\desk-dashboard`.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const SERVER: &str = "127.0.0.1:5037";
const PLATFORM_TOOLS: &str = "https://dl.google.com/android/repository/platform-tools-latest-windows.zip";

/// A phone (or other Android device) adb knows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Device {
    pub serial: String,
    /// `device` (ready), `unauthorized` (the phone hasn't allowed this PC
    /// yet), `offline`, and so on.
    pub state: String,
    /// As adb writes it: `SM_A125F`.
    pub model: String,
}

impl Device {
    pub fn ready(&self) -> bool {
        self.state == "device"
    }

    /// "Galaxy A12"-ish: the model as Samsung writes it on the box (SM-A125F).
    pub fn name(&self) -> String {
        if self.model.is_empty() {
            self.serial.clone()
        } else {
            self.model.replace('_', "-")
        }
    }
}

/// The devices in an `adb devices -l` style list.
pub fn parse_devices(text: &str) -> Vec<Device> {
    text.lines()
        .filter_map(|l| {
            let mut words = l.split_whitespace();
            let serial = words.next()?.to_string();
            let state = words.next()?.to_string();
            let model = words.find_map(|w| w.strip_prefix("model:")).unwrap_or("").to_string();
            Some(Device { serial, state, model })
        })
        .collect()
}

/// The device to use: the first whose model starts with `model` (case and
/// `-`/`_` don't matter), or the first of all when `model` is empty.
pub fn pick<'a>(list: &'a [Device], model: &str) -> Option<&'a Device> {
    let norm = |s: &str| s.to_ascii_uppercase().replace('-', "_");
    let want = norm(model.trim());
    list.iter().find(|d| want.is_empty() || norm(&d.model).starts_with(&want))
}

fn connect() -> std::io::Result<TcpStream> {
    let s = TcpStream::connect_timeout(&SERVER.parse().unwrap(), Duration::from_millis(800))?;
    s.set_read_timeout(Some(Duration::from_secs(10)))?;
    s.set_write_timeout(Some(Duration::from_secs(5)))?;
    let _ = s.set_nodelay(true);
    Ok(s)
}

fn send(s: &mut TcpStream, req: &str) -> std::io::Result<()> {
    s.write_all(format!("{:04x}{req}", req.len()).as_bytes())
}

fn other(why: impl Into<String>) -> std::io::Error {
    std::io::Error::other(why.into())
}

/// Reads OKAY, or FAIL and its reason as the error.
fn status(s: &mut TcpStream) -> std::io::Result<()> {
    let mut st = [0u8; 4];
    s.read_exact(&mut st)?;
    match &st {
        b"OKAY" => Ok(()),
        b"FAIL" => Err(other(read_block(s).unwrap_or_else(|_| "adb said no".into()))),
        _ => Err(other("adb answered something unexpected")),
    }
}

/// A block: four hex digits of length, then that much text.
fn read_block(s: &mut TcpStream) -> std::io::Result<String> {
    let mut len = [0u8; 4];
    s.read_exact(&mut len)?;
    let n = usize::from_str_radix(std::str::from_utf8(&len).unwrap_or("0"), 16).map_err(|_| other("bad length"))?;
    let mut buf = vec![0u8; n];
    s.read_exact(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// Whether adb's server answers.
pub fn server_up() -> bool {
    let Ok(mut s) = connect() else { return false };
    send(&mut s, "host:version").is_ok() && status(&mut s).is_ok()
}

/// Calls `f` with the device list each time it changes (and once at the
/// start), until adb's server goes away or `f` says false. An adb too old
/// to report changes with models is asked every 2 seconds instead.
pub fn track(mut f: impl FnMut(Vec<Device>) -> bool) -> std::io::Result<()> {
    let mut s = connect()?;
    s.set_read_timeout(None)?;
    send(&mut s, "host:track-devices-l")?;
    if status(&mut s).is_err() {
        let mut last = None;
        loop {
            let list = devices()?;
            if last.as_ref() != Some(&list) {
                if !f(list.clone()) {
                    return Ok(());
                }
                last = Some(list);
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    }
    loop {
        let list = parse_devices(&read_block(&mut s)?);
        if !f(list) {
            return Ok(());
        }
    }
}

/// The devices adb knows now.
fn devices() -> std::io::Result<Vec<Device>> {
    let mut s = connect()?;
    send(&mut s, "host:devices-l")?;
    status(&mut s)?;
    Ok(parse_devices(&read_block(&mut s)?))
}

/// Connects to device `serial`'s own services.
fn transport(serial: &str) -> std::io::Result<TcpStream> {
    let mut s = connect()?;
    send(&mut s, &format!("host:transport:{serial}"))?;
    status(&mut s)?;
    Ok(s)
}

/// Runs a shell command on the phone and returns what it printed.
pub fn shell(serial: &str, cmd: &str) -> std::io::Result<String> {
    let mut s = transport(serial)?;
    send(&mut s, &format!("shell:{cmd}"))?;
    status(&mut s)?;
    let mut out = Vec::new();
    let _ = s.take(256 * 1024).read_to_end(&mut out);
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// Makes the phone's `localhost:port` reach this PC's `localhost:port`
/// (`adb reverse`), so its browser can open the dashboard over USB.
pub fn reverse(serial: &str, port: u16) -> std::io::Result<()> {
    let mut s = transport(serial)?;
    send(&mut s, &format!("reverse:forward:tcp:{port};tcp:{port}"))?;
    status(&mut s)?;
    // The phone's own answer follows (older adb sends none).
    let _ = status(&mut s);
    let _ = s.shutdown(Shutdown::Both);
    Ok(())
}

/// Whether the phone's screen is on ("Awake" in `dumpsys power`).
pub fn screen_on(serial: &str) -> Option<bool> {
    let out = shell(serial, "dumpsys power | grep -m 1 mWakefulness=").ok()?;
    wakefulness(&out)
}

pub fn wakefulness(out: &str) -> Option<bool> {
    let v = out.split("mWakefulness=").nth(1)?.split_whitespace().next()?;
    Some(v.eq_ignore_ascii_case("awake"))
}

/// Turns the screen on and past a None or Swipe lock.
pub fn wake(serial: &str) -> std::io::Result<()> {
    shell(serial, "input keyevent 224; wm dismiss-keyguard")?;
    Ok(())
}

pub fn sleep(serial: &str) -> std::io::Result<()> {
    shell(serial, "input keyevent 223")?;
    Ok(())
}

/// What's done once each time the phone connects: the screen doesn't time
/// out while it's on USB, and its localhost reaches the dashboard.
pub fn prepare(serial: &str, port: u16) -> std::io::Result<()> {
    shell(serial, "svc power stayon usb")?;
    reverse(serial, port)
}

/// Opens the dashboard in the phone's browser, in the same tab each time.
pub fn open_page(serial: &str, port: u16) -> std::io::Result<()> {
    shell(
        serial,
        &format!(
            "am start -a android.intent.action.VIEW -d http://localhost:{port}/ --es com.android.browser.application_id cascade-desk-dashboard"
        ),
    )?;
    Ok(())
}

/// Where the package keeps what it needs (platform-tools, the layout).
pub fn home() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("Cascade").join("desk-dashboard")
}

fn no_window(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd
}

/// An adb.exe to start the server with: `given`, the downloaded copy, or
/// one on the PATH.
pub fn find_adb(given: &str) -> Option<PathBuf> {
    let given = given.trim().trim_matches('"');
    if !given.is_empty() {
        return Some(PathBuf::from(given)).filter(|p| p.is_file());
    }
    let ours = home().join("platform-tools").join("adb.exe");
    if ours.is_file() {
        return Some(ours);
    }
    std::env::var_os("PATH")
        .and_then(|path| std::env::split_paths(&path).map(|d| d.join("adb.exe")).find(|p| p.is_file()))
}

/// Downloads Google's platform-tools into `home()` (Windows' own curl and
/// tar, as Cascade's tools do), returning its adb.exe.
pub fn download() -> Result<PathBuf, String> {
    let dir = home();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let zip = dir.join("platform-tools.zip");
    let got = no_window(Command::new("curl.exe").args(["-fsSL", "-o"]).arg(&zip).arg(PLATFORM_TOOLS))
        .status()
        .map_err(|e| format!("couldn't run curl ({e})"))?;
    if !got.success() {
        return Err("couldn't download Google's platform-tools".into());
    }
    let unpacked = no_window(Command::new("tar.exe").arg("-xf").arg(&zip).arg("-C").arg(&dir))
        .status()
        .map_err(|e| format!("couldn't run tar ({e})"))?;
    let _ = std::fs::remove_file(&zip);
    let adb = dir.join("platform-tools").join("adb.exe");
    if !unpacked.success() || !adb.is_file() {
        return Err("platform-tools didn't unpack".into());
    }
    Ok(adb)
}

/// Starts adb's server with `adb` if it isn't running.
pub fn start_server(adb: &Path) -> Result<(), String> {
    if server_up() {
        return Ok(());
    }
    let ok =
        no_window(Command::new(adb).arg("start-server")).status().map_err(|e| format!("couldn't start adb ({e})"))?;
    for _ in 0..20 {
        if server_up() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    Err(if ok.success() { "adb's server didn't answer".into() } else { "adb start-server failed".into() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_device_lists() {
        let list = parse_devices(
            "R58R12ABCDE            device usb:1-1 product:a12nsxx model:SM_A125F device:a12 transport_id:3\n\
             emulator-5554\tunauthorized\n",
        );
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].serial, "R58R12ABCDE");
        assert!(list[0].ready());
        assert_eq!(list[0].model, "SM_A125F");
        assert_eq!(list[0].name(), "SM-A125F");
        assert_eq!(list[1].state, "unauthorized");
        assert_eq!(pick(&list, "SM-A12").map(|d| d.serial.as_str()), Some("R58R12ABCDE"));
        assert_eq!(pick(&list, "sm_a12").map(|d| d.serial.as_str()), Some("R58R12ABCDE"));
        assert_eq!(pick(&list, "").map(|d| d.serial.as_str()), Some("R58R12ABCDE"));
        assert!(pick(&list, "Pixel").is_none());
        assert!(parse_devices("").is_empty());
    }

    #[test]
    fn reads_wakefulness() {
        assert_eq!(wakefulness("  mWakefulness=Awake\n"), Some(true));
        assert_eq!(wakefulness("mWakefulness=Asleep"), Some(false));
        assert_eq!(wakefulness("mWakefulness=Dozing"), Some(false));
        assert_eq!(wakefulness(""), None);
    }
}
