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
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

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

    /// Over Wi-Fi: `192.168.1.20:5555` (`adb tcpip`, `adb connect`) or
    /// `adb-R58R12ABCDE-x1Yz._adb-tls-connect._tcp` (Wireless debugging).
    pub fn wireless(&self) -> bool {
        self.serial.contains(':') || self.serial.contains("._adb-tls-connect")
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

/// Whether `d`'s model starts with `model` (case and `-`/`_` don't
/// matter), or any is fine (`model` empty).
pub fn matches(d: &Device, model: &str) -> bool {
    let norm = |s: &str| s.to_ascii_uppercase().replace('-', "_");
    let want = norm(model.trim());
    want.is_empty() || norm(&d.model).starts_with(&want)
}

/// The device to use: the first whose model matches, on USB before Wi-Fi
/// (when the same phone is on both).
pub fn pick<'a>(list: &'a [Device], model: &str) -> Option<&'a Device> {
    let mut fits = list.iter().filter(|d| matches(d, model));
    let first = fits.clone().next();
    fits.find(|d| !d.wireless()).or(first)
}

/// What `adb mdns services` lists: (instance, service, address) for each,
/// such as ("adb-R58R12ABCDE-x1Yz", "_adb-tls-pairing._tcp", "192.168.1.20:37099").
pub fn parse_mdns(text: &str) -> Vec<(String, String, String)> {
    text.lines()
        .filter_map(|l| {
            let mut f = l.split('\t').map(str::trim);
            let (i, s, a) = (f.next()?, f.next()?, f.next()?);
            (s.starts_with("_adb") && a.contains(':'))
                .then(|| (i.to_string(), s.trim_end_matches('.').to_string(), a.to_string()))
        })
        .collect()
}

/// The phone's address on Wi-Fi, from `ip -f inet addr show wlan0`.
pub fn parse_inet(text: &str) -> Option<String> {
    let at = text.split("inet ").nth(1)?;
    let ip = at.split(['/', ' ']).next()?.trim();
    (ip.split('.').count() == 4 && ip.split('.').all(|n| n.parse::<u8>().is_ok())).then(|| ip.to_string())
}

/// A pairing code as typed: its six digits, and the phone's address when
/// it was typed too ("192.168.1.20:37099 123456").
pub fn parse_code(text: &str) -> Option<(Option<String>, String)> {
    let mut addr = None;
    let mut digits = String::new();
    for w in text.split([' ', ',', ';', '\t']).filter(|w| !w.is_empty()) {
        if w.contains(':') {
            addr = Some(w.to_string());
        } else {
            digits.extend(w.chars().filter(char::is_ascii_digit));
        }
    }
    (digits.len() == 6).then_some((addr, digits))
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
    shell(serial, &format!("{}; wm dismiss-keyguard", key(224)))?;
    Ok(())
}

/// A key press, the quick way first: `cmd input` (Android 11 and later)
/// answers at once, while `input` starts a Java program each time (a second
/// or more on a cheap phone).
fn key(code: u32) -> String {
    format!("cmd input keyevent {code} 2>/dev/null || input keyevent {code}")
}

pub fn sleep(serial: &str) -> std::io::Result<()> {
    shell(serial, &key(223))?;
    Ok(())
}

/// A touch on the screen (the page catches it to go full screen).
pub fn tap(serial: &str, x: u32, y: u32) -> std::io::Result<()> {
    shell(serial, &format!("cmd input tap {x} {y} 2>/dev/null || input tap {x} {y}"))?;
    Ok(())
}

/// The screen off as the PC goes to sleep or shuts down: run in the
/// background on the phone, so it still happens when the USB or Wi-Fi link
/// goes down with the PC a moment later.
pub fn sleep_now(serial: &str) -> std::io::Result<()> {
    shell(serial, &format!("({}) </dev/null >/dev/null 2>&1 &", key(223)))?;
    Ok(())
}

