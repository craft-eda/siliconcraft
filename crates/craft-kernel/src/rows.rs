//! Work split by cost, and tables built a row at a time in parallel.
//!
//! A pass over items of unequal cost (a net with one sink and a net with ten thousand) is cut
//! into contiguous tasks of about [`TASK_COST`] units each, from a prefix sum of the costs:
//! the cut depends on the data only, never on the thread count, and there are many more
//! tasks than threads, so the pool balances them by work stealing. A table whose rows are
//! made independently (a CSR, a filter that keeps order) is built in two passes: the length
//! of every row, an exclusive prefix sum for the offsets, then every row written into its own
//! slice. Each output element has one writer, so the result is the same at any thread count.

use std::ops::Range;

use craft_db::Csr;
use rayon::prelude::*;

use crate::reduce::GRAIN;
use crate::scan::exclusive_scan;

/// The cost of one task of a split, in units of the caller's cost (one unit per item plus
/// one per element it writes or reads, as the caller counts). A data partition, never
/// derived from the thread count. 16 384 units are tens of microseconds of work: small
/// enough that a pass of a large design has thousands of tasks, large enough that the
/// overhead of a task is a few percent.
pub const TASK_COST: u64 = 1 << 14;

/// Cuts the items `0..n` into contiguous ranges of about [`TASK_COST`] each, where
/// `prefix` is the exclusive prefix sum of the item costs (`n + 1` entries, the last the
/// total; the first need not be 0, so a slice of a longer prefix sum works). Every item also costs one unit, so items of cost 0 are cut too. Empty when `n`
/// is 0. The ranges cover `0..n` in order.
///
/// # Panics
///
/// When `prefix` is empty.
#[must_use]
pub fn cost_ranges(prefix: &[u32]) -> Vec<Range<usize>> {
    cost_ranges_by(prefix, TASK_COST)
}

