//! Highlights code in the background.
//!
//! Compiling one language's grammar can take longer than laying out the whole
//! document. So a page goes up with plain code, and colors follow as they're
//! ready. Colors never change where a line breaks, so nothing moves.

use std::collections::{HashSet, VecDeque};
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::render::terminal::highlight::{CodeLines, highlight_block};

use super::figures::WORKER_NAME;

/// Longest a finished block waits for others. Applying colors means laying
/// the document out again, which is worth sharing between blocks.
const BATCH: Duration = Duration::from_millis(150);

/// One piece of code to highlight.
#[derive(Debug, Clone)]
pub(super) struct Job {
    pub(super) key: u64,
    pub(super) lang: String,
    pub(super) code: String,
}

impl Job {
    pub(super) fn new(lang: &str, code: String) -> Self {
        let mut hasher = DefaultHasher::new();
        (lang, &code).hash(&mut hasher);
        Self {
            key: hasher.finish(),
            lang: lang.to_string(),
            code,
        }
    }
}

pub(super) type Colored = (u64, CodeLines);

#[derive(Default)]
struct Queue {
    jobs: VecDeque<Job>,
    /// Taken by a worker and not yet received back.
    running: HashSet<u64>,
    closed: bool,
}

#[derive(Default)]
struct Shared {
    queue: Mutex<Queue>,
    wake: Condvar,
}

impl Shared {
    fn with<T>(&self, change: impl FnOnce(&mut Queue) -> T) -> T {
        change(&mut self.queue.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn next(&self) -> Option<Job> {
        let queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        let mut queue = self
            .wake
            .wait_while(queue, |queue| queue.jobs.is_empty() && !queue.closed)
            .unwrap_or_else(PoisonError::into_inner);
        if queue.closed {
            return None;
        }
        let job = queue.jobs.pop_front()?;
        queue.running.insert(job.key);
        Some(job)
    }
}

pub(super) struct Colorist {
    shared: Arc<Shared>,
    done: Receiver<Colored>,
    ready: Vec<Colored>,
    /// When the first block in `ready` finished.
    since: Option<Instant>,
}

impl Drop for Colorist {
    fn drop(&mut self) {
        self.shared.with(|queue| queue.closed = true);
        self.shared.wake.notify_all();
    }
}

impl Colorist {
    pub(super) fn new() -> Self {
        let shared = Arc::new(Shared::default());
        let (tx, done) = channel();
        let count = std::thread::available_parallelism().map_or(2, |n| n.get().clamp(1, 4));
        for idx in 0..count {
            let (shared, tx) = (Arc::clone(&shared), tx.clone());
            let _ = std::thread::Builder::new()
                .name(format!("{WORKER_NAME}-code-{idx}"))
                .spawn(move || work(&shared, &tx));
        }
        Self {
            shared,
            done,
            ready: Vec::new(),
            since: None,
        }
    }

    /// Replace everything still waiting with `jobs`, so code that has since
    /// changed or scrolled into another document costs nothing.
    pub(super) fn want(&mut self, jobs: Vec<Job>) {
        self.drain();
        let ready: HashSet<u64> = self.ready.iter().map(|(key, _)| *key).collect();
        self.shared.with(|queue| {
            queue.jobs = jobs
                .into_iter()
                .filter(|job| !queue.running.contains(&job.key) && !ready.contains(&job.key))
                .collect();
        });
        self.shared.wake.notify_all();
    }

    fn drain(&mut self) {
        while let Ok(colored) = self.done.try_recv() {
            self.receive(colored);
        }
    }

    fn receive(&mut self, colored: Colored) {
        self.shared.with(|queue| queue.running.remove(&colored.0));
        self.ready.push(colored);
        self.since.get_or_insert_with(Instant::now);
    }

    fn working(&self) -> bool {
        self.shared
            .with(|queue| !queue.jobs.is_empty() || !queue.running.is_empty())
    }

    pub(super) fn busy(&self) -> bool {
        !self.ready.is_empty() || self.working()
    }

    /// Finished blocks, once there's nothing left to share a layout with.
    pub(super) fn poll(&mut self) -> Vec<Colored> {
        self.drain();
        let waited = self.since.is_some_and(|since| since.elapsed() >= BATCH);
        if self.working() && !waited {
            return Vec::new();
        }
        self.since = None;
        std::mem::take(&mut self.ready)
    }

    /// Wait a moment for everything, and take what's there.
    pub(super) fn settle(&mut self, patience: Duration) -> Vec<Colored> {
        let deadline = Instant::now() + patience;
        while self.working() {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.done.recv_timeout(left.min(Duration::from_millis(2))) {
                Ok(colored) => self.receive(colored),
                Err(_) if left.is_zero() => break,
                Err(_) => {}
            }
        }
        self.since = None;
        std::mem::take(&mut self.ready)
    }
}

/// A grammar that panics on some input costs that block its colors, not the
/// reader.
fn work(shared: &Shared, tx: &Sender<Colored>) {
    while let Some(job) = shared.next() {
        let lines = catch_unwind(AssertUnwindSafe(|| {
            highlight_block(&job.code, Some(&job.lang))
        }));
        let Ok(lines) = lines else {
            shared.with(|queue| queue.running.remove(&job.key));
            continue;
        };
        if tx.send((job.key, lines)).is_err() {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LONG: Duration = Duration::from_secs(20);

    #[test]
    fn colors_what_it_is_asked_for() {
        let mut colorist = Colorist::new();
        let jobs: Vec<Job> = ["fn a() {}\n", "fn b() {}\n"]
            .map(|code| Job::new("rust", code.to_string()))
            .to_vec();
        let mut keys: Vec<u64> = jobs.iter().map(|job| job.key).collect();
        colorist.want(jobs);
        let mut done: Vec<u64> = colorist.settle(LONG).iter().map(|(key, _)| *key).collect();
        keys.sort_unstable();
        done.sort_unstable();
        assert_eq!(done, keys);
        assert!(!colorist.busy());
    }

    #[test]
    fn a_new_request_replaces_the_waiting_ones() {
        let mut colorist = Colorist::new();
        let old = (0..500).map(|n| Job::new("rust", format!("fn f{n}() {{}}\n")));
        colorist.want(old.collect());
        let job = Job::new("rust", "fn last() {}\n".to_string());
        colorist.want(vec![job.clone()]);
        let done = colorist.settle(LONG);
        assert!(done.len() < 100, "{} jobs ran", done.len());
        assert!(done.iter().any(|(key, _)| *key == job.key));
    }
}
