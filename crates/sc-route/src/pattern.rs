//! 3D pattern routing of one net with layer assignment by dynamic programming: the
//! [`LayerAssign`] stage trait and its first implementation, [`PatternDp`].
//!
//! The net is a Steiner tree on DBU points, rooted at node 0. Every tree edge is routed by one
//! pattern on the `GCell` grid, each straight piece (a [`Leg`]) on a layer of its direction:
//!
//! - local: both ends in one `GCell`; no wire on the grid;
//! - straight: both ends in one row (one column), one leg on a horizontal (vertical) layer;
//! - L: two legs, horizontal then vertical (`L_HV`) or vertical then horizontal (`L_VH`), the
//!   bend at the exact DBU corner;
//! - Z: three legs, the middle one at the centre of a column (`Z_HVH`) or row (`Z_VHV`)
//!   strictly between the two ends, so the shape stays inside the box of the edge (the pattern
//!   set of `FastRoute`: M. Pan, C. Chu, "`FastRoute`: A Step to Integrate Global Routing into
//!   Placement", ICCAD 2006, doi 10.1109/ICCAD.2006.320159).
//!
//! The layers are chosen by the bottom-up dynamic program of CUGR (J. Liu, C.-W. Pui, F. Wang,
//! E. F. Y. Young, "CUGR: Detailed-Routability-Driven 3D Global Routing with Probabilistic
//! Resource Model", DAC 2020, doi 10.1109/DAC18072.2020.9218646): for each tree edge and each
//! layer of its leg at the parent end, the least cost of the edge and the subtree below it, with
//! the pattern and the layers of the other legs that give it. The cost is the wire cost of
//! every leg from the [`CostModel`], one via per layer crossed at each bend, and at each tree
//! node a via stack from the lowest to the highest of the layers that meet there (the pin layer
//! included at a pin). The stack makes the cost at a node depend on the layers of all its
//! edges together; the program carries the range `(lowest, highest)` of the layers chosen so
//! far while it adds the child edges of a node one at a time, so the minimum is exact: equal to
//! the minimum over every choice of patterns and layers (tested against brute force).
//!
//! Work per net: `O(E L^2)` for L shapes, `O(E L^3)` for the stacks (`E` tree edges, `L`
//! layers) and, with Z shapes, `O(L^2)` plus the legs per bend position. Ties go to the first
//! pattern in the order local, straight, `L_HV`, `L_VH`, `Z_HVH`, `Z_VHV` (bend ascending),
//! then the lowest layer, so the route is a pure function of the net and the costs.

#![allow(
    clippy::many_single_char_names,
    reason = "the notation of the program: nodes, edges, layers and costs"
)]

use craft_core::geom::Point;

use crate::cost::CostModel;
use crate::grid::{DemandMap, GIdx, Leg, MAX_LAYERS, RouteGrid};

/// Both ends in one `GCell`.
pub const LOCAL: u8 = 0;
/// Both ends in one row or one column: one leg.
pub const STRAIGHT: u8 = 1;
/// Horizontal, then vertical.
pub const L_HV: u8 = 2;
/// Vertical, then horizontal.
pub const L_VH: u8 = 3;
/// Horizontal, vertical at the centre of column `bend`, horizontal.
pub const Z_HVH: u8 = 4;
/// Vertical, horizontal at the centre of row `bend`, vertical.
pub const Z_VHV: u8 = 5;

/// The route of one tree edge: the pattern, the layer of each leg from the parent end, and the
/// column or row of a Z bend. 6 bytes. Unused layers repeat the last leg's layer, so
/// `layers[0]` is the layer at the parent end and `layers[2]` the layer at the child end.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct EdgeRec {
    /// The pattern: [`LOCAL`] to [`Z_VHV`].
    pub kind: u8,
    /// The layers of the legs, from the parent end.
    pub layers: [u8; 3],
    /// The column ([`Z_HVH`]) or row ([`Z_VHV`]) of the middle leg, else 0.
    pub bend: GIdx,
}

impl EdgeRec {
    /// The layer at the parent end.
    #[must_use]
    pub fn first(&self) -> u8 {
        self.layers[0]
    }

    /// The layer at the child end.
    #[must_use]
    pub fn last(&self) -> u8 {
        self.layers[2]
    }

    /// The vias at the bends: one per layer crossed between consecutive legs.
    #[must_use]
    pub fn bend_vias(&self) -> u64 {
        u64::from(self.layers[0].abs_diff(self.layers[1]))
            + u64::from(self.layers[1].abs_diff(self.layers[2]))
    }
}

/// One net as the router sees it: the tree nodes (pins first, in view order, then the Steiner
/// points), their `GCell`s, and the tree edges `(parent, child)` in depth-first preorder from
/// node 0.
#[derive(Clone, Copy, Debug)]
pub struct NetTree<'a> {
    /// The nodes in DBU.
    pub nodes: &'a [Point],
    /// The `GCell` of each node.
    pub cells: &'a [(GIdx, GIdx)],
    /// The edges.
    pub edges: &'a [[u32; 2]],
    /// The first `pins` nodes are pins.
    pub pins: usize,
}

/// The demand of the own route of one net, in DBU per tile and layer: what a net that is routed
/// again in place does not meet, since its old route goes away when the new one comes. It is a
/// small sorted list, so the demand every other net reads is not written.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OwnDemand {
    tiles: usize,
    rows: Vec<(usize, u32)>,
}

impl OwnDemand {
    /// The demand of the pieces `(layer, tile, length in DBU)` of a route, summed per tile and
    /// layer.
    #[must_use]
    pub fn new(tiles: usize, pieces: impl IntoIterator<Item = (usize, usize, i64)>) -> OwnDemand {
        let mut rows: Vec<(usize, u32)> = pieces
            .into_iter()
            .map(|(l, t, len)| (l * tiles + t, u32::try_from(len.max(0)).unwrap_or(u32::MAX)))
            .collect();
        rows.sort_unstable_by_key(|r| r.0);
        let mut out: Vec<(usize, u32)> = Vec::with_capacity(rows.len());
        for (k, d) in rows {
            match out.last_mut() {
                Some(last) if last.0 == k => last.1 = last.1.saturating_add(d),
                _ => out.push((k, d)),
            }
        }
        OwnDemand { tiles, rows: out }
    }