/// [`cost_ranges`] with the cost of a task given: a caller that works on a body of any size
/// sets it, a test sets it small to force a split of a small input. A task cost of 0 is 1.
///
/// # Panics
///
/// When `prefix` is empty.
#[must_use]
pub fn cost_ranges_by(prefix: &[u32], task_cost: u64) -> Vec<Range<usize>> {
    let task_cost = task_cost.max(1);
    let n = prefix.len() - 1;
    if n == 0 {
        return Vec::new();
    }
    // The cost of items `0..i` is `prefix[i] - prefix[0] + i`, ascending in `i`: the prefix may
    // start above 0 (a slice of a longer prefix sum).
    let at = |i: usize| u64::from(prefix[i] - prefix[0]) + i as u64;
    let total = at(n);
    let tasks = total.div_ceil(task_cost).max(1);
    let mut cuts: Vec<usize> = Vec::with_capacity(usize::try_from(tasks).unwrap_or(0));
    for k in 1..tasks {
        let goal = k * task_cost;
        // The first item whose start is at or past the goal.
        let (mut lo, mut hi) = (0_usize, n);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if at(mid) < goal {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        // An item that costs a task or more alone is a task of its own.
        if lo > 0 && at(lo) - at(lo - 1) >= task_cost {
            cuts.push(lo - 1);
        }
        cuts.push(lo);
    }
    cuts.dedup();
    let mut out = Vec::with_capacity(cuts.len() + 1);
    let mut start = 0;
    for c in cuts {
        if c > start && c < n {
            out.push(start..c);
            start = c;
        }
    }
    out.push(start..n);
    out
}

/// Calls `f(task, slice)` in parallel for the slices of `out` that `bounds` cut:
/// slice `k` is `out[bounds[k]..bounds[k + 1]]`. Each element of `out` is in at most one
/// slice, so it has one writer.
///
/// # Panics
///
/// When `bounds` is not ascending or ends past `out`.
pub fn for_ranges_mut<T: Send>(
    out: &mut [T],
    bounds: &[usize],
    f: impl Fn(usize, &mut [T]) + Sync,
) {
    let mut slices: Vec<&mut [T]> = Vec::with_capacity(bounds.len().saturating_sub(1));
    let mut rest = out;
    let mut at = 0;
    for w in bounds.windows(2) {
        let (skip, take) = (w[0] - at, w[1] - w[0]);
        let (_, tail) = rest.split_at_mut(skip);
        let (mine, tail) = tail.split_at_mut(take);
        slices.push(mine);
        rest = tail;
        at = w[1];
    }
    if crate::pool::is_serial() {
        for (k, s) in slices.into_iter().enumerate() {
            f(k, s);
        }
        return;
    }
    slices
        .into_par_iter()
        .enumerate()
        .for_each(|(k, s)| f(k, s));
}

/// The lengths of `rows` rows, computed in parallel by `len`, and their exclusive prefix
/// sum (`rows + 1` entries). `None` when the total does not fit `u32`.
#[must_use]
pub fn row_offsets(rows: usize, len: impl Fn(usize) -> u32 + Sync) -> Option<Vec<u32>> {
    debug_assert!(
        !crate::pool::is_serial(),
        "`row_offsets` is not one of the blocks a `serial` scope covers"
    );
    // One item per row: rayon splits the rows however it likes, each count has one writer.
    exclusive_scan(&map_range(rows, len))
}

/// Fills the items of a table with the given `offsets` (`rows + 1` entries): `fill(r, row)`
/// writes row `r`, which has `offsets[r + 1] - offsets[r]` items. Rows are cut by
/// [`cost_ranges`] (a row costs its items plus one), so a long row is a task of its own and
/// short rows share one. `fill` must write every item of its row.
pub fn fill_rows<T: Copy + Send + Sync>(
    offsets: &[u32],
    init: T,
    fill: impl Fn(usize, &mut [T]) + Sync,
) -> Vec<T> {
    debug_assert!(
        !crate::pool::is_serial(),
        "`fill_rows` is not one of the blocks a `serial` scope covers"
    );
    let total = offsets.last().map_or(0, |&t| t as usize);
    let mut items = map_range(total, |_| init);
    let ranges = cost_ranges(offsets);
    let mut bounds: Vec<usize> = ranges.iter().map(|r| offsets[r.start] as usize).collect();
    bounds.push(total);
    for_ranges_mut(&mut items, &bounds, |k, slice| {
        let r = &ranges[k];
        let base = offsets[r.start] as usize;
        for row in r.clone() {
            let (lo, hi) = (
                offsets[row] as usize - base,
                offsets[row + 1] as usize - base,
            );
            fill(row, &mut slice[lo..hi]);
        }
    });
    items
}

/// A table of `rows` rows built a row at a time: `len(r)` items in row `r`, written by
/// `fill(r, row)`. Both run in parallel; see [`fill_rows`]. `None` when the items do not fit
/// `u32` offsets.
#[must_use]
pub fn csr_by_rows<T: Copy + Send + Sync>(
    rows: usize,
    init: T,
    len: impl Fn(usize) -> u32 + Sync,
    fill: impl Fn(usize, &mut [T]) + Sync,
) -> Option<Csr<T>> {
    debug_assert!(
        !crate::pool::is_serial(),
        "`csr_by_rows` is not one of the blocks a `serial` scope covers"
    );
    let offsets = row_offsets(rows, len)?;
    let items = fill_rows(&offsets, init, fill);
    Some(Csr { offsets, items })
}

/// The indices `i` in `0..n` for which `keep(i)` holds, ascending: a filter in parallel over
/// blocks of [`GRAIN`] items (one task per block, whatever it keeps), then each block writes
/// its kept indices at the offset of the block, again one task per block.
///
/// # Panics
///
/// When `n` does not fit `u32`.
#[must_use]
pub fn compact(n: usize, keep: impl Fn(usize) -> bool + Sync) -> Vec<u32> {
    debug_assert!(
        !crate::pool::is_serial(),
        "`compact` is not one of the blocks a `serial` scope covers"
    );
    assert!(u32::try_from(n).is_ok(), "{n} indices do not fit u32");
    let blocks = n.div_ceil(GRAIN);
    let block = |b: usize| b * GRAIN..((b + 1) * GRAIN).min(n);
    let offsets = row_offsets(blocks, |b| {
        u32::try_from(block(b).filter(|&i| keep(i)).count()).unwrap_or(u32::MAX)
    })
    .unwrap_or_else(|| panic!("{n} indices do not fit u32"));
    let total = offsets.last().map_or(0, |&t| t as usize);
    let mut out = map_range(total, |_| 0_u32);
    let bounds: Vec<usize> = offsets.iter().map(|&o| o as usize).collect();
    for_ranges_mut(&mut out, &bounds, |b, slice| {
        let mut k = 0;
        for i in block(b) {
            if keep(i) {
                slice[k] = u32::try_from(i).unwrap_or(u32::MAX);
                k += 1;
            }
        }
    });
    out
}

/// `f(i)` for every `i` in `0..n`, computed in parallel, in index order.
#[must_use]
pub fn map_range<R: Send>(n: usize, f: impl Fn(usize) -> R + Sync) -> Vec<R> {
    if crate::pool::is_serial() {
        return (0..n).map(&f).collect();
    }
    (0..n).into_par_iter().map(&f).collect()
}

/// A table of `len` entries, `init` but where an item writes: item `i` of `0..items` writes
/// the value `f(i)` gives at its index, in parallel. The targets must be distinct (a
/// permutation, an inverse map), so every entry has at most one writer and the table is the
/// same at any thread count; a debug build checks it.
///
/// # Panics
///
/// When a target is `>= len`, and in a debug build when two items write one entry.
#[must_use]
pub fn scatter(
    len: usize,
    init: u32,
    items: usize,
    f: impl Fn(usize) -> Option<(u32, u32)> + Sync,
) -> Vec<u32> {
    use std::sync::atomic::{AtomicU32, Ordering};
    debug_assert!(
        !crate::pool::is_serial(),
        "`scatter` is not one of the blocks a `serial` scope covers"
    );
    let out: Vec<AtomicU32> = (0..len)
        .into_par_iter()
        .map(|_| AtomicU32::new(init))
        .collect();
    #[cfg(debug_assertions)]
    let written: Vec<std::sync::atomic::AtomicBool> = (0..len)
        .map(|_| std::sync::atomic::AtomicBool::new(false))
        .collect();
    (0..items.div_ceil(GRAIN)).into_par_iter().for_each(|b| {
        for i in b * GRAIN..((b + 1) * GRAIN).min(items) {
            if let Some((at, v)) = f(i) {
                #[cfg(debug_assertions)]
                assert!(
                    !written[at as usize].swap(true, Ordering::Relaxed),
                    "two items write entry {at}"
                );
                out[at as usize].store(v, Ordering::Relaxed);
            }
        }
    });
    out.into_par_iter().map(AtomicU32::into_inner).collect()
}

/// A table of `len` entries where each entry is the smallest value any item of `0..items` writes
/// at it, or `init` when none does (`init` must be above every value). In parallel; a minimum
/// does not depend on the order of the writes.
///
/// # Panics
///
/// When a target is `>= len`.
#[must_use]
pub fn min_into(
    len: usize,
    init: u32,
    items: usize,
    f: impl Fn(usize) -> Option<(u32, u32)> + Sync,
) -> Vec<u32> {
    use std::sync::atomic::{AtomicU32, Ordering};
    debug_assert!(
        !crate::pool::is_serial(),
        "`min_into` is not one of the blocks a `serial` scope covers"
    );
    let out: Vec<AtomicU32> = map_range(len, |_| AtomicU32::new(init));
    (0..items.div_ceil(GRAIN)).into_par_iter().for_each(|b| {
        for i in b * GRAIN..((b + 1) * GRAIN).min(items) {
            if let Some((at, v)) = f(i) {
                out[at as usize].fetch_min(v, Ordering::Relaxed);
            }
        }
    });
    out.into_par_iter().map(AtomicU32::into_inner).collect()
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    clippy::manual_is_multiple_of,
    clippy::needless_range_loop,
    clippy::needless_for_each,
    clippy::assert_is_empty,
    reason = "test data stays small"
)]
mod tests {
    use super::*;
    use crate::determinism_check;
    use craft_core::rng::step;

