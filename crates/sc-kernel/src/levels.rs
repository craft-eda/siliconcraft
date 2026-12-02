//! Levels of a directed graph by counting in-degrees, a wave at a time in parallel (A. B. Kahn,
//! "Topological sorting of large networks", CACM 5(11):558-562, 1962,
//! doi 10.1145/368996.369025).
//!
//! Wave 0 is the vertices without an arc in; wave `l + 1` is the vertices whose last arc in
//! comes from wave `l`, so the level of a vertex (its wave) is the length of the longest path
//! that ends at it. Inside a wave every vertex lowers the in-degree of its successors with an
//! atomic decrement; the one decrement that reaches 0 sets the level and puts the successor in
//! the next wave. Which task does that depends on the timing, and so does the order inside a
//! wave, but the set of a wave does not, so every level and every wave size is the same at any
//! thread count.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use rayon::prelude::*;
use sc_api::diag::Diagnostic;
use sc_db::Csr;

use crate::reduce::GRAIN;
use crate::rows::{compact, cost_ranges, map_range, row_offsets};

/// A wave of fewer vertices runs on the calling thread: a data constant, the cost of the tasks
/// is above the cost of the wave. Exported so that a pass that cuts its own waves (the strash of
/// the Bit IR body) uses the same threshold, tuned in one place.
pub const INLINE_WAVE: usize = 1024;

/// The result of [`levels`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Levels {
    /// The level of each vertex, `u32::MAX` for a vertex on or behind a cycle.
    pub level: Vec<u32>,
    /// The size of each wave, so a caller can charge a job per wave at a serial point.
    pub waves: Vec<u32>,
}

impl Levels {
    /// The number of vertices that got a level.
    #[must_use]
    pub fn done(&self) -> u64 {
        self.waves.iter().map(|&w| u64::from(w)).sum()
    }
}

/// The levels of the `n` vertices of the graph whose arcs from each vertex are the targets in
/// row `v` of `succ`. `check` runs before each wave (to see a cancel); its error stops the
/// count.
///
/// # Errors
///
/// The error of `check`.
///
/// # Panics
///
/// When `succ` has fewer than `n` rows or names a vertex `>= n`.
pub fn levels(
    n: usize,
    succ: &Csr<u32>,
    check: impl Fn() -> Result<(), Diagnostic>,
) -> Result<Levels, Diagnostic> {
    debug_assert!(
        !crate::pool::is_serial(),
        "`levels` is not one of the blocks a `serial` scope covers"
    );
    let indeg: Vec<AtomicU32> = map_range(n, |_| AtomicU32::new(0));
    succ.items.par_chunks(GRAIN).for_each(|c| {
        for &w in c {
            indeg[w as usize].fetch_add(1, Ordering::Relaxed);
        }
    });
    let level: Vec<AtomicU32> = map_range(n, |v| {
        AtomicU32::new(if indeg[v].load(Ordering::Relaxed) == 0 {
            0
        } else {
            u32::MAX
        })
    });
    let mut now: Vec<u32> = compact(n, |v| indeg[v].load(Ordering::Relaxed) == 0);
    let mut waves = Vec::new();
    let mut l = 0_u32;
    while !now.is_empty() {
        check()?;
        waves.push(u32::try_from(now.len()).unwrap_or(u32::MAX));
        let step = |vs: &[u32]| -> Vec<u32> {
            let mut out = Vec::new();
            for &v in vs {
                for &w in succ.row(v as usize) {
                    if indeg[w as usize].fetch_sub(1, Ordering::Relaxed) == 1 {
                        level[w as usize].store(l + 1, Ordering::Relaxed);
                        out.push(w);
                    }
                }
            }
            out
        };
        now = if now.len() < INLINE_WAVE {
            step(&now)
        } else {
            // The cut follows the arcs of the wave, so a high-fanout driver is a task alone.
            let offsets = row_offsets(now.len(), |i| {
                u32::try_from(succ.row(now[i] as usize).len()).unwrap_or(u32::MAX)
            })
            .unwrap_or_default();
            let parts: Vec<Vec<u32>> = cost_ranges(&offsets)
                .into_par_iter()
                .map(|r| step(&now[r]))
                .collect();
            parts
                .par_iter()
                .flat_map_iter(|p| p.iter().copied())
                .collect()
        };
        l += 1;
    }
    Ok(Levels {
        level: level.into_par_iter().map(AtomicU32::into_inner).collect(),
        waves,
    })
}

