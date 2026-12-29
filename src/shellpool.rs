//! A few threads that ask the shell for pictures (icons, thumbnails), with
//! a watchdog. The shell can hang on one file: a network drive that's
//! asleep, a broken thumbnail handler, a cloud file being fetched, a shell
//! extension that's stuck. A call into the shell can't be called off, so a
//! job that runs past its time limit is left to finish on its own thread, a
//! stand-in (a plain icon) is made in its place, and a new thread takes the
//! stuck one's place. One slow file never holds the rest up, and when the
//! stuck call does come back its real picture still arrives, late.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How many threads a pool may leave waiting on the shell at once. Past
/// this, a stuck job still gets its stand-in, but no new thread is started
/// (so a dead network share can't make threads without end).
const MAX_STUCK: usize = 8;

type Run<S, J> = Box<dyn Fn(&mut S, &J) + Send + Sync>;
type Stuck<J> = Box<dyn Fn(&J) -> Option<J> + Send + Sync>;

/// What a pool does. `S` is each thread's own state (made on that thread,
/// such as COM and a WIC factory); `J` a job.
pub struct Spec<S, J> {
    /// How many threads work at once (not counting stuck ones).
    pub threads: usize,
    /// Run first on each new thread; None stops the thread.
    pub init: Box<dyn Fn() -> Option<S> + Send + Sync>,
    /// Waits for the next job; None stops the thread.
    pub next: Box<dyn Fn() -> Option<J> + Send + Sync>,
    /// Does a job (and hands its result on).
    pub run: Run<S, J>,
    /// How long a job may take before it counts as stuck.
    pub limit: Box<dyn Fn(&J) -> Duration + Send + Sync>,
    /// Called once a job is stuck (on the watchdog's thread: it mustn't wait
    /// on the shell). Returns a job to run first in its place, if any.
    pub stuck: Stuck<J>,
}

struct Slot<J> {
    id: u64,
    /// The job it's doing and since when.
    busy: Option<(Instant, J)>,
    /// Gone past its limit and been reported.
    late: bool,
    /// Another thread has taken its place: it stops once its job is done.
    replaced: bool,
}

struct State<J> {
    slots: Vec<Slot<J>>,
    /// Stand-ins, run ahead of the queue.
    first: VecDeque<J>,
    next_id: u64,
    /// Threads replaced and still waiting on the shell.
    stuck: usize,
}

struct Inner<S, J> {
    spec: Spec<S, J>,
    state: Mutex<State<J>>,
    cv: Condvar,
}