    /// The own demand of tile `t` on layer `l`.
    #[must_use]
    pub fn get(&self, l: usize, t: usize) -> u32 {
        let k = l * self.tiles + t;
        self.rows
            .binary_search_by_key(&k, |r| r.0)
            .map_or(0, |i| self.rows[i].1)
    }
}

/// What one routing call reads: the grid, the costs, the demand and the patterns allowed.
#[derive(Clone, Copy)]
pub struct DpCtx<'a> {
    /// The grid and capacity.
    pub grid: &'a RouteGrid,
    /// The cost model.
    pub cost: &'a dyn CostModel,
    /// The demand the costs see; `None` for the start costs, which depend on capacity only.
    pub demand: Option<&'a DemandMap>,
    /// The history per `GCell` and layer (layer by layer in tile order, as the demand), in
    /// 1/[`crate::cost::UNIT`] per DBU; `None` outside rip-up and reroute.
    pub history: Option<&'a [u32]>,
    /// The layer of the pins as an index into the routing layers (below 0 under the lowest).
    pub pin_layer: i32,
    /// Whether Z shapes are tried.
    pub z: bool,
    /// The own route of the net, left out of `demand`: the net is routed again in place.
    pub own: Option<&'a OwnDemand>,
}

impl DpCtx<'_> {
    /// The multiplier of tile `t` on layer `l` as if its demand were `d`.
    #[must_use]
    pub fn unit_at(&self, l: usize, t: usize, d: u32) -> u32 {
        #[allow(clippy::cast_possible_truncation, reason = "below MAX_TILES")]
        let tile = t as sc_grid::Tile;
        let cap = self.grid.cap();
        let h = self
            .history
            .map_or(0, |h| h[l * self.grid.tiles().len() + t]);
        self.cost
            .wire_unit(l, cap.tracks(l, tile), cap.along(l, tile), d, h)
    }

    /// The multiplier of tile `t` on layer `l`.
    #[must_use]
    pub fn unit(&self, l: usize, t: usize) -> u32 {
        #[allow(clippy::cast_possible_truncation, reason = "below MAX_TILES")]
        let tile = t as sc_grid::Tile;
        let cap = self.grid.cap();
        let d = self
            .demand
            .map_or(0, |m| m.get(l, t))
            .saturating_sub(self.own.map_or(0, |o| o.get(l, t)));
        let h = self
            .history
            .map_or(0, |h| h[l * self.grid.tiles().len() + t]);
        self.cost
            .wire_unit(l, cap.tracks(l, tile), cap.along(l, tile), d, h)
    }

    /// The wire cost of a leg: for each edge it crosses, the distance between the centres of the
    /// two `GCell`s of the edge times the multiplier of the edge, as a maze step costs.
    #[must_use]
    pub fn leg_cost(&self, leg: &Leg) -> u64 {
        let l = usize::from(leg.layer);
        let mut c = 0_u64;
        self.grid.walk_span(leg, |t, _, span| {
            c = c.saturating_add(span.unsigned_abs() * u64::from(self.unit(l, t)));
        });
        c
    }

    /// The via cost of a stack from layer `a` to layer `b`.
    fn stack(&self, a: i32, b: i32) -> u64 {
        u64::from(a.abs_diff(b)) * self.cost.via()
    }
}

/// The legs of the route `r` of a tree edge from `a` (`GCell` `ca`) to `b` (`GCell` `cb`), from
/// the parent end, and their count.
#[must_use]
pub fn legs(
    grid: &RouteGrid,
    r: &EdgeRec,
    (a, ca): (Point, (GIdx, GIdx)),
    (b, cb): (Point, (GIdx, GIdx)),
) -> ([Leg; 3], usize) {
    let (ax, ay, bx, by) = (
        i64::from(a.x),
        i64::from(a.y),
        i64::from(b.x),
        i64::from(b.y),
    );
    let [l0, l1, l2] = r.layers;
    let none = Leg::new(0, 0, 0, 0);
    match r.kind {
        STRAIGHT if grid.horizontal(usize::from(l0)) => {
            ([Leg::new(l0, ca.1, ax, bx), none, none], 1)
        }
        STRAIGHT => ([Leg::new(l0, ca.0, ay, by), none, none], 1),
        L_HV => (
            [Leg::new(l0, ca.1, ax, bx), Leg::new(l1, cb.0, ay, by), none],
            2,
        ),
        L_VH => (
            [Leg::new(l0, ca.0, ay, by), Leg::new(l1, cb.1, ax, bx), none],
            2,
        ),
        Z_HVH => {
            let xm = grid.centre_x(r.bend);
            (
                [
                    Leg::new(l0, ca.1, ax, xm),
                    Leg::new(l1, r.bend, ay, by),
                    Leg::new(l2, cb.1, xm, bx),
                ],
                3,
            )
        }
        Z_VHV => {
            let ym = grid.centre_y(r.bend);
            (
                [
                    Leg::new(l0, ca.0, ay, ym),
                    Leg::new(l1, r.bend, ax, bx),
                    Leg::new(l2, cb.0, ym, by),
                ],
                3,
            )
        }
        _ => ([none; 3], 0),
    }
}

/// Adds the DBU length of the route `r` of one tree edge to `len` per layer: the legs, and the
/// parts inside a `GCell` that no leg carries ([`add_cross_lengths`]).
#[doc(hidden)]
pub fn add_lengths(
    grid: &RouteGrid,
    r: &EdgeRec,
    a: (Point, (GIdx, GIdx)),
    b: (Point, (GIdx, GIdx)),
    len: &mut [u64],
) {
    let (ls, n) = legs(grid, r, a, b);
    for leg in &ls[..n] {
        len[usize::from(leg.layer)] += (leg.hi - leg.lo).unsigned_abs();
    }
    add_cross_lengths(grid, r, a, b, len);
}

