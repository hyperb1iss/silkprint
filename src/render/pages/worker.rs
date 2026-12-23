//! Worker threads that run the PDF interpreter at arm's length.
//!
//! The interpreter's caches are neither `Send` nor `Sync`, and the interpreter
//! itself can panic or spin on a hostile file. Each worker owns one set of
//! caches, catches panics, and is abandoned when a job outlives its deadline,
//! so a bad page costs an error rather than the process.

use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use hayro::hayro_interpret::{InterpreterCache, InterpreterSettings};
use hayro::hayro_syntax::Pdf;
use hayro::{RenderCache, RenderSettings};

/// Deeply nested files recurse; the default 2 MiB stack is easy to overrun.
const STACK_BYTES: usize = 64 * 1024 * 1024;
/// Hayro's caches only ever grow, so they are thrown away every so often.
const JOBS_PER_CACHE: usize = 128;
/// How long an idle worker keeps its caches warm.
const IDLE: Duration = Duration::from_secs(30);
/// Runaway jobs tolerated per document before it is declared unresponsive.
const MAX_RUNAWAYS: usize = 4;

/// Everything a job may touch, owned by a single worker thread.
pub(super) struct Engine<'a> {
    pub pdf: &'a Pdf,
    pub text_cache: InterpreterCache<'a>,
    pub render_cache: RenderCache<'a>,
    pub interpreter: InterpreterSettings,
    pub render: RenderSettings,
}

impl<'a> Engine<'a> {
    fn new(pdf: &'a Pdf) -> Self {
        Self {
            pdf,
            text_cache: InterpreterCache::new(),
            render_cache: RenderCache::new(),
            interpreter: InterpreterSettings::default(),
            render: RenderSettings::default(),
        }
    }
}

/// Why a job produced no result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Failure {
    Panicked,
    TimedOut,
    /// Too many earlier jobs are still running away.
    Unresponsive,
}

impl Failure {
    /// Whether it says something about the document, so that trying again
    /// would end the same way.
    pub fn is_final(&self) -> bool {
        *self != Self::Unresponsive
    }
}

/// Runs against a worker's engine; returns `false` if it panicked.
type Job = Box<dyn for<'e, 'a> FnOnce(&'e Engine<'a>) -> bool + Send>;

#[derive(Default)]
struct Roster {
    idle: Vec<Sender<Job>>,
    live: usize,
}

pub(super) struct Pool {
    pdf: Arc<Pdf>,
    roster: Mutex<Roster>,
    freed: Condvar,
    runaways: Arc<AtomicUsize>,
    capacity: usize,
}

impl Pool {
    pub fn new(pdf: Arc<Pdf>) -> Self {
        let cores = thread::available_parallelism().map_or(2, usize::from);
        Self {
            pdf,
            roster: Mutex::default(),
            freed: Condvar::new(),
            runaways: Arc::default(),
            capacity: (cores / 2).clamp(2, 8),
        }
    }

    /// How many jobs can run at the same time.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Runs `task` on a worker and waits for it, for at most `limit`.
    pub fn run<T, F>(&self, limit: Duration, task: F) -> Result<T, Failure>
    where
        T: Send + 'static,
        F: for<'e, 'a> FnOnce(&'e Engine<'a>) -> T + Send + 'static,
    {
        let (reply, outcome) = mpsc::channel();
        let worker = self.claim()?;
        let sent = worker.send(Box::new(move |engine| {
            let result = catch_unwind(AssertUnwindSafe(|| task(engine)));
            let clean = result.is_ok();
            // The caller may have given up already; that is its business.
            let _ = reply.send(result.map_err(|_| Failure::Panicked));
            clean
        }));
        if sent.is_err() {
            self.retire();
            return Err(Failure::Panicked);
        }

        match outcome.recv_timeout(limit) {
            Ok(result) => {
                self.release(worker);
                result
            }
            Err(RecvTimeoutError::Disconnected) => {
                self.retire();
                Err(Failure::Panicked)
            }
            Err(RecvTimeoutError::Timeout) => {
                // Threads cannot be killed. Dropping the handle makes the
                // worker exit once its job ends; it is counted until then.
                self.runaways.fetch_add(1, Ordering::Relaxed);
                self.retire();
                Err(Failure::TimedOut)
            }
        }
    }

