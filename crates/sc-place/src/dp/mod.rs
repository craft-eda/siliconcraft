//! Detailed placement: independent-set matching, global swap and local re-ordering on a legal
//! placement.
//!
//! M. Pan, N. Viswanathan, C. Chu, "An Efficient and Effective Detailed Placement Algorithm",
//! ICCAD 2005 (FastPlace-DP). Page numbers are those of the 8-page author copy. See the design
//! page `detailed-placement`.
//!
//! - `swap`: global swap (section III-A, pp. 2 to 4): the optimal region of a cell from the
//!   median of the bounding boxes of its nets without it (p. 2), candidate cells and spaces
//!   in it, and the benefit of Eq. 2 (p. 4).
//! - `reorder`: local re-ordering (section III-C, p. 4): all orders of `window` consecutive
//!   cells of a segment, the cells spread evenly over the span of the group.
//! - `ism`: independent-set matching (`NTUplace3` section III-C, p. 1235; `ABCDPlace` section
//!   III-A, pp. 3 to 4): cells of one size that share no net are matched to each other's
//!   places by a linear assignment.
//!
//! The flow is the main loop of Fig. 1 (p. 2) without vertical swap and without the clustering
//! before and after it, in the order of `ABCDPlace` (section VI-D, p. 9): a pass of local
//! re-ordering, matching, global swap and local re-ordering, repeated until a pass gains
//! little. Each stage freezes the placement, proposes in parallel and commits on its own.
//!
//! Where this differs from the paper:
//!
//! - The paper lets a swap create overlap, charges a penalty for it (Eq. 1, p. 3) and
//!   legalises the segments after the pass (p. 4). Here a move is made only when it is legal
//!   as it stands, so the penalty is 0 or the move is not a candidate, and the placement is
//!   legal after every pass. A swap puts each cell where the other one's neighbours leave room
//!   for it (the "slot").
//! - The paper picks the first candidate with a positive benefit (p. 4). Here the best of
//!   `candidates` evaluated ones is taken, nearest to the cell first, and among equal gains
//!   the one with the smaller displacement.
//! - The passes are parallel, after the batch scheme of Y. Lin, W. Li, J. Gu, H. Ren,
//!   B. Khailany, D. Z. Pan, "`ABCDPlace`: Accelerated Batch-based Concurrent Detailed Placement
//!   on Multi-threaded CPUs and GPUs", IEEE TCAD 2020 (page numbers of the author copy).
//!   `ABCDPlace` takes a batch of cells, collects and costs their candidates in parallel, picks
//!   the best candidate of each cell and applies them one by one, giving up a candidate whose
//!   partner, or a cell connected to the two, has already moved in the batch (Algorithm 6 and
//!   the text on `ApplyCand`, p. 6); for local re-ordering it runs the windows of a row in
//!   parallel, taking the position of a window's neighbours as fixed even when they are
//!   connected, and groups rows that share no net so that they run together (section III-C,
//!   p. 7). Here the batch is every cell of a pass, proposed in parallel against the
//!   placement at its start. The proposals are ordered by gain and committed with
//!   `sc_kernel::commit_round` instead of one by one: a proposal claims the sites it leaves
//!   and takes, the objects it moves and every net on them, so two committed moves never
//!   share a net and, when no net is left out, every committed gain is exact for the run. A
//!   proposal that loses is made again in the next pass, from the new placement. The paper
//!   (FastPlace-DP) is sequential.
//! - Nets above `net_degree_max` are not claimed. A proposal's gain on them is exact for the
//!   proposal applied alone: the box of the net is taken once per pass with the number of
//!   pins on each side, and a proposal reads only the pins of its own cells, visiting every
//!   pin of the net only when all pins on a side move. The gains of two proposals on one such
//!   net need not add up, so the real length is measured after every pass, and a pass that
//!   made it longer is rolled back and ends the run.
//! - A cell may also move inside its own slot (the space between its neighbours), which the
//!   paper's clustering step does for all cells of a segment at once.

#![allow(
    clippy::many_single_char_names,
    reason = "coordinates, segment ends and window cells"
)]

pub mod hooks;
mod ism;
mod reorder;
mod swap;

use sc_api::diag::Diagnostic;
use sc_core::geom::{Orient, Point};
use std::sync::atomic::{AtomicU64, Ordering};

use sc_kernel::{CommitKey, Job, commit_round, try_map};

use crate::check::check;
use crate::codes::{DP_ILLEGAL_RESULT, DP_INPUT_NOT_LEGAL};
use crate::hpwl::hpwl_per_net;
use crate::knobs::DpKnobs;
use crate::model::PlaceModel;

/// Cells per task of the parallel proposals. A data partition, not derived from the thread
/// count.
const GRAIN: usize = 256;

/// Segments per task of the parallel proposals of local re-ordering.
const SEG_GRAIN: usize = 16;

/// Independent sets per task of the parallel proposals of matching.
const ISM_GRAIN: usize = 4;

/// The most site resources a pass numbers: a row too long for one resource per site is
/// numbered in groups of sites. Larger groups only make more proposals conflict.
const SITE_RESOURCES_MAX: u64 = 1 << 30;

pub(crate) const NONE: u32 = u32::MAX;

/// The fixed-point one of a net weight: a weight `w` is given as `w * WEIGHT_ONE`, rounded.
/// Gains stay integers, so the sums of the commit stay exact.
pub const WEIGHT_ONE: u32 = 1 << 10;

/// The most a net weight may be: 2, the most the timing weights give (`1 + c`, `c` at most
/// 1). The limit of matching (`ism.rs`) is derived for it.
pub const WEIGHT_MAX: u32 = 2 * WEIGHT_ONE;

