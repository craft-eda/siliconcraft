//! Placement-aware reorder of the scan chains: rebalance, order, rewire.
//!
//! Runs on a flat, placed design with a scan record. The distance of a link is the Manhattan
//! distance from the scan out pin of a cell to the scan in pin of the next; the scan wirelength
//! of a chain is the sum over its links, with the scan in port at the start and the scan out
//! port at the end.
//!
//! 1. **Rebalance** (`ReorderOpts::rebalance`), per group of chains that share a partition and an
//!    edge: the free cells of the group are cut into clusters by position (recursive bisection
//!    by cell count along the longer side of the box, so every cluster has the size of the
//!    chain it goes to), and each cluster is assigned to a chain of its size by the Hungarian
//!    method (`pathfinding::kuhn_munkres_min`, the assignment solver of `sc-place` and
//!    `sc-pins`) on the distance of its centre to the scan in and scan out ports. The lengths of
//!    the chains do not change. A group keeps its chains unless the rebalanced chains are
//!    shorter in total; a cell never leaves its group.
//! 2. **Order**, per chain: a nearest neighbour path from the scan in end (Hirech et al.), then
//!    2-opt and Or-opt moves on a candidate list of the 8 nearest cells (Gupta et al.), first
//!    improvement, with a queue of cells to look at (the don't look bits). The search measures
//!    the distance between cell centres (the middle of the scan in and scan out pins), which is
//!    symmetric; a chain takes the new order only when its exact wirelength (scan out pin to scan
//!    in pin) is shorter than before. A fixed cell (a falling-edge cell in front of the rising
//!    cells, the cell before a shared scan out) keeps its place; the free cells between two
//!    fixed cells, or between a fixed cell and an end, form a path of their own with the fixed
//!    cells as anchors.
//! 3. **Rewire**: for every cell whose predecessor changed, the scan in pin takes the net of the
//!    scan out pin of its new predecessor (the first cell: the net of the scan in port), the scan
//!    out port moves to the net of the new last cell, buffers that no longer drive anything are
//!    removed with their nets, and the record is written in the same transaction.
//!
//! Neighbour lists come from an R-tree (`rstar`, as in `sc-cts` and `sc-route`) by Euclidean
//! distance, an approximation of the Manhattan distance that only ranks the candidates; moves
//! are judged by the exact Manhattan delta. A search on crates.io found no maintained crate that
//! fits (`travelling_salesman` and `tsp-ils` are matrix or closed-tour solvers with no fixed
//! ends or anchors, and no determinism guarantee), so the search is here, about 250 lines.
//!
//! # Scale
//!
//! The tables are flat: the record is read once (serial, the size of the record) and each cell
//! gets its two pin points in parallel. The rebalance runs per group, the order per chain, both
//! with `try_map_costed` (cost: cells times the candidate list and the sort; the cost is only a
//! sort key). Every array of a task is sized by its own chain or group (a dense local index),
//! never by the design. Memory: threads times the largest chain (its R-tree, candidate list and
//! path, about 150 bytes a cell) or group. The rebalance of a group is one task whose bisection is parallel inside (level by level, see `bisect`); the assignment of each size class is serial (cubic in the chains of that size, small next to the cells). One chain is one task: its nearest neighbour path is
//! inherently ordered, so a design with one chain per domain is serial in its largest chain; the
//! way out is `dft.chains` (more chains) or windows of one path. The serial part is the
//! rewire: one edit per link whose predecessor changed (edit-sized); the record read and the
//! group decisions (one comparison per chain) are small next to the chains. The buffers on the old links are found by a walk back from
//! each changed scan in pin through single input buffers (small), and the loads of the nets on
//! those walks (the link nets, never the instances of the module) are counted by one parallel
//! read of the net column of the pin table (`dead_buffers`).
//!
//! The result is the same at any thread count: groups and chains are in record order, results
//! are placed by index, and every tie breaks by cell index.

#![allow(
    clippy::many_single_char_names,
    reason = "points a and b, nodes i and j, axes and the like, as in the shift proof"
)]
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_possible_wrap,
    reason = "cell and node indices are below 2^32 (the design rows are 32 bit and the model refuses more), coordinates are far below 2^53 and the cluster centre is a mean of coordinates"
)]

use std::collections::{BTreeSet, HashMap, VecDeque};

use craft_api::diag::Diagnostic;
use craft_core::geom::manhattan2;
use craft_core::id::{InstId, NetId, PinId, PortId};
use craft_db::library::{FnVar, Function, Master, PinDirection, PinUse};
use craft_db::pin_point::NoPoint;
use craft_db::{Design, LibSet, Txn};
use pathfinding::kuhn_munkres::kuhn_munkres_min;
use pathfinding::matrix::Matrix;
use rstar::RTree;
use rstar::primitives::GeomWithData;

use crate::codes::{
    BUFFERS_REMOVED, CELL_TWICE, CELL_UNPLACED, CHAIN_CELL_GONE, CHAIN_KEPT, CHAIN_PIN_GONE,
    CHAIN_PIN_OPEN, INTERNAL, NO_LIBRARY, NO_TOP, NOT_FLAT, PIN_NO_SHAPES, PORT_UNPLACED,
    first_names,
};
use crate::record::{Chain, ChainCell, Edge, GONE, ScanEnd, ScanRecord};
use sc_netlist_logic::model::{Drv, Model};

/// The nearest cells that a move looks at.
pub const NEIGHBOURS: usize = 8;
/// The longest stretch of a path that one move shifts.
const MAX_SHIFT: usize = 50_000;
/// The deepest chain of buffers walked back from a scan in pin.
const MAX_BUFFERS: usize = 64;
/// The names a message lists.
const SHOWN: usize = 5;
/// Rows of the pin table one task counts loads in.
const CHUNK: usize = 1 << 15;

type P = [i64; 2];

/// What the reorder does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReorderOpts {
    /// Cut the free cells of a group into clusters by position and assign them to its chains.
    pub rebalance: bool,
    /// The candidate list length of the order search.
    pub neighbours: usize,
}

impl Default for ReorderOpts {
    fn default() -> ReorderOpts {
        ReorderOpts {
            rebalance: true,
            neighbours: NEIGHBOURS,
        }
    }
}

