//! Chunked parallel writes.

use rayon::prelude::*;

/// Calls `f(start_index, chunk)` for every chunk of `grain` elements of `out` in parallel.
/// A `grain` of 0 is treated as 1.
///
/// Each element belongs to exactly one chunk, so there is one writer per element and the
/// result does not depend on the thread count when `f` writes only its own chunk. The cut
/// depends on `grain`, never on the number of threads.
///
/// `f` must be grain-invariant: the value of each element depends only on its own index and
/// on shared inputs, never on the chunk it falls in. A reduction across elements does not
/// belong here; use `tree_reduce` with its fixed `GRAIN`, never a tunable grain.
pub fn for_chunks_mut<T: Send>(out: &mut [T], grain: usize, f: impl Fn(usize, &mut [T]) + Sync) {
    let grain = grain.max(1);
    if crate::pool::is_serial() {
        for (i, chunk) in out.chunks_mut(grain).enumerate() {
            f(i * grain, chunk);
        }
        return;
    }
    out.par_chunks_mut(grain)
        .enumerate()
        .for_each(|(i, chunk)| f(i * grain, chunk));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::determinism_check;

    #[test]
    fn for_chunks_mut_writes_each_index_once() {
        let out = determinism_check(|| {
            let mut out = vec![0_usize; 10_000];
            for_chunks_mut(&mut out, 7, |start, chunk| {
                for (k, v) in chunk.iter_mut().enumerate() {
                    *v += (start + k) * 3;
                }
            });
            out
        });
        for (i, v) in out.iter().enumerate() {
            assert_eq!(*v, i * 3, "index {i}");
        }
    }

    #[test]
    fn for_chunks_mut_result_is_grain_invariant() {
        let fill = |grain: usize| {
            let mut out = vec![0_u64; 10_000];
            for_chunks_mut(&mut out, grain, |start, chunk| {
                for (k, v) in chunk.iter_mut().enumerate() {
                    *v = ((start + k) as u64).wrapping_mul(0x9E37_79B9) ^ 5;
                }
            });
            out
        };
        let want = fill(1);
        assert_eq!(want[9_999], 9_999_u64.wrapping_mul(0x9E37_79B9) ^ 5);
        for grain in [7, 1024, 10_000, 20_000] {
            assert!(fill(grain) == want, "grain {grain}");
        }
    }

    #[test]
    fn for_chunks_mut_zero_grain_is_one() {
        let mut out = vec![0_usize; 5];
        for_chunks_mut(&mut out, 0, |start, chunk| {
            assert_eq!(chunk.len(), 1);
            chunk[0] = start + 1;
        });
        assert_eq!(out, [1, 2, 3, 4, 5]);
    }
}