    #[test]
    fn cost_ranges_cover_the_items_in_order_and_cut_by_cost() {
        // One heavy item among light ones: it gets a task of its own.
        let mut costs = vec![1_u32; 100_000];
        costs[50_000] = 1_000_000;
        let prefix = exclusive_scan(&costs).unwrap();
        let r = cost_ranges(&prefix);
        assert_eq!(r.first().unwrap().start, 0);
        assert_eq!(r.last().unwrap().end, costs.len());
        for w in r.windows(2) {
            assert_eq!(w[0].end, w[1].start);
        }
        assert!(r.iter().any(|x| x == &(50_000..50_001)), "{r:?}");
        // Every other task is at most the target cost plus one item.
        for x in r.iter().filter(|x| !x.contains(&50_000)) {
            let cost: u64 = x.clone().map(|i| u64::from(costs[i]) + 1).sum();
            assert!(cost <= TASK_COST + 2, "{x:?} costs {cost}");
        }
        assert_eq!(cost_ranges(&[0]), Vec::<Range<usize>>::new());
        assert_eq!(cost_ranges(&[0, 0, 0]), vec![0..2]);
    }

    #[test]
    fn cost_ranges_of_a_slice_of_a_prefix_sum_equal_those_of_its_own_prefix_sum() {
        let costs: Vec<u32> = (0..60_000_u32).map(|i| 1 + i % 5).collect();
        let whole = exclusive_scan(&costs).unwrap();
        // A start that is not a multiple of the task cost, or the shift would cancel.
        let (lo, hi) = (7_003, 41_000);
        let own = exclusive_scan(&costs[lo..hi]).unwrap();
        let want = cost_ranges_by(&own, 1000);
        assert!(want.len() > 10);
        assert_eq!(cost_ranges_by(&whole[lo..=hi], 1000), want);
    }

