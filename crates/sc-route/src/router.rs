//! The engine: [`PlacedView`], the [`GlobalRouter`] trait and its first implementation,
//! [`PatternRouter`], the routing estimate.
//!
//! **Passes.**
//! 1. Every net gets its tree ([`TopologySource`]) and is routed with L shapes against the
//!    start costs, which depend on the capacity only ([`DpCtx::demand`] `None`). A net's
//!    first-pass route is then a pure function of its pins and the capacity, and the
//!    first-pass demand `D1` is the integer sum of all of them. Parallel over chunks of nets.
//! 2. The nets whose first-pass route crosses a `GCell` and layer that `D1` overflows (demand
//!    above the free track length), the set `R`, are ripped up and routed again with L and,
//!    with `z`, Z shapes against the current demand, one at a time in the fixed order (box
//!    half-perimeter in `GCell`s, then net index), starting from `D1`.
//!
//! **Determinism.** The second pass runs in batches: a batch is a run of nets of `R` in order
//! whose boxes are disjoint from each other and from every earlier net not yet routed (tested
//! on a bitmap of blocks of [`BLOCK`] by [`BLOCK`] `GCell`s, within a window of [`WINDOW`]
//! nets by default). A net reads and writes the demand inside its box only, so a batch routed in parallel
//! gives the same demand and routes as routing its nets one by one in order. Batch formation
//! reads no thread count. All demand is integer, added and taken atomically, so every result is
//! the same at any thread count.
//!
//! **Incremental update** ([`GlobalRouter::reroute`] in [`Mode::Estimate`]): the dirty nets'
//! first-pass demand is taken out of `D1`, they are routed again against the start costs and
//! added back; then `R` is found again and the second pass replayed over all of it from `D1`.
//! The state is then bit-identical to a full estimate on the same placement, whatever moves led
//! there. Finding `R` reads every first-pass route (parallel); the replay costs the nets of `R`.
//!
//! **Memory** (the bound the code keeps): the two demand maps, `D1` and the current demand, 4
//! bytes each per `GCell` and layer; per net 4 bytes of node offset, 4 of edge offset and 4 of
//! pin count; per tree node 8 bytes (the DBU point; the tree is kept so that a dirty net's old
//! demand can be taken out after its pins moved); per tree edge 8 bytes of edge and 6 of route
//! record; per net of `R` 4 bytes of offset and 6 per tree edge of its second route. Working
//! memory: per running task one [`Scratch`] (grows to `12 n L + 14 e L + 4 e (L^2 + 1)` bytes
//! for the largest net of the task, `n` nodes, `e` edges, `L` layers) and the tree of the net
//! being built; the second pass adds the block bitmap and its batch's records.

#![allow(
    clippy::many_single_char_names,
    reason = "short names for nets, chunks, layers and tiles"
)]

use std::collections::VecDeque;

use sc_api::diag::Diagnostic;
use sc_core::geom::Point;
use sc_kernel::{Job, sort_by_key, try_map};

use crate::codes::{FULL_MODE, NET_COUNT};
use crate::cost::CostModel;
use crate::grid::{DemandMap, GIdx, RouteGrid};
use crate::pattern::{
    DpCtx, EdgeRec, LayerAssign, LengthWork, NetLengths, NetTree, Scratch, for_demand, net_lengths,
};
use crate::topology::TopologySource;

/// The nets per chunk of the first pass. A data partition, not derived from the thread count.
pub const NET_GRAIN: usize = 1024;

/// The side of a block of the batch bitmap, in `GCell`s.
pub const BLOCK: usize = 8;

/// The nets of `R` a batch is formed from, by default.
pub const WINDOW: usize = 512;

/// The nets per task inside a batch.
const BATCH_GRAIN: usize = 16;

/// The placed nets the router reads: pin positions per net.
///
/// The determinism contract: the pins of a net are the same, in the same order, for the same
/// placement, whatever the thread count or the order of the calls.
pub trait PlacedView: Sync {
    /// The number of nets. Net indices run from 0.
    fn net_count(&self) -> usize;