/// What a detailed placement did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DpStats {
    /// The passes that ran.
    pub rounds: u32,
    /// The wirelength gain in DBU: the length before minus the length after, over all nets.
    pub gain_dbu: f64,
    /// The number of cell moves that were committed (a swap is two).
    pub moves: u64,
    /// The exact wirelength in DBU after each pass.
    pub round_hpwl_dbu: Vec<f64>,
    /// The sum of the gains of the committed proposals in DBU, each net weighted by its net
    /// weight when weights are given (a weight of [`WEIGHT_ONE`] counts 1). It equals
    /// `weighted_gain_dbu` when no net is left out by `net_degree_max`, because committed
    /// proposals share no net.
    pub committed_gain_dbu: f64,
    /// The gain of the objective in DBU: the weighted length before minus after (equal to
    /// `gain_dbu` without weights). With weights `gain_dbu` may be negative: a pass may make
    /// the wire longer to make critical nets shorter.
    pub weighted_gain_dbu: f64,
    /// The pins of the nets left out by `net_degree_max` that were visited while proposing,
    /// summed over the passes: the box of each such net once per pass, and every pin of one
    /// when all the pins on a side of its box move. It measures the work that a large net
    /// can add to a pass: it grows with the pins of such nets, not with the product of the
    /// candidates and the pins.
    pub pin_visits: u64,
    /// The independent sets that matching proposed a change for, summed over the passes.
    pub sets: u64,
    /// The proposals of matching that committed, summed over the passes.
    pub sets_won: u64,
    /// The sets that matching left unmatched because a gain was beyond the limit (`PLC0752`).
    pub sets_skipped: u64,
    /// The sets of two cells or more that matching made, summed over the passes.
    pub sets_made: u64,
}

/// A segment in 64-bit coordinates.
#[derive(Copy, Clone)]
pub(crate) struct Seg {
    pub y: i64,
    pub x_lo: i64,
    pub x_hi: i64,
    pub pitch: i64,
    pub orient: Orient,
}

impl Seg {
    /// The lowest site at or above `lo` and the highest site whose cell of width `w` ends at
    /// or below `hi_end`, as `(first x, last x)`, if there is one.
    pub(crate) fn range(&self, lo: i64, hi_end: i64, w: i64) -> Option<(i64, i64)> {
        let a = self.x_lo + (lo - self.x_lo + self.pitch - 1).div_euclid(self.pitch) * self.pitch;
        let b = self.x_lo + (hi_end - w - self.x_lo).div_euclid(self.pitch) * self.pitch;
        (a <= b).then_some((a, b))
    }

    /// `want` limited to `[a, b]` (both sites) and rounded down to a site.
    pub(crate) fn pick(&self, a: i64, b: i64, want: i64) -> i64 {
        let x = want.clamp(a, b);
        self.x_lo + (x - self.x_lo).div_euclid(self.pitch) * self.pitch
    }

    /// The width of a footprint: `w` in whole sites.
    pub(crate) fn sites_of(&self, w: i64) -> i64 {
        (w + self.pitch - 1).div_euclid(self.pitch) * self.pitch
    }
}

/// One thing that sits in a segment: a cell, or a tall object that is an obstacle. The
/// footprint of a cell is its width in whole sites.
#[derive(Copy, Clone)]
pub(crate) struct Entry {
    pub x: i64,
    pub w: i64,
    pub obj: u32,
    pub cell: bool,
}

impl Entry {
    pub(crate) fn end(&self) -> i64 {
        self.x + self.w
    }
}

/// The rows of segments at one y: segments `lo..hi`.
#[derive(Copy, Clone)]
pub(crate) struct Level {
    pub y: i64,
    pub lo: usize,
    pub hi: usize,
}

/// Who sits where, at the start of a pass.
pub(crate) struct Occ {
    pub segs: Vec<Seg>,
    /// Entries ordered by (segment, x).
    pub entries: Vec<Entry>,
    /// Segment `s` has `entries[start[s]..start[s + 1]]`.
    pub start: Vec<usize>,
    /// The segment of each cell object, `NONE` for any other object.
    pub seg_of: Vec<u32>,
    /// The entry of each cell object, `NONE` for any other object.
    pub idx_of: Vec<u32>,
    /// The cell objects, in object order.
    pub cells: Vec<u32>,
    pub levels: Vec<Level>,
}

/// The segments of `segs` at row `y` that overlap `[x0, x1)`. The segments are ordered by
/// `(y, x)` and disjoint within a row, so both ends are found by binary search.
fn overlapping(segs: &[Seg], y: i64, x0: i64, x1: i64) -> std::ops::Range<usize> {
    let a = segs.partition_point(|s| (s.y, s.x_hi) <= (y, x0));
    let b = segs.partition_point(|s| (s.y, s.x_lo) < (y, x1));
    a..b.max(a)
}

/// A movable object that is a cell of a row, by its master height in the north orientation.
fn is_cell(m: &PlaceModel, i: usize) -> bool {
    m.objs.movable[i]
        && m.objs.w[i] > 0
        && m.objs.h[i] > 0
        && i64::from(m.objs.h[i]) <= i64::from(m.rows.height)
}

impl Occ {
    fn build(m: &PlaceModel, pos: &[Point], orient: &[Orient]) -> Occ {
        let segs: Vec<Seg> = m
            .rows
            .segments
            .iter()
            .map(|s| Seg {
                y: i64::from(s.y),
                x_lo: i64::from(s.x_lo),
                x_hi: i64::from(s.x_hi),
                pitch: i64::from(s.site_w),
                orient: s.orient,
            })
            .collect();
        let row_h = i64::from(m.rows.height);
        // (segment, x, object, width, is a cell)
        let mut items: Vec<(u32, i64, u32, i64, bool)> = Vec::new();
        for i in 0..m.objs.len() {
            if !m.objs.movable[i] {
                continue;
            }
            let (w, h) = m.objs.size(i, orient[i]);
            let (w, h) = (i64::from(w), i64::from(h));
            let (x, y) = (i64::from(pos[i].x), i64::from(pos[i].y));
            let obj = u32::try_from(i).unwrap_or(NONE);
            if w <= 0 || h <= 0 || row_h <= 0 {
                continue;
            }
            if is_cell(m, i) {
                let rng = overlapping(&segs, y, x, x + w);
                // A cell that lies wholly in one segment (in whole sites) can move. One that
                // sticks out of it, or lies across two segments (rows that touch), is legal
                // and stays: an obstacle in every segment it overlaps.
                let whole = rng.len() == 1 && {
                    let s = &segs[rng.start];
                    x >= s.x_lo && x + s.sites_of(w) <= s.x_hi
                };
                if whole {
                    let wq = segs[rng.start].sites_of(w);
                    items.push((u32::try_from(rng.start).unwrap_or(NONE), x, obj, wq, true));
                } else {
                    for j in rng {
                        items.push((u32::try_from(j).unwrap_or(NONE), x, obj, w, false));
                    }
                }
            } else {
                // A tall object: an obstacle in every segment of every row it covers.
                for k in 0..(h + row_h - 1) / row_h {
                    for j in overlapping(&segs, y + k * row_h, x, x + w) {
                        items.push((u32::try_from(j).unwrap_or(NONE), x, obj, w, false));
                    }
                }
            }
        }
        items.sort_unstable_by_key(|t| (t.0, t.1, t.2));
        let mut start = vec![0_usize; segs.len() + 1];
        for t in &items {
            start[t.0 as usize + 1] += 1;
        }
        for s in 0..segs.len() {
            start[s + 1] += start[s];
        }
        let mut seg_of = vec![NONE; m.objs.len()];
        let mut idx_of = vec![NONE; m.objs.len()];
        let mut cells = Vec::new();
        let mut entries = Vec::with_capacity(items.len());
        for (k, t) in items.iter().enumerate() {
            entries.push(Entry {
                x: t.1,
                w: t.3,
                obj: t.2,
                cell: t.4,
            });
            if t.4 {
                seg_of[t.2 as usize] = t.0;
                idx_of[t.2 as usize] = u32::try_from(k).unwrap_or(NONE);
                cells.push(t.2);
            }
        }
        cells.sort_unstable();
        let mut levels: Vec<Level> = Vec::new();
        for (j, s) in segs.iter().enumerate() {
            match levels.last_mut() {
                Some(l) if l.y == s.y => l.hi = j + 1,
                _ => levels.push(Level {
                    y: s.y,
                    lo: j,
                    hi: j + 1,
                }),
            }
        }
        Occ {
            segs,
            entries,
            start,
            seg_of,
            idx_of,
            cells,
            levels,
        }
    }

