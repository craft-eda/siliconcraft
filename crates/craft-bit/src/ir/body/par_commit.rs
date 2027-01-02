//! The helpers of the parallel commit: a sort that merges in parallel and the write of sorted
//! edits into a column, one task for each chunk that holds a changed value.
//!
//! Serial parts, each small against the work around it: the lists of tasks (one entry for each
//! block or chunk), the copy of the top vector and of the directory nodes that `unique_chunks`
//! makes unique (O(chunks / 1024) pointers), and the concatenation of the per-block lists
//! (edit-sized).

use std::sync::Arc;

use craft_db::Column;

use super::*;

/// `v` sorted, with the equal entries kept: blocks are sorted in parallel, then the runs are
/// merged in pairs, every pair in its own task, until one run is left. Memory: two copies of the
/// list. The result is the sorted list, so it is the same at any thread count.
pub(super) fn sort_par<T: Ord + Copy + Send + Sync, P: Par>(par: &P, mut v: Vec<T>) -> Vec<T> {
    if v.len() <= BLOCK {
        v.sort_unstable();
        return v;
    }
    let bounds = block_bounds(v.len(), BLOCK);
    par.parts_mut(&mut v, &bounds, |_, p| p.sort_unstable());
    let mut runs: Vec<Vec<T>> = bounds.windows(2).map(|w| v[w[0]..w[1]].to_vec()).collect();
    drop(v);
    while runs.len() > 1 {
        let mut next = Vec::with_capacity(runs.len().div_ceil(2));
        let mut it = runs.into_iter();
        while let Some(a) = it.next() {
            next.push(match it.next() {
                Some(b) => merge_par(par, &a, &b),
                None => a,
            });
        }
        runs = next;
    }
    runs.pop().unwrap_or_default()
}

/// The merge of two sorted runs, cut by splitters so that every task merges about [`BLOCK`]
/// entries, also the last round of [`sort_par`] (one pair of runs of half the list each). The
/// splitters are entries of `a` at even steps; `b` is cut where its entries are not below the
/// splitter, so equal entries of `b` go with the later piece and the cuts are the same at any
/// thread count. Serial: the list of cuts (one search in `b` for each piece) and the zero fill of
/// the output (a store of one entry each, as in [`join`]).
fn merge_par<T: Ord + Copy + Send + Sync, P: Par>(par: &P, a: &[T], b: &[T]) -> Vec<T> {
    if a.is_empty() || b.is_empty() {
        return if a.is_empty() { b.to_vec() } else { a.to_vec() };
    }
    let total = a.len() + b.len();
    let pieces = total.div_ceil(BLOCK).max(1);
    // cut k: (entries of a before it, entries of b before it)
    let cuts: Vec<(usize, usize)> = (0..=pieces)
        .map(|k| {
            if k == 0 {
                (0, 0)
            } else if k == pieces {
                (a.len(), b.len())
            } else {
                let i = k * a.len() / pieces;
                (i, b.partition_point(|x| *x < a[i]))
            }
        })
        .collect();
    let Some(&fill) = a.first().or_else(|| b.first()) else {
        return Vec::new();
    };
    let mut out = vec![fill; total];
    let bounds: Vec<usize> = cuts.iter().map(|c| c.0 + c.1).collect();
    par.parts_mut(&mut out, &bounds, |k, dst| {
        let (xa, xb) = (&a[cuts[k].0..cuts[k + 1].0], &b[cuts[k].1..cuts[k + 1].1]);
        let (mut x, mut y) = (0, 0);
        for d in dst.iter_mut() {
            if y == xb.len() || (x < xa.len() && xa[x] <= xb[y]) {
                *d = xa[x];
                x += 1;
            } else {
                *d = xb[y];
                y += 1;
            }
        }
    });
    out
}

/// [`sort_par`] without the repeated entries.
pub(super) fn sort_dedup_par<T: Ord + Copy + Send + Sync, P: Par>(par: &P, v: Vec<T>) -> Vec<T> {
    let mut v = sort_par(par, v);
    v.dedup();
    v
}