/// Adds to `len` the parts of the route `r` of one tree edge that stay inside a `GCell` and no
/// leg carries: a local edge, and the cross part of a straight edge, on the lowest layer of
/// their direction.
pub fn add_cross_lengths(
    grid: &RouteGrid,
    r: &EdgeRec,
    a: (Point, (GIdx, GIdx)),
    b: (Point, (GIdx, GIdx)),
    len: &mut [u64],
) {
    let dx = u64::from(a.0.x.abs_diff(b.0.x));
    let dy = u64::from(a.0.y.abs_diff(b.0.y));
    let [h, v] = grid.lowest();
    match r.kind {
        LOCAL => {
            len[usize::from(h)] += dx;
            len[usize::from(v)] += dy;
        }
        STRAIGHT if grid.horizontal(usize::from(r.layers[0])) => len[usize::from(v)] += dy,
        STRAIGHT => len[usize::from(h)] += dx,
        _ => {}
    }
}

/// The legs of the routed net into `out` (cleared first), merged: legs on one layer and one
/// row or column that overlap or touch become one leg, so wire that two tree edges share is
/// counted once. In the order (layer, line, lower end).
pub fn merged_legs(grid: &RouteGrid, net: &NetTree<'_>, recs: &[EdgeRec], out: &mut Vec<Leg>) {
    out.clear();
    for (e, r) in net.edges.iter().zip(recs) {
        let (p, q) = (e[0] as usize, e[1] as usize);
        let (ls, n) = legs(
            grid,
            r,
            (net.nodes[p], net.cells[p]),
            (net.nodes[q], net.cells[q]),
        );
        out.extend(ls[..n].iter().filter(|l| l.lo < l.hi));
    }
    out.sort_unstable();
    let mut w = 0;
    for k in 0..out.len() {
        let l = out[k];
        if w > 0 {
            let last = &mut out[w - 1];
            if last.layer == l.layer && last.line == l.line && l.lo <= last.hi {
                last.hi = last.hi.max(l.hi);
                continue;
            }
        }
        out[w] = l;
        w += 1;
    }
    out.truncate(w);
}

/// A straight piece of a route between `GCell` centres: on `layer`, in row `line` (a horizontal
/// layer) or column `line` (a vertical one), from column (row) `lo` to `hi`, `lo < hi`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GridRun {
    /// The layer.
    pub layer: u8,
    /// The row or column.
    pub line: GIdx,
    /// The lower end.
    pub lo: GIdx,
    /// The upper end.
    pub hi: GIdx,
}

/// The pieces of the route `r` of a tree edge from `GCell` `ca` to `cb` between `GCell`
/// centres, and their count; a piece that stays in one `GCell` is left out.
#[must_use]
pub fn grid_runs(
    grid: &RouteGrid,
    r: &EdgeRec,
    ca: (GIdx, GIdx),
    cb: (GIdx, GIdx),
) -> ([GridRun; 3], usize) {
    let run = |layer: u8, line: GIdx, a: GIdx, b: GIdx| GridRun {
        layer,
        line,
        lo: a.min(b),
        hi: a.max(b),
    };
    let [l0, l1, l2] = r.layers;
    let none = run(0, 0, 0, 0);
    let (all, n) = match r.kind {
        STRAIGHT if grid.horizontal(usize::from(l0)) => {
            ([run(l0, ca.1, ca.0, cb.0), none, none], 1)
        }
        STRAIGHT => ([run(l0, ca.0, ca.1, cb.1), none, none], 1),
        L_HV => (
            [run(l0, ca.1, ca.0, cb.0), run(l1, cb.0, ca.1, cb.1), none],
            2,
        ),
        L_VH => (
            [run(l0, ca.0, ca.1, cb.1), run(l1, cb.1, ca.0, cb.0), none],
            2,
        ),
        Z_HVH => (
            [
                run(l0, ca.1, ca.0, r.bend),
                run(l1, r.bend, ca.1, cb.1),
                run(l2, cb.1, r.bend, cb.0),
            ],
            3,
        ),
        Z_VHV => (
            [
                run(l0, ca.0, ca.1, r.bend),
                run(l1, r.bend, ca.0, cb.0),
                run(l2, cb.0, r.bend, cb.1),
            ],
            3,
        ),
        _ => ([none; 3], 0),
    };
    let mut out = [none; 3];
    let mut k = 0;
    for p in &all[..n] {
        if p.lo < p.hi {
            out[k] = *p;
            k += 1;
        }
    }
    (out, k)
}

/// The `GCell` of the bend after leg `w - 1` of the route `r` from `ca` to `cb` (`w` is 1 or
/// 2).
fn bend_cell(r: EdgeRec, ca: (GIdx, GIdx), cb: (GIdx, GIdx), w: usize) -> (GIdx, GIdx) {
    match (r.kind, w) {
        (L_HV, _) => (cb.0, ca.1),
        (L_VH, _) => (ca.0, cb.1),
        (Z_HVH, 1) => (r.bend, ca.1),
        (Z_HVH, _) => (r.bend, cb.1),
        (Z_VHV, 1) => (ca.0, r.bend),
        (Z_VHV, _) => (cb.0, r.bend),
        _ => ca,
    }
}