    /// The entries of segment `s`.
    pub(crate) fn of(&self, s: usize) -> &[Entry] {
        &self.entries[self.start[s]..self.start[s + 1]]
    }

    /// The free interval around entry `k` of segment `s`: from the end of the entry before
    /// it (or the segment start) to the start of the entry after it (or the segment end).
    pub(crate) fn slot(&self, k: usize, s: usize) -> (i64, i64) {
        let (a, b) = (self.start[s], self.start[s + 1]);
        let lo = if k > a {
            self.entries[k - 1].end()
        } else {
            self.segs[s].x_lo
        };
        let hi = if k + 1 < b {
            self.entries[k + 1].x
        } else {
            self.segs[s].x_hi
        };
        (lo, hi)
    }
}

/// Numbers the sites of every segment, so a move can claim the sites it leaves and takes.
pub(crate) struct Sites {
    off: Vec<u32>,
    shift: u32,
    total: u32,
}

impl Sites {
    pub(crate) fn new(segs: &[Seg]) -> Sites {
        let counts: Vec<u64> = segs
            .iter()
            .map(|s| u64::try_from((s.x_hi - s.x_lo) / s.pitch).unwrap_or(0))
            .collect();
        let sum = |g: u32| -> u64 { counts.iter().map(|&n| n.div_ceil(1 << g)).sum() };
        let mut shift = 0;
        while sum(shift) > SITE_RESOURCES_MAX && shift < 62 {
            shift += 1;
        }
        let mut off = Vec::with_capacity(segs.len());
        let mut acc = 0_u64;
        for &n in &counts {
            off.push(u32::try_from(acc).unwrap_or(u32::MAX));
            acc += n.div_ceil(1 << shift);
        }
        Sites {
            off,
            shift,
            total: u32::try_from(acc).unwrap_or(u32::MAX),
        }
    }

    /// Pushes the resources of the sites of `[x, x + w)` in segment `seg`.
    pub(crate) fn push(&self, segs: &[Seg], out: &mut Vec<u32>, seg: usize, x: i64, w: i64) {
        let s = segs[seg];
        let k0 = ((x - s.x_lo) / s.pitch).max(0);
        let k1 = ((x + w - s.x_lo + s.pitch - 1) / s.pitch - 1).max(k0);
        let (g0, g1) = (k0 >> self.shift, k1 >> self.shift);
        for g in g0..=g1 {
            out.push(self.off[seg].saturating_add(u32::try_from(g).unwrap_or(u32::MAX)));
        }
    }
}

/// One cell of a proposal, with where it goes.
#[derive(Copy, Clone)]
pub(crate) struct Move {
    pub obj: u32,
    pub to: Point,
    pub orient: Orient,
    pub to_seg: usize,
    /// The footprint at the new place, in whole sites.
    pub to_w: i64,
}

/// A proposal: some cells that move together, the exact gain (doubled) on the nets they sit
/// on, and what it claims.
pub(crate) struct Prop {
    pub moves: Vec<Move>,
    pub gain2: i64,
    pub id: u64,
    pub claims: Vec<u32>,
}

/// The displacement bound of a run: no cell goes further from its place at the start of the
/// run than `dx` along x or `dy` along y (DBU). The same for every pass and stage.
#[derive(Copy, Clone)]
pub(crate) struct Bound<'a> {
    /// Where every object was at the start of the run.
    pub start: &'a [Point],
    pub dx: i64,
    pub dy: i64,
    /// Test fault: the bound is not applied.
    pub ignore: bool,
}

impl Bound<'_> {
    /// Whether `mv` leaves its cell inside the bound.
    pub(crate) fn allows(&self, mv: &Move) -> bool {
        let at = self.start[mv.obj as usize];
        self.ignore
            || ((i64::from(mv.to.x) - i64::from(at.x)).abs() <= self.dx
                && (i64::from(mv.to.y) - i64::from(at.y)).abs() <= self.dy)
    }

    /// Whether every move of `moves` is inside the bound.
    pub(crate) fn allows_all(&self, moves: &[Move]) -> bool {
        moves.iter().all(|mv| self.allows(mv))
    }
}

