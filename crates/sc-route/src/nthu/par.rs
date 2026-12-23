//! The parallel building blocks of the plane: the parts of an iteration that depend on no commit
//! order (the cost and the history of every edge, the list of the segments, the segments of a
//! region, the sorts, the rebuild of the two-pin sets) run on the blocks of `sc-kernel`; the
//! reroute of the segments does not (each reads the demand the earlier ones left).
//!
//! Every block gives the result of the plain loop it replaces, at any thread count: an element
//! has one writer, lists are put together in input order, sorts are on a total order (a key with
//! a unique tail, so stable or not gives one result) and the floating point sums of the plane
//! are not touched. Work below [`min_items`] of a path runs on the calling thread, so a small design
//! does not fork.
//!
//! Memory: no block holds more than one more copy of its input or its output (a list built in
//! chunks is held twice while the chunks are joined), and none holds a table per thread.

use std::ops::Range;

use sc_kernel::{GRAIN, for_chunks_mut, map_range, sort_by};

/// The nets of one task of [`gather`]: many tasks, so work stealing evens out nets of any size.
const NET_CHUNK: usize = 256;

/// A parallel path of the plane, for the test that sees it taken.
#[derive(Clone, Copy)]
pub(super) enum Path {
    Cost,
    History,
    Congestion,
    Segments,
    Candidates,
    Marked,
    Sort,
    Tables,
    Rebuild,
}

/// The items of a path below which it runs on the calling thread. A fork wakes every thread of the
/// pool, and the workers spin before they sleep again, so a fork costs CPU in proportion to the
/// threads: a path forks only for about a millisecond of work. A scan of a flag or a counter is a
/// few ns an item; a walk over the nets, the sorts and the region tables cost tens of ns an item.
const fn min_items(path: Path) -> usize {
    match path {
        Path::History | Path::Congestion | Path::Candidates => 1 << 19,
        Path::Tables => 1 << 18,
        Path::Cost => 1 << 16,
        Path::Segments | Path::Marked | Path::Sort | Path::Rebuild => 1 << 14,
    }
}

#[cfg(test)]
pub(super) static TAKEN: [std::sync::atomic::AtomicU64; 9] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 9];

