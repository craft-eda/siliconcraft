//! The placement of the changed cells, and the bisection over the kept rounds that the
//! placement is judged by.

use std::collections::BTreeSet;

use craft_api::diag::Diagnostic;
use craft_core::id::InstId;
use craft_kernel::Cx;

use crate::buffering::place_changed::{ChangedPlaced, emit_moves, place_cells, stats};
use craft_core::geom::manhattan;

/// What the placement of the changed cells did.
pub struct Placed {
    /// The first placement.
    pub first: ChangedPlaced,
    /// The last, measured from the places before the first.
    pub last: ChangedPlaced,
}

/// Places the changed cells with no bound on their move: one placement, its moves written, and
/// the figures of it.
pub fn place_changed(
    cx: &mut Cx<'_>,
    changed: &BTreeSet<InstId>,
    commits: &mut u32,
) -> Result<Placed, Diagnostic> {
    let pl = place_cells(cx, changed, true, "repair_hold legalize_changed")?;
    *commits += u32::from(pl.did);
    emit_moves(cx, &pl.cells, pl.dbu_per_um);
    let dists: Vec<i64> = pl.cells.iter().map(|c| manhattan(c.from, c.to)).collect();
    let now = stats(&dists, pl.neighbours.len() as u64, pl.hpwl_dbu);
    cx.env.events.metric(None, "place.hpwl.dbu", pl.hpwl_dbu);
    Ok(Placed {
        first: now.clone(),
        last: now,
    })
}

/// The result of [`bisect_prefix`].
#[derive(Debug, PartialEq, Eq)]
pub struct Prefix {
    /// The largest prefix of the kept rounds that was judged without harm; 0 when none was.
    pub kept: usize,
    /// The judgements made (each one is a placement of the changed cells).
    pub tried: u64,
    /// Whether the last judgement was of `kept` (the state is that of `kept`; with `kept` 0 there
    /// is nothing to judge).
    pub settled: bool,
}

/// The largest prefix of `k` kept rounds whose placement does no harm, by bisection on the
/// prefix length. The prefix `k` is known to do harm and the empty prefix does none. `ok(n)`
/// puts the first `n` rounds in the design, places the changed cells and says whether that did
/// no harm; the first `n` is half of the rounds (the newer half is taken back), and the search
/// halves the part that is left, the part below the last prefix that did harm or the part above
/// the last that did none, so a call with a larger prefix than the one before puts back what
/// lies between. It makes at most `ceil(log2 k)` judgements and one more when the
/// last one was of a prefix that did harm, and it assumes that a prefix that does harm is not
/// followed by one that does none (what the figures of a command can only make likely).
pub fn bisect_prefix<E>(
    k: usize,
    mut ok: impl FnMut(usize) -> Result<bool, E>,
) -> Result<Prefix, E> {
    let (mut lo, mut hi) = (0_usize, k);
    let mut tried = 0_u64;
    let mut last = None;
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        tried += 1;
        last = Some(mid);
        if ok(mid)? {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let mut settled = true;
    if lo > 0 && last != Some(lo) {
        tried += 1;
        settled = ok(lo)?;
    }
    Ok(Prefix {
        kept: lo,
        tried,
        settled,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    /// The prefixes `bisect_prefix` judges for `k` rounds when the largest prefix with no harm is
    /// `good`, and its result.
    fn search(k: usize, good: usize) -> (Vec<usize>, Prefix) {
        let mut calls = Vec::new();
        let r = bisect_prefix::<()>(k, |n| {
            calls.push(n);
            Ok(n <= good)
        })
        .unwrap();
        (calls, r)
    }

    #[test]
    fn the_bisection_finds_the_largest_prefix_without_harm() {
        for k in 1..=40_usize {
            let bound = u64::from((k - 1).bit_width()) + 1;
            for good in 0..k {
                let (calls, r) = search(k, good);
                assert_eq!(r.kept, good, "k {k} good {good}: {calls:?}");
                assert!(r.settled);
                assert_eq!(r.tried, calls.len() as u64);
                assert!(r.tried <= bound, "k {k} good {good}: {calls:?}");
                // The state ends on the prefix that stays: the last judgement is of it.
                if good > 0 {
                    assert_eq!(*calls.last().unwrap(), good, "k {k} good {good}: {calls:?}");
                }
                // No prefix is judged twice in a row and none beyond the known bad one.
                assert!(calls.iter().all(|&n| n >= 1 && n < k), "{calls:?}");
            }
        }
    }

    #[test]
    fn the_newest_half_goes_first_and_the_halves_between_come_back() {
        // Eight rounds, the first five are fine: 4 is judged first (the newest half is taken back),
        // fine, then 6 (four rounds are put back and two taken) is not, then 5 is.
        let (calls, r) = search(8, 5);
        assert_eq!(calls, vec![4, 6, 5]);
        assert_eq!((r.kept, r.tried), (5, 3));
        // Three rounds, the last one does the harm: 1 is judged first, then 2.
        let (calls, r) = search(3, 2);
        assert_eq!(calls, vec![1, 2]);
        assert_eq!((r.kept, r.tried), (2, 2));
        // No prefix survives: the last judgement is of the one round, and nothing is replayed.
        let (calls, r) = search(5, 0);
        assert_eq!(calls, vec![2, 1]);
        assert_eq!((r.kept, r.tried), (0, 2));
        // One kept round that does harm is not judged again.
        let (calls, r) = search(1, 0);
        assert_eq!(calls, Vec::<usize>::new());
        assert_eq!((r.kept, r.tried), (0, 0));
    }
}
