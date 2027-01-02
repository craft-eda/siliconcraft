//! Independent tasks on a number of threads, with the results in the order of the tasks.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// Why a run has no results.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Stop<E> {
    /// The caller cancelled it.
    Cancelled,
    /// The first error in the order of the tasks that ran.
    Failed(E),
}

type Slot<T, E> = Mutex<Option<Result<T, Stop<E>>>>;

/// Runs `job` for each of `n` tasks on `threads` workers, each on the next task that is left. A worker
/// passes its own index as the second argument. No task starts after an error.
pub(crate) fn run<T: Send, E: Send>(
    n: usize,
    threads: usize,
    cancel: Option<&AtomicBool>,
    job: impl Fn(usize, usize) -> Result<T, E> + Sync,
) -> Result<Vec<T>, Stop<E>> {
    let next = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let results: Vec<Slot<T, E>> = (0..n).map(|_| Mutex::new(None)).collect();
    let threads = threads.max(1).min(n.max(1));
    #[allow(
        clippy::disallowed_methods,
        reason = "results go to the slot of their task, so they do not depend on the thread \
                  count or the order in which threads finish; craft_kernel is out of reach of \
                  this closed crate"
    )]
    std::thread::scope(|s| {
        for slot in 0..threads {
            let (next, stop, results, job) = (&next, &stop, &results, &job);
            s.spawn(move || {
                loop {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= n {
                        return;
                    }
                    let r = if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                        Err(Stop::Cancelled)
                    } else {
                        job(i, slot).map_err(Stop::Failed)
                    };
                    if r.is_err() {
                        stop.store(true, Ordering::Relaxed);
                    }
                    if let Ok(mut g) = results[i].lock() {
                        *g = Some(r);
                    }
                }
            });
        }
    });
    collect(results)
}

/// The results in task order: the first error in task order, or `Cancelled` when a task was
/// skipped.
fn collect<T, E>(results: Vec<Slot<T, E>>) -> Result<Vec<T>, Stop<E>> {
    let mut out = Vec::with_capacity(results.len());
    let mut first_err = None;
    let mut skipped = false;
    for r in results {
        match r.into_inner().ok().flatten() {
            Some(Ok(f)) => out.push(f),
            Some(Err(e)) => {
                first_err.get_or_insert(e);
            }
            // Skipped after an error or a cancellation.
            None => skipped = true,
        }
    }
    if let Some(e) = first_err {
        return Err(e);
    }
    if skipped {
        return Err(Stop::Cancelled);
    }
    Ok(out)
}
