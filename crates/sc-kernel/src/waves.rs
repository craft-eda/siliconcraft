//! The waves of a levelled graph, run in batches of chunks split by cost.
//!
//! [`levels`](crate::levels()) says which vertices are ready together: wave `l` is the vertices
//! at level `l`, and all their inputs lie in earlier waves. [`Waves`] lists them wave by wave,
//! each in vertex order. [`run_waves`] runs a closure over a wave in chunks of about a chosen
//! cost (the existing [`cost_ranges_by`] cut), a batch of `threads` chunks at a time, and hands
//! the outputs of a batch to one serial `append` in chunk order. The chunks, the batches and the
//! order of the appends are units of scheduling only: the chunks of a wave read the same state,
//! the one the earlier waves and batches left, so a chunk sees every vertex of every earlier
//! wave whichever chunk made it, and the state is the same at any thread count. A wave that fits
//! one chunk runs on the calling thread.
//!
//! Memory: the outputs of one batch are alive together, and a batch is [`BATCH_CHUNKS_PER_THREAD`]
//! times `threads()` chunks, so the scratch peak is that many times the output of one chunk, not
//! the output of the widest wave.

use rayon::prelude::*;

use crate::levels::Levels;
use crate::reduce::GRAIN;
use crate::rows::{compact, cost_ranges_by, map_range, row_offsets, scatter};
use crate::sort::sort_by_key;

use crate::levels::INLINE_WAVE;

/// The chunks of a batch for each thread. The batch ends at a barrier (the serial `append`), so
/// it waits for its slowest chunk; with several chunks for each thread the pool balances a slow
/// chunk against the others by work stealing, as it does for the tasks of `cost_ranges`. The
/// number affects speed and the memory bound only, never a result: the chunks are cut by cost
/// alone and `append` takes them in chunk order whatever the size of the batch. The value is a speed
/// setting: the page `technology-mapping` gives the run that supports it.
pub const BATCH_CHUNKS_PER_THREAD: usize = 4;

/// The vertices of each wave of a [`Levels`], in vertex order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Waves {
    order: Vec<u32>,
    start: Vec<usize>,
}

impl Waves {
    /// The waves of `levels`: the vertices that got a level, wave by wave.
    #[must_use]
    pub fn new(levels: &Levels) -> Waves {
        let level = &levels.level;
        let n = level.len();
        let blocks = n.div_ceil(GRAIN);
        let nw = levels.waves.len();
        let order = if nw.saturating_mul(blocks) <= n.saturating_mul(2) {
            Waves::place_by_counting(levels)
        } else {
            // very many waves: a table of waves for each block would be larger than the vertices
            let mut order = compact(n, |v| level[v] != u32::MAX);
            // A stable sort by level keeps the vertex order inside a wave.
            sort_by_key(&mut order, |&v| level[v as usize]);
            order
        };
        let mut start = Vec::with_capacity(levels.waves.len() + 1);
        let mut at = 0_usize;
        start.push(at);
        for &w in &levels.waves {
            at += w as usize;
            start.push(at);
        }
        debug_assert_eq!(at, order.len());
        Waves { order, start }
    }

    /// The vertices wave by wave, each wave in vertex order, by a stable counting placement: a
    /// count of each wave in each block of [`GRAIN`] vertices, one pass over the blocks and waves
    /// (at most twice the vertices, serial) for the first place of each block in each wave, then
    /// each vertex takes the next place of its wave in its block. Every place has one writer, so
    /// the order is the one of a stable sort by level, whatever the thread count.
    fn place_by_counting(levels: &Levels) -> Vec<u32> {
        let level = &levels.level;
        let n = level.len();
        let blocks = n.div_ceil(GRAIN);
        let nw = levels.waves.len();
        let block = |b: usize| b * GRAIN..((b + 1) * GRAIN).min(n);
        let counts: Vec<Vec<u32>> = map_range(blocks, |b| {
            let mut h = vec![0_u32; nw];
            for v in block(b) {
                if level[v] != u32::MAX {
                    h[level[v] as usize] += 1;
                }
            }
            h
        });
        let mut first = vec![0_u32; blocks * nw];
        let mut next = vec![0_u32; nw];
        let mut at = 0_u32;
        for (w, size) in levels.waves.iter().enumerate() {
            next[w] = at;
            at += size;
        }
        for (b, h) in counts.iter().enumerate() {
            for w in 0..nw {
                first[b * nw + w] = next[w];
                next[w] += h[w];
            }
        }
        let places: Vec<Vec<u32>> = map_range(blocks, |b| {
            let mut cur = first[b * nw..(b + 1) * nw].to_vec();
            block(b)
                .map(|v| {
                    if level[v] == u32::MAX {
                        u32::MAX
                    } else {
                        let p = cur[level[v] as usize];
                        cur[level[v] as usize] += 1;
                        p
                    }
                })
                .collect()
        });
        scatter(at as usize, 0, n, |v| {
            let p = places[v / GRAIN][v % GRAIN];
            (p != u32::MAX).then(|| (p, u32::try_from(v).unwrap_or(u32::MAX)))
        })
    }