/// The wirelength of a chain before and after.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChainStat {
    /// The chain name.
    pub name: String,
    /// The scan wirelength before, in database units.
    pub before_dbu: u64,
    /// The scan wirelength after, in database units.
    pub after_dbu: u64,
    /// The cells of the chain in a different place than before.
    pub changed: bool,
    /// The cells that came from another chain.
    pub moved_in: usize,
}

/// How a scan in pin gets its data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// The scan out pin of the previous cell.
    So(PinId),
    /// The scan in port of the chain.
    Port(PortId),
}

/// A scan in pin that is reconnected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rewire {
    /// The scan in pin.
    pub si: PinId,
    /// The source of its new net.
    pub from: Source,
}

/// What the reorder found and will do.
#[derive(Clone, Debug)]
pub struct ReorderPlan {
    /// The cells of each chain in the new order, in record order.
    pub chains: Vec<Vec<ChainCell>>,
    /// The scan wirelength of the record, in nanometres.
    pub wirelength_before_nm: u64,
    /// The scan wirelength of the new order, in nanometres.
    pub wirelength_after_nm: u64,
    /// The same, in database units.
    pub wirelength_before_dbu: u64,
    /// The same, in database units.
    pub wirelength_after_dbu: u64,
    /// The buffers that drive nothing after the rewire.
    pub removed_buffers: Vec<InstId>,
    /// The nets of the removed buffers.
    pub dead_nets: Vec<NetId>,
    /// The scan in pins that are reconnected.
    pub rewires: Vec<Rewire>,
    /// Scan out ports that move to the net of a new last cell: the port and the scan out pin.
    pub port_moves: Vec<(PortId, PinId)>,
    /// Per chain.
    pub stats: Vec<ChainStat>,
    /// The groups of chains (partition and edge).
    pub groups: usize,
    /// The groups whose cells were rebalanced.
    pub rebalanced: usize,
    /// The cells that moved to another chain.
    pub cells_moved: usize,
    /// The chains that keep their order.
    pub kept: usize,
    /// The notes.
    pub notes: Vec<Diagnostic>,
}

/// One chain cell with its points: scan in pin, scan out pin and the doubled middle.
#[derive(Clone, Copy)]
struct Cell {
    si: P,
    so: P,
    mid: P,
    fixed: bool,
}

struct Info {
    off: usize,
    len: usize,
    in_pt: Option<P>,
    out_pt: Option<P>,
}
fn dbl(p: P) -> P {
    [p[0] * 2, p[1] * 2]
}

/// The exact scan wirelength of `order` (global cell ids) between the end points.
fn wirelength(order: &[u32], cells: &[Cell], in_pt: Option<P>, out_pt: Option<P>) -> u64 {
    let mut total = 0i64;
    if let (Some(p), Some(&c)) = (in_pt, order.first()) {
        total += manhattan2(p, cells[c as usize].si);
    }
    for w in order.windows(2) {
        total += manhattan2(cells[w[0] as usize].so, cells[w[1] as usize].si);
    }
    if let (Some(p), Some(&c)) = (out_pt, order.last()) {
        total += manhattan2(cells[c as usize].so, p);
    }
    total.unsigned_abs()
}

// The order search ---------------------------------------------------------------------------

/// The state of the local search on one path between two anchors. Node 0 is the anchor before,
/// node `m + 1` the anchor after, nodes `1..=m` the cells.
struct Search {
    np: Vec<P>,
    free_a: bool,
    free_z: bool,
    t: Vec<u32>,
    pos: Vec<u32>,
    neigh: Vec<Vec<u32>>,
    m: usize,
}

impl Search {
    fn d(&self, i: u32, j: u32) -> i64 {
        let last = self.m as u32 + 1;
        if (self.free_a && (i == 0 || j == 0)) || (self.free_z && (i == last || j == last)) {
            return 0;
        }
        manhattan2(self.np[i as usize], self.np[j as usize])
    }

    fn at(&self, i: usize) -> u32 {
        self.t[i]
    }

    fn reverse(&mut self, lo: usize, hi: usize) {
        self.t[lo..=hi].reverse();
        for i in lo..=hi {
            self.pos[self.t[i] as usize] = i as u32;
        }
    }

    /// 2-opt on the edges next to `a`. The nodes touched when a move was made.
    fn two_opt(&mut self, a: u32) -> Option<[u32; 4]> {
        let i = self.pos[a as usize] as usize;
        for succ in [true, false] {
            let b = if succ { self.at(i + 1) } else { self.at(i - 1) };
            let dab = self.d(a, b);
            for ci in 0..self.neigh[a as usize].len() {
                let c = self.neigh[a as usize][ci];
                let dac = self.d(a, c);
                if dac >= dab || c == b {
                    continue;
                }
                let j = self.pos[c as usize] as usize;
                let dn = if succ { self.at(j + 1) } else { self.at(j - 1) };
                if dn == a {
                    continue;
                }
                let delta = dac + self.d(b, dn) - dab - self.d(c, dn);
                if delta >= 0 {
                    continue;
                }
                let (lo, hi) = match (succ, i < j) {
                    (true, true) => (i + 1, j),
                    (true, false) => (j + 1, i),
                    (false, true) => (i, j - 1),
                    (false, false) => (j, i - 1),
                };
                if hi - lo >= MAX_SHIFT {
                    continue;
                }
                self.reverse(lo, hi);
                return Some([a, b, c, dn]);
            }
        }
        None
    }

