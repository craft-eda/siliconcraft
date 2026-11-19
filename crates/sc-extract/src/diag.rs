//! The diagonal capacitance: the `DIAGUNDER` term of `OpenRCX` (`calcDiagRC`, `computeDiag`).
//!
//! `OpenRCX` measures each wire (the source) once over its length. It walks the metals above
//! it, nearest first, up to three levels. For a metal `k` it takes the part of the wire that
//! no metal below `k` and `k` itself covers directly (the pixel cover of `cap::cover_runs`),
//! and looks for wires of `k` that run in the same direction, on the tracks of `k` from the
//! one of the wire outward (0, +1, -1, +2, -2, +3, -3). Each position of the part goes to the
//! first track that has a wire there; the capacitance of the overlap is its length times the
//! fringe of `Metal m DIAGUNDER k` at the gap between the two wires, at the width of the
//! source. Only signal wires are targets: a supply target has no node and the capacitance is
//! dropped.
//!
//! The capacitance goes to the target wire, as ground capacitance; when it is at least
//! 0.1 fF in one overlap and the two wires are of different nets, it is a coupling capacitance
//! and goes to the source as well (`makeCcap`, `addFringe`). Folded into ground, both nets
//! have it on the node of their wire.
//!
//! The pass runs over all wires in parallel, split by length, and returns the entries of every
//! net grouped by net (`csr_from_pairs`); a net adds its entries to its nodes when it
//! extracts. Memory: the entries, a few per wire.

use rstar::AABB;
use sc_api::diag::Diagnostic;
use sc_core::geom::{Dbu, Rect};
use sc_db::Csr;
use sc_kernel::{csr_from_pairs, try_map_costed};
use sc_rcx_rules::{Context, Rules};

use crate::Tech;
use crate::cap::{Index, Shape, cover_runs};

/// The capacitance in fF of one overlap on a wire: the wire (layer, direction, across
/// coordinate of its centre line) and the part along it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct DiagEntry {
    pub layer: u32,
    pub horiz: bool,
    pub fixed: Dbu,
    pub lo: Dbu,
    pub hi: Dbu,
    pub ff: f64,
}

/// The largest coupling that is a capacitance of its own, in fF (`-coupling_threshold`).
const COUPLE_FF: f64 = 0.1;
/// The metals above the wire that have diagonal tables (`_dgContextDepth`).
const LEVELS: u8 = 3;
/// The tracks on each side (`computeDiagOU`, `trackMax`).
const TRACKS: i64 = 3;

/// The entry that describes `rect` (its layer is `layer`) for the part `lo..hi` of it.
fn entry_of(layer: u32, rect: Rect, lo: i64, hi: i64, ff: f64) -> Option<DiagEntry> {
    let horiz = is_horiz(rect);
    let (across_lo, across_hi) = if horiz {
        (rect.lo.y, rect.hi.y)
    } else {
        (rect.lo.x, rect.hi.x)
    };
    Some(DiagEntry {
        layer,
        horiz,
        fixed: across_lo + (across_hi - across_lo) / 2,
        lo: Dbu::try_from(lo).ok()?,
        hi: Dbu::try_from(hi).ok()?,
        ff,
    })
}

/// True when a shape runs along x (`matchDir`: the longer side, a square is horizontal).
fn is_horiz(r: Rect) -> bool {
    r.hi.x - r.lo.x >= r.hi.y - r.lo.y
}

/// `parts` without the runs of `cut`; both sorted and disjoint.
fn subtract(parts: &[(i64, i64)], cut: &[(Dbu, Dbu)]) -> Vec<(i64, i64)> {
    let mut out = Vec::new();
    for &(lo, hi) in parts {
        let mut at = lo;
        for &(c0, c1) in cut {
            let (c0, c1) = (i64::from(c0), i64::from(c1));
            if c1 <= at || c0 >= hi {
                continue;
            }
            if c0 > at {
                out.push((at, c0));
            }
            at = at.max(c1);
        }
        if at < hi {
            out.push((at, hi));
        }
    }
    out
}