    /// Writes the pin positions of `net` into `out`, cleared first. Pin 0 is the root of the
    /// tree.
    fn pins(&self, net: usize, out: &mut Vec<Point>);
}

/// What a reroute does with the dirty nets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Pattern routing only, with the exact replay of the rip-up pass.
    Estimate,
    /// Pattern routing plus maze rip-up and reroute of the dirty nets (not built).
    Full,
}

/// A routing engine kept alive across placement and netlist moves.
///
/// The determinism contract: after any sequence of calls the state equals the state of one
/// full estimate on the final placement, at any thread count.
pub trait GlobalRouter {
    /// Routes the `dirty` nets again after their pins moved, and returns the nets whose final
    /// route changed, ascending. The first call (or a call on a router that has routed nothing)
    /// routes every net.
    ///
    /// # Errors
    /// `RTE0006` for [`Mode::Full`]; `RTE0008` when a dirty net or the net count of the view
    /// does not match the router's; the errors of routing (`RTE0004`, `RTE0005`), a spent
    /// budget or a cancel.
    fn reroute(
        &mut self,
        view: &dyn PlacedView,
        dirty: &[u32],
        mode: Mode,
        job: &Job,
    ) -> Result<Vec<u32>, Diagnostic>;
}

/// The trees and first-pass routes of a chunk of nets.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Chunk {
    /// Per net: node offset, edge offset (`n + 1` each) and pin count.
    node_off: Vec<u32>,
    edge_off: Vec<u32>,
    pins: Vec<u32>,
    nodes: Vec<Point>,
    edges: Vec<[u32; 2]>,
    rec: Vec<EdgeRec>,
}

impl Chunk {
    fn net(&self, k: usize) -> (&[Point], &[[u32; 2]], &[EdgeRec], usize) {
        let (n0, n1) = (self.node_off[k] as usize, self.node_off[k + 1] as usize);
        let (e0, e1) = (self.edge_off[k] as usize, self.edge_off[k + 1] as usize);
        (
            &self.nodes[n0..n1],
            &self.edges[e0..e1],
            &self.rec[e0..e1],
            self.pins[k] as usize,
        )
    }

    fn start() -> Chunk {
        Chunk {
            node_off: vec![0],
            edge_off: vec![0],
            ..Chunk::default()
        }
    }

    fn push(&mut self, nodes: &[Point], edges: &[[u32; 2]], rec: &[EdgeRec], pins: usize) {
        self.nodes.extend_from_slice(nodes);
        self.edges.extend_from_slice(edges);
        self.rec.extend_from_slice(rec);
        self.node_off.push(off32(self.nodes.len()));
        self.edge_off.push(off32(self.edges.len()));
        self.pins.push(off32(pins));
    }
}

fn off32(v: usize) -> u32 {
    u32::try_from(v).unwrap_or(u32::MAX)
}

/// The second-pass routes: the nets of `R` in routing order and their records.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Pass2 {
    nets: Vec<u32>,
    off: Vec<u32>,
    rec: Vec<EdgeRec>,
    /// `(net, position in nets)`, by net.
    by_net: Vec<(u32, u32)>,
}

impl Pass2 {
    fn get(&self, net: u32) -> Option<&[EdgeRec]> {
        let k = self.by_net.binary_search_by_key(&net, |x| x.0).ok()?;
        let p = self.by_net[k].1 as usize;
        Some(&self.rec[self.off[p] as usize..self.off[p + 1] as usize])
    }
}

/// The per-layer totals of the final routes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Totals {
    /// Wire length per layer in DBU ([`NetLengths::length`]).
    pub length: Vec<u64>,
    /// The length of the routes between `GCell` centres in DBU ([`NetLengths::grid`]): the
    /// length a global router that keeps `GCell` coordinates only measures.
    pub grid_length: u64,
    /// The straight runs of the routes on the grid ([`NetLengths::runs`]).
    pub runs: u64,
    /// Via levels.
    pub vias: u64,
    /// Tree edges.
    pub edges: u64,
    /// Nets with at least one tree edge.
    pub routed: u64,
}

