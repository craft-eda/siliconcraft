//! Sequence pair packing (Murata, Fujiyoshi, Nakatake and Kajitani, TCAD 1996).
//!
//! A sequence pair `(pos, neg)` is two orders of the blocks. Block `a` is left of `b` when
//! `a` comes before `b` in both, and below `b` when `a` comes after `b` in `pos` and before it
//! in `neg` [@murata-seqpair, p. 1520]. The packing places each block at the longest path from
//! the source of the horizontal and the vertical constraint graph, which is the best packing
//! under the constraint the pair implies [@murata-seqpair, p. 1521]. The evaluation here is the
//! quadratic one: each block looks at every block placed before it in one sequence.

/// The lower-left corners of the packing of `pos` and `neg` (both permutations of
/// `0..w.len()`) with block widths `w` and heights `h`, and the span `(width, height)`.
///
/// `at` is overwritten; `rank` is scratch of length `w.len()`. Cost `O(n^2)`.
pub fn pack(
    pos: &[u32],
    neg: &[u32],
    w: &[i64],
    h: &[i64],
    rank: &mut [u32],
    at: &mut [[i64; 2]],
) -> (i64, i64) {
    for (i, &b) in pos.iter().enumerate() {
        rank[b as usize] = u32::try_from(i).unwrap_or(u32::MAX);
    }
    // x: blocks in `neg` order; `a` before `b` in neg and in pos is left of `b`.
    let mut width = 0;
    for (j, &b) in neg.iter().enumerate() {
        let rb = rank[b as usize];
        let mut x = 0;
        for &a in &neg[..j] {
            if rank[a as usize] < rb {
                x = x.max(at[a as usize][0] + w[a as usize]);
            }
        }
        at[b as usize][0] = x;
        width = width.max(x + w[b as usize]);
    }
    // y: blocks in `neg` order; `a` before `b` in neg and after it in pos is below `b`.
    let mut height = 0;
    for (j, &b) in neg.iter().enumerate() {
        let rb = rank[b as usize];
        let mut y = 0;
        for &a in &neg[..j] {
            if rank[a as usize] > rb {
                y = y.max(at[a as usize][1] + h[a as usize]);
            }
        }
        at[b as usize][1] = y;
        height = height.max(y + h[b as usize]);
    }
    (width, height)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(pos: &[u32], neg: &[u32], w: &[i64], h: &[i64]) -> (Vec<[i64; 2]>, (i64, i64)) {
        let mut rank = vec![0; w.len()];
        let mut at = vec![[0; 2]; w.len()];
        let span = pack(pos, neg, w, h, &mut rank, &mut at);
        (at, span)
    }

    /// The two relations of a pair of blocks: before in both is left of, after in `pos` and
    /// before in `neg` is below.
    #[test]
    fn relations_follow_the_two_sequences() {
        // a=0 b=1: a before b in both: a left of b.
        let (at, span) = run(&[0, 1], &[0, 1], &[3, 2], &[1, 4]);
        assert_eq!(at, vec![[0, 0], [3, 0]]);
        assert_eq!(span, (5, 4));
        // a after b in pos, before b in neg: a below b.
        let (at, span) = run(&[1, 0], &[0, 1], &[3, 2], &[1, 4]);
        assert_eq!(at, vec![[0, 0], [0, 1]]);
        assert_eq!(span, (3, 5));
    }

    #[test]
    fn six_blocks_never_overlap() {
        let pos = [4, 2, 0, 3, 5, 1];
        let neg = [5, 2, 1, 4, 0, 3];
        let w = [3, 2, 4, 1, 2, 5];
        let h = [2, 3, 1, 4, 2, 2];
        let (at, (sw, sh)) = run(&pos, &neg, &w, &h);
        for a in 0..6 {
            assert!(at[a][0] + w[a] <= sw && at[a][1] + h[a] <= sh);
            for b in a + 1..6 {
                let apart = at[a][0] + w[a] <= at[b][0]
                    || at[b][0] + w[b] <= at[a][0]
                    || at[a][1] + h[a] <= at[b][1]
                    || at[b][1] + h[b] <= at[a][1];
                assert!(apart, "{a} and {b} overlap: {at:?}");
            }
        }
    }
}