/// What the proposals of one pass read: the placement at the start of the pass.
pub(crate) struct Sh<'a> {
    /// The displacement bound against the placement at the start of the run.
    pub bound: Bound<'a>,
    pub m: &'a PlaceModel,
    pub pos: &'a [Point],
    pub orient: &'a [Orient],
    pub occ: &'a Occ,
    pub sites: &'a Sites,
    /// The net of each pin slot.
    pub slot_net: &'a [u32],
    /// True for a net that counts: two pins or more, and not above `net_degree_max`. Only
    /// these nets give the optimal region and are claimed.
    pub net_ok: &'a [bool],
    /// True for every net with two pins or more: the gain of a proposal counts all of them.
    pub net_live: &'a [bool],
    /// The bounding box of every net that is live but not `net_ok`, at the start of the pass.
    pub boxes: &'a [Option<NetBox>],
    /// The weight of every net in units of [`WEIGHT_ONE`], or `None` for every weight 1.
    pub weights: Option<&'a [u32]>,
    /// The number of pin visits of the pass, for the work-count test.
    pub visits: &'a AtomicU64,
}

/// The bounding box of a net at the start of a pass, and how many pins sit on each of its four
/// sides, so a proposal can find the box after some pins move without visiting every pin.
#[derive(Copy, Clone, Debug)]
pub(crate) struct NetBox {
    lo: [i64; 2],
    hi: [i64; 2],
    n_lo: [u32; 2],
    n_hi: [u32; 2],
}

impl NetBox {
    fn len2(&self) -> i64 {
        (self.hi[0] - self.lo[0]) + (self.hi[1] - self.lo[1])
    }
}

impl Sh<'_> {
    fn visit(&self, n: usize) {
        self.visits
            .fetch_add(u64::try_from(n).unwrap_or(u64::MAX), Ordering::Relaxed);
    }

    /// The box of net `net` at the start of the pass: one visit of every pin.
    pub(crate) fn net_box(&self, net: usize) -> NetBox {
        let pins = self.m.nets.row(net);
        self.visit(pins.len());
        let mut b = NetBox {
            lo: [i64::MAX; 2],
            hi: [i64::MIN; 2],
            n_lo: [0; 2],
            n_hi: [0; 2],
        };
        for p in pins {
            let obj = p.obj as usize;
            let q = self.pin2(obj, p.slot as usize, self.pos[obj], self.orient[obj]);
            #[allow(clippy::needless_range_loop, reason = "a is the axis of four arrays")]
            for a in 0..2 {
                match q[a].cmp(&b.lo[a]) {
                    std::cmp::Ordering::Less => (b.lo[a], b.n_lo[a]) = (q[a], 1),
                    std::cmp::Ordering::Equal => b.n_lo[a] += 1,
                    std::cmp::Ordering::Greater => {}
                }
                match q[a].cmp(&b.hi[a]) {
                    std::cmp::Ordering::Greater => (b.hi[a], b.n_hi[a]) = (q[a], 1),
                    std::cmp::Ordering::Equal => b.n_hi[a] += 1,
                    std::cmp::Ordering::Less => {}
                }
            }
        }
        b
    }

    /// The gain (doubled) of `moves` on net `net`, which is left out of the claims: its box at
    /// the start of the pass is `b`. The new box takes the moved pins at their new places and
    /// the other pins from `b`: a side of the box still holds a pin that did not move unless
    /// every pin on it moved, and only then are all pins visited. The cost is the pins of the
    /// moved cells, not the pins of the net. Exact for these moves applied alone.
    fn boxed_gain(&self, net: usize, b: &NetBox, moves: &[Move]) -> i64 {
        let (mut old, mut new): (Vec<[i64; 2]>, Vec<[i64; 2]>) = (Vec::new(), Vec::new());
        for mv in moves {
            let obj = mv.obj as usize;
            for &slot in self.m.obj_pins.row(obj) {
                if self.slot_net[slot as usize] as usize == net {
                    let s = slot as usize;
                    old.push(self.pin2(obj, s, self.pos[obj], self.orient[obj]));
                    new.push(self.pin2(obj, s, mv.to, mv.orient));
                }
            }
        }
        // Does a pin that did not move remain on each side?
        let left = |a: usize, side_lo: bool| {
            let (v, cnt) = if side_lo {
                (b.lo[a], b.n_lo[a])
            } else {
                (b.hi[a], b.n_hi[a])
            };
            let gone = old.iter().filter(|q| q[a] == v).count();
            u32::try_from(gone).is_ok_and(|k| k < cnt)
        };
        let all = (0..2).all(|a| left(a, true) && left(a, false));
        let (mut lo, mut hi) = if all {
            (b.lo, b.hi)
        } else {
            // Some side lost every pin: the other pins give the box.
            let pins = self.m.nets.row(net);
            self.visit(pins.len());
            let (mut lo, mut hi) = ([i64::MAX; 2], [i64::MIN; 2]);
            for p in pins {
                if moves.iter().any(|mv| mv.obj == p.obj) {
                    continue;
                }
                let obj = p.obj as usize;
                let q = self.pin2(obj, p.slot as usize, self.pos[obj], self.orient[obj]);
                for a in 0..2 {
                    lo[a] = lo[a].min(q[a]);
                    hi[a] = hi[a].max(q[a]);
                }
            }
            (lo, hi)
        };
        for q in &new {
            for a in 0..2 {
                lo[a] = lo[a].min(q[a]);
                hi[a] = hi[a].max(q[a]);
            }
        }
        b.len2() - ((hi[0] - lo[0]) + (hi[1] - lo[1]))
    }
}

