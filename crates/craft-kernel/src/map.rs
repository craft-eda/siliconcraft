//! Fallible parallel map.

use std::sync::atomic::{AtomicUsize, Ordering};

use craft_api::diag::Diagnostic;
use rayon::prelude::*;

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

/// The indices of `items` in the order they are started: by falling `cost`, ties by index.
fn cost_order<T>(items: &[T], cost: impl Fn(&T) -> u64) -> Vec<usize> {
    let mut order: Vec<(u64, usize)> = items
        .iter()
        .enumerate()
        .map(|(i, x)| (cost(x), i))
        .collect();
    order.sort_unstable_by_key(|&(c, i)| (std::cmp::Reverse(c), i));
    order.into_iter().map(|(_, i)| i).collect()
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
    let order = cost_order(items, cost);
    // One task per worker; each takes the next item of the order from a shared counter, so
    // the queue is the cost order whichever worker is free.
    let next = AtomicUsize::new(0);
    let workers = crate::pool::threads();
    let parts: Vec<Vec<(usize, Result<R, Diagnostic>)>> = (0..workers)
        .into_par_iter()
        .with_max_len(1)
        .map(|_| {
            let mut mine = Vec::new();
            while let Some(&i) = order.get(next.fetch_add(1, Ordering::Relaxed)) {
                mine.push((i, f(i, &items[i])));
            }
            mine
        })
        .collect();
    let mut done: Vec<(usize, Result<R, Diagnostic>)> = parts.into_iter().flatten().collect();
    done.sort_unstable_by_key(|&(i, _)| i);
    done.into_iter().map(|(_, r)| r).collect()
}

/// The result slot of an item of [`try_map_deps`].
enum Slot<R> {
    Done(R),
    Failed(Box<Diagnostic>),
    /// An item it depends on failed.
    Skipped,
}

/// What the tasks of [`try_map_deps`] share.
struct Deps<'a, R, C, F> {
    preds: &'a [Vec<u32>],
    succ: Vec<Vec<u32>>,
    waiting: Vec<std::sync::atomic::AtomicU32>,
    slots: Vec<std::sync::OnceLock<Slot<R>>>,
    cost: C,
    f: F,
}

impl<R, C, F> Deps<'_, R, C, F>
where
    R: Send + Sync,
    C: Fn(usize) -> u64 + Sync,
    F: Fn(usize, &[&R]) -> Result<R, Diagnostic> + Sync,
{
    /// Runs item `i` and returns the items it releases, the cheapest first (so a stack or the
    /// local end of a work-stealing queue takes the costliest next).
    fn exec(&self, i: usize) -> Vec<usize> {
        let mut got: Vec<&R> = Vec::with_capacity(self.preds[i].len());
        let mut skip = false;
        for &p in &self.preds[i] {
            match self.slots[p as usize].get() {
                Some(Slot::Done(r)) => got.push(r),
                _ => skip = true,
            }
        }
        let slot = if skip {
            Slot::Skipped
        } else {
            match (self.f)(i, &got) {
                Ok(r) => Slot::Done(r),
                Err(e) => Slot::Failed(Box::new(e)),
            }
        };
        let _ = self.slots[i].set(slot);
        let mut ready: Vec<usize> = self.succ[i]
            .iter()
            .map(|&s| s as usize)
            .filter(|&s| self.waiting[s].fetch_sub(1, Ordering::AcqRel) == 1)
            .collect();
        ready.sort_unstable_by_key(|&s| ((self.cost)(s), std::cmp::Reverse(s)));
        ready
    }

    /// The parallel task of item `i`: runs it and spawns what it releases. Spawned jobs run from
    /// the worker loop, not on the stack of the releaser, so the depth of the stack does not
    /// grow with the length of a dependency path.
    #[allow(
        clippy::disallowed_methods,
        reason = "results land by item and are read only through the dependencies, so the schedule does not reach them"
    )]
    fn task<'s>(&'s self, scope: &rayon::Scope<'s>, i: usize)
    where
        R: 's,
        C: 's,
        F: 's,
    {
        for s in self.exec(i) {
            scope.spawn(move |scope| self.task(scope, s));
        }
    }
}