    /// Or-opt: moves a segment of up to three cells that starts at `a` next to a candidate.
    #[allow(clippy::too_many_lines, reason = "one move in its steps")]
    fn or_opt(&mut self, a: u32) -> Option<Vec<u32>> {
        let i = self.pos[a as usize] as usize;
        for l in 1..=3usize {
            if i + l > self.m + 1 {
                break;
            }
            let (p, s0, sl, n) = (
                self.at(i - 1),
                self.at(i),
                self.at(i + l - 1),
                self.at(i + l),
            );
            let gain = self.d(p, s0) + self.d(sl, n) - self.d(p, n);
            if gain <= 0 {
                continue;
            }
            for e in [s0, sl] {
                for ci in 0..self.neigh[e as usize].len() {
                    let c = self.neigh[e as usize][ci];
                    let j = self.pos[c as usize] as usize;
                    if (i..i + l).contains(&j) {
                        continue;
                    }
                    for pu in [j, j - 1] {
                        let (u, v) = (self.at(pu), self.at(pu + 1));
                        if (i..i + l).contains(&pu) || (i..i + l).contains(&(pu + 1)) {
                            continue;
                        }
                        let base = self.d(u, v);
                        let fwd = self.d(u, s0) + self.d(sl, v) - base;
                        let rev = self.d(u, sl) + self.d(s0, v) - base;
                        let (cost, reversed) = if rev < fwd { (rev, true) } else { (fwd, false) };
                        if gain - cost <= 0 {
                            continue;
                        }
                        let (lo, hi) = if pu > i { (i, pu) } else { (pu + 1, i + l - 1) };
                        if hi - lo >= MAX_SHIFT {
                            continue;
                        }
                        if pu > i {
                            self.t[lo..=hi].rotate_left(l);
                            if reversed {
                                self.t[hi + 1 - l..=hi].reverse();
                            }
                        } else {
                            self.t[lo..=hi].rotate_right(l);
                            if reversed {
                                self.t[lo..lo + l].reverse();
                            }
                        }
                        for k in lo..=hi {
                            self.pos[self.t[k] as usize] = k as u32;
                        }
                        return Some(vec![p, n, s0, sl, u, v]);
                    }
                }
            }
        }
        None
    }
}

/// The visiting order of the points `pts` (doubled coordinates) as a path from `a` to `z`; an
/// absent anchor is a free end. Indices into `pts`.
fn order_run(pts: &[P], a: Option<P>, z: Option<P>, k: usize) -> Vec<u32> {
    let m = pts.len();
    if m <= 1 {
        return (0..m as u32).collect();
    }
    // Nearest neighbour from `a`; with only `z` the path is built from `z` and reversed.
    let (start, backwards) = match (a, z) {
        (Some(a), _) => (a, false),
        (None, Some(z)) => (z, true),
        (None, None) => {
            let first = (0..m)
                .min_by_key(|&i| (pts[i][0], pts[i][1], i))
                .unwrap_or(0);
            (pts[first], false)
        }
    };
    let elem = |i: usize| GeomWithData::new([pts[i][0] as f64, pts[i][1] as f64], i as u32);
    let mut tree = RTree::bulk_load((0..m).map(elem).collect());
    let mut neigh: Vec<Vec<u32>> = vec![Vec::new(); m + 2];
    for (i, p) in pts.iter().enumerate() {
        let q = [p[0] as f64, p[1] as f64];
        let mut near: Vec<(i64, u32)> = tree
            .nearest_neighbor_iter(q)
            .filter(|e| e.data as usize != i)
            .take(k)
            .map(|e| (manhattan2(*p, pts[e.data as usize]), e.data))
            .collect();
        near.sort_unstable();
        neigh[i + 1] = near.into_iter().map(|(_, c)| c + 1).collect();
    }
    let mut path: Vec<u32> = Vec::with_capacity(m);
    let mut cur = [start[0] as f64, start[1] as f64];
    while let Some(e) = tree.nearest_neighbor(cur).copied() {
        tree.remove(&e);
        path.push(e.data);
        cur = *e.geom();
    }
    if backwards {
        path.reverse();
    }
    let mut np: Vec<P> = Vec::with_capacity(m + 2);
    np.push(a.unwrap_or([0, 0]));
    np.extend_from_slice(pts);
    np.push(z.unwrap_or([0, 0]));
    let mut t: Vec<u32> = Vec::with_capacity(m + 2);
    t.push(0);
    t.extend(path.iter().map(|&c| c + 1));
    t.push(m as u32 + 1);
    let mut pos = vec![0u32; m + 2];
    for (i, &n) in t.iter().enumerate() {
        pos[n as usize] = i as u32;
    }
    let mut s = Search {
        np,
        free_a: a.is_none(),
        free_z: z.is_none(),
        t,
        pos,
        neigh,
        m,
    };
    let mut queue: VecDeque<u32> = (1..=m).map(|i| s.at(i)).collect();
    let mut queued = vec![true; m + 2];
    let mut budget = 100 * m + 1000;
    while let Some(a) = queue.pop_front() {
        queued[a as usize] = false;
        if budget == 0 {
            break;
        }
        let touched: Vec<u32> = if let Some(t) = s.two_opt(a) {
            t.to_vec()
        } else if let Some(t) = s.or_opt(a) {
            t
        } else {
            continue;
        };
        budget -= 1;
        for n in touched.into_iter().chain([a]) {
            if (1..=m as u32).contains(&n) && !queued[n as usize] {
                queued[n as usize] = true;
                queue.push_back(n);
            }
        }
    }
    s.t[1..=m].iter().map(|&n| n - 1).collect()
}

/// The new order of the cells `members` (global ids): the fixed cells stay, each run of free
/// cells between two fixed cells (or an end) is ordered as a path between them.
fn order_chain(members: &[u32], cells: &[Cell], inf: &Info, k: usize) -> Vec<u32> {
    let mut out: Vec<u32> = Vec::with_capacity(members.len());
    let mut anchor = inf.in_pt.map(dbl);
    let mut i = 0;
    while i < members.len() {
        let c = members[i];
        if cells[c as usize].fixed {
            out.push(c);
            anchor = Some(cells[c as usize].mid);
            i += 1;
            continue;
        }
        let mut j = i;
        while j < members.len() && !cells[members[j] as usize].fixed {
            j += 1;
        }
        let z = if j < members.len() {
            Some(cells[members[j] as usize].mid)
        } else {
            inf.out_pt.map(dbl)
        };
        let pts: Vec<P> = members[i..j]
            .iter()
            .map(|&c| cells[c as usize].mid)
            .collect();
        out.extend(
            order_run(&pts, anchor, z, k)
                .into_iter()
                .map(|l| members[i + l as usize]),
        );
        i = j;
    }
    out
}