/// The vertices reached from `seeds` (distinct), as words of 64 bits: a frontier at a time in
/// parallel, a task per block of the frontier, and an atomic claim of each bit puts a vertex in
/// the next frontier once. The set does not depend on the order of the claims. `next(v, visit)`
/// gives the vertices one step from `v`.
///
/// # Panics
///
/// When a vertex is `>= n`.
#[must_use]
pub fn reach(
    n: usize,
    seeds: Vec<u32>,
    next: impl Fn(u32, &mut dyn FnMut(u32)) + Sync,
) -> Vec<u64> {
    debug_assert!(
        !crate::pool::is_serial(),
        "`reach` is not one of the blocks a `serial` scope covers"
    );
    let words: Vec<AtomicU64> = map_range(n.div_ceil(64), |_| AtomicU64::new(0));
    let claim = |v: u32| {
        let bit = 1_u64 << (v % 64);
        words[v as usize / 64].fetch_or(bit, Ordering::Relaxed) & bit == 0
    };
    let mut now = seeds;
    now.par_chunks(GRAIN).for_each(|c| {
        for &v in c {
            claim(v);
        }
    });
    while !now.is_empty() {
        let step = |vs: &[u32]| -> Vec<u32> {
            let mut out = Vec::new();
            for &v in vs {
                next(v, &mut |w| {
                    if claim(w) {
                        out.push(w);
                    }
                });
            }
            out
        };
        now = if now.len() < INLINE_WAVE {
            step(&now)
        } else {
            let parts: Vec<Vec<u32>> = now.par_chunks(INLINE_WAVE).map(step).collect();
            parts
                .par_iter()
                .flat_map_iter(|p| p.iter().copied())
                .collect()
        };
    }
    words.into_par_iter().map(AtomicU64::into_inner).collect()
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
    use crate::testing::splitmix64;

    fn serial(n: usize, succ: &Csr<u32>) -> (Vec<u32>, Vec<u32>) {
        let mut indeg = vec![0_u32; n];
        for &w in &succ.items {
            indeg[w as usize] += 1;
        }
        let mut level = vec![u32::MAX; n];
        let mut now: Vec<u32> = (0..n as u32).filter(|&v| indeg[v as usize] == 0).collect();
        let mut waves = Vec::new();
        let mut l = 0;
        while !now.is_empty() {
            waves.push(now.len() as u32);
            let mut next = Vec::new();
            for &v in &now {
                level[v as usize] = l;
                for &w in succ.row(v as usize) {
                    indeg[w as usize] -= 1;
                    if indeg[w as usize] == 0 {
                        next.push(w);
                    }
                }
            }
            now = next;
            l += 1;
        }
        (level, waves)
    }

    #[test]
    fn levels_equal_a_serial_count_at_any_thread_count() {
        // A random DAG of wide and narrow layers, with a cycle behind vertex 5 and a driver
        // of a high fanout.
        let n = 60_000;
        let mut s = 3_u64;
        let mut pairs: Vec<(u32, u32)> = Vec::new();
        for v in 1..n as u32 {
            for _ in 0..(splitmix64(&mut s) % 4) {
                let u = (splitmix64(&mut s) % u64::from(v)) as u32;
                pairs.push((u, v));
            }
        }
        pairs.extend((30_000..50_000).map(|v| (20_000, v)));
        pairs.push((7, 5));
        pairs.push((5, 7));
        pairs.sort_unstable();
        let succ = crate::csr_from_pairs(n, &pairs).unwrap();
        let (want, waves) = serial(n, &succ);
        assert!(want.contains(&u32::MAX));
        let got = determinism_check(|| levels(n, &succ, || Ok(())).unwrap());
        assert_eq!(got.level, want);
        assert_eq!(got.waves, waves);
        assert_eq!(
            got.done(),
            want.iter().filter(|&&l| l != u32::MAX).count() as u64
        );
    }

    #[test]
    fn reach_equals_a_serial_search() {
        let n = 50_000_u32;
        let mut s = 11_u64;
        let succ: Vec<Vec<u32>> = (0..n)
            .map(|_| {
                (0..splitmix64(&mut s) % 3)
                    .map(|_| (splitmix64(&mut s) % u64::from(n)) as u32)
                    .collect()
            })
            .collect();
        let seeds: Vec<u32> = (0..2_000).map(|i| i * 20).collect();
        let mut want = vec![false; n as usize];
        let mut todo = seeds.clone();
        for &v in &seeds {
            want[v as usize] = true;
        }
        while let Some(v) = todo.pop() {
            for &w in &succ[v as usize] {
                if !want[w as usize] {
                    want[w as usize] = true;
                    todo.push(w);
                }
            }
        }
        let got = determinism_check(|| {
            reach(n as usize, seeds.clone(), |v, visit| {
                succ[v as usize].iter().for_each(|&w| visit(w));
            })
        });
        for v in 0..n as usize {
            assert_eq!(got[v / 64] >> (v % 64) & 1 == 1, want[v], "vertex {v}");
        }
        assert!(want.iter().any(|&b| !b), "the search stops somewhere");
    }

    #[test]
    fn a_check_error_stops_the_count() {
        let succ = crate::csr_from_pairs(2, &[(0_u32, 1_u32)]).unwrap();
        let e = levels(2, &succ, || {
            Err(Diagnostic::new(crate::codes::INVALID, "stop"))
        })
        .unwrap_err();
        assert_eq!(e.message, "stop");
    }
}