impl<S, J> Inner<S, J> {
    fn lock(&self) -> MutexGuard<'_, State<J>> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Starts a pool. It runs until `next` returns None on every thread.
pub fn start<S: 'static, J: Clone + Send + 'static>(spec: Spec<S, J>) {
    let n = spec.threads.max(1);
    let inner = Arc::new(Inner {
        spec,
        state: Mutex::new(State { slots: Vec::new(), first: VecDeque::new(), next_id: 0, stuck: 0 }),
        cv: Condvar::new(),
    });
    {
        let mut st = inner.lock();
        for _ in 0..n {
            spawn_worker(&inner, &mut st);
        }
    }
    let w = inner.clone();
    std::thread::spawn(move || watchdog(&w));
}

fn spawn_worker<S: 'static, J: Clone + Send + 'static>(inner: &Arc<Inner<S, J>>, st: &mut State<J>) {
    let id = st.next_id;
    st.next_id += 1;
    st.slots.push(Slot { id, busy: None, late: false, replaced: false });
    let inner = inner.clone();
    std::thread::spawn(move || worker(&inner, id));
}

fn worker<S, J: Clone>(inner: &Inner<S, J>, id: u64) {
    if let Some(mut s) = (inner.spec.init)() {
        loop {
            // A stand-in goes ahead of everything waiting.
            let first = inner.lock().first.pop_front();
            let Some(job) = first.or_else(|| (inner.spec.next)()) else { break };
            {
                let mut st = inner.lock();
                if let Some(slot) = st.slots.iter_mut().find(|s| s.id == id) {
                    slot.busy = Some((Instant::now(), job.clone()));
                }
                inner.cv.notify_all();
            }
            (inner.spec.run)(&mut s, &job);
            let mut st = inner.lock();
            let Some(slot) = st.slots.iter_mut().find(|s| s.id == id) else { break };
            slot.busy = None;
            slot.late = false;
            if slot.replaced {
                st.stuck -= 1;
                break;
            }
        }
    }
    let mut st = inner.lock();
    st.slots.retain(|s| s.id != id);
    inner.cv.notify_all();
}

/// Sleeps until the next job could pass its limit (or for good while none
/// is running, so an idle pool costs nothing), then deals with any that has.
fn watchdog<S: 'static, J: Clone + Send + 'static>(inner: &Arc<Inner<S, J>>) {
    let mut st = inner.lock();
    loop {
        if st.slots.is_empty() {
            return;
        }
        let now = Instant::now();
        let mut wait: Option<Duration> = None;
        let mut late = Vec::new();
        for slot in st.slots.iter().filter(|s| !s.late) {
            if let Some((since, job)) = &slot.busy {
                let deadline = *since + (inner.spec.limit)(job);
                if deadline <= now {
                    late.push(slot.id);
                } else {
                    let left = deadline - now;
                    wait = Some(wait.map_or(left, |w| w.min(left)));
                }
            }
        }
        for id in late {
            let Some(slot) = st.slots.iter_mut().find(|s| s.id == id) else { continue };
            let Some((_, job)) = slot.busy.clone() else { continue };
            slot.late = true;
            let replace = st.stuck < MAX_STUCK;
            if replace {
                if let Some(slot) = st.slots.iter_mut().find(|s| s.id == id) {
                    slot.replaced = true;
                }
                st.stuck += 1;
            }
            if let Some(stand_in) = (inner.spec.stuck)(&job) {
                st.first.push_back(stand_in);
            }
            if replace {
                spawn_worker(inner, &mut st);
            }
        }
        st = match wait {
            Some(d) => inner.cv.wait_timeout(st, d).map(|r| r.0).unwrap_or_else(|e| e.into_inner().0),
            None => inner.cv.wait(st).unwrap_or_else(|e| e.into_inner()),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    /// A job that hangs doesn't hold up the ones behind it: they finish,
    /// a stand-in comes for the stuck one, and its real result still comes.
    #[test]
    fn a_stuck_job_does_not_block_the_rest() {
        let (tx, rx) = channel::<(u32, bool)>();
        let rx = Mutex::new(rx);
        let (done_tx, done_rx) = channel::<(u32, bool)>();
        let done_tx = Mutex::new(done_tx);
        let (go_tx, go_rx) = channel::<()>();
        let go_rx = Mutex::new(go_rx);
        start(Spec {
            threads: 1,
            init: Box::new(|| Some(())),
            next: Box::new(move || rx.lock().ok()?.recv().ok()),
            run: Box::new(move |_, &(n, stand_in)| {
                if n == 0 && !stand_in {
                    // Hangs until told to go on.
                    let _ = go_rx.lock().map(|r| r.recv());
                }
                let _ = done_tx.lock().map(|d| d.send((n, stand_in)));
            }),
            limit: Box::new(|_| Duration::from_millis(100)),
            stuck: Box::new(|&(n, stand_in)| (!stand_in).then_some((n, true))),
        });
        for n in 0..4 {
            tx.send((n, false)).unwrap();
        }
        let wait = Duration::from_secs(5);
        let mut got: Vec<(u32, bool)> = (0..4).map(|_| done_rx.recv_timeout(wait).unwrap()).collect();
        got.sort();
        assert_eq!(got, vec![(0, true), (1, false), (2, false), (3, false)]);
        go_tx.send(()).unwrap();
        assert_eq!(done_rx.recv_timeout(wait).unwrap(), (0, false));
    }
}