/// The diagonal capacitances of one source wire: `(net row, entry)`.
#[allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "the layers, tracks and shapes of one wire, in order; a, c, p and s are spans and shapes"
)]
fn of_wire(
    src: &Shape,
    slot: usize,
    metal: u8,
    tech: &Tech,
    rules: &Rules,
    index: &Index,
) -> Vec<(u32, DiagEntry)> {
    let r = src.rect;
    let horiz = is_horiz(r);
    let (al, ac) = if horiz {
        (
            (i64::from(r.lo.x), i64::from(r.hi.x)),
            (i64::from(r.lo.y), i64::from(r.hi.y)),
        )
    } else {
        (
            (i64::from(r.lo.y), i64::from(r.hi.y)),
            (i64::from(r.lo.x), i64::from(r.hi.x)),
        )
    };
    #[allow(clippy::cast_precision_loss, reason = "a width is far below 2^53")]
    let width_um = (ac.1 - ac.0) as f64 / 1000.0;
    let mut out = Vec::new();
    let mut white = vec![al];
    for &(km, kslot) in tech
        .metals
        .iter()
        .filter(|(k, _)| *k > metal && *k <= metal + LEVELS)
    {
        let cover = cover_runs(tech, index, kslot, horiz, al, ac);
        white = subtract(&white, &cover);
        if white.is_empty() {
            break;
        }
        let Some(Some(tree)) = index.trees.get(kslot) else {
            continue;
        };
        let layer = &tech.layers[kslot];
        let pitch = layer.pitch;
        if pitch <= 0 {
            continue;
        }
        let across_off = if horiz {
            layer.offset.1
        } else {
            layer.offset.0
        };
        let base = across_off - i64::from(layer.width) / 2;
        let track = |v: i64| ((v - base) / pitch).max(0);
        let wire_track = track(ac.0);
        let reach = (TRACKS + 1) * pitch + i64::from(layer.width);
        let (x, y) = if horiz {
            (al, (ac.0 - reach, ac.1 + reach))
        } else {
            ((ac.0 - reach, ac.1 + reach), al)
        };
        let q = AABB::from_corners([x.0, y.0], [x.1, y.1]);
        // The wires of the metal that run the same way, by track.
        let mut cands: Vec<(i64, &Shape)> = tree
            .locate_in_envelope_intersecting(q)
            .filter(|s| !s.supply && is_horiz(s.rect) == horiz)
            .filter_map(|s| {
                let lo = if horiz { s.rect.lo.y } else { s.rect.lo.x };
                let t = track(i64::from(lo)) - wire_track;
                (t.abs() <= TRACKS).then_some((t, s))
            })
            .collect();
        // A shape of the same position and track keeps a fixed order.
        cands.sort_by_key(|(t, s)| {
            (
                t.abs(),
                *t < 0,
                s.rect.lo.x,
                s.rect.lo.y,
                s.rect.hi.x,
                s.rect.hi.y,
            )
        });
        let mut left = white.clone();
        for (_, s) in cands {
            if left.is_empty() {
                break;
            }
            let ((s0, s1), (c0, c1)) = if horiz {
                (
                    (i64::from(s.rect.lo.x), i64::from(s.rect.hi.x)),
                    (i64::from(s.rect.lo.y), i64::from(s.rect.hi.y)),
                )
            } else {
                (
                    (i64::from(s.rect.lo.y), i64::from(s.rect.hi.y)),
                    (i64::from(s.rect.lo.x), i64::from(s.rect.hi.x)),
                )
            };
            let gap = if c0 >= ac.1 {
                c0 - ac.1
            } else if ac.0 >= c1 {
                ac.0 - c1
            } else {
                0
            };
            #[allow(clippy::cast_precision_loss, reason = "a gap is far below 2^53")]
            let gap_um = gap as f64 / 1000.0;
            let Some(row) = rules.lookup(metal, Context::DiagUnder { above: km }, width_um, gap_um)
            else {
                continue;
            };
            let mut rest = Vec::new();
            for &(p0, p1) in &left {
                let (a0, a1) = (p0.max(s0), p1.min(s1));
                if a0 >= a1 {
                    rest.push((p0, p1));
                    continue;
                }
                if p0 < a0 {
                    rest.push((p0, a0));
                }
                if a1 < p1 {
                    rest.push((a1, p1));
                }
                #[allow(clippy::cast_precision_loss, reason = "a length is far below 2^53")]
                let ff = (a1 - a0) as f64 / 1000.0 * row.fringe;
                let Ok(net) = u32::try_from(s.net.index()) else {
                    continue;
                };
                let tlayer = u32::try_from(kslot).unwrap_or(0);
                if let Some(e) = entry_of(tlayer, s.rect, a0, a1, ff) {
                    out.push((net, e));
                }
                if ff >= COUPLE_FF
                    && s.net != src.net
                    && let (Ok(sn), Some(e)) = (
                        u32::try_from(src.net.index()),
                        entry_of(u32::try_from(slot).unwrap_or(0), r, a0, a1, ff),
                    )
                {
                    out.push((sn, e));
                }
            }
            left = rest;
        }
    }
    out
}

/// The entries of all nets, by net row.
///
/// # Errors
/// The diagnostic of the job.
pub(crate) fn pass(
    tech: &Tech,
    rules: &Rules,
    index: &Index,
    n_nets: usize,
) -> Result<Csr<DiagEntry>, Diagnostic> {
    if !rules.diag_model {
        return csr_from_pairs::<DiagEntry>(n_nets, &[]);
    }
    // The wires of every metal, split by length: a long wire has more shapes around it.
    let mut work: Vec<(&Shape, usize, u8)> = Vec::new();
    for &(metal, slot) in &tech.metals {
        if let Some(Some(tree)) = index.trees.get(slot) {
            work.extend(tree.iter().filter(|s| !s.supply).map(|s| (s, slot, metal)));
        }
    }
    // The trees are built from the segments in a fixed order, so their iteration order is the
    // same at any thread count.
    let parts = try_map_costed(
        &work,
        |(s, _, _)| {
            let len = (s.rect.hi.x - s.rect.lo.x).max(s.rect.hi.y - s.rect.lo.y);
            u64::try_from(len / 1000).unwrap_or(0) + 1
        },
        |_, &(s, slot, metal)| Ok(of_wire(s, slot, metal, tech, rules, index)),
    )?;
    let pairs: Vec<(u32, DiagEntry)> = parts.into_iter().flatten().collect();
    csr_from_pairs(n_nets, &pairs)
}
