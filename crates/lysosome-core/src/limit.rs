//! Keeping detectors out of each other's way: a time limit for each one, and
//! folder walks that don't queue behind another detector's walk.
//!
//! A thread can't be killed, so a detector that hits its limit is told to stop
//! instead: tool calls and folder walks check [`stopped`] and return early.
//! One blocked inside a system call (a dead network mount, say) can't check;
//! its thread is left behind, and holds up nobody because its walk has its own
//! threads (see [`walk`]).

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Set once to tell a detector's threads to give up.
#[derive(Debug, Clone, Default)]
pub(crate) struct Stop(Arc<AtomicBool>);

impl Stop {
    pub fn stop(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    /// Make this the current thread's stop signal.
    pub fn enter(self) {
        CURRENT.with(|c| *c.borrow_mut() = Some(self));
    }
}

thread_local! {
    static CURRENT: RefCell<Option<Stop>> = const { RefCell::new(None) };
}

/// Whether the detector this thread works for was told to stop. What it has
/// so far is then thrown away, so callers may return anything.
pub(crate) fn stopped() -> bool {
    CURRENT.with(|c| {
        c.borrow()
            .as_ref()
            .is_some_and(|s| s.0.load(Ordering::Relaxed))
    })
}

/// Threads for one detector's walk.
const WALK_THREADS: usize = 8;

/// Run `f`, whose rayon work measures folders, on threads of its own. On
/// rayon's shared pool a new job starts only once a worker runs out of work,
/// so one big walk would hold back every detector that finishes after it
/// starts.
pub(crate) fn walk<R: Send>(f: impl FnOnce() -> R + Send) -> R {
    let stop = CURRENT.with(|c| c.borrow().clone());
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(threads.min(WALK_THREADS))
        .thread_name(|i| format!("walk-{i}"))
        .start_handler(move |_| {
            if let Some(s) = &stop {
                s.clone().enter();
            }
        })
        .build();
    match pool {
        Ok(p) => p.install(f),
        // Out of threads: the shared pool still gets there.
        Err(_) => f(),
    }
}