impl Sh<'_> {
    /// Twice the position of pin `slot` of `obj` with the object at `at` in orientation `o`.
    fn pin2(&self, obj: usize, slot: usize, at: Point, o: Orient) -> [i64; 2] {
        let off = self.m.pin_off2(obj, slot, o);
        [2 * i64::from(at.x) + off[0], 2 * i64::from(at.y) + off[1]]
    }

    /// Twice the half perimeter of net `net` with the cells of `moves` at their new places.
    fn len2(&self, net: usize, moves: &[Move]) -> i64 {
        let pins = self.m.nets.row(net);
        if !self.net_ok[net] {
            // Only the scans of the nets that are left out are counted: they are the ones
            // that can be long, and a counter touched by every candidate would be a hot spot.
            self.visit(pins.len());
        }
        let (mut x0, mut x1, mut y0, mut y1) = (i64::MAX, i64::MIN, i64::MAX, i64::MIN);
        for p in pins {
            let obj = p.obj as usize;
            let [px, py] = match moves.iter().find(|mv| mv.obj == p.obj) {
                Some(mv) => self.pin2(obj, p.slot as usize, mv.to, mv.orient),
                None => self.pin2(obj, p.slot as usize, self.pos[obj], self.orient[obj]),
            };
            x0 = x0.min(px);
            x1 = x1.max(px);
            y0 = y0.min(py);
            y1 = y1.max(py);
        }
        (x1 - x0) + (y1 - y0)
    }

    /// How far `mv` takes its cell from where it is, in DBU along x plus y.
    pub(crate) fn displacement(&self, mv: &Move) -> i64 {
        let at = self.pos[mv.obj as usize];
        (i64::from(at.x) - i64::from(mv.to.x)).abs() + (i64::from(at.y) - i64::from(mv.to.y)).abs()
    }

    /// The nets that touch an object of `objs`, sorted, once each: those that count
    /// (`net_ok`), or with `live` every net with two pins or more.
    fn nets_of(&self, objs: impl Iterator<Item = u32>, live: bool) -> Vec<u32> {
        let ok = if live { self.net_live } else { self.net_ok };
        let mut nets: Vec<u32> = Vec::new();
        for o in objs {
            for &slot in self.m.obj_pins.row(o as usize) {
                let n = self.slot_net[slot as usize];
                if n != NONE && ok[n as usize] {
                    nets.push(n);
                }
            }
        }
        nets.sort_unstable();
        nets.dedup();
        nets
    }

    /// The wirelength gain (doubled) of `moves`: the length of every net of the moved cells
    /// before minus after, the nets left out of the claims included. It is the real change
    /// when the proposal is applied alone; it adds up with others only on the claimed nets.
    /// A claimed net is scanned (it is small); a net left out is answered from its box.
    pub(crate) fn gain2(&self, moves: &[Move]) -> i64 {
        self.nets_of(moves.iter().map(|mv| mv.obj), true)
            .into_iter()
            .map(|n| self.weight(n as usize) * self.net_gain2(n, moves))
            .sum()
    }

    /// The weight of net `n`: 1 without weights, else its fixed-point weight.
    pub(crate) fn weight(&self, n: usize) -> i64 {
        self.weights.map_or(1, |w| i64::from(w[n]))
    }

    /// The length gain (doubled) of `moves` on net `n`.
    fn net_gain2(&self, n: u32, moves: &[Move]) -> i64 {
        match &self.boxes[n as usize] {
            Some(b) => {
                let g = self.boxed_gain(n as usize, b, moves);
                // The box answers what a scan of the net would (checked in debug builds
                // on nets small enough not to make the tests quadratic).
                debug_assert!(
                    self.m.nets.row(n as usize).len() > 3000
                        || g == self.len2(n as usize, &[]) - self.len2(n as usize, moves),
                    "the box of net {n} gives another gain than a scan"
                );
                g
            }
            None => self.len2(n as usize, &[]) - self.len2(n as usize, moves),
        }
    }

    /// What a proposal claims: the sites it leaves and takes, the objects it moves and the
    /// nets on them. Resources are numbered sites first, then nets, then objects.
    pub(crate) fn claims(&self, moves: &[Move]) -> Vec<u32> {
        let mut out = Vec::new();
        for mv in moves {
            let o = mv.obj as usize;
            let old = self.occ.entries[self.occ.idx_of[o] as usize];
            self.sites.push(
                &self.occ.segs,
                &mut out,
                self.occ.seg_of[o] as usize,
                old.x,
                old.w,
            );
            self.sites.push(
                &self.occ.segs,
                &mut out,
                mv.to_seg,
                i64::from(mv.to.x),
                mv.to_w,
            );
        }
        let nets_at = self.sites.total;
        let objs_at = nets_at.saturating_add(u32::try_from(self.m.net_count()).unwrap_or(NONE));
        out.extend(
            self.nets_of(moves.iter().map(|mv| mv.obj), false)
                .into_iter()
                .map(|n| nets_at.saturating_add(n)),
        );
        out.extend(moves.iter().map(|mv| objs_at.saturating_add(mv.obj)));
        out
    }

    /// The optimal region of cell `i` (p. 2): the medians of the x series and of the y series
    /// of the bounding boxes of its nets without it, as twice the pin coordinates
    /// `[x_lo, x_hi, y_lo, y_hi]`. `None` when no net of it counts or none has another pin.
    ///
    /// With net weights each box end counts as many times as the weight of its net (the
    /// weighted median), which is where the weighted length of the nets of the cell is least,
    /// by the argument of the paper for one weight (p. 2). With every weight equal it is the
    /// paper's region.
    pub(crate) fn region(&self, i: usize) -> Option<[i64; 4]> {
        let nets = self.nets_of(std::iter::once(u32::try_from(i).unwrap_or(NONE)), false);
        let (mut xs, mut ys): (Ends, Ends) = (Vec::new(), Vec::new());
        for n in nets {
            let (mut x0, mut x1, mut y0, mut y1) = (i64::MAX, i64::MIN, i64::MAX, i64::MIN);
            let mut any = false;
            for p in self.m.nets.row(n as usize) {
                let obj = p.obj as usize;
                if obj == i {
                    continue;
                }
                let [px, py] = self.pin2(obj, p.slot as usize, self.pos[obj], self.orient[obj]);
                x0 = x0.min(px);
                x1 = x1.max(px);
                y0 = y0.min(py);
                y1 = y1.max(py);
                any = true;
            }
            if any {
                let w = self.weight(n as usize);
                xs.extend([(x0, w), (x1, w)]);
                ys.extend([(y0, w), (y1, w)]);
            }
        }
        if xs.is_empty() {
            return None;
        }
        let (x_lo, x_hi) = weighted_median(&mut xs);
        let (y_lo, y_hi) = weighted_median(&mut ys);
        Some([x_lo, x_hi, y_lo, y_hi])
    }

    pub(crate) fn prop(&self, moves: Vec<Move>, gain2: i64, id: u64) -> Prop {
        let claims = self.claims(&moves);
        Prop {
            moves,
            gain2,
            id,
            claims,
        }
    }
}

/// Box ends with the weight of their net.
type Ends = Vec<(i64, i64)>;

