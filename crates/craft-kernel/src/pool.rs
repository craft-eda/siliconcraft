//! Thread pools and the determinism check.

use std::fmt::Debug;

use craft_api::diag::Diagnostic;

use crate::codes;

/// The variable that sets the size of a pool of 0 threads, the one `rayon` reads for its own pool.
const THREADS_VAR: &str = "RAYON_NUM_THREADS";

/// The size that `RAYON_NUM_THREADS` asks for; `None` when it is unset or 0.
fn asked(value: Option<&str>) -> Result<Option<usize>, Diagnostic> {
    let Some(v) = value else { return Ok(None) };
    match v.parse() {
        Ok(0) => Ok(None),
        Ok(n) => Ok(Some(n)),
        Err(_) => Err(Diagnostic::new(
            codes::POOL,
            format!("`{THREADS_VAR}` is `{v}`, not a thread count"),
        )),
    }
}

/// Builds a pool of `threads` workers. 0 means the value of `RAYON_NUM_THREADS`, or without it
/// the available parallelism; when the system cannot report that, this is an error and not a
/// guess.
///
/// # Errors
///
/// `KRN0005` when the pool cannot be created, the variable is no number or the available
/// parallelism is unknown.
pub fn pool(threads: usize) -> Result<rayon::ThreadPool, Diagnostic> {
    let n = if threads > 0 {
        threads
    } else if let Some(n) = asked(std::env::var(THREADS_VAR).ok().as_deref())? {
        n
    } else {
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

/// Runs `f` with five building blocks of this crate (`try_map`, `map_range`, `sort_by` and
/// `sort_by_key`, `for_chunks_mut`, `for_ranges_mut`, and the clear and read-out of `FixedAccum`) running on the calling thread,
/// in index order. A small unit of work that calls an engine built for large inputs (a rule check of a
/// few shapes from inside a parallel task) would otherwise wake the pool for nothing. The result
/// of each block is the same at any thread count, so it is the same here. The other parallel
/// blocks (`tree_reduce`, `exclusive_scan`, `csr_from_pairs`, `row_offsets`, `fill_rows`,
/// `csr_by_rows`, `compact`, `scatter`, `min_into`, `levels`, `reach`, `commit_round`) are not
/// covered: a debug build panics when one runs inside a scope.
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
    use std::thread::{ThreadId, current};

    /// The thread ids the closures of each covered block ran on, inside a pool of 4 workers.
    fn threads_of_the_blocks() -> Vec<ThreadId> {
        use std::sync::Mutex;
        let ids = Mutex::new(Vec::new());
        let note = || ids.lock().unwrap().push(current().id());
        let items: Vec<usize> = (0..10_000).collect();
        let _ = crate::try_map(&items, |_, _| {
            note();
            Ok(())
        });
        let _ = crate::map_range(10_000, |_| note());
        let mut v: Vec<u32> = (0..10_000).rev().collect();
        crate::sort_by(&mut v, |a, b| {
            note();
            a.cmp(b)
        });
        crate::sort_by_key(&mut v, |a| {
            note();
            *a
        });
        crate::for_chunks_mut(&mut v, 16, |_, _| note());
        let bounds: Vec<usize> = (0..=100).map(|k| k * 100).collect();
        crate::for_ranges_mut(&mut v, &bounds, |_, _| note());
        ids.into_inner().unwrap()
    }

    #[test]
    fn every_covered_block_runs_on_the_calling_thread_inside_a_serial_scope() {
        let (me, inside, control) = run_at(4, || {
            let me = current().id();
            let inside = serial(threads_of_the_blocks);
            // The control: slow items outside the scope are taken by other workers.
            let mut control = false;
            for _ in 0..50 {
                let items: Vec<usize> = (0..64).collect();
                let ids = crate::map_range(items.len(), |_| {
                    std::thread::sleep(std::time::Duration::from_micros(200));
                    current().id()
                });
                if ids.iter().any(|&t| t != me) {
                    control = true;
                    break;
                }
            }
            (me, inside, control)
        })
        .unwrap();
        assert!(inside.len() > 20_000, "{}", inside.len());
        assert!(inside.iter().all(|&t| t == me), "a block left the thread");
        assert!(control, "the pool did not run the slow items");
    }

    #[test]
    fn the_scope_is_left_after_a_panic_and_nests() {
        assert!(!is_serial());
        let caught = std::panic::catch_unwind(|| serial(|| panic!("inside")));
        assert!(caught.is_err());
        assert!(!is_serial(), "a panic left the scope on");
        serial(|| {
            serial(|| assert!(is_serial()));
            assert!(is_serial(), "the inner scope ended the outer one");
        });
        assert!(!is_serial());
    }

    #[test]
    fn the_values_are_the_same_inside_a_serial_scope() {
        let items: Vec<usize> = (0..10_000).collect();
        let plain = crate::try_map(&items, |i, x| Ok(i * 2 + *x)).unwrap();
        let inside = serial(|| crate::try_map(&items, |i, x| Ok(i * 2 + *x)).unwrap());
        assert_eq!(plain, inside);
        let mut a: Vec<(u32, u32)> = (0..5_000_u32).map(|i| (i % 7, i)).collect();
        let mut b = a.clone();
        crate::sort_by_key(&mut a, |p| p.0);
        serial(|| crate::sort_by_key(&mut b, |p| p.0));
        assert_eq!(a, b);
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "is not one of the blocks a `serial` scope covers")]
    fn a_block_a_serial_scope_does_not_cover_is_refused_in_a_debug_build() {
        serial(|| crate::exclusive_scan(&[1, 2, 3]));
    }

    use super::*;

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn pool_has_threads() {
        assert_eq!(pool(3).unwrap().current_num_threads(), 3);
        assert!(pool(0).unwrap().current_num_threads() >= 1);
    }

    #[test]
    fn the_variable_sets_the_size_and_a_bad_value_is_an_error() {
        assert_eq!(asked(None).unwrap(), None);
        assert_eq!(asked(Some("0")).unwrap(), None);
        assert_eq!(asked(Some("4")).unwrap(), Some(4));
        let d = asked(Some("four")).unwrap_err();
        assert_eq!(d.code(), codes::POOL);
        assert!(d.message.contains("RAYON_NUM_THREADS") && d.message.contains("four"));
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