    /// The number of waves.
    #[must_use]
    pub fn len(&self) -> usize {
        self.start.len() - 1
    }

    /// Whether there is no wave.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The vertices of all waves: wave by wave, ascending inside a wave.
    #[must_use]
    pub fn all(&self) -> &[u32] {
        &self.order
    }

    /// The vertices of wave `w`, ascending.
    #[must_use]
    pub fn wave(&self, w: usize) -> &[u32] {
        &self.order[self.start[w]..self.start[w + 1]]
    }
}

/// What [`run_waves`] did, for a test or a report.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WaveStats {
    /// The waves.
    pub waves: u64,
    /// The waves cut into more than one chunk.
    pub split_waves: u64,
    /// The chunks over all waves.
    pub chunks: u64,
    /// The most chunks of one wave.
    pub widest: u64,
}

/// Runs the waves in order.
///
/// A wave is cut by `cost(state, v)` into chunks of about `chunk_cost` (every vertex also
/// costs one unit); `make(state, chunk)` makes the output of a chunk from the state alone, and
/// `append(state, chunk, output)` takes the outputs of a batch one after the other in chunk
/// order, so the state grows in vertex order within a wave. The cost of a vertex is read when
/// its wave starts, so it may depend on the output of earlier waves.
///
/// What is serial: the cost prefix of a wave under `INLINE_WAVE` (1024) vertices, the cut of the
/// chunks (a binary search per chunk) and `append`. The caller names its `append` cost.
///
/// Memory: a batch is [`BATCH_CHUNKS_PER_THREAD`] times `threads()` chunks, so at most that many
/// chunk outputs are alive at once.
///
/// # Panics
///
/// In a debug build, inside a `serial` scope: the levels that make the waves are not covered by
/// it either.
pub fn run_waves<S: Sync, T: Send>(
    waves: &Waves,
    state: &mut S,
    chunk_cost: u64,
    cost: impl Fn(&S, u32) -> u32 + Sync,
    make: impl Fn(&S, &[u32]) -> T + Sync,
    mut append: impl FnMut(&mut S, &[u32], T),
) -> WaveStats {
    let mut tally = WaveStats::default();
    debug_assert!(
        !crate::pool::is_serial(),
        "`run_waves` is not one of the blocks a `serial` scope covers"
    );
    let batch = crate::pool::threads() * BATCH_CHUNKS_PER_THREAD;
    for w in 0..waves.len() {
        let nodes = waves.wave(w);
        tally.waves += 1;
        let ranges = {
            let s: &S = state;
            let prefix = if nodes.len() < INLINE_WAVE {
                let mut p = Vec::with_capacity(nodes.len() + 1);
                let mut sum = 0_u32;
                p.push(0);
                for &v in nodes {
                    sum = sum.saturating_add(cost(s, v));
                    p.push(sum);
                }
                Some(p)
            } else {
                row_offsets(nodes.len(), |i| cost(s, nodes[i]))
            };
            // A cost that overflows the offsets is cut by count.
            let prefix = prefix.unwrap_or_else(|| vec![0; nodes.len() + 1]);
            cost_ranges_by(&prefix, chunk_cost)
        };
        tally.chunks += ranges.len() as u64;
        tally.widest = tally.widest.max(ranges.len() as u64);
        if ranges.len() <= 1 {
            let out = make(state, nodes);
            append(state, nodes, out);
            continue;
        }
        tally.split_waves += 1;
        for group in ranges.chunks(batch) {
            let s: &S = state;
            let outs: Vec<T> = group
                .par_iter()
                .map(|r| make(s, &nodes[r.clone()]))
                .collect();
            for (r, out) in group.iter().zip(outs) {
                append(state, &nodes[r.clone()], out);
            }
        }
    }
    tally
}

#[cfg(test)]
#[allow(clippy::cast_possible_truncation, reason = "test data stays small")]
mod tests {
    use super::*;
    use crate::determinism_check;
    use crate::levels::levels;
    use crate::testing::splitmix64;