/// The median interval of values with integer weights: the smallest value at which the
/// weight at or below it reaches half the total, and the smallest at which it passes half.
/// With every weight 1 and `2k` values these are the `k`-th and the `k + 1`-th value.
fn weighted_median(v: &mut [(i64, i64)]) -> (i64, i64) {
    v.sort_unstable();
    let total: i128 = v.iter().map(|&(_, w)| i128::from(w)).sum();
    let (mut lo, mut hi) = (None, None);
    let mut acc = 0_i128;
    for &(x, w) in v.iter() {
        acc += i128::from(w);
        if lo.is_none() && 2 * acc >= total {
            lo = Some(x);
        }
        if 2 * acc > total {
            hi = Some(x);
            break;
        }
    }
    let last = v.last().map_or(0, |p| p.0);
    (lo.unwrap_or(last), hi.unwrap_or(last))
}

fn ranges(n: usize, grain: usize) -> Vec<(usize, usize)> {
    (0..n.div_ceil(grain))
        .map(|c| (c * grain, ((c + 1) * grain).min(n)))
        .collect()
}

/// A stage of a pass.
#[derive(Copy, Clone, PartialEq, Eq)]
enum Stage {
    /// Independent-set matching.
    Matching,
    /// Global swap.
    Swap,
    /// Local re-ordering.
    Reorder,
}

/// The stages of a pass, in order.
const STAGES: [Stage; 4] = [Stage::Reorder, Stage::Matching, Stage::Swap, Stage::Reorder];

/// What a stage reads about the nets, the same for every stage of a run.
struct Flags<'a> {
    slot_net: &'a [u32],
    net_ok: &'a [bool],
    net_live: &'a [bool],
    weights: Option<&'a [u32]>,
}

/// What a stage did.
struct StageResult {
    evaluated: u64,
    gained: i128,
    /// Proposals that committed.
    won: usize,
    /// Proposals that were made.
    proposed: u64,
    /// Sets of matching left unmatched because of a gain beyond the limit.
    skipped: u64,
    /// Sets of matching that were made.
    made: u64,
    pin_visits: u64,
}

/// One stage: freezes the placement, proposes in parallel, commits what does not conflict and
/// applies it to `at` (positions and orientations), pushing what it overwrote on `undo`.
/// `None` when there is no cell to move.
#[allow(
    clippy::too_many_lines,
    reason = "one function per stage: the frozen state, the proposals and the commit, in order"
)]
fn run_stage(
    m: &PlaceModel,
    knobs: &DpKnobs,
    stage: Stage,
    flags: &Flags<'_>,
    bound: Bound<'_>,
    at: (&mut [Point], &mut [Orient]),
    undo: &mut Vec<(usize, Point, Orient)>,
) -> Result<Option<StageResult>, Diagnostic> {
    let (pos, orient) = at;
    let occ = Occ::build(m, &*pos, &*orient);
    if occ.cells.is_empty() {
        return Ok(None);
    }
    let window = usize::try_from(knobs.window).unwrap_or(3);
    let perms = reorder::permutations(window);
    let cap = u64::try_from(knobs.candidates).unwrap_or(1);
    let sites = Sites::new(&occ.segs);
    let visits = AtomicU64::new(0);
    // The box of every net that is left out of the claims, once per stage.
    let boxes: Vec<Option<NetBox>> = {
        let tmp = Sh {
            bound,
            m,
            pos: &*pos,
            orient: &*orient,
            occ: &occ,
            sites: &sites,
            slot_net: flags.slot_net,
            net_ok: flags.net_ok,
            net_live: flags.net_live,
            boxes: &[],
            weights: flags.weights,
            visits: &visits,
        };
        (0..m.net_count())
            .map(|n| (flags.net_live[n] && !flags.net_ok[n]).then(|| tmp.net_box(n)))
            .collect()
    };
    let sh = Sh {
        bound,
        m,
        pos: &*pos,
        orient: &*orient,
        occ: &occ,
        sites: &sites,
        slot_net: flags.slot_net,
        net_ok: flags.net_ok,
        net_live: flags.net_live,
        boxes: &boxes,
        weights: flags.weights,
        visits: &visits,
    };
    let mut props: Vec<Prop> = Vec::new();
    let mut evaluated = 0_u64;
    let mut skipped = 0_u64;
    let mut made = 0_u64;
    match stage {
        Stage::Matching => {
            let size = usize::try_from(knobs.ism_size).unwrap_or(2);
            let window = i64::from(m.rows.height).saturating_mul(knobs.ism_window);
            let sets = ism::build_sets(&sh, size, window);
            made = sets.len() as u64;
            let parts = try_map(&ranges(sets.len(), ISM_GRAIN), |_, &(a, b)| {
                let mut out = Vec::new();
                let mut evals = 0_u64;
                let mut skips = 0_u64;
                for set in &sets[a..b] {
                    match ism::propose(&sh, set, size, &mut evals)? {
                        ism::Outcome::Proposal(p) => out.push(p),
                        ism::Outcome::Skipped => skips += 1,
                        ism::Outcome::None => {}
                    }
                }
                Ok((out, evals, skips))
            })?;
            for (p, e, k) in parts {
                props.extend(p);
                evaluated += e;
                skipped += k;
            }
        }
        Stage::Swap => {
            let parts = try_map(&ranges(occ.cells.len(), GRAIN), |_, &(a, b)| {
                let mut out = Vec::new();
                let mut evals = 0_u64;
                for &i in &occ.cells[a..b] {
                    if let Some(p) = swap::propose(&sh, i as usize, cap, &mut evals) {
                        out.push(p);
                    }
                }
                Ok((out, evals))
            })?;
            for (p, e) in parts {
                props.extend(p);
                evaluated += e;
            }
        }
        Stage::Reorder => {
            let parts = try_map(&ranges(occ.segs.len(), SEG_GRAIN), |_, &(a, b)| {
                let mut out = Vec::new();
                let mut evals = 0_u64;
                for s in a..b {
                    reorder::propose(&sh, s, window, &perms, &mut evals, &mut out);
                }
                Ok((out, evals))
            })?;
            for (p, e) in parts {
                props.extend(p);
                evaluated += e;
            }
        }
    }
    // The searches avoid a place outside the bound; this holds for every stage whatever they do.
    props.retain(|p| bound.allows_all(&p.moves));
    let pin_visits = visits.load(Ordering::Relaxed);
    let proposed = props.len() as u64;
    let resources = (sites.total as usize)
        .saturating_add(m.net_count())
        .saturating_add(m.objs.len());
    let keyed: Vec<(CommitKey, Prop)> = props
        .into_iter()
        .map(|p| {
            (
                CommitKey {
                    priority: -p.gain2,
                    id: p.id,
                },
                p,
            )
        })
        .collect();
    let round = commit_round(keyed, resources, |p| &p.claims)?;
    let mut gained = 0_i128;
    for p in &round.won {
        gained += i128::from(p.gain2);
        for mv in &p.moves {
            let o = mv.obj as usize;
            undo.push((o, pos[o], orient[o]));
            pos[o] = mv.to;
            orient[o] = mv.orient;
        }
    }
    Ok(Some(StageResult {
        evaluated,
        gained,
        won: round.won.len(),
        proposed,
        skipped,
        made,
        pin_visits,
    }))
}