/// A fingerprint of a router: `D1`, the current demand, the nets of `R` in order, the
/// first-pass and the second-pass records.
pub type State = (Vec<u32>, Vec<u32>, Vec<u32>, Vec<EdgeRec>, Vec<EdgeRec>);

/// The settings of a [`PatternRouter`].
pub struct RouterParts {
    /// The grid and capacity.
    pub grid: RouteGrid,
    /// The cost model.
    pub cost: Box<dyn CostModel>,
    /// The tree builder.
    pub topology: Box<dyn TopologySource>,
    /// The layer assignment.
    pub assign: Box<dyn LayerAssign>,
    /// The layer of the pins as an index into the routing layers (below 0 under the lowest).
    pub pin_layer: i32,
    /// Whether the rip-up pass tries Z shapes.
    pub z: bool,
    /// The nets of `R` a batch of the rip-up pass is formed from ([`WINDOW`] by default). It
    /// sets how much runs in parallel, never the result: 1 routes the nets one by one.
    pub window: usize,
}

/// The routing estimate of the module docs.
pub struct PatternRouter {
    p: RouterParts,
    nets: usize,
    chunks: Vec<Chunk>,
    d1: DemandMap,
    cur: DemandMap,
    pass2: Pass2,
    built: bool,
}

/// A net of `R` with its order key and `GCell` box.
#[derive(Clone, Copy, Debug)]
struct Ripped {
    key: (u32, u32),
    lo: (GIdx, GIdx),
    hi: (GIdx, GIdx),
}

impl PatternRouter {
    /// A router that has routed nothing.
    #[must_use]
    pub fn new(p: RouterParts) -> PatternRouter {
        let (nl, nt) = (p.grid.layers(), p.grid.tiles().len());
        PatternRouter {
            p,
            nets: 0,
            chunks: Vec::new(),
            d1: DemandMap::new(nl, nt),
            cur: DemandMap::new(nl, nt),
            pass2: Pass2::default(),
            built: false,
        }
    }

    /// The grid.
    #[must_use]
    pub fn grid(&self) -> &RouteGrid {
        &self.p.grid
    }

    /// The current demand: the final routes.
    #[must_use]
    pub fn demand(&self) -> &DemandMap {
        &self.cur
    }

    /// The first-pass demand `D1`.
    #[must_use]
    pub fn first_demand(&self) -> &DemandMap {
        &self.d1
    }

    /// The nets of the rip-up pass in routing order.
    #[must_use]
    pub fn ripped(&self) -> &[u32] {
        &self.pass2.nets
    }

    /// The number of nets.
    #[must_use]
    pub fn net_count(&self) -> usize {
        self.nets
    }

    /// Routes every net of `view`: both passes.
    ///
    /// # Errors
    /// `RTE0004` for a pin outside the grid, `RTE0005` for a demand beyond its range, a spent
    /// budget or a cancel.
    pub fn estimate(&mut self, view: &dyn PlacedView, job: &Job) -> Result<(), Diagnostic> {
        self.nets = view.net_count();
        let (nl, nt) = (self.p.grid.layers(), self.p.grid.tiles().len());
        self.d1 = DemandMap::new(nl, nt);
        let ids: Vec<usize> = (0..self.nets.div_ceil(NET_GRAIN)).collect();
        let none = Chunk::default();
        self.chunks = try_map(&ids, |_, &c| self.build_chunk(view, c, &none, None))?;
        self.d1.check()?;
        job.charge(self.chunks.iter().map(|c| c.edges.len() as u64).sum())?;
        self.second_pass(job)?;
        self.built = true;
        Ok(())
    }

