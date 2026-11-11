//! Fallible parallel map.

use std::sync::atomic::{AtomicUsize, Ordering};

use rayon::prelude::*;
use sc_api::diag::Diagnostic;

/// Maps every item of `items` with `f` in parallel and returns the values in input
/// order, or the error of the lowest index when any item fails.
///
/// Every item is mapped, so the reported error does not depend on which thread failed
/// first. This is the only fallible parallel map engines may use; see the crate docs.
///
/// # Errors
///
/// The `Diagnostic` returned by `f` for the lowest failing index.
pub fn try_map<T: Sync, R: Send>(
    items: &[T],
    f: impl Fn(usize, &T) -> Result<R, Diagnostic> + Sync,
) -> Result<Vec<R>, Diagnostic> {
    if crate::pool::is_serial() {
        return items.iter().enumerate().map(|(i, x)| f(i, x)).collect();
    }
    let results: Vec<Result<R, Diagnostic>> =
        items.par_iter().enumerate().map(|(i, x)| f(i, x)).collect();
    results.into_iter().collect()
}

/// [`try_map`] for items of very different cost: the items start in order of falling `cost`
/// (ties by index) from one shared queue, so the costliest start first and no thread is left with
/// a long item behind a queue of short ones. The values come back in input order and the error is
/// that of the lowest index, so the result does not depend on the schedule or the thread count.
///
/// The longest single item still bounds the wall time; an item that is itself large has to be
/// split by its caller. The cost is only a sort key: a wrong estimate costs balance, not
/// correctness. Memory: the order and the results, `O(items)`.
///
/// # Errors
///
/// The `Diagnostic` returned by `f` for the lowest failing index.
pub fn try_map_costed<T: Sync, R: Send>(
    items: &[T],
    cost: impl Fn(&T) -> u64,
    f: impl Fn(usize, &T) -> Result<R, Diagnostic> + Sync,
) -> Result<Vec<R>, Diagnostic> {
    if crate::pool::is_serial() {
        return items.iter().enumerate().map(|(i, x)| f(i, x)).collect();
    }
    let mut order: Vec<(u64, usize)> = items
        .iter()
        .enumerate()
        .map(|(i, x)| (cost(x), i))
        .collect();
    order.sort_unstable_by_key(|&(c, i)| (std::cmp::Reverse(c), i));
    // One task per worker; each takes the next item of the order from a shared counter, so
    // the queue is the cost order whichever worker is free.
    let next = AtomicUsize::new(0);
    let workers = crate::pool::threads();
    let parts: Vec<Vec<(usize, Result<R, Diagnostic>)>> = (0..workers)
        .into_par_iter()
        .with_max_len(1)
        .map(|_| {
            let mut mine = Vec::new();
            while let Some(&(_, i)) = order.get(next.fetch_add(1, Ordering::Relaxed)) {
                mine.push((i, f(i, &items[i])));
            }
            mine
        })
        .collect();
    let mut done: Vec<(usize, Result<R, Diagnostic>)> = parts.into_iter().flatten().collect();
    done.sort_unstable_by_key(|&(i, _)| i);
    done.into_iter().map(|(_, r)| r).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codes;
    use crate::determinism_check;

    #[allow(clippy::trivially_copy_pass_by_ref)]
    fn fail_at(i: usize, x: &usize) -> Result<usize, Diagnostic> {
        if *x == 4_000 {
            // Slow, so an implementation that returns the first error to arrive reports
            // item 7000 whenever two or more threads run.
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        if *x == 4_000 || *x == 7_000 {
            Err(Diagnostic::new(codes::INVALID, format!("item {i}")))
        } else {
            Ok(*x)
        }
    }

    #[test]
    fn try_map_lowest_error() {
        let items: Vec<usize> = (0..10_000).collect();
        let err = determinism_check(|| {
            let e = try_map(&items, fail_at).unwrap_err();
            (e.code().as_str().to_owned(), e.message)
        });
        assert_eq!(err, ("KRN0006".to_owned(), "item 4000".to_owned()));
    }

    #[test]
    fn try_map_ok() {
        let items: Vec<usize> = (0..10_000).collect();
        let out = determinism_check(|| try_map(&items, |i, x| Ok(i * 2 + *x)).unwrap());
        assert_eq!(out.len(), 10_000);
        assert!(out.iter().enumerate().all(|(i, &v)| v == i * 3));
    }

    #[test]
    fn try_map_costed_returns_input_order_whatever_the_costs() {
        let items: Vec<usize> = (0..5_000).collect();
        let out = determinism_check(|| {
            try_map_costed(
                &items,
                |&x| ((x * 7919) % 101) as u64,
                |i, x| Ok(i * 2 + *x),
            )
            .unwrap()
        });
        assert!(out.iter().enumerate().all(|(i, &v)| v == i * 3));
    }

    #[test]
    fn try_map_costed_reports_the_lowest_index_error() {
        let items: Vec<usize> = (0..10_000).collect();
        // The failing items are the cheapest and the dearest, so a schedule by cost meets 7000
        // before 4000.
        let err = determinism_check(|| {
            let cost = |&x: &usize| if x == 7_000 { u64::MAX } else { 1 };
            let e = try_map_costed(&items, cost, fail_at).unwrap_err();
            (e.code().as_str().to_owned(), e.message)
        });
        assert_eq!(err, ("KRN0006".to_owned(), "item 4000".to_owned()));
    }

    #[test]
    fn try_map_costed_starts_the_costliest_items_first() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        // Four workers, 1,000 items; the cost grows with the index, so the last item is the
        // costliest. Each item takes the ticket of its start: the costliest 4 must hold tickets
        // below 4 + 4 (the workers that were already running when they came up).
        let items: Vec<usize> = (0..1_000).collect();
        let ticket = AtomicUsize::new(0);
        let started = crate::pool::run_at(4, || {
            try_map_costed(
                &items,
                |&x| x as u64,
                |_, &x| Ok((x, ticket.fetch_add(1, Ordering::SeqCst))),
            )
            .unwrap()
        })
        .unwrap();
        for &(x, t) in &started[996..] {
            assert!(t < 8, "item {x} started as number {t}");
        }
    }
}