// The rebalance ------------------------------------------------------------------------------

/// Cuts `items` into clusters of the given `sizes`, in size order, by recursive bisection along
/// the longer side of the box. The recursion runs level by level: every block of a level is cut
/// in one parallel task (`craft_kernel::map_range`, results in block order) and the sort of a block
/// is the parallel stable sort of `craft_kernel`, so the top levels, which have few blocks, are
/// parallel in their sort, and the lower levels in their blocks. The result does not depend on
/// the thread count: the sort keys are unique (the cell id is the last key) and blocks stay in
/// order. Memory: the items of the group are copied once per level in flight (two copies, 24
/// bytes an item), so it is bounded by the free cells of the largest group.
fn bisect(items: Vec<(u32, P)>, sizes: &[usize]) -> Vec<Vec<(u32, P)>> {
    /// A block of items that is cut into the clusters `lo..hi` (indices into the sizes).
    struct Block {
        items: Vec<(u32, P)>,
        lo: usize,
        hi: usize,
    }
    let mut blocks = vec![Block {
        items,
        lo: 0,
        hi: sizes.len(),
    }];
    while blocks.iter().any(|b| b.hi - b.lo > 1) {
        let halves: Vec<Vec<Block>> = craft_kernel::map_range(blocks.len(), |i| {
            let b = &blocks[i];
            if b.hi - b.lo == 1 {
                return vec![Block {
                    items: b.items.clone(),
                    lo: b.lo,
                    hi: b.hi,
                }];
            }
            let mid = b.lo + (b.hi - b.lo) / 2;
            let left: usize = sizes[b.lo..mid].iter().sum();
            let (mut lo, mut hi) = ([i64::MAX; 2], [i64::MIN; 2]);
            for (_, p) in &b.items {
                for a in 0..2 {
                    lo[a] = lo[a].min(p[a]);
                    hi[a] = hi[a].max(p[a]);
                }
            }
            let ax = usize::from(hi[1] - lo[1] > hi[0] - lo[0]);
            let mut v = b.items.clone();
            craft_kernel::sort_by_key(&mut v, |(id, p)| (p[ax], p[1 - ax], *id));
            let right = v.split_off(left);
            vec![
                Block {
                    items: v,
                    lo: b.lo,
                    hi: mid,
                },
                Block {
                    items: right,
                    lo: mid,
                    hi: b.hi,
                },
            ]
        });
        blocks = halves.into_iter().flatten().collect();
    }
    blocks.into_iter().map(|b| b.items).collect()
}

/// The new members of the chains of a group (global ids, aligned with `group`), or `None` when
/// fewer than two chains can exchange cells.
fn rebalance(
    group: &[usize],
    members: &[Vec<u32>],
    cells: &[Cell],
    infos: &[Info],
) -> Option<Vec<Vec<u32>>> {
    // A chain takes part when its fixed cells are only at its ends.
    struct Part {
        g: usize,
        lo: usize,
        hi: usize,
    }
    let mut pool: Vec<Part> = Vec::new();
    for (g, &c) in group.iter().enumerate() {
        let m = &members[c];
        let free: Vec<usize> = (0..m.len())
            .filter(|&i| !cells[m[i] as usize].fixed)
            .collect();
        let (Some(&lo), Some(&hi)) = (free.first(), free.last()) else {
            continue;
        };
        if hi - lo + 1 == free.len() {
            pool.push(Part { g, lo, hi });
        }
    }
    if pool.len() < 2 {
        return None;
    }
    let sizes: Vec<usize> = pool.iter().map(|p| p.hi - p.lo + 1).collect();
    let mut items: Vec<(u32, P)> = Vec::new();
    for p in &pool {
        for &id in &members[group[p.g]][p.lo..=p.hi] {
            items.push((id, cells[id as usize].mid));
        }
    }
    craft_kernel::sort_by_key(&mut items, |(id, _)| *id);
    let clusters = bisect(items, &sizes);
    let centre = |cl: &[(u32, P)]| -> P {
        let n = cl.len() as i128;
        let s = cl.iter().fold([0i128; 2], |a, (_, p)| {
            [a[0] + i128::from(p[0]), a[1] + i128::from(p[1])]
        });
        [(s[0] / n) as i64, (s[1] / n) as i64]
    };
    // Cluster p has the size of pool chain p; the assignment runs among equal sizes.
    let mut assign = vec![0usize; pool.len()];
    let mut seen: BTreeSet<usize> = BTreeSet::new();
    for &s in &sizes {
        if !seen.insert(s) {
            continue;
        }
        let ids: Vec<usize> = (0..pool.len()).filter(|&i| sizes[i] == s).collect();
        let centres: Vec<P> = ids.iter().map(|&i| centre(&clusters[i])).collect();
        let cost = Matrix::from_fn(ids.len(), ids.len(), |(r, q)| {
            let cen = centres[r];
            let inf = &infos[group[pool[ids[q]].g]];
            inf.in_pt.map_or(0, |p| manhattan2(dbl(p), cen))
                + inf.out_pt.map_or(0, |p| manhattan2(cen, dbl(p)))
        });
        let (_, cols) = kuhn_munkres_min(&cost);
        for (r, &q) in cols.iter().enumerate() {
            assign[ids[r]] = ids[q];
        }
    }
    let mut out: Vec<Vec<u32>> = group.iter().map(|&c| members[c].clone()).collect();
    for (r, &q) in assign.iter().enumerate() {
        let part = &pool[q];
        let cur = &members[group[part.g]];
        let mut v: Vec<u32> = cur[..part.lo].to_vec();
        let mut ids: Vec<u32> = clusters[r].iter().map(|c| c.0).collect();
        ids.sort_unstable();
        v.extend(ids);
        v.extend_from_slice(&cur[part.hi + 1..]);
        out[part.g] = v;
    }
    Some(out)
}

// The plan -----------------------------------------------------------------------------------

/// One chain to order: its place in the record and the cells it takes.
struct Unit {
    chain: usize,
    members: Vec<u32>,
}

