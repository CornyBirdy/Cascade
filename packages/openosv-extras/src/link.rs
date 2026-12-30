//! The viewer's exports in Cascade's notch. The viewer isn't what Cascade
//! talks to: the package's host is (`--host`). So the host listens on a
//! localhost port, kept with a password in a file only this user can read,
//! and a viewer that starts exporting says there how it's going, in lines:
//!
//! - viewer to host: `hello <password>` first, then `job <json>` (a
//!   `kit::Job`), `done <text>\t<file>` or `failed <text>`. The row goes
//!   when the connection does.
//! - host to viewer: `stop` and `open` (the row's × and a click on it).
//!
//! Nothing's open, or running on either side, while nothing's exporting.

use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Where the host's port and password are.
fn file() -> PathBuf {
    crate::viewer::local_appdata().unwrap_or_else(std::env::temp_dir).join("OpenOSV").join("notch.port")
}

/// "3 min left", for a job's note.
pub fn left(secs: f64) -> String {
    let s = secs.max(0.0).round() as u64;
    match s {
        0..=59 => format!("{s} s left"),
        60..=3599 => format!("{} min left", s.div_ceil(60)),
        _ => format!("{} h {} min left", s / 3600, s % 3600 / 60),
    }
}

// ---------------------------------------------------------------- the host

/// What an export says (its number first).
#[derive(Debug, PartialEq)]
pub enum News {
    Job(String),
    Done(String, String),
    Failed(String),
    Over,
}

fn parse(line: &str) -> Option<News> {
    if let Some(json) = line.strip_prefix("job ") {
        // Only what's really a job goes on to Cascade.
        let v: serde_json::Value = serde_json::from_str(json).ok()?;
        return v.get("title").is_some_and(|t| t.is_string()).then(|| News::Job(v.to_string()));
    }
    if let Some(rest) = line.strip_prefix("done ") {
        let (text, file) = rest.split_once('\t').unwrap_or((rest, ""));
        return Some(News::Done(text.to_string(), file.to_string()));
    }
    line.strip_prefix("failed ").map(|t| News::Failed(t.to_string()))
}

/// The host's end.
#[derive(Clone, Default)]
pub struct Exports {
    /// The connection of each export showing, to pass on its row's clicks.
    open: Arc<Mutex<HashMap<String, TcpStream>>>,
}

impl Exports {
    /// Listens for viewers' exports; `news` hears what they say (on threads of their own).
    pub fn listen(news: fn(&str, News)) -> std::io::Result<Exports> {
        let port = TcpListener::bind(("127.0.0.1", 0))?;
        // From the system's own randomness (what HashMap keys its hashes with).
        let random = || std::collections::hash_map::RandomState::new().build_hasher().finish();
        let password = format!("{:016x}{:016x}", random(), random());
        let _ = file().parent().map(std::fs::create_dir_all);
        std::fs::write(file(), format!("{}\n{password}\n", port.local_addr()?.port()))?;
        let me = Exports::default();
        let it = me.clone();
        std::thread::spawn(move || {
            for (n, s) in port.incoming().flatten().enumerate() {
                let (it, hello) = (it.clone(), format!("hello {password}"));
                std::thread::spawn(move || it.serve(&format!("export-{n}"), s, &hello, news));
            }
        });
        Ok(me)
    }

    fn serve(&self, id: &str, s: TcpStream, hello: &str, news: fn(&str, News)) {
        // Whoever doesn't say hello soon, or right, isn't a viewer.
        let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
        let Ok(back) = s.try_clone() else { return };
        let mut lines = BufReader::new(s).lines().map_while(Result::ok);
        if lines.next().as_deref() != Some(hello) {
            return;
        }
        let _ = back.set_read_timeout(None);
        self.open.lock().unwrap().insert(id.to_string(), back);
        for n in lines.filter_map(|l| parse(&l)) {
            news(id, n);
        }
        self.open.lock().unwrap().remove(id);
        news(id, News::Over);
    }

