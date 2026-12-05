//! The placement of the changed cells with a bound on their move, and the bisection over the
//! kept rounds that the placement is judged by.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_core::id::{InstId, LibCellId};
use sc_db::{InstOrigin, MasterRef, PlaceStatus, Snapshot};
use sc_kernel::Cx;

use crate::HierState;
use crate::buffering::place_changed::{
    ChangedPlaced, emit_moves, place_cells, require_legal, stats,
};
use crate::codes::RESIZES_REVERTED;
use crate::engine::{ApplyCx, Edit, apply};
use crate::pass_placer::{Moved, manhattan};
use crate::{HierDelta, Names, ResizePlan};

/// The resizes `plans` in one transaction after the independent check: the take-back of a
/// resize that a placement moved too far.
fn revert_edit(
    cx: &mut Cx<'_>,
    hs: &mut HierState,
    snap: &Snapshot,
    plans: &[ResizePlan],
    round: u32,
) -> Result<(), Diagnostic> {
    let design = &snap.design;
    let Some(libs) = design.libs.as_deref() else {
        return Err(Diagnostic::new(
            sc_timing::codes::NO_LIBRARY,
            "the design has no library set",
        ));
    };
    let hier = hs.get(snap.epoch, design, libs)?;
    let work = hier.index().work();
    hs.record(&mut cx.env, "opt.repair_timing", round, work);
    let marks = hs.known_marks();
    let mut acx = ApplyCx {
        libs,
        names: Names::none(),
        guard: crate::Guard::new(design, &marks),
        marks: &marks,
        hier: &hier,
        origin: InstOrigin::Repair,
        place: false,
        check: sc_synth::self_check_on(&cx.env.knobs)?,
        remove_guard: &crate::remove::Guard::default(),
    };
    let edits: Vec<Edit> = plans.iter().map(|r| Edit::Resize(*r)).collect();
    let mut txn = cx.db.begin();
    if let Err(e) = apply(&mut txn, &mut acx, &edits) {
        drop(txn);
        return Err(e);
    }
    drop(acx);
    let delta = HierDelta::of(design, txn.design(), txn.ops());
    let change = txn.commit("opt.repair_timing");
    hs.commit = Some((snap.epoch, change.epoch, delta));
    hs.keep(hier, snap.epoch);
    Ok(())
}

/// What the bounded placement of the changed cells did.
pub struct Bounded {
    /// The first placement.
    pub first: ChangedPlaced,
    /// The last, measured from the places before the first.
    pub last: ChangedPlaced,
}

/// The most passes that take cells back.
const REVERT_PASSES: u32 = 3;

