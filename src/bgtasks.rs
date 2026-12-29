//! Long jobs running in the background (importing clips, exporting one, a
//! download, a file tool), shown as rows in the open notch: there when you
//! look, never popping up by themselves.
//!
//! The job's side calls `follow`, from any of Cascade's processes. A thread
//! reads how far the job is twice a second and tells Cascade's main window
//! (WM_COPYDATA), whose answer says if its Stop was pressed. The main
//! window's side is `Tasks`. A job that ends says so; one whose process went
//! away is noticed by its silence.
//!
//! A package's jobs (`packages::jobs`) are rows too. Cascade reads its
//! package's lines itself and knows when it ends, so those stay until the
//! package takes them away or stops running, however quiet it is.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::UI::WindowsAndMessaging::{SendMessageTimeoutW, SMTO_ABORTIFHUNG, SMTO_NORMAL, WM_COPYDATA};

/// `COPYDATASTRUCT::dwData` of a job's news.
const COPY_TASK: usize = 0x4354_534B;
/// The main window's answers: heard, and heard but please stop.
const HEARD: usize = 1;
const STOP: usize = 2;

/// A job that's over before this never shows.
const GRACE: Duration = Duration::from_millis(700);
const EVERY: Duration = Duration::from_millis(500);
/// A job not heard from for this long is gone.
const SILENT: Duration = Duration::from_secs(5);
/// The most jobs one package shows at a time.
const PER_PACKAGE: usize = 8;

/// How a job is going.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    /// "Importing Portal 2".
    pub title: String,
    /// Short, at the right: "73 of 550". Empty: the percentage, if known.
    pub note: String,
    /// 0 to 1, or None when it can't tell.
    pub frac: Option<f32>,
}

/// Keeps a job's row up; dropping it (however the job ends) takes it away.
pub struct Guard {
    _end: Sender<()>,
}