/// What's done once each time the phone connects: the screen doesn't time
/// out while it's plugged in (to the PC or a charger: over Wi-Fi it may be
/// on a charger), and its localhost reaches the dashboard (over Wi-Fi too).
pub fn prepare(serial: &str, port: u16) -> std::io::Result<()> {
    shell(serial, "svc power stayon true")?;
    reverse(serial, port)
}

/// The phone's address on its Wi-Fi, if it's on one.
pub fn wifi_ip(serial: &str) -> Option<String> {
    parse_inet(&shell(serial, "ip -f inet addr show wlan0").ok()?)
}

/// The port adbd listens on over the network (`adb tcpip`), if it does.
pub fn tcp_port(serial: &str) -> Option<u16> {
    shell(serial, "getprop service.adb.tcp.port").ok()?.trim().parse().ok().filter(|&p| p > 0)
}

/// Opens the dashboard in the phone's browser, in the same tab each time.
pub fn open_page(serial: &str, port: u16) -> std::io::Result<()> {
    let url = format!("http://localhost:{port}/");
    // Installed as an app (Chrome's Add to home screen or Install app can
    // make one): opened as itself, full screen with no browser around it.
    let app = shell(serial, &format!("cmd package query-activities --components -a android.intent.action.VIEW -d {url}"))
        .ok()
        .and_then(|out| web_app(&out));
    let cmd = match app {
        Some(c) => format!("am start -a android.intent.action.VIEW -d {url} -n {c}"),
        // The browser, in the same tab each time.
        None => format!("am start -a android.intent.action.VIEW -d {url} --es com.android.browser.application_id cascade-desk-dashboard"),
    };
    shell(serial, &cmd)?;
    Ok(())
}

/// In the apps that open the page (`cmd package query-activities
/// --components`), a web app made from it: Chrome's are packages named
/// `org.chromium.webapk.…`, Samsung Internet's `….webapk.…`.
pub fn web_app(out: &str) -> Option<String> {
    out.split_whitespace()
        .find(|t| {
            let mut parts = t.splitn(2, '/');
            let (pkg, act) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
            !act.is_empty()
                && pkg.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
                && act.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '$'))
                && pkg.split('.').any(|p| p == "webapk")
        })
        .map(str::to_string)
}

static EXE: Mutex<Option<PathBuf>> = Mutex::new(None);

/// The adb.exe found (for the few things only it does: Wi-Fi).
pub fn set_exe(p: &Path) {
    *EXE.lock().unwrap() = Some(p.to_path_buf());
}

pub fn exe() -> Option<PathBuf> {
    EXE.lock().unwrap().clone()
}

/// Runs adb.exe with `args` (as the adb command line would be typed) and
/// returns what it printed, stopping it after `secs`.
pub fn run(args: &[&str], secs: u64) -> Result<String, String> {
    let adb = exe().ok_or("adb isn't ready yet")?;
    let mut child = no_window(Command::new(adb).args(args))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("couldn't run adb ({e})"))?;
    let until = Instant::now() + Duration::from_secs(secs);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(100)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("adb {} took too long", args.first().unwrap_or(&"")));
            }
        }
    }
    let mut out = String::new();
    if let Some(mut o) = child.stdout.take() {
        let _ = o.read_to_string(&mut out);
    }
    if let Some(mut e) = child.stderr.take() {
        let _ = e.read_to_string(&mut out);
    }
    Ok(out.trim().to_string())
}

/// `adb connect addr`: true once connected (or it already was).
pub fn connect_to(addr: &str) -> bool {
    run(&["connect", addr], 12)
        .is_ok_and(|out| out.contains("connected to") && !out.contains("failed") && !out.contains("cannot"))
}

pub fn disconnect(addr: &str) {
    let _ = run(&["disconnect", addr], 5);
}

/// `adb pair addr code`: Ok, or why not in adb's words.
pub fn pair(addr: &str, code: &str) -> Result<(), String> {
    let out = run(&["pair", addr, code], 20)?;
    if out.contains("Successfully paired") {
        Ok(())
    } else {
        Err(out.lines().last().unwrap_or("adb couldn't pair").trim_start_matches("Failed: ").to_string())
    }
}