/// Places the changed cells and takes back the resize of each cell that moved farther than
/// `bound_um`: it gets its original cell at its original place, and the rest is placed again with
/// the cells taken back as obstacles. A placement that moved neighbours is undone as a whole
/// with the take-back (a neighbour may stand on the place of a cell taken back), so the next one
/// starts from the state before it; the whole placement is checked after the last one
/// (`OPT0057`). At most [`REVERT_PASSES`] passes take cells back; the
/// last placement keeps what is still farther than the bound.
#[allow(
    clippy::too_many_lines,
    reason = "the passes of the bounded placement in order"
)]
pub fn place_bounded(
    cx: &mut Cx<'_>,
    hs: &mut HierState,
    changed: &BTreeSet<InstId>,
    origin: &BTreeMap<InstId, LibCellId>,
    bound_um: f64,
    round: u32,
    commits: &mut u32,
) -> Result<Bounded, Diagnostic> {
    let mut active = changed.clone();
    let mut start: BTreeMap<InstId, (sc_core::geom::Point, sc_core::geom::Orient)> =
        BTreeMap::new();
    let mut first = None;
    let mut reverted_from: Vec<InstId> = Vec::new();
    let mut largest_before = 0_i64;
    let mut pass = 0_u32;
    let mut neighbours = 0_u64;
    loop {
        let pl = place_cells(
            cx,
            &active,
            pass == 0,
            "opt.repair_timing legalize_changed",
        )?;
        neighbours += pl.neighbours.len() as u64;
        *commits += u32::from(pl.did);
        if pass == 0 {
            for c in &pl.cells {
                start.insert(c.inst, (c.from, c.from_orient));
            }
            emit_moves(cx, &pl.cells, pl.dbu_per_um);
        }
        let dist = |c: &Moved| manhattan(start[&c.inst].0, c.to);
        // The cells taken back count with 0: they stand on their start.
        let mut dists: Vec<i64> = pl.cells.iter().map(dist).collect();
        dists.extend(std::iter::repeat_n(0, reverted_from.len()));
        let now = stats(&dists, neighbours, pl.hpwl_dbu);
        if pass == 0 {
            largest_before = now.max_move_dbu;
            first = Some(now.clone());
        }
        #[allow(clippy::cast_possible_truncation, reason = "a bound in database units")]
        let bound = (bound_um * f64::from(pl.dbu_per_um)).round() as i64;
        // A bound of 0 is off.
        let far: Vec<InstId> = pl
            .cells
            .iter()
            .filter(|c| bound_um > 0.0 && dist(c) > bound)
            .map(|c| c.inst)
            .collect();
        if far.is_empty() || pass >= REVERT_PASSES {
            if !reverted_from.is_empty() {
                require_legal(cx)?;
                #[allow(clippy::cast_precision_loss, reason = "a distance for a message")]
                let um = |d: i64| d as f64 / f64::from(pl.dbu_per_um.max(1));
                cx.env.emit(Diagnostic::new(
                    RESIZES_REVERTED,
                    format!(
                        "{} of {} resized cells moved farther than {bound_um} um and got their \
                         original cell back at their original place after {pass} placements of the rest: the \
                         largest move went from {:.1} um to {:.1} um",
                        reverted_from.len(),
                        changed.len(),
                        um(largest_before),
                        um(now.max_move_dbu)
                    ),
                ));
            }
            let first = first.unwrap_or_else(|| now.clone());
            cx.env.events.metric(None, "place.hpwl.dbu", pl.hpwl_dbu);
            return Ok(Bounded { first, last: now });
        }
        // Take the far cells back: the original cell and the original place.
        let snap = cx.db.snapshot();
        let mut plans = Vec::new();
        for &inst in &far {
            let MasterRef::LibCell(cur) = *snap.design.insts.master.get(inst.raw()) else {
                continue;
            };
            let from = origin[&inst];
            if cur != from {
                plans.push(ResizePlan {
                    inst,
                    from: cur,
                    to: from,
                });
            }
            reverted_from.push(inst);
        }
        if !plans.is_empty() {
            revert_edit(cx, hs, &snap, &plans, round)?;
            *commits += 1;
        }
        let mut t = cx.db.begin();
        // A window placement that moved neighbours is undone as a whole: a neighbour may stand
        // on the place of a cell taken back. The placement of the rest then starts from the
        // state before this placement.
        let mut back: Vec<(InstId, sc_core::geom::Point, sc_core::geom::Orient)> = Vec::new();
        if !pl.neighbours.is_empty() {
            back.extend(
                pl.neighbours
                    .iter()
                    .map(|c| (c.inst, c.from, c.from_orient)),
            );
            back.extend(pl.cells.iter().map(|c| (c.inst, c.from, c.from_orient)));
        }
        back.extend(far.iter().map(|i| (*i, start[i].0, start[i].1)));
        for (inst, at, orient) in back {
            if let Err(e) = t.place(inst, at, orient, PlaceStatus::Placed) {
                drop(t);
                return Err(Diagnostic::from(e));
            }
        }
        for inst in &far {
            active.remove(inst);
        }
        let _ = t.commit("opt.repair_timing take back resizes");
        *commits += 1;
        pass += 1;
        if active.is_empty() {
            // Nothing is left to place.
            require_legal(cx)?;
            let dists = vec![0_i64; reverted_from.len()];
            let now = stats(&dists, neighbours, pl.hpwl_dbu);
            cx.env.emit(Diagnostic::new(
                RESIZES_REVERTED,
                format!(
                    "all {} resized cells moved farther than {bound_um} um and got their original \
                     cell back at their original place",
                    reverted_from.len()
                ),
            ));
            cx.env.events.metric(None, "place.hpwl.dbu", pl.hpwl_dbu);
            return Ok(Bounded {
                first: first.unwrap_or_else(|| now.clone()),
                last: now,
            });
        }
    }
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
pub fn bisect_prefix<E>(k: usize, mut ok: impl FnMut(usize) -> Result<bool, E>) -> Result<Prefix, E> {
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