    /// The first pass of chunk `c`: every net when `dirty` is `None`, else the nets in
    /// `dirty` (ascending) and the others copied from `old`. New demand goes into `D1`.
    fn build_chunk(
        &self,
        view: &dyn PlacedView,
        c: usize,
        old: &Chunk,
        dirty: Option<&[u32]>,
    ) -> Result<Chunk, Diagnostic> {
        let ctx = DpCtx {
            grid: &self.p.grid,
            cost: self.p.cost.as_ref(),
            demand: None,
            pin_layer: self.p.pin_layer,
            z: false,
        };
        let mut out = Chunk::start();
        let mut pins = Vec::new();
        let mut buf = Vec::new();
        let mut cells = Vec::new();
        let mut edges = Vec::new();
        let mut recs = Vec::new();
        let mut scratch = Scratch::default();
        let mut legs = Vec::new();
        let lo = c * NET_GRAIN;
        for net in lo..((c + 1) * NET_GRAIN).min(self.nets) {
            if let Some(d) = dirty
                && d.binary_search(&off32(net)).is_err()
            {
                let (n, e, r, p) = old.net(net - lo);
                out.push(n, e, r, p);
                continue;
            }
            view.pins(net, &mut pins);
            if pins.len() < 2 {
                out.push(&pins, &[], &[], pins.len());
                continue;
            }
            let tree = self.p.topology.tree(&pins, &mut buf);
            cells.clear();
            for &p in &tree.nodes {
                cells.push(self.p.grid.cell(p, net)?);
            }
            edges.clear();
            edges.extend(tree.edges.iter().map(|&(a, b)| [a, b]));
            let t = NetTree {
                nodes: &tree.nodes,
                cells: &cells,
                edges: &edges,
                pins: pins.len(),
            };
            self.p.assign.assign(&ctx, &t, &mut scratch, &mut recs);
            for_demand(&self.p.grid, &t, &recs, &mut legs, |l, tile, len| {
                self.d1.add(l, tile, len);
            });
            out.push(&tree.nodes, &edges, &recs, pins.len());
        }
        Ok(out)
    }

    /// The `GCell`s of `nodes` into `cells`.
    fn cells_of(&self, nodes: &[Point], cells: &mut Vec<(GIdx, GIdx)>) {
        cells.clear();
        // The nodes were checked when the chunk was built.
        cells.extend(
            nodes
                .iter()
                .map(|&p| self.p.grid.cell(p, 0).unwrap_or((0, 0))),
        );
    }

