//! Independent-set matching.
//!
//! The matching of cells to places from the cell matching of `NTUplace3` (T.-C. Chen, Z.-W.
//! Jiang, T.-C. Hsu, H.-C. Chen, Y.-W. Chang, "`NTUPlace3`: An Analytical Placer for Large-Scale
//! Mixed-Size Designs With Preplaced Blocks and Density Constraints", IEEE TCAD 27(7), 2008,
//! section III-C, p. 1235) and the independent-set matching of `ABCDPlace` (Lin et al., IEEE TCAD
//! 2020, section III-A, pp. 3 to 4; page numbers of the author copy), which cite the
//! sequential algorithm of `NTUplace3`.
//!
//! - A set holds cells of one size that share no net (`NTUplace3`, p. 1235: "no common net
//!   between any pair of the selected cells"; `ABCDPlace` Algorithm 1 line 2, p. 3: "independent
//!   cells with the same sizes", `|I| <= L`, with `L` "usually limited to around 100",
//!   p. 3). The cost of a cell at a place then does not depend on where the other cells of
//!   the set go (`ABCDPlace` p. 3), so the costs are exact.
//! - The cost matrix holds the exact change of the wirelength of a cell moved alone to each
//!   place of the set, and the assignment of cells to places that gains most is a linear
//!   assignment problem (`ABCDPlace` Eq. 5, p. 4). It is solved by the Hungarian method
//!   (H. W. Kuhn, "The Hungarian method for the assignment problem", 1955; J. Munkres,
//!   "Algorithms for the assignment and transportation problems", 1957) from the crate
//!   `pathfinding` (`kuhn_munkres`, which maximises, so the matrix holds gains, the negated
//!   costs).
//! - The sets come from the cells near a seed: `ABCDPlace` partitions a maximal independent set
//!   into sets of cells of the same size that are physically close, on a CPU by distributing
//!   the cells into bins and walking outwards from a cell (p. 4). Here a set takes the cells
//!   of the seed's bin and the eight bins around it (`place.dp.ism_window`), nearest first.
//!
//! Where this differs from the papers:
//!
//! - `NTUplace3` selects some of the cells at random from the whole placement (p. 1235). Here
//!   no cell is chosen at random: the result is a function of the input.
//! - A cell has the same size as another when its width, its footprint in whole sites and the
//!   site width of its row are equal; its height is at most a row, and it takes the
//!   orientation of the row it lands in. So the places of a set are interchangeable.
//! - Independence is tested on the counted nets (`net_ok`: two pins or more and at most
//!   `net_degree_max`), the nets the commit claims. A net above the limit may connect cells of
//!   a set; its length change is part of each gain as for the other moves, but the gains of
//!   the cells of a set add up exactly only on the counted nets. The run measures the real
//!   length after every pass and rolls back a pass that made it longer.
//! - A cell with no net of two pins or more is never in a set: its row of the matrix is all
//!   zero, so the solver could move it for nothing.
//! - The sets of a pass are made one after the other from the placement at the start of the
//!   pass; each is solved in parallel and is one proposal that claims its sites, nets and
//!   cells (see the module `dp`).

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use pathfinding::kuhn_munkres::kuhn_munkres;
use pathfinding::matrix::Matrix;

use super::{Move, Prop, Sh};
use crate::codes::ISM_SET_TOO_LARGE;

/// The largest gain of one cell at one place that is taken (2^52, doubled DBU times the net
/// weights). The matrix has at most 1024 rows, so no sum reaches 2^63. Without weights a gain
/// beyond it takes more than 2^18 nets on a cell at the largest die; with timing weights (at
/// most 2 times `WEIGHT_ONE`, 2^11) more than 2^7. The set is then not matched.
const GAIN_MAX: i64 = 1 << 52;

/// What a set gave.
pub(crate) enum Outcome {
    /// The identity is the best assignment (or the set cannot gain).
    None,
    /// A gain beyond [`GAIN_MAX`]: the set is left unmatched and counted (`PLC0752`).
    Skipped,
    Proposal(Prop),
}