/// The lengths and counts of one routed net.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NetLengths {
    /// The DBU wire length per layer: the merged legs ([`merged_legs`]) and the parts inside a
    /// `GCell` ([`add_cross_lengths`]).
    pub length: Vec<u64>,
    /// The length between `GCell` centres per layer, in DBU: the union of the pieces of
    /// [`grid_runs`] per layer and row or column, so a piece two tree edges share counts once.
    pub grid: Vec<u64>,
    /// The straight runs of that union: maximal pieces on one layer and row or column, split
    /// at every `GCell` strictly inside the piece where a via of the net (a stack at a tree
    /// node, pin layer included, or a bend) meets the layer.
    pub runs: u64,
    /// The via levels ([`net_vias`]).
    pub vias: u64,
    /// The via levels per layer: a level between layer `k - 1` and layer `k` (the pin layer
    /// below layer 0 included) belongs to layer `k`, so the sum is `vias`.
    pub via_layers: Vec<u64>,
}

impl NetLengths {
    /// The length between `GCell` centres summed over the layers.
    #[must_use]
    pub fn grid_length(&self) -> u64 {
        self.grid.iter().sum()
    }
}

/// Adds one via level to each layer from `lo + 1` to `hi` in `per_layer` (a level between layer
/// `k - 1` and layer `k` belongs to layer `k`; a layer below 0 has no entry).
pub(crate) fn add_via_levels(per_layer: &mut [u64], lo: i32, hi: i32) {
    for l in (lo + 1).max(0)..=hi {
        if let Some(c) = usize::try_from(l).ok().and_then(|l| per_layer.get_mut(l)) {
            *c += 1;
        }
    }
}

/// The working memory of [`net_lengths`]: grows to 3 legs, 3 pieces and the via levels per tree
/// edge of the largest net it measured.
#[derive(Clone, Debug, Default)]
pub struct LengthWork {
    pub(crate) legs: Vec<Leg>,
    pub(crate) runs: Vec<GridRun>,
    /// Where a via meets a layer: `(layer, row or column, column or row along the layer)`.
    pub(crate) splits: Vec<(u8, GIdx, GIdx)>,
    lo: Vec<i32>,
    hi: Vec<i32>,
}

/// The lengths, runs and vias of the routed net `net` with records `recs` into `out`.
pub fn net_lengths(
    grid: &RouteGrid,
    net: &NetTree<'_>,
    recs: &[EdgeRec],
    pin_layer: i32,
    out: &mut NetLengths,
    w: &mut LengthWork,
) {
    let nl = grid.layers();
    out.length.clear();
    out.length.resize(nl, 0);
    out.grid.clear();
    out.grid.resize(nl, 0);
    out.runs = 0;
    out.vias = net_vias(net, recs, pin_layer);
    out.via_layers.clear();
    out.via_layers.resize(nl, 0);
    merged_legs(grid, net, recs, &mut w.legs);
    for leg in &w.legs {
        out.length[usize::from(leg.layer)] += (leg.hi - leg.lo).unsigned_abs();
    }
    let n = net.nodes.len();
    w.lo.clear();
    w.lo.resize(n, i32::MAX);
    w.hi.clear();
    w.hi.resize(n, i32::MIN);
    for k in 0..net.pins.min(n) {
        w.lo[k] = pin_layer;
        w.hi[k] = pin_layer;
    }
    w.runs.clear();
    w.splits.clear();
    for (e, r) in net.edges.iter().zip(recs) {
        let (p, q) = (e[0] as usize, e[1] as usize);
        let (ca, cb) = (net.cells[p], net.cells[q]);
        add_cross_lengths(
            grid,
            r,
            (net.nodes[p], ca),
            (net.nodes[q], cb),
            &mut out.length,
        );
        let (rs, m) = grid_runs(grid, r, ca, cb);
        w.runs.extend_from_slice(&rs[..m]);
        for (v, l) in [(p, r.first()), (q, r.last())] {
            w.lo[v] = w.lo[v].min(i32::from(l));
            w.hi[v] = w.hi[v].max(i32::from(l));
        }
        for k in 1..3 {
            let (a, b) = (i32::from(r.layers[k - 1]), i32::from(r.layers[k]));
            add_via_levels(&mut out.via_layers, a.min(b), a.max(b));
        }
        let legs = match r.kind {
            L_HV | L_VH => 2,
            Z_HVH | Z_VHV => 3,
            _ => 1,
        };
        for k in 1..legs {
            let (a, b) = (i32::from(r.layers[k - 1]), i32::from(r.layers[k]));
            push_splits(
                grid,
                &mut w.splits,
                bend_cell(*r, ca, cb, k),
                a.min(b),
                a.max(b),
            );
        }
    }
    for v in 0..n {
        if w.lo[v] < w.hi[v] {
            push_splits(grid, &mut w.splits, net.cells[v], w.lo[v], w.hi[v]);
            add_via_levels(&mut out.via_layers, w.lo[v], w.hi[v]);
        }
    }
    out.runs = union_runs(grid, &mut w.runs, &mut w.splits, &mut out.grid);
}

/// Pushes to `s` the place where a via stack from layer `lo` to `hi` (clipped to the routing
/// layers) in `GCell` `(c, r)` meets each layer: `(layer, row or column, column or row along
/// the layer)`.
pub fn push_splits(
    grid: &RouteGrid,
    s: &mut Vec<(u8, GIdx, GIdx)>,
    (c, r): (GIdx, GIdx),
    lo: i32,
    hi: i32,
) {
    let top = i32::try_from(grid.layers()).unwrap_or(i32::MAX) - 1;
    for l in lo.max(0)..=hi.min(top) {
        let l8 = u8::try_from(l).unwrap_or(u8::MAX);
        if grid.horizontal(usize::from(l8)) {
            s.push((l8, r, c));
        } else {
            s.push((l8, c, r));
        }
    }
}