    /// Calls `f` with the tree and first-pass records of `net`.
    fn with_first<R>(
        &self,
        net: usize,
        cells: &mut Vec<(GIdx, GIdx)>,
        f: impl FnOnce(&NetTree<'_>, &[EdgeRec]) -> R,
    ) -> R {
        let ch = &self.chunks[net / NET_GRAIN];
        let (n, e, r, p) = ch.net(net % NET_GRAIN);
        self.cells_of(n, cells);
        let t = NetTree {
            nodes: n,
            cells,
            edges: e,
            pins: p,
        };
        f(&t, r)
    }

    /// Calls `f` with the tree and final records of `net`.
    pub fn with_route<R>(&self, net: usize, f: impl FnOnce(&NetTree<'_>, &[EdgeRec]) -> R) -> R {
        let mut cells = Vec::new();
        let second = self.pass2.get(off32(net));
        self.with_first(net, &mut cells, |t, r1| f(t, second.unwrap_or(r1)))
    }

    /// The lengths of the final route of `net` into `out` ([`net_lengths`]); `work` is working
    /// memory.
    pub fn net_lengths(&self, net: usize, out: &mut NetLengths, work: &mut LengthWork) {
        self.with_route(net, |tree, recs| {
            net_lengths(&self.p.grid, tree, recs, self.p.pin_layer, out, work);
        });
    }

    /// The nets of `R` with their keys, in routing order.
    fn find_ripped(&self) -> Result<Vec<(u32, Ripped)>, Diagnostic> {
        let cap = self.p.grid.cap();
        let over = |l: usize, t: usize| {
            #[allow(clippy::cast_possible_truncation, reason = "below MAX_TILES")]
            let tile = t as sc_grid::Tile;
            (i64::from(self.d1.get(l, t)) << sc_grid::capacity::TRACK_FRAC_BITS)
                > cap.length(l, tile)
        };
        let ids: Vec<usize> = (0..self.chunks.len()).collect();
        let parts = try_map(&ids, |_, &c| {
            let mut out = Vec::new();
            let mut cells = Vec::new();
            let mut legs = Vec::new();
            for k in 0..self.chunks[c].pins.len() {
                let net = c * NET_GRAIN + k;
                self.with_first(net, &mut cells, |t, r| {
                    let mut hit = false;
                    for_demand(&self.p.grid, t, r, &mut legs, |l, tile, _| {
                        hit |= over(l, tile);
                    });
                    if hit {
                        let mut lo = (GIdx::MAX, GIdx::MAX);
                        let mut hi = (0, 0);
                        for &(i, j) in t.cells {
                            lo = (lo.0.min(i), lo.1.min(j));
                            hi = (hi.0.max(i), hi.1.max(j));
                        }
                        let hp = u32::from(hi.0 - lo.0) + u32::from(hi.1 - lo.1);
                        out.push((
                            off32(net),
                            Ripped {
                                key: (hp, off32(net)),
                                lo,
                                hi,
                            },
                        ));
                    }
                });
            }
            Ok(out)
        })?;
        let mut all: Vec<(u32, Ripped)> = parts.concat();
        sort_by_key(&mut all, |x| x.1.key);
        Ok(all)
    }

    /// The rip-up pass over `R` from `D1`.
    fn second_pass(&mut self, job: &Job) -> Result<(), Diagnostic> {
        let ripped = self.find_ripped()?;
        self.cur = self.d1.copy();
        let n = ripped.len();
        let mut recs_of: Vec<Option<(usize, usize)>> = vec![None; n];
        let mut flat: Vec<EdgeRec> = Vec::new();
        let g = self.p.grid.tiles();
        let (bx, by) = (g.nx().div_ceil(BLOCK), g.ny().div_ceil(BLOCK));
        let mut used = vec![false; bx * by];
        let mut marked: Vec<usize> = Vec::new();
        let mut pending: VecDeque<usize> = (0..n).collect();
        let mut batch: Vec<usize> = Vec::new();
        let mut deferred: Vec<usize> = Vec::new();
        while !pending.is_empty() {
            batch.clear();
            deferred.clear();
            for _ in 0..self.p.window.max(1) {
                let Some(k) = pending.pop_front() else { break };
                let r = &ripped[k].1;
                let (i0, i1) = (usize::from(r.lo.0) / BLOCK, usize::from(r.hi.0) / BLOCK);
                let (j0, j1) = (usize::from(r.lo.1) / BLOCK, usize::from(r.hi.1) / BLOCK);
                let free = (j0..=j1).all(|j| (i0..=i1).all(|i| !used[j * bx + i]));
                for j in j0..=j1 {
                    for i in i0..=i1 {
                        if !used[j * bx + i] {
                            used[j * bx + i] = true;
                            marked.push(j * bx + i);
                        }
                    }
                }
                if free {
                    batch.push(k);
                } else {
                    deferred.push(k);
                }
            }
            for &k in deferred.iter().rev() {
                pending.push_front(k);
            }
            for &m in &marked {
                used[m] = false;
            }
            marked.clear();
            let groups: Vec<&[usize]> = batch.chunks(BATCH_GRAIN).collect();
            let routed = try_map(&groups, |_, grp| Ok(self.reroute_group(&ripped, grp)))?;
            let mut edges = 0_u64;
            for (grp, (recs, offs)) in groups.iter().zip(routed) {
                for (q, &k) in grp.iter().enumerate() {
                    let start = flat.len();
                    flat.extend_from_slice(&recs[offs[q]..offs[q + 1]]);
                    recs_of[k] = Some((start, flat.len()));
                    edges += (offs[q + 1] - offs[q]) as u64;
                }
            }
            self.cur.check()?;
            job.charge(edges)?;
        }
        // Store in routing order.
        let mut p2 = Pass2 {
            nets: Vec::with_capacity(n),
            off: Vec::with_capacity(n + 1),
            rec: Vec::with_capacity(flat.len()),
            by_net: Vec::with_capacity(n),
        };
        p2.off.push(0);
        for (k, (net, _)) in ripped.iter().enumerate() {
            let (a, b) = recs_of[k].unwrap_or((0, 0));
            p2.nets.push(*net);
            p2.rec.extend_from_slice(&flat[a..b]);
            p2.off.push(off32(p2.rec.len()));
            p2.by_net.push((*net, off32(k)));
        }
        sort_by_key(&mut p2.by_net, |x| x.0);
        self.pass2 = p2;
        Ok(())
    }

    /// Rips up and routes the nets `grp` (positions in `ripped`) one after the other against
    /// the current demand; their records and offsets.
    fn reroute_group(&self, ripped: &[(u32, Ripped)], grp: &[usize]) -> (Vec<EdgeRec>, Vec<usize>) {
        let ctx = DpCtx {
            grid: &self.p.grid,
            cost: self.p.cost.as_ref(),
            demand: Some(&self.cur),
            pin_layer: self.p.pin_layer,
            z: self.p.z,
        };
        let mut scratch = Scratch::default();
        let mut legs = Vec::new();
        let mut cells = Vec::new();
        let mut recs = Vec::new();
        let mut all = Vec::new();
        let mut offs = vec![0];
        for &k in grp {
            let net = ripped[k].0 as usize;
            self.with_first(net, &mut cells, |t, r1| {
                for_demand(&self.p.grid, t, r1, &mut legs, |l, tile, len| {
                    self.cur.sub(l, tile, len);
                });
                self.p.assign.assign(&ctx, t, &mut scratch, &mut recs);
                for_demand(&self.p.grid, t, &recs, &mut legs, |l, tile, len| {
                    self.cur.add(l, tile, len);
                });
            });
            all.extend_from_slice(&recs);
            offs.push(all.len());
        }
        (all, offs)
    }

    /// The totals of the final routes: length per layer, vias, edges and routed nets.
    ///
    /// # Errors
    /// None today; the parallel map is fallible.
    pub fn totals(&self) -> Result<Totals, Diagnostic> {
        let nl = self.p.grid.layers();
        let ids: Vec<usize> = (0..self.chunks.len()).collect();
        let parts = try_map(&ids, |_, &c| {
            let mut t = Totals {
                length: vec![0; nl],
                grid_length: 0,
                runs: 0,
                vias: 0,
                edges: 0,
                routed: 0,
            };
            let mut l = NetLengths::default();
            let mut work = LengthWork::default();
            for k in 0..self.chunks[c].pins.len() {
                self.with_route(c * NET_GRAIN + k, |tree, recs| {
                    if recs.is_empty() {
                        return;
                    }
                    net_lengths(
                        &self.p.grid,
                        tree,
                        recs,
                        self.p.pin_layer,
                        &mut l,
                        &mut work,
                    );
                    for (a, b) in t.length.iter_mut().zip(&l.length) {
                        *a += b;
                    }
                    t.grid_length += l.grid_length();
                    t.runs += l.runs;
                    t.vias += l.vias;
                    t.edges += recs.len() as u64;
                    t.routed += 1;
                });
            }
            Ok(t)
        })?;
        let mut out = Totals {
            length: vec![0; nl],
            grid_length: 0,
            runs: 0,
            vias: 0,
            edges: 0,
            routed: 0,
        };
        for t in parts {
            for (a, b) in out.length.iter_mut().zip(&t.length) {
                *a += b;
            }
            out.grid_length += t.grid_length;
            out.runs += t.runs;
            out.vias += t.vias;
            out.edges += t.edges;
            out.routed += t.routed;
        }
        Ok(out)
    }

    /// A fingerprint of the whole state, for tests: the trees, both routes of every net and
    /// both demand maps.
    #[must_use]
    pub fn state(&self) -> State {
        let nl = self.p.grid.layers();
        let d1: Vec<u32> = (0..nl).flat_map(|l| self.d1.layer(l)).collect();
        let cur: Vec<u32> = (0..nl).flat_map(|l| self.cur.layer(l)).collect();
        let rec1: Vec<EdgeRec> = self.chunks.iter().flat_map(|c| c.rec.clone()).collect();
        (
            d1,
            cur,
            self.pass2.nets.clone(),
            rec1,
            self.pass2.rec.clone(),
        )
    }
}

impl GlobalRouter for PatternRouter {
    fn reroute(
        &mut self,
        view: &dyn PlacedView,
        dirty: &[u32],
        mode: Mode,
        job: &Job,
    ) -> Result<Vec<u32>, Diagnostic> {
        if mode == Mode::Full {
            return Err(Diagnostic::new(
                FULL_MODE,
                "the full reroute mode needs the maze router, which is not built",
            ));
        }
        if !self.built {
            self.estimate(view, job)?;
            return Ok((0..off32(self.nets)).collect());
        }
        let mut dirty: Vec<u32> = dirty.to_vec();
        dirty.sort_unstable();
        dirty.dedup();
        let n = view.net_count();
        if n != self.nets || dirty.last().is_some_and(|&d| d as usize >= n) {
            return Err(Diagnostic::new(
                NET_COUNT,
                format!(
                    "the router has {} nets; the view has {n} and the reroute names net {}",
                    self.nets,
                    dirty.last().copied().unwrap_or(0)
                ),
            ));
        }
        // Take the dirty nets' first-pass demand out of D1 before anything is added, so the
        // additions alone can reach the range check.
        let groups: Vec<&[u32]> = dirty
            .chunk_by(|a, b| *a as usize / NET_GRAIN == *b as usize / NET_GRAIN)
            .collect();
        try_map(&groups, |_, grp| {
            let mut cells = Vec::new();
            let mut legs = Vec::new();
            for &net in *grp {
                self.with_first(net as usize, &mut cells, |t, r| {
                    for_demand(&self.p.grid, t, r, &mut legs, |l, tile, len| {
                        self.d1.sub(l, tile, len);
                    });
                });
            }
            Ok(())
        })?;
        let ids: Vec<usize> = groups.iter().map(|g| g[0] as usize / NET_GRAIN).collect();
        let none = Chunk::default();
        let rebuilt = try_map(&ids, |q, &c| {
            self.build_chunk(
                view,
                c,
                self.chunks.get(c).unwrap_or(&none),
                Some(groups[q]),
            )
        })?;
        for (c, ch) in ids.into_iter().zip(rebuilt) {
            self.chunks[c] = ch;
        }
        self.d1.check()?;
        let old = std::mem::take(&mut self.pass2);
        self.second_pass(job)?;
        // Changed: the dirty nets, and every net whose final route moved between the two
        // second passes.
        let mut changed = dirty.clone();
        let mut both: Vec<u32> = old.nets.iter().chain(&self.pass2.nets).copied().collect();
        both.sort_unstable();
        both.dedup();
        let mut cells = Vec::new();
        for net in both {
            if dirty.binary_search(&net).is_ok() {
                continue;
            }
            let (a, b) = (old.get(net), self.pass2.get(net));
            let same = self.with_first(net as usize, &mut cells, |_, r1| {
                a.unwrap_or(r1) == b.unwrap_or(r1)
            });
            if !same {
                changed.push(net);
            }
        }
        changed.sort_unstable();
        Ok(changed)
    }
}