/// Shows a job in the open notch until the guard is dropped. `glyph` is its
/// icon, `window` what a click on it brings up, `read` how it's going (None:
/// nothing to show yet), and `stop`, if it can be stopped, stops it.
pub fn follow(
    glyph: u32,
    window: Option<HWND>,
    read: impl Fn() -> Option<State> + Send + 'static,
    stop: Option<Box<dyn Fn() + Send>>,
) -> Guard {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    let key = format!("{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
    let window = window.map_or(0, |w| w.0 as isize);
    let (end, ended) = channel::<()>();
    crate::named("background task", move || {
        let mut shown = false;
        let mut wait = GRACE;
        while ended.recv_timeout(wait) == Err(RecvTimeoutError::Timeout) {
            wait = EVERY;
            let Some(state) = read() else { continue };
            let answer = tell(&say_line(&key, glyph, window, stop.is_some(), &state));
            shown |= answer != 0;
            if let Some(stop) = stop.as_ref().filter(|_| answer == STOP) {
                stop();
            }
        }
        // Said again if Cascade was busy (its row would go by itself, later).
        for _ in 0..5 {
            if !shown || tell(&format!("end\t{key}")) != 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    });
    Guard { _end: end }
}

/// Whether there's a notch to show jobs in: a job that must be seen
/// somewhere (it has a stop, say) shows it its own way when there isn't.
pub fn can_show() -> bool {
    crate::helper::main_window().is_some() && crate::config::Config::load().notch
}

/// Sends `line` to Cascade's main window: its answer, or 0 if it isn't there
/// or is busy.
fn tell(line: &str) -> usize {
    let Some(main) = crate::helper::main_window() else { return 0 };
    let wide: Vec<u16> = line.encode_utf16().collect();
    let cds = COPYDATASTRUCT { dwData: COPY_TASK, cbData: (wide.len() * 2) as u32, lpData: wide.as_ptr() as *mut _ };
    let mut answer = 0usize;
    let sent = unsafe {
        SendMessageTimeoutW(
            main,
            WM_COPYDATA,
            WPARAM(0),
            LPARAM(&cds as *const _ as isize),
            SMTO_ABORTIFHUNG | SMTO_NORMAL,
            1000,
            Some(&mut answer),
        )
    };
    if sent.0 == 0 {
        0
    } else {
        answer
    }
}

fn say_line(key: &str, glyph: u32, window: isize, can_stop: bool, s: &State) -> String {
    let clean = |t: &str| t.replace(['\t', '\r', '\n'], " ");
    let frac = s.frac.map_or("-".to_string(), |f| format!("{:.4}", f.clamp(0.0, 1.0)));
    format!(
        "say\t{key}\t{glyph}\t{window}\t{}\t{frac}\t{}\t{}",
        u8::from(can_stop),
        clean(&s.note),
        clean(&s.title)
    )
}

/// A job's news, if `cds` is one (for `Tasks::hear`).
pub fn read_line(cds: &COPYDATASTRUCT) -> Option<String> {
    (cds.dwData == COPY_TASK).then(|| crate::run::copied_text(cds))
}

/// A job as the notch shows it.
#[derive(Clone, Debug)]
pub struct Task {
    key: String,
    pub glyph: u32,
    /// The window a click brings up (0: none).
    pub window: isize,
    pub can_stop: bool,
    /// Its Stop was pressed.
    pub stopping: bool,
    pub state: State,
    /// The package it's from (its id) and what the package calls it.
    pub package: Option<(String, String)>,
    /// What a click does, for a package's job: opens a link (or ""), or
    /// goes to the package.
    pub link: String,
    pub open: bool,
    /// None: it doesn't go by silence (a package's).
    heard: Option<Instant>,
}

/// The jobs running now, oldest first.
#[derive(Default)]
pub struct Tasks {
    list: Vec<Task>,
}

impl Tasks {
    pub fn list(&self) -> &[Task] {
        &self.list
    }

    /// Takes a job's news: what to answer it.
    pub fn hear(&mut self, line: &str) -> usize {
        self.sweep();
        self.take(line).unwrap_or(0)
    }

    fn take(&mut self, line: &str) -> Option<usize> {
        let mut it = line.splitn(8, '\t');
        let kind = it.next()?;
        let key = it.next()?;
        if kind == "end" {
            self.list.retain(|t| t.key != key);
            return Some(HEARD);
        }
        if kind != "say" {
            return None;
        }
        let glyph = it.next()?.parse().ok()?;
        let window = it.next()?.parse().ok()?;
        let can_stop = it.next()? == "1";
        let frac = it.next()?.parse().ok();
        let note = it.next()?.to_string();
        let state = State { title: it.next()?.to_string(), note, frac };
        let heard = Some(Instant::now());
        if let Some(t) = self.list.iter_mut().find(|t| t.key == key) {
            t.state = state;
            t.heard = heard;
            return Some(if t.stopping { STOP } else { HEARD });
        }
        self.list.push(Task {
            key: key.to_string(),
            glyph,
            window,
            can_stop,
            stopping: false,
            state,
            package: None,
            link: String::new(),
            open: false,
            heard,
        });
        Some(HEARD)
    }

    /// A package's job, new or as it is now.
    pub fn package_job(&mut self, package: &str, id: &str, job: crate::packages::jobs::Job, glyph: u32) {
        let state = State { title: job.title, note: job.note, frac: job.progress };
        let theirs = |t: &&mut Task| t.package.as_ref().is_some_and(|(p, i)| p == package && i == id);
        if let Some(t) = self.list.iter_mut().find(theirs) {
            (t.state, t.glyph, t.can_stop, t.link, t.open) = (state, glyph, job.stop, job.url, job.open);
            return;
        }
        if self.list.iter().filter(|t| t.package.as_ref().is_some_and(|(p, _)| p == package)).count() >= PER_PACKAGE {
            return;
        }
        self.list.push(Task {
            key: String::new(),
            glyph,
            window: 0,
            can_stop: job.stop,
            stopping: false,
            state,
            package: Some((package.to_string(), id.to_string())),
            link: job.url,
            open: job.open,
            heard: None,
        });
    }

    /// A package's job is over (or, with no `id`, all of its jobs: it isn't running).
    pub fn package_done(&mut self, package: &str, id: Option<&str>) {
        self.list.retain(|t| !t.package.as_ref().is_some_and(|(p, i)| p == package && id.is_none_or(|id| id == i)));
    }

    /// Lets go of the jobs of packages that aren't running (`running` says).
    pub fn keep_packages(&mut self, running: impl Fn(&str) -> bool) {
        self.list.retain(|t| t.package.as_ref().is_none_or(|(p, _)| running(p)));
    }

    /// Asks the `i`th job to stop: it hears of it with its next news, unless
    /// it's a package's, which is returned to be told (its id and the job's).
    pub fn stop(&mut self, i: usize) -> Option<(String, String)> {
        let t = self.list.get_mut(i).filter(|t| t.can_stop && !t.stopping)?;
        t.stopping = true;
        t.package.clone()
    }

    /// Lets go of jobs whose process went away. True if there were any.
    pub fn sweep(&mut self) -> bool {
        let before = self.list.len();
        self.list.retain(|t| t.heard.is_none_or(|h| h.elapsed() < SILENT));
        self.list.len() != before
    }
}

impl Task {
    /// Whether a click on it does something.
    pub fn opens(&self) -> bool {
        self.window != 0 || self.open || !self.link.is_empty()
    }

    /// What it says at the right of its row.
    pub fn note(&self) -> String {
        if self.stopping {
            return "Stopping\u{2026}".into();
        }
        match self.state.frac {
            Some(f) if self.state.note.is_empty() => format!("{}%", (f * 100.0).floor() as u32),
            _ => self.state.note.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(title: &str, note: &str, frac: Option<f32>) -> State {
        State { title: title.into(), note: note.into(), frac }
    }

    #[test]
    fn a_job_comes_moves_on_and_goes() {
        let mut t = Tasks::default();
        assert_eq!(t.hear(&say_line("1-1", 0xE896, 42, true, &state("Importing\tA", "1 of 2", Some(0.25)))), HEARD);
        assert_eq!(t.hear(&say_line("2-1", 0xE895, 0, false, &state("Downloading", "", None))), HEARD);
        assert_eq!(t.list().len(), 2);
        let a = &t.list()[0];
        assert_eq!((a.glyph, a.window, a.can_stop), (0xE896, 42, true));
        // Its own tabs can't be taken for the line's.
        assert_eq!(a.state, state("Importing A", "1 of 2", Some(0.25)));
        assert_eq!(t.list()[1].state.frac, None);
        t.hear(&say_line("1-1", 0xE896, 42, true, &state("Importing B", "2 of 2", Some(0.75))));
        assert_eq!(t.list().len(), 2);
        assert_eq!(t.list()[0].state.title, "Importing B");
        assert_eq!(t.hear("end\t1-1"), HEARD);
        assert_eq!(t.list().len(), 1);
        assert_eq!(t.hear("what\t1-1"), 0);
    }

    #[test]
    fn stop_reaches_only_what_can_stop() {
        let mut t = Tasks::default();
        let (a, b) = (state("A", "", Some(0.5)), state("B", "", Some(0.5)));
        t.hear(&say_line("a", 0, 0, true, &a));
        t.hear(&say_line("b", 0, 0, false, &b));
        t.stop(0);
        t.stop(1);
        t.stop(9);
        assert_eq!(t.hear(&say_line("a", 0, 0, true, &a)), STOP);
        assert_eq!(t.hear(&say_line("b", 0, 0, false, &b)), HEARD);
        assert_eq!(t.list()[0].note(), "Stopping\u{2026}");
        assert_eq!(t.list()[1].note(), "50%");
    }

    #[test]
    fn package_jobs_stay_until_told() {
        use crate::packages::jobs::Job;
        let job = |title: &str, p| Job { title: title.into(), progress: p, stop: true, ..Default::default() };
        let mut t = Tasks::default();
        t.package_job("steam", "620", job("Downloading Portal 2", Some(0.1)), 1);
        t.package_job("steam", "440", job("Downloading Team Fortress 2", None), 1);
        t.package_job("backup", "620", job("Backing up", Some(0.5)), 2);
        t.package_job("steam", "620", job("Downloading Portal 2", Some(0.2)), 1);
        assert_eq!(t.list().len(), 3);
        assert_eq!(t.list()[0].state.frac, Some(0.2));
        assert!(!t.sweep());
        // Its stop is for the package to hear, once.
        assert_eq!(t.stop(0), Some(("steam".into(), "620".into())));
        assert_eq!(t.stop(0), None);
        t.package_done("steam", Some("620"));
        assert_eq!(t.list().len(), 2);
        t.package_done("steam", None);
        assert_eq!(t.list().len(), 1);
        t.keep_packages(|p| p != "backup");
        assert!(t.list().is_empty());
        for i in 0..20 {
            t.package_job("steam", &i.to_string(), job("x", None), 1);
        }
        assert_eq!(t.list().len(), PER_PACKAGE);
    }

    #[test]
    fn a_silent_job_is_let_go() {
        let mut t = Tasks::default();
        t.hear(&say_line("a", 0, 0, false, &state("A", "", None)));
        assert!(!t.sweep());
        if let Some(old) = Instant::now().checked_sub(SILENT * 2) {
            t.list[0].heard = Some(old);
            assert!(t.sweep());
            assert!(t.list().is_empty());
        }
    }
}