/// The union of `runs` per layer and row or column: adds its length between `GCell` centres
/// per layer to `grid_len` and returns its straight runs, each maximal piece split at every
/// place of `splits` strictly inside it. Sorts both lists.
pub fn union_runs(
    grid: &RouteGrid,
    runs: &mut [GridRun],
    splits: &mut Vec<(u8, GIdx, GIdx)>,
    grid_len: &mut [u64],
) -> u64 {
    splits.sort_unstable();
    splits.dedup();
    runs.sort_unstable();
    let mut count = 0;
    let mut k = 0;
    while k < runs.len() {
        let mut cur = runs[k];
        k += 1;
        while let Some(r) = runs.get(k) {
            if r.layer != cur.layer || r.line != cur.line || r.lo > cur.hi {
                break;
            }
            cur.hi = cur.hi.max(r.hi);
            k += 1;
        }
        let along = |c: GIdx| {
            if grid.horizontal(usize::from(cur.layer)) {
                grid.centre_x(c)
            } else {
                grid.centre_y(c)
            }
        };
        grid_len[usize::from(cur.layer)] += (along(cur.hi) - along(cur.lo)).unsigned_abs();
        let first = splits.partition_point(|&s| s <= (cur.layer, cur.line, cur.lo));
        let last = splits.partition_point(|&s| s < (cur.layer, cur.line, cur.hi));
        count += 1 + last.saturating_sub(first) as u64;
    }
    count
}

/// The route of a pattern-routed net as `GCell` wires and vias, the form of a maze route: the
/// pieces of [`grid_runs`] merged per layer and row or column into `runs`, and into `vias` one
/// via per layer crossed at each bend and in the stack at each tree node, between routing
/// layers only (the levels from the pin layer up to the lowest routing layer are left out).
/// Both sorted, without repeats.
pub fn pattern_wires(
    grid: &RouteGrid,
    net: &NetTree<'_>,
    recs: &[EdgeRec],
    pin_layer: i32,
    runs: &mut Vec<GridRun>,
    vias: &mut Vec<crate::maze::GVia>,
) {
    runs.clear();
    vias.clear();
    let n = net.nodes.len();
    let mut lo = vec![i32::MAX; n];
    let mut hi = vec![i32::MIN; n];
    for k in 0..net.pins.min(n) {
        lo[k] = pin_layer;
        hi[k] = pin_layer;
    }
    let stack = |vias: &mut Vec<crate::maze::GVia>, (x, y): (GIdx, GIdx), a: i32, b: i32| {
        for l in a.max(0)..b {
            vias.push(crate::maze::GVia {
                layer: u8::try_from(l).unwrap_or(u8::MAX),
                x,
                y,
            });
        }
    };
    for (e, r) in net.edges.iter().zip(recs) {
        let (p, q) = (e[0] as usize, e[1] as usize);
        let (ca, cb) = (net.cells[p], net.cells[q]);
        let (rs, m) = grid_runs(grid, r, ca, cb);
        runs.extend_from_slice(&rs[..m]);
        for (v, l) in [(p, r.first()), (q, r.last())] {
            lo[v] = lo[v].min(i32::from(l));
            hi[v] = hi[v].max(i32::from(l));
        }
        let legs = match r.kind {
            L_HV | L_VH => 2,
            Z_HVH | Z_VHV => 3,
            _ => 1,
        };
        for k in 1..legs {
            let (a, b) = (i32::from(r.layers[k - 1]), i32::from(r.layers[k]));
            stack(vias, bend_cell(*r, ca, cb, k), a.min(b), a.max(b));
        }
    }
    for v in 0..n {
        if lo[v] < hi[v] {
            stack(vias, net.cells[v], lo[v], hi[v]);
        }
    }
    merge_runs(runs);
    vias.sort_unstable();
    vias.dedup();
}

/// Sorts `runs` and merges the pieces on one layer and row or column that overlap or touch.
pub fn merge_runs(runs: &mut Vec<GridRun>) {
    runs.sort_unstable();
    let mut w = 0;
    for k in 0..runs.len() {
        let r = runs[k];
        if w > 0 {
            let last = &mut runs[w - 1];
            if last.layer == r.layer && last.line == r.line && r.lo <= last.hi {
                last.hi = last.hi.max(r.hi);
                continue;
            }
        }
        runs[w] = r;
        w += 1;
    }
    runs.truncate(w);
}

/// The vias of a routed net: one per layer crossed at each bend, and at each node a stack from
/// the lowest to the highest layer that meets there (the pin layer at a pin).
#[must_use]
pub fn net_vias(net: &NetTree<'_>, recs: &[EdgeRec], pin_layer: i32) -> u64 {
    let n = net.nodes.len();
    let mut lo = vec![i32::MAX; n];
    let mut hi = vec![i32::MIN; n];
    for (k, lo_k) in lo.iter_mut().enumerate().take(net.pins.min(n)) {
        *lo_k = pin_layer;
        hi[k] = pin_layer;
    }
    let mut vias = 0;
    for (e, r) in net.edges.iter().zip(recs) {
        vias += r.bend_vias();
        for (v, l) in [(e[0], r.first()), (e[1], r.last())] {
            let v = v as usize;
            lo[v] = lo[v].min(i32::from(l));
            hi[v] = hi[v].max(i32::from(l));
        }
    }
    vias + lo
        .iter()
        .zip(&hi)
        .filter(|(l, h)| l <= h)
        .map(|(l, h)| u64::from(l.abs_diff(*h)))
        .sum::<u64>()
}

/// The cost of a routed net by the definition of the module docs, independent of the program:
/// the wire cost of every leg, the vias at the bends and the stacks at the nodes.
#[must_use]
#[doc(hidden)]
pub fn route_cost(ctx: &DpCtx<'_>, net: &NetTree<'_>, recs: &[EdgeRec]) -> u64 {
    let mut c = net_vias(net, recs, ctx.pin_layer) * ctx.cost.via();
    for (e, r) in net.edges.iter().zip(recs) {
        let (p, q) = (e[0] as usize, e[1] as usize);
        let (ls, n) = legs(
            ctx.grid,
            r,
            (net.nodes[p], net.cells[p]),
            (net.nodes[q], net.cells[q]),
        );
        for leg in &ls[..n] {
            c = c.saturating_add(ctx.leg_cost(leg));
        }
    }
    c
}