/// Improves a legal placement by global swap and local re-ordering, and returns the positions
/// and orientations of all objects and what was done.
///
/// `legal` has one lower-left corner per object; the orientations are those of the model. The
/// input must pass `check`. Fixed objects, tall movable objects and every cell that no move
/// improves keep their place. The result passes `check`.
///
/// A pass proposes moves in parallel and commits those that do not conflict (see the module
/// docs). The run stops after `rounds` passes, or after a pass that gains less than `min_gain`
/// of the wirelength at its start, or when no move has a gain. The result depends only on the
/// input, not on the number of threads. `Job::charge` is called once per pass with the number
/// of candidates that were evaluated.
///
/// # Errors
/// `PLC0703` for a knob out of range, `PLC0701` when `legal` is not legal, `PLC0702` when the
/// result is not (an error in the engine), `KRN0003` when `job` is cancelled and `KRN0002`
/// when its budget is spent.
///
/// # Panics
/// Panics when `legal` does not have one entry per object.
pub fn detailed(
    m: &PlaceModel,
    legal: &[Point],
    knobs: &DpKnobs,
    job: &Job,
) -> Result<(Vec<Point>, Vec<Orient>, DpStats), Diagnostic> {
    detailed_weighted(m, legal, knobs, None, job)
}

/// [`detailed`] with net weights: the gain of a move is the weighted change of the length of
/// its nets, `sum w(n) dL(n)`, with `weights[n]` in units of [`WEIGHT_ONE`] (one per net, from
/// `WEIGHT_ONE` to [`WEIGHT_MAX`]), and the optimal region of global swap is the weighted
/// median. The passes, the rollback of a pass that made the objective worse and the stop rule
/// `min_gain` read the weighted length; `DpStats::round_hpwl_dbu` and `gain_dbu` stay the real
/// wirelength. `None` is [`detailed`]; every weight equal gives the same placement.
///
/// # Errors
/// As [`detailed`].
///
/// # Panics
/// Panics when `legal` does not have one entry per object, or `weights` one entry per net or
/// an entry outside `WEIGHT_ONE..=WEIGHT_MAX`.
#[allow(
    clippy::too_many_lines,
    clippy::cast_precision_loss,
    reason = "one loop over the passes, kept in order; counts and lengths for reporting"
)]
pub fn detailed_weighted(
    m: &PlaceModel,
    legal: &[Point],
    knobs: &DpKnobs,
    weights: Option<&[u32]>,
    job: &Job,
) -> Result<(Vec<Point>, Vec<Orient>, DpStats), Diagnostic> {
    if let Some(w) = weights {
        assert!(w.len() == m.net_count(), "one weight per net");
        assert!(
            w.iter().all(|&v| (WEIGHT_ONE..=WEIGHT_MAX).contains(&v)),
            "net weights from WEIGHT_ONE to WEIGHT_MAX"
        );
    }
    let objs = &m.objs;
    assert!(legal.len() == objs.len(), "one position per object");
    knobs.check()?;
    job.check()?;
    let mut orient = objs.orient.clone();
    let mut pos: Vec<Point> = (0..objs.len())
        .map(|i| {
            if objs.movable[i] {
                legal[i]
            } else {
                objs.at[i]
            }
        })
        .collect();
    let report = check(m, &pos, &orient);
    if !report.is_legal() {
        return Err(Diagnostic::new(
            DP_INPUT_NOT_LEGAL,
            format!(
                "the placement is not legal: {}; run place.legalize first",
                report.summary()
            ),
        ));
    }

    // The net of each pin slot, and the nets that count.
    let mut slot_net = vec![NONE; m.pin_c2.len()];
    let mut net_ok = vec![false; m.net_count()];
    let mut net_live = vec![false; m.net_count()];
    let mut left_out = false;
    #[allow(
        clippy::needless_range_loop,
        reason = "n also indexes the model's nets"
    )]
    for n in 0..m.net_count() {
        let pins = m.nets.row(n);
        let small = i64::try_from(pins.len()).is_ok_and(|d| d <= knobs.net_degree_max);
        net_live[n] = pins.len() >= 2;
        net_ok[n] = pins.len() >= 2 && small;
        left_out |= !small;
        for p in pins {
            slot_net[p.slot as usize] = u32::try_from(n).unwrap_or(NONE);
        }
    }
    let flags = Flags {
        slot_net: &slot_net,
        net_ok: &net_ok,
        net_live: &net_live,
        weights,
    };
    // The objective (twice the length, each net times its weight) and twice the wirelength,
    // from one pass over the nets.
    let measure = |pos: &[Point], orient: &[Orient]| -> (i128, i64) {
        let per = hpwl_per_net(m, pos, orient);
        let wire: i64 = per.iter().sum();
        let obj = match weights {
            None => i128::from(wire),
            Some(w) => per
                .iter()
                .zip(w)
                .map(|(&l, &w)| i128::from(l) * i128::from(w))
                .sum(),
        };
        (obj, wire)
    };
    let unit: f64 = if weights.is_some() {
        2.0 * f64::from(WEIGHT_ONE)
    } else {
        2.0
    };
    let start = pos.clone();
    let row = i64::from(m.rows.height);
    let bound = Bound {
        start: &start,
        dx: if knobs.max_displacement_x == 0 {
            i64::MAX
        } else {
            knobs.max_displacement_x.saturating_mul(row)
        },
        dy: if knobs.max_displacement_y == 0 {
            i64::MAX
        } else {
            knobs.max_displacement_y.saturating_mul(row)
        },
        ignore: hooks::ignore_bound(),
    };
    let (start_len, start_wire) = measure(&pos, &orient);
    let mut len = start_len;
    let mut wire = start_wire;
    let mut stats = DpStats::default();
    'rounds: for _ in 0..knobs.rounds {
        job.check()?;
        // The stages of a pass, each from the placement the one before left: local
        // re-ordering, independent-set matching, global swap and local re-ordering, the order
        // of ABCDPlace (section VI-D, p. 9).
        let mut evaluated = 0_u64;
        let mut gained = 0_i128;
        let mut won = 0_usize;
        let mut undo: Vec<(usize, Point, Orient)> = Vec::new();
        for stage in STAGES {
            let on = match stage {
                Stage::Matching => knobs.ism,
                Stage::Swap => knobs.swap,
                Stage::Reorder => knobs.reorder,
            };
            if !on {
                continue;
            }
            let Some(r) = run_stage(
                m,
                knobs,
                stage,
                &flags,
                bound,
                (&mut pos[..], &mut orient[..]),
                &mut undo,
            )?
            else {
                break 'rounds;
            };
            evaluated += r.evaluated;
            gained += r.gained;
            won += r.won;
            stats.pin_visits += r.pin_visits;
            if stage == Stage::Matching {
                stats.sets += r.proposed;
                stats.sets_won += r.won as u64;
                stats.sets_skipped += r.skipped;
                stats.sets_made += r.made;
            }
        }
        job.charge(evaluated)?;
        stats.rounds += 1;
        let before = len;
        let (after, after_wire) = measure(&pos, &orient);
        debug_assert!(
            left_out || after == before - gained,
            "every committed gain is exact"
        );
        // Nets left out of the claims can make the sum of the gains differ from the real
        // change; a pass that made the objective worse is rolled back and ends the run.
        if after > before {
            for &(o, p, r) in undo.iter().rev() {
                pos[o] = p;
                orient[o] = r;
            }
            stats.round_hpwl_dbu.push(wire as f64 / 2.0);
            break;
        }
        len = after;
        wire = after_wire;
        stats.moves += undo.len() as u64;
        stats.committed_gain_dbu += gained as f64 / unit;
        stats.round_hpwl_dbu.push(wire as f64 / 2.0);
        if ((before - len) as f64) < knobs.min_gain * before as f64 || won == 0 {
            break;
        }
    }
    stats.gain_dbu = (start_wire - wire) as f64 / 2.0;
    stats.weighted_gain_dbu = (start_len - len) as f64 / unit;
    verify(m, &pos, &orient)?;
    Ok((pos, orient, stats))
}