/// Writes `edits` (row, value; ascending rows, no repeats) into `col` and returns how many rows
/// changed. A row that already holds its value is not written, and a chunk with no changed row
/// stays the allocation it was (shared with every clone). The changed rows are found in blocks of
/// edits, the chunks that hold one are made unique by [`Column::unique_chunks`] (serial,
/// O(chunks / FANOUT)), and every chunk is then copied if shared and written by its own task.
pub(super) fn set_par<T, P, const C: usize, const FO: usize>(
    par: &P,
    col: &mut Column<T, C, FO>,
    edits: &[(u32, T)],
) -> usize
where
    T: Clone + PartialEq + Send + Sync,
    P: Par,
{
    if edits.is_empty() {
        return 0;
    }
    let bounds = block_bounds(edits.len(), BLOCK);
    let found: Vec<(usize, Vec<usize>)> = {
        let c: &Column<T, C, FO> = col;
        par.map(bounds.len() - 1, |b| {
            let mut changed = 0;
            let mut chunks: Vec<usize> = Vec::new();
            for (row, v) in &edits[bounds[b]..bounds[b + 1]] {
                if c.get(*row) != v {
                    changed += 1;
                    let ch = *row as usize / C;
                    if chunks.last() != Some(&ch) {
                        chunks.push(ch);
                    }
                }
            }
            (changed, chunks)
        })
    };
    let changed: usize = found.iter().map(|f| f.0).sum();
    let mut chunks: Vec<usize> = found.into_iter().flat_map(|f| f.1).collect();
    chunks.dedup();
    let mut handles = col.unique_chunks(&chunks);
    let hb: Vec<usize> = (0..=handles.len()).collect();
    par.parts_mut(&mut handles, &hb, |k, part| {
        let ch = chunks[k];
        let lo = edits.partition_point(|e| (e.0 as usize / C) < ch);
        let hi = edits.partition_point(|e| (e.0 as usize / C) <= ch);
        // the copy of a chunk that a clone shares happens here, in the task
        let rows: &mut Vec<T> = Arc::<craft_db::column::Rows<T>>::make_mut(&mut *part[0]);
        for (row, v) in &edits[lo..hi] {
            let slot = &mut rows[*row as usize % C];
            if slot != v {
                *slot = v.clone();
            }
        }
    });
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flat_par_tests::Threads;

    /// A list with many equal entries (a fixed generator).
    fn list(n: usize, modulus: u64) -> Vec<(u32, u32)> {
        let mut s = 0x9E37_79B9_7F4A_7C15_u64;
        (0..n)
            .map(|i| {
                s ^= s << 13;
                s ^= s >> 7;
                s ^= s << 17;
                ((s % modulus) as u32, (i % 3) as u32)
            })
            .collect()
    }

    #[test]
    fn the_parallel_sort_is_the_sorted_list_at_any_thread_count() {
        for (n, modulus) in [
            (0, 5),
            (7, 5),
            (16_384, 50),
            (100_000, 40),
            (100_000, 1 << 40),
        ] {
            let v = list(n, modulus);
            let mut want = v.clone();
            want.sort_unstable();
            assert_eq!(sort_par(&Serial, v.clone()), want, "{n} serial");
            for t in [1, 8, 16] {
                assert_eq!(sort_par(&Threads(t), v.clone()), want, "{n} on {t} threads");
            }
            want.dedup();
            assert_eq!(sort_dedup_par(&Threads(8), v), want);
        }
    }

    #[test]
    fn the_merge_is_cut_by_splitters_so_no_task_takes_the_whole_list() {
        // runs with many entries equal to the splitters, one empty, one much shorter
        let a: Vec<u32> = (0..100_000).map(|i| i / 1000).collect();
        let b: Vec<u32> = (0..90_000).map(|i| i / 900).collect();
        let mut want: Vec<u32> = a.iter().chain(&b).copied().collect();
        want.sort_unstable();
        for t in [1, 8, 16] {
            assert_eq!(merge_par(&Threads(t), &a, &b), want, "{t} threads");
        }
        assert_eq!(merge_par(&Serial, &a, &[]), a);
        assert_eq!(merge_par(&Serial, &[], &b), b);
        let short = [3u32, 50, 99];
        let mut w2: Vec<u32> = a.iter().chain(&short).copied().collect();
        w2.sort_unstable();
        assert_eq!(merge_par(&Threads(8), &a, &short), w2);
        // the pieces are about BLOCK entries each: many tasks for a list of this size
        assert!((a.len() + b.len()).div_ceil(BLOCK) >= 11);
    }
}