/// Calls `f(layer, tile, length)` for every piece of the demand of a routed net: the
/// [`merged_legs`], so wire that two tree edges of the net share is demand once. `legs` is
/// working memory.
pub fn for_demand(
    grid: &RouteGrid,
    net: &NetTree<'_>,
    recs: &[EdgeRec],
    legs: &mut Vec<Leg>,
    mut f: impl FnMut(usize, usize, i64),
) {
    merged_legs(grid, net, recs, legs);
    for leg in legs.iter() {
        grid.walk(leg, |t, len| f(usize::from(leg.layer), t, len));
    }
}

/// A layer assignment stage: routes the tree edges of one net onto patterns and layers.
///
/// The determinism contract: the records depend only on the net, the grid, the costs and the
/// demand the context reads, never on the thread count or on other nets routed at the same
/// time. The in-pass dynamic program ([`PatternDp`]) is the first implementation; a post-pass
/// on stored routes is another.
pub trait LayerAssign: Send + Sync {
    /// Routes `net` with the context `ctx` and writes one record per tree edge to `out`
    /// (cleared first), in the order of `net.edges`. Returns the cost of the route.
    fn assign(
        &self,
        ctx: &DpCtx<'_>,
        net: &NetTree<'_>,
        scratch: &mut Scratch,
        out: &mut Vec<EdgeRec>,
    ) -> u64;
}

/// The dynamic program of the module docs.
#[derive(Clone, Copy, Debug, Default)]
pub struct PatternDp;

/// A cost too large to choose; sums saturate below `u64::MAX`.
const INF: u64 = u64::MAX / 4;

/// The working arrays of [`PatternDp`], kept between nets so routing a net allocates nothing
/// once they are large enough: per node and layer 12 bytes, per edge and layer 14 bytes, per
/// edge `4 (L^2 + 1)` bytes for the stack ranges.
#[derive(Clone, Debug, Default)]
pub struct Scratch {
    /// Child edges of each node: offsets and edge indices.
    child_off: Vec<u32>,
    child: Vec<u32>,
    fill: Vec<u32>,
    /// `h[v * L + l]`: the cost of the subtree of `v` when its parent edge ends on layer `l`.
    h: Vec<u64>,
    /// The range state that gives `h`.
    hsel: Vec<u32>,
    /// `g[e * L + l]`: the cost of edge `e` and its subtree when it starts on layer `l`.
    g: Vec<u64>,
    /// The route that gives `g`.
    gch: Vec<EdgeRec>,
    /// Per edge and range state of its parent after it is added: the state before and the
    /// layer of the edge, `prev | layer << 16`.
    bp: Vec<u32>,
    /// The fold of one node over range states.
    fold: Vec<u64>,
    next: Vec<u64>,
    /// The layer of each edge at its parent end, and the state chosen per node.
    at_parent: Vec<u8>,
    sel: Vec<u32>,
    /// Leg costs per layer.
    w: [Vec<u64>; 3],
    inner: Vec<u64>,
    inner_arg: Vec<u8>,
    mid: Vec<u64>,
    mid_arg: Vec<u8>,
}

impl LayerAssign for PatternDp {
    #[allow(
        clippy::too_many_lines,
        reason = "the bottom-up pass and the top-down choice in one place"
    )]
    fn assign(
        &self,
        ctx: &DpCtx<'_>,
        net: &NetTree<'_>,
        s: &mut Scratch,
        out: &mut Vec<EdgeRec>,
    ) -> u64 {
        out.clear();
        let n = net.nodes.len();
        let ne = net.edges.len();
        if ne == 0 {
            return 0;
        }
        let nl = ctx.grid.layers();
        let states = nl * nl + 1;
        let empty = u32::try_from(nl * nl).unwrap_or(u32::MAX);
        // Children of each node, in edge order.
        s.child_off.clear();
        s.child_off.resize(n + 1, 0);
        for e in net.edges {
            s.child_off[e[0] as usize + 1] += 1;
        }
        for v in 0..n {
            s.child_off[v + 1] += s.child_off[v];
        }
        s.child.clear();
        s.child.resize(ne, 0);
        s.fill.clear();
        s.fill.extend_from_slice(&s.child_off[..n]);
        for (k, e) in net.edges.iter().enumerate() {
            let p = e[0] as usize;
            s.child[s.fill[p] as usize] = u32::try_from(k).unwrap_or(u32::MAX);
            s.fill[p] += 1;
        }
        s.h.clear();
        s.h.resize(n * nl, INF);
        s.hsel.clear();
        s.hsel.resize(n * nl, empty);
        s.g.clear();
        s.g.resize(ne * nl, INF);
        s.gch.clear();
        s.gch.resize(ne * nl, EdgeRec::default());
        s.bp.clear();
        s.bp.resize(ne * states, 0);
        s.fold.resize(states, INF);
        s.next.resize(states, INF);
        for w in &mut s.w {
            w.clear();
            w.resize(nl, INF);
        }
        s.inner.resize(nl, INF);
        s.inner_arg.resize(nl, 0);
        s.mid.resize(nl, INF);
        s.mid_arg.resize(nl, 0);

        // Bottom-up: in reverse preorder every child edge of a node comes before the node's
        // own edge.
        for k in (0..ne).rev() {
            let c = net.edges[k][1] as usize;
            node_h(ctx, net, s, c, nl, empty);
            edge_g(ctx, net, s, k, nl);
        }
        // The root has no parent edge.
        fold_children(s, 0, nl, empty);
        let pin0 = (net.pins > 0).then_some(ctx.pin_layer);
        let (best, best_s) = best_state(ctx, s, None, pin0, nl, empty);

        // Top-down: the chosen state of each node gives the layers of its child edges at it.
        s.at_parent.clear();
        s.at_parent.resize(ne, 0);
        s.sel.clear();
        s.sel.resize(n, empty);
        s.sel[0] = best_s;
        unfold(s, 0, nl, empty);
        out.resize(ne, EdgeRec::default());
        for (k, o) in out.iter_mut().enumerate() {
            let c = net.edges[k][1] as usize;
            let l = usize::from(s.at_parent[k]);
            let r = s.gch[k * nl + l];
            *o = r;
            s.sel[c] = s.hsel[c * nl + usize::from(r.last())];
            unfold(s, c, nl, empty);
        }
        best
    }
}