/// Maps the items `0..preds.len()` in parallel where item `i` starts when every item of
/// `preds[i]` is done, and `f(i, results)` gets their results in the order of `preds[i]`. The
/// values come back in item order. A dependency order instead of a barrier between groups: an
/// item runs as soon as its own predecessors are done, so one slow item holds back only its
/// successors.
///
/// The result does not depend on the schedule or the thread count when `f` reads nothing but
/// its item and the results it is given. `cost` is only a sort key for the order of release:
/// the roots and the items one finished item releases are queued cheapest first, so the thread
/// that queued them takes the costliest next (on the serial path the costliest of the latest
/// released items first, ties by index); another thread that steals takes the oldest, the cheapest. There is no
/// global costliest-first order. The stack does not grow with the length of a dependency path.
///
/// When an item fails, its successors do not run, and the error is that of the lowest index
/// among the items that failed (not the lowest index of the lowest group, so it can differ from
/// a run group by group). Memory: the results of all items, kept until the end, and
/// `O(items + edges)`.
///
/// # Errors
///
/// The `Diagnostic` of the lowest failing index, and `KRN0006` when `preds` has a cycle or names
/// an item outside the range.
#[allow(
    clippy::cast_possible_truncation,
    clippy::disallowed_methods,
    reason = "item counts are below 2^32 (indices are u32); the scope only starts the tasks, results land by item"
)]
pub fn try_map_deps<R: Send + Sync>(
    preds: &[Vec<u32>],
    cost: impl Fn(usize) -> u64 + Sync,
    f: impl Fn(usize, &[&R]) -> Result<R, Diagnostic> + Sync,
) -> Result<Vec<R>, Diagnostic> {
    let n = preds.len();
    let bad = |m: &str| Diagnostic::new(crate::codes::INVALID, m.to_owned());
    let mut succ: Vec<Vec<u32>> = vec![Vec::new(); n];
    for (i, ps) in preds.iter().enumerate() {
        for &p in ps {
            if p as usize >= n || p as usize == i {
                return Err(bad(
                    "a dependency names an item outside the range or itself",
                ));
            }
            succ[p as usize].push(i as u32);
        }
    }
    let deps = Deps {
        preds,
        succ,
        waiting: preds
            .iter()
            .map(|p| std::sync::atomic::AtomicU32::new(p.len() as u32))
            .collect(),
        slots: (0..n).map(|_| std::sync::OnceLock::new()).collect(),
        cost,
        f,
    };
    let mut roots: Vec<usize> = (0..n).filter(|&i| preds[i].is_empty()).collect();
    roots.sort_unstable_by_key(|&i| ((deps.cost)(i), std::cmp::Reverse(i)));
    if crate::pool::is_serial() || crate::pool::threads() == 1 {
        // An explicit worklist: the last item is the costliest.
        let mut work = roots;
        while let Some(i) = work.pop() {
            work.extend(deps.exec(i));
        }
    } else {
        let deps = &deps;
        rayon::scope(|scope| {
            for &i in &roots {
                scope.spawn(move |scope| deps.task(scope, i));
            }
        });
    }
    let mut out: Vec<R> = Vec::with_capacity(n);
    let mut first_err: Option<Diagnostic> = None;
    for slot in deps.slots {
        match slot.into_inner() {
            Some(Slot::Done(r)) => out.push(r),
            Some(Slot::Failed(e)) => {
                first_err.get_or_insert(*e);
            }
            Some(Slot::Skipped) => {}
            None => return Err(bad("the dependencies of the items have a cycle")),
        }
    }
    match first_err {
        Some(e) => Err(e),
        None => Ok(out),
    }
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
    fn the_start_order_is_by_falling_cost_then_index() {
        let costs = [3_u64, 9, 9, 1, 3];
        assert_eq!(cost_order(&costs, |&c| c), [1, 2, 0, 4, 3]);
        assert_eq!(cost_order::<u64>(&[], |&c| c), Vec::<usize>::new());
    }

    #[test]
    fn deps_run_after_their_predecessors_and_give_the_same_values_at_any_thread_count() {
        // Item i depends on i - 1 and i - 7 (when they exist); its value is a fold of theirs.
        let preds: Vec<Vec<u32>> = (0..3_000_u32)
            .map(|i| {
                [i.checked_sub(1), i.checked_sub(7)]
                    .into_iter()
                    .flatten()
                    .collect()
            })
            .collect();
        let out = determinism_check(|| {
            try_map_deps(
                &preds,
                |i| (i * 31 % 17) as u64,
                |i, got: &[&u64]| {
                    Ok(got
                        .iter()
                        .fold(i as u64, |a, &&g| a.wrapping_mul(31).wrapping_add(g)))
                },
            )
            .unwrap()
        });
        let mut want: Vec<u64> = Vec::new();
        for (i, ps) in preds.iter().enumerate() {
            let v = ps.iter().fold(i as u64, |a, &p| {
                a.wrapping_mul(31).wrapping_add(want[p as usize])
            });
            want.push(v);
        }
        assert_eq!(out, want);
    }

    #[test]
    fn deps_a_slow_item_holds_back_only_its_successors() {
        // Item 0 is slow; item 1 and 2 do not depend on it and must finish before it does.
        use std::sync::atomic::AtomicBool;
        let late = AtomicBool::new(false);
        let preds: Vec<Vec<u32>> = vec![vec![], vec![], vec![1], vec![0]];
        let order = crate::pool::run_at(4, || {
            try_map_deps(
                &preds,
                |_| 0,
                |i, _: &[&bool]| {
                    if i == 0 {
                        std::thread::sleep(std::time::Duration::from_millis(300));
                        late.store(true, Ordering::SeqCst);
                        Ok(false)
                    } else {
                        // Whether the slow item was still running when this one ran.
                        Ok(!late.load(Ordering::SeqCst))
                    }
                },
            )
            .unwrap()
        })
        .unwrap();
        assert!(
            order[1] && order[2],
            "items without the slow one behind them ran meanwhile"
        );
    }

    #[test]
    fn deps_the_error_is_the_lowest_index_and_successors_do_not_run() {
        let preds: Vec<Vec<u32>> = vec![vec![], vec![0], vec![], vec![2]];
        let err = determinism_check(|| {
            let e = try_map_deps(
                &preds,
                |_| 0,
                |i, _: &[&usize]| {
                    if i == 0 || i == 2 {
                        Err(Diagnostic::new(codes::INVALID, format!("item {i}")))
                    } else {
                        panic!("a successor of a failed item ran: {i}")
                    }
                },
            )
            .unwrap_err();
            e.message
        });
        assert_eq!(err, "item 0");
    }

    #[test]
    fn deps_a_cycle_is_an_error() {
        let preds: Vec<Vec<u32>> = vec![vec![1], vec![0]];
        let e = try_map_deps(&preds, |_| 0, |i, _: &[&usize]| Ok(i)).unwrap_err();
        assert!(e.message.contains("cycle"), "{}", e.message);
    }

    #[test]
    fn deps_start_the_costliest_ready_item_first() {
        let preds: Vec<Vec<u32>> = vec![vec![]; 5];
        let seen = std::sync::Mutex::new(Vec::new());
        crate::pool::serial(|| {
            try_map_deps(
                &preds,
                |i| [3, 9, 9, 1, 3][i],
                |i, _: &[&usize]| {
                    seen.lock().unwrap().push(i);
                    Ok(i)
                },
            )
            .unwrap()
        });
        assert_eq!(*seen.lock().unwrap(), [1, 2, 0, 4, 3]);
    }

    #[test]
    #[allow(clippy::cast_possible_truncation, reason = "small test sizes")]
    fn deps_equal_the_colour_by_colour_order_when_the_predecessors_are_the_lower_colours() {
        // Windows on a ring with a greedy colouring; a window reads the values of its lower
        // coloured neighbours. One colour at a time with a barrier is the reference.
        let n = 600usize;
        let near = |i: usize| [(i + 1) % n, (i + n - 1) % n, (i * 7 + 4) % n, (i + 5) % n];
        let mut nb: Vec<Vec<u32>> = vec![Vec::new(); n];
        for i in 0..n {
            for o in near(i) {
                if o != i {
                    nb[i].push(o as u32);
                    nb[o].push(i as u32);
                }
            }
        }
        for v in &mut nb {
            v.sort_unstable();
            v.dedup();
        }
        let mut colour = vec![0usize; n];
        for i in 0..n {
            let taken: Vec<usize> = nb[i]
                .iter()
                .filter(|&&o| (o as usize) < i)
                .map(|&o| colour[o as usize])
                .collect();
            colour[i] = (0..=taken.len()).find(|c| !taken.contains(c)).unwrap();
        }
        let value = |i: usize, got: &[&u64]| {
            got.iter().fold(i as u64 + 1, |a, &&g| {
                a.wrapping_mul(1_000_003).wrapping_add(g)
            })
        };
        let colours = colour.iter().max().unwrap() + 1;
        let mut want = vec![0u64; n];
        for c in 0..colours {
            let mine: Vec<usize> = (0..n).filter(|&i| colour[i] == c).collect();
            let vals = try_map(&mine, |_, &i| {
                let got: Vec<&u64> = nb[i]
                    .iter()
                    .filter(|&&o| colour[o as usize] < c)
                    .map(|&o| &want[o as usize])
                    .collect();
                Ok(value(i, &got))
            })
            .unwrap();
            for (&i, v) in mine.iter().zip(vals) {
                want[i] = v;
            }
        }
        let preds: Vec<Vec<u32>> = (0..n)
            .map(|i| {
                nb[i]
                    .iter()
                    .copied()
                    .filter(|&o| colour[o as usize] < colour[i])
                    .collect()
            })
            .collect();
        let got = determinism_check(|| {
            try_map_deps(&preds, |i| i as u64 % 13, |i, got| Ok(value(i, got))).unwrap()
        });
        assert!(colours > 2, "{colours}");
        assert_eq!(got, want);
    }

    #[test]
    fn deps_items_that_run_a_parallel_map_inside_do_not_block_each_other() {
        // A fan-out of 64 items behind one root, each running a parallel map: a task that
        // helps with a nested map must not wait for another item.
        let mut preds: Vec<Vec<u32>> = vec![vec![]];
        preds.extend((0..64).map(|_| vec![0_u32]));
        let out = determinism_check(|| {
            try_map_deps(
                &preds,
                |_| 1,
                |i, _: &[&usize]| {
                    let inner: Vec<usize> = (0..300).collect();
                    let v = try_map(&inner, |_, &x| Ok(x + i))?;
                    Ok(v.iter().sum::<usize>())
                },
            )
            .unwrap()
        });
        assert_eq!(out[5], (0..300).map(|x| x + 5).sum::<usize>());
    }

    #[test]
    #[allow(clippy::cast_possible_truncation, reason = "test sizes")]
    fn deps_a_long_dependency_path_does_not_overflow_the_stack() {
        // A ladder: spine 2k depends on 2k - 2, leaf 2k + 1 on 2k. Every spine item releases
        // two items, so a recursive release grows the stack with the length of the spine.
        let n = 400_000u32;
        let preds: Vec<Vec<u32>> = (0..n)
            .map(|i| match i {
                0 => vec![],
                i if i % 2 == 0 => vec![i - 2],
                i => vec![i - 1],
            })
            .collect();
        let out = determinism_check(|| {
            try_map_deps(
                &preds,
                |_| 1,
                |i, got: &[&u64]| Ok(got.first().map_or(0, |&&g| g) + i as u64 % 3),
            )
            .unwrap()
            .len()
        });
        assert_eq!(out, n as usize);
    }
}
