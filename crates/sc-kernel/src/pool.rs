//! Thread pools and the determinism check.

use std::fmt::Debug;

use sc_api::diag::Diagnostic;

use crate::codes;

/// Builds a pool of `threads` workers. 0 means the available parallelism; when the
/// system cannot report it, this is an error and not a guess.
///
/// # Errors
///
/// `KRN0005` when the pool cannot be created or the available parallelism is unknown.
pub fn pool(threads: usize) -> Result<rayon::ThreadPool, Diagnostic> {
    let n = if threads == 0 {
        #[allow(
            clippy::disallowed_methods,
            reason = "pool sizing is the one place that may query the core count"
        )]
        std::thread::available_parallelism()
            .map_err(|e| {
                Diagnostic::new(
                    codes::POOL,
                    format!("available parallelism is unknown, set the thread count: {e}"),
                )
            })?
            .get()
    } else {
        threads
    };
    rayon::ThreadPoolBuilder::new()
        .num_threads(n)
        .build()
        .map_err(|e| {
            Diagnostic::new(
                codes::POOL,
                format!("thread pool could not be created: {e}"),
            )
        })
}

/// The number of threads of the pool the caller runs in (at least 1). For sizing batches of
/// work whose memory is bounded by the threads times the largest unit; a result must not
/// depend on it.
#[must_use]
pub fn threads() -> usize {
    #[allow(
        clippy::disallowed_methods,
        reason = "sizing a batch by the pool; the results do not depend on it"
    )]
    rayon::current_num_threads().max(1)
}

/// Runs `f` inside a pool of `threads` workers.
///
/// # Errors
///
/// `KRN0005` when the pool cannot be created.
pub fn run_at<R: Send>(threads: usize, f: impl FnOnce() -> R + Send) -> Result<R, Diagnostic> {
    Ok(pool(threads)?.install(f))
}

thread_local! {
    /// How many `serial` scopes the calling thread is in.
    static SERIAL: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Runs `f` with every building block of this crate (`try_map`, `map_range`, `sort_by`,
/// `for_chunks_mut`, `for_ranges_mut`) running on the calling thread, in index order. A small
/// unit of work that calls an engine built for large inputs (a rule check of a few shapes from
/// inside a parallel task) would otherwise wake the pool for nothing. The result of each block
/// is the same at any thread count, so it is the same here.
pub fn serial<R>(f: impl FnOnce() -> R) -> R {
    struct Leave;
    impl Drop for Leave {
        fn drop(&mut self) {
            SERIAL.with(|c| c.set(c.get() - 1));
        }
    }
    SERIAL.with(|c| c.set(c.get() + 1));
    let _leave = Leave;
    f()
}

/// True inside [`serial`].
pub(crate) fn is_serial() -> bool {
    SERIAL.with(|c| c.get() > 0)
}

/// Runs `f` at 1, 2 and 8 threads and twice at 8, and returns the result.
///
/// Engines use it in tests. Return `f64::to_bits` values for floats, because
/// `PartialEq` on `f64` is not bit equality.
///
/// # Panics
///
/// When a pool cannot be created or any result differs from the 1-thread result.
pub fn determinism_check<R: PartialEq + Debug + Send>(f: impl Fn() -> R + Send + Sync) -> R {
    let run = |threads: usize| match run_at(threads, &f) {
        Ok(r) => r,
        Err(d) => panic!("determinism check: {}", d.message),
    };
    let first = run(1);
    for threads in [2, 8, 8] {
        let again = run(threads);
        assert!(
            again == first,
            "determinism check failed at {threads} threads: {again:?} differs from {first:?} at 1 thread"
        );
    }
    first
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn pool_has_threads() {
        assert_eq!(pool(3).unwrap().current_num_threads(), 3);
        assert!(pool(0).unwrap().current_num_threads() >= 1);
    }

    #[test]
    fn determinism_check_passes() {
        assert_eq!(determinism_check(|| 42_u64), 42);
    }

    #[test]
    #[should_panic(expected = "determinism")]
    #[allow(clippy::disallowed_methods)]
    fn determinism_check_catches_thread_dependence() {
        determinism_check(rayon::current_num_threads);
    }
}