/// Range state `(lo, hi)` as an index, and back.
fn state(lo: usize, hi: usize, nl: usize) -> usize {
    lo * nl + hi
}

/// Folds the child edges of `v` into `s.fold`, recording the back pointers per edge.
fn fold_children(s: &mut Scratch, v: usize, nl: usize, empty: u32) {
    let states = nl * nl + 1;
    s.fold.iter_mut().for_each(|x| *x = INF);
    s.fold[empty as usize] = 0;
    let (a, b) = (s.child_off[v] as usize, s.child_off[v + 1] as usize);
    for ci in a..b {
        let e = s.child[ci] as usize;
        s.next.iter_mut().for_each(|x| *x = INF);
        for st in 0..states {
            let base = s.fold[st];
            if base >= INF {
                continue;
            }
            for l in 0..nl {
                let ge = s.g[e * nl + l];
                if ge >= INF {
                    continue;
                }
                let (lo, hi) = if st == empty as usize {
                    (l, l)
                } else {
                    let (lo, hi) = (st / nl, st % nl);
                    (lo.min(l), hi.max(l))
                };
                let to = state(lo, hi, nl);
                let c = base + ge;
                if c < s.next[to] {
                    s.next[to] = c;
                    #[allow(clippy::cast_possible_truncation, reason = "below 2^16 states")]
                    {
                        s.bp[e * states + to] = st as u32 | (l as u32) << 16;
                    }
                }
            }
        }
        std::mem::swap(&mut s.fold, &mut s.next);
    }
}

/// The least cost over the folded states of a node, adding the stack over the state's range,
/// the layer `lin` of the parent edge and the pin layer.
fn best_state(
    ctx: &DpCtx<'_>,
    s: &Scratch,
    lin: Option<i32>,
    pin: Option<i32>,
    nl: usize,
    empty: u32,
) -> (u64, u32) {
    let mut best = (INF, empty);
    for (st, &base) in s.fold.iter().enumerate() {
        if base >= INF {
            continue;
        }
        let (mut lo, mut hi) = if st == empty as usize {
            (i32::MAX, i32::MIN)
        } else {
            (li(st / nl), li(st % nl))
        };
        for x in [lin, pin].into_iter().flatten() {
            lo = lo.min(x);
            hi = hi.max(x);
        }
        let stack = if lo <= hi { ctx.stack(lo, hi) } else { 0 };
        let c = base + stack;
        if c < best.0 {
            #[allow(clippy::cast_possible_truncation, reason = "below 2^16 states")]
            {
                best = (c, st as u32);
            }
        }
    }
    best
}

/// `h` of node `c` for every layer of its parent edge.
fn node_h(ctx: &DpCtx<'_>, net: &NetTree<'_>, s: &mut Scratch, c: usize, nl: usize, empty: u32) {
    fold_children(s, c, nl, empty);
    let pin = (c < net.pins).then_some(ctx.pin_layer);
    for l in 0..nl {
        let (cost, st) = best_state(ctx, s, Some(li(l)), pin, nl, empty);
        s.h[c * nl + l] = cost;
        s.hsel[c * nl + l] = st;
    }
}

/// Sets the layers at node `v` of its child edges from its chosen state.
fn unfold(s: &mut Scratch, v: usize, nl: usize, empty: u32) {
    let states = nl * nl + 1;
    let mut st = s.sel[v];
    let (a, b) = (s.child_off[v] as usize, s.child_off[v + 1] as usize);
    for ci in (a..b).rev() {
        let e = s.child[ci] as usize;
        let bp = s.bp[e * states + st as usize];
        #[allow(clippy::cast_possible_truncation, reason = "a layer below MAX_LAYERS")]
        {
            s.at_parent[e] = (bp >> 16) as u8;
        }
        st = bp & 0xffff;
    }
    debug_assert_eq!(st, empty, "the fold starts from the empty state");
}

/// Keeps `(cost, rec)` in `g` and `gch` of edge `k` at layer `l` when it is cheaper.
fn keep(s: &mut Scratch, k: usize, nl: usize, l: usize, cost: u64, rec: EdgeRec) {
    if cost < s.g[k * nl + l] {
        s.g[k * nl + l] = cost;
        s.gch[k * nl + l] = rec;
    }
}

#[allow(clippy::cast_possible_truncation, reason = "layers below MAX_LAYERS")]
fn l8(l: usize) -> u8 {
    l as u8
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    reason = "layers below MAX_LAYERS"
)]
fn li(l: usize) -> i32 {
    l as i32
}

/// `min over m of (via |l - m| + w[m])` for each layer `l` of direction `out_h`, into `dst` and
/// `arg`; `w` is INF on layers it does not hold.
fn link(ctx: &DpCtx<'_>, w: &[u64], out_h: bool, dst: &mut [u64], arg: &mut [u8], nl: usize) {
    for l in 0..nl {
        dst[l] = INF;
        arg[l] = 0;
        if ctx.grid.horizontal(l) != out_h {
            continue;
        }
        for (m, &wm) in w.iter().enumerate().take(nl) {
            if wm >= INF {
                continue;
            }
            let c = wm + ctx.stack(li(l), li(m));
            if c < dst[l] {
                dst[l] = c;
                arg[l] = l8(m);
            }
        }
    }
}

/// The leg costs of one direction into `w`: `f(layer)` gives the leg on that layer.
fn leg_costs(ctx: &DpCtx<'_>, w: &mut [u64], h: bool, nl: usize, f: impl Fn(u8) -> Leg) {
    for (l, wl) in w.iter_mut().enumerate().take(nl) {
        *wl = if ctx.grid.horizontal(l) == h {
            ctx.leg_cost(&f(l8(l)))
        } else {
            INF
        };
    }
}