/// The point of a pin and whether it is the origin of the instance (a library without pin
/// shapes), which `DFT0057` counts.
fn pin_pt(d: &Design, pin: PinId) -> Result<(P, bool), NoPoint> {
    match d.pin_point(pin) {
        Ok(p) => Ok(([i64::from(p.x), i64::from(p.y)], false)),
        // A library without pin shapes: the origin of the instance stands for the pin.
        Err(NoPoint::NoShapes) => {
            let inst = d.pins.inst.get(pin.raw()).raw();
            Ok((
                [
                    i64::from(*d.insts.x.get(inst)),
                    i64::from(*d.insts.y.get(inst)),
                ],
                true,
            ))
        }
        Err(e) => Err(e),
    }
}

fn port_pt(d: &Design, end: ScanEnd) -> Option<P> {
    let (ScanEnd::Port(p) | ScanEnd::SharedPort { port: p, .. }) = end;
    d.port_point(p)
        .ok()
        .map(|q| [i64::from(q.x), i64::from(q.y)])
}

fn is_buffer(m: &Master) -> Option<(u16, u16)> {
    if m.seq.is_some() {
        return None;
    }
    let mut input = None;
    let mut output = None;
    for (i, p) in m.pins.iter().enumerate() {
        if p.use_ != PinUse::Signal {
            continue;
        }
        let ix = u16::try_from(i).ok()?;
        match p.direction {
            PinDirection::Input if input.is_none() => input = Some(ix),
            PinDirection::Output if output.is_none() => output = Some((ix, p)),
            _ => return None,
        }
    }
    let (o, op) = output?;
    let i = input?;
    match &op.function {
        Some(Function::TruthTable { vars, bits })
            if *bits & 0b11 == 0b10 && matches!(vars.as_slice(), [FnVar::Pin(v)] if *v == i) =>
        {
            Some((i, o))
        }
        _ => None,
    }
}

fn run<R: Send>(threads: usize, f: impl FnOnce() -> R + Send) -> Result<R, Diagnostic> {
    if threads == 0 {
        Ok(f())
    } else {
        craft_kernel::run_at(threads, f)
    }
}

fn internal(msg: &str) -> Diagnostic {
    Diagnostic::new(INTERNAL, msg.to_owned())
}

/// The scan in and scan out points of a cell, each with the flag of the origin fallback.
type PinPts = (Result<(P, bool), NoPoint>, Result<(P, bool), NoPoint>);

/// The record read once: the cells with their points, in record order.
struct Flat {
    cells: Vec<Cell>,
    infos: Vec<Info>,
    /// The record cell of each global id.
    record: Vec<ChainCell>,
    unplaced_ports: Vec<String>,
    /// The cells whose scan pins stand at the instance origin, in record order.
    no_shapes: Vec<String>,
}

#[allow(
    clippy::too_many_lines,
    reason = "the checks of the record, the points and the end ports in order"
)]
fn gather(d: &Design, m: &Model<'_>, rec: &ScanRecord) -> Result<Flat, Diagnostic> {
    let top = d
        .top
        .ok_or_else(|| Diagnostic::new(NO_TOP, "the design has no top module"))?;
    let mut flat_cells: Vec<ChainCell> = Vec::new();
    let mut infos: Vec<Info> = Vec::with_capacity(rec.chains.len());
    let mut forced: Vec<usize> = Vec::new();
    let mut unplaced_ports: BTreeSet<String> = BTreeSet::new();
    let mut seen: Vec<u32> = Vec::new();
    for c in &rec.chains {
        for (pos, x) in c.cells.iter().enumerate() {
            let at = || format!("chain `{}` position {pos}", c.name);
            if x.inst.raw() == GONE || x.inst.raw() >= d.insts.len() || !d.insts.is_alive(x.inst) {
                return Err(Diagnostic::new(
                    CHAIN_CELL_GONE,
                    format!("{}: the cell is gone; run `dft.check`", at()),
                ));
            }
            for pin in [x.si, x.so] {
                if pin.raw() == GONE || pin.raw() >= d.pins.len() || !d.pins.is_alive(pin) {
                    return Err(Diagnostic::new(
                        CHAIN_PIN_GONE,
                        format!("{}: a scan pin is gone; run `dft.check`", at()),
                    ));
                }
                if m.pin_net(pin).is_none() {
                    return Err(Diagnostic::new(
                        CHAIN_PIN_OPEN,
                        format!("{}: a scan pin has no net; run `dft.check`", at()),
                    ));
                }
            }
            if *d.insts.parent.get(x.inst.raw()) != top {
                return Err(Diagnostic::new(
                    NOT_FLAT,
                    format!(
                        "{}: the cell `{}` is not in the top module; run `design.flatten` first",
                        at(),
                        m.inst_name(x.inst)
                    ),
                ));
            }
            seen.push(x.inst.raw());
        }
    }
    seen.sort_unstable();
    if let Some(w) = seen.windows(2).find(|w| w[0] == w[1]) {
        return Err(Diagnostic::new(
            CELL_TWICE,
            format!(
                "the cell `{}` is in the chains twice; run `dft.check`",
                m.inst_name(InstId::new(w[0]))
            ),
        ));
    }
    for c in &rec.chains {
        let (in_pt, out_pt) = (port_pt(d, c.scan_in), port_pt(d, c.scan_out));
        for (end, pt) in [(c.scan_in, in_pt), (c.scan_out, out_pt)] {
            if pt.is_none() {
                let (ScanEnd::Port(p) | ScanEnd::SharedPort { port: p, .. }) = end;
                unplaced_ports.insert(d.port_names(p.raw()).0);
            }
        }
        infos.push(Info {
            off: flat_cells.len(),
            len: c.cells.len(),
            in_pt,
            out_pt,
        });
        if matches!(c.scan_out, ScanEnd::SharedPort { mux: Some(_), .. }) {
            forced.push(flat_cells.len() + c.cells.len() - 1);
        }
        flat_cells.extend_from_slice(&c.cells);
    }
    // The pin points, in parallel.
    let pts: Vec<PinPts> = craft_kernel::map_range(flat_cells.len(), |i| {
        let x = &flat_cells[i];
        (pin_pt(d, x.si), pin_pt(d, x.so))
    });
    let mut cells: Vec<Cell> = Vec::with_capacity(pts.len());
    let mut bad: Vec<String> = Vec::new();
    let mut no_shapes: Vec<String> = Vec::new();
    for (x, (si, so)) in flat_cells.iter().zip(pts) {
        if let (Ok((si, si_o)), Ok((so, so_o))) = (si, so) {
            if si_o || so_o {
                no_shapes.push(m.inst_name(x.inst).to_owned());
            }
            cells.push(Cell {
                si,
                so,
                mid: [si[0] + so[0], si[1] + so[1]],
                fixed: x.fixed,
            });
        } else {
            bad.push(m.inst_name(x.inst).to_owned());
            cells.push(Cell {
                si: [0; 2],
                so: [0; 2],
                mid: [0; 2],
                fixed: x.fixed,
            });
        }
    }
    if !bad.is_empty() {
        return Err(Diagnostic::new(
            CELL_UNPLACED,
            format!(
                "{} chain cells are not placed: {}",
                bad.len(),
                first_names(&bad, SHOWN)
            ),
        ));
    }
    for f in forced {
        cells[f].fixed = true;
    }
    Ok(Flat {
        cells,
        infos,
        record: flat_cells,
        unplaced_ports: unplaced_ports.into_iter().collect(),
        no_shapes,
    })
}

