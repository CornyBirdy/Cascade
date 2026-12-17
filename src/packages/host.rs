//! Host packages: ones that run in the background while they're on (their
//! manifest's `host`), started by Cascade and talking to it in lines.
//!
//! From the package (its stdout):
//! - `popup <kind>\t<text>[\t<file>]`: a notch pop-up. Kinds: `info`,
//!   `done`, `recording`, `problem`. A `done` pop-up with a file opens it.
//! - `log <text>`: a line in cascade.log.
//!
//! To the package (its stdin):
//! - `foreground <pid>\t<exe path>`: a window came to the front (only if
//!   its `host.events` has "foreground").
//! - `quit`: stop now. It's ended after 5 seconds if it hasn't.
//!
//! Lines either side doesn't know are ignored, so more can be added later.

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};

use super::Package;

/// What a host package said (posted to Cascade's window as `msg::PACKAGE_SAID`,
/// boxed with the package's id).
#[derive(Clone, Debug, PartialEq)]
pub enum Said {
    Popup {
        kind: String,
        text: String,
        file: Option<PathBuf>,
    },
    /// Its process ended (the run's number, see `Run::n`).
    Ended(u32),
}

/// One line of a host package's output.
pub fn parse(line: &str) -> Option<Said> {
    let line = line.trim_end_matches(['\r', '\n']);
    let rest = line.strip_prefix("popup ")?;
    let (kind, rest) = rest.split_once(['\t', ' ']).unwrap_or((rest, ""));
    let mut parts = rest.split('\t');
    let text = parts.next().unwrap_or("").trim().to_string();
    let file = parts.next().map(str::trim).filter(|f| !f.is_empty()).map(PathBuf::from);
    let kind = match kind {
        "info" | "done" | "recording" | "problem" => kind.to_string(),
        _ => "info".to_string(),
    };
    (!text.is_empty()).then_some(Said::Popup { kind, text, file })
}

struct Run {
    id: String,
    child: Child,
    input: ChildStdin,
    foreground: bool,
    /// Which start this is, so a late "ended" from an earlier one is ignored.
    n: u32,
}

/// The host packages running now.
#[derive(Default)]
pub struct Hosts {
    running: Vec<Run>,
    starts: u32,
}

impl Hosts {
    /// Starts the host packages that are on and stops the rest (after
    /// `packages::reload`, or when Cascade starts). Reads only the packages
    /// folder: nothing runs for a package that's off.
    pub fn sync(&mut self) {
        let wanted: Vec<Package> =
            super::all().into_iter().filter(|p| p.m.host.is_some() && !p.bundled() && p.usable() && p.on()).collect();
        let stale: Vec<String> =
            self.running.iter().filter(|r| !wanted.iter().any(|p| p.m.id == r.id)).map(|r| r.id.clone()).collect();
        for id in stale {
            self.stop(&id);
        }
        for p in wanted {
            if !self.running.iter().any(|r| r.id == p.m.id) {
                self.start(&p);
            }
        }
    }

    fn start(&mut self, p: &Package) {
        let (Some(exe), Some(host)) = (p.exe(), p.m.host.clone()) else { return };
        let mut cmd = Command::new(&exe);
        cmd.args(&host.args).env(super::GUARD, &p.m.id);
        if let Some(d) = &p.dir {
            cmd.current_dir(d);
        }
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                crate::config::log(&format!("packages: {} couldn't start ({e})", p.m.id));
                return;
            }
        };
        let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            return;
        };
        self.starts = self.starts.wrapping_add(1);
        let n = self.starts;
        let id = p.m.id.clone();
        let tag = id.clone();
        crate::named("package reader", move || {
            for line in std::io::BufReader::new(output).lines() {
                let Ok(line) = line else { break };
                if let Some(text) = line.strip_prefix("log ") {
                    crate::config::log(&format!("{tag}: {text}"));
                } else if let Some(s) = parse(&line) {
                    post(&tag, s);
                }
            }
            post(&tag, Said::Ended(n));
        });
        crate::config::log(&format!("packages: started {id}"));
        let foreground = host.events.iter().any(|e| e == "foreground");
        self.running.push(Run { id, child, input, foreground, n });
    }

    /// Tells a package to quit, and ends it if it hasn't in 5 seconds.
    fn stop(&mut self, id: &str) {
        let Some(i) = self.running.iter().position(|r| r.id == id) else { return };
        let mut r = self.running.remove(i);
        let _ = writeln!(r.input, "quit");
        let _ = r.input.flush();
        drop(r.input);
        crate::named("package stop", move || {
            for _ in 0..50 {
                if matches!(r.child.try_wait(), Ok(Some(_))) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            let _ = r.child.kill();
            let _ = r.child.wait();
        });
    }

    /// Stops every host package (one is being updated or removed); `sync` starts them again.
    pub fn let_go(&mut self) {
        let ids: Vec<String> = self.running.iter().map(|r| r.id.clone()).collect();
        for id in ids {
            self.stop(&id);
        }
    }

    /// A package's process ended by itself.
    pub fn ended(&mut self, id: &str, n: u32) {
        if let Some(i) = self.running.iter().position(|r| r.id == id && r.n == n) {
            let mut r = self.running.remove(i);
            let _ = r.child.wait();
            crate::config::log(&format!("packages: {id} stopped"));
        }
    }

    /// A window came to the front: told to the packages that asked.
    pub fn on_foreground(&mut self, pid: u32) {
        if !self.running.iter().any(|r| r.foreground) {
            return;
        }
        let path = crate::dock::process_path(pid).unwrap_or_default();
        for r in self.running.iter_mut().filter(|r| r.foreground) {
            let _ = writeln!(r.input, "foreground {pid}\t{path}");
            let _ = r.input.flush();
        }
    }
}

impl Drop for Hosts {
    fn drop(&mut self) {
        for mut r in self.running.drain(..) {
            let _ = writeln!(r.input, "quit");
            let _ = r.input.flush();
            let _ = r.child.kill();
        }
    }
}

fn post(id: &str, s: Said) {
    let ptr = Box::into_raw(Box::new((id.to_string(), s)));
    if !crate::msg::post(crate::msg::PACKAGE_SAID, 0, ptr as isize) {
        drop(unsafe { Box::from_raw(ptr) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_lines() {
        assert_eq!(
            parse("popup done\tSaved the file\tC:\\a b\\c.txt"),
            Some(Said::Popup {
                kind: "done".into(),
                text: "Saved the file".into(),
                file: Some("C:\\a b\\c.txt".into())
            })
        );
        assert_eq!(
            parse("popup info Hello there"),
            Some(Said::Popup { kind: "info".into(), text: "Hello there".into(), file: None })
        );
        assert_eq!(
            parse("popup weird\tStill shown"),
            Some(Said::Popup { kind: "info".into(), text: "Still shown".into(), file: None })
        );
        assert_eq!(parse("popup info\t"), None);
        assert_eq!(parse("hello"), None);
    }
}