/// The note `PLC0752` for `skipped` sets that matching left unmatched, if there are any.
#[must_use]
pub fn skipped_note(skipped: u64) -> Option<Diagnostic> {
    (skipped > 0).then(|| {
        Diagnostic::new(
            crate::codes::ISM_SETS_SKIPPED,
            format!(
                "{skipped} independent sets were left unmatched because a gain was beyond the limit"
            ),
        )
    })
}

/// Checks the result of detailed placement with [`check`].
///
/// # Errors
/// `PLC0702` with the count of each kind of violation and the first one when `check` reports
/// any. `detailed` calls this on its result; for a legal input it cannot fail, so it guards
/// against an error in the engine.
pub fn verify(m: &PlaceModel, pos: &[Point], orient: &[Orient]) -> Result<(), Diagnostic> {
    let report = check(m, pos, orient);
    if report.is_legal() {
        return Ok(());
    }
    Err(Diagnostic::new(
        DP_ILLEGAL_RESULT,
        format!("the detailed placement is not legal: {}", report.summary()),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(x_lo: i64, x_hi: i64) -> Seg {
        Seg {
            y: 0,
            x_lo,
            x_hi,
            pitch: 2,
            orient: Orient::N,
        }
    }

    #[test]
    fn skipped_sets_give_one_note_with_the_count() {
        assert!(skipped_note(0).is_none());
        let n = skipped_note(3).unwrap();
        assert_eq!(n.code().as_str(), "PLC0752");
        assert_eq!(
            n.message,
            "3 independent sets were left unmatched because a gain was beyond the limit"
        );
        assert_eq!(n.code().severity(), Some(sc_api::diag::Severity::Note));
    }

    #[test]
    fn range_and_pick_stay_on_sites_inside_the_slot() {
        // Sites at 1, 3, 5, ... A cell of width 3 in the slot [4, 12): the first site at or
        // above 4 is 5; the last start with the end at or below 12 is 9 (9 + 3 = 12).
        let s = seg(1, 31);
        assert_eq!(s.range(4, 12, 3), Some((5, 9)));
        // Too narrow: 5 + 3 > 7.
        assert_eq!(s.range(4, 7, 3), None);
        // A wish between sites rounds down; outside the range it is clamped.
        assert_eq!(s.pick(5, 9, 8), 7);
        assert_eq!(s.pick(5, 9, 0), 5);
        assert_eq!(s.pick(5, 9, 100), 9);
        assert_eq!(s.sites_of(3), 4);
        assert_eq!(s.sites_of(4), 4);
    }

    #[test]
    fn a_huge_row_is_numbered_in_groups_of_sites() {
        // 1.6 billion sites do not fit 2^30 resources: groups of 2 sites. The claim of a
        // footprint covers the group of every site in it.
        let big = Seg {
            y: 0,
            x_lo: 0,
            x_hi: 1_600_000_000,
            pitch: 1,
            orient: Orient::N,
        };
        let sites = Sites::new(&[big, seg(0, 10)]);
        assert_eq!(sites.shift, 1);
        assert_eq!(sites.total, 800_000_003);
        assert!(u64::from(sites.total) <= SITE_RESOURCES_MAX);
        let mut out = Vec::new();
        sites.push(&[big, seg(0, 10)], &mut out, 0, 5, 4);
        // Sites 5, 6, 7, 8 are in groups 2, 3 and 4.
        assert_eq!(out, [2, 3, 4]);
        // The second segment starts after the first one's groups.
        let mut out = Vec::new();
        sites.push(&[big, seg(0, 10)], &mut out, 1, 0, 2);
        assert_eq!(out, [sites.off[1]]);
        // A small design has one resource per site.
        let small = Sites::new(&[seg(0, 10), seg(0, 20)]);
        assert_eq!((small.shift, small.total), (0, 15));
    }
}