fn to_nm(dbu: u64, dbu_per_micron: u32) -> u64 {
    if dbu_per_micron == 0 {
        return 0;
    }
    u64::try_from(u128::from(dbu) * 1000 / u128::from(dbu_per_micron)).unwrap_or(u64::MAX)
}

/// What precedes a scan in pin.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Prev {
    In(usize),
    Cell(u32),
}

/// The scan wirelength of each chain of `rec` in database units, in record order.
///
/// # Errors
/// As [`plan`].
pub fn measure(design: &Design, rec: &ScanRecord, threads: usize) -> Result<Vec<u64>, Diagnostic> {
    let Some(top) = design.top else {
        return Err(Diagnostic::new(NO_TOP, "the design has no top module"));
    };
    let Some(libs) = design.libs.as_deref() else {
        return Err(Diagnostic::new(
            NO_LIBRARY,
            "the design holds no library set",
        ));
    };
    run(threads, || {
        let model = Model::new(design, libs, top)?;
        let flat = gather(design, &model, rec)?;
        Ok(flat
            .infos
            .iter()
            .map(|i| {
                let ids: Vec<u32> = (i.off..i.off + i.len).map(|x| x as u32).collect();
                wirelength(&ids, &flat.cells, i.in_pt, i.out_pt)
            })
            .collect())
    })?
}

/// Plans the reorder of the chains of `rec`.
///
/// # Errors
/// `DFT0001`, `DFT0002`, `DFT0020` and `DFT0023` for a record that does not match the design,
/// `DFT0051` for a cell below the top module, `DFT0052` for a cell that is not placed, and the
/// errors of the kernel.
#[allow(clippy::too_many_lines, reason = "the phases of the reorder in order")]
pub fn plan(
    design: &Design,
    rec: &ScanRecord,
    opts: &ReorderOpts,
    threads: usize,
) -> Result<ReorderPlan, Diagnostic> {
    let Some(top) = design.top else {
        return Err(Diagnostic::new(NO_TOP, "the design has no top module"));
    };
    let Some(libs) = design.libs.as_deref() else {
        return Err(Diagnostic::new(
            NO_LIBRARY,
            "the design holds no library set",
        ));
    };
    run(threads, || plan_in(design, libs, top, rec, opts))?
}