/// Whether a gain of one cell at one place can be summed over a set of [`crate::knobs::ISM_SIZE_MAX`]
/// cells without overflow.
pub(crate) fn gain_in_range(g: i64) -> bool {
    g.abs() <= GAIN_MAX
}

/// The proposals of sets get this kind in the high half of their id, after swap (0) and
/// re-ordering (1).
const KIND: u64 = 2 << 32;

/// Checks that a set is not larger than the limit. An internal guard: `build_sets` never
/// makes a larger set, so only a unit test reaches the error.
///
/// # Errors
/// `PLC0751` with the size of the set and the limit.
pub(crate) fn check_size(n: usize, max: usize) -> Result<(), Diagnostic> {
    if n > max {
        return Err(Diagnostic::new(
            ISM_SET_TOO_LARGE,
            format!("an independent set has {n} cells, but `place.dp.ism_size` allows {max}"),
        ));
    }
    Ok(())
}

/// A cell and where it sits, for the choice of sets.
#[derive(Copy, Clone)]
struct Item {
    /// The width of the cell, its footprint and the site width of its row.
    class: (i64, i64, i64),
    by: i64,
    bx: i64,
    obj: u32,
}

/// The independent sets of a pass: cells of one class near a seed that share no net that is
/// claimed, at most `size` in a set, each cell in at most one set, sets of two cells or more.
/// `window` is the side of a bin in DBU. Serial, in object order.
pub(crate) fn build_sets(sh: &Sh<'_>, size: usize, window: i64) -> Vec<Vec<u32>> {
    let occ = sh.occ;
    let win = window.max(1);
    // A cell with no live net is not in a set.
    let live: Vec<u32> = occ
        .cells
        .iter()
        .copied()
        .filter(|&i| !sh.nets_of(std::iter::once(i), true).is_empty())
        .collect();
    let mut items: Vec<Item> = live
        .iter()
        .map(|&i| {
            let e = occ.entries[occ.idx_of[i as usize] as usize];
            let seg = occ.segs[occ.seg_of[i as usize] as usize];
            let w = i64::from(sh.m.objs.size(i as usize, sh.orient[i as usize]).0);
            Item {
                class: (w, e.w, seg.pitch),
                by: seg.y.div_euclid(win),
                bx: e.x.div_euclid(win),
                obj: i,
            }
        })
        .collect();
    items.sort_unstable_by_key(|t| (t.class, t.by, t.bx, t.obj));
    // The place of each item, by object, to measure the distance to the seed.
    let at = |obj: u32| -> (i64, i64) {
        let e = occ.entries[occ.idx_of[obj as usize] as usize];
        (e.x, occ.segs[occ.seg_of[obj as usize] as usize].y)
    };
    // The items of one bin are contiguous and ordered by object.
    let bin = |class: (i64, i64, i64), by: i64, bx: i64| -> &[Item] {
        let lo = items.partition_point(|t| (t.class, t.by, t.bx) < (class, by, bx));
        let hi = items.partition_point(|t| (t.class, t.by, t.bx) <= (class, by, bx));
        &items[lo..hi]
    };
    let by_obj: Vec<(i64, i64, i64, i64, i64)> = {
        // class, by, bx of each cell, indexed by object (cells only).
        let mut v = vec![(0, 0, 0, 0, 0); sh.m.objs.len()];
        for t in &items {
            v[t.obj as usize] = (t.class.0, t.class.1, t.class.2, t.by, t.bx);
        }
        v
    };
    let mut used = vec![false; sh.m.objs.len()];
    let mut mark = vec![0_u32; sh.m.net_count()];
    let mut stamp = 0_u32;
    let mut sets: Vec<Vec<u32>> = Vec::new();
    for &seed in &live {
        if used[seed as usize] {
            continue;
        }
        used[seed as usize] = true;
        stamp = stamp.saturating_add(1);
        let (c0, c1, c2, by, bx) = by_obj[seed as usize];
        let class = (c0, c1, c2);
        let (sx, sy) = at(seed);
        let mut cands: Vec<(i64, u32)> = Vec::new();
        for dy in -1..=1 {
            for dx in -1..=1 {
                for t in bin(class, by + dy, bx + dx) {
                    if !used[t.obj as usize] {
                        let (x, y) = at(t.obj);
                        cands.push(((x - sx).abs() + (y - sy).abs(), t.obj));
                    }
                }
            }
        }
        cands.sort_unstable();
        let mut set = vec![seed];
        for n in sh.nets_of(std::iter::once(seed), false) {
            mark[n as usize] = stamp;
        }
        for &(_, c) in &cands {
            if set.len() >= size {
                break;
            }
            let nets = sh.nets_of(std::iter::once(c), false);
            if nets.iter().any(|&n| mark[n as usize] == stamp) {
                continue;
            }
            for n in nets {
                mark[n as usize] = stamp;
            }
            set.push(c);
        }
        for &c in &set {
            used[c as usize] = true;
        }
        if set.len() >= 2 {
            sets.push(set);
        }
    }
    sets
}