    #[test]
    fn csr_by_rows_equals_a_serial_build_at_any_thread_count() {
        let mut s = 7_u64;
        let lens: Vec<u32> = (0..50_000)
            .map(|_| {
                let x = step(&mut s);
                // Mostly short rows, a few long ones.
                if x % 1000 == 0 {
                    (x % 50_000) as u32
                } else {
                    (x % 5) as u32
                }
            })
            .collect();
        let got = determinism_check(|| {
            let c = csr_by_rows(
                lens.len(),
                0_u64,
                |r| lens[r],
                |r, row| {
                    for (k, x) in row.iter_mut().enumerate() {
                        *x = (r as u64) << 20 | k as u64;
                    }
                },
            )
            .unwrap();
            (c.offsets, c.items)
        });
        let mut want = Vec::new();
        for (r, &l) in lens.iter().enumerate() {
            want.extend((0..u64::from(l)).map(|k| (r as u64) << 20 | k));
        }
        assert_eq!(got.1, want);
        assert_eq!(got.0.len(), lens.len() + 1);
    }

    #[test]
    fn compact_keeps_the_order() {
        let got = determinism_check(|| compact(100_003, |i| i % 7 == 3 || i == 100_002));
        let want: Vec<u32> = (0..100_003_u32)
            .filter(|&i| i % 7 == 3 || i == 100_002)
            .collect();
        assert_eq!(got, want);
        assert!(compact(0, |_| true).is_empty());
    }

    /// The kept indices fit `u32` here, only `n` does not: the filter must not run at all.
    #[test]
    #[should_panic(expected = "4294967296 indices do not fit u32")]
    fn compact_refuses_more_indices_than_u32_holds() {
        let _ = compact(1 << 32, |_| panic!("the filter runs"));
    }

    #[test]
    fn scatter_inverts_a_permutation() {
        let n = 50_000_u32;
        let perm: Vec<u32> = (0..n).map(|i| (i * 7919) % n).collect();
        let inv = determinism_check(|| {
            scatter(n as usize + 2, 9, perm.len(), |i| Some((perm[i], i as u32)))
        });
        for (i, &p) in perm.iter().enumerate() {
            assert_eq!(inv[p as usize] as usize, i);
        }
        assert_eq!(&inv[n as usize..], &[9, 9]);
    }

    #[test]
    fn min_into_keeps_the_smallest_write_of_each_entry() {
        let got = determinism_check(|| {
            min_into(100, u32::MAX, 50_000, |i| {
                (i % 7 != 0).then(|| ((i % 99) as u32, (50_000 - i) as u32))
            })
        });
        let mut want = vec![u32::MAX; 100];
        for i in (0..50_000_usize).filter(|i| i % 7 != 0) {
            want[i % 99] = want[i % 99].min((50_000 - i) as u32);
        }
        assert_eq!(got, want);
        assert_eq!(got[99], u32::MAX);
    }

    #[test]
    fn for_ranges_mut_writes_only_its_slices() {
        let mut v = vec![0_usize; 10];
        for_ranges_mut(&mut v, &[1, 4, 4, 9], |k, s| {
            s.iter_mut().for_each(|x| *x = k + 1);
        });
        assert_eq!(v, [0, 1, 1, 1, 3, 3, 3, 3, 3, 0]);
    }
}