    fn claim(&self) -> Result<Sender<Job>, Failure> {
        let mut roster = self.roster();
        loop {
            if let Some(worker) = roster.idle.pop() {
                return Ok(worker);
            }
            if self.runaways.load(Ordering::Relaxed) >= MAX_RUNAWAYS {
                return Err(Failure::Unresponsive);
            }
            if roster.live < self.capacity {
                let worker = self.spawn()?;
                roster.live += 1;
                return Ok(worker);
            }
            roster = self
                .freed
                .wait(roster)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn release(&self, worker: Sender<Job>) {
        self.roster().idle.push(worker);
        self.freed.notify_one();
    }

    fn retire(&self) {
        let mut roster = self.roster();
        roster.live = roster.live.saturating_sub(1);
        drop(roster);
        // Every waiter has to look: the pool may have become unresponsive.
        self.freed.notify_all();
    }

    fn roster(&self) -> MutexGuard<'_, Roster> {
        self.roster.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn spawn(&self) -> Result<Sender<Job>, Failure> {
        let (jobs, inbox) = mpsc::channel();
        let pdf = Arc::clone(&self.pdf);
        let runaways = Arc::clone(&self.runaways);
        thread::Builder::new()
            .name("silkprint-pdf".to_owned())
            .stack_size(STACK_BYTES)
            .spawn(move || {
                SHIELDED.set(true);
                serve(&pdf, &inbox, &runaways);
            })
            .map(|_| jobs)
            .map_err(|error| {
                tracing::warn!(%error, "could not start a PDF worker");
                Failure::Unresponsive
            })
    }
}

fn serve(pdf: &Pdf, inbox: &Receiver<Job>, runaways: &AtomicUsize) {
    let mut next = inbox.recv().ok();
    while next.is_some() {
        let engine = Engine::new(pdf);
        let mut served = 0;
        while let Some(job) = next.take() {
            served += 1;
            // A panic can leave the caches half-written, so it ends the round.
            if !job(&engine) || served == JOBS_PER_CACHE {
                break;
            }
            next = inbox.recv_timeout(IDLE).ok();
        }
        // An idle worker waits without holding on to any caches.
        drop(engine);
        if next.is_none() {
            next = inbox.recv().ok();
        }
    }
    // The handle is gone: either the document was closed, or this worker was
    // written off as a runaway and has now come back.
    let _ = runaways.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
        count.checked_sub(1)
    });
}

/// Runs `task` on a throwaway thread with the same guarantees as [`Pool::run`].
pub(super) fn run_once<T: Send + 'static>(
    limit: Duration,
    task: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Failure> {
    let (reply, outcome) = mpsc::channel();
    thread::Builder::new()
        .name("silkprint-pdf-open".to_owned())
        .stack_size(STACK_BYTES)
        .spawn(move || {
            SHIELDED.set(true);
            let result = catch_unwind(AssertUnwindSafe(task));
            let _ = reply.send(result.map_err(|_| Failure::Panicked));
        })
        .map_err(|_| Failure::Unresponsive)?;
    outcome
        .recv_timeout(limit)
        .unwrap_or(Err(Failure::TimedOut))
}

thread_local! {
    static SHIELDED: Cell<bool> = const { Cell::new(false) };
}

/// Keeps panics that a PDF worker catches away from the installed panic hook.
///
/// The hook runs before the panic is caught, so without this a malformed page
/// would print a backtrace over the reader, or worse, trip the hook
/// `ratatui::init` installs and drop the terminal out of raw mode. Hooks wrap
/// whatever came before them, so call this *after* `ratatui::init`.
pub fn shield_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if !SHIELDED.get() {
            previous(info);
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pool() -> Pool {
        let pdf =
            Pdf::new(super::super::fixtures::text_page("hello")).expect("fixture should parse");
        Pool::new(Arc::new(pdf))
    }

    #[test]
    fn a_panicking_job_is_an_error_and_the_pool_survives() {
        let pool = pool();
        shield_panic_hook();
        let failed = pool.run(Duration::from_secs(5), |_| -> usize { panic!("boom") });
        assert_eq!(failed, Err(Failure::Panicked));
        let pages = pool.run(Duration::from_secs(5), |engine| engine.pdf.pages().len());
        assert_eq!(pages, Ok(1));
    }

    #[test]
    fn runaway_jobs_are_abandoned_and_eventually_refused() {
        let pool = pool();
        let (release, gate) = mpsc::channel::<()>();
        let gate = Arc::new(Mutex::new(gate));
        for _ in 0..MAX_RUNAWAYS {
            let gate = Arc::clone(&gate);
            let stuck = pool.run(Duration::from_millis(20), move |_| {
                let _ = gate.lock().map(|gate| gate.recv());
            });
            assert_eq!(stuck, Err(Failure::TimedOut));
        }
        assert_eq!(
            pool.run(Duration::from_secs(5), |_| ()),
            Err(Failure::Unresponsive)
        );

        // Once the runaways finish, the document answers again.
        drop(release);
        let recovered = (0..200).any(|_| {
            thread::sleep(Duration::from_millis(10));
            pool.run(Duration::from_secs(5), |_| ()).is_ok()
        });
        assert!(recovered, "pool should recover after runaway jobs end");
    }

    #[test]
    fn many_callers_share_the_workers() {
        let pool = pool();
        thread::scope(|scope| {
            for _ in 0..24 {
                scope.spawn(|| {
                    for _ in 0..20 {
                        assert_eq!(
                            pool.run(Duration::from_secs(10), |engine| engine.pdf.pages().len()),
                            Ok(1)
                        );
                    }
                });
            }
        });
    }
}