/// The best assignment of the cells of `set` to their own places, as one proposal. `evals`
/// counts the entries of the matrix.
///
/// # Errors
/// `PLC0751` when the set has more than `size` cells.
pub(crate) fn propose(
    sh: &Sh<'_>,
    set: &[u32],
    size: usize,
    evals: &mut u64,
) -> Result<Outcome, Diagnostic> {
    check_size(set.len(), size)?;
    let n = set.len();
    if n < 2 {
        return Ok(Outcome::None);
    }
    let occ = sh.occ;
    // The place of each cell: its footprint, segment and lower-left corner.
    let places: Vec<(super::Entry, usize, Point)> = set
        .iter()
        .map(|&c| {
            (
                occ.entries[occ.idx_of[c as usize] as usize],
                occ.seg_of[c as usize] as usize,
                sh.pos[c as usize],
            )
        })
        .collect();
    let mut gains = Matrix::new(n, n, 0_i64);
    for (i, &c) in set.iter().enumerate() {
        for (k, &(_, seg_k, to)) in places.iter().enumerate() {
            if i == k {
                continue;
            }
            let mv = Move {
                obj: c,
                to,
                orient: occ.segs[seg_k].orient,
                to_seg: seg_k,
                to_w: places[i].0.w,
            };
            *evals += 1;
            if !sh.bound.allows(&mv) {
                // A place outside the bound: the assignment takes it only for a gain that
                // outweighs it, and the proposal is dropped then.
                gains[(i, k)] = -GAIN_MAX;
                continue;
            }
            let g = sh.gain2(&[mv]);
            if !gain_in_range(g) {
                return Ok(Outcome::Skipped);
            }
            gains[(i, k)] = g;
        }
    }
    let (total, assign) = kuhn_munkres(&gains);
    if total <= 0 {
        return Ok(Outcome::None);
    }
    let mut moves = Vec::new();
    for (i, &k) in assign.iter().enumerate() {
        if i == k {
            continue;
        }
        let (_, seg_k, to) = places[k];
        moves.push(Move {
            obj: set[i],
            to,
            orient: occ.segs[seg_k].orient,
            to_seg: seg_k,
            to_w: places[i].0.w,
        });
    }
    Ok(Outcome::Proposal(sh.prop(
        moves,
        total,
        KIND | u64::from(set[0]),
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gain_beyond_the_limit_is_out_of_range() {
        assert!(gain_in_range(GAIN_MAX));
        assert!(gain_in_range(-GAIN_MAX));
        assert!(!gain_in_range(GAIN_MAX + 1));
        assert!(!gain_in_range(-GAIN_MAX - 1));
        // 1024 entries of the limit cannot overflow a sum.
        assert!(GAIN_MAX.checked_mul(1024).is_some());
    }

    #[test]
    fn a_set_above_the_limit_is_plc0751() {
        assert!(check_size(100, 100).is_ok());
        let e = check_size(101, 100).unwrap_err();
        assert_eq!(e.code().as_str(), "PLC0751");
        assert_eq!(
            e.message,
            "an independent set has 101 cells, but `place.dp.ism_size` allows 100"
        );
    }
}