/// `g` of edge `k` for every layer at its parent end.
#[allow(
    clippy::too_many_lines,
    reason = "the patterns of one edge in their tie order"
)]
fn edge_g(ctx: &DpCtx<'_>, net: &NetTree<'_>, s: &mut Scratch, k: usize, nl: usize) {
    let [p, c] = net.edges[k];
    let (p, c) = (p as usize, c as usize);
    let (a, b) = (net.nodes[p], net.nodes[c]);
    let (ca, cb) = (net.cells[p], net.cells[c]);
    let (ax, ay, bx, by) = (
        i64::from(a.x),
        i64::from(a.y),
        i64::from(b.x),
        i64::from(b.y),
    );
    let mut hc = [INF; MAX_LAYERS];
    hc[..nl].copy_from_slice(&s.h[c * nl..(c + 1) * nl]);
    let hc = &hc[..nl];
    let rec = |kind: u8, l: [usize; 3], bend: GIdx| EdgeRec {
        kind,
        layers: [l8(l[0]), l8(l[1]), l8(l[2])],
        bend,
    };
    if ca == cb {
        for (l, &hl) in hc.iter().enumerate() {
            keep(s, k, nl, l, hl, rec(LOCAL, [l; 3], 0));
        }
        return;
    }
    if ca.1 == cb.1 || ca.0 == cb.0 {
        let h = ca.1 == cb.1;
        for (l, &hl) in hc.iter().enumerate() {
            if ctx.grid.horizontal(l) != h {
                continue;
            }
            let leg = if h {
                Leg::new(l8(l), ca.1, ax, bx)
            } else {
                Leg::new(l8(l), ca.0, ay, by)
            };
            let cost = ctx.leg_cost(&leg).saturating_add(hl);
            keep(s, k, nl, l, cost, rec(STRAIGHT, [l; 3], 0));
        }
        return;
    }
    let mut w0 = std::mem::take(&mut s.w[0]);
    let mut w1 = std::mem::take(&mut s.w[1]);
    let mut w2 = std::mem::take(&mut s.w[2]);
    let mut inner = std::mem::take(&mut s.inner);
    let mut inner_arg = std::mem::take(&mut s.inner_arg);
    let mut mid = std::mem::take(&mut s.mid);
    let mut mid_arg = std::mem::take(&mut s.mid_arg);
    // L shapes: first leg direction `h1`.
    for h1 in [true, false] {
        let kind = if h1 { L_HV } else { L_VH };
        leg_costs(ctx, &mut w0, h1, nl, |l| {
            if h1 {
                Leg::new(l, ca.1, ax, bx)
            } else {
                Leg::new(l, ca.0, ay, by)
            }
        });
        leg_costs(ctx, &mut w1, !h1, nl, |l| {
            if h1 {
                Leg::new(l, cb.0, ay, by)
            } else {
                Leg::new(l, cb.1, ax, bx)
            }
        });
        for l in 0..nl {
            w1[l] = if w1[l] >= INF { INF } else { w1[l] + hc[l] };
        }
        link(ctx, &w1, h1, &mut inner, &mut inner_arg, nl);
        for l in 0..nl {
            if w0[l] >= INF || inner[l] >= INF {
                continue;
            }
            let m = usize::from(inner_arg[l]);
            keep(s, k, nl, l, w0[l] + inner[l], rec(kind, [l, m, m], 0));
        }
    }
    if ctx.z {
        // Z shapes: first leg direction `h1`, the middle leg at the centre of a column
        // (`h1`) or row strictly between the ends.
        for h1 in [true, false] {
            let kind = if h1 { Z_HVH } else { Z_VHV };
            let (i0, i1) = if h1 { (ca.0, cb.0) } else { (ca.1, cb.1) };
            let (lo, hi) = (i0.min(i1), i0.max(i1));
            for m in lo.saturating_add(1)..hi {
                let centre = if h1 {
                    ctx.grid.centre_x(m)
                } else {
                    ctx.grid.centre_y(m)
                };
                leg_costs(ctx, &mut w0, h1, nl, |l| {
                    if h1 {
                        Leg::new(l, ca.1, ax, centre)
                    } else {
                        Leg::new(l, ca.0, ay, centre)
                    }
                });
                leg_costs(ctx, &mut w1, !h1, nl, |l| {
                    if h1 {
                        Leg::new(l, m, ay, by)
                    } else {
                        Leg::new(l, m, ax, bx)
                    }
                });
                leg_costs(ctx, &mut w2, h1, nl, |l| {
                    if h1 {
                        Leg::new(l, cb.1, centre, bx)
                    } else {
                        Leg::new(l, cb.0, centre, by)
                    }
                });
                for l in 0..nl {
                    w2[l] = if w2[l] >= INF { INF } else { w2[l] + hc[l] };
                }
                // inner[l2]: the third leg and below, for a middle leg on l2.
                link(ctx, &w2, !h1, &mut inner, &mut inner_arg, nl);
                for l in 0..nl {
                    w1[l] = if w1[l] >= INF || inner[l] >= INF {
                        INF
                    } else {
                        w1[l] + inner[l]
                    };
                }
                link(ctx, &w1, h1, &mut mid, &mut mid_arg, nl);
                for l in 0..nl {
                    if w0[l] >= INF || mid[l] >= INF {
                        continue;
                    }
                    let l2 = usize::from(mid_arg[l]);
                    let l3 = usize::from(inner_arg[l2]);
                    keep(s, k, nl, l, w0[l] + mid[l], rec(kind, [l, l2, l3], m));
                }
            }
        }
    }
    s.w = [w0, w1, w2];
    s.inner = inner;
    s.inner_arg = inner_arg;
    s.mid = mid;
    s.mid_arg = mid_arg;
}