    /// Passes on a click on export `id`'s row: `stop` or `open`.
    pub fn tell(&self, id: &str, what: &str) {
        if let Some(s) = self.open.lock().unwrap().get_mut(id) {
            let _ = writeln!(s, "{what}");
        }
    }
}

/// The host stops: viewers find nobody until it's back.
pub fn forget() {
    let _ = std::fs::remove_file(file());
}

// ---------------------------------------------------------------- the viewer

type Act = Arc<dyn Fn() + Send + Sync>;

/// One export's row in the notch, for as long as this lives. Without the
/// host (Cascade isn't running) it does nothing, and tries again with the
/// next `job`.
pub struct Notch {
    to: Option<TcpStream>,
    stop: Act,
    open: Act,
}

impl Notch {
    pub fn new(stop: Act, open: Act) -> Notch {
        Notch { to: None, stop, open }
    }

    pub fn job(&mut self, j: &kit::Job) {
        if let Ok(json) = serde_json::to_string(j) {
            self.say(&format!("job {json}"));
        }
    }

    pub fn done(&mut self, text: &str, file: &str) {
        self.say(&format!("done {text}\t{file}"));
    }

    pub fn failed(&mut self, text: &str) {
        self.say(&format!("failed {text}"));
    }

    fn say(&mut self, line: &str) {
        if self.to.is_none() {
            self.to = self.connect();
        }
        if self.to.as_mut().is_some_and(|s| writeln!(s, "{line}").is_err()) {
            self.to = None;
        }
    }

    fn connect(&self) -> Option<TcpStream> {
        let text = std::fs::read_to_string(file()).ok()?;
        let (port, password) = text.trim().split_once('\n')?;
        let at = std::net::SocketAddr::from(([127, 0, 0, 1], port.trim().parse().ok()?));
        let mut s = TcpStream::connect_timeout(&at, Duration::from_millis(300)).ok()?;
        writeln!(s, "hello {}", password.trim()).ok()?;
        let back = s.try_clone().ok()?;
        let (stop, open) = (self.stop.clone(), self.open.clone());
        std::thread::spawn(move || {
            for line in BufReader::new(back).lines().map_while(Result::ok) {
                match line.as_str() {
                    "stop" => stop(),
                    "open" => open(),
                    _ => {}
                }
            }
        });
        Some(s)
    }
}

impl Drop for Notch {
    fn drop(&mut self) {
        if let Some(s) = &self.to {
            // The reading thread has it open too.
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_a_viewer_says() {
        assert_eq!(parse(r#"job {"title":"Exporting a"}"#), Some(News::Job(r#"{"title":"Exporting a"}"#.into())));
        assert_eq!(parse("job nonsense"), None);
        assert_eq!(parse("job {}"), None);
        assert_eq!(parse("done Exported a\tC:\\a.mp4"), Some(News::Done("Exported a".into(), "C:\\a.mp4".into())));
        assert_eq!(parse("failed no"), Some(News::Failed("no".into())));
        assert_eq!(parse("GET / HTTP/1.1"), None);
    }

    #[test]
    fn says_whats_left() {
        assert_eq!(left(42.4), "42 s left");
        assert_eq!(left(61.0), "2 min left");
        assert_eq!(left(3720.0), "1 h 2 min left");
    }

    /// A password that's wrong, or none, gets nowhere; the right one does.
    #[test]
    fn only_viewers_are_heard() {
        static HEARD: Mutex<Vec<(String, News)>> = Mutex::new(Vec::new());
        let port = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let at = port.local_addr().unwrap();
        let ex = Exports::default();
        for (hello, id) in [("hello no", "a"), ("hello yes", "b")] {
            let mut c = TcpStream::connect(at).unwrap();
            write!(c, "{hello}\nfailed x\n").unwrap();
            c.shutdown(std::net::Shutdown::Write).unwrap();
            let s = port.accept().unwrap().0;
            ex.serve(id, s, "hello yes", |id, n| HEARD.lock().unwrap().push((id.to_string(), n)));
        }
        let heard = HEARD.lock().unwrap();
        assert_eq!(*heard, [("b".to_string(), News::Failed("x".into())), ("b".to_string(), News::Over)]);
    }
}