    /// The counting placement lists the vertices as a stable sort by level does, for levels with
    /// holes (`u32::MAX`), at any thread count, and the table of waves is not made when there are
    /// more waves than half the vertices.
    #[test]
    fn the_counting_placement_is_the_stable_sort_by_level() {
        for (n, nw) in [
            (40_000_usize, 37_usize),
            (9_000, 5),
            (4_096, 1),
            (100, 60),
            (10_000, 7_000),
        ] {
            let mut s = n as u64;
            let level: Vec<u32> = (0..n)
                .map(|_| {
                    let r = splitmix64(&mut s);
                    if r.is_multiple_of(11) {
                        u32::MAX
                    } else {
                        (r >> 8) as u32 % nw as u32
                    }
                })
                .collect();
            let mut waves = vec![0_u32; nw];
            for &l in level.iter().filter(|&&l| l != u32::MAX) {
                waves[l as usize] += 1;
            }
            let lv = Levels { level, waves };
            let mut want: Vec<u32> = (0..n as u32)
                .filter(|&v| lv.level[v as usize] != u32::MAX)
                .collect();
            want.sort_by_key(|&v| lv.level[v as usize]);
            let got = determinism_check(|| Waves::place_by_counting(&lv));
            assert_eq!(got, want, "n={n} waves={nw}");
            assert_eq!(Waves::new(&lv).all(), want.as_slice(), "n={n} waves={nw}");
        }
    }

    /// A DAG whose arcs go forward by at most 40 vertices, and its predecessor lists.
    fn dag(n: usize, seed: u64) -> (sc_db::Csr<u32>, Vec<Vec<u32>>) {
        let mut s = seed;
        let mut pairs: Vec<(u32, u32)> = Vec::new();
        let mut pred = vec![Vec::new(); n];
        for v in 1..n as u32 {
            for _ in 0..(splitmix64(&mut s) % 3) {
                let back = 1 + splitmix64(&mut s) % 40;
                let u = u64::from(v).saturating_sub(back) as u32;
                pairs.push((u, v));
                pred[v as usize].push(u);
            }
        }
        pairs.sort_unstable();
        (crate::csr_from_pairs(n, &pairs).unwrap(), pred)
    }

    #[test]
    fn a_wave_is_the_vertices_of_one_level_in_vertex_order() {
        let n = 5_000;
        let (succ, _) = dag(n, 5);
        let lv = levels(n, &succ, || Ok(())).unwrap();
        let w = Waves::new(&lv);
        assert_eq!(w.len(), lv.waves.len());
        let mut seen = 0;
        for l in 0..w.len() {
            let vs = w.wave(l);
            assert_eq!(vs.len(), lv.waves[l] as usize);
            assert!(vs.windows(2).all(|p| p[0] < p[1]));
            assert!(vs.iter().all(|&v| lv.level[v as usize] == l as u32));
            seen += vs.len();
        }
        assert_eq!(seen, n);
    }

    /// The state is the vertices appended so far; a chunk reads it for every predecessor.
    fn run(
        n: usize,
        succ: &sc_db::Csr<u32>,
        pred: &[Vec<u32>],
        chunk_cost: u64,
    ) -> (Vec<u32>, WaveStats) {
        let lv = levels(n, succ, || Ok(())).unwrap();
        let w = Waves::new(&lv);
        let mut done: Vec<u32> = Vec::new();
        let stats = {
            run_waves(
                &w,
                &mut done,
                chunk_cost,
                |_, v| v % 7,
                |seen, chunk| {
                    // Every predecessor is in the state, whichever chunk of an earlier wave
                    // or batch made it.
                    for &v in chunk {
                        for p in &pred[v as usize] {
                            assert!(seen.contains(p), "{p} is not yet in the state of {v}");
                        }
                    }
                    chunk.to_vec()
                },
                |state, chunk, out| {
                    assert_eq!(chunk, &out[..]);
                    state.extend(out);
                },
            )
        };
        (done, stats)
    }

    #[test]
    fn the_output_is_every_vertex_wave_by_wave_at_any_thread_count() {
        let n = 3_000;
        let (succ, pred) = dag(n, 9);
        let lv = levels(n, &succ, || Ok(())).unwrap();
        let w = Waves::new(&lv);
        let want: Vec<u32> = (0..w.len()).flat_map(|l| w.wave(l).to_vec()).collect();
        let (got, _) = determinism_check(|| run(n, &succ, &pred, 40));
        assert_eq!(got, want);
    }

    #[test]
    fn a_small_chunk_cost_splits_a_wave_and_a_small_wave_runs_whole() {
        let n = 3_000;
        let (succ, pred) = dag(n, 9);
        let (_, split) = run(n, &succ, &pred, 40);
        assert!(split.split_waves > 0, "{split:?}");
        assert!(split.widest > 1, "{split:?}");
        assert!(split.chunks > split.waves, "{split:?}");
        let (_, whole) = run(n, &succ, &pred, u64::MAX / 4);
        assert_eq!(whole.split_waves, 0, "{whole:?}");
        assert_eq!(whole.chunks, whole.waves, "{whole:?}");
    }
}