#[allow(clippy::too_many_lines, reason = "the phases of the reorder in order")]
fn plan_in(
    design: &Design,
    libs: &LibSet,
    top: craft_core::id::ModuleId,
    rec: &ScanRecord,
    opts: &ReorderOpts,
) -> Result<ReorderPlan, Diagnostic> {
    let model = Model::new(design, libs, top)?;
    let flat = gather(design, &model, rec)?;
    let (cells, infos) = (&flat.cells, &flat.infos);
    let k = opts.neighbours.max(1);
    let nch = rec.chains.len();
    // The old members and wirelength of each chain.
    let old: Vec<Vec<u32>> = infos
        .iter()
        .map(|i| (i.off..i.off + i.len).map(|x| x as u32).collect())
        .collect();
    let old_wl: Vec<u64> = craft_kernel::map_range(nch, |c| {
        wirelength(&old[c], cells, infos[c].in_pt, infos[c].out_pt)
    });
    // The groups: the chains that share a partition and an edge, in record order.
    let mut groups: Vec<Vec<usize>> = Vec::new();
    {
        let mut ix: HashMap<(&str, Edge), usize> = HashMap::new();
        for (ci, c) in rec.chains.iter().enumerate() {
            let g = *ix
                .entry((c.partition.as_str(), c.domain.edge))
                .or_insert_with(|| {
                    groups.push(Vec::new());
                    groups.len() - 1
                });
            groups[g].push(ci);
        }
    }
    let cost_of = |n: usize| (n as u64 + 1) * (k as u64 + 8);
    // Phase A: the rebalance candidate of each group.
    let cand: Vec<Option<Vec<Vec<u32>>>> = if opts.rebalance {
        craft_kernel::try_map_costed(
            &groups,
            |g| cost_of(g.iter().map(|&c| infos[c].len).sum()),
            |_, g| Ok(rebalance(g, &old, cells, infos)),
        )?
    } else {
        vec![None; groups.len()]
    };
    // Phase B: the order of every chain, with the rebalanced members where a group has them.
    let order_units = |units: &[Unit]| -> Result<Vec<(Vec<u32>, u64)>, Diagnostic> {
        craft_kernel::try_map_costed(
            units,
            |u| cost_of(u.members.len()),
            |_, u| {
                let inf = &infos[u.chain];
                let o = order_chain(&u.members, cells, inf, k);
                let w = wirelength(&o, cells, inf.in_pt, inf.out_pt);
                Ok((o, w))
            },
        )
    };
    let mut units: Vec<Unit> = Vec::new();
    for (g, chs) in groups.iter().enumerate() {
        for (q, &c) in chs.iter().enumerate() {
            units.push(Unit {
                chain: c,
                members: cand[g]
                    .as_ref()
                    .map_or_else(|| old[c].clone(), |m| m[q].clone()),
            });
        }
    }
    let mut result: Vec<Option<(Vec<u32>, u64)>> = vec![None; nch];
    let done = order_units(&units)?;
    for (u, r) in units.iter().zip(done) {
        result[u.chain] = Some(r);
    }
    // The decisions: a rebalanced group is taken when it is shorter in total, else it is
    // ordered again with its own cells; a chain keeps its order unless the new one is shorter.
    let mut redo: Vec<Unit> = Vec::new();
    let mut rebalanced = 0usize;
    let mut taken_rebalance = vec![false; groups.len()];
    for (g, chs) in groups.iter().enumerate() {
        if cand[g].is_none() {
            continue;
        }
        let new: u64 = chs
            .iter()
            .map(|&c| result[c].as_ref().map_or(0, |r| r.1))
            .sum();
        let before: u64 = chs.iter().map(|&c| old_wl[c]).sum();
        if new < before {
            taken_rebalance[g] = true;
            rebalanced += 1;
        } else {
            for &c in chs {
                redo.push(Unit {
                    chain: c,
                    members: old[c].clone(),
                });
            }
        }
    }
    let done = order_units(&redo)?;
    for (u, r) in redo.iter().zip(done) {
        result[u.chain] = Some(r);
    }
    let mut chains_out: Vec<Vec<u32>> = Vec::with_capacity(nch);
    let mut kept_names: Vec<String> = Vec::new();
    let mut stats: Vec<ChainStat> = Vec::with_capacity(nch);
    let mut group_of = vec![0usize; nch];
    for (g, chs) in groups.iter().enumerate() {
        for &c in chs {
            group_of[c] = g;
        }
    }
    for c in 0..nch {
        let (order, w) = result[c]
            .take()
            .ok_or_else(|| internal("a chain has no order"))?;
        let rebal = taken_rebalance[group_of[c]];
        let take = rebal || w < old_wl[c];
        if take && !rebal && order == old[c] {
            kept_names.push(rec.chains[c].name.clone());
        }
        if !take {
            kept_names.push(rec.chains[c].name.clone());
        }
        let (final_order, final_wl) = if take {
            (order, w)
        } else {
            (old[c].clone(), old_wl[c])
        };
        let moved_in = final_order
            .iter()
            .filter(|&&id| {
                let off = infos[c].off as u32;
                id < off || id >= off + infos[c].len as u32
            })
            .count();
        stats.push(ChainStat {
            name: rec.chains[c].name.clone(),
            before_dbu: old_wl[c],
            after_dbu: final_wl,
            changed: final_order != old[c],
            moved_in,
        });
        chains_out.push(final_order);
    }
    // The links that change: the predecessor of a cell differs from the record's.
    let mut old_prev: HashMap<u32, Prev> = HashMap::new();
    for (c, o) in old.iter().enumerate() {
        for (i, &id) in o.iter().enumerate() {
            old_prev.insert(
                id,
                if i == 0 {
                    Prev::In(c)
                } else {
                    Prev::Cell(o[i - 1])
                },
            );
        }
    }
    let mut rewires: Vec<Rewire> = Vec::new();
    let mut port_moves: Vec<(PortId, PinId)> = Vec::new();
    for (c, o) in chains_out.iter().enumerate() {
        let chain: &Chain = &rec.chains[c];
        for (i, &id) in o.iter().enumerate() {
            let prev = if i == 0 {
                Prev::In(c)
            } else {
                Prev::Cell(o[i - 1])
            };
            if old_prev.get(&id) != Some(&prev) {
                let from = match prev {
                    Prev::In(_) => {
                        let (ScanEnd::Port(p) | ScanEnd::SharedPort { port: p, .. }) =
                            chain.scan_in;
                        Source::Port(p)
                    }
                    Prev::Cell(pid) => Source::So(flat.record[pid as usize].so),
                };
                rewires.push(Rewire {
                    si: flat.record[id as usize].si,
                    from,
                });
            }
        }
        if o.last() != old[c].last() {
            let Some(&last) = o.last() else { continue };
            let (ScanEnd::Port(p) | ScanEnd::SharedPort { port: p, mux: None }) = chain.scan_out
            else {
                return Err(internal("the last cell before a shared scan out moved"));
            };
            port_moves.push((p, flat.record[last as usize].so));
        }
    }
    // The buffers that drive nothing after the rewire.
    let (removed_buffers, dead_nets) = dead_buffers(design, &model, &rewires, &port_moves);
    let new_cells: Vec<Vec<ChainCell>> = chains_out
        .iter()
        .map(|o| o.iter().map(|&id| flat.record[id as usize]).collect())
        .collect();
    let before: u64 = old_wl.iter().sum();
    let after: u64 = stats.iter().map(|s| s.after_dbu).sum();
    let dpm = libs.dbu_per_micron();
    let mut notes = Vec::new();
    if !flat.no_shapes.is_empty() {
        notes.push(Diagnostic::new(
            PIN_NO_SHAPES,
            format!(
                "{} chain cells have no pin shapes, their instance origin stands for the scan pins: {}",
                flat.no_shapes.len(),
                first_names(&flat.no_shapes, SHOWN)
            ),
        ));
    }
    if !flat.unplaced_ports.is_empty() {
        notes.push(Diagnostic::new(
            PORT_UNPLACED,
            format!(
                "{} scan ports have no placed pin: {}",
                flat.unplaced_ports.len(),
                first_names(&flat.unplaced_ports, SHOWN)
            ),
        ));
    }
    if !kept_names.is_empty() {
        notes.push(Diagnostic::new(
            CHAIN_KEPT,
            format!(
                "{} chains keep their order: {}",
                kept_names.len(),
                first_names(&kept_names, SHOWN)
            ),
        ));
    }
    if !removed_buffers.is_empty() {
        notes.push(Diagnostic::new(
            BUFFERS_REMOVED,
            format!(
                "{} buffers on rewired scan links were removed",
                removed_buffers.len()
            ),
        ));
    }
    Ok(ReorderPlan {
        cells_moved: stats.iter().map(|s| s.moved_in).sum(),
        kept: kept_names.len(),
        chains: new_cells,
        wirelength_before_nm: to_nm(before, dpm),
        wirelength_after_nm: to_nm(after, dpm),
        wirelength_before_dbu: before,
        wirelength_after_dbu: after,
        removed_buffers,
        dead_nets,
        rewires,
        port_moves,
        stats,
        groups: groups.len(),
        rebalanced,
        notes,
    })
}