/// Phones adb's server sees on the network (mDNS).
pub fn mdns() -> Vec<(String, String, String)> {
    run(&["mdns", "services"], 6).map(|t| parse_mdns(&t)).unwrap_or_default()
}

/// Makes adbd also listen on the network at `port` (it restarts, so the
/// phone drops off USB for a moment). Lasts until the phone restarts.
pub fn tcpip(serial: &str, port: u16) -> Result<(), String> {
    let out = run(&["-s", serial, "tcpip", &port.to_string()], 10)?;
    if out.contains("restarting") {
        Ok(())
    } else {
        Err(out)
    }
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
    fn finds_the_web_app() {
        let out = "com.android.chrome/com.google.android.apps.chrome.IntentDispatcher\n\
                   org.chromium.webapk.a1b2c3d4e5_v2/org.chromium.webapk.shell_apk.h2o.H2OMainActivity\n";
        assert_eq!(web_app(out).as_deref(), Some("org.chromium.webapk.a1b2c3d4e5_v2/org.chromium.webapk.shell_apk.h2o.H2OMainActivity"));
        assert_eq!(web_app("com.sec.android.app.sbrowser/.SBrowserMainActivity\n"), None);
        assert_eq!(web_app("No activities found"), None);
        assert_eq!(web_app("org.chromium.webapk.x/a;rm -rf"), None);
    }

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
    fn wifi_and_usb() {
        let list = parse_devices(
            "192.168.1.20:5555 device product:a12nsxx model:SM_A125F device:a12 transport_id:5\n\
             adb-R58R12ABCDE-x1Yz._adb-tls-connect._tcp device product:a12nsxx model:SM_A125F transport_id:6\n\
             R58R12ABCDE device usb:1-1 product:a12nsxx model:SM_A125F device:a12 transport_id:3\n",
        );
        assert!(list[0].wireless() && list[1].wireless() && !list[2].wireless());
        // The same phone on both: USB first.
        assert_eq!(pick(&list, "SM_A12").map(|d| d.serial.as_str()), Some("R58R12ABCDE"));
        assert_eq!(pick(&list[..2], "SM_A12").map(|d| d.serial.as_str()), Some("192.168.1.20:5555"));
    }

    #[test]
    fn reads_wifi_bits() {
        let m = parse_mdns(
            "List of discovered mdns services\n\
             adb-R58R12ABCDE-x1Yz\t_adb-tls-connect._tcp\t192.168.1.20:41235\n\
             adb-R58R12ABCDE-x1Yz\t_adb-tls-pairing._tcp.\t192.168.1.20:37099\n",
        );
        assert_eq!(m.len(), 2);
        assert_eq!(m[1], ("adb-R58R12ABCDE-x1Yz".into(), "_adb-tls-pairing._tcp".into(), "192.168.1.20:37099".into()));
        assert_eq!(
            parse_inet(
                "3: wlan0: <BROADCAST,UP> mtu 1500\n    inet 192.168.1.20/24 brd 192.168.1.255 scope global wlan0\n"
            ),
            Some("192.168.1.20".into())
        );
        assert_eq!(parse_inet("Device \"wlan0\" does not exist."), None);
        assert_eq!(parse_code("123456"), Some((None, "123456".into())));
        assert_eq!(
            parse_code("192.168.1.20:37099 123 456"),
            Some((Some("192.168.1.20:37099".into()), "123456".into()))
        );
        assert_eq!(parse_code("12345"), None);
        assert_eq!(
            parse_code(" 192.168.1.20:37099  654321 "),
            Some((Some("192.168.1.20:37099".into()), "654321".into()))
        );
        assert_eq!(parse_code(""), None);
    }

    #[test]
    fn reads_wakefulness() {
        assert_eq!(wakefulness("  mWakefulness=Awake\n"), Some(true));
        assert_eq!(wakefulness("mWakefulness=Asleep"), Some(false));
        assert_eq!(wakefulness("mWakefulness=Dozing"), Some(false));
        assert_eq!(wakefulness(""), None);
    }
}