/// Whether `n` items of `path` run in parallel: enough of them and more than one thread (a pool of
/// one gains nothing from a fork and pays for the chunks and their joins). The result is the same
/// either way. A test build counts the parallel runs of each path.
#[inline]
pub(super) fn big(n: usize, path: Path) -> bool {
    let big = n >= min_items(path) && sc_kernel::threads() > 1;
    #[cfg(test)]
    if big {
        TAKEN[path as usize].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    #[cfg(not(test))]
    let _ = path;
    big
}

/// `f(i, &mut out[i])` for every element, in parallel chunks of [`GRAIN`]; one writer per element.
pub(super) fn update<T: Send>(out: &mut [T], path: Path, f: impl Fn(usize, &mut T) + Sync) {
    if big(out.len(), path) {
        for_chunks_mut(out, GRAIN, |start, chunk| {
            for (k, v) in chunk.iter_mut().enumerate() {
                f(start + k, v);
            }
        });
    } else {
        for (i, v) in out.iter_mut().enumerate() {
            f(i, v);
        }
    }
}

/// The items `f` pushes for each range of `0..n`, ranges in order, so the list is the one of a
/// loop over `0..n`. `n` is the count of nets; the ranges are [`NET_CHUNK`] nets.
pub(super) fn gather<T: Send>(
    n: usize,
    path: Path,
    f: impl Fn(Range<usize>, &mut Vec<T>) + Sync,
) -> Vec<T> {
    if !big(n, path) {
        let mut out = Vec::new();
        f(0..n, &mut out);
        return out;
    }
    let parts = map_range(n.div_ceil(NET_CHUNK), |c| {
        let mut part = Vec::new();
        f(c * NET_CHUNK..((c + 1) * NET_CHUNK).min(n), &mut part);
        part
    });
    let mut out = Vec::with_capacity(parts.iter().map(Vec::len).sum());
    for part in parts {
        out.extend(part);
    }
    out
}

/// The indices below `n` that `keep` accepts, ascending. The test is called once for each index
/// (`compact` of `sc-kernel` calls it twice, once to count and once to fill, which doubles the
/// cache misses of a test that walks the nets).
pub(super) fn keep(n: usize, path: Path, keep: impl Fn(usize) -> bool + Sync) -> Vec<u32> {
    if big(n, path) {
        let parts = map_range(n.div_ceil(GRAIN), |c| {
            (c * GRAIN..((c + 1) * GRAIN).min(n))
                .filter(|&i| keep(i))
                .map(|i| u32::try_from(i).unwrap_or(u32::MAX))
                .collect::<Vec<u32>>()
        });
        let mut out = Vec::with_capacity(parts.iter().map(Vec::len).sum());
        for part in parts {
            out.extend(part);
        }
        out
    } else {
        (0..n)
            .filter(|&i| keep(i))
            .map(|i| u32::try_from(i).unwrap_or(u32::MAX))
            .collect()
    }
}

/// `f(i)` for every `i` below `n`, in index order.
pub(super) fn map(n: usize, path: Path, f: impl Fn(usize) -> f64 + Sync) -> Vec<f64> {
    if big(n, path) {
        map_range(n, f)
    } else {
        (0..n).map(f).collect()
    }
}

/// Sorts `v` on a total order: no two elements compare equal unless they are the same, so
/// the parallel stable sort and the plain unstable sort give one order.
pub(super) fn sort_total<T: Send + Ord>(v: &mut [T], path: Path) {
    if big(v.len(), path) {
        sort_by(v, T::cmp);
    } else {
        v.sort_unstable();
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        clippy::cast_possible_wrap,
        clippy::semicolon_if_nothing_returned,
        reason = "test indices far below 2^31"
    )]
    use super::*;
    use sc_kernel::run_at;
    use std::cmp::Reverse;

    fn rng(s: &mut u64) -> u64 {
        *s = s.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = *s;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// Above every threshold.
    const N: usize = (1 << 20) + 17;
    const THREADS: [usize; 4] = [1, 2, 8, 28];

    #[test]
    fn update_is_the_loop() {
        let mut s = 1;
        let input: Vec<u64> = (0..N).map(|_| rng(&mut s)).collect();
        let mut want = input.clone();
        for (i, v) in want.iter_mut().enumerate() {
            *v = v.wrapping_mul(i as u64 + 3) ^ 5;
        }
        for t in THREADS {
            let got = run_at(t, || {
                let mut v = input.clone();
                update(&mut v, Path::Cost, |i, x| {
                    *x = x.wrapping_mul(i as u64 + 3) ^ 5
                });
                v
            })
            .unwrap();
            assert_eq!(got, want, "{t} threads");
        }
    }

    #[test]
    fn gather_is_the_loop() {
        let n = (1 << 20) + 3;
        let push = |r: Range<usize>, out: &mut Vec<(u32, u32)>| {
            for i in r {
                for k in 0..i % 4 {
                    out.push((i as u32, k as u32));
                }
            }
        };
        let mut want = Vec::new();
        push(0..n, &mut want);
        for t in THREADS {
            let got = run_at(t, || gather(n, Path::Segments, push)).unwrap();
            assert_eq!(got, want, "{t} threads");
        }
    }

    #[test]
    fn keep_is_the_filter() {
        let mut s = 2;
        let bits: Vec<bool> = (0..N).map(|_| rng(&mut s).is_multiple_of(3)).collect();
        let want: Vec<u32> = (0..N).filter(|&i| bits[i]).map(|i| i as u32).collect();
        for t in THREADS {
            let got = run_at(t, || keep(N, Path::Marked, |i| bits[i])).unwrap();
            assert_eq!(got, want, "{t} threads");
        }
    }

    #[test]
    fn map_is_the_loop() {
        let want: Vec<f64> = (0..N).map(|i| (i as f64).sqrt()).collect();
        for t in THREADS {
            let got = run_at(t, || map(N, Path::Tables, |i| (i as f64).sqrt())).unwrap();
            assert_eq!(got, want, "{t} threads");
        }
    }

    /// The order the plane had: a stable sort by the box, larger first, then the index; the box
    /// is one of 8 values, so almost every pair ties on it.
    #[test]
    fn ties_come_out_as_the_plain_sort_has_them() {
        let mut s = 3;
        let boxes: Vec<i64> = (0..N).map(|_| (rng(&mut s) % 8) as i64).collect();
        let mut want: Vec<usize> = (0..N).collect();
        want.sort_by_cached_key(|&k| (Reverse(boxes[k]), k));
        for t in THREADS {
            let got = run_at(t, || {
                let mut keyed: Vec<(Reverse<i64>, u32)> =
                    (0..N).map(|k| (Reverse(boxes[k]), k as u32)).collect();
                sort_total(&mut keyed, Path::Sort);
                keyed
                    .into_iter()
                    .map(|(_, k)| k as usize)
                    .collect::<Vec<_>>()
            })
            .unwrap();
            assert_eq!(got, want, "{t} threads");
        }
    }

    #[test]
    fn a_small_input_does_not_fork() {
        let at = min_items(Path::Cost);
        assert!(!big(at - 1, Path::Cost));
        // One thread never forks; two do once there is enough.
        assert!(!run_at(1, || big(at, Path::Cost)).unwrap());
        assert!(run_at(2, || big(at, Path::Cost)).unwrap());
        let mut v = vec![0_u8; at - 1];
        update(&mut v, Path::Cost, |_, x| *x = 1);
        assert!(v.iter().all(|&x| x == 1));
    }
}