/// The buffers whose output has no load left once the scan in pins of `rewires` and the scan
/// out ports of `port_moves` are reconnected, and their output nets.
#[allow(
    clippy::too_many_lines,
    reason = "the walk, the count and the removal in order"
)]
fn dead_buffers(
    d: &Design,
    m: &Model<'_>,
    rewires: &[Rewire],
    port_moves: &[(PortId, PinId)],
) -> (Vec<InstId>, Vec<NetId>) {
    let md = &m.mods[0];
    // The walk back from each old net through single input buffers: net -> (buffer, input net).
    let mut buf_of: HashMap<NetId, (InstId, NetId)> = HashMap::new();
    let mut cand: BTreeSet<NetId> = BTreeSet::new();
    let mut starts: Vec<NetId> = Vec::new();
    for r in rewires {
        if let Some(n) = m.pin_net(r.si) {
            starts.push(n);
        }
    }
    for &(p, _) in port_moves {
        if let Some(n) = d.ports.net_of(p) {
            starts.push(n);
        }
    }
    for &s in &starts {
        let mut n = s;
        for _ in 0..MAX_BUFFERS {
            cand.insert(n);
            if buf_of.contains_key(&n) {
                break;
            }
            let Some(ix) = md.net_ix(n) else { break };
            let Drv::Cell { inst, .. } = md.driver[ix] else {
                break;
            };
            let Some(master) = m.master(inst) else { break };
            let Some((i_pin, _)) = is_buffer(master) else {
                break;
            };
            let map = m.pin_map(inst, master);
            let Some(inn) = map[usize::from(i_pin)].and_then(|p| m.pin_net(p)) else {
                break;
            };
            buf_of.insert(n, (inst, inn));
            n = inn;
        }
    }
    if buf_of.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let cand_v: Vec<NetId> = cand.into_iter().collect();
    // The loads of the nets on the walks (the link nets): the pins and ports on them, less the
    // driver. The design keeps no list of the pins of a net, so this is one parallel read of
    // the net column of the pin table in row chunks, which only looks up each pin's net among
    // the link nets (binary search); no instance of the module is visited, and the serial work
    // is the walk above, in proportion to the chain links.
    let chunks = (d.pins.len() as usize).div_ceil(CHUNK);
    let parts: Vec<Vec<NetId>> = craft_kernel::map_range(chunks, |c| {
        let mut hits = Vec::new();
        let end = ((c + 1) * CHUNK).min(d.pins.len() as usize);
        for i in c * CHUNK..end {
            let i = i as u32;
            if !*d.pins.alive.get(i) || !d.insts.is_alive(*d.pins.inst.get(i)) {
                continue;
            }
            if let Some(n) = *d.pins.net.get(i)
                && cand_v.binary_search(&n).is_ok()
            {
                hits.push(n);
            }
        }
        hits
    });
    let mut loads: HashMap<NetId, i64> = HashMap::new();
    for n in parts.into_iter().flatten() {
        *loads.entry(n).or_insert(0) += 1;
    }
    for &p in &md.ports {
        if let Some(n) = d.ports.net_of(p)
            && cand_v.binary_search(&n).is_ok()
        {
            *loads.entry(n).or_insert(0) += 1;
        }
    }
    // A net that a buffer drives has that driver pin in its count.
    for n in buf_of.keys() {
        if let Some(l) = loads.get_mut(n) {
            *l -= 1;
        }
    }
    let mut removed: Vec<InstId> = Vec::new();
    let mut dead: Vec<NetId> = Vec::new();
    let mut work: Vec<NetId> = Vec::new();
    for r in rewires {
        if let Some(n) = m.pin_net(r.si) {
            work.push(n);
        }
    }
    for &(p, _) in port_moves {
        if let Some(n) = d.ports.net_of(p) {
            work.push(n);
        }
    }
    for mut n in work {
        if let Some(l) = loads.get_mut(&n) {
            *l -= 1;
        }
        while loads.get(&n).copied() == Some(0) {
            let Some(&(buf, inn)) = buf_of.get(&n) else {
                break;
            };
            removed.push(buf);
            dead.push(n);
            if let Some(l) = loads.get_mut(&inn) {
                *l -= 1;
            }
            n = inn;
        }
    }
    (removed, dead)
}

/// Applies `plan` in the transaction: reconnects the scan in pins and the scan out ports,
/// removes the dead buffers and their nets, and writes the new record. One edit per link that
/// changed (serial, edit-sized).
///
/// # Errors
/// `DFT0020` for a source that has no net, and the errors of the transaction.
pub fn apply(txn: &mut Txn<'_>, rec: &ScanRecord, plan: &ReorderPlan) -> Result<(), Diagnostic> {
    for r in &plan.rewires {
        let net = match r.from {
            Source::So(p) => *txn.design().pins.net.get(p.raw()),
            Source::Port(p) => txn.design().ports.net_of(p),
        };
        if net.is_none() {
            return Err(Diagnostic::new(
                CHAIN_PIN_OPEN,
                "a scan link has no net to take the data from",
            ));
        }
        txn.connect(r.si, net)?;
    }
    for &(port, so) in &plan.port_moves {
        let net = *txn.design().pins.net.get(so.raw());
        txn.connect_port(port, net)?;
    }
    for &b in &plan.removed_buffers {
        txn.delete_inst(b)?;
    }
    txn.delete_nets(&plan.dead_nets)?;
    let mut next = rec.clone();
    for (c, cells) in next.chains.iter_mut().zip(&plan.chains) {
        c.cells.clone_from(cells);
    }
    txn.set_extension(std::sync::Arc::new(next))?;
    Ok(())
}
